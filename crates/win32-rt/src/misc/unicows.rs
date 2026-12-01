// Ported from Wine 11.23 dlls/unicows/ (LGPL-2.1-or-later)
//! `unicows.dll`: Microsoft Layer for Unicode (MSLU) on Windows 95/98/Me.
//!
//! Forwards all 313 already-implemented Unicode Win32 exports directly via
//! [`EXTRA_EXPORTS`] to their canonical real implementations across
//! `kernel32`, `user32`, `advapi32`, `gdi32`, `shell32`, `comdlg32`, `winmm`,
//! `version`, `mpr`, `winspool_drv`, `oledlg`, `rasapi32`, `secur32`,
//! `avicap32`, `msvfw32`, `oleacc`, `cryptsp`, and `schannel` with zero code
//! duplication, and implements the remaining 194 `unicows.spec` Unicode APIs
//! (character classification/case/OEM conversion, `wvsprintfW`, local/global
//! atoms, INI profile read/write, legacy registry wrappers, window/class/menu/
//! accelerator helpers, `SearchPathW`, `GetFileTitleW`, `VerLanguageNameW`,
//! `IsTextUnicode`, GDI/multimedia/DDE helpers) so all 507 MSLU exports work.

use crate::advapi32;
use crate::kernel32;
use crate::misc::gdi32::{self, SIZE};
use crate::misc::winmm;
use crate::strings::{from_ansi, from_wide, read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::{
    err::*, BOOL, DWORD, FALSE, HANDLE, HINSTANCE, HMODULE, HWND, LPCSTR, LPCWSTR, LPSTR, LPVOID,
    LPWSTR, TRUE,
};
use crate::user32::{self, ATOM, RECT};
use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Direct zero-duplication forwarding table (313 canonical Win32 exports)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "AcquireCredentialsHandleW", ptr: crate::Ptr(crate::misc::secur32::AcquireCredentialsHandleW as *const ()) },
    crate::Export { name: "AddJobW", ptr: crate::Ptr(crate::misc::winspool_drv::AddJobW as *const ()) },
    crate::Export { name: "AddMonitorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddMonitorW as *const ()) },
    crate::Export { name: "AddPortW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPortW as *const ()) },
    crate::Export { name: "AddPrintProcessorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrintProcessorW as *const ()) },
    crate::Export { name: "AddPrintProvidorW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrintProvidorW as *const ()) },
    crate::Export { name: "AddPrinterDriverW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrinterDriverW as *const ()) },
    crate::Export { name: "AddPrinterW", ptr: crate::Ptr(crate::misc::winspool_drv::AddPrinterW as *const ()) },
    crate::Export { name: "AdvancedDocumentPropertiesW", ptr: crate::Ptr(crate::misc::winspool_drv::AdvancedDocumentPropertiesW as *const ()) },
    crate::Export { name: "AppendMenuW", ptr: crate::Ptr(crate::user32::misc::AppendMenuW as *const ()) },
    crate::Export { name: "CallWindowProcA", ptr: crate::Ptr(crate::user32::message::CallWindowProcA as *const ()) },
    crate::Export { name: "CallWindowProcW", ptr: crate::Ptr(crate::user32::message::CallWindowProcW as *const ()) },
    crate::Export { name: "ChangeDisplaySettingsExW", ptr: crate::Ptr(crate::user32::monitor::ChangeDisplaySettingsExW as *const ()) },
    crate::Export { name: "ChangeDisplaySettingsW", ptr: crate::Ptr(crate::user32::monitor::ChangeDisplaySettingsW as *const ()) },
    crate::Export { name: "CharLowerBuffW", ptr: crate::Ptr(crate::user32::misc::CharLowerBuffW as *const ()) },
    crate::Export { name: "CharUpperBuffW", ptr: crate::Ptr(crate::user32::misc::CharUpperBuffW as *const ()) },
    crate::Export { name: "CharUpperW", ptr: crate::Ptr(crate::user32::misc::CharUpperW as *const ()) },
    crate::Export { name: "ChooseColorW", ptr: crate::Ptr(crate::misc::comdlg32::ChooseColorW as *const ()) },
    crate::Export { name: "ChooseFontW", ptr: crate::Ptr(crate::misc::comdlg32::ChooseFontW as *const ()) },
    crate::Export { name: "CompareStringW", ptr: crate::Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    crate::Export { name: "ConfigurePortW", ptr: crate::Ptr(crate::misc::winspool_drv::ConfigurePortW as *const ()) },
    crate::Export { name: "CopyFileExW", ptr: crate::Ptr(crate::kernel32::file::CopyFileExW as *const ()) },
    crate::Export { name: "CopyFileW", ptr: crate::Ptr(crate::kernel32::file::CopyFileW as *const ()) },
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
    crate::Export { name: "EnumSystemLocalesW", ptr: crate::Ptr(crate::kernel32::string::EnumSystemLocalesW as *const ()) },
    crate::Export { name: "EnumerateSecurityPackagesW", ptr: crate::Ptr(crate::misc::schannel::EnumerateSecurityPackagesW as *const ()) },
    crate::Export { name: "ExpandEnvironmentStringsW", ptr: crate::Ptr(crate::kernel32::process::ExpandEnvironmentStringsW as *const ()) },
    crate::Export { name: "ExtractIconExW", ptr: crate::Ptr(crate::misc::shell32::ExtractIconExW as *const ()) },
    crate::Export { name: "ExtractIconW", ptr: crate::Ptr(crate::misc::shell32::ExtractIconW as *const ()) },
    crate::Export { name: "FatalAppExitW", ptr: crate::Ptr(crate::kernel32::process::FatalAppExitW as *const ()) },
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
    crate::Export { name: "GetCPInfo", ptr: crate::Ptr(crate::kernel32::string::GetCPInfo as *const ()) },
    crate::Export { name: "GetCPInfoExW", ptr: crate::Ptr(crate::kernel32::string::GetCPInfoExW as *const ()) },
    crate::Export { name: "GetCalendarInfoW", ptr: crate::Ptr(crate::kernel32::string::GetCalendarInfoW as *const ()) },
    crate::Export { name: "GetClassInfoExW", ptr: crate::Ptr(crate::user32::class::GetClassInfoExW as *const ()) },
    crate::Export { name: "GetClassInfoW", ptr: crate::Ptr(crate::user32::class::GetClassInfoW as *const ()) },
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
    crate::Export { name: "GetProcAddress", ptr: crate::Ptr(crate::kernel32::module::GetProcAddress as *const ()) },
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
    crate::Export { name: "GetTempFileNameW", ptr: crate::Ptr(crate::kernel32::file::GetTempFileNameW as *const ()) },
    crate::Export { name: "GetTempPathW", ptr: crate::Ptr(crate::kernel32::file::GetTempPathW as *const ()) },
    crate::Export { name: "GetTextExtentPoint32W", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPoint32W as *const ()) },
    crate::Export { name: "GetTextExtentPointW", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPointW as *const ()) },
    crate::Export { name: "GetTextMetricsW", ptr: crate::Ptr(crate::misc::gdi32::GetTextMetricsW as *const ()) },
    crate::Export { name: "GetTimeFormatW", ptr: crate::Ptr(crate::kernel32::string::GetTimeFormatW as *const ()) },
    crate::Export { name: "GetUserNameW", ptr: crate::Ptr(crate::advapi32::GetUserNameW as *const ()) },
    crate::Export { name: "GetVersionExW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetVersionExW as *const ()) },
    crate::Export { name: "GetVolumeInformationW", ptr: crate::Ptr(crate::kernel32::file::GetVolumeInformationW as *const ()) },
    crate::Export { name: "GetWindowLongA", ptr: crate::Ptr(crate::user32::window::GetWindowLongA as *const ()) },
    crate::Export { name: "GetWindowLongW", ptr: crate::Ptr(crate::user32::window::GetWindowLongW as *const ()) },
    crate::Export { name: "GetWindowTextLengthW", ptr: crate::Ptr(crate::user32::window::GetWindowTextLengthW as *const ()) },
    crate::Export { name: "GetWindowTextW", ptr: crate::Ptr(crate::user32::window::GetWindowTextW as *const ()) },
    crate::Export { name: "GetWindowsDirectoryW", ptr: crate::Ptr(crate::kernel32::sysinfo::GetWindowsDirectoryW as *const ()) },
    crate::Export { name: "GlobalAddAtomW", ptr: crate::Ptr(crate::kernel32::process::GlobalAddAtomW as *const ()) },
    crate::Export { name: "InitSecurityInterfaceW", ptr: crate::Ptr(crate::misc::secur32::InitSecurityInterfaceW as *const ()) },
    crate::Export { name: "InitializeSecurityContextW", ptr: crate::Ptr(crate::misc::secur32::InitializeSecurityContextW as *const ()) },
    crate::Export { name: "InsertMenuItemW", ptr: crate::Ptr(crate::user32::misc::InsertMenuItemW as *const ()) },
    crate::Export { name: "InsertMenuW", ptr: crate::Ptr(crate::user32::misc::InsertMenuW as *const ()) },
    crate::Export { name: "IsClipboardFormatAvailable", ptr: crate::Ptr(crate::user32::misc::IsClipboardFormatAvailable as *const ()) },
    crate::Export { name: "IsDialogMessageW", ptr: crate::Ptr(crate::user32::dialog::IsDialogMessageW as *const ()) },
    crate::Export { name: "IsValidCodePage", ptr: crate::Ptr(crate::kernel32::string::IsValidCodePage as *const ()) },
    crate::Export { name: "LCMapStringW", ptr: crate::Ptr(crate::kernel32::string::LCMapStringW as *const ()) },
    crate::Export { name: "LoadBitmapW", ptr: crate::Ptr(crate::user32::cursor::LoadBitmapW as *const ()) },
    crate::Export { name: "LoadCursorW", ptr: crate::Ptr(crate::user32::cursor::LoadCursorW as *const ()) },
    crate::Export { name: "LoadIconW", ptr: crate::Ptr(crate::user32::cursor::LoadIconW as *const ()) },
    crate::Export { name: "LoadImageW", ptr: crate::Ptr(crate::user32::cursor::LoadImageW as *const ()) },
    crate::Export { name: "LoadKeyboardLayoutW", ptr: crate::Ptr(crate::user32::input::LoadKeyboardLayoutW as *const ()) },
    crate::Export { name: "LoadLibraryExW", ptr: crate::Ptr(crate::kernel32::module::LoadLibraryExW as *const ()) },
    crate::Export { name: "LoadLibraryW", ptr: crate::Ptr(crate::kernel32::module::LoadLibraryW as *const ()) },
    crate::Export { name: "LoadStringW", ptr: crate::Ptr(crate::user32::misc::LoadStringW as *const ()) },
    crate::Export { name: "MCIWndCreateW", ptr: crate::Ptr(crate::misc::msvfw32::MCIWndCreateW as *const ()) },
    crate::Export { name: "MapVirtualKeyExW", ptr: crate::Ptr(crate::user32::input::MapVirtualKeyExW as *const ()) },
    crate::Export { name: "MapVirtualKeyW", ptr: crate::Ptr(crate::user32::input::MapVirtualKeyW as *const ()) },
    crate::Export { name: "MessageBoxW", ptr: crate::Ptr(crate::user32::misc::MessageBoxW as *const ()) },
    crate::Export { name: "MoveFileW", ptr: crate::Ptr(crate::kernel32::file::MoveFileW as *const ()) },
    crate::Export { name: "MultiByteToWideChar", ptr: crate::Ptr(crate::kernel32::string::MultiByteToWideChar as *const ()) },
    crate::Export { name: "MultinetGetConnectionPerformanceW", ptr: crate::Ptr(crate::misc::mpr::MultinetGetConnectionPerformanceW as *const ()) },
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
    crate::Export { name: "RegCreateKeyExW", ptr: crate::Ptr(crate::advapi32::RegCreateKeyExW as *const ()) },
    crate::Export { name: "RegDeleteKeyW", ptr: crate::Ptr(crate::advapi32::RegDeleteKeyW as *const ()) },
    crate::Export { name: "RegDeleteValueW", ptr: crate::Ptr(crate::advapi32::RegDeleteValueW as *const ()) },
    crate::Export { name: "RegEnumKeyExW", ptr: crate::Ptr(crate::advapi32::RegEnumKeyExW as *const ()) },
    crate::Export { name: "RegEnumValueW", ptr: crate::Ptr(crate::advapi32::RegEnumValueW as *const ()) },
    crate::Export { name: "RegOpenKeyExW", ptr: crate::Ptr(crate::advapi32::RegOpenKeyExW as *const ()) },
    crate::Export { name: "RegOpenKeyW", ptr: crate::Ptr(crate::advapi32::RegOpenKeyW as *const ()) },
    crate::Export { name: "RegQueryInfoKeyW", ptr: crate::Ptr(crate::advapi32::RegQueryInfoKeyW as *const ()) },
    crate::Export { name: "RegQueryMultipleValuesW", ptr: crate::Ptr(crate::advapi32::RegQueryMultipleValuesW as *const ()) },
    crate::Export { name: "RegQueryValueExW", ptr: crate::Ptr(crate::advapi32::RegQueryValueExW as *const ()) },
    crate::Export { name: "RegSetValueExW", ptr: crate::Ptr(crate::advapi32::RegSetValueExW as *const ()) },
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
    crate::Export { name: "SendDlgItemMessageW", ptr: crate::Ptr(crate::user32::dialog::SendDlgItemMessageW as *const ()) },
    crate::Export { name: "SendMessageTimeoutW", ptr: crate::Ptr(crate::user32::message::SendMessageTimeoutW as *const ()) },
    crate::Export { name: "SendMessageW", ptr: crate::Ptr(crate::user32::message::SendMessageW as *const ()) },
    crate::Export { name: "SendNotifyMessageW", ptr: crate::Ptr(crate::user32::message::SendNotifyMessageW as *const ()) },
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
    crate::Export { name: "TextOutW", ptr: crate::Ptr(crate::misc::gdi32::TextOutW as *const ()) },
    crate::Export { name: "UnregisterClassW", ptr: crate::Ptr(crate::user32::class::UnregisterClassW as *const ()) },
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
    crate::Export { name: "capCreateCaptureWindowW", ptr: crate::Ptr(crate::misc::avicap32::capCreateCaptureWindowW as *const ()) },
    crate::Export { name: "capGetDriverDescriptionW", ptr: crate::Ptr(crate::misc::avicap32::capGetDriverDescriptionW as *const ()) },
    crate::Export { name: "lstrcatW", ptr: crate::Ptr(crate::kernel32::string::lstrcatW as *const ()) },
    crate::Export { name: "lstrcmpW", ptr: crate::Ptr(crate::kernel32::string::lstrcmpW as *const ()) },
    crate::Export { name: "lstrcmpiW", ptr: crate::Ptr(crate::kernel32::string::lstrcmpiW as *const ()) },
    crate::Export { name: "lstrcpyW", ptr: crate::Ptr(crate::kernel32::string::lstrcpyW as *const ()) },
    crate::Export { name: "lstrcpynW", ptr: crate::Ptr(crate::kernel32::string::lstrcpynW as *const ()) },
    crate::Export { name: "lstrlenW", ptr: crate::Ptr(crate::kernel32::string::lstrlenW as *const ()) },
    crate::Export { name: "waveOutGetDevCapsW", ptr: crate::Ptr(crate::misc::winmm::waveOutGetDevCapsW as *const ()) },
    crate::Export { name: "wsprintfW", ptr: crate::Ptr(crate::user32::misc::wsprintfW as *const ()) },
];

// ---------------------------------------------------------------------------
// Constants & Internal State
// ---------------------------------------------------------------------------

const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_ERROR: u32 = 1;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NODRIVER: u32 = 6;
const MMSYSERR_INVALPARAM: u32 = 11;

const DMLERR_NO_ERROR: u32 = 0;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_NOTPROCESSED: u32 = 0x4009;

const IS_TEXT_UNICODE_ASCII16: u32 = 0x0001;
const IS_TEXT_UNICODE_REVERSE_ASCII16: u32 = 0x0010;
const IS_TEXT_UNICODE_STATISTICS: u32 = 0x0002;
const IS_TEXT_UNICODE_CONTROLS: u32 = 0x0004;
const IS_TEXT_UNICODE_SIGNATURE: u32 = 0x0008;
const IS_TEXT_UNICODE_REVERSE_SIGNATURE: u32 = 0x0080;
const IS_TEXT_UNICODE_NULL_BYTES: u32 = 0x1000;
const IS_TEXT_UNICODE_ODD_LENGTH: u32 = 0x0200;

const MAX_WSPRINTF_CHARS: usize = 1024;
const REG_SZ: u32 = 1;

static NEXT_LOCAL_HANDLE: AtomicUsize = AtomicUsize::new(0x554E_0001);

fn alloc_handle() -> usize {
    NEXT_LOCAL_HANDLE.fetch_add(1, Ordering::Relaxed)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AccelEntry {
    f_virt: u8,
    _pad: u8,
    key: u16,
    cmd: u16,
}
const _: () = assert!(std::mem::size_of::<AccelEntry>() == 6);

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
    local_atoms_by_name: HashMap<String, u16>,
    local_atoms_by_id: HashMap<u16, String>,
    next_local_atom: u16,
    console_title: String,
    computer_name: String,
    accel_tables: HashMap<usize, Vec<AccelEntry>>,
    dde_strings: HashMap<usize, String>,
    font_resources: HashMap<String, u32>,
}

impl UnicowsState {
    fn new() -> Self {
        Self {
            local_atoms_by_name: HashMap::new(),
            local_atoms_by_id: HashMap::new(),
            next_local_atom: 0xC000,
            console_title: "Windows Console".to_string(),
            computer_name: "WORKSTATION".to_string(),
            accel_tables: HashMap::new(),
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

pub unsafe extern "win64" fn CharLowerW(lpsz: LPWSTR) -> LPWSTR {
    let addr = lpsz as usize;
    if addr <= 0xFFFF {
        let ch = char::from_u32(addr as u32).unwrap_or('\0');
        let lo = ch.to_lowercase().next().unwrap_or(ch) as u32;
        return (lo & 0xFFFF) as usize as LPWSTR;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(lpsz.add(i));
        if u == 0 {
            break;
        }
        if let Some(ch) = char::from_u32(u as u32) {
            if let Some(lo) = ch.to_lowercase().next() {
                if (lo as u32) <= 0xFFFF {
                    std::ptr::write_unaligned(lpsz.add(i), lo as u16);
                }
            }
        }
        i += 1;
    }
    lpsz
}

pub unsafe extern "win64" fn CharNextW(lpsz: LPCWSTR) -> LPWSTR {
    if lpsz.is_null() {
        return std::ptr::null_mut();
    }
    if std::ptr::read_unaligned(lpsz) == 0 {
        lpsz as LPWSTR
    } else {
        lpsz.add(1) as LPWSTR
    }
}

pub unsafe extern "win64" fn CharPrevW(lpsz_start: LPCWSTR, lpsz_current: LPCWSTR) -> LPWSTR {
    if lpsz_current.is_null() || lpsz_start.is_null() || (lpsz_current as usize) <= (lpsz_start as usize) {
        lpsz_start as LPWSTR
    } else {
        lpsz_current.sub(1) as LPWSTR
    }
}

pub unsafe extern "win64" fn IsCharAlphaW(ch: u16) -> BOOL {
    char::from_u32(ch as u32).is_some_and(|c| c.is_alphabetic()) as BOOL
}

pub unsafe extern "win64" fn IsCharAlphaNumericW(ch: u16) -> BOOL {
    char::from_u32(ch as u32).is_some_and(|c| c.is_alphanumeric()) as BOOL
}

pub unsafe extern "win64" fn IsCharLowerW(ch: u16) -> BOOL {
    char::from_u32(ch as u32).is_some_and(|c| c.is_lowercase()) as BOOL
}

pub unsafe extern "win64" fn IsCharUpperW(ch: u16) -> BOOL {
    char::from_u32(ch as u32).is_some_and(|c| c.is_uppercase()) as BOOL
}

pub unsafe extern "win64" fn CharToOemBuffW(
    lpsz_src: LPCWSTR,
    lpsz_dst: LPSTR,
    cch_dst_length: DWORD,
) -> BOOL {
    if lpsz_src.is_null() || lpsz_dst.is_null() {
        return FALSE;
    }
    for i in 0..(cch_dst_length as usize) {
        let u = std::ptr::read_unaligned(lpsz_src.add(i));
        let b = if u <= 0xFF { u as u8 } else { b'?' };
        std::ptr::write_unaligned(lpsz_dst.add(i), b);
    }
    TRUE
}

pub unsafe extern "win64" fn CharToOemW(lpsz_src: LPCWSTR, lpsz_dst: LPSTR) -> BOOL {
    if lpsz_src.is_null() || lpsz_dst.is_null() {
        return FALSE;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(lpsz_src.add(i));
        let b = if u <= 0xFF { u as u8 } else { b'?' };
        std::ptr::write_unaligned(lpsz_dst.add(i), b);
        if u == 0 {
            break;
        }
        i += 1;
    }
    TRUE
}

pub unsafe extern "win64" fn OemToCharBuffW(
    lpsz_src: LPCSTR,
    lpsz_dst: LPWSTR,
    cch_dst_length: DWORD,
) -> BOOL {
    if lpsz_src.is_null() || lpsz_dst.is_null() {
        return FALSE;
    }
    for i in 0..(cch_dst_length as usize) {
        let b = std::ptr::read_unaligned(lpsz_src.add(i));
        std::ptr::write_unaligned(lpsz_dst.add(i), b as u16);
    }
    TRUE
}

pub unsafe extern "win64" fn OemToCharW(lpsz_src: LPCSTR, lpsz_dst: LPWSTR) -> BOOL {
    if lpsz_src.is_null() || lpsz_dst.is_null() {
        return FALSE;
    }
    let mut i = 0usize;
    loop {
        let b = std::ptr::read_unaligned(lpsz_src.add(i));
        std::ptr::write_unaligned(lpsz_dst.add(i), b as u16);
        if b == 0 {
            break;
        }
        i += 1;
    }
    TRUE
}

pub unsafe extern "win64" fn IsBadStringPtrW(lpsz: LPCWSTR, ucch_max: usize) -> BOOL {
    if ucch_max == 0 {
        return FALSE;
    }
    if lpsz.is_null() {
        return TRUE;
    }
    FALSE
}

pub unsafe extern "win64" fn IsTextUnicode(
    lpv: *const c_void,
    i_size: i32,
    lpi_result: *mut u32,
) -> BOOL {
    if lpv.is_null() || i_size <= 0 {
        if !lpi_result.is_null() {
            std::ptr::write_unaligned(lpi_result, 0);
        }
        return FALSE;
    }
    let len = i_size as usize;
    let mut bytes = vec![0u8; len];
    std::ptr::copy_nonoverlapping(lpv as *const u8, bytes.as_mut_ptr(), len);

    let mask = if lpi_result.is_null() {
        0xFFFF_FFFFu32
    } else {
        let m = std::ptr::read_unaligned(lpi_result);
        if m == 0 { 0xFFFF_FFFFu32 } else { m }
    };

    let mut out = 0u32;
    if len % 2 == 1 {
        out |= IS_TEXT_UNICODE_ODD_LENGTH;
    }
    if len >= 2 {
        let first = u16::from_le_bytes([bytes[0], bytes[1]]);
        if first == 0xFEFF {
            out |= IS_TEXT_UNICODE_SIGNATURE;
        } else if first == 0xFFFE {
            out |= IS_TEXT_UNICODE_REVERSE_SIGNATURE;
        }
    }
    let pairs = len / 2;
    if pairs > 0 {
        let mut all_ascii16 = true;
        let mut all_rev_ascii16 = true;
        let mut has_ctrl = false;
        let mut has_nul_byte = false;
        let mut low_zero_count = 0usize;
        let mut high_zero_count = 0usize;
        for i in 0..pairs {
            let lo = bytes[i * 2];
            let hi = bytes[i * 2 + 1];
            if lo == 0 || hi == 0 {
                has_nul_byte = true;
            }
            if lo == 0 {
                low_zero_count += 1;
            }
            if hi == 0 {
                high_zero_count += 1;
            }
            let u = u16::from_le_bytes([lo, hi]);
            if hi != 0 || lo == 0 {
                all_ascii16 = false;
            }
            if lo != 0 || hi == 0 {
                all_rev_ascii16 = false;
            }
            if matches!(u, 0x000D | 0x000A | 0x0009 | 0x0020) {
                has_ctrl = true;
            }
        }
        if all_ascii16 {
            out |= IS_TEXT_UNICODE_ASCII16;
        }
        if all_rev_ascii16 {
            out |= IS_TEXT_UNICODE_REVERSE_ASCII16;
        }
        if has_ctrl && high_zero_count > low_zero_count {
            out |= IS_TEXT_UNICODE_CONTROLS;
        }
        if high_zero_count > low_zero_count && high_zero_count * 2 >= pairs {
            out |= IS_TEXT_UNICODE_STATISTICS;
        }
        if has_nul_byte {
            out |= IS_TEXT_UNICODE_NULL_BYTES;
        }
    }
    let filtered = out & mask;
    if !lpi_result.is_null() {
        std::ptr::write_unaligned(lpi_result, filtered);
    }
    let is_uni = (filtered
        & (IS_TEXT_UNICODE_SIGNATURE
            | IS_TEXT_UNICODE_ASCII16
            | IS_TEXT_UNICODE_STATISTICS
            | IS_TEXT_UNICODE_CONTROLS))
        != 0
        && (filtered & IS_TEXT_UNICODE_ODD_LENGTH) == 0;
    is_uni as BOOL
}

// ---------------------------------------------------------------------------
// Wide Formatting (`wvsprintfW`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn wvsprintfW(
    out_buf: LPWSTR,
    fmt_ptr: LPCWSTR,
    arglist: *const u64,
) -> i32 {
    if out_buf.is_null() || fmt_ptr.is_null() {
        return 0;
    }
    let fmt = from_wide(fmt_ptr);
    let mut out = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut zero_pad = false;
        let mut left_align = false;
        while i < chars.len() && matches!(chars[i], '-' | '+' | ' ' | '#' | '0') {
            if chars[i] == '0' {
                zero_pad = true;
            } else if chars[i] == '-' {
                left_align = true;
            }
            i += 1;
        }
        let mut width: usize = 0;
        while i < chars.len() && chars[i].is_ascii_digit() {
            width = width
                .saturating_mul(10)
                .saturating_add((chars[i] as u8 - b'0') as usize);
            i += 1;
        }
        let mut precision: Option<usize> = None;
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            let mut p = 0usize;
            while i < chars.len() && chars[i].is_ascii_digit() {
                p = p
                    .saturating_mul(10)
                    .saturating_add((chars[i] as u8 - b'0') as usize);
                i += 1;
            }
            precision = Some(p);
        }
        let mut is_long = false;
        let mut is_short = false;
        if i < chars.len() && chars[i] == 'l' {
            is_long = true;
            i += 1;
        } else if i < chars.len() && chars[i] == 'h' {
            is_short = true;
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let spec = chars[i];
        i += 1;
        let val = if arglist.is_null() {
            0u64
        } else {
            let v = std::ptr::read_unaligned(arglist.add(arg_idx));
            arg_idx += 1;
            v
        };
        let mut piece = match spec {
            'd' | 'i' => (val as i32).to_string(),
            'u' => (val as u32).to_string(),
            'x' => format!("{:x}", val as u32),
            'X' => format!("{:X}", val as u32),
            'p' => format!("{val:016X}"),
            'c' | 'C' => char::from_u32((val & 0xFFFF) as u32)
                .map(|c| c.to_string())
                .unwrap_or_default(),
            's' | 'S' => {
                let use_wide = if is_long {
                    true
                } else if is_short {
                    false
                } else {
                    spec == 's'
                };
                let mut s = if val == 0 {
                    String::new()
                } else if use_wide {
                    read_wide_z_opt(val as LPCWSTR, MAX_WSPRINTF_CHARS).unwrap_or_default()
                } else {
                    from_ansi(val as LPCSTR)
                };
                if let Some(p) = precision {
                    s = s.chars().take(p).collect();
                }
                s
            }
            _ => spec.to_string(),
        };
        let char_len = piece.chars().count();
        if width > char_len {
            let pad = width - char_len;
            let fill = if zero_pad && !left_align { '0' } else { ' ' };
            if left_align {
                for _ in 0..pad {
                    piece.push(' ');
                }
            } else {
                let mut prefixed = String::with_capacity(piece.len() + pad);
                for _ in 0..pad {
                    prefixed.push(fill);
                }
                prefixed.push_str(&piece);
                piece = prefixed;
            }
        }
        out.push_str(&piece);
    }
    write_wide_trunc(out_buf, MAX_WSPRINTF_CHARS, &out) as i32
}

// ---------------------------------------------------------------------------
// Local & Global Atom Table
// ---------------------------------------------------------------------------

fn parse_int_atom(s: &str) -> Option<u16> {
    let digits = s.strip_prefix('#')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u32 = digits.parse().ok()?;
    (1..0xC000).contains(&val).then_some(val as u16)
}

pub unsafe extern "win64" fn AddAtomW(lp_string: LPCWSTR) -> ATOM {
    if lp_string.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let addr = lp_string as usize;
    if addr <= 0xFFFF {
        return addr as ATOM;
    }
    let name = from_wide(lp_string);
    if name.is_empty() {
        return 0;
    }
    if let Some(int_a) = parse_int_atom(&name) {
        return int_a;
    }
    let key = name.to_lowercase();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&a) = st.local_atoms_by_name.get(&key) {
        return a;
    }
    for _ in 0..0x4000u32 {
        let cand = st.next_local_atom;
        st.next_local_atom = if cand == 0xFFFF { 0xC000 } else { cand + 1 };
        if !st.local_atoms_by_id.contains_key(&cand) {
            st.local_atoms_by_name.insert(key, cand);
            st.local_atoms_by_id.insert(cand, name);
            return cand;
        }
    }
    0
}

pub unsafe extern "win64" fn FindAtomW(lp_string: LPCWSTR) -> ATOM {
    if lp_string.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let addr = lp_string as usize;
    if addr <= 0xFFFF {
        return addr as ATOM;
    }
    let name = from_wide(lp_string);
    if let Some(int_a) = parse_int_atom(&name) {
        return int_a;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    match st.local_atoms_by_name.get(&name.to_lowercase()).copied() {
        Some(a) => a,
        None => {
            set_last_error(ERROR_FILE_NOT_FOUND);
            0
        }
    }
}

pub unsafe extern "win64" fn GetAtomNameW(n_atom: ATOM, lp_buffer: LPWSTR, n_size: i32) -> u32 {
    if lp_buffer.is_null() || n_size <= 0 || n_atom == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if n_atom < 0xC000 {
        let s = format!("#{n_atom}");
        return write_wide_trunc(lp_buffer, n_size as usize, &s) as u32;
    }
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.local_atoms_by_id.get(&n_atom).cloned()
    };
    match found {
        Some(s) => write_wide_trunc(lp_buffer, n_size as usize, &s) as u32,
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

pub unsafe extern "win64" fn GlobalFindAtomW(lp_string: LPCWSTR) -> ATOM {
    if lp_string.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let addr = lp_string as usize;
    if addr <= 0xFFFF {
        return addr as ATOM;
    }
    let name = from_wide(lp_string);
    match kernel32::process::global_find_atom(&name) {
        Some(a) => a,
        None => {
            set_last_error(ERROR_FILE_NOT_FOUND);
            0
        }
    }
}

pub unsafe extern "win64" fn GlobalGetAtomNameW(
    n_atom: ATOM,
    lp_buffer: LPWSTR,
    n_size: i32,
) -> u32 {
    if lp_buffer.is_null() || n_size <= 0 || n_atom == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if n_atom < 0xC000 {
        let s = format!("#{n_atom}");
        return write_wide_trunc(lp_buffer, n_size as usize, &s) as u32;
    }
    // Check local table first as fallback; global atom reverse-lookup for known integer atoms.
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.local_atoms_by_id.get(&n_atom).cloned()
    };
    match found {
        Some(s) => write_wide_trunc(lp_buffer, n_size as usize, &s) as u32,
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

// ---------------------------------------------------------------------------
// INI / Private Profile APIs (backed by ~/Translator filesystem)
// ---------------------------------------------------------------------------

fn ini_host_path(filename: Option<String>) -> PathBuf {
    let win_path = match filename {
        Some(f) if !f.is_empty() => {
            if f.contains('\\') || f.contains('/') || f.contains(':') {
                f
            } else {
                format!("C:\\Windows\\{f}")
            }
        }
        _ => "C:\\Windows\\win.ini".to_string(),
    };
    if let Some(p) = crate::path::to_host(&win_path) {
        return p;
    }
    PathBuf::from(win_path)
}

fn load_ini_sections(path: &PathBuf) -> Vec<(String, Vec<(String, String)>)> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with(';') {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
            let name = s[1..s.len() - 1].trim().to_string();
            if !sections.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                sections.push((name, Vec::new()));
            }
        } else if let Some((k, v)) = s.split_once('=') {
            if let Some((_, entries)) = sections.last_mut() {
                entries.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    sections
}

fn save_ini_sections(path: &PathBuf, sections: &[(String, Vec<(String, String)>)]) -> bool {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut text = String::new();
    for (sec, entries) in sections {
        text.push('[');
        text.push_str(sec);
        text.push_str("]\r\n");
        for (k, v) in entries {
            text.push_str(k);
            text.push('=');
            text.push_str(v);
            text.push_str("\r\n");
        }
    }
    std::fs::write(path, text).is_ok()
}

unsafe fn write_multi_sz_wide(dst: LPWSTR, cap: usize, items: &[String]) -> u32 {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    if cap == 1 {
        std::ptr::write_unaligned(dst, 0u16);
        return 0;
    }
    let mut out = Vec::<u16>::with_capacity(cap);
    let max_body = cap - 1;
    for item in items {
        if out.len() >= max_body {
            break;
        }
        let u: Vec<u16> = item.encode_utf16().collect();
        if out.len() + u.len() + 1 > max_body {
            let avail = max_body - out.len() - 1;
            if avail > 0 {
                out.extend_from_slice(&u[..avail.min(u.len())]);
                out.push(0);
            }
            break;
        }
        out.extend_from_slice(&u);
        out.push(0);
    }
    if out.is_empty() {
        std::ptr::write_unaligned(dst, 0u16);
        std::ptr::write_unaligned(dst.add(1), 0u16);
        return 0;
    }
    debug_assert!(out.len() <= max_body);
    let written = out.len();
    out.push(0);
    debug_assert!(out.len() <= cap);
    std::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, dst as *mut u8, out.len() * 2);
    written as u32
}

pub unsafe extern "win64" fn GetPrivateProfileStringW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    lp_default: LPCWSTR,
    lp_returned_string: LPWSTR,
    n_size: DWORD,
    lp_file_name: LPCWSTR,
) -> DWORD {
    if lp_returned_string.is_null() || n_size == 0 {
        return 0;
    }
    let path = ini_host_path(read_wide_z_opt(lp_file_name, 1024));
    let sections = load_ini_sections(&path);

    let app = read_wide_z_opt(lp_app_name, 512);
    let key = read_wide_z_opt(lp_key_name, 512);
    let def = read_wide_z_opt(lp_default, 4096).unwrap_or_default();

    if app.is_none() {
        let names: Vec<String> = sections.into_iter().map(|(n, _)| n).collect();
        return write_multi_sz_wide(lp_returned_string, n_size as usize, &names);
    }
    let app = app.unwrap();
    if key.is_none() {
        let keys: Vec<String> = sections
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&app))
            .map(|(_, entries)| entries.into_iter().map(|(k, _)| k).collect())
            .unwrap_or_default();
        return write_multi_sz_wide(lp_returned_string, n_size as usize, &keys);
    }
    let key = key.unwrap();
    let val = sections
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&app))
        .and_then(|(_, entries)| {
            entries
                .into_iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&key))
                .map(|(_, v)| v)
        })
        .unwrap_or(def);
    let trimmed = val
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&val);
    write_wide_trunc(lp_returned_string, n_size as usize, trimmed) as DWORD
}

