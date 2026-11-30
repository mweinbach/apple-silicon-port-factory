//! Shared thread-safe Windows print spooler state, Win64 ABI structures,
//! built-in Windows forms, and handle management.
//!
//! Ported from Wine 11.23 dlls/winspool.drv/ and dlls/localspl/ (LGPL-2.1-or-later).

#![allow(dead_code)]

use super::devmode::{default_devmode_w, DEVMODEA, DEVMODEW};
use crate::types::*;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Print spooler error codes (winerror.h)
// ---------------------------------------------------------------------------

pub const ERROR_BAD_NETPATH: u32 = 53;
pub const ERROR_INVALID_LEVEL: u32 = 124;
pub const ERROR_CAN_NOT_COMPLETE: u32 = 1003;
pub const ERROR_CANCELLED: u32 = 1223;
pub const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
pub const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
pub const RPC_X_NULL_REF_POINTER: u32 = 1780;
pub const ERROR_INVALID_USER_BUFFER: u32 = 1784;
pub const ERROR_PRINTER_DRIVER_ALREADY_INSTALLED: u32 = 1795;
pub const ERROR_UNKNOWN_PORT: u32 = 1796;
pub const ERROR_UNKNOWN_PRINTER_DRIVER: u32 = 1797;
pub const ERROR_UNKNOWN_PRINTPROCESSOR: u32 = 1798;
pub const ERROR_INVALID_PRIORITY: u32 = 1800;
pub const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
pub const ERROR_PRINTER_ALREADY_EXISTS: u32 = 1802;
pub const ERROR_INVALID_PRINTER_COMMAND: u32 = 1803;
pub const ERROR_INVALID_DATATYPE: u32 = 1804;
pub const ERROR_INVALID_ENVIRONMENT: u32 = 1805;
pub const ERROR_INVALID_FORM_NAME: u32 = 1902;
pub const ERROR_INVALID_FORM_SIZE: u32 = 1903;
pub const ERROR_INVALID_PRINTER_STATE: u32 = 1906;
pub const ERROR_UNKNOWN_PRINT_MONITOR: u32 = 3000;
pub const ERROR_SPL_NO_STARTDOC: u32 = 3003;
pub const ERROR_PRINT_PROCESSOR_ALREADY_INSTALLED: u32 = 3005;
pub const ERROR_PRINT_MONITOR_ALREADY_INSTALLED: u32 = 3006;
pub const ERROR_PRINTER_HAS_JOBS_QUEUED: u32 = 3009;
pub const ERROR_PRINTER_NOT_FOUND: u32 = 3012;

// ---------------------------------------------------------------------------
// Spooler flags & constants (winspool.h)
// ---------------------------------------------------------------------------

pub const PRINTER_ATTRIBUTE_QUEUED: u32 = 0x0000_0001;
pub const PRINTER_ATTRIBUTE_DIRECT: u32 = 0x0000_0002;
pub const PRINTER_ATTRIBUTE_DEFAULT: u32 = 0x0000_0004;
pub const PRINTER_ATTRIBUTE_SHARED: u32 = 0x0000_0008;
pub const PRINTER_ATTRIBUTE_NETWORK: u32 = 0x0000_0010;
pub const PRINTER_ATTRIBUTE_LOCAL: u32 = 0x0000_0040;

pub const PRINTER_CONTROL_PAUSE: u32 = 1;
pub const PRINTER_CONTROL_RESUME: u32 = 2;
pub const PRINTER_CONTROL_PURGE: u32 = 3;
pub const PRINTER_CONTROL_SET_STATUS: u32 = 4;

pub const PRINTER_STATUS_PAUSED: u32 = 0x0000_0001;

pub const PRINTER_ENUM_DEFAULT: u32 = 0x0000_0001;
pub const PRINTER_ENUM_LOCAL: u32 = 0x0000_0002;
pub const PRINTER_ENUM_CONNECTIONS: u32 = 0x0000_0004;
pub const PRINTER_ENUM_NAME: u32 = 0x0000_0008;
pub const PRINTER_ENUM_REMOTE: u32 = 0x0000_0010;
pub const PRINTER_ENUM_SHARED: u32 = 0x0000_0020;
pub const PRINTER_ENUM_NETWORK: u32 = 0x0000_0040;
pub const PRINTER_ENUM_ICON8: u32 = 0x0080_0000;

pub const JOB_CONTROL_PAUSE: u32 = 1;
pub const JOB_CONTROL_RESUME: u32 = 2;
pub const JOB_CONTROL_CANCEL: u32 = 3;
pub const JOB_CONTROL_RESTART: u32 = 4;
pub const JOB_CONTROL_DELETE: u32 = 5;
pub const JOB_CONTROL_SENT_TO_PRINTER: u32 = 6;
pub const JOB_CONTROL_LAST_PAGE_EJECTED: u32 = 7;

pub const JOB_STATUS_PAUSED: u32 = 0x0001;
pub const JOB_STATUS_DELETING: u32 = 0x0004;
pub const JOB_STATUS_SPOOLING: u32 = 0x0008;
pub const JOB_STATUS_PRINTING: u32 = 0x0010;
pub const JOB_STATUS_PRINTED: u32 = 0x0080;
pub const JOB_STATUS_DELETED: u32 = 0x0100;
pub const JOB_STATUS_RESTART: u32 = 0x0800;

pub const FORM_USER: u32 = 0;
pub const FORM_BUILTIN: u32 = 1;
pub const FORM_PRINTER: u32 = 2;
pub const STRING_NONE: u32 = 1;

pub const PORT_TYPE_WRITE: u32 = 1;

pub const REG_SZ: u32 = 1;
pub const REG_DWORD: u32 = 4;

pub const DEFAULT_PRINTER_NAME: &str = "Microsoft Print to PDF";
pub const DEFAULT_DRIVER_NAME: &str = "Microsoft Print To PDF";
pub const DEFAULT_PORT_NAME: &str = "PORTPROMPT:";
pub const DEFAULT_PRINT_PROCESSOR: &str = "winprint";
pub const DEFAULT_DATATYPE: &str = "RAW";
pub const LOCAL_MONITOR_NAME: &str = "Local Port";
pub const LOCAL_PORT_DESC: &str = "Local Port";
pub const DEFAULT_ENV: &str = "Windows x64";

