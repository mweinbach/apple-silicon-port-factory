//! winspool.drv: Windows Print Spooler client API (printers, jobs, forms,
//! ports, monitors, drivers, print processors, DEVMODE, DeviceCapabilities,
//! DocumentProperties, PrinterData, and XcvData).
//!
//! Ported from Wine 11.23 dlls/winspool.drv/ (LGPL-2.1-or-later).

pub(crate) mod devmode;
pub(crate) mod state;

use crate::strings::{
    read_ansi_z_opt, read_wide_z, read_wide_z_opt, write_ansi_z, write_wide_z,
};
use crate::teb::set_last_error;
use crate::types::*;
use devmode::*;
use state::*;
use std::collections::BTreeMap;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (100, "EnumPrinterPropertySheets"),
    (101, "ClusterSplOpen"),
    (102, "ClusterSplClose"),
    (103, "ClusterSplIsAlive"),
    (201, "GetDefaultPrinterA"),
    (202, "SetDefaultPrinterA"),
    (203, "GetDefaultPrinterW"),
    (204, "SetDefaultPrinterW"),
    (205, "SplReadPrinter"),
    (206, "AddPerMachineConnectionA"),
    (207, "AddPerMachineConnectionW"),
    (208, "DeletePerMachineConnectionA"),
    (209, "DeletePerMachineConnectionW"),
    (210, "EnumPerMachineConnectionsA"),
    (211, "EnumPerMachineConnectionsW"),
    (212, "LoadPrinterDriver"),
    (213, "RefCntLoadDriver"),
    (214, "RefCntUnloadDriver"),
    (215, "ForceUnloadDriver"),
    (216, "PublishPrinterA"),
    (217, "PublishPrinterW"),
    (218, "CallCommonPropertySheetUI"),
    (219, "PrintUIQueueCreate"),
    (220, "PrintUIPrinterPropPages"),
    (221, "PrintUIDocumentDefaults"),
    (222, "SendRecvBidiData"),
    (223, "RouterFreeBidiResponseContainer"),
    (224, "ExternalConnectToLd64In32Server"),
    (226, "PrintUIWebPnpEntry"),
    (227, "PrintUIWebPnpPostEntry"),
    (228, "PrintUICreateInstance"),
    (229, "PrintUIDocumentPropertiesWrap"),
    (230, "PrintUIPrinterSetup"),
    (231, "PrintUIServerPropPages"),
    (232, "AddDriverCatalog"),
];

const MAX_STR: usize = 4096;

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

unsafe fn read_multi_wide(ptr: LPCWSTR) -> Vec<String> {
    if ptr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        let mut units = Vec::new();
        while off < 65536 {
            let u = std::ptr::read_unaligned(ptr.add(off));
            off += 1;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        if units.is_empty() {
            break;
        }
        out.push(String::from_utf16_lossy(&units));
    }
    out
}

unsafe fn read_multi_ansi(ptr: LPCSTR) -> Vec<String> {
    if ptr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        let mut bytes = Vec::new();
        while off < 65536 {
            let b = std::ptr::read_unaligned(ptr.add(off));
            off += 1;
            if b == 0 {
                break;
            }
            bytes.push(b);
        }
        if bytes.is_empty() {
            break;
        }
        out.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    out
}

fn open_printer_impl(
    name: Option<String>,
    default_datatype: Option<String>,
    default_devmode: Option<DEVMODEW>,
    desired_access: u32,
) -> Result<HANDLE, u32> {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(raw_name) = name.filter(|s| !s.is_empty()) else {
        return Ok(st.alloc_handle(OpenHandleKind::Server));
    };

    // Check `,XcvMonitor <name>` and `,XcvPort <name>`
    let trimmed = raw_name.trim_start();
    if let Some(rest) = trimmed.strip_prefix(",XcvMonitor ") {
        let mon = rest.trim();
        if mon.is_empty() || !st.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(mon)) {
            return Err(ERROR_INVALID_PRINTER_NAME);
        }
        return Ok(st.alloc_handle(OpenHandleKind::Xcv {
            target: mon.to_string(),
            is_monitor: true,
            granted_access: desired_access,
        }));
    }
    if let Some(rest) = trimmed.strip_prefix(",XcvPort ") {
        let port = rest.trim();
        if port.is_empty() || !st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(port)) {
            return Err(ERROR_INVALID_PRINTER_NAME);
        }
        return Ok(st.alloc_handle(OpenHandleKind::Xcv {
            target: port.to_string(),
            is_monitor: false,
            granted_access: desired_access,
        }));
    }
    if let Some((prefix, xcv_part)) = trimmed.split_once(",XcvMonitor ") {
        validate_server_name(Some(prefix)).map_err(|_| ERROR_INVALID_PRINTER_NAME)?;
        let mon = xcv_part.trim();
        if mon.is_empty() || !st.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(mon)) {
            return Err(ERROR_INVALID_PRINTER_NAME);
        }
        return Ok(st.alloc_handle(OpenHandleKind::Xcv {
            target: mon.to_string(),
            is_monitor: true,
            granted_access: desired_access,
        }));
    }
    if let Some((prefix, xcv_part)) = trimmed.split_once(",XcvPort ") {
        validate_server_name(Some(prefix)).map_err(|_| ERROR_INVALID_PRINTER_NAME)?;
        let port = xcv_part.trim();
        if port.is_empty() || !st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(port)) {
            return Err(ERROR_INVALID_PRINTER_NAME);
        }
        return Ok(st.alloc_handle(OpenHandleKind::Xcv {
            target: port.to_string(),
            is_monitor: false,
            granted_access: desired_access,
        }));
    }

    // Check `<printer>,Job <id>` (used by winprint print processor)
    if let Some((printer_part, job_part)) = raw_name.split_once(",Job ") {
        let job_id = job_part.trim().parse::<u32>().map_err(|_| ERROR_INVALID_PRINTER_NAME)?;
        if st.jobs.iter().any(|j| {
            j.id == job_id
                && (printer_part.is_empty()
                    || j.printer_name.eq_ignore_ascii_case(strip_local_server_prefix(printer_part)))
        }) {
            return Ok(st.alloc_handle(OpenHandleKind::Job {
                printer_name: strip_local_server_prefix(printer_part).to_string(),
                job_id,
                cursor: 0,
            }));
        }
        return Err(ERROR_INVALID_PRINTER_NAME);
    }

    // Check server-only UNC name `\\computername`
    if raw_name.starts_with(r"\\") && !raw_name[2..].contains('\\') {
        validate_server_name(Some(&raw_name))?;
        return Ok(st.alloc_handle(OpenHandleKind::Server));
    }

    // Check existing printer
    if let Some(p) = st.find_printer(&raw_name).cloned() {
        let mut dm = p.devmode;
        if let Some(in_dm) = default_devmode {
            merge_devmode_w(&mut dm, &in_dm);
        }
        let dt = default_datatype
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| p.datatype.clone());
        return Ok(st.alloc_handle(OpenHandleKind::Printer {
            printer_name: p.name,
            datatype: dt,
            devmode: dm,
            active_job: None,
        }));
    }

    // Check direct port name (used by winprint OpenPrintProcessor)
    if let Some(port) = st
        .ports
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(&raw_name))
        .cloned()
    {
        return Ok(st.alloc_handle(OpenHandleKind::Port {
            port_name: port.name,
            active_output: None,
            buffer: Vec::new(),
        }));
    }

    Err(ERROR_INVALID_PRINTER_NAME)
}