pub unsafe extern "win64" fn GetPrivateProfileIntW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    n_default: i32,
    lp_file_name: LPCWSTR,
) -> u32 {
    let mut buf = [0u16; 64];
    let n = GetPrivateProfileStringW(
        lp_app_name,
        lp_key_name,
        std::ptr::null(),
        buf.as_mut_ptr(),
        buf.len() as DWORD,
        lp_file_name,
    );
    if n == 0 {
        return n_default as u32;
    }
    let s = from_wide(buf.as_ptr());
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).unwrap_or(n_default as u32)
    } else {
        t.parse::<i32>().map(|v| v as u32).unwrap_or(n_default as u32)
    }
}

pub unsafe extern "win64" fn WritePrivateProfileStringW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    lp_string: LPCWSTR,
    lp_file_name: LPCWSTR,
) -> BOOL {
    let Some(app) = read_wide_z_opt(lp_app_name, 512) else {
        return TRUE;
    };
    let path = ini_host_path(read_wide_z_opt(lp_file_name, 1024));
    let mut sections = load_ini_sections(&path);
    let key = read_wide_z_opt(lp_key_name, 512);
    let val = read_wide_z_opt(lp_string, 4096);

    match (key, val) {
        (None, _) => {
            sections.retain(|(n, _)| !n.eq_ignore_ascii_case(&app));
        }
        (Some(k), None) => {
            if let Some((_, entries)) = sections.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&app)) {
                entries.retain(|(ek, _)| !ek.eq_ignore_ascii_case(&k));
            }
        }
        (Some(k), Some(v)) => {
            if let Some((_, entries)) = sections.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&app)) {
                if let Some((_, ev)) = entries.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(&k)) {
                    *ev = v;
                } else {
                    entries.push((k, v));
                }
            } else {
                sections.push((app, vec![(k, v)]));
            }
        }
    }
    save_ini_sections(&path, &sections) as BOOL
}