// ---------------------------------------------------------------------------
// Win64 ABI spooler structures (winspool.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SIZEL {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RECTL {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_DEFAULTSA {
    pub pDatatype: LPSTR,
    pub pDevMode: *mut DEVMODEA,
    pub DesiredAccess: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_DEFAULTSW {
    pub pDatatype: LPWSTR,
    pub pDevMode: *mut DEVMODEW,
    pub DesiredAccess: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_OPTIONS {
    pub cbSize: u32,
    pub dwFlags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_1A {
    pub Flags: u32,
    pub pDescription: LPSTR,
    pub pName: LPSTR,
    pub pComment: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_1W {
    pub Flags: u32,
    pub pDescription: LPWSTR,
    pub pName: LPWSTR,
    pub pComment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_2A {
    pub pServerName: LPSTR,
    pub pPrinterName: LPSTR,
    pub pShareName: LPSTR,
    pub pPortName: LPSTR,
    pub pDriverName: LPSTR,
    pub pComment: LPSTR,
    pub pLocation: LPSTR,
    pub pDevMode: *mut DEVMODEA,
    pub pSepFile: LPSTR,
    pub pPrintProcessor: LPSTR,
    pub pDatatype: LPSTR,
    pub pParameters: LPSTR,
    pub pSecurityDescriptor: *mut c_void,
    pub Attributes: u32,
    pub Priority: u32,
    pub DefaultPriority: u32,
    pub StartTime: u32,
    pub UntilTime: u32,
    pub Status: u32,
    pub cJobs: u32,
    pub AveragePPM: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_2W {
    pub pServerName: LPWSTR,
    pub pPrinterName: LPWSTR,
    pub pShareName: LPWSTR,
    pub pPortName: LPWSTR,
    pub pDriverName: LPWSTR,
    pub pComment: LPWSTR,
    pub pLocation: LPWSTR,
    pub pDevMode: *mut DEVMODEW,
    pub pSepFile: LPWSTR,
    pub pPrintProcessor: LPWSTR,
    pub pDatatype: LPWSTR,
    pub pParameters: LPWSTR,
    pub pSecurityDescriptor: *mut c_void,
    pub Attributes: u32,
    pub Priority: u32,
    pub DefaultPriority: u32,
    pub StartTime: u32,
    pub UntilTime: u32,
    pub Status: u32,
    pub cJobs: u32,
    pub AveragePPM: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_3 {
    pub pSecurityDescriptor: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_4A {
    pub pPrinterName: LPSTR,
    pub pServerName: LPSTR,
    pub Attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_4W {
    pub pPrinterName: LPWSTR,
    pub pServerName: LPWSTR,
    pub Attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_5A {
    pub pPrinterName: LPSTR,
    pub pPortName: LPSTR,
    pub Attributes: u32,
    pub DeviceNotSelectedTimeout: u32,
    pub TransmissionRetryTimeout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_5W {
    pub pPrinterName: LPWSTR,
    pub pPortName: LPWSTR,
    pub Attributes: u32,
    pub DeviceNotSelectedTimeout: u32,
    pub TransmissionRetryTimeout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_6 {
    pub dwStatus: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_7A {
    pub pszObjectGUID: LPSTR,
    pub dwAction: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_7W {
    pub pszObjectGUID: LPWSTR,
    pub dwAction: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_8A {
    pub pDevMode: *mut DEVMODEA,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_INFO_8W {
    pub pDevMode: *mut DEVMODEW,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOB_INFO_1A {
    pub JobId: u32,
    pub pPrinterName: LPSTR,
    pub pMachineName: LPSTR,
    pub pUserName: LPSTR,
    pub pDocument: LPSTR,
    pub pDatatype: LPSTR,
    pub pStatus: LPSTR,
    pub Status: u32,
    pub Priority: u32,
    pub Position: u32,
    pub TotalPages: u32,
    pub PagesPrinted: u32,
    pub Submitted: SYSTEMTIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOB_INFO_1W {
    pub JobId: u32,
    pub pPrinterName: LPWSTR,
    pub pMachineName: LPWSTR,
    pub pUserName: LPWSTR,
    pub pDocument: LPWSTR,
    pub pDatatype: LPWSTR,
    pub pStatus: LPWSTR,
    pub Status: u32,
    pub Priority: u32,
    pub Position: u32,
    pub TotalPages: u32,
    pub PagesPrinted: u32,
    pub Submitted: SYSTEMTIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOB_INFO_2A {
    pub JobId: u32,
    pub pPrinterName: LPSTR,
    pub pMachineName: LPSTR,
    pub pUserName: LPSTR,
    pub pDocument: LPSTR,
    pub pNotifyName: LPSTR,
    pub pDatatype: LPSTR,
    pub pPrintProcessor: LPSTR,
    pub pParameters: LPSTR,
    pub pDriverName: LPSTR,
    pub pDevMode: *mut DEVMODEA,
    pub pStatus: LPSTR,
    pub pSecurityDescriptor: *mut c_void,
    pub Status: u32,
    pub Priority: u32,
    pub Position: u32,
    pub StartTime: u32,
    pub UntilTime: u32,
    pub TotalPages: u32,
    pub Size: u32,
    pub Submitted: SYSTEMTIME,
    pub Time: u32,
    pub PagesPrinted: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOB_INFO_2W {
    pub JobId: u32,
    pub pPrinterName: LPWSTR,
    pub pMachineName: LPWSTR,
    pub pUserName: LPWSTR,
    pub pDocument: LPWSTR,
    pub pNotifyName: LPWSTR,
    pub pDatatype: LPWSTR,
    pub pPrintProcessor: LPWSTR,
    pub pParameters: LPWSTR,
    pub pDriverName: LPWSTR,
    pub pDevMode: *mut DEVMODEW,
    pub pStatus: LPWSTR,
    pub pSecurityDescriptor: *mut c_void,
    pub Status: u32,
    pub Priority: u32,
    pub Position: u32,
    pub StartTime: u32,
    pub UntilTime: u32,
    pub TotalPages: u32,
    pub Size: u32,
    pub Submitted: SYSTEMTIME,
    pub Time: u32,
    pub PagesPrinted: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOB_INFO_3 {
    pub JobId: u32,
    pub NextJobId: u32,
    pub Reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ADDJOB_INFO_1A {
    pub Path: LPSTR,
    pub JobId: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ADDJOB_INFO_1W {
    pub Path: LPWSTR,
    pub JobId: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DOC_INFO_1A {
    pub pDocName: LPSTR,
    pub pOutputFile: LPSTR,
    pub pDatatype: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DOC_INFO_1W {
    pub pDocName: LPWSTR,
    pub pOutputFile: LPWSTR,
    pub pDatatype: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DOCINFOA {
    pub cbSize: i32,
    pub lpszDocName: LPCSTR,
    pub lpszOutput: LPCSTR,
    pub lpszDatatype: LPCSTR,
    pub fwType: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DOCINFOW {
    pub cbSize: i32,
    pub lpszDocName: LPCWSTR,
    pub lpszOutput: LPCWSTR,
    pub lpszDatatype: LPCWSTR,
    pub fwType: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FORM_INFO_1A {
    pub Flags: u32,
    pub pName: LPSTR,
    pub Size: SIZEL,
    pub ImageableArea: RECTL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FORM_INFO_1W {
    pub Flags: u32,
    pub pName: LPWSTR,
    pub Size: SIZEL,
    pub ImageableArea: RECTL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FORM_INFO_2A {
    pub Flags: u32,
    pub pName: LPSTR,
    pub Size: SIZEL,
    pub ImageableArea: RECTL,
    pub pKeyword: LPCSTR,
    pub StringType: u32,
    pub pMuiDll: LPSTR,
    pub dwResourceId: u32,
    pub pDisplayName: LPSTR,
    pub wLangId: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FORM_INFO_2W {
    pub Flags: u32,
    pub pName: LPWSTR,
    pub Size: SIZEL,
    pub ImageableArea: RECTL,
    pub pKeyword: LPCSTR,
    pub StringType: u32,
    pub pMuiDll: LPWSTR,
    pub dwResourceId: u32,
    pub pDisplayName: LPWSTR,
    pub wLangId: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PORT_INFO_1A {
    pub pName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PORT_INFO_1W {
    pub pName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PORT_INFO_2A {
    pub pPortName: LPSTR,
    pub pMonitorName: LPSTR,
    pub pDescription: LPSTR,
    pub fPortType: u32,
    pub Reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PORT_INFO_2W {
    pub pPortName: LPWSTR,
    pub pMonitorName: LPWSTR,
    pub pDescription: LPWSTR,
    pub fPortType: u32,
    pub Reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MONITOR_INFO_1A {
    pub pName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MONITOR_INFO_1W {
    pub pName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MONITOR_INFO_2A {
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDLLName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MONITOR_INFO_2W {
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDLLName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTPROCESSOR_INFO_1A {
    pub pName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTPROCESSOR_INFO_1W {
    pub pName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DATATYPES_INFO_1A {
    pub pName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DATATYPES_INFO_1W {
    pub pName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_1A {
    pub pName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_1W {
    pub pName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_2A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_2W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_3A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
    pub pHelpFile: LPSTR,
    pub pDependentFiles: LPSTR,
    pub pMonitorName: LPSTR,
    pub pDefaultDataType: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_3W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
    pub pHelpFile: LPWSTR,
    pub pDependentFiles: LPWSTR,
    pub pMonitorName: LPWSTR,
    pub pDefaultDataType: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_4A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
    pub pHelpFile: LPSTR,
    pub pDependentFiles: LPSTR,
    pub pMonitorName: LPSTR,
    pub pDefaultDataType: LPSTR,
    pub pszzPreviousNames: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_4W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
    pub pHelpFile: LPWSTR,
    pub pDependentFiles: LPWSTR,
    pub pMonitorName: LPWSTR,
    pub pDefaultDataType: LPWSTR,
    pub pszzPreviousNames: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_5A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
    pub dwDriverAttributes: u32,
    pub dwConfigVersion: u32,
    pub dwDriverVersion: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_5W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
    pub dwDriverAttributes: u32,
    pub dwConfigVersion: u32,
    pub dwDriverVersion: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_6A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
    pub pHelpFile: LPSTR,
    pub pDependentFiles: LPSTR,
    pub pMonitorName: LPSTR,
    pub pDefaultDataType: LPSTR,
    pub pszzPreviousNames: LPSTR,
    pub ftDriverDate: FILETIME,
    pub dwlDriverVersion: u64,
    pub pszMfgName: LPSTR,
    pub pszOEMUrl: LPSTR,
    pub pszHardwareID: LPSTR,
    pub pszProvider: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_6W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
    pub pHelpFile: LPWSTR,
    pub pDependentFiles: LPWSTR,
    pub pMonitorName: LPWSTR,
    pub pDefaultDataType: LPWSTR,
    pub pszzPreviousNames: LPWSTR,
    pub ftDriverDate: FILETIME,
    pub dwlDriverVersion: u64,
    pub pszMfgName: LPWSTR,
    pub pszOEMUrl: LPWSTR,
    pub pszHardwareID: LPWSTR,
    pub pszProvider: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_8A {
    pub cVersion: u32,
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDriverPath: LPSTR,
    pub pDataFile: LPSTR,
    pub pConfigFile: LPSTR,
    pub pHelpFile: LPSTR,
    pub pDependentFiles: LPSTR,
    pub pMonitorName: LPSTR,
    pub pDefaultDataType: LPSTR,
    pub pszzPreviousNames: LPSTR,
    pub ftDriverDate: FILETIME,
    pub dwlDriverVersion: u64,
    pub pszMfgName: LPSTR,
    pub pszOEMUrl: LPSTR,
    pub pszHardwareID: LPSTR,
    pub pszProvider: LPSTR,
    pub pszPrintProcessor: LPSTR,
    pub pszVendorSetup: LPSTR,
    pub pszzColorProfiles: LPSTR,
    pub pszInfPath: LPSTR,
    pub dwPrinterDriverAttributes: u32,
    pub pszzCoreDriverDependencies: LPSTR,
    pub ftMinInboxDriverVerDate: FILETIME,
    pub dwlMinInboxDriverVerVersion: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DRIVER_INFO_8W {
    pub cVersion: u32,
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDriverPath: LPWSTR,
    pub pDataFile: LPWSTR,
    pub pConfigFile: LPWSTR,
    pub pHelpFile: LPWSTR,
    pub pDependentFiles: LPWSTR,
    pub pMonitorName: LPWSTR,
    pub pDefaultDataType: LPWSTR,
    pub pszzPreviousNames: LPWSTR,
    pub ftDriverDate: FILETIME,
    pub dwlDriverVersion: u64,
    pub pszMfgName: LPWSTR,
    pub pszOEMUrl: LPWSTR,
    pub pszHardwareID: LPWSTR,
    pub pszProvider: LPWSTR,
    pub pszPrintProcessor: LPWSTR,
    pub pszVendorSetup: LPWSTR,
    pub pszzColorProfiles: LPWSTR,
    pub pszInfPath: LPWSTR,
    pub dwPrinterDriverAttributes: u32,
    pub pszzCoreDriverDependencies: LPWSTR,
    pub ftMinInboxDriverVerDate: FILETIME,
    pub dwlMinInboxDriverVerVersion: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_ENUM_VALUESA {
    pub pValueName: LPSTR,
    pub cbValueName: u32,
    pub dwType: u32,
    pub pData: *mut u8,
    pub cbData: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_ENUM_VALUESW {
    pub pValueName: LPWSTR,
    pub cbValueName: u32,
    pub dwType: u32,
    pub pData: *mut u8,
    pub cbData: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROVIDOR_INFO_1A {
    pub pName: LPSTR,
    pub pEnvironment: LPSTR,
    pub pDLLName: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROVIDOR_INFO_1W {
    pub pName: LPWSTR,
    pub pEnvironment: LPWSTR,
    pub pDLLName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_NOTIFY_INFO_DATA_DATA {
    pub cbBuf: u32,
    pub pBuf: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union PRINTER_NOTIFY_INFO_DATA_UNION {
    pub adwData: [u32; 2],
    pub Data: PRINTER_NOTIFY_INFO_DATA_DATA,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_NOTIFY_INFO_DATA {
    pub Type: u16,
    pub Field: u16,
    pub Reserved: u32,
    pub Id: u32,
    pub NotifyData: PRINTER_NOTIFY_INFO_DATA_UNION,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTER_NOTIFY_INFO {
    pub Version: u32,
    pub Flags: u32,
    pub Count: u32,
    pub aData: [PRINTER_NOTIFY_INFO_DATA; 1],
}

const _: () = assert!(std::mem::size_of::<PRINTER_NOTIFY_INFO_DATA_DATA>() == 16);
const _: () = assert!(std::mem::offset_of!(PRINTER_NOTIFY_INFO_DATA_DATA, cbBuf) == 0);
const _: () = assert!(std::mem::offset_of!(PRINTER_NOTIFY_INFO_DATA_DATA, pBuf) == 8);
const _: () = assert!(std::mem::size_of::<PRINTER_NOTIFY_INFO_DATA>() == 32);
const _: () = assert!(std::mem::offset_of!(PRINTER_NOTIFY_INFO_DATA, Id) == 8);
const _: () = assert!(std::mem::offset_of!(PRINTER_NOTIFY_INFO_DATA, NotifyData) == 16);
const _: () = assert!(std::mem::size_of::<PRINTER_NOTIFY_INFO>() == 48);
const _: () = assert!(std::mem::offset_of!(PRINTER_NOTIFY_INFO, aData) == 16);

const _: () = assert!(std::mem::size_of::<PRINTER_INFO_1W>() == 32);
const _: () = assert!(std::mem::size_of::<PRINTER_INFO_2W>() == 136);
const _: () = assert!(std::mem::size_of::<PRINTER_INFO_4W>() == 24);
const _: () = assert!(std::mem::size_of::<PRINTER_INFO_5W>() == 32);
const _: () = assert!(std::mem::size_of::<FORM_INFO_1W>() == 40);
const _: () = assert!(std::mem::size_of::<PORT_INFO_2W>() == 32);
const _: () = assert!(std::mem::size_of::<MONITOR_INFO_2W>() == 24);
const _: () = assert!(std::mem::size_of::<ADDJOB_INFO_1W>() == 16);
const _: () = assert!(std::mem::size_of::<DOC_INFO_1W>() == 24);
const _: () = assert!(std::mem::size_of::<PRINTER_DEFAULTSW>() == 24);
const _: () = assert!(std::mem::size_of::<PRINTER_ENUM_VALUESW>() == 32);

// ---------------------------------------------------------------------------
// 116 built-in Windows paper forms (ported from Wine localspl/provider.c)
// ---------------------------------------------------------------------------

pub const BUILTIN_FORMS: &[(&str, i32, i32)] = &[
    ("Letter", 215900, 279400),
    ("Letter Small", 215900, 279400),
    ("Tabloid", 279400, 431800),
    ("Ledger", 431800, 279400),
    ("Legal", 215900, 355600),
    ("Statement", 139700, 215900),
    ("Executive", 184150, 266700),
    ("A3", 297000, 420000),
    ("A4", 210000, 297000),
    ("A4 Small", 210000, 297000),
    ("A5", 148000, 210000),
    ("B4 (JIS)", 257000, 364000),
    ("B5 (JIS)", 182000, 257000),
    ("Folio", 215900, 330200),
    ("Quarto", 215000, 275000),
    ("10x14", 254000, 355600),
    ("11x17", 279400, 431800),
    ("Note", 215900, 279400),
    ("Envelope #9", 98425, 225425),
    ("Envelope #10", 104775, 241300),
    ("Envelope #11", 114300, 263525),
    ("Envelope #12", 120650, 279400),
    ("Envelope #14", 127000, 292100),
    ("C size sheet", 431800, 558800),
    ("D size sheet", 558800, 863600),
    ("E size sheet", 863600, 1117600),
    ("Envelope DL", 110000, 220000),
    ("Envelope C5", 162000, 229000),
    ("Envelope C3", 324000, 458000),
    ("Envelope C4", 229000, 324000),
    ("Envelope C6", 114000, 162000),
    ("Envelope C65", 114000, 229000),
    ("Envelope B4", 250000, 353000),
    ("Envelope B5", 176000, 250000),
    ("Envelope B6", 176000, 125000),
    ("Envelope", 110000, 230000),
    ("Envelope Monarch", 98425, 190500),
    ("6 3/4 Envelope", 92075, 165100),
    ("US Std Fanfold", 377825, 279400),
    ("German Std Fanfold", 215900, 304800),
    ("German Legal Fanfold", 215900, 330200),
    ("B4 (ISO)", 250000, 353000),
    ("Japanese Postcard", 100000, 148000),
    ("9x11", 228600, 279400),
    ("10x11", 254000, 279400),
    ("15x11", 381000, 279400),
    ("Envelope Invite", 220000, 220000),
    ("Letter Extra", 241300, 304800),
    ("Legal Extra", 241300, 381000),
    ("Tabloid Extra", 304800, 457200),
    ("A4 Extra", 235458, 322326),
    ("Letter Transverse", 215900, 279400),
    ("A4 Transverse", 210000, 297000),
    ("Letter Extra Transverse", 241300, 304800),
    ("Super A", 227000, 356000),
    ("Super B", 305000, 487000),
    ("Letter Plus", 215900, 322326),
    ("A4 Plus", 210000, 330000),
    ("A5 Transverse", 148000, 210000),
    ("B5 (JIS) Transverse", 182000, 257000),
    ("A3 Extra", 322000, 445000),
    ("A5 Extra", 174000, 235000),
    ("B5 (ISO) Extra", 201000, 276000),
    ("A2", 420000, 594000),
    ("A3 Transverse", 297000, 420000),
    ("A3 Extra Transverse", 322000, 445000),
    ("Japanese Double Postcard", 200000, 148000),
    ("A6", 105000, 148000),
    ("Japanese Envelope Kaku #2", 240000, 332000),
    ("Japanese Envelope Kaku #3", 216000, 277000),
    ("Japanese Envelope Chou #3", 120000, 235000),
    ("Japanese Envelope Chou #4", 90000, 205000),
    ("Letter Rotated", 279400, 215900),
    ("A3 Rotated", 420000, 297000),
    ("A4 Rotated", 297000, 210000),
    ("A5 Rotated", 210000, 148000),
    ("B4 (JIS) Rotated", 364000, 257000),
    ("B5 (JIS) Rotated", 257000, 182000),
    ("Japanese Postcard Rotated", 148000, 100000),
    ("Double Japan Postcard Rotated", 148000, 200000),
    ("A6 Rotated", 148000, 105000),
    ("Japan Envelope Kaku #2 Rotated", 332000, 240000),
    ("Japan Envelope Kaku #3 Rotated", 277000, 216000),
    ("Japan Envelope Chou #3 Rotated", 235000, 120000),
    ("Japan Envelope Chou #4 Rotated", 205000, 90000),
    ("B6 (JIS)", 128000, 182000),
    ("B6 (JIS) Rotated", 182000, 128000),
    ("12x11", 304932, 279521),
    ("Japan Envelope You #4", 105000, 235000),
    ("Japan Envelope You #4 Rotated", 235000, 105000),
    ("PRC 16K", 188000, 260000),
    ("PRC 32K", 130000, 184000),
    ("PRC 32K(Big)", 140000, 203000),
    ("PRC Envelope #1", 102000, 165000),
    ("PRC Envelope #2", 102000, 176000),
    ("PRC Envelope #3", 125000, 176000),
    ("PRC Envelope #4", 110000, 208000),
    ("PRC Envelope #5", 110000, 220000),
    ("PRC Envelope #6", 120000, 230000),
    ("PRC Envelope #7", 160000, 230000),
    ("PRC Envelope #8", 120000, 309000),
    ("PRC Envelope #9", 229000, 324000),
    ("PRC Envelope #10", 324000, 458000),
    ("PRC 16K Rotated", 260000, 188000),
    ("PRC 32K Rotated", 184000, 130000),
    ("PRC 32K(Big) Rotated", 203000, 140000),
    ("PRC Envelope #1 Rotated", 165000, 102000),
    ("PRC Envelope #2 Rotated", 176000, 102000),
    ("PRC Envelope #3 Rotated", 176000, 125000),
    ("PRC Envelope #4 Rotated", 208000, 110000),
    ("PRC Envelope #5 Rotated", 220000, 110000),
    ("PRC Envelope #6 Rotated", 230000, 120000),
    ("PRC Envelope #7 Rotated", 230000, 160000),
    ("PRC Envelope #8 Rotated", 309000, 120000),
    ("PRC Envelope #9 Rotated", 324000, 229000),
    ("PRC Envelope #10 Rotated", 458000, 324000),
];

// ---------------------------------------------------------------------------
// Spooler domain records
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct PrinterDataValue {
    pub ty: u32,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct FormRecord {
    pub name: String,
    pub flags: u32,
    pub size: SIZEL,
    pub imageable_area: RECTL,
    pub keyword: String,
    pub display_name: String,
}

#[derive(Clone)]
pub struct PortRecord {
    pub name: String,
    pub monitor_name: String,
    pub description: String,
    pub port_type: u32,
}

#[derive(Clone)]
pub struct MonitorRecord {
    pub name: String,
    pub environment: String,
    pub dll_name: String,
}

#[derive(Clone)]
pub struct PrintProcessorRecord {
    pub name: String,
    pub environment: String,
    pub dll_name: String,
    pub datatypes: Vec<String>,
}

#[derive(Clone)]
pub struct DriverRecord {
    pub version: u32,
    pub name: String,
    pub environment: String,
    pub driver_path: String,
    pub data_file: String,
    pub config_file: String,
    pub help_file: String,
    pub dependent_files: Vec<String>,
    pub monitor_name: String,
    pub default_datatype: String,
    pub previous_names: Vec<String>,
    pub mfg_name: String,
    pub oem_url: String,
    pub hardware_id: String,
    pub provider: String,
    pub print_processor: String,
    pub vendor_setup: String,
    pub inf_path: String,
}

#[derive(Clone)]
pub struct JobRecord {
    pub id: u32,
    pub printer_name: String,
    pub document: String,
    pub output_file: Option<String>,
    pub datatype: String,
    pub user_name: String,
    pub machine_name: String,
    pub print_processor: String,
    pub driver_name: String,
    pub status: u32,
    pub status_text: String,
    pub priority: u32,
    pub position: u32,
    pub total_pages: u32,
    pub pages_printed: u32,
    pub submitted: SYSTEMTIME,
    pub devmode: DEVMODEW,
    pub spool_path: Option<String>,
    pub data: Vec<u8>,
    pub cursor: usize,
    pub in_page: bool,
    pub ended: bool,
}

#[derive(Clone)]
pub struct PrinterRecord {
    pub name: String,
    pub server_name: String,
    pub share_name: String,
    pub port_name: String,
    pub driver_name: String,
    pub comment: String,
    pub location: String,
    pub sep_file: String,
    pub print_processor: String,
    pub datatype: String,
    pub parameters: String,
    pub attributes: u32,
    pub priority: u32,
    pub default_priority: u32,
    pub start_time: u32,
    pub until_time: u32,
    pub status: u32,
    pub average_ppm: u32,
    pub devmode: DEVMODEW,
    /// `key_lower -> (value_name_case_preserved_map)`
    pub data_keys: BTreeMap<String, BTreeMap<String, PrinterDataValue>>,
}

#[derive(Clone)]
pub enum OpenHandleKind {
    Server,
    Printer {
        printer_name: String,
        datatype: String,
        devmode: DEVMODEW,
        active_job: Option<u32>,
    },
    Xcv {
        target: String,
        is_monitor: bool,
        granted_access: u32,
    },
    Port {
        port_name: String,
        active_output: Option<String>,
        buffer: Vec<u8>,
    },
    Job {
        printer_name: String,
        job_id: u32,
        cursor: usize,
    },
}

pub struct OpenHandle {
    pub kind: OpenHandleKind,
}

pub struct ChangeNotifyHandle {
    pub printer_handle: usize,
    pub flags: u32,
    pub event: Arc<crate::handles::Event>,
}

pub struct SpoolerState {
    pub next_handle: usize,
    pub next_job_id: u32,
    pub next_ic_handle: usize,
    pub default_printer: Option<String>,
    pub transmission_retry_timeout: u32,
    pub printers: Vec<PrinterRecord>,
    pub jobs: Vec<JobRecord>,
    pub forms: Vec<FormRecord>,
    pub ports: Vec<PortRecord>,
    pub monitors: Vec<MonitorRecord>,
    pub print_processors: Vec<PrintProcessorRecord>,
    pub drivers: Vec<DriverRecord>,
    pub providers: Vec<MonitorRecord>,
    pub server_data: BTreeMap<String, BTreeMap<String, PrinterDataValue>>,
    pub handles: HashMap<usize, OpenHandle>,
    pub ic_handles: HashMap<usize, (String, DEVMODEW)>,
    pub notify_handles: HashMap<usize, ChangeNotifyHandle>,
}

impl SpoolerState {
    fn new() -> Self {
        let mut forms = Vec::with_capacity(BUILTIN_FORMS.len());
        for &(name, w, h) in BUILTIN_FORMS {
            forms.push(FormRecord {
                name: name.to_string(),
                flags: FORM_BUILTIN,
                size: SIZEL { cx: w, cy: h },
                imageable_area: RECTL { left: 0, top: 0, right: w, bottom: h },
                keyword: name.to_string(),
                display_name: name.to_string(),
            });
        }

        let ports = vec![
            PortRecord {
                name: "FILE:".to_string(),
                monitor_name: LOCAL_MONITOR_NAME.to_string(),
                description: LOCAL_PORT_DESC.to_string(),
                port_type: PORT_TYPE_WRITE,
            },
            PortRecord {
                name: "PORTPROMPT:".to_string(),
                monitor_name: LOCAL_MONITOR_NAME.to_string(),
                description: LOCAL_PORT_DESC.to_string(),
                port_type: PORT_TYPE_WRITE,
            },
            PortRecord {
                name: "LPT1:".to_string(),
                monitor_name: LOCAL_MONITOR_NAME.to_string(),
                description: LOCAL_PORT_DESC.to_string(),
                port_type: PORT_TYPE_WRITE,
            },
            PortRecord {
                name: "COM1:".to_string(),
                monitor_name: LOCAL_MONITOR_NAME.to_string(),
                description: LOCAL_PORT_DESC.to_string(),
                port_type: PORT_TYPE_WRITE,
            },
            PortRecord {
                name: "NUL:".to_string(),
                monitor_name: LOCAL_MONITOR_NAME.to_string(),
                description: LOCAL_PORT_DESC.to_string(),
                port_type: PORT_TYPE_WRITE,
            },
        ];

        let monitors = vec![
            MonitorRecord {
                name: LOCAL_MONITOR_NAME.to_string(),
                environment: DEFAULT_ENV.to_string(),
                dll_name: "localspl.dll".to_string(),
            },
            MonitorRecord {
                name: "Standard TCP/IP Port".to_string(),
                environment: DEFAULT_ENV.to_string(),
                dll_name: "tcpmon.dll".to_string(),
            },
        ];

        let print_processors = vec![PrintProcessorRecord {
            name: DEFAULT_PRINT_PROCESSOR.to_string(),
            environment: DEFAULT_ENV.to_string(),
            dll_name: "winprint.dll".to_string(),
            datatypes: vec![
                "RAW".to_string(),
                "TEXT".to_string(),
                "NT EMF 1.008".to_string(),
                "XPS_PASS".to_string(),
            ],
        }];

        let drivers = vec![DriverRecord {
            version: 3,
            name: DEFAULT_DRIVER_NAME.to_string(),
            environment: DEFAULT_ENV.to_string(),
            driver_path: r"C:\Windows\System32\spool\DRIVERS\x64\3\mxdwdrv.dll".to_string(),
            data_file: r"C:\Windows\System32\spool\DRIVERS\x64\3\mxdwdrv.gpd".to_string(),
            config_file: r"C:\Windows\System32\spool\DRIVERS\x64\3\unidrvui.dll".to_string(),
            help_file: r"C:\Windows\System32\spool\DRIVERS\x64\3\unidrv.hlp".to_string(),
            dependent_files: vec!["unidrv.dll".to_string(), "unires.dll".to_string()],
            monitor_name: LOCAL_MONITOR_NAME.to_string(),
            default_datatype: DEFAULT_DATATYPE.to_string(),
            previous_names: Vec::new(),
            mfg_name: "Microsoft".to_string(),
            oem_url: String::new(),
            hardware_id: "PRINTENUM\\MicrosoftPrintToPDF".to_string(),
            provider: "Microsoft".to_string(),
            print_processor: DEFAULT_PRINT_PROCESSOR.to_string(),
            vendor_setup: String::new(),
            inf_path: r"C:\Windows\INF\ntprint.inf".to_string(),
        }];

        #[allow(unused_mut)]
        let mut printers = vec![PrinterRecord {
            name: DEFAULT_PRINTER_NAME.to_string(),
            server_name: String::new(),
            share_name: String::new(),
            port_name: DEFAULT_PORT_NAME.to_string(),
            driver_name: DEFAULT_DRIVER_NAME.to_string(),
            comment: "Virtual PDF Printer".to_string(),
            location: "Local".to_string(),
            sep_file: String::new(),
            print_processor: DEFAULT_PRINT_PROCESSOR.to_string(),
            datatype: DEFAULT_DATATYPE.to_string(),
            parameters: String::new(),
            attributes: PRINTER_ATTRIBUTE_LOCAL | PRINTER_ATTRIBUTE_DEFAULT | PRINTER_ATTRIBUTE_DO_COMPLETE_FIRST_FALLBACK,
            priority: 1,
            default_priority: 1,
            start_time: 0,
            until_time: 0,
            status: 0,
            average_ppm: 24,
            devmode: default_devmode_w(DEFAULT_PRINTER_NAME),
            data_keys: BTreeMap::new(),
        }];

        #[allow(unused_mut)]
        let mut default_printer = Some(DEFAULT_PRINTER_NAME.to_string());

        #[cfg(target_os = "macos")]
        if std::env::var_os("PORT_ENABLE_CUPS").is_some() {
            for (cups_name, comment, location, is_def) in discover_macos_cups_printers() {
                if !printers.iter().any(|p| p.name.eq_ignore_ascii_case(&cups_name)) {
                    let attrs = PRINTER_ATTRIBUTE_LOCAL
                        | if is_def { PRINTER_ATTRIBUTE_DEFAULT } else { 0 };
                    printers.push(PrinterRecord {
                        name: cups_name.clone(),
                        server_name: String::new(),
                        share_name: String::new(),
                        port_name: format!("CUPS:{cups_name}"),
                        driver_name: DEFAULT_DRIVER_NAME.to_string(),
                        comment,
                        location,
                        sep_file: String::new(),
                        print_processor: DEFAULT_PRINT_PROCESSOR.to_string(),
                        datatype: DEFAULT_DATATYPE.to_string(),
                        parameters: String::new(),
                        attributes: attrs,
                        priority: 1,
                        default_priority: 1,
                        start_time: 0,
                        until_time: 0,
                        status: 0,
                        average_ppm: 20,
                        devmode: default_devmode_w(&cups_name),
                        data_keys: BTreeMap::new(),
                    });
                    if is_def {
                        default_printer = Some(cups_name);
                    }
                }
            }
        }

        let providers = vec![MonitorRecord {
            name: "Local Print Provider".to_string(),
            environment: DEFAULT_ENV.to_string(),
            dll_name: "localspl.dll".to_string(),
        }];

        Self {
            next_handle: 0x5052_0001,
            next_job_id: 1,
            next_ic_handle: 0x5049_0001,
            default_printer,
            transmission_retry_timeout: 45,
            printers,
            jobs: Vec::new(),
            forms,
            ports,
            monitors,
            print_processors,
            drivers,
            providers,
            server_data: BTreeMap::new(),
            handles: HashMap::new(),
            ic_handles: HashMap::new(),
            notify_handles: HashMap::new(),
        }
    }

    pub fn alloc_handle(&mut self, kind: OpenHandleKind) -> HANDLE {
        let id = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(0x5052_0001);
        self.handles.insert(id, OpenHandle { kind });
        id as HANDLE
    }

    pub fn find_printer(&self, name: &str) -> Option<&PrinterRecord> {
        let stripped = strip_local_server_prefix(name);
        self.printers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(stripped))
    }

    pub fn find_printer_mut(&mut self, name: &str) -> Option<&mut PrinterRecord> {
        let stripped = strip_local_server_prefix(name);
        self.printers
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(stripped))
    }

    pub fn count_jobs_for(&self, printer_name: &str) -> u32 {
        self.jobs
            .iter()
            .filter(|j| j.printer_name.eq_ignore_ascii_case(printer_name) && (j.status & JOB_STATUS_DELETED) == 0)
            .count() as u32
    }

    pub fn alloc_job_id(&mut self) -> u32 {
        let id = self.next_job_id;
        self.next_job_id = if self.next_job_id >= 99999 { 1 } else { self.next_job_id + 1 };
        id
    }
}

const PRINTER_ATTRIBUTE_DO_COMPLETE_FIRST_FALLBACK: u32 = 0x0000_0200;

pub fn spooler() -> &'static Mutex<SpoolerState> {
    static STATE: OnceLock<Mutex<SpoolerState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(SpoolerState::new()))
}

// ---------------------------------------------------------------------------
// Optional macOS CUPS discovery (guarded to macOS, iOS uses pure-Rust virtual)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn discover_macos_cups_printers() -> Vec<(String, String, String, bool)> {
    #[repr(C)]
    struct CupsOption {
        name: *mut libc::c_char,
        value: *mut libc::c_char,
    }
    #[repr(C)]
    struct CupsDest {
        name: *mut libc::c_char,
        instance: *mut libc::c_char,
        is_default: libc::c_int,
        num_options: libc::c_int,
        options: *mut CupsOption,
    }
    type CupsGetDestsFn = unsafe extern "C" fn(*mut *mut CupsDest) -> libc::c_int;
    type CupsFreeDestsFn = unsafe extern "C" fn(libc::c_int, *mut CupsDest);
    type CupsGetOptionFn =
        unsafe extern "C" fn(*const libc::c_char, libc::c_int, *const CupsOption) -> *const libc::c_char;

    let mut out = Vec::new();
    unsafe {
        let lib = libc::dlopen(c"/usr/lib/libcups.2.dylib".as_ptr(), libc::RTLD_LAZY);
        if lib.is_null() {
            return out;
        }
        let get_dests = libc::dlsym(lib, c"cupsGetDests".as_ptr());
        let free_dests = libc::dlsym(lib, c"cupsFreeDests".as_ptr());
        let get_opt = libc::dlsym(lib, c"cupsGetOption".as_ptr());
        if !get_dests.is_null() && !free_dests.is_null() && !get_opt.is_null() {
            let f_get: CupsGetDestsFn = std::mem::transmute(get_dests);
            let f_free: CupsFreeDestsFn = std::mem::transmute(free_dests);
            let f_opt: CupsGetOptionFn = std::mem::transmute(get_opt);
            let mut dests: *mut CupsDest = std::ptr::null_mut();
            let count = f_get(&mut dests);
            if count > 0 && !dests.is_null() {
                for i in 0..(count as usize) {
                    let d = &*dests.add(i);
                    if d.name.is_null() {
                        continue;
                    }
                    let name = std::ffi::CStr::from_ptr(d.name).to_string_lossy().into_owned();
                    let ptype_ptr = f_opt(c"printer-type".as_ptr(), d.num_options, d.options);
                    if !ptype_ptr.is_null() {
                        let ptype_s = std::ffi::CStr::from_ptr(ptype_ptr).to_string_lossy();
                        if let Ok(ptype) = ptype_s.parse::<u32>() {
                            if (ptype & 0x0200_0000) != 0 {
                                continue; // skip scanner-only CUPS destinations
                            }
                        }
                    }
                    let info_ptr = f_opt(c"printer-info".as_ptr(), d.num_options, d.options);
                    let comment = if info_ptr.is_null() {
                        String::new()
                    } else {
                        std::ffi::CStr::from_ptr(info_ptr).to_string_lossy().into_owned()
                    };
                    let loc_ptr = f_opt(c"printer-location".as_ptr(), d.num_options, d.options);
                    let location = if loc_ptr.is_null() {
                        String::new()
                    } else {
                        std::ffi::CStr::from_ptr(loc_ptr).to_string_lossy().into_owned()
                    };
                    out.push((name, comment, location, d.is_default != 0));
                }
                f_free(count, dests);
            }
        }
        libc::dlclose(lib);
    }
    out
}

// ---------------------------------------------------------------------------
// Shared validation & environment helpers
// ---------------------------------------------------------------------------

pub fn local_computer_name() -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let ok = unsafe { crate::kernel32::sysinfo::GetComputerNameW(buf.as_mut_ptr(), &mut len) };
    if ok != 0 && len > 0 {
        String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
    } else {
        "APPLE-SILICON".to_string()
    }
}

pub fn current_system_time() -> SYSTEMTIME {
    let mut st = SYSTEMTIME::default();
    unsafe {
        let mut t: libc::time_t = 0;
        libc::time(&mut t);
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&t, &mut tm);
        st.wYear = (tm.tm_year + 1900) as u16;
        st.wMonth = (tm.tm_mon + 1) as u16;
        st.wDayOfWeek = tm.tm_wday as u16;
        st.wDay = tm.tm_mday as u16;
        st.wHour = tm.tm_hour as u16;
        st.wMinute = tm.tm_min as u16;
        st.wSecond = tm.tm_sec as u16;
        st.wMilliseconds = 0;
    }
    st
}

/// Validates a Win32 print server name (`pName`).
/// Returns `Ok(())` for local server (`None`, `""`, or `\\<local_computer>`),
/// `Err(ERROR_INVALID_NAME)` for malformed names (e.g. single leading `\`),
/// or `Err(RPC_S_SERVER_UNAVAILABLE)` for unknown remote servers.
pub fn validate_server_name(server: Option<&str>) -> Result<(), u32> {
    let Some(s) = server else {
        return Ok(());
    };
    if s.is_empty() {
        return Ok(());
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        if rest.is_empty() || rest.contains('\\') {
            return Err(err::ERROR_INVALID_NAME);
        }
        let local = local_computer_name();
        if rest.eq_ignore_ascii_case(&local)
            || rest.eq_ignore_ascii_case("localhost")
            || rest == "127.0.0.1"
            || rest == "."
        {
            return Ok(());
        }
        return Err(RPC_S_SERVER_UNAVAILABLE);
    }
    Err(err::ERROR_INVALID_NAME)
}

pub fn strip_local_server_prefix(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix(r"\\") {
        if let Some((_, printer)) = rest.split_once('\\') {
            return printer;
        }
    }
    name
}

/// Maps a Windows print environment name to `(canonical_env, driver_subdir, proc_subdir)`.
pub fn resolve_print_environment(env: Option<&str>) -> Result<(&'static str, &'static str, &'static str), u32> {
    match env {
        None | Some("") | Some("all") | Some("ALL") => Ok(("Windows x64", "x64", "x64")),
        Some(s) if s.eq_ignore_ascii_case("Windows x64") => Ok(("Windows x64", "x64", "x64")),
        Some(s) if s.eq_ignore_ascii_case("Windows NT x86") => Ok(("Windows NT x86", "w32x86", "w32x86")),
        Some(s) if s.eq_ignore_ascii_case("Windows 4.0") => Ok(("Windows 4.0", "win40", "win40")),
        Some(s) if s.eq_ignore_ascii_case("Windows IA64") => Ok(("Windows IA64", "IA64", "IA64")),
        Some(s) if s.eq_ignore_ascii_case("Windows ARM64") => Ok(("Windows ARM64", "ARM64", "ARM64")),
        _ => Err(ERROR_INVALID_ENVIRONMENT),
    }
}

pub fn system_directory_win() -> String {
    let mut buf = [0u16; 260];
    let n = unsafe { crate::kernel32::sysinfo::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n > 0 && (n as usize) < buf.len() {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        r"C:\Windows\System32".to_string()
    }
}

pub fn driver_directory_win(env: Option<&str>) -> Result<String, u32> {
    let (_, subdir, _) = resolve_print_environment(env)?;
    Ok(format!(r"{}\spool\DRIVERS\{subdir}", system_directory_win()))
}

pub fn print_processor_directory_win(env: Option<&str>) -> Result<String, u32> {
    let (_, _, subdir) = resolve_print_environment(env)?;
    Ok(format!(r"{}\spool\PRTPROCS\{subdir}", system_directory_win()))
}

pub fn spool_directory_win() -> String {
    format!(r"{}\spool\PRINTERS", system_directory_win())
}

/// Encode a Rust `&str` as a NUL-terminated UTF-16 byte vector for `REG_SZ`.
pub fn encode_reg_sz_wide(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((s.len() + 1) * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Look up standard server-level `SPLREG_*` printer data values.
pub fn server_splreg_value(name: &str) -> Option<PrinterDataValue> {
    if name.eq_ignore_ascii_case("DefaultSpoolDirectory") {
        Some(PrinterDataValue { ty: REG_SZ, data: encode_reg_sz_wide(&spool_directory_win()) })
    } else if name.eq_ignore_ascii_case("MajorVersion") {
        Some(PrinterDataValue { ty: REG_DWORD, data: 3u32.to_le_bytes().to_vec() })
    } else if name.eq_ignore_ascii_case("MinorVersion") {
        Some(PrinterDataValue { ty: REG_DWORD, data: 0u32.to_le_bytes().to_vec() })
    } else if name.eq_ignore_ascii_case("Architecture") {
        Some(PrinterDataValue { ty: REG_SZ, data: encode_reg_sz_wide(DEFAULT_ENV) })
    } else if name.eq_ignore_ascii_case("DNSMachineName") {
        Some(PrinterDataValue { ty: REG_SZ, data: encode_reg_sz_wide(&local_computer_name()) })
    } else if name.eq_ignore_ascii_case("DsPresent")
        || name.eq_ignore_ascii_case("DsPresentForUser")
        || name.eq_ignore_ascii_case("BeepEnabled")
        || name.eq_ignore_ascii_case("NetPopup")
    {
        Some(PrinterDataValue { ty: REG_DWORD, data: 0u32.to_le_bytes().to_vec() })
    } else if name.eq_ignore_ascii_case("EventLog") {
        Some(PrinterDataValue { ty: REG_DWORD, data: 7u32.to_le_bytes().to_vec() })
    } else {
        None
    }
}

/// Write a `Vec<u8>` output file via `crate::path::to_host` when a print job specifies an output path.
pub fn flush_job_to_output_file(output_file: &str, data: &[u8]) {
    if output_file.is_empty()
        || output_file.eq_ignore_ascii_case("FILE:")
        || output_file.eq_ignore_ascii_case("NUL:")
        || output_file.eq_ignore_ascii_case("PORTPROMPT:")
    {
        return;
    }
    if let Some(host_path) = crate::path::to_host(output_file) {
        if let Some(parent) = host_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&host_path, data);
    }
}