fn pack_printer_info_w(
    p: &PrinterRecord,
    c_jobs: u32,
    level: u32,
    buf: &mut PackedBuf,
    idx: usize,
) -> Result<(), u32> {
    match level {
        1 => {
            let desc = format!("{},{},{}", p.name, p.driver_name, p.comment);
            let info = PRINTER_INFO_1W {
                Flags: PRINTER_ENUM_ICON8 | p.attributes,
                pDescription: buf.push_wide(&desc),
                pName: buf.push_wide(&p.name),
                pComment: buf.push_wide(&p.comment),
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = PRINTER_INFO_2W {
                pServerName: buf.push_wide_opt((!p.server_name.is_empty()).then_some(p.server_name.as_str())),
                pPrinterName: buf.push_wide(&p.name),
                pShareName: buf.push_wide(&p.share_name),
                pPortName: buf.push_wide(&p.port_name),
                pDriverName: buf.push_wide(&p.driver_name),
                pComment: buf.push_wide(&p.comment),
                pLocation: buf.push_wide(&p.location),
                pDevMode: buf.push_devmode_w(&p.devmode),
                pSepFile: buf.push_wide(&p.sep_file),
                pPrintProcessor: buf.push_wide(&p.print_processor),
                pDatatype: buf.push_wide(&p.datatype),
                pParameters: buf.push_wide(&p.parameters),
                pSecurityDescriptor: std::ptr::null_mut(),
                Attributes: p.attributes,
                Priority: p.priority,
                DefaultPriority: p.default_priority,
                StartTime: p.start_time,
                UntilTime: p.until_time,
                Status: p.status,
                cJobs: c_jobs,
                AveragePPM: p.average_ppm,
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = PRINTER_INFO_3 { pSecurityDescriptor: std::ptr::null_mut() };
            buf.write_header_struct(idx, &info);
        }
        4 => {
            let info = PRINTER_INFO_4W {
                pPrinterName: buf.push_wide(&p.name),
                pServerName: buf.push_wide_opt((!p.server_name.is_empty()).then_some(p.server_name.as_str())),
                Attributes: p.attributes,
            };
            buf.write_header_struct(idx, &info);
        }
        5 => {
            let info = PRINTER_INFO_5W {
                pPrinterName: buf.push_wide(&p.name),
                pPortName: buf.push_wide(&p.port_name),
                Attributes: p.attributes,
                DeviceNotSelectedTimeout: 15,
                TransmissionRetryTimeout: 45,
            };
            buf.write_header_struct(idx, &info);
        }
        6 => {
            let info = PRINTER_INFO_6 { dwStatus: p.status };
            buf.write_header_struct(idx, &info);
        }
        7 => {
            let info = PRINTER_INFO_7W { pszObjectGUID: std::ptr::null_mut(), dwAction: 0 };
            buf.write_header_struct(idx, &info);
        }
        8 | 9 => {
            let info = PRINTER_INFO_8W { pDevMode: buf.push_devmode_w(&p.devmode) };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn pack_printer_info_a(
    p: &PrinterRecord,
    c_jobs: u32,
    level: u32,
    buf: &mut PackedBuf,
    idx: usize,
) -> Result<(), u32> {
    match level {
        1 => {
            let desc = format!("{},{},{}", p.name, p.driver_name, p.comment);
            let info = PRINTER_INFO_1A {
                Flags: PRINTER_ENUM_ICON8 | p.attributes,
                pDescription: buf.push_ansi(&desc),
                pName: buf.push_ansi(&p.name),
                pComment: buf.push_ansi(&p.comment),
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let dm_a = devmode_w_to_a(&p.devmode);
            let info = PRINTER_INFO_2A {
                pServerName: buf.push_ansi_opt((!p.server_name.is_empty()).then_some(p.server_name.as_str())),
                pPrinterName: buf.push_ansi(&p.name),
                pShareName: buf.push_ansi(&p.share_name),
                pPortName: buf.push_ansi(&p.port_name),
                pDriverName: buf.push_ansi(&p.driver_name),
                pComment: buf.push_ansi(&p.comment),
                pLocation: buf.push_ansi(&p.location),
                pDevMode: buf.push_devmode_a(&dm_a),
                pSepFile: buf.push_ansi(&p.sep_file),
                pPrintProcessor: buf.push_ansi(&p.print_processor),
                pDatatype: buf.push_ansi(&p.datatype),
                pParameters: buf.push_ansi(&p.parameters),
                pSecurityDescriptor: std::ptr::null_mut(),
                Attributes: p.attributes,
                Priority: p.priority,
                DefaultPriority: p.default_priority,
                StartTime: p.start_time,
                UntilTime: p.until_time,
                Status: p.status,
                cJobs: c_jobs,
                AveragePPM: p.average_ppm,
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = PRINTER_INFO_3 { pSecurityDescriptor: std::ptr::null_mut() };
            buf.write_header_struct(idx, &info);
        }
        4 => {
            let info = PRINTER_INFO_4A {
                pPrinterName: buf.push_ansi(&p.name),
                pServerName: buf.push_ansi_opt((!p.server_name.is_empty()).then_some(p.server_name.as_str())),
                Attributes: p.attributes,
            };
            buf.write_header_struct(idx, &info);
        }
        5 => {
            let info = PRINTER_INFO_5A {
                pPrinterName: buf.push_ansi(&p.name),
                pPortName: buf.push_ansi(&p.port_name),
                Attributes: p.attributes,
                DeviceNotSelectedTimeout: 15,
                TransmissionRetryTimeout: 45,
            };
            buf.write_header_struct(idx, &info);
        }
        6 => {
            let info = PRINTER_INFO_6 { dwStatus: p.status };
            buf.write_header_struct(idx, &info);
        }
        7 => {
            let info = PRINTER_INFO_7A { pszObjectGUID: std::ptr::null_mut(), dwAction: 0 };
            buf.write_header_struct(idx, &info);
        }
        8 | 9 => {
            let dm_a = devmode_w_to_a(&p.devmode);
            let info = PRINTER_INFO_8A { pDevMode: buf.push_devmode_a(&dm_a) };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn printer_struct_size(level: u32, wide: bool) -> Option<usize> {
    Some(match (level, wide) {
        (1, true) => std::mem::size_of::<PRINTER_INFO_1W>(),
        (1, false) => std::mem::size_of::<PRINTER_INFO_1A>(),
        (2, true) => std::mem::size_of::<PRINTER_INFO_2W>(),
        (2, false) => std::mem::size_of::<PRINTER_INFO_2A>(),
        (3, _) => std::mem::size_of::<PRINTER_INFO_3>(),
        (4, true) => std::mem::size_of::<PRINTER_INFO_4W>(),
        (4, false) => std::mem::size_of::<PRINTER_INFO_4A>(),
        (5, true) => std::mem::size_of::<PRINTER_INFO_5W>(),
        (5, false) => std::mem::size_of::<PRINTER_INFO_5A>(),
        (6, _) => std::mem::size_of::<PRINTER_INFO_6>(),
        (7, true) => std::mem::size_of::<PRINTER_INFO_7W>(),
        (7, false) => std::mem::size_of::<PRINTER_INFO_7A>(),
        (8 | 9, true) => std::mem::size_of::<PRINTER_INFO_8W>(),
        (8 | 9, false) => std::mem::size_of::<PRINTER_INFO_8A>(),
        _ => return None,
    })
}

fn pack_job_w(j: &JobRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = JOB_INFO_1W {
                JobId: j.id,
                pPrinterName: buf.push_wide(&j.printer_name),
                pMachineName: buf.push_wide(&j.machine_name),
                pUserName: buf.push_wide(&j.user_name),
                pDocument: buf.push_wide(&j.document),
                pDatatype: buf.push_wide(&j.datatype),
                pStatus: buf.push_wide_opt((!j.status_text.is_empty()).then_some(j.status_text.as_str())),
                Status: j.status,
                Priority: j.priority,
                Position: j.position,
                TotalPages: j.total_pages,
                PagesPrinted: j.pages_printed,
                Submitted: j.submitted,
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = JOB_INFO_2W {
                JobId: j.id,
                pPrinterName: buf.push_wide(&j.printer_name),
                pMachineName: buf.push_wide(&j.machine_name),
                pUserName: buf.push_wide(&j.user_name),
                pDocument: buf.push_wide(&j.document),
                pNotifyName: buf.push_wide(&j.user_name),
                pDatatype: buf.push_wide(&j.datatype),
                pPrintProcessor: buf.push_wide(&j.print_processor),
                pParameters: buf.push_wide(""),
                pDriverName: buf.push_wide(&j.driver_name),
                pDevMode: buf.push_devmode_w(&j.devmode),
                pStatus: buf.push_wide_opt((!j.status_text.is_empty()).then_some(j.status_text.as_str())),
                pSecurityDescriptor: std::ptr::null_mut(),
                Status: j.status,
                Priority: j.priority,
                Position: j.position,
                StartTime: 0,
                UntilTime: 0,
                TotalPages: j.total_pages,
                Size: j.data.len() as u32,
                Submitted: j.submitted,
                Time: 0,
                PagesPrinted: j.pages_printed,
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = JOB_INFO_3 { JobId: j.id, NextJobId: 0, Reserved: 0 };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn pack_job_a(j: &JobRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = JOB_INFO_1A {
                JobId: j.id,
                pPrinterName: buf.push_ansi(&j.printer_name),
                pMachineName: buf.push_ansi(&j.machine_name),
                pUserName: buf.push_ansi(&j.user_name),
                pDocument: buf.push_ansi(&j.document),
                pDatatype: buf.push_ansi(&j.datatype),
                pStatus: buf.push_ansi_opt((!j.status_text.is_empty()).then_some(j.status_text.as_str())),
                Status: j.status,
                Priority: j.priority,
                Position: j.position,
                TotalPages: j.total_pages,
                PagesPrinted: j.pages_printed,
                Submitted: j.submitted,
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let dm_a = devmode_w_to_a(&j.devmode);
            let info = JOB_INFO_2A {
                JobId: j.id,
                pPrinterName: buf.push_ansi(&j.printer_name),
                pMachineName: buf.push_ansi(&j.machine_name),
                pUserName: buf.push_ansi(&j.user_name),
                pDocument: buf.push_ansi(&j.document),
                pNotifyName: buf.push_ansi(&j.user_name),
                pDatatype: buf.push_ansi(&j.datatype),
                pPrintProcessor: buf.push_ansi(&j.print_processor),
                pParameters: buf.push_ansi(""),
                pDriverName: buf.push_ansi(&j.driver_name),
                pDevMode: buf.push_devmode_a(&dm_a),
                pStatus: buf.push_ansi_opt((!j.status_text.is_empty()).then_some(j.status_text.as_str())),
                pSecurityDescriptor: std::ptr::null_mut(),
                Status: j.status,
                Priority: j.priority,
                Position: j.position,
                StartTime: 0,
                UntilTime: 0,
                TotalPages: j.total_pages,
                Size: j.data.len() as u32,
                Submitted: j.submitted,
                Time: 0,
                PagesPrinted: j.pages_printed,
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = JOB_INFO_3 { JobId: j.id, NextJobId: 0, Reserved: 0 };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn job_struct_size(level: u32, wide: bool) -> Option<usize> {
    Some(match (level, wide) {
        (1, true) => std::mem::size_of::<JOB_INFO_1W>(),
        (1, false) => std::mem::size_of::<JOB_INFO_1A>(),
        (2, true) => std::mem::size_of::<JOB_INFO_2W>(),
        (2, false) => std::mem::size_of::<JOB_INFO_2A>(),
        (3, _) => std::mem::size_of::<JOB_INFO_3>(),
        _ => return None,
    })
}

fn pack_form_w(f: &FormRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = FORM_INFO_1W {
                Flags: f.flags,
                pName: buf.push_wide(&f.name),
                Size: f.size,
                ImageableArea: f.imageable_area,
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = FORM_INFO_2W {
                Flags: f.flags,
                pName: buf.push_wide(&f.name),
                Size: f.size,
                ImageableArea: f.imageable_area,
                pKeyword: buf.push_ansi(&f.keyword) as LPCSTR,
                StringType: STRING_NONE,
                pMuiDll: std::ptr::null_mut(),
                dwResourceId: 0,
                pDisplayName: buf.push_wide(&f.display_name),
                wLangId: 0x0409,
            };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn pack_form_a(f: &FormRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = FORM_INFO_1A {
                Flags: f.flags,
                pName: buf.push_ansi(&f.name),
                Size: f.size,
                ImageableArea: f.imageable_area,
            };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = FORM_INFO_2A {
                Flags: f.flags,
                pName: buf.push_ansi(&f.name),
                Size: f.size,
                ImageableArea: f.imageable_area,
                pKeyword: buf.push_ansi(&f.keyword) as LPCSTR,
                StringType: STRING_NONE,
                pMuiDll: std::ptr::null_mut(),
                dwResourceId: 0,
                pDisplayName: buf.push_ansi(&f.display_name),
                wLangId: 0x0409,
            };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn pack_driver_w(d: &DriverRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = DRIVER_INFO_1W { pName: buf.push_wide(&d.name) };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = DRIVER_INFO_2W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = DRIVER_INFO_3W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
                pHelpFile: buf.push_wide(&d.help_file),
                pDependentFiles: buf.push_multi_wide(&d.dependent_files),
                pMonitorName: buf.push_wide(&d.monitor_name),
                pDefaultDataType: buf.push_wide(&d.default_datatype),
            };
            buf.write_header_struct(idx, &info);
        }
        4 => {
            let info = DRIVER_INFO_4W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
                pHelpFile: buf.push_wide(&d.help_file),
                pDependentFiles: buf.push_multi_wide(&d.dependent_files),
                pMonitorName: buf.push_wide(&d.monitor_name),
                pDefaultDataType: buf.push_wide(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_wide(&d.previous_names),
            };
            buf.write_header_struct(idx, &info);
        }
        5 => {
            let info = DRIVER_INFO_5W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
                dwDriverAttributes: 2, // DRIVER_USERMODE
                dwConfigVersion: d.version,
                dwDriverVersion: d.version,
            };
            buf.write_header_struct(idx, &info);
        }
        6 => {
            let info = DRIVER_INFO_6W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
                pHelpFile: buf.push_wide(&d.help_file),
                pDependentFiles: buf.push_multi_wide(&d.dependent_files),
                pMonitorName: buf.push_wide(&d.monitor_name),
                pDefaultDataType: buf.push_wide(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_wide(&d.previous_names),
                ftDriverDate: FILETIME::default(),
                dwlDriverVersion: 0x000A_0000_0000_0000,
                pszMfgName: buf.push_wide(&d.mfg_name),
                pszOEMUrl: buf.push_wide(&d.oem_url),
                pszHardwareID: buf.push_wide(&d.hardware_id),
                pszProvider: buf.push_wide(&d.provider),
            };
            buf.write_header_struct(idx, &info);
        }
        8 => {
            let info = DRIVER_INFO_8W {
                cVersion: d.version,
                pName: buf.push_wide(&d.name),
                pEnvironment: buf.push_wide(&d.environment),
                pDriverPath: buf.push_wide(&d.driver_path),
                pDataFile: buf.push_wide(&d.data_file),
                pConfigFile: buf.push_wide(&d.config_file),
                pHelpFile: buf.push_wide(&d.help_file),
                pDependentFiles: buf.push_multi_wide(&d.dependent_files),
                pMonitorName: buf.push_wide(&d.monitor_name),
                pDefaultDataType: buf.push_wide(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_wide(&d.previous_names),
                ftDriverDate: FILETIME::default(),
                dwlDriverVersion: 0x000A_0000_0000_0000,
                pszMfgName: buf.push_wide(&d.mfg_name),
                pszOEMUrl: buf.push_wide(&d.oem_url),
                pszHardwareID: buf.push_wide(&d.hardware_id),
                pszProvider: buf.push_wide(&d.provider),
                pszPrintProcessor: buf.push_wide(&d.print_processor),
                pszVendorSetup: buf.push_wide(&d.vendor_setup),
                pszzColorProfiles: buf.push_multi_wide(&[]),
                pszInfPath: buf.push_wide(&d.inf_path),
                dwPrinterDriverAttributes: 0,
                pszzCoreDriverDependencies: buf.push_multi_wide(&[]),
                ftMinInboxDriverVerDate: FILETIME::default(),
                dwlMinInboxDriverVerVersion: 0,
            };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn pack_driver_a(d: &DriverRecord, level: u32, buf: &mut PackedBuf, idx: usize) -> Result<(), u32> {
    match level {
        1 => {
            let info = DRIVER_INFO_1A { pName: buf.push_ansi(&d.name) };
            buf.write_header_struct(idx, &info);
        }
        2 => {
            let info = DRIVER_INFO_2A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
            };
            buf.write_header_struct(idx, &info);
        }
        3 => {
            let info = DRIVER_INFO_3A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
                pHelpFile: buf.push_ansi(&d.help_file),
                pDependentFiles: buf.push_multi_ansi(&d.dependent_files),
                pMonitorName: buf.push_ansi(&d.monitor_name),
                pDefaultDataType: buf.push_ansi(&d.default_datatype),
            };
            buf.write_header_struct(idx, &info);
        }
        4 => {
            let info = DRIVER_INFO_4A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
                pHelpFile: buf.push_ansi(&d.help_file),
                pDependentFiles: buf.push_multi_ansi(&d.dependent_files),
                pMonitorName: buf.push_ansi(&d.monitor_name),
                pDefaultDataType: buf.push_ansi(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_ansi(&d.previous_names),
            };
            buf.write_header_struct(idx, &info);
        }
        5 => {
            let info = DRIVER_INFO_5A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
                dwDriverAttributes: 2,
                dwConfigVersion: d.version,
                dwDriverVersion: d.version,
            };
            buf.write_header_struct(idx, &info);
        }
        6 => {
            let info = DRIVER_INFO_6A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
                pHelpFile: buf.push_ansi(&d.help_file),
                pDependentFiles: buf.push_multi_ansi(&d.dependent_files),
                pMonitorName: buf.push_ansi(&d.monitor_name),
                pDefaultDataType: buf.push_ansi(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_ansi(&d.previous_names),
                ftDriverDate: FILETIME::default(),
                dwlDriverVersion: 0x000A_0000_0000_0000,
                pszMfgName: buf.push_ansi(&d.mfg_name),
                pszOEMUrl: buf.push_ansi(&d.oem_url),
                pszHardwareID: buf.push_ansi(&d.hardware_id),
                pszProvider: buf.push_ansi(&d.provider),
            };
            buf.write_header_struct(idx, &info);
        }
        8 => {
            let info = DRIVER_INFO_8A {
                cVersion: d.version,
                pName: buf.push_ansi(&d.name),
                pEnvironment: buf.push_ansi(&d.environment),
                pDriverPath: buf.push_ansi(&d.driver_path),
                pDataFile: buf.push_ansi(&d.data_file),
                pConfigFile: buf.push_ansi(&d.config_file),
                pHelpFile: buf.push_ansi(&d.help_file),
                pDependentFiles: buf.push_multi_ansi(&d.dependent_files),
                pMonitorName: buf.push_ansi(&d.monitor_name),
                pDefaultDataType: buf.push_ansi(&d.default_datatype),
                pszzPreviousNames: buf.push_multi_ansi(&d.previous_names),
                ftDriverDate: FILETIME::default(),
                dwlDriverVersion: 0x000A_0000_0000_0000,
                pszMfgName: buf.push_ansi(&d.mfg_name),
                pszOEMUrl: buf.push_ansi(&d.oem_url),
                pszHardwareID: buf.push_ansi(&d.hardware_id),
                pszProvider: buf.push_ansi(&d.provider),
                pszPrintProcessor: buf.push_ansi(&d.print_processor),
                pszVendorSetup: buf.push_ansi(&d.vendor_setup),
                pszzColorProfiles: buf.push_multi_ansi(&[]),
                pszInfPath: buf.push_ansi(&d.inf_path),
                dwPrinterDriverAttributes: 0,
                pszzCoreDriverDependencies: buf.push_multi_ansi(&[]),
                ftMinInboxDriverVerDate: FILETIME::default(),
                dwlMinInboxDriverVerVersion: 0,
            };
            buf.write_header_struct(idx, &info);
        }
        _ => return Err(ERROR_INVALID_LEVEL),
    }
    Ok(())
}

fn driver_struct_size(level: u32, wide: bool) -> Option<usize> {
    Some(match (level, wide) {
        (1, true) => std::mem::size_of::<DRIVER_INFO_1W>(),
        (1, false) => std::mem::size_of::<DRIVER_INFO_1A>(),
        (2, true) => std::mem::size_of::<DRIVER_INFO_2W>(),
        (2, false) => std::mem::size_of::<DRIVER_INFO_2A>(),
        (3, true) => std::mem::size_of::<DRIVER_INFO_3W>(),
        (3, false) => std::mem::size_of::<DRIVER_INFO_3A>(),
        (4, true) => std::mem::size_of::<DRIVER_INFO_4W>(),
        (4, false) => std::mem::size_of::<DRIVER_INFO_4A>(),
        (5, true) => std::mem::size_of::<DRIVER_INFO_5W>(),
        (5, false) => std::mem::size_of::<DRIVER_INFO_5A>(),
        (6, true) => std::mem::size_of::<DRIVER_INFO_6W>(),
        (6, false) => std::mem::size_of::<DRIVER_INFO_6A>(),
        (8, true) => std::mem::size_of::<DRIVER_INFO_8W>(),
        (8, false) => std::mem::size_of::<DRIVER_INFO_8A>(),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Printer open / close / default
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenPrinterW(
    name: LPWSTR,
    printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
) -> BOOL {
    OpenPrinter2W(name, printer, defaults, std::ptr::null_mut())
}

pub unsafe extern "win64" fn OpenPrinterA(
    name: LPSTR,
    printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSA,
) -> BOOL {
    OpenPrinter2A(name, printer, defaults, std::ptr::null_mut())
}

pub unsafe extern "win64" fn OpenPrinter2W(
    name: LPWSTR,
    printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
    options: *mut PRINTER_OPTIONS,
) -> BOOL {
    if printer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(printer, std::ptr::null_mut());
    if !options.is_null() {
        let opt = std::ptr::read_unaligned(options);
        if opt.cbSize != std::mem::size_of::<PRINTER_OPTIONS>() as u32 {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    let name_opt = read_wide_z_opt(name, MAX_STR);
    let (dt, dm, access) = if defaults.is_null() {
        (None, None, 0u32)
    } else {
        let d = std::ptr::read_unaligned(defaults);
        (
            read_wide_z_opt(d.pDatatype, MAX_STR),
            read_devmode_w_unaligned(d.pDevMode),
            d.DesiredAccess,
        )
    };
    match open_printer_impl(name_opt, dt, dm, access) {
        Ok(h) => {
            std::ptr::write_unaligned(printer, h);
            TRUE
        }
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn OpenPrinter2A(
    name: LPSTR,
    printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSA,
    options: *mut PRINTER_OPTIONS,
) -> BOOL {
    if printer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(printer, std::ptr::null_mut());
    if !options.is_null() {
        let opt = std::ptr::read_unaligned(options);
        if opt.cbSize != std::mem::size_of::<PRINTER_OPTIONS>() as u32 {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    let name_opt = read_ansi_z_opt(name, MAX_STR);
    let (dt, dm, access) = if defaults.is_null() {
        (None, None, 0u32)
    } else {
        let d = std::ptr::read_unaligned(defaults);
        (
            read_ansi_z_opt(d.pDatatype, MAX_STR),
            read_devmode_a_unaligned(d.pDevMode).map(|a| devmode_a_to_w(&a)),
            d.DesiredAccess,
        )
    };
    match open_printer_impl(name_opt, dt, dm, access) {
        Ok(h) => {
            std::ptr::write_unaligned(printer, h);
            TRUE
        }
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn ClosePrinter(printer: HANDLE) -> BOOL {
    if printer.is_null() {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.remove(&(printer as usize)).is_some() {
        TRUE
    } else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn ResetPrinterW(printer: HANDLE, defaults: *mut PRINTER_DEFAULTSW) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let OpenHandleKind::Printer { ref printer_name, .. } = h.kind else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    let Some(base_p) = st.find_printer(&pname).cloned() else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return FALSE;
    };
    let (new_dt, new_dm) = if defaults.is_null() {
        (base_p.datatype, base_p.devmode)
    } else {
        let d = std::ptr::read_unaligned(defaults);
        let dt = read_wide_z_opt(d.pDatatype, MAX_STR)
            .filter(|s| !s.is_empty())
            .unwrap_or(base_p.datatype);
        let mut dm = base_p.devmode;
        if let Some(in_dm) = read_devmode_w_unaligned(d.pDevMode) {
            merge_devmode_w(&mut dm, &in_dm);
        }
        (dt, dm)
    };
    if let Some(OpenHandle {
        kind: OpenHandleKind::Printer { datatype, devmode, .. },
    }) = st.handles.get_mut(&(printer as usize))
    {
        *datatype = new_dt;
        *devmode = new_dm;
    }
    TRUE
}

pub unsafe extern "win64" fn ResetPrinterA(printer: HANDLE, defaults: *mut PRINTER_DEFAULTSA) -> BOOL {
    if defaults.is_null() {
        return ResetPrinterW(printer, std::ptr::null_mut());
    }
    let d = std::ptr::read_unaligned(defaults);
    let mut dt_w = read_ansi_z_opt(d.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut dm_w = read_devmode_a_unaligned(d.pDevMode).map(|a| devmode_a_to_w(&a));
    let mut dw = PRINTER_DEFAULTSW {
        pDatatype: dt_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDevMode: dm_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
        DesiredAccess: d.DesiredAccess,
    };
    ResetPrinterW(printer, &mut dw)
}

pub unsafe extern "win64" fn GetDefaultPrinterW(name: LPWSTR, namesize: *mut u32) -> BOOL {
    if namesize.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(def) = st.default_printer.as_ref() else {
        set_last_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let needed = (def.encode_utf16().count() + 1) as u32;
    let in_size = std::ptr::read_unaligned(namesize);
    std::ptr::write_unaligned(namesize, needed);
    if name.is_null() || in_size < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(name, in_size as usize, def);
    TRUE
}

pub unsafe extern "win64" fn GetDefaultPrinterA(name: LPSTR, namesize: *mut u32) -> BOOL {
    if namesize.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(def) = st.default_printer.as_ref() else {
        set_last_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let needed = (def.len() + 1) as u32;
    let in_size = std::ptr::read_unaligned(namesize);
    std::ptr::write_unaligned(namesize, needed);
    if name.is_null() || in_size < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_ansi_z(name, in_size as usize, def);
    TRUE
}

pub unsafe extern "win64" fn SetDefaultPrinterW(printer: LPCWSTR) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let req = read_wide_z_opt(printer, MAX_STR).filter(|s| !s.is_empty());
    let target = match req {
        None => {
            if st.default_printer.is_some() {
                return TRUE;
            }
            match st.printers.first() {
                Some(first) => first.name.clone(),
                None => {
                    set_last_error(err::ERROR_FILE_NOT_FOUND);
                    return FALSE;
                }
            }
        }
        Some(n) => {
            let Some(p) = st.find_printer(&n) else {
                set_last_error(ERROR_INVALID_PRINTER_NAME);
                return FALSE;
            };
            p.name.clone()
        }
    };
    for p in &mut st.printers {
        if p.name.eq_ignore_ascii_case(&target) {
            p.attributes |= PRINTER_ATTRIBUTE_DEFAULT;
        } else {
            p.attributes &= !PRINTER_ATTRIBUTE_DEFAULT;
        }
    }
    st.default_printer = Some(target);
    TRUE
}

pub unsafe extern "win64" fn SetDefaultPrinterA(printer: LPCSTR) -> BOOL {
    let w = read_ansi_z_opt(printer, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    SetDefaultPrinterW(w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}

// ---------------------------------------------------------------------------
// EnumPrinters / GetPrinter / SetPrinter / AddPrinter / DeletePrinter
// ---------------------------------------------------------------------------

unsafe fn enum_printers_impl(
    flags: u32,
    name: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if out_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if !matches!(level, 1 | 2 | 4 | 5) {
        std::ptr::write_unaligned(pcb_needed, 0);
        std::ptr::write_unaligned(pc_returned, 0);
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if (flags & PRINTER_ENUM_NAME) != 0 {
        if let Err(e) = validate_server_name(name.as_deref()) {
            std::ptr::write_unaligned(pcb_needed, 0);
            std::ptr::write_unaligned(pc_returned, 0);
            set_last_error(e);
            return FALSE;
        }
    }
    let Some(elem_sz) = printer_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };

    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let selected: Vec<(PrinterRecord, u32)> = if (flags & PRINTER_ENUM_DEFAULT) != 0 {
        st.default_printer
            .as_deref()
            .and_then(|d| st.find_printer(d))
            .map(|p| vec![(p.clone(), st.count_jobs_for(&p.name))])
            .unwrap_or_default()
    } else if (flags & (PRINTER_ENUM_LOCAL | PRINTER_ENUM_NAME | PRINTER_ENUM_CONNECTIONS)) != 0 {
        st.printers
            .iter()
            .filter(|p| {
                if (flags & PRINTER_ENUM_SHARED) != 0 && (p.attributes & PRINTER_ATTRIBUTE_SHARED) == 0 {
                    return false;
                }
                true
            })
            .map(|p| (p.clone(), st.count_jobs_for(&p.name)))
            .collect()
    } else {
        Vec::new()
    };
    drop(st);

    let mut packed = PackedBuf::new(selected.len() * elem_sz, out_buf as usize);
    for (i, (p, c_jobs)) in selected.iter().enumerate() {
        let r = if wide {
            pack_printer_info_w(p, *c_jobs, level, &mut packed, i)
        } else {
            pack_printer_info_a(p, *c_jobs, level, &mut packed, i)
        };
        if let Err(e) = r {
            set_last_error(e);
            return FALSE;
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, selected.len() as u32)))
}

pub unsafe extern "win64" fn EnumPrintersW(
    flags: u32,
    name: LPWSTR,
    level: u32,
    printers: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_printers_impl(
        flags,
        read_wide_z_opt(name, MAX_STR),
        level,
        printers,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumPrintersA(
    flags: u32,
    name: LPSTR,
    level: u32,
    printers: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_printers_impl(
        flags,
        read_ansi_z_opt(name, MAX_STR),
        level,
        printers,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

unsafe fn get_printer_impl(
    printer: HANDLE,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    if out_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    let Some(elem_sz) = printer_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(p) = st.find_printer(printer_name).cloned() else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let c_jobs = st.count_jobs_for(&p.name);
    drop(st);

    let mut packed = PackedBuf::new(elem_sz, out_buf as usize);
    let r = if wide {
        pack_printer_info_w(&p, c_jobs, level, &mut packed, 0)
    } else {
        pack_printer_info_a(&p, c_jobs, level, &mut packed, 0)
    };
    if let Err(e) = r {
        set_last_error(e);
        return FALSE;
    }
    packed.commit(out_buf, cb_buf, pcb_needed, None)
}

pub unsafe extern "win64" fn GetPrinterW(
    printer: HANDLE,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_printer_impl(printer, level, out_buf, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn GetPrinterA(
    printer: HANDLE,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_printer_impl(printer, level, out_buf, cb_buf, pcb_needed, false)
}

pub unsafe extern "win64" fn SetPrinterW(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    command: u32,
) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    if st.find_printer(&pname).is_none() {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if command != 0 {
        match command {
            PRINTER_CONTROL_PAUSE => {
                if let Some(p) = st.find_printer_mut(&pname) {
                    p.status |= PRINTER_STATUS_PAUSED;
                }
            }
            PRINTER_CONTROL_RESUME => {
                if let Some(p) = st.find_printer_mut(&pname) {
                    p.status &= !PRINTER_STATUS_PAUSED;
                }
            }
            PRINTER_CONTROL_PURGE => {
                st.jobs.retain(|j| !j.printer_name.eq_ignore_ascii_case(&pname));
            }
            PRINTER_CONTROL_SET_STATUS => {
                if level == 0 {
                    if let Some(p) = st.find_printer_mut(&pname) {
                        p.status = data as usize as u32;
                    }
                }
            }
            _ => {
                set_last_error(ERROR_INVALID_PRINTER_COMMAND);
                return FALSE;
            }
        }
        if level == 0 {
            return TRUE;
        }
    }
    if data.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match level {
        0 => TRUE,
        2 => {
            let info = std::ptr::read_unaligned(data as *const PRINTER_INFO_2W);
            let new_name = read_wide_z_opt(info.pPrinterName, MAX_STR).filter(|s| !s.is_empty());
            let new_share = read_wide_z_opt(info.pShareName, MAX_STR);
            let new_port = read_wide_z_opt(info.pPortName, MAX_STR);
            let new_driver = read_wide_z_opt(info.pDriverName, MAX_STR);
            let new_comment = read_wide_z_opt(info.pComment, MAX_STR);
            let new_loc = read_wide_z_opt(info.pLocation, MAX_STR);
            let new_proc = read_wide_z_opt(info.pPrintProcessor, MAX_STR);
            let new_dt = read_wide_z_opt(info.pDatatype, MAX_STR);
            let new_dm = read_devmode_w_unaligned(info.pDevMode);
            if let Some(p) = st.find_printer_mut(&pname) {
                if let Some(n) = new_name {
                    p.name = n;
                }
                if let Some(s) = new_share {
                    p.share_name = s;
                }
                if let Some(port) = new_port.filter(|s| !s.is_empty()) {
                    p.port_name = port;
                }
                if let Some(drv) = new_driver.filter(|s| !s.is_empty()) {
                    p.driver_name = drv;
                }
                if let Some(c) = new_comment {
                    p.comment = c;
                }
                if let Some(l) = new_loc {
                    p.location = l;
                }
                if let Some(pr) = new_proc.filter(|s| !s.is_empty()) {
                    p.print_processor = pr;
                }
                if let Some(dt) = new_dt.filter(|s| !s.is_empty()) {
                    p.datatype = dt;
                }
                if let Some(dm) = new_dm {
                    merge_devmode_w(&mut p.devmode, &dm);
                }
                p.attributes = info.Attributes;
                p.priority = info.Priority;
                p.default_priority = info.DefaultPriority;
                p.start_time = info.StartTime;
                p.until_time = info.UntilTime;
            }
            TRUE
        }
        3 | 7 => TRUE,
        4 => {
            let info = std::ptr::read_unaligned(data as *const PRINTER_INFO_4W);
            if let Some(p) = st.find_printer_mut(&pname) {
                if let Some(n) = read_wide_z_opt(info.pPrinterName, MAX_STR).filter(|s| !s.is_empty()) {
                    p.name = n;
                }
                p.attributes = info.Attributes;
            }
            TRUE
        }
        5 => {
            let info = std::ptr::read_unaligned(data as *const PRINTER_INFO_5W);
            if let Some(p) = st.find_printer_mut(&pname) {
                if let Some(port) = read_wide_z_opt(info.pPortName, MAX_STR).filter(|s| !s.is_empty()) {
                    p.port_name = port;
                }
                p.attributes = info.Attributes;
            }
            TRUE
        }
        6 => {
            let info = std::ptr::read_unaligned(data as *const PRINTER_INFO_6);
            if let Some(p) = st.find_printer_mut(&pname) {
                p.status = info.dwStatus;
            }
            TRUE
        }
        8 | 9 => {
            let info = std::ptr::read_unaligned(data as *const PRINTER_INFO_8W);
            if let Some(dm) = read_devmode_w_unaligned(info.pDevMode) {
                if let Some(p) = st.find_printer_mut(&pname) {
                    merge_devmode_w(&mut p.devmode, &dm);
                }
            }
            TRUE
        }
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetPrinterA(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    command: u32,
) -> BOOL {
    if level == 0 || level == 3 || level == 6 || level == 7 || data.is_null() {
        return SetPrinterW(printer, level, data, command);
    }
    match level {
        2 => {
            let a = std::ptr::read_unaligned(data as *const PRINTER_INFO_2A);
            let mut s_srv = read_ansi_z_opt(a.pServerName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_name = read_ansi_z_opt(a.pPrinterName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_share = read_ansi_z_opt(a.pShareName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_port = read_ansi_z_opt(a.pPortName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_drv = read_ansi_z_opt(a.pDriverName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_cmt = read_ansi_z_opt(a.pComment, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_loc = read_ansi_z_opt(a.pLocation, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_sep = read_ansi_z_opt(a.pSepFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_proc = read_ansi_z_opt(a.pPrintProcessor, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_dt = read_ansi_z_opt(a.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_par = read_ansi_z_opt(a.pParameters, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut dm_w = read_devmode_a_unaligned(a.pDevMode).map(|d| devmode_a_to_w(&d));
            let mut w = PRINTER_INFO_2W {
                pServerName: s_srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pPrinterName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pShareName: s_share.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pPortName: s_port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pDriverName: s_drv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pComment: s_cmt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pLocation: s_loc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pDevMode: dm_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
                pSepFile: s_sep.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pPrintProcessor: s_proc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pDatatype: s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pParameters: s_par.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pSecurityDescriptor: a.pSecurityDescriptor,
                Attributes: a.Attributes,
                Priority: a.Priority,
                DefaultPriority: a.DefaultPriority,
                StartTime: a.StartTime,
                UntilTime: a.UntilTime,
                Status: a.Status,
                cJobs: a.cJobs,
                AveragePPM: a.AveragePPM,
            };
            SetPrinterW(printer, 2, &mut w as *mut PRINTER_INFO_2W as *mut u8, command)
        }
        4 => {
            let a = std::ptr::read_unaligned(data as *const PRINTER_INFO_4A);
            let mut s_name = read_ansi_z_opt(a.pPrinterName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_srv = read_ansi_z_opt(a.pServerName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut w = PRINTER_INFO_4W {
                pPrinterName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pServerName: s_srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                Attributes: a.Attributes,
            };
            SetPrinterW(printer, 4, &mut w as *mut PRINTER_INFO_4W as *mut u8, command)
        }
        5 => {
            let a = std::ptr::read_unaligned(data as *const PRINTER_INFO_5A);
            let mut s_name = read_ansi_z_opt(a.pPrinterName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_port = read_ansi_z_opt(a.pPortName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut w = PRINTER_INFO_5W {
                pPrinterName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pPortName: s_port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                Attributes: a.Attributes,
                DeviceNotSelectedTimeout: a.DeviceNotSelectedTimeout,
                TransmissionRetryTimeout: a.TransmissionRetryTimeout,
            };
            SetPrinterW(printer, 5, &mut w as *mut PRINTER_INFO_5W as *mut u8, command)
        }
        8 | 9 => {
            let a = std::ptr::read_unaligned(data as *const PRINTER_INFO_8A);
            let mut dm_w = read_devmode_a_unaligned(a.pDevMode).map(|d| devmode_a_to_w(&d));
            let mut w = PRINTER_INFO_8W {
                pDevMode: dm_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
            };
            SetPrinterW(printer, level, &mut w as *mut PRINTER_INFO_8W as *mut u8, command)
        }
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn AddPrinterW(
    server: LPWSTR,
    level: u32,
    p_printer: *mut u8,
) -> HANDLE {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    if level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return std::ptr::null_mut();
    }
    if p_printer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let info = std::ptr::read_unaligned(p_printer as *const PRINTER_INFO_2W);
    let Some(name) = read_wide_z_opt(info.pPrinterName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return std::ptr::null_mut();
    };
    let port_name = read_wide_z_opt(info.pPortName, MAX_STR).unwrap_or_else(|| DEFAULT_PORT_NAME.to_string());
    let driver_name = read_wide_z_opt(info.pDriverName, MAX_STR).unwrap_or_else(|| DEFAULT_DRIVER_NAME.to_string());
    let print_processor =
        read_wide_z_opt(info.pPrintProcessor, MAX_STR).unwrap_or_else(|| DEFAULT_PRINT_PROCESSOR.to_string());
    let datatype = read_wide_z_opt(info.pDatatype, MAX_STR)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_DATATYPE.to_string());
    let mut dm = default_devmode_w(&name);
    if let Some(in_dm) = read_devmode_w_unaligned(info.pDevMode) {
        merge_devmode_w(&mut dm, &in_dm);
    }

    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.find_printer(&name).is_some() {
        set_last_error(ERROR_PRINTER_ALREADY_EXISTS);
        return std::ptr::null_mut();
    }
    let rec = PrinterRecord {
        name: name.clone(),
        server_name: read_wide_z_opt(info.pServerName, MAX_STR).unwrap_or_default(),
        share_name: read_wide_z_opt(info.pShareName, MAX_STR).unwrap_or_default(),
        port_name,
        driver_name,
        comment: read_wide_z_opt(info.pComment, MAX_STR).unwrap_or_default(),
        location: read_wide_z_opt(info.pLocation, MAX_STR).unwrap_or_default(),
        sep_file: read_wide_z_opt(info.pSepFile, MAX_STR).unwrap_or_default(),
        print_processor,
        datatype: datatype.clone(),
        parameters: read_wide_z_opt(info.pParameters, MAX_STR).unwrap_or_default(),
        attributes: info.Attributes | PRINTER_ATTRIBUTE_LOCAL,
        priority: if info.Priority == 0 { 1 } else { info.Priority },
        default_priority: if info.DefaultPriority == 0 { 1 } else { info.DefaultPriority },
        start_time: info.StartTime,
        until_time: info.UntilTime,
        status: info.Status,
        average_ppm: info.AveragePPM,
        devmode: dm,
        data_keys: BTreeMap::new(),
    };
    st.printers.push(rec);
    if st.default_printer.is_none() {
        st.default_printer = Some(name.clone());
    }
    st.alloc_handle(OpenHandleKind::Printer {
        printer_name: name,
        datatype,
        devmode: dm,
        active_job: None,
    })
}

pub unsafe extern "win64" fn AddPrinterA(
    server: LPSTR,
    level: u32,
    p_printer: *mut u8,
) -> HANDLE {
    if level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return std::ptr::null_mut();
    }
    if p_printer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut srv_w = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a = std::ptr::read_unaligned(p_printer as *const PRINTER_INFO_2A);
    let mut s_srv = read_ansi_z_opt(a.pServerName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_name = read_ansi_z_opt(a.pPrinterName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_share = read_ansi_z_opt(a.pShareName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_port = read_ansi_z_opt(a.pPortName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_drv = read_ansi_z_opt(a.pDriverName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_cmt = read_ansi_z_opt(a.pComment, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_loc = read_ansi_z_opt(a.pLocation, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_sep = read_ansi_z_opt(a.pSepFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_proc = read_ansi_z_opt(a.pPrintProcessor, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_dt = read_ansi_z_opt(a.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_par = read_ansi_z_opt(a.pParameters, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut dm_w = read_devmode_a_unaligned(a.pDevMode).map(|d| devmode_a_to_w(&d));
    let mut w = PRINTER_INFO_2W {
        pServerName: s_srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pPrinterName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pShareName: s_share.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pPortName: s_port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDriverName: s_drv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pComment: s_cmt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pLocation: s_loc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDevMode: dm_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
        pSepFile: s_sep.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pPrintProcessor: s_proc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDatatype: s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pParameters: s_par.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pSecurityDescriptor: a.pSecurityDescriptor,
        Attributes: a.Attributes,
        Priority: a.Priority,
        DefaultPriority: a.DefaultPriority,
        StartTime: a.StartTime,
        UntilTime: a.UntilTime,
        Status: a.Status,
        cJobs: a.cJobs,
        AveragePPM: a.AveragePPM,
    };
    AddPrinterW(
        srv_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        2,
        &mut w as *mut PRINTER_INFO_2W as *mut u8,
    )
}

pub unsafe extern "win64" fn DeletePrinter(printer: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    let before = st.printers.len();
    st.printers.retain(|p| !p.name.eq_ignore_ascii_case(&pname));
    if st.printers.len() == before {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return FALSE;
    }
    if st
        .default_printer
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(&pname))
    {
        st.default_printer = st.printers.first().map(|p| p.name.clone());
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Document / Page / Write / Read / Seek / Abort / AddJob / ScheduleJob / Jobs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn StartDocPrinterW(
    printer: HANDLE,
    level: u32,
    p_doc_info: *mut u8,
) -> u32 {
    if level != 1 && level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return 0;
    }
    let (doc_name, output_file, datatype) = if p_doc_info.is_null() {
        ("Untitled".to_string(), None, None)
    } else {
        let info = std::ptr::read_unaligned(p_doc_info as *const DOC_INFO_1W);
        (
            read_wide_z_opt(info.pDocName, MAX_STR)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Untitled".to_string()),
            read_wide_z_opt(info.pOutputFile, MAX_STR).filter(|s| !s.is_empty()),
            read_wide_z_opt(info.pDatatype, MAX_STR).filter(|s| !s.is_empty()),
        )
    };

    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    match h.kind.clone() {
        OpenHandleKind::Printer {
            printer_name,
            datatype: h_dt,
            devmode,
            ..
        } => {
            let (proc_name, drv_name) = st
                .find_printer(&printer_name)
                .map(|p| (p.print_processor.clone(), p.driver_name.clone()))
                .unwrap_or_else(|| (DEFAULT_PRINT_PROCESSOR.to_string(), DEFAULT_DRIVER_NAME.to_string()));
            let job_id = st.alloc_job_id();
            let pos = st.count_jobs_for(&printer_name) + 1;
            let job = JobRecord {
                id: job_id,
                printer_name: printer_name.clone(),
                document: doc_name,
                output_file,
                datatype: datatype.unwrap_or(h_dt),
                user_name: "User".to_string(),
                machine_name: local_computer_name(),
                print_processor: proc_name,
                driver_name: drv_name,
                status: JOB_STATUS_SPOOLING,
                status_text: String::new(),
                priority: 1,
                position: pos,
                total_pages: 0,
                pages_printed: 0,
                submitted: current_system_time(),
                devmode,
                spool_path: None,
                data: Vec::new(),
                cursor: 0,
                in_page: false,
                ended: false,
            };
            st.jobs.push(job);
            if let Some(OpenHandle {
                kind: OpenHandleKind::Printer { active_job, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                *active_job = Some(job_id);
            }
            job_id
        }
        OpenHandleKind::Port { .. } => {
            if let Some(OpenHandle {
                kind: OpenHandleKind::Port { active_output, buffer, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                *active_output = output_file;
                buffer.clear();
            }
            1
        }
        _ => {
            set_last_error(err::ERROR_INVALID_HANDLE);
            0
        }
    }
}

pub unsafe extern "win64" fn StartDocPrinterA(
    printer: HANDLE,
    level: u32,
    p_doc_info: *mut u8,
) -> u32 {
    if level != 1 && level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return 0;
    }
    if p_doc_info.is_null() {
        return StartDocPrinterW(printer, level, std::ptr::null_mut());
    }
    let a = std::ptr::read_unaligned(p_doc_info as *const DOC_INFO_1A);
    let mut s_doc = read_ansi_z_opt(a.pDocName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_out = read_ansi_z_opt(a.pOutputFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_dt = read_ansi_z_opt(a.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w = DOC_INFO_1W {
        pDocName: s_doc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pOutputFile: s_out.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDatatype: s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    };
    StartDocPrinterW(printer, 1, &mut w as *mut DOC_INFO_1W as *mut u8)
}

pub unsafe extern "win64" fn StartPagePrinter(printer: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { active_job, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(job_id) = *active_job else {
        set_last_error(ERROR_SPL_NO_STARTDOC);
        return FALSE;
    };
    if let Some(j) = st.jobs.iter_mut().find(|j| j.id == job_id) {
        j.in_page = true;
        j.total_pages = j.total_pages.saturating_add(1);
        TRUE
    } else {
        set_last_error(ERROR_SPL_NO_STARTDOC);
        FALSE
    }
}

pub unsafe extern "win64" fn EndPagePrinter(printer: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { active_job, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(job_id) = *active_job else {
        set_last_error(ERROR_SPL_NO_STARTDOC);
        return FALSE;
    };
    if let Some(j) = st.jobs.iter_mut().find(|j| j.id == job_id) {
        j.in_page = false;
        j.pages_printed = j.pages_printed.saturating_add(1);
        TRUE
    } else {
        set_last_error(ERROR_SPL_NO_STARTDOC);
        FALSE
    }
}

pub unsafe extern "win64" fn WritePrinter(
    printer: HANDLE,
    p_buf: LPVOID,
    cb_buf: u32,
    pc_written: *mut u32,
) -> BOOL {
    if pc_written.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pc_written, 0);
    if cb_buf > 0 && p_buf.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let slice = if cb_buf == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(p_buf as *const u8, cb_buf as usize)
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match h.kind {
        OpenHandleKind::Printer { active_job, .. } => {
            let Some(job_id) = active_job else {
                set_last_error(ERROR_SPL_NO_STARTDOC);
                return FALSE;
            };
            let Some(j) = st.jobs.iter_mut().find(|j| j.id == job_id) else {
                set_last_error(ERROR_SPL_NO_STARTDOC);
                return FALSE;
            };
            j.data.extend_from_slice(slice);
            std::ptr::write_unaligned(pc_written, cb_buf);
            TRUE
        }
        OpenHandleKind::Port { .. } => {
            if let Some(OpenHandle {
                kind: OpenHandleKind::Port { buffer, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                buffer.extend_from_slice(slice);
            }
            std::ptr::write_unaligned(pc_written, cb_buf);
            TRUE
        }
        _ => {
            set_last_error(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EndDocPrinter(printer: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let flush_req: Option<(String, Vec<u8>)> = match h.kind {
        OpenHandleKind::Printer { active_job, .. } => {
            let Some(job_id) = active_job else {
                set_last_error(ERROR_SPL_NO_STARTDOC);
                return FALSE;
            };
            let req = if let Some(j) = st.jobs.iter_mut().find(|j| j.id == job_id) {
                j.status = JOB_STATUS_PRINTED;
                j.ended = true;
                j.in_page = false;
                j.output_file.clone().map(|path| (path, j.data.clone()))
            } else {
                None
            };
            if let Some(OpenHandle {
                kind: OpenHandleKind::Printer { active_job, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                *active_job = None;
            }
            req
        }
        OpenHandleKind::Port { .. } => {
            if let Some(OpenHandle {
                kind: OpenHandleKind::Port { active_output, buffer, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                let data = std::mem::take(buffer);
                active_output.take().map(|p| (p, data))
            } else {
                None
            }
        }
        _ => {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
    };
    drop(st);
    if let Some((path, data)) = flush_req {
        flush_job_to_output_file(&path, &data);
    }
    TRUE
}

pub unsafe extern "win64" fn AbortPrinter(printer: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { active_job, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(job_id) = *active_job else {
        set_last_error(ERROR_SPL_NO_STARTDOC);
        return FALSE;
    };
    st.jobs.retain(|j| j.id != job_id);
    if let Some(OpenHandle {
        kind: OpenHandleKind::Printer { active_job, .. },
    }) = st.handles.get_mut(&(printer as usize))
    {
        *active_job = None;
    }
    TRUE
}

pub unsafe extern "win64" fn ReadPrinter(
    printer: HANDLE,
    p_buf: LPVOID,
    cb_buf: u32,
    p_bytes_read: *mut u32,
) -> BOOL {
    if p_bytes_read.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_bytes_read, 0);
    if cb_buf > 0 && p_buf.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let chunk: Vec<u8> = match h.kind {
        OpenHandleKind::Job { job_id, cursor, .. } => {
            let Some(j) = st.jobs.iter().find(|j| j.id == job_id) else {
                return TRUE;
            };
            let avail = j.data.len().saturating_sub(cursor);
            let n = avail.min(cb_buf as usize);
            let out = j.data[cursor..cursor + n].to_vec();
            if let Some(OpenHandle {
                kind: OpenHandleKind::Job { cursor: c, .. },
            }) = st.handles.get_mut(&(printer as usize))
            {
                *c += n;
            }
            out
        }
        OpenHandleKind::Printer { active_job: Some(job_id), .. } => {
            let Some(j) = st.jobs.iter_mut().find(|j| j.id == job_id) else {
                return TRUE;
            };
            let avail = j.data.len().saturating_sub(j.cursor);
            let n = avail.min(cb_buf as usize);
            let out = j.data[j.cursor..j.cursor + n].to_vec();
            j.cursor += n;
            out
        }
        _ => Vec::new(),
    };
    drop(st);
    if !chunk.is_empty() {
        std::ptr::copy_nonoverlapping(chunk.as_ptr(), p_buf as *mut u8, chunk.len());
    }
    std::ptr::write_unaligned(p_bytes_read, chunk.len() as u32);
    TRUE
}

pub unsafe extern "win64" fn SeekPrinter(
    printer: HANDLE,
    distance: i64,
    new_pos: *mut i64,
    move_method: u32,
    _b_write: BOOL,
) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let (cur, len, target_job_id, is_job_handle) = match h.kind {
        OpenHandleKind::Job { job_id, cursor, .. } => {
            let len = st.jobs.iter().find(|j| j.id == job_id).map_or(0, |j| j.data.len());
            (cursor, len, job_id, true)
        }
        OpenHandleKind::Printer { active_job: Some(job_id), .. } => {
            let Some(j) = st.jobs.iter().find(|j| j.id == job_id) else {
                set_last_error(ERROR_SPL_NO_STARTDOC);
                return FALSE;
            };
            (j.cursor, j.data.len(), job_id, false)
        }
        _ => {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
    };
    let base: i64 = match move_method {
        0 => 0,          // FILE_BEGIN
        1 => cur as i64, // FILE_CURRENT
        2 => len as i64, // FILE_END
        _ => {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    let pos = base.saturating_add(distance);
    if pos < 0 {
        set_last_error(err::ERROR_NEGATIVE_SEEK);
        return FALSE;
    }
    let pos_u = (pos as usize).min(len);
    if is_job_handle {
        if let Some(OpenHandle {
            kind: OpenHandleKind::Job { cursor, .. },
        }) = st.handles.get_mut(&(printer as usize))
        {
            *cursor = pos_u;
        }
    } else if let Some(j) = st.jobs.iter_mut().find(|j| j.id == target_job_id) {
        j.cursor = pos_u;
    }
    if !new_pos.is_null() {
        std::ptr::write_unaligned(new_pos, pos_u as i64);
    }
    TRUE
}

unsafe fn add_job_impl(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle {
        kind: OpenHandleKind::Printer { ref printer_name, ref datatype, devmode, .. },
    }) = st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    let dt = datatype.clone();
    let dm = *devmode;
    let job_id = st.next_job_id;
    let spool_path = format!(r"{}\{job_id:05}.SPL", spool_directory_win());
    let elem_sz = if wide {
        std::mem::size_of::<ADDJOB_INFO_1W>()
    } else {
        std::mem::size_of::<ADDJOB_INFO_1A>()
    };
    let mut packed = PackedBuf::new(elem_sz, data as usize);
    if wide {
        let info = ADDJOB_INFO_1W { Path: packed.push_wide(&spool_path), JobId: job_id };
        packed.write_header_struct(0, &info);
    } else {
        let info = ADDJOB_INFO_1A { Path: packed.push_ansi(&spool_path), JobId: job_id };
        packed.write_header_struct(0, &info);
    }
    let needed = packed.total_len();
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, needed as u32);
    }
    if data.is_null() || (cb_buf as usize) < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let allocated_id = st.alloc_job_id();
    let (proc_name, drv_name) = st
        .find_printer(&pname)
        .map(|p| (p.print_processor.clone(), p.driver_name.clone()))
        .unwrap_or_else(|| (DEFAULT_PRINT_PROCESSOR.to_string(), DEFAULT_DRIVER_NAME.to_string()));
    let pos = st.count_jobs_for(&pname) + 1;
    st.jobs.push(JobRecord {
        id: allocated_id,
        printer_name: pname,
        document: "Local Downlevel Document".to_string(),
        output_file: None,
        datatype: dt,
        user_name: "User".to_string(),
        machine_name: local_computer_name(),
        print_processor: proc_name,
        driver_name: drv_name,
        status: JOB_STATUS_SPOOLING,
        status_text: String::new(),
        priority: 1,
        position: pos,
        total_pages: 0,
        pages_printed: 0,
        submitted: current_system_time(),
        devmode: dm,
        spool_path: Some(spool_path.clone()),
        data: Vec::new(),
        cursor: 0,
        in_page: false,
        ended: false,
    });
    drop(st);

    if let Some(host_spool) = crate::path::to_host(&spool_path) {
        if let Some(parent) = host_spool.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::OpenOptions::new().create(true).write(true).open(&host_spool);
    }

    packed.commit(data, cb_buf, pcb_needed, None)
}

pub unsafe extern "win64" fn AddJobW(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    add_job_impl(printer, level, data, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn AddJobA(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    add_job_impl(printer, level, data, cb_buf, pcb_needed, false)
}

pub unsafe extern "win64" fn ScheduleJob(printer: HANDLE, job_id: u32) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    let Some(j) = st
        .jobs
        .iter_mut()
        .find(|j| j.id == job_id && j.printer_name.eq_ignore_ascii_case(&pname))
    else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Some(ref sp) = j.spool_path {
        if let Some(host) = crate::path::to_host(sp) {
            if let Ok(bytes) = std::fs::read(&host) {
                j.data = bytes;
            }
        }
    }
    j.status = JOB_STATUS_PRINTED;
    j.ended = true;
    TRUE
}

unsafe fn enum_jobs_impl(
    printer: HANDLE,
    first_job: u32,
    no_jobs: u32,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    let Some(elem_sz) = job_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let matching: Vec<JobRecord> = st
        .jobs
        .iter()
        .filter(|j| j.printer_name.eq_ignore_ascii_case(printer_name) && (j.status & JOB_STATUS_DELETED) == 0)
        .skip(first_job as usize)
        .take(no_jobs as usize)
        .cloned()
        .collect();
    drop(st);

    let mut packed = PackedBuf::new(matching.len() * elem_sz, out_buf as usize);
    for (i, j) in matching.iter().enumerate() {
        let r = if wide {
            pack_job_w(j, level, &mut packed, i)
        } else {
            pack_job_a(j, level, &mut packed, i)
        };
        if let Err(e) = r {
            set_last_error(e);
            return FALSE;
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, matching.len() as u32)))
}

pub unsafe extern "win64" fn EnumJobsW(
    printer: HANDLE,
    first_job: u32,
    no_jobs: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_jobs_impl(printer, first_job, no_jobs, level, p_job, cb_buf, pcb_needed, pc_returned, true)
}

pub unsafe extern "win64" fn EnumJobsA(
    printer: HANDLE,
    first_job: u32,
    no_jobs: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_jobs_impl(printer, first_job, no_jobs, level, p_job, cb_buf, pcb_needed, pc_returned, false)
}

unsafe fn get_job_impl(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    let Some(elem_sz) = job_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(j) = st
        .jobs
        .iter()
        .find(|j| j.id == job_id && j.printer_name.eq_ignore_ascii_case(printer_name))
        .cloned()
    else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    drop(st);

    let mut packed = PackedBuf::new(elem_sz, out_buf as usize);
    let r = if wide {
        pack_job_w(&j, level, &mut packed, 0)
    } else {
        pack_job_a(&j, level, &mut packed, 0)
    };
    if let Err(e) = r {
        set_last_error(e);
        return FALSE;
    }
    packed.commit(out_buf, cb_buf, pcb_needed, None)
}

pub unsafe extern "win64" fn GetJobW(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_job_impl(printer, job_id, level, p_job, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn GetJobA(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_job_impl(printer, job_id, level, p_job, cb_buf, pcb_needed, false)
}

pub unsafe extern "win64" fn SetJobW(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    command: u32,
) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pname = printer_name.clone();
    let Some(pos) = st
        .jobs
        .iter()
        .position(|j| j.id == job_id && j.printer_name.eq_ignore_ascii_case(&pname))
    else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if level != 0 && !p_job.is_null() {
        match level {
            1 => {
                let info = std::ptr::read_unaligned(p_job as *const JOB_INFO_1W);
                let j = &mut st.jobs[pos];
                if let Some(doc) = read_wide_z_opt(info.pDocument, MAX_STR).filter(|s| !s.is_empty()) {
                    j.document = doc;
                }
                if let Some(dt) = read_wide_z_opt(info.pDatatype, MAX_STR).filter(|s| !s.is_empty()) {
                    j.datatype = dt;
                }
                if info.Priority != 0 {
                    j.priority = info.Priority;
                }
            }
            2 => {
                let info = std::ptr::read_unaligned(p_job as *const JOB_INFO_2W);
                let j = &mut st.jobs[pos];
                if let Some(doc) = read_wide_z_opt(info.pDocument, MAX_STR).filter(|s| !s.is_empty()) {
                    j.document = doc;
                }
                if let Some(dt) = read_wide_z_opt(info.pDatatype, MAX_STR).filter(|s| !s.is_empty()) {
                    j.datatype = dt;
                }
                if let Some(dm) = read_devmode_w_unaligned(info.pDevMode) {
                    merge_devmode_w(&mut j.devmode, &dm);
                }
                if info.Priority != 0 {
                    j.priority = info.Priority;
                }
            }
            _ => {
                set_last_error(ERROR_INVALID_LEVEL);
                return FALSE;
            }
        }
    }
    match command {
        0 => {}
        JOB_CONTROL_PAUSE => st.jobs[pos].status |= JOB_STATUS_PAUSED,
        JOB_CONTROL_RESUME => st.jobs[pos].status &= !JOB_STATUS_PAUSED,
        JOB_CONTROL_CANCEL | JOB_CONTROL_DELETE => {
            st.jobs.remove(pos);
        }
        JOB_CONTROL_RESTART => {
            st.jobs[pos].status |= JOB_STATUS_RESTART;
            st.jobs[pos].cursor = 0;
        }
        JOB_CONTROL_SENT_TO_PRINTER | JOB_CONTROL_LAST_PAGE_EJECTED => {
            st.jobs[pos].status |= JOB_STATUS_PRINTED;
        }
        _ => {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn SetJobA(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    command: u32,
) -> BOOL {
    if level == 0 || p_job.is_null() {
        return SetJobW(printer, job_id, level, p_job, command);
    }
    match level {
        1 => {
            let a = std::ptr::read_unaligned(p_job as *const JOB_INFO_1A);
            let mut s_doc = read_ansi_z_opt(a.pDocument, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_dt = read_ansi_z_opt(a.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut w = JOB_INFO_1W {
                JobId: a.JobId,
                pPrinterName: std::ptr::null_mut(),
                pMachineName: std::ptr::null_mut(),
                pUserName: std::ptr::null_mut(),
                pDocument: s_doc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pDatatype: s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pStatus: std::ptr::null_mut(),
                Status: a.Status,
                Priority: a.Priority,
                Position: a.Position,
                TotalPages: a.TotalPages,
                PagesPrinted: a.PagesPrinted,
                Submitted: a.Submitted,
            };
            SetJobW(printer, job_id, 1, &mut w as *mut JOB_INFO_1W as *mut u8, command)
        }
        2 => {
            let a = std::ptr::read_unaligned(p_job as *const JOB_INFO_2A);
            let mut s_doc = read_ansi_z_opt(a.pDocument, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut s_dt = read_ansi_z_opt(a.pDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
            let mut dm_w = read_devmode_a_unaligned(a.pDevMode).map(|d| devmode_a_to_w(&d));
            let mut w = JOB_INFO_2W {
                JobId: a.JobId,
                pPrinterName: std::ptr::null_mut(),
                pMachineName: std::ptr::null_mut(),
                pUserName: std::ptr::null_mut(),
                pDocument: s_doc.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pNotifyName: std::ptr::null_mut(),
                pDatatype: s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
                pPrintProcessor: std::ptr::null_mut(),
                pParameters: std::ptr::null_mut(),
                pDriverName: std::ptr::null_mut(),
                pDevMode: dm_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
                pStatus: std::ptr::null_mut(),
                pSecurityDescriptor: std::ptr::null_mut(),
                Status: a.Status,
                Priority: a.Priority,
                Position: a.Position,
                StartTime: a.StartTime,
                UntilTime: a.UntilTime,
                TotalPages: a.TotalPages,
                Size: a.Size,
                Submitted: a.Submitted,
                Time: a.Time,
                PagesPrinted: a.PagesPrinted,
            };
            SetJobW(printer, job_id, 2, &mut w as *mut JOB_INFO_2W as *mut u8, command)
        }
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            FALSE
        }
    }
}

// ---------------------------------------------------------------------------
// Forms (EnumForms / GetForm / AddForm / SetForm / DeleteForm)
// ---------------------------------------------------------------------------

unsafe fn enum_forms_impl(
    printer: HANDLE,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    let elem_sz = match (level, wide) {
        (1, true) => std::mem::size_of::<FORM_INFO_1W>(),
        (1, false) => std::mem::size_of::<FORM_INFO_1A>(),
        (2, true) => std::mem::size_of::<FORM_INFO_2W>(),
        (2, false) => std::mem::size_of::<FORM_INFO_2A>(),
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            return FALSE;
        }
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let forms = st.forms.clone();
    drop(st);

    let mut packed = PackedBuf::new(forms.len() * elem_sz, out_buf as usize);
    for (i, f) in forms.iter().enumerate() {
        let r = if wide {
            pack_form_w(f, level, &mut packed, i)
        } else {
            pack_form_a(f, level, &mut packed, i)
        };
        if let Err(e) = r {
            set_last_error(e);
            return FALSE;
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, forms.len() as u32)))
}

pub unsafe extern "win64" fn EnumFormsW(
    printer: HANDLE,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_forms_impl(printer, level, p_form, cb_buf, pcb_needed, pc_returned, true)
}

pub unsafe extern "win64" fn EnumFormsA(
    printer: HANDLE,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_forms_impl(printer, level, p_form, cb_buf, pcb_needed, pc_returned, false)
}

unsafe fn get_form_impl(
    printer: HANDLE,
    form_name: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    let Some(name) = form_name.filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    let elem_sz = match (level, wide) {
        (1, true) => std::mem::size_of::<FORM_INFO_1W>(),
        (1, false) => std::mem::size_of::<FORM_INFO_1A>(),
        (2, true) => std::mem::size_of::<FORM_INFO_2W>(),
        (2, false) => std::mem::size_of::<FORM_INFO_2A>(),
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            return FALSE;
        }
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(f) = st.forms.iter().find(|f| f.name.eq_ignore_ascii_case(&name)).cloned() else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    drop(st);

    let mut packed = PackedBuf::new(elem_sz, out_buf as usize);
    let r = if wide {
        pack_form_w(&f, level, &mut packed, 0)
    } else {
        pack_form_a(&f, level, &mut packed, 0)
    };
    if let Err(e) = r {
        set_last_error(e);
        return FALSE;
    }
    packed.commit(out_buf, cb_buf, pcb_needed, None)
}

pub unsafe extern "win64" fn GetFormW(
    printer: HANDLE,
    form_name: LPWSTR,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_form_impl(printer, read_wide_z_opt(form_name, MAX_STR), level, p_form, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn GetFormA(
    printer: HANDLE,
    form_name: LPSTR,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_form_impl(printer, read_ansi_z_opt(form_name, MAX_STR), level, p_form, cb_buf, pcb_needed, false)
}

fn validate_form_dims(size: SIZEL, area: RECTL) -> bool {
    size.cx > 0
        && size.cy > 0
        && area.left >= 0
        && area.top >= 0
        && area.right > area.left
        && area.bottom > area.top
        && area.right <= size.cx
        && area.bottom <= size.cy
}

pub unsafe extern "win64" fn AddFormW(printer: HANDLE, level: u32, p_form: *mut u8) -> BOOL {
    if level != 1 && level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if p_form.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let f1 = std::ptr::read_unaligned(p_form as *const FORM_INFO_1W);
    let Some(name) = read_wide_z_opt(f1.pName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    if !validate_form_dims(f1.Size, f1.ImageableArea) {
        set_last_error(ERROR_INVALID_FORM_SIZE);
        return FALSE;
    }
    let (keyword, display_name) = if level == 2 {
        let f2 = std::ptr::read_unaligned(p_form as *const FORM_INFO_2W);
        (
            read_ansi_z_opt(f2.pKeyword, MAX_STR).unwrap_or_else(|| name.clone()),
            read_wide_z_opt(f2.pDisplayName, MAX_STR).unwrap_or_else(|| name.clone()),
        )
    } else {
        (name.clone(), name.clone())
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if st.forms.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
        set_last_error(err::ERROR_FILE_EXISTS);
        return FALSE;
    }
    st.forms.push(FormRecord {
        name,
        flags: if f1.Flags == FORM_PRINTER { FORM_PRINTER } else { FORM_USER },
        size: f1.Size,
        imageable_area: f1.ImageableArea,
        keyword,
        display_name,
    });
    TRUE
}

pub unsafe extern "win64" fn AddFormA(printer: HANDLE, level: u32, p_form: *mut u8) -> BOOL {
    if level != 1 && level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if p_form.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let a1 = std::ptr::read_unaligned(p_form as *const FORM_INFO_1A);
    let mut s_name = read_ansi_z_opt(a1.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w1 = FORM_INFO_1W {
        Flags: a1.Flags,
        pName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        Size: a1.Size,
        ImageableArea: a1.ImageableArea,
    };
    AddFormW(printer, 1, &mut w1 as *mut FORM_INFO_1W as *mut u8)
}

pub unsafe extern "win64" fn SetFormW(
    printer: HANDLE,
    form_name: LPWSTR,
    level: u32,
    p_form: *mut u8,
) -> BOOL {
    if level != 1 && level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if p_form.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(name) = read_wide_z_opt(form_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    let f1 = std::ptr::read_unaligned(p_form as *const FORM_INFO_1W);
    if !validate_form_dims(f1.Size, f1.ImageableArea) {
        set_last_error(ERROR_INVALID_FORM_SIZE);
        return FALSE;
    }
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(existing) = st.forms.iter_mut().find(|f| f.name.eq_ignore_ascii_case(&name)) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    if existing.flags == FORM_BUILTIN {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    existing.size = f1.Size;
    existing.imageable_area = f1.ImageableArea;
    TRUE
}

pub unsafe extern "win64" fn SetFormA(
    printer: HANDLE,
    form_name: LPSTR,
    level: u32,
    p_form: *mut u8,
) -> BOOL {
    if p_form.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut name_w = read_ansi_z_opt(form_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a1 = std::ptr::read_unaligned(p_form as *const FORM_INFO_1A);
    let mut s_name = read_ansi_z_opt(a1.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w1 = FORM_INFO_1W {
        Flags: a1.Flags,
        pName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        Size: a1.Size,
        ImageableArea: a1.ImageableArea,
    };
    SetFormW(
        printer,
        name_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        level,
        &mut w1 as *mut FORM_INFO_1W as *mut u8,
    )
}

pub unsafe extern "win64" fn DeleteFormW(printer: HANDLE, form_name: LPWSTR) -> BOOL {
    let Some(name) = read_wide_z_opt(form_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(pos) = st.forms.iter().position(|f| f.name.eq_ignore_ascii_case(&name)) else {
        set_last_error(ERROR_INVALID_FORM_NAME);
        return FALSE;
    };
    if st.forms[pos].flags == FORM_BUILTIN {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    st.forms.remove(pos);
    TRUE
}

pub unsafe extern "win64" fn DeleteFormA(printer: HANDLE, form_name: LPSTR) -> BOOL {
    let mut w = read_ansi_z_opt(form_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeleteFormW(printer, w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()))
}

// ---------------------------------------------------------------------------
// Monitors / Ports / Print Processors / Drivers / Providers
// ---------------------------------------------------------------------------

unsafe fn enum_monitors_impl(
    server: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if out_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server_name(server.as_deref()) {
        std::ptr::write_unaligned(pcb_needed, 0);
        std::ptr::write_unaligned(pc_returned, 0);
        set_last_error(e);
        return FALSE;
    }
    let elem_sz = match (level, wide) {
        (1, true) => std::mem::size_of::<MONITOR_INFO_1W>(),
        (1, false) => std::mem::size_of::<MONITOR_INFO_1A>(),
        (2, true) => std::mem::size_of::<MONITOR_INFO_2W>(),
        (2, false) => std::mem::size_of::<MONITOR_INFO_2A>(),
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            return FALSE;
        }
    };
    let monitors = spooler().lock().unwrap_or_else(|e| e.into_inner()).monitors.clone();
    let mut packed = PackedBuf::new(monitors.len() * elem_sz, out_buf as usize);
    for (i, m) in monitors.iter().enumerate() {
        match (level, wide) {
            (1, true) => {
                let info = MONITOR_INFO_1W { pName: packed.push_wide(&m.name) };
                packed.write_header_struct(i, &info);
            }
            (1, false) => {
                let info = MONITOR_INFO_1A { pName: packed.push_ansi(&m.name) };
                packed.write_header_struct(i, &info);
            }
            (2, true) => {
                let info = MONITOR_INFO_2W {
                    pName: packed.push_wide(&m.name),
                    pEnvironment: packed.push_wide(&m.environment),
                    pDLLName: packed.push_wide(&m.dll_name),
                };
                packed.write_header_struct(i, &info);
            }
            (2, false) => {
                let info = MONITOR_INFO_2A {
                    pName: packed.push_ansi(&m.name),
                    pEnvironment: packed.push_ansi(&m.environment),
                    pDLLName: packed.push_ansi(&m.dll_name),
                };
                packed.write_header_struct(i, &info);
            }
            _ => unreachable!(),
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, monitors.len() as u32)))
}

pub unsafe extern "win64" fn EnumMonitorsW(
    server: LPWSTR,
    level: u32,
    p_monitors: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_monitors_impl(
        read_wide_z_opt(server, MAX_STR),
        level,
        p_monitors,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumMonitorsA(
    server: LPSTR,
    level: u32,
    p_monitors: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_monitors_impl(
        read_ansi_z_opt(server, MAX_STR),
        level,
        p_monitors,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

pub unsafe extern "win64" fn AddMonitorW(server: LPWSTR, level: u32, p_monitors: *mut u8) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if p_monitors.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let m = std::ptr::read_unaligned(p_monitors as *const MONITOR_INFO_2W);
    let Some(name) = read_wide_z_opt(m.pName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(dll) = read_wide_z_opt(m.pDLLName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let env = match resolve_print_environment(read_wide_z_opt(m.pEnvironment, MAX_STR).as_deref()) {
        Ok((c, _, _)) => c.to_string(),
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.monitors.iter().any(|x| x.name.eq_ignore_ascii_case(&name)) {
        set_last_error(ERROR_PRINT_MONITOR_ALREADY_INSTALLED);
        return FALSE;
    }
    st.monitors.push(MonitorRecord { name, environment: env, dll_name: dll });
    TRUE
}

pub unsafe extern "win64" fn AddMonitorA(server: LPSTR, level: u32, p_monitors: *mut u8) -> BOOL {
    if level != 2 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if p_monitors.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a = std::ptr::read_unaligned(p_monitors as *const MONITOR_INFO_2A);
    let mut s_name = read_ansi_z_opt(a.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_env = read_ansi_z_opt(a.pEnvironment, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_dll = read_ansi_z_opt(a.pDLLName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w = MONITOR_INFO_2W {
        pName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pEnvironment: s_env.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDLLName: s_dll.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    };
    AddMonitorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        2,
        &mut w as *mut MONITOR_INFO_2W as *mut u8,
    )
}

pub unsafe extern "win64" fn DeleteMonitorW(
    server: LPWSTR,
    env: LPWSTR,
    monitor_name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if let Err(e) = resolve_print_environment(read_wide_z_opt(env, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(name) = read_wide_z_opt(monitor_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let before = st.monitors.len();
    st.monitors.retain(|m| !m.name.eq_ignore_ascii_case(&name));
    if st.monitors.len() == before {
        set_last_error(ERROR_UNKNOWN_PRINT_MONITOR);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DeleteMonitorA(
    server: LPSTR,
    env: LPSTR,
    monitor_name: LPSTR,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut env_w = read_ansi_z_opt(env, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut mon_w = read_ansi_z_opt(monitor_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeleteMonitorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        env_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        mon_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

unsafe fn enum_ports_impl(
    server: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if out_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server_name(server.as_deref()) {
        std::ptr::write_unaligned(pcb_needed, 0);
        std::ptr::write_unaligned(pc_returned, 0);
        set_last_error(e);
        return FALSE;
    }
    let elem_sz = match (level, wide) {
        (1, true) => std::mem::size_of::<PORT_INFO_1W>(),
        (1, false) => std::mem::size_of::<PORT_INFO_1A>(),
        (2, true) => std::mem::size_of::<PORT_INFO_2W>(),
        (2, false) => std::mem::size_of::<PORT_INFO_2A>(),
        _ => {
            set_last_error(ERROR_INVALID_LEVEL);
            return FALSE;
        }
    };
    let ports = spooler().lock().unwrap_or_else(|e| e.into_inner()).ports.clone();
    let mut packed = PackedBuf::new(ports.len() * elem_sz, out_buf as usize);
    for (i, p) in ports.iter().enumerate() {
        match (level, wide) {
            (1, true) => {
                let info = PORT_INFO_1W { pName: packed.push_wide(&p.name) };
                packed.write_header_struct(i, &info);
            }
            (1, false) => {
                let info = PORT_INFO_1A { pName: packed.push_ansi(&p.name) };
                packed.write_header_struct(i, &info);
            }
            (2, true) => {
                let info = PORT_INFO_2W {
                    pPortName: packed.push_wide(&p.name),
                    pMonitorName: packed.push_wide(&p.monitor_name),
                    pDescription: packed.push_wide(&p.description),
                    fPortType: p.port_type,
                    Reserved: 0,
                };
                packed.write_header_struct(i, &info);
            }
            (2, false) => {
                let info = PORT_INFO_2A {
                    pPortName: packed.push_ansi(&p.name),
                    pMonitorName: packed.push_ansi(&p.monitor_name),
                    pDescription: packed.push_ansi(&p.description),
                    fPortType: p.port_type,
                    Reserved: 0,
                };
                packed.write_header_struct(i, &info);
            }
            _ => unreachable!(),
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, ports.len() as u32)))
}

pub unsafe extern "win64" fn EnumPortsW(
    server: LPWSTR,
    level: u32,
    p_ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_ports_impl(
        read_wide_z_opt(server, MAX_STR),
        level,
        p_ports,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumPortsA(
    server: LPSTR,
    level: u32,
    p_ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_ports_impl(
        read_ansi_z_opt(server, MAX_STR),
        level,
        p_ports,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

pub unsafe extern "win64" fn AddPortExW(
    server: LPWSTR,
    level: u32,
    buffer: *mut u8,
    monitor_name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if buffer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(mon) = read_wide_z_opt(monitor_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let pi = std::ptr::read_unaligned(buffer as *const PORT_INFO_1W);
    let Some(port_name) = read_wide_z_opt(pi.pName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(&mon)) {
        set_last_error(ERROR_UNKNOWN_PRINT_MONITOR);
        return FALSE;
    }
    if st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(&port_name)) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    st.ports.push(PortRecord {
        name: port_name,
        monitor_name: mon,
        description: LOCAL_PORT_DESC.to_string(),
        port_type: PORT_TYPE_WRITE,
    });
    TRUE
}

pub unsafe extern "win64" fn AddPortExA(
    server: LPSTR,
    level: u32,
    buffer: *mut u8,
    monitor_name: LPSTR,
) -> BOOL {
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if buffer.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut mon = read_ansi_z_opt(monitor_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a = std::ptr::read_unaligned(buffer as *const PORT_INFO_1A);
    let mut pname = read_ansi_z_opt(a.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w = PORT_INFO_1W {
        pName: pname.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    };
    AddPortExW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        1,
        &mut w as *mut PORT_INFO_1W as *mut u8,
        mon.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

pub unsafe extern "win64" fn AddPortW(server: LPWSTR, _hwnd: HWND, monitor_name: LPWSTR) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(mon) = read_wide_z_opt(monitor_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(&mon)) {
        set_last_error(ERROR_UNKNOWN_PRINT_MONITOR);
        return FALSE;
    }
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn AddPortA(server: LPSTR, hwnd: HWND, monitor_name: LPSTR) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut mon = read_ansi_z_opt(monitor_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    AddPortW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        hwnd,
        mon.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

pub unsafe extern "win64" fn ConfigurePortW(
    server: LPWSTR,
    _hwnd: HWND,
    port_name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(port) = read_wide_z_opt(port_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(&port)) {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    }
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn ConfigurePortA(server: LPSTR, hwnd: HWND, port_name: LPSTR) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut port = read_ansi_z_opt(port_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    ConfigurePortW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        hwnd,
        port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

pub unsafe extern "win64" fn DeletePortW(server: LPWSTR, _hwnd: HWND, port_name: LPWSTR) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(port) = read_wide_z_opt(port_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let before = st.ports.len();
    st.ports.retain(|p| !p.name.eq_ignore_ascii_case(&port));
    if st.ports.len() == before {
        set_last_error(ERROR_UNKNOWN_PORT);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DeletePortA(server: LPSTR, hwnd: HWND, port_name: LPSTR) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut port = read_ansi_z_opt(port_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePortW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        hwnd,
        port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

pub unsafe extern "win64" fn SetPortW(
    server: LPWSTR,
    port_name: LPWSTR,
    level: u32,
    port_info: *mut u8,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if level != 3 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if port_info.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(port) = read_wide_z_opt(port_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(&port)) {
        TRUE
    } else {
        set_last_error(ERROR_UNKNOWN_PORT);
        FALSE
    }
}

pub unsafe extern "win64" fn SetPortA(
    server: LPSTR,
    port_name: LPSTR,
    level: u32,
    port_info: *mut u8,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut port = read_ansi_z_opt(port_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    SetPortW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        port.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        level,
        port_info,
    )
}

// ---------------------------------------------------------------------------
// Print Processors & Datatypes
// ---------------------------------------------------------------------------

unsafe fn enum_print_processors_impl(
    server: Option<String>,
    env: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if out_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server_name(server.as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if let Err(e) = resolve_print_environment(env.as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    let procs = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .print_processors
        .clone();
    let elem_sz = if wide {
        std::mem::size_of::<PRINTPROCESSOR_INFO_1W>()
    } else {
        std::mem::size_of::<PRINTPROCESSOR_INFO_1A>()
    };
    let mut packed = PackedBuf::new(procs.len() * elem_sz, out_buf as usize);
    for (i, p) in procs.iter().enumerate() {
        if wide {
            let info = PRINTPROCESSOR_INFO_1W { pName: packed.push_wide(&p.name) };
            packed.write_header_struct(i, &info);
        } else {
            let info = PRINTPROCESSOR_INFO_1A { pName: packed.push_ansi(&p.name) };
            packed.write_header_struct(i, &info);
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, procs.len() as u32)))
}

pub unsafe extern "win64" fn EnumPrintProcessorsW(
    server: LPWSTR,
    env: LPWSTR,
    level: u32,
    p_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_print_processors_impl(
        read_wide_z_opt(server, MAX_STR),
        read_wide_z_opt(env, MAX_STR),
        level,
        p_info,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumPrintProcessorsA(
    server: LPSTR,
    env: LPSTR,
    level: u32,
    p_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_print_processors_impl(
        read_ansi_z_opt(server, MAX_STR),
        read_ansi_z_opt(env, MAX_STR),
        level,
        p_info,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

pub unsafe extern "win64" fn AddPrintProcessorW(
    server: LPWSTR,
    env: LPWSTR,
    path_name: LPWSTR,
    proc_name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let env_c = match resolve_print_environment(read_wide_z_opt(env, MAX_STR).as_deref()) {
        Ok((c, _, _)) => c.to_string(),
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let Some(dll) = read_wide_z_opt(path_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(name) = read_wide_z_opt(proc_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st
        .print_processors
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&name) && p.environment.eq_ignore_ascii_case(&env_c))
    {
        set_last_error(ERROR_PRINT_PROCESSOR_ALREADY_INSTALLED);
        return FALSE;
    }
    st.print_processors.push(PrintProcessorRecord {
        name,
        environment: env_c,
        dll_name: dll,
        datatypes: vec!["RAW".to_string(), "TEXT".to_string()],
    });
    TRUE
}

pub unsafe extern "win64" fn AddPrintProcessorA(
    server: LPSTR,
    env: LPSTR,
    path_name: LPSTR,
    proc_name: LPSTR,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut env_w = read_ansi_z_opt(env, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut path_w = read_ansi_z_opt(path_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut name_w = read_ansi_z_opt(proc_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    AddPrintProcessorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        env_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        path_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        name_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

pub unsafe extern "win64" fn DeletePrintProcessorW(
    server: LPWSTR,
    env: LPWSTR,
    proc_name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if let Err(e) = resolve_print_environment(read_wide_z_opt(env, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(name) = read_wide_z_opt(proc_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let before = st.print_processors.len();
    st.print_processors.retain(|p| !p.name.eq_ignore_ascii_case(&name));
    if st.print_processors.len() == before {
        set_last_error(ERROR_UNKNOWN_PRINTPROCESSOR);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DeletePrintProcessorA(
    server: LPSTR,
    env: LPSTR,
    proc_name: LPSTR,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut env_w = read_ansi_z_opt(env, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut name_w = read_ansi_z_opt(proc_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePrintProcessorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        env_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        name_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

unsafe fn enum_datatypes_impl(
    server: Option<String>,
    proc_name: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if let Err(e) = validate_server_name(server.as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(pname) = proc_name.filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_UNKNOWN_PRINTPROCESSOR);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(proc_rec) = st
        .print_processors
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(&pname))
    else {
        set_last_error(ERROR_UNKNOWN_PRINTPROCESSOR);
        return FALSE;
    };
    let dts = proc_rec.datatypes.clone();
    drop(st);

    let elem_sz = if wide {
        std::mem::size_of::<DATATYPES_INFO_1W>()
    } else {
        std::mem::size_of::<DATATYPES_INFO_1A>()
    };
    let mut packed = PackedBuf::new(dts.len() * elem_sz, out_buf as usize);
    for (i, dt) in dts.iter().enumerate() {
        if wide {
            let info = DATATYPES_INFO_1W { pName: packed.push_wide(dt) };
            packed.write_header_struct(i, &info);
        } else {
            let info = DATATYPES_INFO_1A { pName: packed.push_ansi(dt) };
            packed.write_header_struct(i, &info);
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, dts.len() as u32)))
}

pub unsafe extern "win64" fn EnumPrintProcessorDatatypesW(
    server: LPWSTR,
    proc_name: LPWSTR,
    level: u32,
    p_datatypes: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_datatypes_impl(
        read_wide_z_opt(server, MAX_STR),
        read_wide_z_opt(proc_name, MAX_STR),
        level,
        p_datatypes,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumPrintProcessorDatatypesA(
    server: LPSTR,
    proc_name: LPSTR,
    level: u32,
    p_datatypes: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_datatypes_impl(
        read_ansi_z_opt(server, MAX_STR),
        read_ansi_z_opt(proc_name, MAX_STR),
        level,
        p_datatypes,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

unsafe fn write_dir_out(
    dir: &str,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    if wide {
        let (written, ok) = crate::strings::write_wide_bytes_out(out_buf, cb_buf as usize, dir);
        let needed = if ok { written + 2 } else { written };
        if !pcb_needed.is_null() {
            std::ptr::write_unaligned(pcb_needed, needed as u32);
        }
        if !ok {
            set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
    } else {
        let (written, ok) = crate::strings::write_ansi_bytes_out(out_buf, cb_buf as usize, dir);
        let needed = if ok { written + 1 } else { written };
        if !pcb_needed.is_null() {
            std::ptr::write_unaligned(pcb_needed, needed as u32);
        }
        if !ok {
            set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetPrinterDriverDirectoryW(
    server: LPWSTR,
    env: LPWSTR,
    level: u32,
    dir_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    if pcb_needed.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if dir_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let dir = match driver_directory_win(read_wide_z_opt(env, MAX_STR).as_deref()) {
        Ok(d) => d,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    write_dir_out(&dir, dir_buf, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn GetPrinterDriverDirectoryA(
    server: LPSTR,
    env: LPSTR,
    level: u32,
    dir_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    if pcb_needed.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if dir_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if let Err(e) = validate_server_name(read_ansi_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let dir = match driver_directory_win(read_ansi_z_opt(env, MAX_STR).as_deref()) {
        Ok(d) => d,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    write_dir_out(&dir, dir_buf, cb_buf, pcb_needed, false)
}

pub unsafe extern "win64" fn GetPrintProcessorDirectoryW(
    server: LPWSTR,
    env: LPWSTR,
    level: u32,
    dir_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    if pcb_needed.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if dir_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let dir = match print_processor_directory_win(read_wide_z_opt(env, MAX_STR).as_deref()) {
        Ok(d) => d,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    write_dir_out(&dir, dir_buf, cb_buf, pcb_needed, true)
}

pub unsafe extern "win64" fn GetPrintProcessorDirectoryA(
    server: LPSTR,
    env: LPSTR,
    level: u32,
    dir_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    if pcb_needed.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if dir_buf.is_null() && cb_buf > 0 {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if level != 1 {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    if let Err(e) = validate_server_name(read_ansi_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let dir = match print_processor_directory_win(read_ansi_z_opt(env, MAX_STR).as_deref()) {
        Ok(d) => d,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    write_dir_out(&dir, dir_buf, cb_buf, pcb_needed, false)
}

// ---------------------------------------------------------------------------
// Printer Drivers (Get / Enum / Add / Delete)
// ---------------------------------------------------------------------------

unsafe fn get_printer_driver_impl(
    printer: HANDLE,
    env: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    wide: bool,
) -> BOOL {
    if let Err(e) = resolve_print_environment(env.as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(elem_sz) = driver_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let drv_name = st
        .find_printer(printer_name)
        .map(|p| p.driver_name.clone())
        .unwrap_or_else(|| DEFAULT_DRIVER_NAME.to_string());
    let Some(drv) = st
        .drivers
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(&drv_name))
        .or_else(|| st.drivers.first())
        .cloned()
    else {
        set_last_error(ERROR_UNKNOWN_PRINTER_DRIVER);
        return FALSE;
    };
    drop(st);

    let mut packed = PackedBuf::new(elem_sz, out_buf as usize);
    let r = if wide {
        pack_driver_w(&drv, level, &mut packed, 0)
    } else {
        pack_driver_a(&drv, level, &mut packed, 0)
    };
    if let Err(e) = r {
        set_last_error(e);
        return FALSE;
    }
    packed.commit(out_buf, cb_buf, pcb_needed, None)
}

pub unsafe extern "win64" fn GetPrinterDriverW(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    driver_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_printer_driver_impl(
        printer,
        read_wide_z_opt(env, MAX_STR),
        level,
        driver_info,
        cb_buf,
        pcb_needed,
        true,
    )
}

pub unsafe extern "win64" fn GetPrinterDriverA(
    printer: HANDLE,
    env: LPSTR,
    level: u32,
    driver_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    get_printer_driver_impl(
        printer,
        read_ansi_z_opt(env, MAX_STR),
        level,
        driver_info,
        cb_buf,
        pcb_needed,
        false,
    )
}

unsafe fn enum_printer_drivers_impl(
    server: Option<String>,
    env: Option<String>,
    level: u32,
    out_buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    wide: bool,
) -> BOOL {
    if pcb_needed.is_null() || pc_returned.is_null() {
        set_last_error(RPC_X_NULL_REF_POINTER);
        return FALSE;
    }
    if let Err(e) = validate_server_name(server.as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let all_envs = env.as_deref().is_some_and(|e| e.eq_ignore_ascii_case("all"));
    let target_env = match resolve_print_environment(env.as_deref()) {
        Ok((c, _, _)) => c,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let Some(elem_sz) = driver_struct_size(level, wide) else {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let drivers: Vec<DriverRecord> = st
        .drivers
        .iter()
        .filter(|d| all_envs || d.environment.eq_ignore_ascii_case(target_env))
        .cloned()
        .collect();
    drop(st);

    let mut packed = PackedBuf::new(drivers.len() * elem_sz, out_buf as usize);
    for (i, d) in drivers.iter().enumerate() {
        let r = if wide {
            pack_driver_w(d, level, &mut packed, i)
        } else {
            pack_driver_a(d, level, &mut packed, i)
        };
        if let Err(e) = r {
            set_last_error(e);
            return FALSE;
        }
    }
    packed.commit(out_buf, cb_buf, pcb_needed, Some((pc_returned, drivers.len() as u32)))
}

pub unsafe extern "win64" fn EnumPrinterDriversW(
    server: LPWSTR,
    env: LPWSTR,
    level: u32,
    driver_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_printer_drivers_impl(
        read_wide_z_opt(server, MAX_STR),
        read_wide_z_opt(env, MAX_STR),
        level,
        driver_info,
        cb_buf,
        pcb_needed,
        pc_returned,
        true,
    )
}

pub unsafe extern "win64" fn EnumPrinterDriversA(
    server: LPSTR,
    env: LPSTR,
    level: u32,
    driver_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    enum_printer_drivers_impl(
        read_ansi_z_opt(server, MAX_STR),
        read_ansi_z_opt(env, MAX_STR),
        level,
        driver_info,
        cb_buf,
        pcb_needed,
        pc_returned,
        false,
    )
}

pub unsafe extern "win64" fn AddPrinterDriverExW(
    server: LPWSTR,
    level: u32,
    p_driver_info: *mut u8,
    _file_copy_flags: u32,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if p_driver_info.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !matches!(level, 2 | 3 | 4 | 6 | 8) {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    let d2 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_2W);
    let Some(name) = read_wide_z_opt(d2.pName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let env = match resolve_print_environment(read_wide_z_opt(d2.pEnvironment, MAX_STR).as_deref()) {
        Ok((c, _, _)) => c.to_string(),
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let mut rec = DriverRecord {
        version: if d2.cVersion == 0 { 3 } else { d2.cVersion },
        name: name.clone(),
        environment: env.clone(),
        driver_path: read_wide_z_opt(d2.pDriverPath, MAX_STR).unwrap_or_default(),
        data_file: read_wide_z_opt(d2.pDataFile, MAX_STR).unwrap_or_default(),
        config_file: read_wide_z_opt(d2.pConfigFile, MAX_STR).unwrap_or_default(),
        help_file: String::new(),
        dependent_files: Vec::new(),
        monitor_name: String::new(),
        default_datatype: DEFAULT_DATATYPE.to_string(),
        previous_names: Vec::new(),
        mfg_name: String::new(),
        oem_url: String::new(),
        hardware_id: String::new(),
        provider: String::new(),
        print_processor: DEFAULT_PRINT_PROCESSOR.to_string(),
        vendor_setup: String::new(),
        inf_path: String::new(),
    };
    if level >= 3 {
        let d3 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_3W);
        rec.help_file = read_wide_z_opt(d3.pHelpFile, MAX_STR).unwrap_or_default();
        rec.dependent_files = read_multi_wide(d3.pDependentFiles);
        rec.monitor_name = read_wide_z_opt(d3.pMonitorName, MAX_STR).unwrap_or_default();
        if let Some(dt) = read_wide_z_opt(d3.pDefaultDataType, MAX_STR).filter(|s| !s.is_empty()) {
            rec.default_datatype = dt;
        }
    }
    if level >= 4 {
        let d4 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_4W);
        rec.previous_names = read_multi_wide(d4.pszzPreviousNames);
    }
    if level >= 6 {
        let d6 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_6W);
        rec.mfg_name = read_wide_z_opt(d6.pszMfgName, MAX_STR).unwrap_or_default();
        rec.oem_url = read_wide_z_opt(d6.pszOEMUrl, MAX_STR).unwrap_or_default();
        rec.hardware_id = read_wide_z_opt(d6.pszHardwareID, MAX_STR).unwrap_or_default();
        rec.provider = read_wide_z_opt(d6.pszProvider, MAX_STR).unwrap_or_default();
    }
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = st
        .drivers
        .iter_mut()
        .find(|d| d.name.eq_ignore_ascii_case(&name) && d.environment.eq_ignore_ascii_case(&env))
    {
        *existing = rec;
    } else {
        st.drivers.push(rec);
    }
    TRUE
}

pub unsafe extern "win64" fn AddPrinterDriverExA(
    server: LPSTR,
    level: u32,
    p_driver_info: *mut u8,
    file_copy_flags: u32,
) -> BOOL {
    if p_driver_info.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !matches!(level, 2 | 3 | 4 | 6 | 8) {
        set_last_error(ERROR_INVALID_LEVEL);
        return FALSE;
    }
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a2 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_2A);
    let mut s_name = read_ansi_z_opt(a2.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_env = read_ansi_z_opt(a2.pEnvironment, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_drv = read_ansi_z_opt(a2.pDriverPath, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_dat = read_ansi_z_opt(a2.pDataFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_cfg = read_ansi_z_opt(a2.pConfigFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w3 = DRIVER_INFO_3W {
        cVersion: a2.cVersion,
        pName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pEnvironment: s_env.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDriverPath: s_drv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDataFile: s_dat.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pConfigFile: s_cfg.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pHelpFile: std::ptr::null_mut(),
        pDependentFiles: std::ptr::null_mut(),
        pMonitorName: std::ptr::null_mut(),
        pDefaultDataType: std::ptr::null_mut(),
    };
    let mut dep_buf: Vec<u16> = Vec::new();
    let (mut s_help, mut s_mon, mut s_dt) = if level >= 3 {
        let a3 = std::ptr::read_unaligned(p_driver_info as *const DRIVER_INFO_3A);
        let h = read_ansi_z_opt(a3.pHelpFile, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
        let m = read_ansi_z_opt(a3.pMonitorName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
        let d = read_ansi_z_opt(a3.pDefaultDataType, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
        for dep in read_multi_ansi(a3.pDependentFiles) {
            dep_buf.extend(dep.encode_utf16());
            dep_buf.push(0);
        }
        dep_buf.push(0);
        (h, m, d)
    } else {
        (None, None, None)
    };
    if level >= 3 {
        w3.pHelpFile = s_help.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
        w3.pDependentFiles = dep_buf.as_mut_ptr();
        w3.pMonitorName = s_mon.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
        w3.pDefaultDataType = s_dt.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    }
    AddPrinterDriverExW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        if level >= 3 { 3 } else { 2 },
        &mut w3 as *mut DRIVER_INFO_3W as *mut u8,
        file_copy_flags,
    )
}

pub unsafe extern "win64" fn AddPrinterDriverW(
    server: LPWSTR,
    level: u32,
    p_driver_info: *mut u8,
) -> BOOL {
    AddPrinterDriverExW(server, level, p_driver_info, 0x0000_0008 /* APD_COPY_NEW_FILES */)
}

pub unsafe extern "win64" fn AddPrinterDriverA(
    server: LPSTR,
    level: u32,
    p_driver_info: *mut u8,
) -> BOOL {
    AddPrinterDriverExA(server, level, p_driver_info, 0x0000_0008)
}

pub unsafe extern "win64" fn DeletePrinterDriverExW(
    server: LPWSTR,
    env: LPWSTR,
    driver_name: LPWSTR,
    delete_flag: u32,
    version_flag: u32,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let target_env = match resolve_print_environment(read_wide_z_opt(env, MAX_STR).as_deref()) {
        Ok((c, _, _)) => c,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let Some(name) = read_wide_z_opt(driver_name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let specific_ver = (delete_flag & 0x2) != 0;
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let before = st.drivers.len();
    st.drivers.retain(|d| {
        !(d.name.eq_ignore_ascii_case(&name)
            && d.environment.eq_ignore_ascii_case(target_env)
            && (!specific_ver || d.version == version_flag))
    });
    if st.drivers.len() == before {
        set_last_error(ERROR_UNKNOWN_PRINTER_DRIVER);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DeletePrinterDriverExA(
    server: LPSTR,
    env: LPSTR,
    driver_name: LPSTR,
    delete_flag: u32,
    version_flag: u32,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut env_w = read_ansi_z_opt(env, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut drv_w = read_ansi_z_opt(driver_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePrinterDriverExW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        env_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        drv_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        delete_flag,
        version_flag,
    )
}

pub unsafe extern "win64" fn DeletePrinterDriverW(
    server: LPWSTR,
    env: LPWSTR,
    driver_name: LPWSTR,
) -> BOOL {
    DeletePrinterDriverExW(server, env, driver_name, 0, 0)
}

pub unsafe extern "win64" fn DeletePrinterDriverA(
    server: LPSTR,
    env: LPSTR,
    driver_name: LPSTR,
) -> BOOL {
    DeletePrinterDriverExA(server, env, driver_name, 0, 0)
}

pub unsafe extern "win64" fn AddPrintProvidorW(
    server: LPWSTR,
    level: u32,
    p_info: *mut u8,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if level != 1 || p_info.is_null() {
        set_last_error(if level != 1 { ERROR_INVALID_LEVEL } else { err::ERROR_INVALID_PARAMETER });
        return FALSE;
    }
    let info = std::ptr::read_unaligned(p_info as *const PROVIDOR_INFO_1W);
    let Some(name) = read_wide_z_opt(info.pName, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let dll = read_wide_z_opt(info.pDLLName, MAX_STR).unwrap_or_default();
    let env = match resolve_print_environment(read_wide_z_opt(info.pEnvironment, MAX_STR).as_deref()) {
        Ok((c, _, _)) => c.to_string(),
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.providers.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
        set_last_error(err::ERROR_ALREADY_EXISTS);
        return FALSE;
    }
    st.providers.push(MonitorRecord { name, environment: env, dll_name: dll });
    TRUE
}

pub unsafe extern "win64" fn AddPrintProvidorA(
    server: LPSTR,
    level: u32,
    p_info: *mut u8,
) -> BOOL {
    if level != 1 || p_info.is_null() {
        set_last_error(if level != 1 { ERROR_INVALID_LEVEL } else { err::ERROR_INVALID_PARAMETER });
        return FALSE;
    }
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let a = std::ptr::read_unaligned(p_info as *const PROVIDOR_INFO_1A);
    let mut s_name = read_ansi_z_opt(a.pName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_env = read_ansi_z_opt(a.pEnvironment, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut s_dll = read_ansi_z_opt(a.pDLLName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut w = PROVIDOR_INFO_1W {
        pName: s_name.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pEnvironment: s_env.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDLLName: s_dll.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    };
    AddPrintProvidorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        1,
        &mut w as *mut PROVIDOR_INFO_1W as *mut u8,
    )
}

pub unsafe extern "win64" fn DeletePrintProvidorW(
    server: LPWSTR,
    env: LPWSTR,
    name: LPWSTR,
) -> BOOL {
    if let Err(e) = validate_server_name(read_wide_z_opt(server, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    if let Err(e) = resolve_print_environment(read_wide_z_opt(env, MAX_STR).as_deref()) {
        set_last_error(e);
        return FALSE;
    }
    let Some(n) = read_wide_z_opt(name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let before = st.providers.len();
    st.providers.retain(|p| !p.name.eq_ignore_ascii_case(&n));
    if st.providers.len() == before {
        set_last_error(err::ERROR_FILE_NOT_FOUND);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DeletePrintProvidorA(
    server: LPSTR,
    env: LPSTR,
    name: LPSTR,
) -> BOOL {
    let mut srv = read_ansi_z_opt(server, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut env_w = read_ansi_z_opt(env, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut name_w = read_ansi_z_opt(name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePrintProvidorW(
        srv.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        env_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        name_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
    )
}

// ---------------------------------------------------------------------------
// Printer Data (Get/Set/Delete/Enum PrinterData / PrinterDataEx / PrinterKey)
// ---------------------------------------------------------------------------

fn get_data_map_mut<'a>(
    st: &'a mut SpoolerState,
    printer: HANDLE,
) -> Result<&'a mut BTreeMap<String, BTreeMap<String, PrinterDataValue>>, u32> {
    let kind = st
        .handles
        .get(&(printer as usize))
        .ok_or(err::ERROR_INVALID_HANDLE)?
        .kind
        .clone();
    match kind {
        OpenHandleKind::Server => Ok(&mut st.server_data),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer_mut(&printer_name)
            .map(|p| &mut p.data_keys)
            .ok_or(err::ERROR_INVALID_HANDLE),
        _ => Err(err::ERROR_INVALID_HANDLE),
    }
}

pub unsafe extern "win64" fn SetPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    let Some(key) = read_wide_z_opt(key_name, MAX_STR).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let val_name = read_wide_z_opt(value_name, MAX_STR).unwrap_or_default();
    if cb_data > 0 && p_data.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let bytes = if cb_data == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(p_data, cb_data as usize).to_vec()
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let map = match get_data_map_mut(&mut st, printer) {
        Ok(m) => m,
        Err(e) => return e,
    };
    map.entry(key.to_ascii_lowercase())
        .or_default()
        .insert(val_name, PrinterDataValue { ty, data: bytes });
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetPrinterDataExA(
    printer: HANDLE,
    key_name: LPCSTR,
    value_name: LPCSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    let key_w = read_ansi_z_opt(key_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let val_w = read_ansi_z_opt(value_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    if (ty == REG_SZ || ty == 2) && !p_data.is_null() && cb_data > 0 {
        let s = crate::strings::read_ansi_len(p_data, cb_data as usize);
        let mut wbytes = encode_reg_sz_wide(&s);
        return SetPrinterDataExW(
            printer,
            key_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            ty,
            wbytes.as_mut_ptr(),
            wbytes.len() as u32,
        );
    }
    SetPrinterDataExW(
        printer,
        key_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        ty,
        p_data,
        cb_data,
    )
}

pub unsafe extern "win64" fn SetPrinterDataW(
    printer: HANDLE,
    value_name: LPWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    let key = crate::strings::to_wide_z("PrinterDriverData");
    SetPrinterDataExW(printer, key.as_ptr(), value_name, ty, p_data, cb_data)
}

pub unsafe extern "win64" fn SetPrinterDataA(
    printer: HANDLE,
    value_name: LPSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    SetPrinterDataExA(
        printer,
        b"PrinterDriverData\0".as_ptr(),
        value_name,
        ty,
        p_data,
        cb_data,
    )
}

pub unsafe extern "win64" fn GetPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    let Some(key) = read_wide_z_opt(key_name, MAX_STR).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let val_name = read_wide_z_opt(value_name, MAX_STR).unwrap_or_default();
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let val_opt = match &h.kind {
        OpenHandleKind::Server => st
            .server_data
            .get(&key.to_ascii_lowercase())
            .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(&val_name)).map(|(_, v)| v.clone()))
            .or_else(|| server_splreg_value(&val_name)),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer(printer_name)
            .and_then(|p| p.data_keys.get(&key.to_ascii_lowercase()))
            .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(&val_name)).map(|(_, v)| v.clone())),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    drop(st);

    let Some(val) = val_opt else {
        return err::ERROR_FILE_NOT_FOUND;
    };
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, val.ty);
    }
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, val.data.len() as u32);
    }
    if !val.data.is_empty() && (p_data.is_null() || (n_size as usize) < val.data.len()) {
        return err::ERROR_MORE_DATA;
    }
    if !val.data.is_empty() {
        std::ptr::copy_nonoverlapping(val.data.as_ptr(), p_data, val.data.len());
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetPrinterDataExA(
    printer: HANDLE,
    key_name: LPCSTR,
    value_name: LPCSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    let key_w = read_ansi_z_opt(key_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let val_w = read_ansi_z_opt(value_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut ty = 0u32;
    let mut needed = 0u32;
    let res = GetPrinterDataExW(
        printer,
        key_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        &mut ty,
        std::ptr::null_mut(),
        0,
        &mut needed,
    );
    if res != err::ERROR_SUCCESS && res != err::ERROR_MORE_DATA {
        return res;
    }
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, ty);
    }
    let mut wbuf = vec![0u8; needed as usize];
    let res2 = GetPrinterDataExW(
        printer,
        key_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        &mut ty,
        wbuf.as_mut_ptr(),
        needed,
        &mut needed,
    );
    if res2 != err::ERROR_SUCCESS {
        return res2;
    }
    let out_bytes: Vec<u8> = if ty == REG_SZ || ty == 2 {
        let units: Vec<u16> = wbuf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let mut s = String::from_utf16_lossy(&units).into_bytes();
        s.push(0);
        s
    } else {
        wbuf
    };
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, out_bytes.len() as u32);
    }
    if !out_bytes.is_empty() && (p_data.is_null() || (n_size as usize) < out_bytes.len()) {
        return err::ERROR_MORE_DATA;
    }
    if !out_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(out_bytes.as_ptr(), p_data, out_bytes.len());
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetPrinterDataW(
    printer: HANDLE,
    value_name: LPWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    let key = crate::strings::to_wide_z("PrinterDriverData");
    GetPrinterDataExW(printer, key.as_ptr(), value_name, p_type, p_data, n_size, pcb_needed)
}

pub unsafe extern "win64" fn GetPrinterDataA(
    printer: HANDLE,
    value_name: LPSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    GetPrinterDataExA(
        printer,
        b"PrinterDriverData\0".as_ptr(),
        value_name,
        p_type,
        p_data,
        n_size,
        pcb_needed,
    )
}

pub unsafe extern "win64" fn DeletePrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
) -> u32 {
    let Some(key) = read_wide_z_opt(key_name, MAX_STR).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let val_name = read_wide_z_opt(value_name, MAX_STR).unwrap_or_default();
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let map = match get_data_map_mut(&mut st, printer) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let Some(sub) = map.get_mut(&key.to_ascii_lowercase()) else {
        return err::ERROR_FILE_NOT_FOUND;
    };
    let found_key = sub
        .keys()
        .find(|k| k.eq_ignore_ascii_case(&val_name))
        .cloned();
    if let Some(k) = found_key {
        sub.remove(&k);
        err::ERROR_SUCCESS
    } else {
        err::ERROR_FILE_NOT_FOUND
    }
}

pub unsafe extern "win64" fn DeletePrinterDataExA(
    printer: HANDLE,
    key_name: LPCSTR,
    value_name: LPCSTR,
) -> u32 {
    let key_w = read_ansi_z_opt(key_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let val_w = read_ansi_z_opt(value_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePrinterDataExW(
        printer,
        key_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn EnumPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    p_enum_values: *mut u8,
    cb_enum_values: u32,
    pcb_enum_values: *mut u32,
    pn_enum_values: *mut u32,
) -> u32 {
    let Some(key) = read_wide_z_opt(key_name, MAX_STR).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let entries: Vec<(String, PrinterDataValue)> = match &h.kind {
        OpenHandleKind::Server => st
            .server_data
            .get(&key.to_ascii_lowercase())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer(printer_name)
            .and_then(|p| p.data_keys.get(&key.to_ascii_lowercase()))
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    drop(st);

    let mut packed = PackedBuf::new(
        entries.len() * std::mem::size_of::<PRINTER_ENUM_VALUESW>(),
        p_enum_values as usize,
    );
    for (i, (name, val)) in entries.iter().enumerate() {
        let name_ptr = packed.push_wide(name);
        let data_ptr = packed.push_bytes(&val.data, 4);
        let rec = PRINTER_ENUM_VALUESW {
            pValueName: name_ptr,
            cbValueName: ((name.encode_utf16().count() + 1) * 2) as u32,
            dwType: val.ty,
            pData: data_ptr,
            cbData: val.data.len() as u32,
        };
        packed.write_header_struct(i, &rec);
    }
    let needed = packed.total_len();
    if !pcb_enum_values.is_null() {
        std::ptr::write_unaligned(pcb_enum_values, needed as u32);
    }
    if needed > 0 && (p_enum_values.is_null() || (cb_enum_values as usize) < needed) {
        if !pn_enum_values.is_null() {
            std::ptr::write_unaligned(pn_enum_values, 0);
        }
        return err::ERROR_MORE_DATA;
    }
    packed.commit(
        p_enum_values,
        cb_enum_values,
        pcb_enum_values,
        Some((pn_enum_values, entries.len() as u32)),
    );
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumPrinterDataExA(
    printer: HANDLE,
    key_name: LPCSTR,
    p_enum_values: *mut u8,
    cb_enum_values: u32,
    pcb_enum_values: *mut u32,
    pn_enum_values: *mut u32,
) -> u32 {
    let Some(key) = read_ansi_z_opt(key_name, MAX_STR).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let entries: Vec<(String, PrinterDataValue)> = match &h.kind {
        OpenHandleKind::Server => st
            .server_data
            .get(&key.to_ascii_lowercase())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer(printer_name)
            .and_then(|p| p.data_keys.get(&key.to_ascii_lowercase()))
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    drop(st);

    let mut packed = PackedBuf::new(
        entries.len() * std::mem::size_of::<PRINTER_ENUM_VALUESA>(),
        p_enum_values as usize,
    );
    for (i, (name, val)) in entries.iter().enumerate() {
        let name_ptr = packed.push_ansi(name);
        let data_ptr = packed.push_bytes(&val.data, 4);
        let rec = PRINTER_ENUM_VALUESA {
            pValueName: name_ptr,
            cbValueName: (name.len() + 1) as u32,
            dwType: val.ty,
            pData: data_ptr,
            cbData: val.data.len() as u32,
        };
        packed.write_header_struct(i, &rec);
    }
    let needed = packed.total_len();
    if !pcb_enum_values.is_null() {
        std::ptr::write_unaligned(pcb_enum_values, needed as u32);
    }
    if needed > 0 && (p_enum_values.is_null() || (cb_enum_values as usize) < needed) {
        if !pn_enum_values.is_null() {
            std::ptr::write_unaligned(pn_enum_values, 0);
        }
        return err::ERROR_MORE_DATA;
    }
    packed.commit(
        p_enum_values,
        cb_enum_values,
        pcb_enum_values,
        Some((pn_enum_values, entries.len() as u32)),
    );
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumPrinterDataW(
    printer: HANDLE,
    index: u32,
    value_name: LPWSTR,
    cb_value_name: u32,
    pcb_value_name: *mut u32,
    p_type: *mut u32,
    p_data: *mut u8,
    cb_data: u32,
    pcb_data: *mut u32,
) -> u32 {
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let map_opt = match &h.kind {
        OpenHandleKind::Server => st.server_data.get("printerdriverdata"),
        OpenHandleKind::Printer { printer_name, .. } => {
            st.find_printer(printer_name).and_then(|p| p.data_keys.get("printerdriverdata"))
        }
        _ => return err::ERROR_INVALID_HANDLE,
    };
    let Some((k, v)) = map_opt
        .and_then(|m| m.iter().nth(index as usize))
        .map(|(k, v)| (k.clone(), v.clone()))
    else {
        return err::ERROR_NO_MORE_ITEMS;
    };
    drop(st);

    let name_bytes = ((k.encode_utf16().count() + 1) * 2) as u32;
    if !pcb_value_name.is_null() {
        std::ptr::write_unaligned(pcb_value_name, name_bytes);
    }
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, v.ty);
    }
    if !pcb_data.is_null() {
        std::ptr::write_unaligned(pcb_data, v.data.len() as u32);
    }
    if value_name.is_null() || cb_value_name < name_bytes || (!v.data.is_empty() && (p_data.is_null() || (cb_data as usize) < v.data.len())) {
        return err::ERROR_MORE_DATA;
    }
    write_wide_z(value_name, (cb_value_name / 2) as usize, &k);
    if !v.data.is_empty() {
        std::ptr::copy_nonoverlapping(v.data.as_ptr(), p_data, v.data.len());
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumPrinterDataA(
    printer: HANDLE,
    index: u32,
    value_name: LPSTR,
    cb_value_name: u32,
    pcb_value_name: *mut u32,
    p_type: *mut u32,
    p_data: *mut u8,
    cb_data: u32,
    pcb_data: *mut u32,
) -> u32 {
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let map_opt = match &h.kind {
        OpenHandleKind::Server => st.server_data.get("printerdriverdata"),
        OpenHandleKind::Printer { printer_name, .. } => {
            st.find_printer(printer_name).and_then(|p| p.data_keys.get("printerdriverdata"))
        }
        _ => return err::ERROR_INVALID_HANDLE,
    };
    let Some((k, v)) = map_opt
        .and_then(|m| m.iter().nth(index as usize))
        .map(|(k, v)| (k.clone(), v.clone()))
    else {
        return err::ERROR_NO_MORE_ITEMS;
    };
    drop(st);

    let name_bytes = (k.len() + 1) as u32;
    if !pcb_value_name.is_null() {
        std::ptr::write_unaligned(pcb_value_name, name_bytes);
    }
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, v.ty);
    }
    if !pcb_data.is_null() {
        std::ptr::write_unaligned(pcb_data, v.data.len() as u32);
    }
    if value_name.is_null() || cb_value_name < name_bytes || (!v.data.is_empty() && (p_data.is_null() || (cb_data as usize) < v.data.len())) {
        return err::ERROR_MORE_DATA;
    }
    write_ansi_z(value_name, cb_value_name as usize, &k);
    if !v.data.is_empty() {
        std::ptr::copy_nonoverlapping(v.data.as_ptr(), p_data, v.data.len());
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumPrinterKeyW(
    printer: HANDLE,
    key_name: LPCWSTR,
    subkey: LPWSTR,
    cb_subkey: u32,
    pcb_subkey: *mut u32,
) -> u32 {
    let prefix = read_wide_z_opt(key_name, MAX_STR).unwrap_or_default().to_ascii_lowercase();
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let keys: Vec<String> = match &h.kind {
        OpenHandleKind::Server => st.server_data.keys().cloned().collect(),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer(printer_name)
            .map(|p| p.data_keys.keys().cloned().collect())
            .unwrap_or_default(),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    drop(st);

    let mut out_units: Vec<u16> = Vec::new();
    for k in keys {
        if prefix.is_empty() {
            out_units.extend(k.encode_utf16());
            out_units.push(0);
        } else if let Some(rest) = k.strip_prefix(&format!("{prefix}\\")) {
            out_units.extend(rest.encode_utf16());
            out_units.push(0);
        }
    }
    out_units.push(0);
    let needed = (out_units.len() * 2) as u32;
    if !pcb_subkey.is_null() {
        std::ptr::write_unaligned(pcb_subkey, needed);
    }
    if subkey.is_null() || cb_subkey < needed {
        return err::ERROR_MORE_DATA;
    }
    for (i, &u) in out_units.iter().enumerate() {
        std::ptr::write_unaligned(subkey.add(i), u);
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumPrinterKeyA(
    printer: HANDLE,
    key_name: LPCSTR,
    subkey: LPSTR,
    cb_subkey: u32,
    pcb_subkey: *mut u32,
) -> u32 {
    let prefix = read_ansi_z_opt(key_name, MAX_STR).unwrap_or_default().to_ascii_lowercase();
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let keys: Vec<String> = match &h.kind {
        OpenHandleKind::Server => st.server_data.keys().cloned().collect(),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer(printer_name)
            .map(|p| p.data_keys.keys().cloned().collect())
            .unwrap_or_default(),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    drop(st);

    let mut out_bytes: Vec<u8> = Vec::new();
    for k in keys {
        if prefix.is_empty() {
            out_bytes.extend_from_slice(k.as_bytes());
            out_bytes.push(0);
        } else if let Some(rest) = k.strip_prefix(&format!("{prefix}\\")) {
            out_bytes.extend_from_slice(rest.as_bytes());
            out_bytes.push(0);
        }
    }
    out_bytes.push(0);
    let needed = out_bytes.len() as u32;
    if !pcb_subkey.is_null() {
        std::ptr::write_unaligned(pcb_subkey, needed);
    }
    if subkey.is_null() || cb_subkey < needed {
        return err::ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(out_bytes.as_ptr(), subkey, out_bytes.len());
    err::ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// DEVMODE / DocumentProperties / DeviceCapabilities / ExtDeviceMode
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn IsValidDevmodeW(dm: *mut DEVMODEW, size: usize) -> BOOL {
    if is_valid_devmode_w(dm, size) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn IsValidDevmodeA(dm: *mut DEVMODEA, size: usize) -> BOOL {
    if is_valid_devmode_a(dm, size) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn ConvertAnsiDevModeToUnicodeDevMode(
    _printer: HANDLE,
    dm_in: *const DEVMODEA,
    dm_out: *mut DEVMODEW,
) -> BOOL {
    let Some(a) = read_devmode_a_unaligned(dm_in) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if dm_out.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let w = devmode_a_to_w(&a);
    write_devmode_w_unaligned(dm_out, &w);
    if a.dmDriverExtra > 0 {
        let extra = a.dmDriverExtra as usize;
        let src_off = a.dmSize as usize;
        std::ptr::copy_nonoverlapping(
            (dm_in as *const u8).add(src_off),
            (dm_out as *mut u8).add(std::mem::size_of::<DEVMODEW>()),
            extra,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn ConvertUnicodeDevModeToAnsiDevMode(
    _printer: HANDLE,
    dm_in: *const DEVMODEW,
    dm_out: *mut DEVMODEA,
) -> BOOL {
    let Some(w) = read_devmode_w_unaligned(dm_in) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if dm_out.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let a = devmode_w_to_a(&w);
    write_devmode_a_unaligned(dm_out, &a);
    if w.dmDriverExtra > 0 {
        let extra = w.dmDriverExtra as usize;
        let src_off = w.dmSize as usize;
        std::ptr::copy_nonoverlapping(
            (dm_in as *const u8).add(src_off),
            (dm_out as *mut u8).add(std::mem::size_of::<DEVMODEA>()),
            extra,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn DocumentPropertiesW(
    _hwnd: HWND,
    printer: HANDLE,
    device_name: LPWSTR,
    devmode_output: *mut DEVMODEW,
    devmode_input: *mut DEVMODEW,
    mode: u32,
) -> LONG {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let target_name = if !printer.is_null() {
        match st.handles.get(&(printer as usize)) {
            Some(OpenHandle { kind: OpenHandleKind::Printer { printer_name, .. } }) => {
                Some(printer_name.clone())
            }
            _ => None,
        }
    } else {
        read_wide_z_opt(device_name, MAX_STR).filter(|s| !s.is_empty())
    };
    let Some(pname) = target_name else {
        return -1;
    };
    let mut dm = st
        .find_printer(&pname)
        .map(|p| p.devmode)
        .unwrap_or_else(|| default_devmode_w(&pname));

    if mode == 0 || (devmode_output.is_null() && (mode & (DM_IN_BUFFER | DM_OUT_DEFAULT | DM_IN_PROMPT)) == 0) {
        return std::mem::size_of::<DEVMODEW>() as LONG;
    }
    if (mode & DM_IN_BUFFER) != 0 {
        if let Some(in_dm) = read_devmode_w_unaligned(devmode_input) {
            merge_devmode_w(&mut dm, &in_dm);
        }
    }
    if (mode & DM_OUT_DEFAULT) != 0 {
        if let Some(p) = st.find_printer_mut(&pname) {
            p.devmode = dm;
        }
    }
    drop(st);

    if (mode & DM_OUT_BUFFER) != 0 && !devmode_output.is_null() {
        write_devmode_w_unaligned(devmode_output, &dm);
    }
    1 // IDOK
}

pub unsafe extern "win64" fn DocumentPropertiesA(
    hwnd: HWND,
    printer: HANDLE,
    device_name: LPSTR,
    devmode_output: *mut DEVMODEA,
    devmode_input: *mut DEVMODEA,
    mode: u32,
) -> LONG {
    let mut dev_w = read_ansi_z_opt(device_name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let is_size_query = mode == 0
        || (devmode_output.is_null() && (mode & (DM_IN_BUFFER | DM_OUT_DEFAULT | DM_IN_PROMPT)) == 0);
    if is_size_query {
        let sz = DocumentPropertiesW(
            hwnd,
            printer,
            dev_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        if sz <= 0 {
            return -1;
        }
        return sz - (CCHDEVICENAME + CCHFORMNAME) as LONG;
    }
    let mut in_w = if (mode & DM_IN_BUFFER) != 0 {
        read_devmode_a_unaligned(devmode_input).map(|a| devmode_a_to_w(&a))
    } else {
        None
    };
    let write_out = !devmode_output.is_null() && (mode & DM_OUT_BUFFER) != 0;
    let mut out_w = DEVMODEW::default();
    let ret = DocumentPropertiesW(
        hwnd,
        printer,
        dev_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        if write_out {
            &mut out_w
        } else {
            std::ptr::null_mut()
        },
        in_w.as_mut().map_or(std::ptr::null_mut(), |m| m as *mut DEVMODEW),
        mode,
    );
    if ret >= 0 && write_out {
        let out_a = devmode_w_to_a(&out_w);
        write_devmode_a_unaligned(devmode_output, &out_a);
    }
    ret
}

pub unsafe extern "win64" fn AdvancedDocumentPropertiesW(
    hwnd: HWND,
    printer: HANDLE,
    device_name: LPWSTR,
    devmode_output: *mut DEVMODEW,
    devmode_input: *mut DEVMODEW,
) -> LONG {
    let mode = DM_OUT_BUFFER | if !devmode_input.is_null() { DM_IN_BUFFER } else { 0 };
    DocumentPropertiesW(hwnd, printer, device_name, devmode_output, devmode_input, mode)
}

pub unsafe extern "win64" fn AdvancedDocumentPropertiesA(
    hwnd: HWND,
    printer: HANDLE,
    device_name: LPSTR,
    devmode_output: *mut DEVMODEA,
    devmode_input: *mut DEVMODEA,
) -> LONG {
    let mode = DM_OUT_BUFFER | if !devmode_input.is_null() { DM_IN_BUFFER } else { 0 };
    DocumentPropertiesA(hwnd, printer, device_name, devmode_output, devmode_input, mode)
}

pub unsafe extern "win64" fn ExtDeviceMode(
    hwnd: HWND,
    _hinst: HANDLE,
    devmode_output: *mut DEVMODEA,
    device_name: LPSTR,
    _port: LPSTR,
    devmode_input: *mut DEVMODEA,
    _profile: LPSTR,
    mode: u32,
) -> LONG {
    DocumentPropertiesA(hwnd, std::ptr::null_mut(), device_name, devmode_output, devmode_input, mode)
}

pub unsafe extern "win64" fn DeviceCapabilitiesW(
    device: LPCWSTR,
    _port: LPCWSTR,
    cap: u16,
    output: LPWSTR,
    devmode: *const DEVMODEW,
) -> INT {
    let Some(dev_name) = read_wide_z_opt(device, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return -1;
    };
    let dm = {
        let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.find_printer(&dev_name) else {
            set_last_error(ERROR_INVALID_PRINTER_NAME);
            return -1;
        };
        let mut dm = p.devmode;
        if let Some(in_dm) = read_devmode_w_unaligned(devmode) {
            merge_devmode_w(&mut dm, &in_dm);
        }
        dm
    };

    match cap {
        DC_FIELDS => dm.dmFields as INT,
        DC_PAPERS => {
            if !output.is_null() {
                for (i, p) in SUPPORTED_PAPERS.iter().enumerate() {
                    std::ptr::write_unaligned(output.add(i), p.id as u16);
                }
            }
            SUPPORTED_PAPERS.len() as INT
        }
        DC_PAPERSIZE => {
            if !output.is_null() {
                let pt = output as *mut i32;
                for (i, p) in SUPPORTED_PAPERS.iter().enumerate() {
                    std::ptr::write_unaligned(pt.add(i * 2), p.width_tenth_mm);
                    std::ptr::write_unaligned(pt.add(i * 2 + 1), p.height_tenth_mm);
                }
            }
            SUPPORTED_PAPERS.len() as INT
        }
        DC_PAPERNAMES => {
            if !output.is_null() {
                for (i, p) in SUPPORTED_PAPERS.iter().enumerate() {
                    let slot = output.add(i * 64);
                    for j in 0..64 {
                        std::ptr::write_unaligned(slot.add(j), 0u16);
                    }
                    write_wide_z(slot, 64, p.name);
                }
            }
            SUPPORTED_PAPERS.len() as INT
        }
        DC_MINEXTENT => ((1000u32) << 16 | 1000u32) as INT,
        DC_MAXEXTENT => ((4200u32) << 16 | 2970u32) as INT,
        DC_BINS => {
            if !output.is_null() {
                for (i, &(bin_id, _)) in SUPPORTED_BINS.iter().enumerate() {
                    std::ptr::write_unaligned(output.add(i), bin_id as u16);
                }
            }
            SUPPORTED_BINS.len() as INT
        }
        DC_BINNAMES => {
            if !output.is_null() {
                for (i, &(_, name)) in SUPPORTED_BINS.iter().enumerate() {
                    let slot = output.add(i * 24);
                    for j in 0..24 {
                        std::ptr::write_unaligned(slot.add(j), 0u16);
                    }
                    write_wide_z(slot, 24, name);
                }
            }
            SUPPORTED_BINS.len() as INT
        }
        DC_DUPLEX => 0,
        DC_SIZE => std::mem::size_of::<DEVMODEW>() as INT,
        DC_EXTRA => 0,
        DC_VERSION => DM_SPECVERSION as INT,
        DC_DRIVER => dm.dmDriverVersion as INT,
        DC_ENUMRESOLUTIONS => {
            if !output.is_null() {
                let res = output as *mut i32;
                for (i, &(rx, ry)) in SUPPORTED_RESOLUTIONS.iter().enumerate() {
                    std::ptr::write_unaligned(res.add(i * 2), rx);
                    std::ptr::write_unaligned(res.add(i * 2 + 1), ry);
                }
            }
            SUPPORTED_RESOLUTIONS.len() as INT
        }
        DC_FILEDEPENDENCIES => 0,
        DC_TRUETYPE => DCTT_DOWNLOAD,
        DC_ORIENTATION => 90,
        DC_COPIES => 9999,
        DC_BINADJUST => 0,
        DC_EMF_COMPLIANT => 1,
        DC_DATATYPE_PRODUCED => -1,
        DC_COLLATE => 1,
        DC_MANUFACTURER | DC_MODEL => -1,
        DC_PERSONALITY => {
            if !output.is_null() {
                for j in 0..32 {
                    std::ptr::write_unaligned(output.add(j), 0u16);
                }
                write_wide_z(output, 32, "PDF");
            }
            1
        }
        DC_PRINTRATE | DC_PRINTRATEPPM => 24,
        DC_PRINTRATEUNIT => PRINTRATEUNIT_PPM,
        DC_PRINTERMEM => 65536,
        DC_MEDIAREADY => {
            if !output.is_null() {
                for j in 0..64 {
                    std::ptr::write_unaligned(output.add(j), 0u16);
                }
                write_wide_z(output, 64, "Letter");
            }
            1
        }
        DC_STAPLE => 0,
        DC_COLORDEVICE => 1,
        DC_NUP => {
            if !output.is_null() {
                std::ptr::write_unaligned(output as *mut u32, 1u32);
            }
            1
        }
        DC_MEDIATYPES => {
            if !output.is_null() {
                let out = output as *mut u32;
                for (i, &(id, _)) in SUPPORTED_MEDIA_TYPES.iter().enumerate() {
                    std::ptr::write_unaligned(out.add(i), id);
                }
            }
            SUPPORTED_MEDIA_TYPES.len() as INT
        }
        DC_MEDIATYPENAMES => {
            if !output.is_null() {
                for (i, &(_, name)) in SUPPORTED_MEDIA_TYPES.iter().enumerate() {
                    let slot = output.add(i * 64);
                    for j in 0..64 {
                        std::ptr::write_unaligned(slot.add(j), 0u16);
                    }
                    write_wide_z(slot, 64, name);
                }
            }
            SUPPORTED_MEDIA_TYPES.len() as INT
        }
        _ => -1,
    }
}

pub unsafe extern "win64" fn DeviceCapabilitiesA(
    device: LPCSTR,
    port: LPCSTR,
    cap: u16,
    output: LPSTR,
    devmode: *mut DEVMODEA,
) -> INT {
    let dev_w = read_ansi_z_opt(device, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let port_w = read_ansi_z_opt(port, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let dm_w = read_devmode_a_unaligned(devmode).map(|a| devmode_a_to_w(&a));
    if cap == DC_SIZE {
        let r = DeviceCapabilitiesW(
            dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            port_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            cap,
            std::ptr::null_mut(),
            dm_w.as_ref().map_or(std::ptr::null(), |m| m as *const DEVMODEW),
        );
        return if r > 0 { std::mem::size_of::<DEVMODEA>() as INT } else { r };
    }
    let stride = match cap {
        DC_BINNAMES => Some(24usize),
        DC_PAPERNAMES | DC_FILEDEPENDENCIES | DC_MEDIAREADY | DC_MEDIATYPENAMES => Some(64usize),
        DC_PERSONALITY => Some(32usize),
        _ => None,
    };
    if !output.is_null() {
        if let Some(stride_chars) = stride {
            let count = DeviceCapabilitiesW(
                dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                port_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                cap,
                std::ptr::null_mut(),
                dm_w.as_ref().map_or(std::ptr::null(), |m| m as *const DEVMODEW),
            );
            if count <= 0 {
                return count;
            }
            let mut wide_buf = vec![0u16; (count as usize) * stride_chars];
            let ret = DeviceCapabilitiesW(
                dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                port_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                cap,
                wide_buf.as_mut_ptr(),
                dm_w.as_ref().map_or(std::ptr::null(), |m| m as *const DEVMODEW),
            );
            if ret > 0 {
                for i in 0..(ret as usize) {
                    let s = read_wide_fixed(&wide_buf[i * stride_chars..(i + 1) * stride_chars]);
                    let slot = output.add(i * stride_chars);
                    std::ptr::write_bytes(slot, 0, stride_chars);
                    write_ansi_z(slot, stride_chars, &s);
                }
            }
            return ret;
        }
    }
    DeviceCapabilitiesW(
        dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        port_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        cap,
        output as LPWSTR,
        dm_w.as_ref().map_or(std::ptr::null(), |m| m as *const DEVMODEW),
    )
}

pub unsafe extern "win64" fn DeviceCapabilities(
    device: LPCSTR,
    port: LPCSTR,
    cap: u16,
    output: LPSTR,
    devmode: *mut DEVMODEA,
) -> INT {
    DeviceCapabilitiesA(device, port, cap, output, devmode)
}

// ---------------------------------------------------------------------------
// XcvDataW (monitor/port configuration channel)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn xcv_data_impl(
    data_name: &str,
    input_data: *mut u8,
    cb_input: u32,
    output_data: *mut u8,
    cb_output: u32,
    pcb_needed: *mut u32,
) -> u32 {
    if data_name == "MonitorUI" {
        let ui_w = crate::strings::to_wide_z("localui.dll");
        let needed = (ui_w.len() * 2) as u32;
        if !pcb_needed.is_null() {
            std::ptr::write_unaligned(pcb_needed, needed);
        }
        if output_data.is_null() || cb_output < needed {
            return err::ERROR_INSUFFICIENT_BUFFER;
        }
        for (i, &u) in ui_w.iter().enumerate() {
            std::ptr::write_unaligned((output_data as *mut u16).add(i), u);
        }
        return err::ERROR_SUCCESS;
    }

    if data_name == "AddPort" {
        if input_data.is_null() || cb_input < 2 {
            return err::ERROR_INVALID_PARAMETER;
        }
        let port = read_wide_z(input_data as *const u16, (cb_input / 2) as usize);
        if port.is_empty() {
            return err::ERROR_INVALID_PARAMETER;
        }
        let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        if st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(&port)) {
            return err::ERROR_ALREADY_EXISTS;
        }
        st.ports.push(PortRecord {
            name: port,
            monitor_name: LOCAL_MONITOR_NAME.to_string(),
            description: LOCAL_PORT_DESC.to_string(),
            port_type: PORT_TYPE_WRITE,
        });
        return err::ERROR_SUCCESS;
    }

    if data_name == "DeletePort" {
        if input_data.is_null() || cb_input < 2 {
            return err::ERROR_INVALID_PARAMETER;
        }
        let port = read_wide_z(input_data as *const u16, (cb_input / 2) as usize);
        let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        let before = st.ports.len();
        st.ports.retain(|p| !p.name.eq_ignore_ascii_case(&port));
        return if st.ports.len() == before {
            err::ERROR_FILE_NOT_FOUND
        } else {
            err::ERROR_SUCCESS
        };
    }

    if data_name == "PortIsValid" {
        if input_data.is_null() || cb_input < 2 {
            return err::ERROR_INVALID_NAME;
        }
        let port = read_wide_z(input_data as *const u16, (cb_input / 2) as usize);
        if port.is_empty() {
            return err::ERROR_INVALID_NAME;
        }
        let upper = port.to_ascii_uppercase();
        if upper.starts_with("LPT")
            || upper.starts_with("COM")
            || upper == "FILE:"
            || upper == "NUL:"
            || upper == "PORTPROMPT:"
            || upper.starts_with("CUPS:")
            || upper.starts_with("LPR:")
            || port.starts_with('/')
            || port.starts_with('|')
        {
            return err::ERROR_SUCCESS;
        }
        // Check if path parent exists in virtual drive_c
        if let Some(host) = crate::path::to_host(&port) {
            if host.exists() || host.parent().is_some_and(|p| p.exists()) {
                return err::ERROR_SUCCESS;
            }
        }
        return err::ERROR_PATH_NOT_FOUND;
    }

    if data_name == "GetTransmissionRetryTimeout" {
        if !pcb_needed.is_null() {
            std::ptr::write_unaligned(pcb_needed, 4);
        }
        if output_data.is_null() || cb_output < 4 {
            return err::ERROR_INSUFFICIENT_BUFFER;
        }
        let val = spooler()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transmission_retry_timeout;
        std::ptr::write_unaligned(output_data as *mut u32, val);
        return err::ERROR_SUCCESS;
    }

    if data_name == "ConfigureLPTPortCommandOK" {
        if input_data.is_null() || cb_input < 2 {
            return err::ERROR_INVALID_PARAMETER;
        }
        let s = read_wide_z(input_data as *const u16, (cb_input / 2) as usize);
        let Ok(v) = s.trim().parse::<u32>() else {
            return err::ERROR_INVALID_PARAMETER;
        };
        spooler()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transmission_retry_timeout = v;
        return err::ERROR_SUCCESS;
    }

    err::ERROR_INVALID_PARAMETER
}

pub unsafe extern "win64" fn XcvDataW(
    h_xcv: HANDLE,
    data_name: LPCWSTR,
    input_data: *mut u8,
    cb_input: u32,
    output_data: *mut u8,
    cb_output: u32,
    pcb_needed: *mut u32,
    pdw_status: *mut u32,
) -> BOOL {
    if data_name.is_null() || pdw_status.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let valid = {
        let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        matches!(st.handles.get(&(h_xcv as usize)), Some(OpenHandle { kind: OpenHandleKind::Xcv { .. } }))
    };
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let cmd = read_wide_z(data_name, MAX_STR);
    let status = xcv_data_impl(&cmd, input_data, cb_input, output_data, cb_output, pcb_needed);
    std::ptr::write_unaligned(pdw_status, status);
    TRUE
}

// ---------------------------------------------------------------------------
// Change Notifications, StartDocDlg, PrinterIC, Connections, Perf, Misc
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FindFirstPrinterChangeNotification(
    printer: HANDLE,
    flags: u32,
    _options: u32,
    _notify_options: LPVOID,
) -> HANDLE {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&(printer as usize)) {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    }
    let evt = std::sync::Arc::new(crate::handles::Event::new(true, false, None));
    let h = crate::handles::insert(evt.clone());
    st.notify_handles.insert(
        h as usize,
        ChangeNotifyHandle { printer_handle: printer as usize, flags, event: evt },
    );
    h
}

pub unsafe extern "win64" fn FindNextPrinterChangeNotification(
    h_change: HANDLE,
    pdw_change: *mut u32,
    _notify_options: LPVOID,
    pp_notify_info: *mut LPVOID,
) -> BOOL {
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(nh) = st.notify_handles.get(&(h_change as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    nh.event.reset();
    if !pdw_change.is_null() {
        std::ptr::write_unaligned(pdw_change, 0);
    }
    if !pp_notify_info.is_null() {
        let info = crate::heap::alloc(std::mem::size_of::<PRINTER_NOTIFY_INFO>(), true)
            as *mut PRINTER_NOTIFY_INFO;
        if !info.is_null() {
            std::ptr::write_unaligned(
                info,
                PRINTER_NOTIFY_INFO {
                    Version: 2,
                    Flags: 0,
                    Count: 0,
                    aData: [PRINTER_NOTIFY_INFO_DATA {
                        Type: 0,
                        Field: 0,
                        Reserved: 0,
                        Id: 0,
                        NotifyData: PRINTER_NOTIFY_INFO_DATA_UNION {
                            Data: PRINTER_NOTIFY_INFO_DATA_DATA {
                                cbBuf: 0,
                                pBuf: std::ptr::null_mut(),
                            },
                        },
                    }],
                },
            );
        }
        std::ptr::write_unaligned(pp_notify_info, info as LPVOID);
    }
    TRUE
}

pub unsafe extern "win64" fn FreePrinterNotifyInfo(info: *mut PRINTER_NOTIFY_INFO) -> BOOL {
    if !info.is_null() {
        crate::heap::free(info as LPVOID);
    }
    TRUE
}

pub unsafe extern "win64" fn FindClosePrinterChangeNotification(h_change: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.notify_handles.remove(&(h_change as usize)).is_some() {
        drop(st);
        crate::handles::close(h_change);
        TRUE
    } else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn WaitForPrinterChange(printer: HANDLE, _flags: u32) -> u32 {
    let valid = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .contains_key(&(printer as usize));
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    0x8000_0000 // PRINTER_CHANGE_TIMEOUT
}

pub unsafe extern "win64" fn StartDocDlgW(printer: HANDLE, doc: *mut DOCINFOW) -> LPWSTR {
    if doc.is_null() {
        return std::ptr::null_mut();
    }
    let port_name = {
        let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, .. } }) =
            st.handles.get(&(printer as usize))
        else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        };
        st.find_printer(printer_name)
            .map(|p| p.port_name.clone())
            .unwrap_or_default()
    };
    let di = std::ptr::read_unaligned(doc);
    let out_opt = read_wide_z_opt(di.lpszOutput, MAX_STR);
    let Some(output) = out_opt.filter(|s| !s.is_empty()) else {
        return std::ptr::null_mut();
    };
    if output.eq_ignore_ascii_case("FILE:") || output.eq_ignore_ascii_case(&port_name) {
        return std::ptr::null_mut();
    }
    if output.contains(':') && !output.chars().nth(1).is_some_and(|c| c == ':') {
        return std::ptr::null_mut();
    }
    let w = crate::strings::to_wide_z(&output);
    let mem = crate::heap::alloc(w.len() * 2, false) as *mut u16;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    mem
}

pub unsafe extern "win64" fn StartDocDlgA(printer: HANDLE, doc: *mut DOCINFOA) -> LPSTR {
    if doc.is_null() {
        return std::ptr::null_mut();
    }
    let da = std::ptr::read_unaligned(doc);
    let s_doc = read_ansi_z_opt(da.lpszDocName, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let s_out = read_ansi_z_opt(da.lpszOutput, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let s_dt = read_ansi_z_opt(da.lpszDatatype, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    let mut dw = DOCINFOW {
        cbSize: std::mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: s_doc.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        lpszOutput: s_out.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        lpszDatatype: s_dt.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        fwType: da.fwType,
    };
    let ret_w = StartDocDlgW(printer, &mut dw);
    if ret_w.is_null() {
        return std::ptr::null_mut();
    }
    let s = read_wide_z(ret_w, MAX_STR);
    crate::heap::free(ret_w as LPVOID);
    let bytes = s.as_bytes();
    let mem = crate::heap::alloc(bytes.len() + 1, false) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    std::ptr::write_unaligned(mem.add(bytes.len()), 0u8);
    mem
}

pub unsafe extern "win64" fn CreatePrinterIC(printer: HANDLE, devmode: *mut DEVMODEW) -> HANDLE {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OpenHandle { kind: OpenHandleKind::Printer { ref printer_name, devmode: base_dm, .. } }) =
        st.handles.get(&(printer as usize))
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    };
    let pname = printer_name.clone();
    let mut dm = *base_dm;
    if let Some(in_dm) = read_devmode_w_unaligned(devmode) {
        merge_devmode_w(&mut dm, &in_dm);
    }
    let id = st.next_ic_handle;
    st.next_ic_handle = st.next_ic_handle.wrapping_add(1).max(0x5049_0001);
    st.ic_handles.insert(id, (pname, dm));
    id as HANDLE
}

pub unsafe extern "win64" fn DeletePrinterIC(h_ic: HANDLE) -> BOOL {
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.ic_handles.remove(&(h_ic as usize)).is_some() {
        TRUE
    } else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn PlayGdiScriptOnPrinterIC(
    h_ic: HANDLE,
    _p_in: *mut u8,
    _c_in: u32,
    _p_out: *mut u8,
    _c_out: u32,
    _ul: u32,
) -> BOOL {
    let valid = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ic_handles
        .contains_key(&(h_ic as usize));
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn DevQueryPrint(
    printer: HANDLE,
    devmode: *mut DEVMODEW,
    res_id: *mut u32,
) -> BOOL {
    let valid = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .contains_key(&(printer as usize));
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !devmode.is_null() && !is_valid_devmode_w(devmode, std::mem::size_of::<DEVMODEW>()) {
        if !res_id.is_null() {
            std::ptr::write_unaligned(res_id, 1);
        }
        return FALSE;
    }
    if !res_id.is_null() {
        std::ptr::write_unaligned(res_id, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn SpoolerDevQueryPrintW(
    printer: HANDLE,
    devmode: *mut DEVMODEW,
    res_id: *mut u32,
    _error_str: LPWSTR,
    _cch_error: u32,
) -> BOOL {
    DevQueryPrint(printer, devmode, res_id)
}

pub unsafe extern "win64" fn SpoolerInit() -> BOOL {
    let _ = spooler();
    TRUE
}

pub unsafe extern "win64" fn SpoolerPrinterEvent(
    _printer_name: LPWSTR,
    _event: i32,
    _flags: u32,
    _lparam: isize,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DocumentEvent(
    _printer: HANDLE,
    _hdc: HANDLE,
    _escape: i32,
    _cb_in: u32,
    _pv_in: LPVOID,
    _cb_out: u32,
    _pv_out: LPVOID,
) -> i32 {
    0 // DOCUMENTEVENT_UNSUPPORTED
}

pub unsafe extern "win64" fn PrinterProperties(_hwnd: HWND, printer: HANDLE) -> BOOL {
    let valid = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .contains_key(&(printer as usize));
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn ConnectToPrinterDlg(_hwnd: HWND, _flags: u32) -> HANDLE {
    set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PrinterMessageBoxW(
    _printer: HANDLE,
    _error: u32,
    _hwnd: HWND,
    _text: LPWSTR,
    _caption: LPWSTR,
    _ty: u32,
) -> u32 {
    1 // IDOK
}

pub unsafe extern "win64" fn PrinterMessageBoxA(
    _printer: HANDLE,
    _error: u32,
    _hwnd: HWND,
    _text: LPSTR,
    _caption: LPSTR,
    _ty: u32,
) -> u32 {
    1 // IDOK
}

pub unsafe extern "win64" fn AddPrinterConnectionW(name: LPWSTR) -> BOOL {
    let Some(s) = read_wide_z_opt(name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.find_printer(&s).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        FALSE
    }
}

pub unsafe extern "win64" fn AddPrinterConnectionA(name: LPSTR) -> BOOL {
    let mut w = read_ansi_z_opt(name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    AddPrinterConnectionW(w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()))
}

pub unsafe extern "win64" fn DeletePrinterConnectionW(name: LPWSTR) -> BOOL {
    let Some(s) = read_wide_z_opt(name, MAX_STR).filter(|s| !s.is_empty()) else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.find_printer(&s).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_PRINTER_NAME);
        FALSE
    }
}

pub unsafe extern "win64" fn DeletePrinterConnectionA(name: LPSTR) -> BOOL {
    let mut w = read_ansi_z_opt(name, MAX_STR).map(|s| crate::strings::to_wide_z(&s));
    DeletePrinterConnectionW(w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()))
}

pub unsafe extern "win64" fn GetSpoolFileHandle(printer: HANDLE) -> HANDLE {
    let valid = spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .contains_key(&(printer as usize));
    if !valid {
        set_last_error(err::ERROR_INVALID_HANDLE);
    } else {
        set_last_error(err::ERROR_NOT_SUPPORTED);
    }
    INVALID_HANDLE_VALUE
}

pub unsafe extern "win64" fn UploadPrinterDriverPackageW(
    _server: LPCWSTR,
    _inf_path: LPCWSTR,
    _env: LPCWSTR,
    _flags: u32,
    _hwnd: HWND,
    _dst: LPWSTR,
    _dst_len: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UploadPrinterDriverPackageA(
    _server: LPCSTR,
    _inf_path: LPCSTR,
    _env: LPCSTR,
    _flags: u32,
    _hwnd: HWND,
    _dst: LPSTR,
    _dst_len: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn PerfOpen(_context: LPWSTR) -> u32 {
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn PerfClose() -> u32 {
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn PerfCollect(
    _query: LPWSTR,
    _data: *mut LPVOID,
    size: *mut u32,
    obj_count: *mut u32,
) -> u32 {
    if !size.is_null() {
        std::ptr::write_unaligned(size, 0);
    }
    if !obj_count.is_null() {
        std::ptr::write_unaligned(obj_count, 0);
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetAllocFailCount(
    _printer: HANDLE,
    _fail_count: u32,
    _alloc_count: u32,
    _flags: u32,
    _reserved: u32,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

// Legacy 16-bit/Win3.1 compatibility exports & ordinal-only exports
pub unsafe extern "win64" fn DeviceMode(
    hwnd: HWND,
    hinst: HANDLE,
    device_name: LPSTR,
    port: LPSTR,
) -> LONG {
    ExtDeviceMode(
        hwnd,
        hinst,
        std::ptr::null_mut(),
        device_name,
        port,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        DM_IN_PROMPT | DM_OUT_DEFAULT,
    )
}

pub unsafe extern "win64" fn DEVICEMODE(
    hwnd: HWND,
    hinst: HANDLE,
    device_name: LPSTR,
    port: LPSTR,
) -> LONG {
    DeviceMode(hwnd, hinst, device_name, port)
}

pub unsafe extern "win64" fn EXTDEVICEMODE(
    hwnd: HWND,
    hinst: HANDLE,
    dm_out: *mut DEVMODEA,
    dev: LPSTR,
    port: LPSTR,
    dm_in: *mut DEVMODEA,
    profile: LPSTR,
    mode: u32,
) -> LONG {
    ExtDeviceMode(hwnd, hinst, dm_out, dev, port, dm_in, profile, mode)
}

pub unsafe extern "win64" fn DEVICECAPABILITIES(
    device: LPCSTR,
    port: LPCSTR,
    cap: u16,
    output: LPSTR,
    devmode: *mut DEVMODEA,
) -> INT {
    DeviceCapabilitiesA(device, port, cap, output, devmode)
}

pub unsafe extern "win64" fn AdvancedSetupDialog(
    hwnd: HWND,
    _hinst: HANDLE,
    dm_in: *mut DEVMODEA,
    dm_out: *mut DEVMODEA,
) -> LONG {
    let mode = DM_OUT_BUFFER | if !dm_in.is_null() { DM_IN_BUFFER } else { 0 };
    DocumentPropertiesA(hwnd, std::ptr::null_mut(), std::ptr::null_mut(), dm_out, dm_in, mode)
}

pub unsafe extern "win64" fn ADVANCEDSETUPDIALOG(
    hwnd: HWND,
    hinst: HANDLE,
    dm_in: *mut DEVMODEA,
    dm_out: *mut DEVMODEA,
) -> LONG {
    AdvancedSetupDialog(hwnd, hinst, dm_in, dm_out)
}

// Ordinal-only winspool.drv exports (100..103, 205..232)
pub unsafe extern "win64" fn EnumPrinterPropertySheets(
    _printer: HANDLE,
    _hwnd: HWND,
    _pfn_add: LPVOID,
    _lparam: isize,
) -> LONG {
    0
}

pub unsafe extern "win64" fn ClusterSplOpen(
    _server: LPCWSTR,
    _resource: LPCWSTR,
    ph_spooler: *mut HANDLE,
    _name: LPCWSTR,
    _address: LPCWSTR,
) -> BOOL {
    if !ph_spooler.is_null() {
        std::ptr::write_unaligned(ph_spooler, std::ptr::null_mut());
    }
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn ClusterSplClose(_h_spooler: HANDLE) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn ClusterSplIsAlive(_h_spooler: HANDLE) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SplReadPrinter(
    printer: HANDLE,
    pp_buf: *mut *mut u8,
    cb_buf: u32,
) -> BOOL {
    if pp_buf.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let buf = crate::heap::alloc(cb_buf.max(1) as usize, true) as *mut u8;
    if buf.is_null() {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let mut read = 0u32;
    let ok = ReadPrinter(printer, buf as LPVOID, cb_buf, &mut read);
    if ok == FALSE {
        crate::heap::free(buf as LPVOID);
        std::ptr::write_unaligned(pp_buf, std::ptr::null_mut());
        return FALSE;
    }
    std::ptr::write_unaligned(pp_buf, buf);
    TRUE
}

pub unsafe extern "win64" fn AddPerMachineConnectionW(
    _server: LPCWSTR,
    _printer_name: LPCWSTR,
    _print_server: LPCWSTR,
    _provider: LPCWSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn AddPerMachineConnectionA(
    _server: LPCSTR,
    _printer_name: LPCSTR,
    _print_server: LPCSTR,
    _provider: LPCSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn DeletePerMachineConnectionW(
    _server: LPCWSTR,
    _printer_name: LPCWSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn DeletePerMachineConnectionA(
    _server: LPCSTR,
    _printer_name: LPCSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn EnumPerMachineConnectionsW(
    _server: LPCWSTR,
    _p_buf: *mut u8,
    _cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, 0);
    }
    if !pc_returned.is_null() {
        std::ptr::write_unaligned(pc_returned, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn EnumPerMachineConnectionsA(
    _server: LPCSTR,
    _p_buf: *mut u8,
    _cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, 0);
    }
    if !pc_returned.is_null() {
        std::ptr::write_unaligned(pc_returned, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn LoadPrinterDriver(_printer: HANDLE) -> HANDLE {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn RefCntLoadDriver(
    _driver_file: LPCWSTR,
    _flags: u32,
    _version: u32,
    _use_ref_cnt: BOOL,
) -> HANDLE {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn RefCntUnloadDriver(_h_drv: HANDLE, _force: BOOL) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ForceUnloadDriver(_driver_file: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PublishPrinterW(
    _hwnd: HWND,
    _unc_name: LPCWSTR,
    _printer_name: LPCWSTR,
    _server_name: LPCWSTR,
    _p_dn: *mut LPWSTR,
    _action: u32,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn PublishPrinterA(
    _hwnd: HWND,
    _unc_name: LPCSTR,
    _printer_name: LPCSTR,
    _server_name: LPCSTR,
    _p_dn: *mut LPSTR,
    _action: u32,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn CallCommonPropertySheetUI(
    hwnd: HWND,
    callback: LPVOID,
    lparam: isize,
    result: *mut u32,
) -> LONG {
    crate::misc::compstui::CommonPropertySheetUIW(hwnd, callback, lparam, result)
}

pub unsafe extern "win64" fn PrintUIQueueCreate(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PrintUIPrinterPropPages(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PrintUIDocumentDefaults(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SendRecvBidiData(
    _printer: HANDLE,
    _action: LPCWSTR,
    _req: LPVOID,
    pp_res: *mut LPVOID,
) -> u32 {
    if !pp_res.is_null() {
        std::ptr::write_unaligned(pp_res, std::ptr::null_mut());
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RouterFreeBidiResponseContainer(res: LPVOID) {
    if !res.is_null() {
        crate::heap::free(res);
    }
}

pub unsafe extern "win64" fn ExternalConnectToLd64In32Server(_server: LPCWSTR) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PrintUIWebPnpEntry(_p: LPCWSTR) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn PrintUIWebPnpPostEntry(
    _a: BOOL,
    _b: LPCWSTR,
    _c: LPCWSTR,
    _d: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn PrintUICreateInstance(
    _riid: *const c_void,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
    E_NOINTERFACE
}

pub unsafe extern "win64" fn PrintUIDocumentPropertiesWrap(
    hwnd: HWND,
    printer: HANDLE,
    device_name: LPWSTR,
    dm_out: *mut DEVMODEW,
    dm_in: *mut DEVMODEW,
    mode: u32,
    _flags: u32,
) -> LONG {
    DocumentPropertiesW(hwnd, printer, device_name, dm_out, dm_in, mode)
}

pub unsafe extern "win64" fn PrintUIPrinterSetup(
    _hwnd: HWND,
    _action: u32,
    _cch: u32,
    _buf: LPWSTR,
    _pcch: *mut u32,
    _server: LPCWSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PrintUIServerPropPages(
    _hwnd: HWND,
    _server_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn AddDriverCatalog(
    _printer: HANDLE,
    _level: u32,
    _info: LPVOID,
    _flags: u32,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{read_ansi_z, read_wide_z, to_wide_z};
    use crate::teb::last_error as get_last_error;

    #[test]
    fn default_printer_and_open_close_roundtrip() {
        unsafe {
            let mut sz = 0u32;
            assert_eq!(GetDefaultPrinterW(std::ptr::null_mut(), &mut sz), FALSE);
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(sz > 1);

            let mut wbuf = vec![0u16; sz as usize];
            assert_eq!(GetDefaultPrinterW(wbuf.as_mut_ptr(), &mut sz), TRUE);
            let def_name = read_wide_z(wbuf.as_ptr(), wbuf.len());
            assert_eq!(def_name, DEFAULT_PRINTER_NAME);

            let mut asz = 0u32;
            assert_eq!(GetDefaultPrinterA(std::ptr::null_mut(), &mut asz), FALSE);
            let mut abuf = vec![0u8; asz as usize];
            assert_eq!(GetDefaultPrinterA(abuf.as_mut_ptr(), &mut asz), TRUE);
            assert_eq!(read_ansi_z(abuf.as_ptr(), abuf.len()), DEFAULT_PRINTER_NAME);

            // SetDefaultPrinterW with unknown printer fails cleanly
            let bad = to_wide_z("NoSuchPrinter_XYZ_999");
            assert_eq!(SetDefaultPrinterW(bad.as_ptr()), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PRINTER_NAME);

            // Open and close default printer
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(wbuf.as_mut_ptr(), &mut h, std::ptr::null_mut()), TRUE);
            assert!(!h.is_null());
            assert_eq!(ClosePrinter(h), TRUE);
            assert_eq!(ClosePrinter(h), FALSE);
        }
    }

    #[test]
    fn enum_printers_get_printer_and_devmode_validation() {
        unsafe {
            let mut needed = 0u32;
            let mut returned = 0u32;
            assert_eq!(
                EnumPrintersW(
                    PRINTER_ENUM_LOCAL,
                    std::ptr::null_mut(),
                    2,
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                    &mut returned,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(needed >= std::mem::size_of::<PRINTER_INFO_2W>() as u32);

            let mut buf = vec![0u8; needed as usize + 1];
            // Test unaligned buffer offset (+1 byte)
            let unaligned = buf.as_mut_ptr().add(1);
            assert_eq!(
                EnumPrintersW(
                    PRINTER_ENUM_LOCAL,
                    std::ptr::null_mut(),
                    2,
                    unaligned,
                    needed,
                    &mut needed,
                    &mut returned,
                ),
                TRUE
            );
            assert!(returned >= 1);
            let pi2 = std::ptr::read_unaligned(unaligned as *const PRINTER_INFO_2W);
            assert_eq!(read_wide_z(pi2.pPrinterName, 128), DEFAULT_PRINTER_NAME);
            assert_eq!(IsValidDevmodeW(pi2.pDevMode, std::mem::size_of::<DEVMODEW>()), TRUE);
            assert_eq!(IsValidDevmodeW(pi2.pDevMode, 16), FALSE);

            let mut dm_a = DEVMODEA::default();
            assert_eq!(
                ConvertUnicodeDevModeToAnsiDevMode(std::ptr::null_mut(), pi2.pDevMode, &mut dm_a),
                TRUE
            );
            assert_eq!(IsValidDevmodeA(&mut dm_a, std::mem::size_of::<DEVMODEA>()), TRUE);
            assert_eq!(IsValidDevmodeA(&mut dm_a, 10), FALSE);
        }
    }

    #[test]
    fn document_properties_and_device_capabilities() {
        unsafe {
            let mut pname = to_wide_z(DEFAULT_PRINTER_NAME);
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(pname.as_mut_ptr(), &mut h, std::ptr::null_mut()), TRUE);

            let sz = DocumentPropertiesW(
                std::ptr::null_mut(),
                h,
                pname.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            assert_eq!(sz, std::mem::size_of::<DEVMODEW>() as LONG);

            let mut dm_in = default_devmode_w(DEFAULT_PRINTER_NAME);
            dm_in.dmFields = DM_ORIENTATION | DM_COPIES;
            dm_in.dmOrientation = DMORIENT_LANDSCAPE;
            dm_in.dmCopies = 3;

            let mut dm_out = DEVMODEW::default();
            assert_eq!(
                DocumentPropertiesW(
                    std::ptr::null_mut(),
                    h,
                    pname.as_mut_ptr(),
                    &mut dm_out,
                    &mut dm_in,
                    DM_IN_BUFFER | DM_OUT_BUFFER,
                ),
                1
            );
            assert_eq!(dm_out.dmOrientation, DMORIENT_LANDSCAPE);
            assert_eq!(dm_out.dmCopies, 3);

            // DeviceCapabilitiesW papers / sizes / names
            let npapers = DeviceCapabilitiesW(
                pname.as_ptr(),
                std::ptr::null(),
                DC_PAPERS,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(npapers >= 5);
            assert_eq!(
                DeviceCapabilitiesW(
                    pname.as_ptr(),
                    std::ptr::null(),
                    DC_PAPERSIZE,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ),
                npapers
            );
            assert_eq!(
                DeviceCapabilitiesW(
                    pname.as_ptr(),
                    std::ptr::null(),
                    DC_COLORDEVICE,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ),
                1
            );

            assert_eq!(ClosePrinter(h), TRUE);
        }
    }

    #[test]
    fn print_job_spool_write_read_and_forms_and_data() {
        unsafe {
            let mut pname = to_wide_z(DEFAULT_PRINTER_NAME);
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(pname.as_mut_ptr(), &mut h, std::ptr::null_mut()), TRUE);

            let mut doc_name = to_wide_z("TestDoc");
            let mut datatype = to_wide_z("RAW");
            let mut di = DOC_INFO_1W {
                pDocName: doc_name.as_mut_ptr(),
                pOutputFile: std::ptr::null_mut(),
                pDatatype: datatype.as_mut_ptr(),
            };
            let job_id = StartDocPrinterW(h, 1, &mut di as *mut DOC_INFO_1W as *mut u8);
            assert!(job_id > 0);
            assert_eq!(StartPagePrinter(h), TRUE);

            let payload = b"Hello Print Spooler!";
            let mut written = 0u32;
            assert_eq!(
                WritePrinter(h, payload.as_ptr() as LPVOID, payload.len() as u32, &mut written),
                TRUE
            );
            assert_eq!(written, payload.len() as u32);
            assert_eq!(EndPagePrinter(h), TRUE);
            assert_eq!(EndDocPrinter(h), TRUE);

            // Open the spooled job via `<printer>,Job <id>` and read it back
            let mut job_spec = to_wide_z(&format!("{DEFAULT_PRINTER_NAME},Job {job_id}"));
            let mut hj: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(job_spec.as_mut_ptr(), &mut hj, std::ptr::null_mut()), TRUE);
            let mut rbuf = [0u8; 64];
            let mut rbytes = 0u32;
            assert_eq!(ReadPrinter(hj, rbuf.as_mut_ptr() as LPVOID, rbuf.len() as u32, &mut rbytes), TRUE);
            assert_eq!(&rbuf[..rbytes as usize], payload);
            assert_eq!(ClosePrinter(hj), TRUE);

            // Clean up job
            assert_eq!(SetJobW(h, job_id, 0, std::ptr::null_mut(), JOB_CONTROL_DELETE), TRUE);

            // Forms: builtin Letter exists and cannot be deleted; custom form can be added & deleted
            let mut form_letter = to_wide_z("Letter");
            let mut fneed = 0u32;
            assert_eq!(GetFormW(h, form_letter.as_mut_ptr(), 1, std::ptr::null_mut(), 0, &mut fneed), FALSE);
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(DeleteFormW(h, form_letter.as_mut_ptr()), FALSE);

            let mut custom_name = to_wide_z("CustomForm_Test_1");
            let mut fi = FORM_INFO_1W {
                Flags: FORM_USER,
                pName: custom_name.as_mut_ptr(),
                Size: SIZEL { cx: 100000, cy: 150000 },
                ImageableArea: RECTL { left: 0, top: 0, right: 100000, bottom: 150000 },
            };
            assert_eq!(AddFormW(h, 1, &mut fi as *mut FORM_INFO_1W as *mut u8), TRUE);
            assert_eq!(DeleteFormW(h, custom_name.as_mut_ptr()), TRUE);

            // PrinterData roundtrip
            let mut val_name = to_wide_z("TestKeyVal");
            let mut val_num = 42u32;
            assert_eq!(
                SetPrinterDataW(h, val_name.as_mut_ptr(), REG_DWORD, &mut val_num as *mut u32 as *mut u8, 4),
                err::ERROR_SUCCESS
            );
            let mut out_ty = 0u32;
            let mut out_val = 0u32;
            let mut out_need = 0u32;
            assert_eq!(
                GetPrinterDataW(
                    h,
                    val_name.as_mut_ptr(),
                    &mut out_ty,
                    &mut out_val as *mut u32 as *mut u8,
                    4,
                    &mut out_need,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(out_ty, REG_DWORD);
            assert_eq!(out_val, 42);
            let key = to_wide_z("PrinterDriverData");
            assert_eq!(DeletePrinterDataExW(h, key.as_ptr(), val_name.as_ptr()), err::ERROR_SUCCESS);

            assert_eq!(ClosePrinter(h), TRUE);
        }
    }

    #[test]
    fn xcv_monitor_and_enum_ports_monitors() {
        unsafe {
            let mut xcv_name = to_wide_z(",XcvMonitor Local Port");
            let mut hxcv: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(xcv_name.as_mut_ptr(), &mut hxcv, std::ptr::null_mut()), TRUE);
            let cmd = to_wide_z("MonitorUI");
            let mut out = [0u16; 64];
            let mut needed = 0u32;
            let mut status = 0u32;
            assert_eq!(
                XcvDataW(
                    hxcv,
                    cmd.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    out.as_mut_ptr() as *mut u8,
                    (out.len() * 2) as u32,
                    &mut needed,
                    &mut status,
                ),
                TRUE
            );
            assert_eq!(status, err::ERROR_SUCCESS);
            assert_eq!(read_wide_z(out.as_ptr(), out.len()), "localui.dll");
            assert_eq!(ClosePrinter(hxcv), TRUE);
        }
    }

    #[test]
    fn convert_devmode_legacy_dmsize_and_document_properties_a_modes() {
        unsafe {
            // Legacy smaller DEVMODEA (dmSize = 124) with 8 private extra bytes right at offset 124.
            let extra_tag: [u8; 8] = [0xDE, 0xAD, 0xBE, 0xEF, 0x11, 0x22, 0x33, 0x44];
            let mut legacy_a = vec![0u8; 124 + 8];
            legacy_a[..4].copy_from_slice(b"Old\0");
            std::ptr::write_unaligned(legacy_a.as_mut_ptr().add(36) as *mut u16, 124u16); // dmSize
            std::ptr::write_unaligned(legacy_a.as_mut_ptr().add(38) as *mut u16, 8u16); // dmDriverExtra
            legacy_a[124..132].copy_from_slice(&extra_tag);

            let mut out_w_buf = vec![0u8; std::mem::size_of::<DEVMODEW>() + 8];
            assert_eq!(
                ConvertAnsiDevModeToUnicodeDevMode(
                    std::ptr::null_mut(),
                    legacy_a.as_ptr() as *const DEVMODEA,
                    out_w_buf.as_mut_ptr() as *mut DEVMODEW,
                ),
                TRUE
            );
            assert_eq!(
                &out_w_buf[std::mem::size_of::<DEVMODEW>()..std::mem::size_of::<DEVMODEW>() + 8],
                &extra_tag
            );

            // Legacy smaller DEVMODEW (dmSize = 188) with 8 private extra bytes right at offset 188.
            let extra_tag_w: [u8; 8] = [0xCA, 0xFE, 0xBA, 0xBE, 0x55, 0x66, 0x77, 0x88];
            let mut legacy_w = vec![0u8; 188 + 8];
            std::ptr::write_unaligned(legacy_w.as_mut_ptr().add(68) as *mut u16, 188u16); // dmSize
            std::ptr::write_unaligned(legacy_w.as_mut_ptr().add(70) as *mut u16, 8u16); // dmDriverExtra
            legacy_w[188..196].copy_from_slice(&extra_tag_w);

            let mut out_a_buf = vec![0u8; std::mem::size_of::<DEVMODEA>() + 8];
            assert_eq!(
                ConvertUnicodeDevModeToAnsiDevMode(
                    std::ptr::null_mut(),
                    legacy_w.as_ptr() as *const DEVMODEW,
                    out_a_buf.as_mut_ptr() as *mut DEVMODEA,
                ),
                TRUE
            );
            assert_eq!(
                &out_a_buf[std::mem::size_of::<DEVMODEA>()..std::mem::size_of::<DEVMODEA>() + 8],
                &extra_tag_w
            );

            // DocumentPropertiesA with devmode_output == NULL and mode == DM_OUT_BUFFER returns DEVMODEA size (156).
            let mut pname = to_wide_z(DEFAULT_PRINTER_NAME);
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenPrinterW(pname.as_mut_ptr(), &mut h, std::ptr::null_mut()), TRUE);

            let sz_out_buf = DocumentPropertiesA(
                std::ptr::null_mut(),
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                DM_OUT_BUFFER,
            );
            assert_eq!(sz_out_buf, std::mem::size_of::<DEVMODEA>() as LONG);

            // DocumentPropertiesA with DM_OUT_DEFAULT only (without DM_OUT_BUFFER) must NOT clobber devmode_output.
            let mut sentinel_out = DEVMODEA::default();
            sentinel_out.dmCopies = 77;
            sentinel_out.dmOrientation = DMORIENT_LANDSCAPE;
            let ret_def = DocumentPropertiesA(
                std::ptr::null_mut(),
                h,
                std::ptr::null_mut(),
                &mut sentinel_out,
                std::ptr::null_mut(),
                DM_OUT_DEFAULT,
            );
            assert_eq!(ret_def, 1);
            assert_eq!(sentinel_out.dmCopies, 77);
            assert_eq!(sentinel_out.dmOrientation, DMORIENT_LANDSCAPE);

            assert_eq!(ClosePrinter(h), TRUE);
        }
    }
}