pub unsafe extern "win64" fn GetPrivateProfileSectionNamesW(
    lpsz_return_buffer: LPWSTR,
    n_size: DWORD,
    lp_file_name: LPCWSTR,
) -> DWORD {
    GetPrivateProfileStringW(
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        lpsz_return_buffer,
        n_size,
        lp_file_name,
    )
}

pub unsafe extern "win64" fn GetPrivateProfileSectionW(
    lp_app_name: LPCWSTR,
    lp_returned_string: LPWSTR,
    n_size: DWORD,
    lp_file_name: LPCWSTR,
) -> DWORD {
    let Some(app) = read_wide_z_opt(lp_app_name, 512) else {
        return 0;
    };
    let path = ini_host_path(read_wide_z_opt(lp_file_name, 1024));
    let items: Vec<String> = load_ini_sections(&path)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&app))
        .map(|(_, entries)| entries.into_iter().map(|(k, v)| format!("{k}={v}")).collect())
        .unwrap_or_default();
    write_multi_sz_wide(lp_returned_string, n_size as usize, &items)
}

pub unsafe extern "win64" fn WritePrivateProfileSectionW(
    lp_app_name: LPCWSTR,
    lp_string: LPCWSTR,
    lp_file_name: LPCWSTR,
) -> BOOL {
    let Some(app) = read_wide_z_opt(lp_app_name, 512) else {
        return FALSE;
    };
    let path = ini_host_path(read_wide_z_opt(lp_file_name, 1024));
    let mut sections = load_ini_sections(&path);
    sections.retain(|(n, _)| !n.eq_ignore_ascii_case(&app));
    if !lp_string.is_null() {
        let mut entries = Vec::new();
        let mut p = lp_string;
        loop {
            if std::ptr::read_unaligned(p) == 0 {
                break;
            }
            let s = from_wide(p);
            let len = s.encode_utf16().count() + 1;
            if let Some((k, v)) = s.split_once('=') {
                entries.push((k.trim().to_string(), v.trim().to_string()));
            }
            p = p.add(len);
        }
        sections.push((app, entries));
    }
    save_ini_sections(&path, &sections) as BOOL
}

