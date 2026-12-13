// Ported from Wine 11.23 dlls/unicows/ (LGPL-2.1-or-later)
//! `unicows.dll`: Microsoft Layer for Unicode (MSLU) on Windows 95/98/Me.
//!
//! Mirrors the name-only export list in Wine 12.0-rc2
//! `dlls/unicows/unicows.spec`. Shared exports use the corresponding native
//! Win32 implementation. The remaining compatibility wrappers vary in scope,
//! including APIs for unsupported devices and UI services.

use crate::kernel32;
use crate::misc::gdi32;
use crate::strings::{read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::{
    err::*, BOOL, DWORD, FALSE, HANDLE, HINSTANCE, HWND, LPCSTR, LPCWSTR, LPVOID,
    LPWSTR, TRUE,
};
use crate::user32::{self, RECT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Direct zero-duplication forwarding table (392 canonical Win32 exports)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "AcquireCredentialsHandleW", ptr: crate::Ptr(crate::misc::secur32::AcquireCredentialsHandleW as *const ()) },
    crate::Export { name: "AddAtomW", ptr: crate::Ptr(crate::kernel32::process::AddAtomW as *const ()) },
    crate::Export { name: "AddJobW", ptr: crate::Ptr(crate::misc::winspool_drv::AddJobW as *const ()) },
    crate::Export { name: "AddMonitorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddMonitorW as *const ()) },
    crate::Export { name: "AddPortW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPortW as *const ()) },
    crate::Export { name: "AddPrintProcessorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrintProcessorW as *const ()) },
    crate::Export { name: "AddPrintProvidorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrintProvidorW as *const ()) },
    crate::Export { name: "AddPrinterDriverW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrinterDriverW as *const ()) },
    crate::Export { name: "AddPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrinterW as *const ()) },
    crate::Export { name: "AdvancedDocumentPropertiesW", ptr: crate::Ptr(crate::misc::winspool_drv::AdvancedDocumentPropertiesW as *const ()) },
    crate::Export { name: "AppendMenuW", ptr: crate::Ptr(crate::user32::misc::AppendMenuW as *const ()) },
    crate::Export { name: "BuildCommDCBAndTimeoutsW", ptr: crate::Ptr(crate::kernel32::comm::BuildCommDCBAndTimeoutsW as *const ()) },
    crate::Export { name: "BuildCommDCBW", ptr: crate::Ptr(crate::kernel32::comm::BuildCommDCBW as *const ()) },
    crate::Export { name: "CallWindowProcA", ptr: crate::Ptr(crate::user32::message::CallWindowProcA as *const ()) },
    crate::Export { name: "CallWindowProcW", ptr: crate::Ptr(crate::user32::message::CallWindowProcW as *const ()) },
    crate::Export { name: "ChangeDisplaySettingsExW", ptr: crate::Ptr(crate::user32::monitor::ChangeDisplaySettingsExW as *const ()) },
    crate::Export { name: "ChangeDisplaySettingsW", ptr: crate::Ptr(crate::user32::monitor::ChangeDisplaySettingsW as *const ()) },
    crate::Export { name: "ChangeMenuW", ptr: crate::Ptr(crate::user32::misc::ChangeMenuW as *const ()) },
    crate::Export { name: "CharLowerBuffW", ptr: crate::Ptr(crate::user32::misc::CharLowerBuffW as *const ()) },
    crate::Export { name: "CharLowerW", ptr: crate::Ptr(crate::user32::misc::CharLowerW as *const ()) },
    crate::Export { name: "CharNextW", ptr: crate::Ptr(crate::user32::misc::CharNextW as *const ()) },
    crate::Export { name: "CharPrevW", ptr: crate::Ptr(crate::user32::misc::CharPrevW as *const ()) },
    crate::Export { name: "CharToOemBuffW", ptr: crate::Ptr(crate::user32::misc::CharToOemBuffW as *const ()) },
    crate::Export { name: "CharToOemW", ptr: crate::Ptr(crate::user32::misc::CharToOemW as *const ()) },
    crate::Export { name: "CharUpperBuffW", ptr: crate::Ptr(crate::user32::misc::CharUpperBuffW as *const ()) },
    crate::Export { name: "CharUpperW", ptr: crate::Ptr(crate::user32::misc::CharUpperW as *const ()) },
    crate::Export { name: "ChooseColorW", ptr: crate::Ptr(crate::misc::comdlg32::ChooseColorW as *const ()) },
    crate::Export { name: "ChooseFontW", ptr: crate::Ptr(crate::misc::comdlg32::ChooseFontW as *const ()) },
    crate::Export { name: "CompareStringW", ptr: crate::Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    crate::Export { name: "ConfigurePortW", ptr: crate::Ptr(crate::misc::winspool_drv::ConfigurePortW as *const ()) },
    crate::Export { name: "CopyAcceleratorTableW", ptr: crate::Ptr(crate::user32::misc::CopyAcceleratorTableW as *const ()) },
    crate::Export { name: "CopyFileExW", ptr: crate::Ptr(crate::kernel32::file::CopyFileExW as *const ()) },
    crate::Export { name: "CopyFileW", ptr: crate::Ptr(crate::kernel32::file::CopyFileW as *const ()) },
    crate::Export { name: "CreateAcceleratorTableW", ptr: crate::Ptr(crate::user32::misc::CreateAcceleratorTableW as *const ()) },
    crate::Export { name: "CreateDCW", ptr: crate::Ptr(crate::misc::gdi32::CreateDCW as *const ()) },
    crate::Export { name: "CreateDialogIndirectParamW", ptr: crate::Ptr(crate::user32::dialog::CreateDialogIndirectParamW as *const ()) },
    crate::Export { name: "CreateDialogParamW", ptr: crate::Ptr(crate::user32::dialog::CreateDialogParamW as *const ()) },
    crate::Export { name: "CreateDirectoryExW", ptr: crate::Ptr(crate::kernel32::file::CreateDirectoryExW as *const ()) },
    crate::Export { name: "CreateDirectoryW", ptr: crate::Ptr(crate::kernel32::file::CreateDirectoryW as *const ()) },
    crate::Export { name: "CreateEventW", ptr: crate::Ptr(crate::kernel32::threads::CreateEventW as *const ()) },
    crate::Export { name: "CreateFileMappingW", ptr: crate::Ptr(crate::kernel32::file::CreateFileMappingW as *const ()) },
    crate::Export { name: "CreateFileW", ptr: crate::Ptr(crate::kernel32::file::CreateFileW as *const ()) },
    crate::Export { name: "CreateFontIndirectW", ptr: crate::Ptr(crate::misc::gdi32::CreateFontIndirectW as *const ()) },
    crate::Export { name: "CreateFontW", ptr: crate::Ptr(crate::misc::gdi32::CreateFontW as *const ()) },
    crate::Export { name: "CreateICW", ptr: crate::Ptr(crate::misc::gdi32::CreateICW as *const ()) },
    crate::Export { name: "CreateMutexW", ptr: crate::Ptr(crate::kernel32::threads::CreateMutexW as *const ()) },
    crate::Export { name: "CreateNamedPipeW", ptr: crate::Ptr(crate::kernel32::file::CreateNamedPipeW as *const ()) },
    crate::Export { name: "CreateProcessW", ptr: crate::Ptr(crate::kernel32::process::CreateProcessW as *const ()) },
    crate::Export { name: "CreateSemaphoreW", ptr: crate::Ptr(crate::kernel32::threads::CreateSemaphoreW as *const ()) },
    crate::Export { name: "CreateStdAccessibleProxyW", ptr: crate::Ptr(crate::misc::oleacc::CreateStdAccessibleProxyW as *const ()) },
    crate::Export { name: "CreateWaitableTimerW", ptr: crate::Ptr(crate::kernel32::threads::CreateWaitableTimerW as *const ()) },
    crate::Export { name: "CreateWindowExW", ptr: crate::Ptr(crate::user32::window::CreateWindowExW as *const ()) },
    crate::Export { name: "CryptAcquireContextW", ptr: crate::Ptr(crate::advapi32::CryptAcquireContextW as *const ()) },
    crate::Export { name: "CryptEnumProviderTypesW", ptr: crate::Ptr(crate::misc::cryptsp::CryptEnumProviderTypesW as *const ()) },
    crate::Export { name: "CryptEnumProvidersW", ptr: crate::Ptr(crate::advapi32::CryptEnumProvidersW as *const ()) },
    crate::Export { name: "CryptGetDefaultProviderW", ptr: crate::Ptr(crate::misc::cryptsp::CryptGetDefaultProviderW as *const ()) },
    crate::Export { name: "CryptSetProviderExW", ptr: crate::Ptr(crate::misc::cryptsp::CryptSetProviderExW as *const ()) },
    crate::Export { name: "CryptSetProviderW", ptr: crate::Ptr(crate::misc::cryptsp::CryptSetProviderW as *const ()) },
    crate::Export { name: "CryptSignHashW", ptr: crate::Ptr(crate::advapi32::CryptSignHashW as *const ()) },
    crate::Export { name: "CryptVerifySignatureW", ptr: crate::Ptr(crate::advapi32::CryptVerifySignatureW as *const ()) },
    crate::Export { name: "DefDlgProcW", ptr: crate::Ptr(crate::user32::dialog::DefDlgProcW as *const ()) },
    crate::Export { name: "DefWindowProcW", ptr: crate::Ptr(crate::user32::defproc::DefWindowProcW as *const ()) },
    crate::Export { name: "DeleteFileW", ptr: crate::Ptr(crate::kernel32::file::DeleteFileW as *const ()) },
    crate::Export { name: "DeleteMonitorW", ptr: crate::Ptr(crate::misc::winspool_drv::DeleteMonitorW as *const ()) },
    crate::Export { name: "DeletePortW", ptr: crate::Ptr(crate::misc::winspool_drv::DeletePortW as *const ()) },
    crate::Export { name: "DeletePrintProcessorW", ptr: crate::Ptr(crate::misc::winspool_drv::DeletePrintProcessorW as *const ()) },
    crate::Export { name: "DeletePrintProvidorW", ptr: crate::Ptr(crate::misc::winspool_drv::DeletePrintProvidorW as *const ()) },
    crate::Export { name: "DeletePrinterDriverW", ptr: crate::Ptr(crate::misc::winspool_drv::DeletePrinterDriverW as *const ()) },
    crate::Export { name: "DeviceCapabilitiesW", ptr: crate::Ptr(crate::misc::winspool_drv::DeviceCapabilitiesW as *const ()) },
    crate::Export { name: "DialogBoxIndirectParamW", ptr: crate::Ptr(crate::user32::dialog::DialogBoxIndirectParamW as *const ()) },
    crate::Export { name: "DialogBoxParamW", ptr: crate::Ptr(crate::user32::dialog::DialogBoxParamW as *const ()) },
    crate::Export { name: "DispatchMessageW", ptr: crate::Ptr(crate::user32::message::DispatchMessageW as *const ()) },
    crate::Export { name: "DocumentPropertiesW", ptr: crate::Ptr(crate::misc::winspool_drv::DocumentPropertiesW as *const ()) },
    crate::Export { name: "DragQueryFileW", ptr: crate::Ptr(crate::misc::shell32::DragQueryFileW as *const ()) },
    crate::Export { name: "DrawTextExW", ptr: crate::Ptr(crate::user32::misc::DrawTextExW as *const ()) },
    crate::Export { name: "DrawTextW", ptr: crate::Ptr(crate::user32::misc::DrawTextW as *const ()) },
    crate::Export { name: "EnableWindow", ptr: crate::Ptr(crate::user32::window::EnableWindow as *const ()) },
    crate::Export { name: "EnumClipboardFormats", ptr: crate::Ptr(crate::user32::misc::EnumClipboardFormats as *const ()) },
    crate::Export { name: "EnumDisplayDevicesW", ptr: crate::Ptr(crate::user32::monitor::EnumDisplayDevicesW as *const ()) },
    crate::Export { name: "EnumDisplaySettingsExW", ptr: crate::Ptr(crate::user32::monitor::EnumDisplaySettingsExW as *const ()) },
    crate::Export { name: "EnumDisplaySettingsW", ptr: crate::Ptr(crate::user32::monitor::EnumDisplaySettingsW as *const ()) },
    crate::Export { name: "EnumMonitorsW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumMonitorsW as *const ()) },
    crate::Export { name: "EnumPortsW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumPortsW as *const ()) },
    crate::Export { name: "EnumPrintProcessorDatatypesW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumPrintProcessorDatatypesW as *const ()) },
    crate::Export { name: "EnumPrintProcessorsW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumPrintProcessorsW as *const ()) },
    crate::Export { name: "EnumPrinterDriversW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumPrinterDriversW as *const ()) },
    crate::Export { name: "EnumPrintersW", ptr: crate::Ptr(crate::misc::winspool_drv::EnumPrintersW as *const ()) },
    crate::Export { name: "EnumPropsA", ptr: crate::Ptr(crate::user32::window::EnumPropsA as *const ()) },
    crate::Export { name: "EnumPropsExA", ptr: crate::Ptr(crate::user32::window::EnumPropsExA as *const ()) },
    crate::Export { name: "EnumPropsExW", ptr: crate::Ptr(crate::user32::window::EnumPropsExW as *const ()) },
    crate::Export { name: "EnumPropsW", ptr: crate::Ptr(crate::user32::window::EnumPropsW as *const ()) },
    crate::Export { name: "EnumSystemLocalesW", ptr: crate::Ptr(crate::kernel32::string::EnumSystemLocalesW as *const ()) },
    crate::Export { name: "EnumerateSecurityPackagesW", ptr: crate::Ptr(crate::misc::schannel::EnumerateSecurityPackagesW as *const ()) },
    crate::Export { name: "ExpandEnvironmentStringsW", ptr: crate::Ptr(crate::kernel32::process::ExpandEnvironmentStringsW as *const ()) },
    crate::Export { name: "ExtTextOutW", ptr: crate::Ptr(crate::misc::gdi32::ExtTextOutW as *const ()) },
    crate::Export { name: "ExtractIconExW", ptr: crate::Ptr(crate::misc::shell32::ExtractIconExW as *const ()) },
    crate::Export { name: "ExtractIconW", ptr: crate::Ptr(crate::misc::shell32::ExtractIconW as *const ()) },
    crate::Export { name: "FatalAppExitW", ptr: crate::Ptr(crate::kernel32::process::FatalAppExitW as *const ()) },
    crate::Export { name: "FindAtomW", ptr: crate::Ptr(crate::kernel32::process::FindAtomW as *const ()) },
    crate::Export { name: "FindFirstChangeNotificationW", ptr: crate::Ptr(crate::kernel32::file::FindFirstChangeNotificationW as *const ()) },
    crate::Export { name: "FindFirstFileW", ptr: crate::Ptr(crate::kernel32::file::FindFirstFileW as *const ()) },
    crate::Export { name: "FindNextFileW", ptr: crate::Ptr(crate::kernel32::file::FindNextFileW as *const ()) },
    crate::Export { name: "FindResourceExW", ptr: crate::Ptr(crate::kernel32::module::FindResourceExW as *const ()) },
    crate::Export { name: "FindResourceW", ptr: crate::Ptr(crate::kernel32::module::FindResourceW as *const ()) },
    crate::Export { name: "FindWindowExW", ptr: crate::Ptr(crate::user32::window::FindWindowExW as *const ()) },
    crate::Export { name: "FindWindowW", ptr: crate::Ptr(crate::user32::window::FindWindowW as *const ()) },
    crate::Export { name: "FormatMessageW", ptr: crate::Ptr(crate::kernel32::process::FormatMessageW as *const ()) },
    crate::Export { name: "FreeContextBuffer", ptr: crate::Ptr(crate::misc::secur32::FreeContextBuffer as *const ()) },
    crate::Export { name: "FreeEnvironmentStringsW", ptr: crate::Ptr(crate::kernel32::process::FreeEnvironmentStringsW as *const ()) },
    crate::Export { name: "GetAtomNameW", ptr: crate::Ptr(crate::kernel32::process::GetAtomNameW as *const ()) },
    crate::Export { name: "GetCPInfo", ptr: crate::Ptr(crate::kernel32::string::GetCPInfo as *const ()) },
    crate::Export { name: "GetCPInfoExW", ptr: crate::Ptr(crate::kernel32::string::GetCPInfoExW as *const ()) },
    crate::Export { name: "GetCalendarInfoW", ptr: crate::Ptr(crate::kernel32::string::GetCalendarInfoW as *const ()) },
    crate::Export { name: "GetCharWidth32W", ptr: crate::Ptr(crate::misc::gdi32::GetCharWidth32W as *const ()) },
    crate::Export { name: "GetCharWidthFloatW", ptr: crate::Ptr(crate::misc::gdi32::GetCharWidthFloatW as *const ()) },
    crate::Export { name: "GetCharWidthW", ptr: crate::Ptr(crate::misc::gdi32::GetCharWidthW as *const ()) },
    crate::Export { name: "GetClassInfoExW", ptr: crate::Ptr(crate::user32::class::GetClassInfoExW as *const ()) },
    crate::Export { name: "GetClassInfoW", ptr: crate::Ptr(crate::user32::class::GetClassInfoW as *const ()) },
    crate::Export { name: "GetClassLongW", ptr: crate::Ptr(crate::user32::window::GetClassLongW as *const ()) },
    crate::Export { name: "GetClassNameW", ptr: crate::Ptr(crate::user32::window::GetClassNameW as *const ()) },
    crate::Export { name: "GetClipboardData", ptr: crate::Ptr(crate::user32::misc::GetClipboardData as *const ()) },
    crate::Export { name: "GetClipboardFormatNameW", ptr: crate::Ptr(crate::user32::misc::GetClipboardFormatNameW as *const ()) },
    crate::Export { name: "GetComputerNameW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetComputerNameW as *const ()) },
    crate::Export { name: "GetCurrentDirectoryW", ptr: crate::Ptr(crate::kernel32::file::GetCurrentDirectoryW as *const ()) },
    crate::Export { name: "GetDateFormatW", ptr: crate::Ptr(crate::kernel32::string::GetDateFormatW as *const ()) },
    crate::Export { name: "GetDiskFreeSpaceExW", ptr: crate::Ptr(crate::kernel32::file::GetDiskFreeSpaceExW as *const ()) },
    crate::Export { name: "GetDiskFreeSpaceW", ptr: crate::Ptr(crate::kernel32::file::GetDiskFreeSpaceW as *const ()) },
    crate::Export { name: "GetDlgItemTextW", ptr: crate::Ptr(crate::user32::dialog::GetDlgItemTextW as *const ()) },
    crate::Export { name: "GetDriveTypeW", ptr: crate::Ptr(crate::kernel32::file::GetDriveTypeW as *const ()) },
    crate::Export { name: "GetEnvironmentStringsW", ptr: crate::Ptr(crate::kernel32::process::GetEnvironmentStringsW as *const ()) },
    crate::Export { name: "GetEnvironmentVariableW", ptr: crate::Ptr(crate::kernel32::process::GetEnvironmentVariableW as *const ()) },
    crate::Export { name: "GetFileAttributesExW", ptr: crate::Ptr(crate::kernel32::file::GetFileAttributesExW as *const ()) },
    crate::Export { name: "GetFileAttributesW", ptr: crate::Ptr(crate::kernel32::file::GetFileAttributesW as *const ()) },
    crate::Export { name: "GetFileTitleW", ptr: crate::Ptr(crate::misc::comdlg32::GetFileTitleW as *const ()) },
    crate::Export { name: "GetFileVersionInfoSizeW", ptr: crate::Ptr(crate::misc::version::GetFileVersionInfoSizeW as *const ()) },
    crate::Export { name: "GetFileVersionInfoW", ptr: crate::Ptr(crate::misc::version::GetFileVersionInfoW as *const ()) },
    crate::Export { name: "GetFullPathNameW", ptr: crate::Ptr(crate::kernel32::file::GetFullPathNameW as *const ()) },
    crate::Export { name: "GetJobW", ptr: crate::Ptr(crate::misc::winspool_drv::GetJobW as *const ()) },
    crate::Export { name: "GetKeyNameTextW", ptr: crate::Ptr(crate::user32::input::GetKeyNameTextW as *const ()) },
    crate::Export { name: "GetKeyboardLayoutNameW", ptr: crate::Ptr(crate::user32::input::GetKeyboardLayoutNameW as *const ()) },
    crate::Export { name: "GetLocaleInfoW", ptr: crate::Ptr(crate::kernel32::string::GetLocaleInfoW as *const ()) },
    crate::Export { name: "GetLogicalDriveStringsW", ptr: crate::Ptr(crate::kernel32::file::GetLogicalDriveStringsW as *const ()) },
    crate::Export { name: "GetLongPathNameW", ptr: crate::Ptr(crate::kernel32::file::GetLongPathNameW as *const ()) },
    crate::Export { name: "GetMenuItemInfoW", ptr: crate::Ptr(crate::user32::misc::GetMenuItemInfoW as *const ()) },
    crate::Export { name: "GetMenuStringW", ptr: crate::Ptr(crate::user32::misc::GetMenuStringW as *const ()) },
    crate::Export { name: "GetMessageW", ptr: crate::Ptr(crate::user32::message::GetMessageW as *const ()) },
    crate::Export { name: "GetModuleFileNameW", ptr: crate::Ptr(crate::kernel32::module::GetModuleFileNameW as *const ()) },
    crate::Export { name: "GetModuleHandleW", ptr: crate::Ptr(crate::kernel32::module::GetModuleHandleW as *const ()) },
    crate::Export { name: "GetMonitorInfoW", ptr: crate::Ptr(crate::user32::monitor::GetMonitorInfoW as *const ()) },
    crate::Export { name: "GetNumberFormatW", ptr: crate::Ptr(crate::kernel32::string::GetNumberFormatW as *const ()) },
    crate::Export { name: "GetObjectW", ptr: crate::Ptr(crate::misc::gdi32::GetObjectW as *const ()) },
    crate::Export { name: "GetOpenFileNamePreviewW", ptr: crate::Ptr(crate::misc::msvfw32::GetOpenFileNamePreviewW as *const ()) },
    crate::Export { name: "GetOpenFileNameW", ptr: crate::Ptr(crate::misc::comdlg32::GetOpenFileNameW as *const ()) },
    crate::Export { name: "GetPrintProcessorDirectoryW", ptr: crate::Ptr(crate::misc::winspool_drv::GetPrintProcessorDirectoryW as *const ()) },
    crate::Export { name: "GetPrinterDataW", ptr: crate::Ptr(crate::misc::winspool_drv::GetPrinterDataW as *const ()) },
    crate::Export { name: "GetPrinterDriverDirectoryW", ptr: crate::Ptr(crate::misc::winspool_drv::GetPrinterDriverDirectoryW as *const ()) },
    crate::Export { name: "GetPrinterDriverW", ptr: crate::Ptr(crate::misc::winspool_drv::GetPrinterDriverW as *const ()) },
    crate::Export { name: "GetPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::GetPrinterW as *const ()) },
    crate::Export { name: "GetPrivateProfileIntW", ptr: crate::Ptr(crate::kernel32::profile::GetPrivateProfileIntW as *const ()) },
    crate::Export { name: "GetPrivateProfileSectionNamesW", ptr: crate::Ptr(crate::kernel32::profile::GetPrivateProfileSectionNamesW as *const ()) },
    crate::Export { name: "GetPrivateProfileSectionW", ptr: crate::Ptr(crate::kernel32::profile::GetPrivateProfileSectionW as *const ()) },
    crate::Export { name: "GetPrivateProfileStringW", ptr: crate::Ptr(crate::kernel32::profile::GetPrivateProfileStringW as *const ()) },
    crate::Export { name: "GetPrivateProfileStructW", ptr: crate::Ptr(crate::kernel32::profile::GetPrivateProfileStructW as *const ()) },
    crate::Export { name: "GetProcAddress", ptr: crate::Ptr(crate::kernel32::module::GetProcAddress as *const ()) },
    crate::Export { name: "GetProfileIntW", ptr: crate::Ptr(crate::kernel32::profile::GetProfileIntW as *const ()) },
    crate::Export { name: "GetProfileSectionW", ptr: crate::Ptr(crate::kernel32::profile::GetProfileSectionW as *const ()) },
    crate::Export { name: "GetProfileStringW", ptr: crate::Ptr(crate::kernel32::profile::GetProfileStringW as *const ()) },
    crate::Export { name: "GetPropA", ptr: crate::Ptr(crate::user32::window::GetPropA as *const ()) },
    crate::Export { name: "GetPropW", ptr: crate::Ptr(crate::user32::window::GetPropW as *const ()) },
    crate::Export { name: "GetRoleTextW", ptr: crate::Ptr(crate::misc::oleacc::GetRoleTextW as *const ()) },
    crate::Export { name: "GetSaveFileNamePreviewW", ptr: crate::Ptr(crate::misc::msvfw32::GetSaveFileNamePreviewW as *const ()) },
    crate::Export { name: "GetSaveFileNameW", ptr: crate::Ptr(crate::misc::comdlg32::GetSaveFileNameW as *const ()) },
    crate::Export { name: "GetShortPathNameW", ptr: crate::Ptr(crate::kernel32::file::GetShortPathNameW as *const ()) },
    crate::Export { name: "GetStartupInfoW", ptr: crate::Ptr(crate::kernel32::process::GetStartupInfoW as *const ()) },
    crate::Export { name: "GetStateTextW", ptr: crate::Ptr(crate::misc::oleacc::GetStateTextW as *const ()) },
    crate::Export { name: "GetStringTypeExW", ptr: crate::Ptr(crate::kernel32::string::GetStringTypeExW as *const ()) },
    crate::Export { name: "GetStringTypeW", ptr: crate::Ptr(crate::kernel32::string::GetStringTypeW as *const ()) },
    crate::Export { name: "GetSystemDirectoryW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetSystemDirectoryW as *const ()) },
    crate::Export { name: "GetSystemWindowsDirectoryW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetSystemWindowsDirectoryW as *const ()) },
    crate::Export { name: "GetTabbedTextExtentW", ptr: crate::Ptr(crate::user32::misc::GetTabbedTextExtentW as *const ()) },
    crate::Export { name: "GetTempFileNameW", ptr: crate::Ptr(crate::kernel32::file::GetTempFileNameW as *const ()) },
    crate::Export { name: "GetTempPathW", ptr: crate::Ptr(crate::kernel32::file::GetTempPathW as *const ()) },
    crate::Export { name: "GetTextExtentExPointW", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentExPointW as *const ()) },
    crate::Export { name: "GetTextExtentPoint32W", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPoint32W as *const ()) },
    crate::Export { name: "GetTextExtentPointW", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPointW as *const ()) },
    crate::Export { name: "GetTextMetricsW", ptr: crate::Ptr(crate::misc::gdi32::GetTextMetricsW as *const ()) },
    crate::Export { name: "GetTimeFormatW", ptr: crate::Ptr(crate::kernel32::string::GetTimeFormatW as *const ()) },
    crate::Export { name: "GetUserNameW", ptr: crate::Ptr(crate::advapi32::GetUserNameW as *const ()) },
    crate::Export { name: "GetVersionExW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetVersionExW as *const ()) },
    crate::Export { name: "GetVolumeInformationW", ptr: crate::Ptr(crate::kernel32::file::GetVolumeInformationW as *const ()) },
    crate::Export { name: "GetWindowLongA", ptr: crate::Ptr(crate::user32::window::GetWindowLongA as *const ()) },
    crate::Export { name: "GetWindowLongW", ptr: crate::Ptr(crate::user32::window::GetWindowLongW as *const ()) },
    crate::Export { name: "GetWindowModuleFileNameW", ptr: crate::Ptr(crate::user32::window::GetWindowModuleFileNameW as *const ()) },
    crate::Export { name: "GetWindowTextLengthW", ptr: crate::Ptr(crate::user32::window::GetWindowTextLengthW as *const ()) },
    crate::Export { name: "GetWindowTextW", ptr: crate::Ptr(crate::user32::window::GetWindowTextW as *const ()) },
    crate::Export { name: "GetWindowsDirectoryW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetWindowsDirectoryW as *const ()) },
    crate::Export { name: "GlobalAddAtomW", ptr: crate::Ptr(crate::kernel32::process::GlobalAddAtomW as *const ()) },
    crate::Export { name: "GlobalFindAtomW", ptr: crate::Ptr(crate::kernel32::process::GlobalFindAtomW as *const ()) },
    crate::Export { name: "GlobalGetAtomNameW", ptr: crate::Ptr(crate::kernel32::process::GlobalGetAtomNameW as *const ()) },
    crate::Export { name: "InitSecurityInterfaceW", ptr: crate::Ptr(crate::misc::secur32::InitSecurityInterfaceW as *const ()) },
    crate::Export { name: "InitializeSecurityContextW", ptr: crate::Ptr(crate::misc::secur32::InitializeSecurityContextW as *const ()) },
    crate::Export { name: "InsertMenuItemW", ptr: crate::Ptr(crate::user32::misc::InsertMenuItemW as *const ()) },
    crate::Export { name: "InsertMenuW", ptr: crate::Ptr(crate::user32::misc::InsertMenuW as *const ()) },
    crate::Export { name: "IsCharAlphaNumericW", ptr: crate::Ptr(crate::user32::misc::IsCharAlphaNumericW as *const ()) },
    crate::Export { name: "IsCharAlphaW", ptr: crate::Ptr(crate::user32::misc::IsCharAlphaW as *const ()) },
    crate::Export { name: "IsCharLowerW", ptr: crate::Ptr(crate::user32::misc::IsCharLowerW as *const ()) },
    crate::Export { name: "IsCharUpperW", ptr: crate::Ptr(crate::user32::misc::IsCharUpperW as *const ()) },
    crate::Export { name: "IsClipboardFormatAvailable", ptr: crate::Ptr(crate::user32::misc::IsClipboardFormatAvailable as *const ()) },
    crate::Export { name: "IsDialogMessageW", ptr: crate::Ptr(crate::user32::dialog::IsDialogMessageW as *const ()) },
    crate::Export { name: "IsTextUnicode", ptr: crate::Ptr(crate::advapi32::IsTextUnicode as *const ()) },
    crate::Export { name: "IsValidCodePage", ptr: crate::Ptr(crate::kernel32::string::IsValidCodePage as *const ()) },
    crate::Export { name: "IsWindowUnicode", ptr: crate::Ptr(crate::user32::window::IsWindowUnicode as *const ()) },
    crate::Export { name: "LCMapStringW", ptr: crate::Ptr(crate::kernel32::string::LCMapStringW as *const ()) },
    crate::Export { name: "LoadAcceleratorsW", ptr: crate::Ptr(crate::user32::misc::LoadAcceleratorsW as *const ()) },
    crate::Export { name: "LoadBitmapW", ptr: crate::Ptr(crate::user32::cursor::LoadBitmapW as *const ()) },
    crate::Export { name: "LoadCursorW", ptr: crate::Ptr(crate::user32::cursor::LoadCursorW as *const ()) },
    crate::Export { name: "LoadIconW", ptr: crate::Ptr(crate::user32::cursor::LoadIconW as *const ()) },
    crate::Export { name: "LoadImageW", ptr: crate::Ptr(crate::user32::cursor::LoadImageW as *const ()) },
    crate::Export { name: "LoadKeyboardLayoutW", ptr: crate::Ptr(crate::user32::input::LoadKeyboardLayoutW as *const ()) },
    crate::Export { name: "LoadLibraryExW", ptr: crate::Ptr(crate::kernel32::module::LoadLibraryExW as *const ()) },
    crate::Export { name: "LoadLibraryW", ptr: crate::Ptr(crate::kernel32::module::LoadLibraryW as *const ()) },
    crate::Export { name: "LoadMenuIndirectW", ptr: crate::Ptr(crate::user32::misc::LoadMenuIndirectW as *const ()) },
    crate::Export { name: "LoadMenuW", ptr: crate::Ptr(crate::user32::misc::LoadMenuW as *const ()) },
    crate::Export { name: "LoadStringW", ptr: crate::Ptr(crate::user32::misc::LoadStringW as *const ()) },
    crate::Export { name: "MCIWndCreateW", ptr: crate::Ptr(crate::misc::msvfw32::MCIWndCreateW as *const ()) },
    crate::Export { name: "MapVirtualKeyExW", ptr: crate::Ptr(crate::user32::input::MapVirtualKeyExW as *const ()) },
    crate::Export { name: "MapVirtualKeyW", ptr: crate::Ptr(crate::user32::input::MapVirtualKeyW as *const ()) },
    crate::Export { name: "MessageBoxW", ptr: crate::Ptr(crate::user32::misc::MessageBoxW as *const ()) },
    crate::Export { name: "ModifyMenuW", ptr: crate::Ptr(crate::user32::misc::ModifyMenuW as *const ()) },
    crate::Export { name: "MoveFileW", ptr: crate::Ptr(crate::kernel32::file::MoveFileW as *const ()) },
    crate::Export { name: "MultiByteToWideChar", ptr: crate::Ptr(crate::kernel32::string::MultiByteToWideChar as *const ()) },
    crate::Export { name: "MultinetGetConnectionPerformanceW", ptr: crate::Ptr(crate::misc::mpr::MultinetGetConnectionPerformanceW as *const ()) },
    crate::Export { name: "OemToCharBuffW", ptr: crate::Ptr(crate::user32::misc::OemToCharBuffW as *const ()) },
    crate::Export { name: "OemToCharW", ptr: crate::Ptr(crate::user32::misc::OemToCharW as *const ()) },
    crate::Export { name: "OleUIAddVerbMenuW", ptr: crate::Ptr(crate::misc::oledlg::OleUIAddVerbMenuW as *const ()) },
    crate::Export { name: "OleUIBusyW", ptr: crate::Ptr(crate::misc::oledlg::OleUIBusyW as *const ()) },
    crate::Export { name: "OleUIChangeIconW", ptr: crate::Ptr(crate::misc::oledlg::OleUIChangeIconW as *const ()) },
    crate::Export { name: "OleUIChangeSourceW", ptr: crate::Ptr(crate::misc::oledlg::OleUIChangeSourceW as *const ()) },
    crate::Export { name: "OleUIConvertW", ptr: crate::Ptr(crate::misc::oledlg::OleUIConvertW as *const ()) },
    crate::Export { name: "OleUIEditLinksW", ptr: crate::Ptr(crate::misc::oledlg::OleUIEditLinksW as *const ()) },
    crate::Export { name: "OleUIInsertObjectW", ptr: crate::Ptr(crate::misc::oledlg::OleUIInsertObjectW as *const ()) },
    crate::Export { name: "OleUIObjectPropertiesW", ptr: crate::Ptr(crate::misc::oledlg::OleUIObjectPropertiesW as *const ()) },
    crate::Export { name: "OleUIPasteSpecialW", ptr: crate::Ptr(crate::misc::oledlg::OleUIPasteSpecialW as *const ()) },
    crate::Export { name: "OleUIPromptUserW", ptr: crate::Ptr(crate::misc::oledlg::OleUIPromptUserW as *const ()) },
    crate::Export { name: "OleUIUpdateLinksW", ptr: crate::Ptr(crate::misc::oledlg::OleUIUpdateLinksW as *const ()) },
    crate::Export { name: "OpenEventW", ptr: crate::Ptr(crate::kernel32::threads::OpenEventW as *const ()) },
    crate::Export { name: "OpenFileMappingW", ptr: crate::Ptr(crate::kernel32::file::OpenFileMappingW as *const ()) },
    crate::Export { name: "OpenMutexW", ptr: crate::Ptr(crate::kernel32::threads::OpenMutexW as *const ()) },
    crate::Export { name: "OpenPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::OpenPrinterW as *const ()) },
    crate::Export { name: "OpenSemaphoreW", ptr: crate::Ptr(crate::kernel32::threads::OpenSemaphoreW as *const ()) },
    crate::Export { name: "OpenWaitableTimerW", ptr: crate::Ptr(crate::kernel32::threads::OpenWaitableTimerW as *const ()) },
    crate::Export { name: "OutputDebugStringW", ptr: crate::Ptr(crate::kernel32::process::OutputDebugStringW as *const ()) },
    crate::Export { name: "PeekMessageW", ptr: crate::Ptr(crate::user32::message::PeekMessageW as *const ()) },
    crate::Export { name: "PlaySoundW", ptr: crate::Ptr(crate::misc::winmm::PlaySoundW as *const ()) },
    crate::Export { name: "PostMessageW", ptr: crate::Ptr(crate::user32::message::PostMessageW as *const ()) },
    crate::Export { name: "PostThreadMessageW", ptr: crate::Ptr(crate::user32::message::PostThreadMessageW as *const ()) },
    crate::Export { name: "QueryContextAttributesW", ptr: crate::Ptr(crate::misc::secur32::QueryContextAttributesW as *const ()) },
    crate::Export { name: "QueryCredentialsAttributesW", ptr: crate::Ptr(crate::misc::secur32::QueryCredentialsAttributesW as *const ()) },
    crate::Export { name: "QueryDosDeviceW", ptr: crate::Ptr(crate::kernel32::file::QueryDosDeviceW as *const ()) },
    crate::Export { name: "QuerySecurityPackageInfoW", ptr: crate::Ptr(crate::misc::secur32::QuerySecurityPackageInfoW as *const ()) },
    crate::Export { name: "RasConnectionNotificationW", ptr: crate::Ptr(crate::misc::rasapi32::RasConnectionNotificationW as *const ()) },
    crate::Export { name: "RasCreatePhonebookEntryW", ptr: crate::Ptr(crate::misc::rasapi32::RasCreatePhonebookEntryW as *const ()) },
    crate::Export { name: "RasDeleteEntryW", ptr: crate::Ptr(crate::misc::rasapi32::RasDeleteEntryW as *const ()) },
    crate::Export { name: "RasDeleteSubEntryW", ptr: crate::Ptr(crate::misc::rasapi32::RasDeleteSubEntryW as *const ()) },
    crate::Export { name: "RasDialW", ptr: crate::Ptr(crate::misc::rasapi32::RasDialW as *const ()) },
    crate::Export { name: "RasEditPhonebookEntryW", ptr: crate::Ptr(crate::misc::rasapi32::RasEditPhonebookEntryW as *const ()) },
    crate::Export { name: "RasEnumConnectionsW", ptr: crate::Ptr(crate::misc::rasapi32::RasEnumConnectionsW as *const ()) },
    crate::Export { name: "RasEnumDevicesW", ptr: crate::Ptr(crate::misc::rasapi32::RasEnumDevicesW as *const ()) },
    crate::Export { name: "RasEnumEntriesW", ptr: crate::Ptr(crate::misc::rasapi32::RasEnumEntriesW as *const ()) },
    crate::Export { name: "RasGetConnectStatusW", ptr: crate::Ptr(crate::misc::rasapi32::RasGetConnectStatusW as *const ()) },
    crate::Export { name: "RasGetEntryDialParamsW", ptr: crate::Ptr(crate::misc::rasapi32::RasGetEntryDialParamsW as *const ()) },
    crate::Export { name: "RasGetEntryPropertiesW", ptr: crate::Ptr(crate::misc::rasapi32::RasGetEntryPropertiesW as *const ()) },
    crate::Export { name: "RasGetErrorStringW", ptr: crate::Ptr(crate::misc::rasapi32::RasGetErrorStringW as *const ()) },
    crate::Export { name: "RasGetProjectionInfoW", ptr: crate::Ptr(crate::misc::rasapi32::RasGetProjectionInfoW as *const ()) },
    crate::Export { name: "RasHangUpW", ptr: crate::Ptr(crate::misc::rasapi32::RasHangUpW as *const ()) },
    crate::Export { name: "RasRenameEntryW", ptr: crate::Ptr(crate::misc::rasapi32::RasRenameEntryW as *const ()) },
    crate::Export { name: "RasSetEntryDialParamsW", ptr: crate::Ptr(crate::misc::rasapi32::RasSetEntryDialParamsW as *const ()) },
    crate::Export { name: "RasSetEntryPropertiesW", ptr: crate::Ptr(crate::misc::rasapi32::RasSetEntryPropertiesW as *const ()) },
    crate::Export { name: "RasSetSubEntryPropertiesW", ptr: crate::Ptr(crate::misc::rasapi32::RasSetSubEntryPropertiesW as *const ()) },
    crate::Export { name: "RasValidateEntryNameW", ptr: crate::Ptr(crate::misc::rasapi32::RasValidateEntryNameW as *const ()) },
    crate::Export { name: "ReadConsoleW", ptr: crate::Ptr(crate::kernel32::file::ReadConsoleW as *const ()) },
    crate::Export { name: "RegConnectRegistryW", ptr: crate::Ptr(crate::advapi32::RegConnectRegistryW as *const ()) },
    crate::Export { name: "RegCreateKeyExW", ptr: crate::Ptr(crate::advapi32::RegCreateKeyExW as *const ()) },
    crate::Export { name: "RegCreateKeyW", ptr: crate::Ptr(crate::advapi32::RegCreateKeyW as *const ()) },
    crate::Export { name: "RegDeleteKeyW", ptr: crate::Ptr(crate::advapi32::RegDeleteKeyW as *const ()) },
    crate::Export { name: "RegDeleteValueW", ptr: crate::Ptr(crate::advapi32::RegDeleteValueW as *const ()) },
    crate::Export { name: "RegEnumKeyExW", ptr: crate::Ptr(crate::advapi32::RegEnumKeyExW as *const ()) },
    crate::Export { name: "RegEnumKeyW", ptr: crate::Ptr(crate::advapi32::RegEnumKeyW as *const ()) },
    crate::Export { name: "RegEnumValueW", ptr: crate::Ptr(crate::advapi32::RegEnumValueW as *const ()) },
    crate::Export { name: "RegOpenKeyExW", ptr: crate::Ptr(crate::advapi32::RegOpenKeyExW as *const ()) },
    crate::Export { name: "RegOpenKeyW", ptr: crate::Ptr(crate::advapi32::RegOpenKeyW as *const ()) },
    crate::Export { name: "RegQueryInfoKeyW", ptr: crate::Ptr(crate::advapi32::RegQueryInfoKeyW as *const ()) },
    crate::Export { name: "RegQueryMultipleValuesW", ptr: crate::Ptr(crate::advapi32::RegQueryMultipleValuesW as *const ()) },
    crate::Export { name: "RegQueryValueExW", ptr: crate::Ptr(crate::advapi32::RegQueryValueExW as *const ()) },
    crate::Export { name: "RegQueryValueW", ptr: crate::Ptr(crate::advapi32::RegQueryValueW as *const ()) },
    crate::Export { name: "RegSetValueExW", ptr: crate::Ptr(crate::advapi32::RegSetValueExW as *const ()) },
    crate::Export { name: "RegSetValueW", ptr: crate::Ptr(crate::advapi32::RegSetValueW as *const ()) },
    crate::Export { name: "RegisterClassExW", ptr: crate::Ptr(crate::user32::class::RegisterClassExW as *const ()) },
    crate::Export { name: "RegisterClassW", ptr: crate::Ptr(crate::user32::class::RegisterClassW as *const ()) },
    crate::Export { name: "RegisterClipboardFormatW", ptr: crate::Ptr(crate::user32::misc::RegisterClipboardFormatW as *const ()) },
    crate::Export { name: "RegisterDeviceNotificationW", ptr: crate::Ptr(crate::user32::misc::RegisterDeviceNotificationW as *const ()) },
    crate::Export { name: "RegisterWindowMessageW", ptr: crate::Ptr(crate::user32::misc::RegisterWindowMessageW as *const ()) },
    crate::Export { name: "RemoveDirectoryW", ptr: crate::Ptr(crate::kernel32::file::RemoveDirectoryW as *const ()) },
    crate::Export { name: "RemovePropA", ptr: crate::Ptr(crate::user32::window::RemovePropA as *const ()) },
    crate::Export { name: "RemovePropW", ptr: crate::Ptr(crate::user32::window::RemovePropW as *const ()) },
    crate::Export { name: "ResetPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::ResetPrinterW as *const ()) },
    crate::Export { name: "SHChangeNotify", ptr: crate::Ptr(crate::misc::shell32::SHChangeNotify as *const ()) },
    crate::Export { name: "SHFileOperationW", ptr: crate::Ptr(crate::misc::shell32::SHFileOperationW as *const ()) },
    crate::Export { name: "SHGetFileInfoW", ptr: crate::Ptr(crate::misc::shell32::SHGetFileInfoW as *const ()) },
    crate::Export { name: "SHGetPathFromIDListW", ptr: crate::Ptr(crate::misc::shell32::SHGetPathFromIDListW as *const ()) },
    crate::Export { name: "SearchPathW", ptr: crate::Ptr(crate::kernel32::file::SearchPathW as *const ()) },
    crate::Export { name: "SendDlgItemMessageW", ptr: crate::Ptr(crate::user32::dialog::SendDlgItemMessageW as *const ()) },
    crate::Export { name: "SendMessageTimeoutW", ptr: crate::Ptr(crate::user32::message::SendMessageTimeoutW as *const ()) },
    crate::Export { name: "SendMessageW", ptr: crate::Ptr(crate::user32::message::SendMessageW as *const ()) },
    crate::Export { name: "SendNotifyMessageW", ptr: crate::Ptr(crate::user32::message::SendNotifyMessageW as *const ()) },
    crate::Export { name: "SetClassLongW", ptr: crate::Ptr(crate::user32::window::SetClassLongW as *const ()) },
    crate::Export { name: "SetConsoleTitleW", ptr: crate::Ptr(crate::kernel32::file::SetConsoleTitleW as *const ()) },
    crate::Export { name: "SetCurrentDirectoryW", ptr: crate::Ptr(crate::kernel32::file::SetCurrentDirectoryW as *const ()) },
    crate::Export { name: "SetDlgItemTextW", ptr: crate::Ptr(crate::user32::dialog::SetDlgItemTextW as *const ()) },
    crate::Export { name: "SetEnvironmentVariableW", ptr: crate::Ptr(crate::kernel32::process::SetEnvironmentVariableW as *const ()) },
    crate::Export { name: "SetFileAttributesW", ptr: crate::Ptr(crate::kernel32::file::SetFileAttributesW as *const ()) },
    crate::Export { name: "SetJobW", ptr: crate::Ptr(crate::misc::winspool_drv::SetJobW as *const ()) },
    crate::Export { name: "SetMenuItemInfoW", ptr: crate::Ptr(crate::user32::misc::SetMenuItemInfoW as *const ()) },
    crate::Export { name: "SetPrinterDataW", ptr: crate::Ptr(crate::misc::winspool_drv::SetPrinterDataW as *const ()) },
    crate::Export { name: "SetPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::SetPrinterW as *const ()) },
    crate::Export { name: "SetPropA", ptr: crate::Ptr(crate::user32::window::SetPropA as *const ()) },
    crate::Export { name: "SetPropW", ptr: crate::Ptr(crate::user32::window::SetPropW as *const ()) },
    crate::Export { name: "SetWindowLongA", ptr: crate::Ptr(crate::user32::window::SetWindowLongA as *const ()) },
    crate::Export { name: "SetWindowLongW", ptr: crate::Ptr(crate::user32::window::SetWindowLongW as *const ()) },
    crate::Export { name: "SetWindowTextW", ptr: crate::Ptr(crate::user32::window::SetWindowTextW as *const ()) },
    crate::Export { name: "SetWindowsHookExW", ptr: crate::Ptr(crate::user32::misc::SetWindowsHookExW as *const ()) },
    crate::Export { name: "ShellExecuteExW", ptr: crate::Ptr(crate::misc::shell32::ShellExecuteExW as *const ()) },
    crate::Export { name: "ShellExecuteW", ptr: crate::Ptr(crate::misc::shell32::ShellExecuteW as *const ()) },
    crate::Export { name: "Shell_NotifyIconW", ptr: crate::Ptr(crate::misc::shell32::Shell_NotifyIconW as *const ()) },
    crate::Export { name: "StartDocPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::StartDocPrinterW as *const ()) },
    crate::Export { name: "SystemParametersInfoW", ptr: crate::Ptr(crate::user32::misc::SystemParametersInfoW as *const ()) },
    crate::Export { name: "TabbedTextOutW", ptr: crate::Ptr(crate::user32::misc::TabbedTextOutW as *const ()) },
    crate::Export { name: "TextOutW", ptr: crate::Ptr(crate::misc::gdi32::TextOutW as *const ()) },
    crate::Export { name: "TranslateAcceleratorW", ptr: crate::Ptr(crate::user32::misc::TranslateAcceleratorW as *const ()) },
    crate::Export { name: "UnregisterClassW", ptr: crate::Ptr(crate::user32::class::UnregisterClassW as *const ()) },
    crate::Export { name: "VerFindFileW", ptr: crate::Ptr(crate::misc::version::VerFindFileW as *const ()) },
    crate::Export { name: "VerLanguageNameW", ptr: crate::Ptr(crate::misc::version::VerLanguageNameW as *const ()) },
    crate::Export { name: "VerQueryValueW", ptr: crate::Ptr(crate::misc::version::VerQueryValueW as *const ()) },
    crate::Export { name: "VkKeyScanExW", ptr: crate::Ptr(crate::user32::input::VkKeyScanExW as *const ()) },
    crate::Export { name: "VkKeyScanW", ptr: crate::Ptr(crate::user32::input::VkKeyScanW as *const ()) },
    crate::Export { name: "WNetAddConnection2W", ptr: crate::Ptr(crate::misc::mpr::WNetAddConnection2W as *const ()) },
    crate::Export { name: "WNetAddConnection3W", ptr: crate::Ptr(crate::misc::mpr::WNetAddConnection3W as *const ()) },
    crate::Export { name: "WNetAddConnectionW", ptr: crate::Ptr(crate::misc::mpr::WNetAddConnectionW as *const ()) },
    crate::Export { name: "WNetCancelConnection2W", ptr: crate::Ptr(crate::misc::mpr::WNetCancelConnection2W as *const ()) },
    crate::Export { name: "WNetCancelConnectionW", ptr: crate::Ptr(crate::misc::mpr::WNetCancelConnectionW as *const ()) },
    crate::Export { name: "WNetConnectionDialog1W", ptr: crate::Ptr(crate::misc::mpr::WNetConnectionDialog1W as *const ()) },
    crate::Export { name: "WNetDisconnectDialog1W", ptr: crate::Ptr(crate::misc::mpr::WNetDisconnectDialog1W as *const ()) },
    crate::Export { name: "WNetEnumResourceW", ptr: crate::Ptr(crate::misc::mpr::WNetEnumResourceW as *const ()) },
    crate::Export { name: "WNetGetConnectionW", ptr: crate::Ptr(crate::misc::mpr::WNetGetConnectionW as *const ()) },
    crate::Export { name: "WNetGetLastErrorW", ptr: crate::Ptr(crate::misc::mpr::WNetGetLastErrorW as *const ()) },
    crate::Export { name: "WNetGetNetworkInformationW", ptr: crate::Ptr(crate::misc::mpr::WNetGetNetworkInformationW as *const ()) },
    crate::Export { name: "WNetGetProviderNameW", ptr: crate::Ptr(crate::misc::mpr::WNetGetProviderNameW as *const ()) },
    crate::Export { name: "WNetGetResourceInformationW", ptr: crate::Ptr(crate::misc::mpr::WNetGetResourceInformationW as *const ()) },
    crate::Export { name: "WNetGetResourceParentW", ptr: crate::Ptr(crate::misc::mpr::WNetGetResourceParentW as *const ()) },
    crate::Export { name: "WNetGetUniversalNameW", ptr: crate::Ptr(crate::misc::mpr::WNetGetUniversalNameW as *const ()) },
    crate::Export { name: "WNetGetUserW", ptr: crate::Ptr(crate::misc::mpr::WNetGetUserW as *const ()) },
    crate::Export { name: "WNetOpenEnumW", ptr: crate::Ptr(crate::misc::mpr::WNetOpenEnumW as *const ()) },
    crate::Export { name: "WNetUseConnectionW", ptr: crate::Ptr(crate::misc::mpr::WNetUseConnectionW as *const ()) },
    crate::Export { name: "WaitNamedPipeW", ptr: crate::Ptr(crate::kernel32::file::WaitNamedPipeW as *const ()) },
    crate::Export { name: "WideCharToMultiByte", ptr: crate::Ptr(crate::kernel32::string::WideCharToMultiByte as *const ()) },
    crate::Export { name: "WriteConsoleW", ptr: crate::Ptr(crate::kernel32::file::WriteConsoleW as *const ()) },
    crate::Export { name: "WritePrivateProfileSectionW", ptr: crate::Ptr(crate::kernel32::profile::WritePrivateProfileSectionW as *const ()) },
    crate::Export { name: "WritePrivateProfileStringW", ptr: crate::Ptr(crate::kernel32::profile::WritePrivateProfileStringW as *const ()) },
    crate::Export { name: "WritePrivateProfileStructW", ptr: crate::Ptr(crate::kernel32::profile::WritePrivateProfileStructW as *const ()) },
    crate::Export { name: "WriteProfileSectionW", ptr: crate::Ptr(crate::kernel32::profile::WriteProfileSectionW as *const ()) },
    crate::Export { name: "WriteProfileStringW", ptr: crate::Ptr(crate::kernel32::profile::WriteProfileStringW as *const ()) },
    crate::Export { name: "capCreateCaptureWindowW", ptr: crate::Ptr(crate::misc::avicap32::capCreateCaptureWindowW as *const ()) },
    crate::Export { name: "capGetDriverDescriptionW", ptr: crate::Ptr(crate::misc::avicap32::capGetDriverDescriptionW as *const ()) },
    crate::Export { name: "lstrcatW", ptr: crate::Ptr(crate::kernel32::string::lstrcatW as *const ()) },
    crate::Export { name: "lstrcmpW", ptr: crate::Ptr(crate::kernel32::string::lstrcmpW as *const ()) },
    crate::Export { name: "lstrcmpiW", ptr: crate::Ptr(crate::kernel32::string::lstrcmpiW as *const ()) },
    crate::Export { name: "lstrcpyW", ptr: crate::Ptr(crate::kernel32::string::lstrcpyW as *const ()) },
    crate::Export { name: "lstrcpynW", ptr: crate::Ptr(crate::kernel32::string::lstrcpynW as *const ()) },
    crate::Export { name: "lstrlenW", ptr: crate::Ptr(crate::kernel32::string::lstrlenW as *const ()) },
    crate::Export { name: "mciGetErrorStringW", ptr: crate::Ptr(crate::misc::winmm::mciGetErrorStringW as *const ()) },
    crate::Export { name: "midiInGetErrorTextW", ptr: crate::Ptr(crate::misc::winmm::midiInGetErrorTextW as *const ()) },
    crate::Export { name: "midiOutGetErrorTextW", ptr: crate::Ptr(crate::misc::winmm::midiOutGetErrorTextW as *const ()) },
    crate::Export { name: "mmioInstallIOProcW", ptr: crate::Ptr(crate::misc::winmm::mmioInstallIOProcW as *const ()) },
    crate::Export { name: "mmioOpenW", ptr: crate::Ptr(crate::misc::winmm::mmioOpenW as *const ()) },
    crate::Export { name: "mmioRenameW", ptr: crate::Ptr(crate::misc::winmm::mmioRenameW as *const ()) },
    crate::Export { name: "mmioStringToFOURCCW", ptr: crate::Ptr(crate::misc::winmm::mmioStringToFOURCCW as *const ()) },
    crate::Export { name: "sndPlaySoundW", ptr: crate::Ptr(crate::misc::winmm::sndPlaySoundW as *const ()) },
    crate::Export { name: "waveInGetErrorTextW", ptr: crate::Ptr(crate::misc::winmm::waveInGetErrorTextW as *const ()) },
    crate::Export { name: "waveOutGetDevCapsW", ptr: crate::Ptr(crate::misc::winmm::waveOutGetDevCapsW as *const ()) },
    crate::Export { name: "waveOutGetErrorTextW", ptr: crate::Ptr(crate::misc::winmm::waveOutGetErrorTextW as *const ()) },
    crate::Export { name: "wsprintfW", ptr: crate::Ptr(crate::user32::misc::wsprintfW as *const ()) },
    crate::Export { name: "wvsprintfW", ptr: crate::Ptr(crate::user32::misc::wvsprintfW as *const ()) },
];

// ---------------------------------------------------------------------------
// Constants & Internal State
// ---------------------------------------------------------------------------

const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NODRIVER: u32 = 6;

const DMLERR_NO_ERROR: u32 = 0;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_NOTPROCESSED: u32 = 0x4009;

static NEXT_LOCAL_HANDLE: AtomicUsize = AtomicUsize::new(0x554E_0001);

fn alloc_handle() -> usize {
    NEXT_LOCAL_HANDLE.fetch_add(1, Ordering::Relaxed)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MsgBoxParamsW {
    cb_size: u32,
    _pad0: u32,
    hwnd_owner: HWND,
    h_instance: HINSTANCE,
    lpsz_text: LPCWSTR,
    lpsz_caption: LPCWSTR,
    dw_style: u32,
    _pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HwProfileInfoW {
    dw_dock_info: u32,
    sz_hw_profile_guid: [u16; 39],
    sz_hw_profile_name: [u16; 80],
    _pad: [u8; 2],
}
const _: () = assert!(std::mem::size_of::<HwProfileInfoW>() == 244);

struct UnicowsState {
    console_title: String,
    computer_name: String,
    dde_strings: HashMap<usize, String>,
    font_resources: HashMap<String, u32>,
}

impl UnicowsState {
    fn new() -> Self {
        Self {
            console_title: "Windows Console".to_string(),
            computer_name: "WORKSTATION".to_string(),
            dde_strings: HashMap::new(),
            font_resources: HashMap::new(),
        }
    }
}

fn state() -> &'static Mutex<UnicowsState> {
    static STATE: OnceLock<Mutex<UnicowsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(UnicowsState::new()))
}

unsafe fn write_wide_trunc(dst: LPWSTR, cap: usize, text: &str) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let n = units.len().min(cap.saturating_sub(1));
    if n > 0 {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, dst as *mut u8, n * 2);
    }
    std::ptr::write_unaligned(dst.add(n), 0u16);
    n
}

// ---------------------------------------------------------------------------
// MSLU Cleanup
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn __FreeAllLibrariesInMsluDll() {}

// ---------------------------------------------------------------------------
// Unicode Character Classification, Case, OEM/ANSI & Text Probing
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn IsBadStringPtrW(lpsz: LPCWSTR, ucch_max: usize) -> BOOL {
    if ucch_max == 0 {
        return FALSE;
    }
    if lpsz.is_null() {
        return TRUE;
    }
    FALSE
}

// ---------------------------------------------------------------------------
// Legacy Registry Wrappers (delegating to crate::advapi32)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RegLoadKeyW(
    _h_key: HANDLE,
    _lp_sub_key: LPCWSTR,
    _lp_file: LPCWSTR,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RegReplaceKeyW(
    _h_key: HANDLE,
    _lp_sub_key: LPCWSTR,
    _lp_new_file: LPCWSTR,
    _lp_old_file: LPCWSTR,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RegSaveKeyW(
    _h_key: HANDLE,
    _lp_file: LPCWSTR,
    _lp_security_attributes: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RegUnLoadKeyW(_h_key: HANDLE, _lp_sub_key: LPCWSTR) -> DWORD {
    ERROR_NOT_SUPPORTED
}

// ---------------------------------------------------------------------------
// Window, Class, Menu, Message & Accelerator Wrappers (delegating to user32)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MessageBoxExW(
    hwnd: HWND,
    lp_text: LPCWSTR,
    lp_caption: LPCWSTR,
    u_type: u32,
    _w_language_id: u16,
) -> i32 {
    user32::misc::MessageBoxW(hwnd, lp_text, lp_caption, u_type)
}

pub unsafe extern "win64" fn MessageBoxIndirectW(lpmbp: *const u8) -> i32 {
    if lpmbp.is_null() {
        return 0;
    }
    let p = std::ptr::read_unaligned(lpmbp as *const MsgBoxParamsW);
    user32::misc::MessageBoxW(p.hwnd_owner, p.lpsz_text, p.lpsz_caption, p.dw_style)
}

pub unsafe extern "win64" fn DefFrameProcW(
    hwnd: HWND,
    _hwnd_mdi_client: HWND,
    u_msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    user32::defproc::DefWindowProcW(hwnd, u_msg, w_param, l_param)
}

pub unsafe extern "win64" fn DefMDIChildProcW(
    hwnd: HWND,
    u_msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    user32::defproc::DefWindowProcW(hwnd, u_msg, w_param, l_param)
}

pub unsafe extern "win64" fn SetWindowsHookW(n_filter_type: i32, pfn_filter_proc: usize) -> HANDLE {
    user32::misc::SetWindowsHookExW(
        n_filter_type,
        pfn_filter_proc,
        std::ptr::null_mut(),
        kernel32::threads::GetCurrentThreadId(),
    ) as HANDLE
}

pub unsafe extern "win64" fn BroadcastSystemMessageW(
    _flags: DWORD,
    _lp_info: *mut DWORD,
    _msg: u32,
    _w_param: usize,
    _l_param: isize,
) -> i32 {
    1
}

pub unsafe extern "win64" fn SendMessageCallbackW(
    hwnd: HWND,
    msg: u32,
    w_param: usize,
    l_param: isize,
    _lp_result_call_back: *const c_void,
    _dw_data: usize,
) -> BOOL {
    let _ = user32::message::SendMessageW(hwnd, msg, w_param, l_param);
    TRUE
}

pub unsafe extern "win64" fn CallMsgFilterW(_lp_msg: LPVOID, _n_code: i32) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn CreateMDIWindowW(
    lp_class_name: LPCWSTR,
    lp_window_name: LPCWSTR,
    dw_style: DWORD,
    x: i32,
    y: i32,
    n_width: i32,
    n_height: i32,
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    l_param: isize,
) -> HWND {
    user32::window::CreateWindowExW(
        0,
        lp_class_name,
        lp_window_name,
        dw_style,
        x,
        y,
        n_width,
        n_height,
        hwnd_parent,
        0,
        h_instance,
        l_param as LPVOID,
    )
}

pub unsafe extern "win64" fn DlgDirListW(
    _h_dlg: HWND,
    _lp_path_spec: LPWSTR,
    _n_id_list_box: i32,
    _n_id_static_path: i32,
    _u_file_type: u32,
) -> i32 {
    0
}

pub unsafe extern "win64" fn DlgDirSelectExW(
    _hwnd_dlg: HWND,
    _lp_string: LPWSTR,
    _ch_count: i32,
    _id_list_box: i32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DlgDirListComboBoxW(
    _h_dlg: HWND,
    _lp_path_spec: LPWSTR,
    _n_id_combo_box: i32,
    _n_id_static_path: i32,
    _u_filetype: u32,
) -> i32 {
    0
}

pub unsafe extern "win64" fn DlgDirSelectComboBoxExW(
    _hwnd_dlg: HWND,
    _lp_string: LPWSTR,
    _cch_out: i32,
    _id_combo_box: i32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DrawStateW(
    _hdc: usize,
    _hbr_fore: usize,
    _qfn_call_back: *const c_void,
    _l_data: isize,
    _w_data: usize,
    _x: i32,
    _y: i32,
    _cx: i32,
    _cy: i32,
    _u_flags: u32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn GetAltTabInfoW(
    _hwnd: HWND,
    _i_item: i32,
    _pati: LPVOID,
    _psz_item_text: LPWSTR,
    _cch_item_text: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn GrayStringW(
    _h_dc: usize,
    _h_brush: usize,
    _lp_output_func: *const c_void,
    _lp_data: isize,
    _n_count: i32,
    _x: i32,
    _y: i32,
    _n_width: i32,
    _n_height: i32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn LoadCursorFromFileW(name: LPCWSTR) -> HANDLE {
    crate::user32::cursor::LoadCursorFromFileW(name) as HANDLE
}

pub unsafe extern "win64" fn WinHelpW(
    _hwnd_main: HWND,
    _lpsz_help: LPCWSTR,
    _u_command: u32,
    _dw_data: usize,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

// ---------------------------------------------------------------------------
// Path, Version, Console, System, Locale & Shell Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn VerInstallFileW(
    _u_flags: DWORD,
    _sz_src_file_name: LPCWSTR,
    _sz_dest_file_name: LPCWSTR,
    _sz_src_dir: LPCWSTR,
    _sz_dest_dir: LPCWSTR,
    _sz_cur_dir: LPCWSTR,
    _sz_tmp_file: LPWSTR,
    _pu_tmp_file_len: *mut u32,
) -> DWORD {
    0x0000_0400 // VIF_CANNOTREADSRC
}

pub unsafe extern "win64" fn GetConsoleTitleW(
    lp_console_title: LPWSTR,
    n_size: DWORD,
) -> DWORD {
    if lp_console_title.is_null() || n_size == 0 {
        return 0;
    }
    let title = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .console_title
        .clone();
    write_wide_trunc(lp_console_title, n_size as usize, &title) as DWORD
}

pub unsafe extern "win64" fn SetComputerNameW(lp_computer_name: LPCWSTR) -> BOOL {
    let Some(name) = read_wide_z_opt(lp_computer_name, 64) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state().lock().unwrap_or_else(|e| e.into_inner()).computer_name = name;
    TRUE
}

pub unsafe extern "win64" fn SetVolumeLabelW(
    _lp_root_path_name: LPCWSTR,
    _lp_volume_name: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn GetCurrencyFormatW(
    _locale: DWORD,
    _dw_flags: DWORD,
    lp_value: LPCWSTR,
    _lp_format: LPVOID,
    lp_currency_str: LPWSTR,
    cch_currency: i32,
) -> i32 {
    let Some(raw) = read_wide_z_opt(lp_value, 128) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let val: f64 = raw.trim().parse().unwrap_or(0.0);
    let formatted = if val < 0.0 {
        format!("(${:.2})", val.abs())
    } else {
        format!("${val:.2}")
    };
    let units: Vec<u16> = formatted.encode_utf16().collect();
    let req = (units.len() + 1) as i32;
    if cch_currency == 0 {
        return req;
    }
    if lp_currency_str.is_null() || cch_currency < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    write_wide_trunc(lp_currency_str, cch_currency as usize, &formatted);
    req
}

pub unsafe extern "win64" fn GetCurrentHwProfileW(lp_hw_profile_info: *mut u8) -> BOOL {
    if lp_hw_profile_info.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut info = HwProfileInfoW {
        dw_dock_info: 0x0000_0007, // DOCKINFO_DOCKED | DOCKINFO_UNDOCKED | DOCKINFO_USER_SUPPLIED
        sz_hw_profile_guid: [0u16; 39],
        sz_hw_profile_name: [0u16; 80],
        _pad: [0u8; 2],
    };
    let guid_w = to_wide_z("{846EE340-7039-11DE-9D20-806E6F6E6963}");
    let g_len = guid_w.len().min(info.sz_hw_profile_guid.len());
    info.sz_hw_profile_guid[..g_len].copy_from_slice(&guid_w[..g_len]);
    let name_w = to_wide_z("Default Profile");
    let n_len = name_w.len().min(info.sz_hw_profile_name.len());
    info.sz_hw_profile_name[..n_len].copy_from_slice(&name_w[..n_len]);
    std::ptr::write_unaligned(lp_hw_profile_info as *mut HwProfileInfoW, info);
    TRUE
}

pub unsafe extern "win64" fn SetLocaleInfoW(
    _locale: DWORD,
    _lc_type: DWORD,
    _lp_lc_data: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn SetCalendarInfoW(
    _locale: DWORD,
    _calendar: DWORD,
    _cal_type: DWORD,
    _lp_cal_data: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn EnumCalendarInfoW(
    _lp_cal_info_enum_proc: *const c_void,
    _locale: DWORD,
    _calendar: DWORD,
    _cal_type: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn EnumCalendarInfoExW(
    _lp_cal_info_enum_proc_ex: *const c_void,
    _locale: DWORD,
    _calendar: DWORD,
    _cal_type: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn EnumDateFormatsW(
    _lp_date_fmt_enum_proc: *const c_void,
    _locale: DWORD,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn EnumDateFormatsExW(
    _lp_date_fmt_enum_proc_ex: *const c_void,
    _locale: DWORD,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn EnumTimeFormatsW(
    _lp_time_fmt_enum_proc: *const c_void,
    _locale: DWORD,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn EnumSystemCodePagesW(
    _lp_code_page_enum_proc: *const c_void,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn IsDestinationReachableW(
    _lpsz_destination: LPCWSTR,
    _lp_qoc_info: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SHBrowseForFolderW(_lpbi: LPVOID) -> LPVOID {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn SHGetNewLinkInfoW(
    _psz_link_to: LPCWSTR,
    _psz_dir: LPCWSTR,
    _psz_name: LPWSTR,
    pf_must_copy: *mut BOOL,
    _u_flags: u32,
) -> BOOL {
    if !pf_must_copy.is_null() {
        std::ptr::write_unaligned(pf_must_copy, FALSE);
    }
    FALSE
}

pub unsafe extern "win64" fn ShellAboutW(
    _hwnd: HWND,
    _sz_app: LPCWSTR,
    _sz_other_stuff: LPCWSTR,
    _h_icon: HANDLE,
) -> i32 {
    TRUE
}

pub unsafe extern "win64" fn FindExecutableW(
    _lp_file: LPCWSTR,
    _lp_directory: LPCWSTR,
    lp_result: LPWSTR,
) -> HANDLE {
    if !lp_result.is_null() {
        std::ptr::write_unaligned(lp_result, 0u16);
    }
    2usize as HANDLE // SE_ERR_FNF
}

// ---------------------------------------------------------------------------
// GDI Text, Font, Metafile & ICM Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn PolyTextOutW(hdc: usize, entries: *const u8, count: i32) -> BOOL {
    if count < 0 || (count > 0 && entries.is_null()) { return FALSE; }
    // Win64 POLYTEXTW is 56 bytes. The embedded RECT starts at byte 28.
    for i in 0..count as usize {
        let p = entries.add(i * 56);
        if gdi32::ExtTextOutW(
            hdc, p.cast::<i32>().read_unaligned(), p.add(4).cast::<i32>().read_unaligned(),
            p.add(24).cast::<u32>().read_unaligned(), p.add(28).cast(),
            p.add(16).cast::<LPCWSTR>().read_unaligned(), p.add(8).cast::<u32>().read_unaligned(),
            p.add(48).cast::<*const i32>().read_unaligned(),
        ) == FALSE { return FALSE; }
    }
    TRUE
}

pub unsafe extern "win64" fn GetTextFaceW(hdc: usize, c: i32, lp_name: LPWSTR) -> i32 {
    if c < 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    gdi32::GetTextFaceW(hdc, c, lp_name)
}

pub unsafe extern "win64" fn GetCharABCWidthsW(
    _hdc: usize,
    w_first: u32,
    w_last: u32,
    lp_abc: *mut u8,
) -> BOOL {
    if lp_abc.is_null() || w_last < w_first {
        return FALSE;
    }
    let count = ((w_last - w_first) as usize + 1).min(65536);
    for i in 0..count {
        let base = lp_abc.add(i * 12);
        std::ptr::write_unaligned(base as *mut i32, 0);
        std::ptr::write_unaligned(base.add(4) as *mut u32, 8);
        std::ptr::write_unaligned(base.add(8) as *mut i32, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn GetCharABCWidthsFloatW(
    _hdc: usize,
    i_first: u32,
    i_last: u32,
    lp_abc: *mut u8,
) -> BOOL {
    if lp_abc.is_null() || i_last < i_first {
        return FALSE;
    }
    let count = ((i_last - i_first) as usize + 1).min(65536);
    for i in 0..count {
        let base = lp_abc.add(i * 12);
        std::ptr::write_unaligned(base as *mut f32, 0.0);
        std::ptr::write_unaligned(base.add(4) as *mut f32, 8.0);
        std::ptr::write_unaligned(base.add(8) as *mut f32, 0.0);
    }
    TRUE
}

pub unsafe extern "win64" fn GetOutlineTextMetricsW(
    _hdc: usize,
    _cj_copy: u32,
    _potm: *mut u8,
) -> u32 {
    0
}

pub unsafe extern "win64" fn GetGlyphOutlineW(
    _hdc: usize,
    _u_char: u32,
    _fu_format: u32,
    _lpgm: *mut u8,
    _cj_buffer: DWORD,
    _pv_buffer: LPVOID,
    _lpmat2: *const u8,
) -> DWORD {
    u32::MAX // GDI_ERROR
}

pub unsafe extern "win64" fn GetKerningPairsW(
    _hdc: usize,
    _n_pairs: DWORD,
    _lp_kern_pair: *mut u8,
) -> DWORD {
    0
}

pub unsafe extern "win64" fn GetCharacterPlacementW(
    _hdc: usize,
    _lp_string: LPCWSTR,
    _n_count: i32,
    _n_mex_extent: i32,
    _lp_results: *mut u8,
    _dw_flags: DWORD,
) -> DWORD {
    0
}

pub unsafe extern "win64" fn EnumFontsW(
    _hdc: usize,
    _lp_logfont: LPCWSTR,
    _lp_proc: *const c_void,
    _l_param: isize,
) -> i32 {
    1
}

pub unsafe extern "win64" fn EnumFontFamiliesW(
    _hdc: usize,
    _lp_logfont: LPCWSTR,
    _lp_proc: *const c_void,
    _l_param: isize,
) -> i32 {
    1
}

pub unsafe extern "win64" fn EnumFontFamiliesExW(
    _hdc: usize,
    _lp_logfont: *const u8,
    _lp_proc: *const c_void,
    _l_param: isize,
    _dw_flags: DWORD,
) -> i32 {
    1
}

pub unsafe extern "win64" fn AddFontResourceW(lp_file_name: LPCWSTR) -> i32 {
    let Some(path) = read_wide_z_opt(lp_file_name, 1024) else {
        return 0;
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = st.font_resources.entry(path.to_ascii_lowercase()).or_insert(0);
    *entry += 1;
    1
}

pub unsafe extern "win64" fn RemoveFontResourceW(lp_file_name: LPCWSTR) -> BOOL {
    let Some(path) = read_wide_z_opt(lp_file_name, 1024) else {
        return FALSE;
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let key = path.to_ascii_lowercase();
    if let Some(cnt) = st.font_resources.get_mut(&key) {
        if *cnt > 1 {
            *cnt -= 1;
        } else {
            st.font_resources.remove(&key);
        }
        return TRUE;
    }
    FALSE
}

pub unsafe extern "win64" fn CreateScalableFontResourceW(
    _fdw_hidden: DWORD,
    _lpsz_font: LPCWSTR,
    _lpsz_file: LPCWSTR,
    _lpsz_path: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn StartDocW(hdc: usize, lpdi: *const u8) -> i32 {
    gdi32::StartDocW(hdc, lpdi)
}

pub unsafe extern "win64" fn ResetDCW(hdc: usize, _lpdm: *const u8) -> usize {
    hdc
}

pub unsafe extern "win64" fn CreateMetaFileW(psz_file: LPCWSTR) -> HANDLE {
    gdi32::CreateMetaFileW(psz_file) as HANDLE
}

pub unsafe extern "win64" fn CopyMetaFileW(_hmf: HANDLE, _psz_file: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetMetaFileW(_psz_file: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CreateEnhMetaFileW(
    hdc: usize,
    lp_filename: LPCWSTR,
    lprc: *const RECT,
    lp_desc: LPCWSTR,
) -> HANDLE {
    gdi32::CreateEnhMetaFileW(hdc, lp_filename, lprc.cast(), lp_desc) as HANDLE
}

pub unsafe extern "win64" fn CopyEnhMetaFileW(_h_enh: HANDLE, _lp_file_name: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetEnhMetaFileW(_lp_name: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetEnhMetaFileDescriptionW(
    _hemf: HANDLE,
    _cch_buffer: u32,
    _lp_description: LPWSTR,
) -> u32 {
    0
}

pub unsafe extern "win64" fn CreateColorSpaceW(_lplcs: *const u8) -> HANDLE {
    alloc_handle() as HANDLE
}

pub unsafe extern "win64" fn GetLogColorSpaceW(
    _h_color_space: HANDLE,
    _lp_buffer: *mut u8,
    _n_size: DWORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn EnumICMProfilesW(
    _hdc: usize,
    _proc: *const c_void,
    _param: isize,
) -> i32 {
    -1
}

pub unsafe extern "win64" fn GetICMProfileW(
    _hdc: usize,
    _p_buf_size: *mut DWORD,
    _psz_filename: LPWSTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SetICMProfileW(_hdc: usize, _lp_file_name: LPWSTR) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn UpdateICMRegKeyW(
    _reserved: DWORD,
    _lpsz_cmm_id: LPWSTR,
    _lpsz_file_name: LPWSTR,
    _command: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

// ---------------------------------------------------------------------------
// Multimedia (WinMM) Unicode Wrappers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn waveInGetDevCapsW(
    _u_device_id: usize,
    _pwic: *mut u8,
    _cbwic: u32,
) -> u32 {
    MMSYSERR_NODRIVER
}

pub unsafe extern "win64" fn midiInGetDevCapsW(
    _u_device_id: usize,
    _pmic: *mut u8,
    _cbmic: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn midiOutGetDevCapsW(
    _u_device_id: usize,
    _pmoc: *mut u8,
    _cbmoc: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

// MSLU's public wrapper accepts a byte buffer for either JOYCAPSW or JOYCAPS2W.
pub unsafe extern "win64" fn joyGetDevCapsW(id: usize, caps: *mut u8, size: u32) -> u32 {
    crate::misc::winmm::joyGetDevCapsW(id, caps.cast(), size)
}

pub unsafe extern "win64" fn auxGetDevCapsW(
    _u_device_id: usize,
    _pac: *mut u8,
    _cbac: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn mixerGetDevCapsW(
    _u_mx_id: usize,
    _pmxcaps: *mut u8,
    _cbmxcaps: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn mixerGetLineInfoW(
    _hmxobj: HANDLE,
    _pmxl: *mut u8,
    _fdw_info: DWORD,
) -> u32 {
    MMSYSERR_INVALHANDLE
}

pub unsafe extern "win64" fn mixerGetLineControlsW(
    _hmxobj: HANDLE,
    _pmxlc: *mut u8,
    _fdw_controls: DWORD,
) -> u32 {
    MMSYSERR_INVALHANDLE
}

pub unsafe extern "win64" fn mixerGetControlDetailsW(
    _hmxobj: HANDLE,
    _pmxcd: *mut u8,
    _fdw_details: DWORD,
) -> u32 {
    MMSYSERR_INVALHANDLE
}

pub unsafe extern "win64" fn mciGetDeviceIDW(_psz_device: LPCWSTR) -> u32 {
    0
}

pub unsafe extern "win64" fn mciSendCommandW(
    _mci_id: u32,
    _u_msg: u32,
    _dw_param1: usize,
    _dw_param2: usize,
) -> u32 {
    MMSYSERR_NODRIVER
}

pub unsafe extern "win64" fn mciSendStringW(
    _lpstr_command: LPCWSTR,
    lpstr_return_string: LPWSTR,
    u_return_length: u32,
    _hwnd_callback: HWND,
) -> u32 {
    if !lpstr_return_string.is_null() && u_return_length > 0 {
        std::ptr::write_unaligned(lpstr_return_string, 0u16);
    }
    MMSYSERR_NOERROR
}

// ---------------------------------------------------------------------------
// Common Dialogs, DDE, Comm, Pipes, Console & Resource Updates
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FindTextW(_lpfr: LPVOID) -> HWND {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn ReplaceTextW(_lpfr: LPVOID) -> HWND {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PrintDlgW(_lppd: LPVOID) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn PageSetupDlgW(_lppsd: LPVOID) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DdeInitializeW(
    pid_inst: *mut DWORD,
    _pfn_callback: *const c_void,
    _af_cmd: DWORD,
    _ul_res: DWORD,
) -> u32 {
    if pid_inst.is_null() {
        return DMLERR_INVALIDPARAMETER;
    }
    let cur = std::ptr::read_unaligned(pid_inst);
    if cur == 0 {
        std::ptr::write_unaligned(pid_inst, alloc_handle() as DWORD);
    }
    DMLERR_NO_ERROR
}

pub unsafe extern "win64" fn DdeCreateStringHandleW(
    _id_inst: DWORD,
    psz: LPCWSTR,
    _i_code_page: i32,
) -> HANDLE {
    let Some(s) = read_wide_z_opt(psz, 4096) else {
        return std::ptr::null_mut();
    };
    let h = alloc_handle();
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dde_strings
        .insert(h, s);
    h as HANDLE
}

pub unsafe extern "win64" fn DdeQueryStringW(
    _id_inst: DWORD,
    hsz: HANDLE,
    psz: LPWSTR,
    cch_max: DWORD,
    _i_code_page: i32,
) -> DWORD {
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.dde_strings.get(&(hsz as usize)).cloned()
    };
    let Some(s) = found else {
        return 0;
    };
    let units_len = s.encode_utf16().count() as DWORD;
    if psz.is_null() || cch_max == 0 {
        return units_len;
    }
    write_wide_trunc(psz, cch_max as usize, &s) as DWORD
}

pub unsafe extern "win64" fn DdeConnect(
    _id_inst: DWORD,
    _hsz_service: HANDLE,
    _hsz_topic: HANDLE,
    _pcc: LPVOID,
) -> HANDLE {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn DdeConnectList(
    _id_inst: DWORD,
    _hsz_service: HANDLE,
    _hsz_topic: HANDLE,
    _h_conv_list: HANDLE,
    _pcc: LPVOID,
) -> HANDLE {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn DdeQueryConvInfo(
    _h_conv: HANDLE,
    _id_transaction: DWORD,
    _p_conv_info: LPVOID,
) -> u32 {
    let _ = DMLERR_NOTPROCESSED;
    0
}

pub unsafe extern "win64" fn CommConfigDialogW(
    _lpsz_name: LPCWSTR,
    _hwnd: HWND,
    _lp_cc: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn GetDefaultCommConfigW(
    _lpsz_name: LPCWSTR,
    _lp_cc: LPVOID,
    _lpdw_size: *mut DWORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SetDefaultCommConfigW(
    _lpsz_name: LPCWSTR,
    _lp_cc: LPVOID,
    _dw_size: DWORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn CreateMailslotW(
    _lp_name: LPCWSTR,
    _n_max_message_size: DWORD,
    _l_read_timeout: DWORD,
    _lp_security_attributes: LPVOID,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    crate::types::INVALID_HANDLE_VALUE
}

pub unsafe extern "win64" fn CallNamedPipeW(
    _lp_named_pipe_name: LPCWSTR,
    _lp_in_buffer: LPVOID,
    _n_in_buffer_size: DWORD,
    _lp_out_buffer: LPVOID,
    _n_out_buffer_size: DWORD,
    _lp_bytes_read: *mut DWORD,
    _n_time_out: DWORD,
) -> BOOL {
    set_last_error(ERROR_FILE_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn GetNamedPipeHandleStateW(
    _h_named_pipe: HANDLE,
    _lp_state: *mut DWORD,
    _lp_cur_instances: *mut DWORD,
    _lp_max_collection_count: *mut DWORD,
    _lp_collect_data_timeout: *mut DWORD,
    _lp_user_name: LPWSTR,
    _n_max_user_name_size: DWORD,
) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn BeginUpdateResourceA(
    _p_file_name: LPCSTR,
    _b_delete_existing_resources: BOOL,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn BeginUpdateResourceW(
    _p_file_name: LPCWSTR,
    _b_delete_existing_resources: BOOL,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn UpdateResourceA(
    _h_update: HANDLE,
    _lp_type: LPCSTR,
    _lp_name: LPCSTR,
    _w_language: u16,
    _lp_data: LPVOID,
    _cb: DWORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn UpdateResourceW(
    _h_update: HANDLE,
    _lp_type: LPCWSTR,
    _lp_name: LPCWSTR,
    _w_language: u16,
    _lp_data: LPVOID,
    _cb: DWORD,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn EndUpdateResourceA(_h_update: HANDLE, _f_discard: BOOL) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn EndUpdateResourceW(_h_update: HANDLE, _f_discard: BOOL) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn FillConsoleOutputCharacterW(
    _h_console_output: HANDLE,
    _c_character: u16,
    n_length: DWORD,
    _dw_write_coord: DWORD,
    lp_number_of_chars_written: *mut DWORD,
) -> BOOL {
    if !lp_number_of_chars_written.is_null() {
        std::ptr::write_unaligned(lp_number_of_chars_written, n_length);
    }
    TRUE
}

pub unsafe extern "win64" fn PeekConsoleInputW(
    _h_console_input: HANDLE,
    _lp_buffer: LPVOID,
    _n_length: DWORD,
    lp_number_of_events_read: *mut DWORD,
) -> BOOL {
    if !lp_number_of_events_read.is_null() {
        std::ptr::write_unaligned(lp_number_of_events_read, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn ReadConsoleInputW(
    _h_console_input: HANDLE,
    _lp_buffer: LPVOID,
    _n_length: DWORD,
    lp_number_of_events_read: *mut DWORD,
) -> BOOL {
    if !lp_number_of_events_read.is_null() {
        std::ptr::write_unaligned(lp_number_of_events_read, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn ReadConsoleOutputCharacterW(
    _h_console_output: HANDLE,
    lp_character: LPWSTR,
    n_length: DWORD,
    _dw_read_coord: DWORD,
    lp_number_of_chars_read: *mut DWORD,
) -> BOOL {
    if !lp_character.is_null() {
        for i in 0..(n_length as usize) {
            std::ptr::write_unaligned(lp_character.add(i), b' ' as u16);
        }
    }
    if !lp_number_of_chars_read.is_null() {
        std::ptr::write_unaligned(lp_number_of_chars_read, n_length);
    }
    TRUE
}

pub unsafe extern "win64" fn ReadConsoleOutputW(
    _h_console_output: HANDLE,
    _lp_buffer: LPVOID,
    _dw_buffer_size: DWORD,
    _dw_buffer_coord: DWORD,
    _lp_read_region: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ScrollConsoleScreenBufferW(
    _h_console_output: HANDLE,
    _lp_scroll_rectangle: LPVOID,
    _lp_clip_rectangle: LPVOID,
    _dw_destination_origin: DWORD,
    _lp_fill: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WriteConsoleInputW(
    _h_console_input: HANDLE,
    _lp_buffer: LPVOID,
    n_length: DWORD,
    lp_number_of_events_written: *mut DWORD,
) -> BOOL {
    if !lp_number_of_events_written.is_null() {
        std::ptr::write_unaligned(lp_number_of_events_written, n_length);
    }
    TRUE
}

pub unsafe extern "win64" fn WriteConsoleOutputCharacterW(
    _h_console_output: HANDLE,
    _lp_character: LPCWSTR,
    n_length: DWORD,
    _dw_write_coord: DWORD,
    lp_number_of_chars_written: *mut DWORD,
) -> BOOL {
    if !lp_number_of_chars_written.is_null() {
        std::ptr::write_unaligned(lp_number_of_chars_written, n_length);
    }
    TRUE
}

pub unsafe extern "win64" fn WriteConsoleOutputW(
    _h_console_output: HANDLE,
    _lp_buffer: LPVOID,
    _dw_buffer_size: DWORD,
    _dw_buffer_coord: DWORD,
    _lp_write_region: LPVOID,
) -> BOOL {
    TRUE
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};
    use crate::advapi32::IsTextUnicode;
    use crate::misc::winmm::mmioStringToFOURCCW;
    use crate::user32::misc::wvsprintfW;
    const IS_TEXT_UNICODE_SIGNATURE: i32 = 0x0008;
    const IS_TEXT_UNICODE_STATISTICS: i32 = 0x0002;

    #[test]
    fn unicows_gdi_recording_and_printing_share_handle_state() {
        use std::ptr::null;
        unsafe {
            let classic = CreateMetaFileW(null()) as usize;
            let enhanced = CreateEnhMetaFileW(0, null(), null(), null()) as usize;
            assert_eq!(gdi32::GetObjectType(classic), 4);
            assert_eq!(gdi32::GetObjectType(enhanced), 12);
            assert_eq!(StartDocW(enhanced, null()), -1);
            assert_eq!(gdi32::DeleteMetaFile(gdi32::CloseMetaFile(classic)), TRUE);
            assert_eq!(gdi32::DeleteEnhMetaFile(gdi32::CloseEnhMetaFile(enhanced)), TRUE);
        }
    }

    #[test]
    fn unicows_direct_forwarding_matches_canonical_dll_exports() {
        assert_eq!(EXTRA_EXPORTS.len(), 392);
        let checks = [
            ("GetClassNameW", "user32.dll"),
            ("EnumPropsExW", "user32.dll"),
            ("IsWindowUnicode", "user32.dll"),
            ("wvsprintfW", "user32.dll"),
            ("IsTextUnicode", "advapi32.dll"),
            ("SearchPathW", "kernel32.dll"),
            ("ExtTextOutW", "gdi32.dll"),
            ("GetCharWidthFloatW", "gdi32.dll"),
            ("GetTextExtentExPointW", "gdi32.dll"),
            ("mmioOpenW", "winmm.dll"),
            ("PlaySoundW", "winmm.dll"),
            ("SetClassLongW", "user32.dll"),
            ("GetAtomNameW", "kernel32.dll"),
            ("GlobalGetAtomNameW", "kernel32.dll"),
            ("VerLanguageNameW", "version.dll"),
            ("VerFindFileW", "version.dll"),
            ("DrawTextExW", "user32.dll"),
            ("TabbedTextOutW", "user32.dll"),
            ("GetPrivateProfileStringW", "kernel32.dll"),
            ("WritePrivateProfileSectionW", "kernel32.dll"),
            ("GetFileTitleW", "comdlg32.dll"),
            ("CreateAcceleratorTableW", "user32.dll"),
            ("TranslateAcceleratorW", "user32.dll"),
            ("LoadMenuIndirectW", "user32.dll"),
            ("GetMenuStringW", "user32.dll"),
            ("CharLowerW", "user32.dll"),
            ("BuildCommDCBW", "kernel32.dll"),
            ("BuildCommDCBAndTimeoutsW", "kernel32.dll"),
            ("CreateFileW", "kernel32.dll"),
            ("GetModuleFileNameW", "kernel32.dll"),
            ("MultiByteToWideChar", "kernel32.dll"),
            ("WideCharToMultiByte", "kernel32.dll"),
            ("lstrlenW", "kernel32.dll"),
            ("CreateWindowExW", "user32.dll"),
            ("MessageBoxW", "user32.dll"),
            ("wsprintfW", "user32.dll"),
            ("RegConnectRegistryW", "advapi32.dll"),
            ("RegCreateKeyW", "advapi32.dll"),
            ("RegEnumKeyW", "advapi32.dll"),
            ("RegQueryValueW", "advapi32.dll"),
            ("RegSetValueW", "advapi32.dll"),
            ("RegOpenKeyExW", "advapi32.dll"),
            ("GetUserNameW", "advapi32.dll"),
            ("CreateFontW", "gdi32.dll"),
            ("TextOutW", "gdi32.dll"),
            ("SHGetFileInfoW", "shell32.dll"),
            ("ShellExecuteW", "shell32.dll"),
            ("GetOpenFileNameW", "comdlg32.dll"),
            ("GetFileVersionInfoW", "version.dll"),
            ("WNetGetUserW", "mpr.dll"),
            ("OpenPrinterW", "winspool.drv"),
            ("OleUIInsertObjectW", "oledlg.dll"),
            ("RasEnumConnectionsW", "rasapi32.dll"),
            ("AcquireCredentialsHandleW", "secur32.dll"),
            ("capCreateCaptureWindowW", "avicap32.dll"),
            ("MCIWndCreateW", "msvfw32.dll"),
            ("GetRoleTextW", "oleacc.dll"),
            ("waveOutGetDevCapsW", "winmm.dll"),
        ];
        for (sym, dll) in checks {
            let uni = crate::lookup("unicows.dll", sym);
            let real = crate::lookup(dll, sym);
            assert!(uni.is_some(), "unicows.dll missing {sym}");
            assert_eq!(
                uni, real,
                "unicows.dll!{sym} should forward directly to {dll}!{sym}"
            );
        }
        // Total unicows table covers all 507 Wine unicows.spec symbols.
        let dll = crate::find_builtin("unicows.dll").expect("unicows.dll registered");
        assert_eq!(dll.exports.len(), 507);
    }

    #[test]
    fn unicode_char_wvsprintf_atoms_and_istextunicode() {
        use crate::kernel32::process::{AddAtomW, DeleteAtom, FindAtomW, GetAtomNameW};
        use crate::user32::misc::{CharLowerW, CharNextW, CharPrevW, IsCharAlphaW, IsCharAlphaNumericW, IsCharLowerW, IsCharUpperW, CharToOemW, OemToCharW};
        unsafe {
            let mut s = to_wide_z("HeLLo");
            CharLowerW(s.as_mut_ptr());
            assert_eq!(from_wide(s.as_ptr()), "hello");
            assert_eq!(CharLowerW(b'Z' as usize as LPWSTR) as usize, b'z' as usize);
            assert_eq!(CharNextW(s.as_ptr()), s.as_mut_ptr().add(1));
            assert_eq!(CharPrevW(s.as_ptr(), s.as_ptr().add(1)), s.as_mut_ptr());
            assert_eq!(IsCharAlphaW(b'A' as u16), TRUE);
            assert_eq!(IsCharAlphaNumericW(b'9' as u16), TRUE);
            assert_eq!(IsCharLowerW(b'a' as u16), TRUE);
            assert_eq!(IsCharUpperW(b'Z' as u16), TRUE);

            let mut oem = [0u8; 16];
            assert_eq!(CharToOemW(s.as_ptr(), oem.as_mut_ptr()), TRUE);
            assert_eq!(from_ansi(oem.as_ptr()), "hello");
            let mut back = [0u16; 16];
            assert_eq!(OemToCharW(oem.as_ptr(), back.as_mut_ptr()), TRUE);
            assert_eq!(from_wide(back.as_ptr()), "hello");

            // wvsprintfW formatting
            let fmt = to_wide_z("v=%04X s=%s");
            let arg_s = to_wide_z("ok");
            let slots: [u64; 2] = [0x2Au64, arg_s.as_ptr() as u64];
            let mut out = [0u16; 64];
            let n = wvsprintfW(out.as_mut_ptr(), fmt.as_ptr(), slots.as_ptr().cast());
            assert_eq!(n, 11);
            assert_eq!(from_wide(out.as_ptr()), "v=002A s=ok");

            // Local atoms
            let aname = to_wide_z("UnicowsTestAtom");
            let a = AddAtomW(aname.as_ptr());
            assert!(a >= 0xC000);
            assert_eq!(FindAtomW(aname.as_ptr()), a);
            let mut abuf = [0u16; 64];
            assert!(GetAtomNameW(a, abuf.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(abuf.as_ptr()), "UnicowsTestAtom");
            assert_eq!(DeleteAtom(a), 0);
            assert_eq!(GetAtomNameW(0x34, abuf.as_mut_ptr(), 64), 3);
            assert_eq!(from_wide(abuf.as_ptr()), "#52");

            // IsTextUnicode with UTF-16LE BOM
            let mut bom_text: Vec<u8> = vec![0xFF, 0xFE];
            for ch in "Hello".encode_utf16() {
                bom_text.extend_from_slice(&ch.to_le_bytes());
            }
            let mut flags = IS_TEXT_UNICODE_SIGNATURE | IS_TEXT_UNICODE_STATISTICS;
            assert_eq!(
                IsTextUnicode(bom_text.as_ptr() as *const c_void, bom_text.len() as i32, &mut flags),
                TRUE
            );
            assert_ne!(flags & IS_TEXT_UNICODE_SIGNATURE, 0);
        }
    }

    #[test]
    fn ini_profiles_fourcc_file_title_and_dde_strings() {
        use crate::kernel32::profile::{
            GetPrivateProfileIntW, GetPrivateProfileStringW, GetPrivateProfileStructW,
            WritePrivateProfileStringW, WritePrivateProfileStructW,
        };
        use crate::misc::comdlg32::GetFileTitleW;
        use crate::misc::version::VerLanguageNameW;
        let dir = std::env::temp_dir().join(format!("unicows-ini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\unicows-ini", &dir);
        let ini_path = dir.join("test.ini");
        let _ = std::fs::remove_file(&ini_path);
        let wfile = to_wide_z(r"Q:\unicows-ini\test.ini");
        let wsec = to_wide_z("App");
        let wkey = to_wide_z("Count");
        let wval = to_wide_z("123");
        let wstruct_key = to_wide_z("Blob");

        unsafe {
            assert_eq!(
                WritePrivateProfileStringW(wsec.as_ptr(), wkey.as_ptr(), wval.as_ptr(), wfile.as_ptr()),
                TRUE
            );
            assert_eq!(
                GetPrivateProfileIntW(wsec.as_ptr(), wkey.as_ptr(), 0, wfile.as_ptr()),
                123
            );
            let mut got = [0u16; 64];
            let n = GetPrivateProfileStringW(
                wsec.as_ptr(),
                wkey.as_ptr(),
                std::ptr::null(),
                got.as_mut_ptr(),
                64,
                wfile.as_ptr(),
            );
            assert_eq!(n, 3);
            assert_eq!(from_wide(got.as_ptr()), "123");

            let payload = [0x11u8, 0x22, 0x33, 0x44];
            assert_eq!(
                WritePrivateProfileStructW(
                    wsec.as_ptr(),
                    wstruct_key.as_ptr(),
                    payload.as_ptr() as LPVOID,
                    4,
                    wfile.as_ptr()
                ),
                TRUE
            );
            let mut out_blob = [0u8; 4];
            assert_eq!(
                GetPrivateProfileStructW(
                    wsec.as_ptr(),
                    wstruct_key.as_ptr(),
                    out_blob.as_mut_ptr() as LPVOID,
                    4,
                    wfile.as_ptr()
                ),
                TRUE
            );
            assert_eq!(out_blob, payload);

            // FOURCC, FileTitle, VerLanguageNameW, Dde strings
            let wf = to_wide_z("wave");
            assert_eq!(mmioStringToFOURCCW(wf.as_ptr(), 0x0010), u32::from_le_bytes(*b"WAVE"));

            let wpath = to_wide_z("C:\\Games\\Sample\\app.exe");
            let mut title = [0u16; 64];
            assert_eq!(GetFileTitleW(wpath.as_ptr(), title.as_mut_ptr(), 64), 0);
            assert_eq!(from_wide(title.as_ptr()), "app.exe");

            let mut lang = [0u16; 64];
            assert!(VerLanguageNameW(0x0409, lang.as_mut_ptr(), 64) > 0);
            assert!(from_wide(lang.as_ptr()).contains("English"));

            let hsz = DdeCreateStringHandleW(1, wsec.as_ptr(), 1200);
            assert!(!hsz.is_null());
            let mut dde_out = [0u16; 32];
            assert_eq!(DdeQueryStringW(1, hsz, dde_out.as_mut_ptr(), 32, 1200), 3);
            assert_eq!(from_wide(dde_out.as_ptr()), "App");
        }

        let _ = std::fs::remove_file(&ini_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn profile_multi_sz_never_overflows_and_get_text_face_rejects_negative_len() {
        let dir = std::env::temp_dir().join(format!("unicows-multi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\unicows-multi", &dir);
        let ini = dir.join("sections.ini");
        std::fs::write(&ini, b"[AB]\r\nfoo=bar\r\n[CD]\r\nabc=xyz\r\n").unwrap();
        let wfile = to_wide_z(r"Q:\unicows-multi\sections.ini");
        unsafe {
            // Test every boundary capacity 0..=8 with canary guards right past dst[cap].
            const CANARY: u16 = 0xDEAD;
            for cap in 0..=8usize {
                let mut buf = vec![CANARY; cap + 4];
                let written = crate::kernel32::profile::GetPrivateProfileSectionNamesW(
                    buf.as_mut_ptr(), cap as u32, wfile.as_ptr(),
                );
                for (i, &w) in buf[cap..].iter().enumerate() {
                    assert_eq!(
                        w, CANARY,
                        "GetPrivateProfileSectionNamesW overflowed dst at cap={cap}, offset={i}"
                    );
                }
                if cap == 4 {
                    // Truncated profile lists report cap - 2 and terminate twice.
                    assert_eq!(written, 2);
                    assert_eq!(&buf[..4], &[b'A' as u16, b'B' as u16, 0, 0]);
                } else if cap == 2 {
                    assert_eq!(written, 0);
                    assert_eq!(&buf[..2], &[0, 0]);
                } else if cap == 7 || cap == 8 {
                    assert_eq!(written, if cap == 7 { 5 } else { 6 });
                    assert_eq!(
                        &buf[..7],
                        &[b'A' as u16, b'B' as u16, 0, b'C' as u16, b'D' as u16, 0, 0]
                    );
                }
            }

            let _ = std::fs::remove_file(&ini);
            let _ = std::fs::remove_dir(&dir);

            // GetTextFaceW must reject negative c without writing into lp_name.
            let mut sentinel = [0xBEEFu16; 16];
            crate::teb::set_last_error(0);
            assert_eq!(GetTextFaceW(0, -1, sentinel.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert!(sentinel.iter().all(|&u| u == 0xBEEF));

            assert_eq!(GetTextFaceW(0, -5, std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // The selected font in the actual DC determines the face.
            let dc = gdi32::CreateCompatibleDC(0);
            let old_font = gdi32::SelectObject(dc, gdi32::GetStockObject(17));
            assert_eq!(GetTextFaceW(dc, 0, std::ptr::null_mut()), 9);
            let mut face_buf = [0xBEEFu16; 8];
            assert_eq!(GetTextFaceW(dc, 5, face_buf.as_mut_ptr()), 5);
            assert_eq!(from_wide(face_buf.as_ptr()), "Sego");
            assert_eq!(face_buf[5], 0xBEEF);
            gdi32::SelectObject(dc, old_font);
            gdi32::DeleteDC(dc);
        }
    }
}