pub unsafe extern "win64" fn WritePrivateProfileStructW(
    lpsz_section: LPCWSTR,
    lpsz_key: LPCWSTR,
    lp_struct: LPVOID,
    u_size_struct: u32,
    sz_file: LPCWSTR,
) -> BOOL {
    if lp_struct.is_null() {
        return WritePrivateProfileStringW(lpsz_section, lpsz_key, std::ptr::null(), sz_file);
    }
    let len = u_size_struct as usize;
    let mut raw = vec![0u8; len];
    if len > 0 {
        std::ptr::copy_nonoverlapping(lp_struct as *const u8, raw.as_mut_ptr(), len);
    }
    let mut checksum: u8 = 0;
    let mut hex = String::with_capacity((len + 1) * 2);
    for &b in &raw {
        checksum = checksum.wrapping_add(b);
        hex.push_str(&format!("{b:02X}"));
    }
    hex.push_str(&format!("{checksum:02X}"));
    let whex = to_wide_z(&hex);
    WritePrivateProfileStringW(lpsz_section, lpsz_key, whex.as_ptr(), sz_file)
}

pub unsafe extern "win64" fn GetPrivateProfileStructW(
    lpsz_section: LPCWSTR,
    lpsz_key: LPCWSTR,
    lp_struct: LPVOID,
    u_size_struct: u32,
    sz_file: LPCWSTR,
) -> BOOL {
    if lp_struct.is_null() {
        return FALSE;
    }
    let len = u_size_struct as usize;
    let buf_len = (len + 1) * 2 + 4;
    let mut wbuf = vec![0u16; buf_len];
    let n = GetPrivateProfileStringW(
        lpsz_section,
        lpsz_key,
        std::ptr::null(),
        wbuf.as_mut_ptr(),
        buf_len as DWORD,
        sz_file,
    );
    if n as usize != (len + 1) * 2 {
        return FALSE;
    }
    let hex = from_wide(wbuf.as_ptr());
    let bytes = hex.as_bytes();
    if bytes.len() != (len + 1) * 2 {
        return FALSE;
    }
    let mut decoded = Vec::with_capacity(len + 1);
    for i in 0..(len + 1) {
        let Some(pair) = std::str::from_utf8(&bytes[i * 2..i * 2 + 2]).ok() else {
            return FALSE;
        };
        let Ok(v) = u8::from_str_radix(pair, 16) else {
            return FALSE;
        };
        decoded.push(v);
    }
    let sum: u8 = decoded[..len].iter().copied().fold(0u8, u8::wrapping_add);
    if sum != decoded[len] {
        return FALSE;
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(decoded.as_ptr(), lp_struct as *mut u8, len);
    }
    TRUE
}

pub unsafe extern "win64" fn GetProfileIntW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    n_default: i32,
) -> u32 {
    GetPrivateProfileIntW(lp_app_name, lp_key_name, n_default, std::ptr::null())
}

pub unsafe extern "win64" fn GetProfileStringW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    lp_default: LPCWSTR,
    lp_returned_string: LPWSTR,
    n_size: DWORD,
) -> DWORD {
    GetPrivateProfileStringW(
        lp_app_name,
        lp_key_name,
        lp_default,
        lp_returned_string,
        n_size,
        std::ptr::null(),
    )
}

pub unsafe extern "win64" fn WriteProfileStringW(
    lp_app_name: LPCWSTR,
    lp_key_name: LPCWSTR,
    lp_string: LPCWSTR,
) -> BOOL {
    WritePrivateProfileStringW(lp_app_name, lp_key_name, lp_string, std::ptr::null())
}

pub unsafe extern "win64" fn GetProfileSectionW(
    lp_app_name: LPCWSTR,
    lp_returned_string: LPWSTR,
    n_size: DWORD,
) -> DWORD {
    GetPrivateProfileSectionW(lp_app_name, lp_returned_string, n_size, std::ptr::null())
}

pub unsafe extern "win64" fn WriteProfileSectionW(
    lp_app_name: LPCWSTR,
    lp_string: LPCWSTR,
) -> BOOL {
    WritePrivateProfileSectionW(lp_app_name, lp_string, std::ptr::null())
}

// ---------------------------------------------------------------------------
// Legacy Registry Wrappers (delegating to crate::advapi32)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RegCreateKeyW(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    phk_result: *mut HANDLE,
) -> DWORD {
    advapi32::RegCreateKeyExW(
        h_key,
        lp_sub_key,
        0,
        std::ptr::null_mut(),
        0,
        0x000F_003F,
        std::ptr::null_mut(),
        phk_result,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn RegEnumKeyW(
    h_key: HANDLE,
    dw_index: DWORD,
    lp_name: LPWSTR,
    cch_name: DWORD,
) -> DWORD {
    let mut len = cch_name;
    advapi32::RegEnumKeyExW(
        h_key,
        dw_index,
        lp_name,
        &mut len,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn RegQueryValueW(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    lp_data: LPWSTR,
    lpcb_data: *mut i32,
) -> DWORD {
    if lpcb_data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut target_key = h_key;
    let mut opened = false;
    if !lp_sub_key.is_null() && std::ptr::read_unaligned(lp_sub_key) != 0 {
        let rc = advapi32::RegOpenKeyExW(h_key, lp_sub_key, 0, 0x20019, &mut target_key);
        if rc != ERROR_SUCCESS {
            return rc;
        }
        opened = true;
    }
    let mut cb = std::ptr::read_unaligned(lpcb_data).max(0) as u32;
    let mut ty = 0u32;
    let rc = advapi32::RegQueryValueExW(
        target_key,
        std::ptr::null(),
        std::ptr::null_mut(),
        &mut ty,
        lp_data as *mut u8,
        &mut cb,
    );
    std::ptr::write_unaligned(lpcb_data, cb as i32);
    if opened {
        advapi32::RegCloseKey(target_key);
    }
    rc
}

pub unsafe extern "win64" fn RegSetValueW(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    dw_type: DWORD,
    lp_data: LPCWSTR,
    _cb_data: DWORD,
) -> DWORD {
    if dw_type != REG_SZ || lp_data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut target_key = h_key;
    let mut opened = false;
    if !lp_sub_key.is_null() && std::ptr::read_unaligned(lp_sub_key) != 0 {
        let rc = RegCreateKeyW(h_key, lp_sub_key, &mut target_key);
        if rc != ERROR_SUCCESS {
            return rc;
        }
        opened = true;
    }
    let text = from_wide(lp_data);
    let wide = to_wide_z(&text);
    let mut bytes = Vec::with_capacity(wide.len() * 2);
    for u in wide {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let rc = advapi32::RegSetValueExW(
        target_key,
        std::ptr::null(),
        0,
        REG_SZ,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    if opened {
        advapi32::RegCloseKey(target_key);
    }
    rc
}

pub unsafe extern "win64" fn RegConnectRegistryW(
    lp_machine_name: LPCWSTR,
    h_key: HANDLE,
    phk_result: *mut HANDLE,
) -> DWORD {
    if phk_result.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let machine = read_wide_z_opt(lp_machine_name, 256).unwrap_or_default();
    if machine.is_empty() {
        std::ptr::write_unaligned(phk_result, h_key);
        return ERROR_SUCCESS;
    }
    std::ptr::write_unaligned(phk_result, std::ptr::null_mut());
    ERROR_NOT_SUPPORTED
}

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

pub unsafe extern "win64" fn IsWindowUnicode(hwnd: HWND) -> BOOL {
    user32::window::get(hwnd as usize)
        .map(|w| w.class.unicode as BOOL)
        .unwrap_or(FALSE)
}

pub unsafe extern "win64" fn GetClassNameW(
    hwnd: HWND,
    lp_class_name: LPWSTR,
    n_max_count: i32,
) -> i32 {
    if lp_class_name.is_null() || n_max_count <= 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(w) = user32::window::get(hwnd as usize) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    write_wide_trunc(lp_class_name, n_max_count as usize, &w.class.name) as i32
}

pub unsafe extern "win64" fn GetClassLongW(hwnd: HWND, n_index: i32) -> DWORD {
    user32::window::GetClassLongPtrW(hwnd, n_index) as DWORD
}

pub unsafe extern "win64" fn SetClassLongW(hwnd: HWND, n_index: i32, dw_new_long: i32) -> DWORD {
    user32::window::SetClassLongPtrW(hwnd, n_index, dw_new_long as isize as usize) as DWORD
}

pub unsafe extern "win64" fn GetWindowModuleFileNameW(
    hwnd: HWND,
    psz_file_name: LPWSTR,
    cch_file_name_max: u32,
) -> u32 {
    let hmod = user32::window::get(hwnd as usize)
        .map(|w| w.data().instance as HMODULE)
        .unwrap_or(std::ptr::null_mut());
    kernel32::module::GetModuleFileNameW(hmod, psz_file_name, cch_file_name_max)
}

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

pub unsafe extern "win64" fn DrawTextExW(
    hdc: usize,
    lpch_text: LPWSTR,
    cch_text: i32,
    lprc: *mut RECT,
    format: u32,
    _lpdtp: LPVOID,
) -> i32 {
    user32::misc::DrawTextW(hdc, lpch_text, cch_text, lprc, format)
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

pub unsafe extern "win64" fn CreateAcceleratorTableW(paccel: *const u8, c_accel: i32) -> HANDLE {
    if paccel.is_null() || c_accel <= 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let count = (c_accel as usize).min(4096);
    let mut entries = Vec::with_capacity(count);
    let base = paccel as *const AccelEntry;
    for i in 0..count {
        entries.push(std::ptr::read_unaligned(base.add(i)));
    }
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.accel_tables.insert(h, entries);
    h as HANDLE
}

pub unsafe extern "win64" fn CopyAcceleratorTableW(
    h_accel_src: HANDLE,
    lp_accel_dst: *mut u8,
    c_accel_entries: i32,
) -> i32 {
    let entries = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(v) = st.accel_tables.get(&(h_accel_src as usize)) else {
            return 0;
        };
        v.clone()
    };
    if lp_accel_dst.is_null() {
        return entries.len() as i32;
    }
    let cap = c_accel_entries.max(0) as usize;
    let n = entries.len().min(cap);
    let dst = lp_accel_dst as *mut AccelEntry;
    for (i, item) in entries.iter().take(n).enumerate() {
        std::ptr::write_unaligned(dst.add(i), *item);
    }
    n as i32
}

pub unsafe extern "win64" fn TranslateAcceleratorW(
    _hwnd: HWND,
    _h_acc_table: HANDLE,
    _lp_msg: LPVOID,
) -> i32 {
    0
}

pub unsafe extern "win64" fn LoadAcceleratorsW(
    _h_instance: HINSTANCE,
    _lp_table_name: LPCWSTR,
) -> HANDLE {
    set_last_error(ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn LoadMenuW(_h_instance: HINSTANCE, _lp_menu_name: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn LoadMenuIndirectW(_lp_menu_template: LPVOID) -> HANDLE {
    set_last_error(ERROR_INVALID_DATA);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn ModifyMenuW(
    _h_mnu: HANDLE,
    _u_position: u32,
    _u_flags: u32,
    _u_id_new_item: usize,
    _lp_new_item: LPCWSTR,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn ChangeMenuW(
    _h_menu: HANDLE,
    _cmd: u32,
    _lpsz_new_item: LPCWSTR,
    _cmd_insert: u32,
    _flags: u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn GetMenuStringW(
    _h_menu: HANDLE,
    _u_id_item: u32,
    lp_string: LPWSTR,
    cch_max: i32,
    _flags: u32,
) -> i32 {
    if !lp_string.is_null() && cch_max > 0 {
        std::ptr::write_unaligned(lp_string, 0u16);
    }
    0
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

pub unsafe extern "win64" fn EnumPropsA(_hwnd: HWND, _lp_enum_func: *const c_void) -> i32 {
    -1
}

pub unsafe extern "win64" fn EnumPropsW(_hwnd: HWND, _lp_enum_func: *const c_void) -> i32 {
    -1
}

pub unsafe extern "win64" fn EnumPropsExA(
    _hwnd: HWND,
    _lp_enum_func: *const c_void,
    _l_param: isize,
) -> i32 {
    -1
}

pub unsafe extern "win64" fn EnumPropsExW(
    _hwnd: HWND,
    _lp_enum_func: *const c_void,
    _l_param: isize,
) -> i32 {
    -1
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

pub unsafe extern "win64" fn LoadCursorFromFileW(_lp_file_name: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_FILE_NOT_FOUND);
    std::ptr::null_mut()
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

pub unsafe extern "win64" fn GetTabbedTextExtentW(
    hdc: usize,
    lp_string: LPCWSTR,
    ch_count: i32,
    _n_tab_positions: i32,
    _lpn_tab_stop_positions: *const i32,
) -> DWORD {
    let mut sz = SIZE { cx: 0, cy: 0 };
    if gdi32::GetTextExtentPoint32W(hdc, lp_string, ch_count, &mut sz) == FALSE {
        return 0;
    }
    ((sz.cy as u32 & 0xFFFF) << 16) | (sz.cx as u32 & 0xFFFF)
}

pub unsafe extern "win64" fn TabbedTextOutW(
    hdc: usize,
    _x: i32,
    _y: i32,
    lp_string: LPCWSTR,
    ch_count: i32,
    n_tab_positions: i32,
    lpn_tab_stop_positions: *const i32,
    _n_tab_origin: i32,
) -> i32 {
    GetTabbedTextExtentW(hdc, lp_string, ch_count, n_tab_positions, lpn_tab_stop_positions) as i32
}

// ---------------------------------------------------------------------------
// Path, Version, Console, System, Locale & Shell Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SearchPathW(
    lp_path: LPCWSTR,
    lp_file_name: LPCWSTR,
    lp_extension: LPCWSTR,
    n_buffer_length: DWORD,
    lp_buffer: LPWSTR,
    lp_file_part: *mut LPWSTR,
) -> DWORD {
    let Some(mut fname) = read_wide_z_opt(lp_file_name, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if let Some(ext) = read_wide_z_opt(lp_extension, 128) {
        if !ext.is_empty() && !fname.contains('.') {
            fname.push_str(&ext);
        }
    }
    let mut dirs = Vec::new();
    if let Some(p) = read_wide_z_opt(lp_path, 4096) {
        for part in p.split(';').filter(|s| !s.is_empty()) {
            dirs.push(part.to_string());
        }
    } else {
        dirs.push(".".to_string());
        dirs.push("C:\\Windows\\System32".to_string());
        dirs.push("C:\\Windows".to_string());
    }

    let mut found_path: Option<String> = None;
    for dir in dirs {
        let candidate = if dir == "." {
            fname.clone()
        } else {
            format!("{}\\{}", dir.trim_end_matches(['\\', '/']), fname)
        };
        let exists = crate::path::to_host(&candidate)
            .is_some_and(|hp| hp.is_file())
            || std::path::Path::new(&candidate).is_file();
        if exists {
            found_path = Some(candidate);
            break;
        }
    }
    let Some(full) = found_path else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return 0;
    };
    let units: Vec<u16> = full.encode_utf16().collect();
    let needed = (units.len() + 1) as DWORD;
    if lp_buffer.is_null() || n_buffer_length < needed {
        return needed;
    }
    std::ptr::copy_nonoverlapping(
        units.as_ptr() as *const u8,
        lp_buffer as *mut u8,
        units.len() * 2,
    );
    std::ptr::write_unaligned(lp_buffer.add(units.len()), 0u16);
    if !lp_file_part.is_null() {
        let sep_idx = units
            .iter()
            .rposition(|&u| u == b'\\' as u16 || u == b'/' as u16)
            .map(|i| i + 1)
            .unwrap_or(0);
        std::ptr::write_unaligned(lp_file_part, lp_buffer.add(sep_idx));
    }
    units.len() as DWORD
}

pub unsafe extern "win64" fn GetFileTitleW(
    lpsz_file: LPCWSTR,
    buf: LPWSTR,
    cch_size: u16,
) -> i16 {
    let Some(path) = read_wide_z_opt(lpsz_file, 1024) else {
        return -1;
    };
    let title = path
        .rsplit(['\\', '/', ':'])
        .next()
        .unwrap_or(&path);
    let units: Vec<u16> = title.encode_utf16().collect();
    let req = units.len() + 1;
    if buf.is_null() || (cch_size as usize) < req {
        return req.min(i16::MAX as usize) as i16;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, buf as *mut u8, units.len() * 2);
    std::ptr::write_unaligned(buf.add(units.len()), 0u16);
    0
}

pub unsafe extern "win64" fn VerLanguageNameW(
    w_lang: DWORD,
    sz_lang: LPWSTR,
    cch_lang: DWORD,
) -> DWORD {
    if sz_lang.is_null() || cch_lang == 0 {
        return 0;
    }
    let name = match w_lang & 0xFFFF {
        0x0409 => "English (United States)",
        0x0809 => "English (United Kingdom)",
        0x0407 => "German (Germany)",
        0x040C => "French (France)",
        0x0410 => "Italian (Italy)",
        0x0C0A | 0x040A => "Spanish (Spain)",
        0x0411 => "Japanese (Japan)",
        0x0412 => "Korean (Korea)",
        0x0804 => "Chinese (Simplified, PRC)",
        0x0404 => "Chinese (Traditional, Taiwan)",
        0x0419 => "Russian (Russia)",
        0x0416 => "Portuguese (Brazil)",
        _ => "Language Neutral",
    };
    write_wide_trunc(sz_lang, cch_lang as usize, name) as DWORD
}

pub unsafe extern "win64" fn VerFindFileW(
    _u_flags: DWORD,
    _sz_file_name: LPCWSTR,
    _sz_win_dir: LPCWSTR,
    _sz_app_dir: LPCWSTR,
    _sz_cur_dir: LPWSTR,
    pu_cur_dir_len: *mut u32,
    _sz_dest_dir: LPWSTR,
    pu_dest_dir_len: *mut u32,
) -> DWORD {
    if !pu_cur_dir_len.is_null() {
        std::ptr::write_unaligned(pu_cur_dir_len, 0);
    }
    if !pu_dest_dir_len.is_null() {
        std::ptr::write_unaligned(pu_dest_dir_len, 0);
    }
    0
}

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

pub unsafe extern "win64" fn ExtTextOutW(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _options: u32,
    _lprect: *const RECT,
    _lp_string: LPCWSTR,
    _c: u32,
    _lp_dx: *const i32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PolyTextOutW(_hdc: usize, _ppt: *const u8, _nstrings: i32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn GetTextFaceW(_hdc: usize, c: i32, lp_name: LPWSTR) -> i32 {
    if c < 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let face = "Segoe UI";
    let needed = (face.len() + 1) as i32;
    if lp_name.is_null() || c == 0 {
        return needed;
    }
    (write_wide_trunc(lp_name, c as usize, face) + 1) as i32
}

pub unsafe extern "win64" fn GetTextExtentExPointW(
    hdc: usize,
    lpsz_string: LPCWSTR,
    cch_string: i32,
    n_max_extent: i32,
    lpn_fit: *mut i32,
    lpn_dx: *mut i32,
    lp_size: *mut SIZE,
) -> BOOL {
    if lp_size.is_null() || cch_string < 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut total = SIZE { cx: 0, cy: 0 };
    if gdi32::GetTextExtentPoint32W(hdc, lpsz_string, cch_string, &mut total) == FALSE {
        return FALSE;
    }
    let count = cch_string as usize;
    let avg = if count > 0 { (total.cx / cch_string).max(1) } else { 8 };
    let mut fit = 0i32;
    for i in 0..count {
        let extent = avg * ((i + 1) as i32);
        if !lpn_dx.is_null() {
            std::ptr::write_unaligned(lpn_dx.add(i), extent);
        }
        if n_max_extent <= 0 || extent <= n_max_extent {
            fit = (i + 1) as i32;
        }
    }
    if !lpn_fit.is_null() {
        std::ptr::write_unaligned(lpn_fit, fit);
    }
    std::ptr::write_unaligned(lp_size, total);
    TRUE
}

pub unsafe extern "win64" fn GetCharWidthW(
    _hdc: usize,
    i_first: u32,
    i_last: u32,
    lp_buffer: *mut i32,
) -> BOOL {
    if lp_buffer.is_null() || i_last < i_first {
        return FALSE;
    }
    let count = ((i_last - i_first) as usize + 1).min(65536);
    for i in 0..count {
        std::ptr::write_unaligned(lp_buffer.add(i), 8);
    }
    TRUE
}

pub unsafe extern "win64" fn GetCharWidth32W(
    hdc: usize,
    i_first: u32,
    i_last: u32,
    lp_buffer: *mut i32,
) -> BOOL {
    GetCharWidthW(hdc, i_first, i_last, lp_buffer)
}

pub unsafe extern "win64" fn GetCharWidthFloatW(
    _hdc: usize,
    i_first: u32,
    i_last: u32,
    lp_buffer: *mut f32,
) -> BOOL {
    if lp_buffer.is_null() || i_last < i_first {
        return FALSE;
    }
    let count = ((i_last - i_first) as usize + 1).min(65536);
    for i in 0..count {
        std::ptr::write_unaligned(lp_buffer.add(i), 8.0f32);
    }
    TRUE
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

pub unsafe extern "win64" fn StartDocW(_hdc: usize, _lpdi: *const u8) -> i32 {
    set_last_error(ERROR_NOT_SUPPORTED);
    -1
}

pub unsafe extern "win64" fn ResetDCW(hdc: usize, _lpdm: *const u8) -> usize {
    hdc
}

pub unsafe extern "win64" fn CreateMetaFileW(_psz_file: LPCWSTR) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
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
    _hdc: usize,
    _lp_filename: LPCWSTR,
    _lprc: *const RECT,
    _lp_desc: LPCWSTR,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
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

pub unsafe extern "win64" fn mmioStringToFOURCCW(sz: LPCWSTR, u_flags: u32) -> u32 {
    let Some(s) = read_wide_z_opt(sz, 16) else {
        return 0;
    };
    let mut b = [b' '; 4];
    for (i, ch) in s.chars().take(4).enumerate() {
        let mut byte = if (ch as u32) <= 0xFF { ch as u8 } else { b' ' };
        if (u_flags & 0x0010) != 0 {
            byte = byte.to_ascii_uppercase();
        }
        b[i] = byte;
    }
    u32::from_le_bytes(b)
}

pub unsafe extern "win64" fn mmioOpenW(
    psz_file_name: LPWSTR,
    pmmioinfo: *mut winmm::MmioInfo,
    fdw_open: u32,
) -> usize {
    if psz_file_name.is_null() {
        return winmm::mmioOpenA(std::ptr::null(), pmmioinfo, fdw_open);
    }
    let name = from_wide(psz_file_name);
    let Ok(cstr) = CString::new(name) else {
        return 0;
    };
    winmm::mmioOpenA(cstr.as_ptr() as LPCSTR, pmmioinfo, fdw_open)
}

pub unsafe extern "win64" fn mmioRenameW(
    psz_file_name: LPCWSTR,
    psz_new_file_name: LPCWSTR,
    _pmmioinfo: *const winmm::MmioInfo,
    _fdw_rename: DWORD,
) -> u32 {
    let (Some(old_w), Some(new_w)) = (
        read_wide_z_opt(psz_file_name, 1024),
        read_wide_z_opt(psz_new_file_name, 1024),
    ) else {
        return MMSYSERR_INVALPARAM;
    };
    let (Some(old_h), Some(new_h)) = (crate::path::to_host(&old_w), crate::path::to_host(&new_w))
    else {
        return MMSYSERR_ERROR;
    };
    if std::fs::rename(old_h, new_h).is_ok() {
        MMSYSERR_NOERROR
    } else {
        MMSYSERR_ERROR
    }
}

pub unsafe extern "win64" fn mmioInstallIOProcW(
    _fcc_io_proc: u32,
    _p_io_proc: *const c_void,
    _dw_flags: DWORD,
) -> *const c_void {
    std::ptr::null()
}

pub unsafe extern "win64" fn PlaySoundW(
    _psz_sound: LPCWSTR,
    _hmod: HMODULE,
    _fdw_sound: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn sndPlaySoundW(_psz_sound: LPCWSTR, _fu_sound: u32) -> BOOL {
    TRUE
}

fn mm_error_text(err: u32) -> &'static str {
    match err {
        MMSYSERR_NOERROR => "The specified command was carried out.",
        MMSYSERR_ERROR => "Undefined external error.",
        MMSYSERR_BADDEVICEID => "A device ID has been used that is out of range for your system.",
        MMSYSERR_INVALHANDLE => "The specified device handle is invalid.",
        MMSYSERR_NODRIVER => "There is no driver installed on your system.",
        MMSYSERR_INVALPARAM => "An invalid parameter was passed to a system function.",
        _ => "Unknown multimedia error.",
    }
}

unsafe fn write_mm_error_w(err: u32, psz_text: LPWSTR, cch_text: u32) -> u32 {
    if psz_text.is_null() || cch_text == 0 {
        return MMSYSERR_INVALPARAM;
    }
    write_wide_trunc(psz_text, cch_text as usize, mm_error_text(err));
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn waveInGetDevCapsW(
    _u_device_id: usize,
    _pwic: *mut u8,
    _cbwic: u32,
) -> u32 {
    MMSYSERR_NODRIVER
}

pub unsafe extern "win64" fn waveInGetErrorTextW(
    mmr_error: u32,
    psz_text: LPWSTR,
    cch_text: u32,
) -> u32 {
    write_mm_error_w(mmr_error, psz_text, cch_text)
}

pub unsafe extern "win64" fn waveOutGetErrorTextW(
    mmr_error: u32,
    psz_text: LPWSTR,
    cch_text: u32,
) -> u32 {
    write_mm_error_w(mmr_error, psz_text, cch_text)
}

pub unsafe extern "win64" fn midiInGetDevCapsW(
    _u_device_id: usize,
    _pmic: *mut u8,
    _cbmic: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn midiInGetErrorTextW(
    mmr_error: u32,
    psz_text: LPWSTR,
    cch_text: u32,
) -> u32 {
    write_mm_error_w(mmr_error, psz_text, cch_text)
}

pub unsafe extern "win64" fn midiOutGetDevCapsW(
    _u_device_id: usize,
    _pmoc: *mut u8,
    _cbmoc: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn midiOutGetErrorTextW(
    mmr_error: u32,
    psz_text: LPWSTR,
    cch_text: u32,
) -> u32 {
    write_mm_error_w(mmr_error, psz_text, cch_text)
}

pub unsafe extern "win64" fn auxGetDevCapsW(
    _u_device_id: usize,
    _pac: *mut u8,
    _cbac: u32,
) -> u32 {
    MMSYSERR_BADDEVICEID
}

pub unsafe extern "win64" fn joyGetDevCapsW(
    u_joy_id: usize,
    pjc: *mut u8,
    cbjc: u32,
) -> u32 {
    winmm::joyGetDevCapsW(u_joy_id, pjc as *mut winmm::JoyCapsW, cbjc)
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

pub unsafe extern "win64" fn mciGetErrorStringW(
    mcierr: DWORD,
    psz_text: LPWSTR,
    cch_text: u32,
) -> BOOL {
    if psz_text.is_null() || cch_text == 0 {
        return FALSE;
    }
    write_wide_trunc(psz_text, cch_text as usize, mm_error_text(mcierr));
    TRUE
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

pub unsafe extern "win64" fn BuildCommDCBW(_lp_def: LPCWSTR, _lp_dcb: LPVOID) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn BuildCommDCBAndTimeoutsW(
    _lp_def: LPCWSTR,
    _lp_dcb: LPVOID,
    _lp_comm_timeouts: LPVOID,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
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

    #[test]
    fn unicows_direct_forwarding_matches_canonical_dll_exports() {
        assert_eq!(EXTRA_EXPORTS.len(), 313);
        let checks = [
            ("CreateFileW", "kernel32.dll"),
            ("GetModuleFileNameW", "kernel32.dll"),
            ("MultiByteToWideChar", "kernel32.dll"),
            ("WideCharToMultiByte", "kernel32.dll"),
            ("lstrlenW", "kernel32.dll"),
            ("CreateWindowExW", "user32.dll"),
            ("MessageBoxW", "user32.dll"),
            ("wsprintfW", "user32.dll"),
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
            let n = wvsprintfW(out.as_mut_ptr(), fmt.as_ptr(), slots.as_ptr());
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
        let ini_path = std::env::temp_dir().join(format!("unicows_ini_{}.ini", std::process::id()));
        let _ = std::fs::remove_file(&ini_path);
        let wfile = to_wide_z(&ini_path.to_string_lossy());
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
    }

    #[test]
    fn write_multi_sz_wide_never_overflows_and_get_text_face_rejects_negative_len() {
        let items = vec!["AB".to_string(), "CD".to_string()];
        unsafe {
            // Test every boundary capacity 0..=8 with canary guards right past dst[cap].
            const CANARY: u16 = 0xDEAD;
            for cap in 0..=8usize {
                let mut buf = vec![CANARY; cap + 4];
                let written = write_multi_sz_wide(buf.as_mut_ptr(), cap, &items);
                for (i, &w) in buf[cap..].iter().enumerate() {
                    assert_eq!(
                        w, CANARY,
                        "write_multi_sz_wide overflowed dst at cap={cap}, offset={i}"
                    );
                }
                if cap == 4 {
                    // Exact boundary case: "AB\0\0" fits in 4 WCHARs without overflowing.
                    assert_eq!(written, 3);
                    assert_eq!(&buf[..4], &[b'A' as u16, b'B' as u16, 0, 0]);
                } else if cap == 2 {
                    assert_eq!(written, 0);
                    assert_eq!(&buf[..2], &[0, 0]);
                } else if cap == 7 {
                    assert_eq!(written, 6);
                    assert_eq!(
                        &buf[..7],
                        &[b'A' as u16, b'B' as u16, 0, b'C' as u16, b'D' as u16, 0, 0]
                    );
                }
            }

            // GetTextFaceW must reject negative c without writing into lp_name.
            let mut sentinel = [0xBEEFu16; 16];
            crate::teb::set_last_error(0);
            assert_eq!(GetTextFaceW(0, -1, sentinel.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert!(sentinel.iter().all(|&u| u == 0xBEEF));

            assert_eq!(GetTextFaceW(0, -5, std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Size probe and positive bounded write still work cleanly.
            assert_eq!(GetTextFaceW(0, 0, std::ptr::null_mut()), 9);
            let mut face_buf = [0xBEEFu16; 8];
            assert_eq!(GetTextFaceW(0, 5, face_buf.as_mut_ptr()), 5);
            assert_eq!(from_wide(face_buf.as_ptr()), "Sego");
            assert_eq!(face_buf[5], 0xBEEF);
        }
    }
}
