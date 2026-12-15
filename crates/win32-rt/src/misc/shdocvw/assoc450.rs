//! Verified historical Windows Server 2003 SP2 x64 `shdocvw.dll` ordinal-only
//! (`-noname`) default-browser association detection and repair:
//! - `#175` `DetectAndFixAssociations` (RVA `0xbf520`, `void WINAPI (void)`)
//! - Shared helpers for sibling `reset450.rs`:
//!   - `is_ie_default_browser()` (`IsIEDefaultBrowser`, RVA `0xbf630`)
//!   - `install_browser_associations()` (`InstallRegAssoc` RVA `0xbeb40` +
//!     `InstallAfterConfirmation` RVA `0xbec70`)
//!
//! # Retail PE/PDB verification
//! Verified statically against Windows Server 2003 SP2 QFE x64 `shdocvw.dll`
//! `6.00.3790.5662` (KB3065822, `shdocvw.pdb` RSDS
//! `F9D86C68FE0C4F86A53FCE957B1E68F62`):
//!
//! - `DetectAndFixAssociations` (`0xbf520`):
//!   1. Returns immediately when `HKCU\Software\Microsoft\Internet Explorer\Main`
//!      `"Check_Associations"` is `REG_SZ`, shorter than `0x14` bytes, and
//!      case-insensitively equal to `"No"`.
//!   2. Calls `IsIEDefaultBrowser` (`0xbf630`); returns immediately when IE is
//!      already the default browser.
//!   3. Loads `shdoclc.dll` via `MLLoadLibraryW` (`shlwapi!#378`) and displays
//!      modal dialog `0x1160` (`4448`) with `AssociationDialogProc` (`0xbe990`).
//!   4. When the modal dialog returns `IDYES` (`6`), calls
//!      `InstallRegAssoc(WhichPlatform(), FALSE)` (`0xbeb40`) followed by
//!      `InstallAfterConfirmation(FALSE)` (`0xbec70`).
//! - `AssociationDialogProc` (`0xbe990`):
//!   - `WM_GETMINMAXINFO` (`0x24`): populates `ptMaxSize` and `ptMaxPosition`
//!     from `GetWindowRect(hdlg)` and returns `TRUE` (`1`).
//!   - `WM_INITDIALOG` (`0x110`): calls `CenterWindow(hdlg, GetDesktopWindow())`
//!     (`0xbe820`); on NT5+ (`IsOS(OS_WIN2000ORGREATER)`), queries
//!     `SHRegGetBoolUSValueW(L"Software\\Microsoft\\Internet Explorer\\Main",
//!     L"ShowedCheckBrowser", FALSE, FALSE)`. On first prompt (`FALSE`), unchecks
//!     checkbox `0x1161` (`BM_SETCHECK`, `BST_UNCHECKED`) and persists
//!     `ShowedCheckBrowser = L"Yes"` via `SHRegSetUSValueW(..., SHREGSET_HKCU |
//!     SHREGSET_FORCE_HKCU)`. Otherwise initializes checkbox `0x1161` from
//!     `IsCheckAssociationsOn()` (`0xbee02`). Returns `TRUE` (`1`).
//!   - `WM_COMMAND` (`0x111`): for `IDYES` (`6`) or `IDNO` (`7`), reads
//!     `BM_GETCHECK` from checkbox `0x1161`, calls `SetCheckAssociations`
//!     (`0xbed50`, writing `"Yes"`/`"No"` to `Check_Associations`), and calls
//!     `EndDialog(hdlg, id)`.
//! - `IsIEDefaultBrowser` (`0xbf630`), `IsRegSetInstalled` (`0x47660`, cold
//!   `0x6a4f9..0x6a65f`), `InstallRegSet` (`0xbe480`), `InstallRegAssoc`
//!   (`0xbeb40`), `InstallAfterConfirmation` (`0xbec70`):
//!   - Common RegSet pointer array `0x162768`: `0x162780` (56 entries at
//!     `0x15e030`) and `0x162790` (4 entries at `0x15f040`).
//!   - Browser-only (`PLATFORM_BROWSERONLY = 1`) array `0x1627a0`: `0x1627b0`
//!     (34 entries at `0x15f120`).
//!   - Integrated (`PLATFORM_INTEGRATED = 2`) array `0x1627c0`: `0x1627c8`
//!     (57 entries at `0x15fc40`).
//!   - NT5 upgrade repair (`0xbf720` -> `0x160bb0`, 1 entry at `0x160bc0`):
//!     triggered when `HTReg_UrlIconProc` matches `"migicons.exe"` on NT5+ and
//!     all checked entries pass.
//!   - `InstallAfterConfirmation` (`0xbec70`): on `IsOS(OS_WHISTLERORGREATER)`
//!     (`0x12`), installs `0xbece0` (`HKLM\Software\Clients\StartMenuInternet =
//!     "IEXPLORE.EXE"`, 2 entries with flags `0x00` and `0x40`) and deletes
//!     `HKCU\Software\Clients\StartMenuInternet` default value; if HKLM fails,
//!     installs `0xbecf0` (`HKCU` fallback); then broadcasts
//!     `WM_SETTINGCHANGE` (`0x1a`) with `L"Software\\Clients\\StartMenuInternet"`.
//!   - `HTReg_UrlIconProc` (`0xbd6c0`), `HTReg_IEIconProc` (`0xbd880`),
//!     `HTReg_IEPathProc` (`0xbde50`) / `HTReg_IE64PathProc` (`0xbde70`) ->
//!     `HTReg_IEPathProcHelper` (`0xbda90`).
//!   - String resources `0x350..=0x35e` recovered verbatim from `shdocvw.dll`
//!     `.rsrc` `RT_STRING`.
//!
//! # Scope and guarded unsupported paths
//! - Strictly guest-local: all reads and writes operate solely on the Win32
//!   guest registry (honoring `RegOverridePredefKey`) and never mutate macOS
//!   host default browser settings or LaunchServices.
//! - Single-view Win64 guest registry: `KEY_WOW64_32KEY` (`0x200`) is passed
//!   faithfully when `(flags & 0x40) == 0`, while the runtime shares one
//!   registry view without separate WOW6432Node redirection/reflection.
//! - Optional `CLSID_FtpInstaller` (`{1abcfc13-2340-11d2-b601-006097df5bd4}`,
//!   `msieftp.dll`) is attempted via `CoCreateInstance` and ignored on failure
//!   exactly as in retail (`0xbec11`).
//! - `g_fIEFrameIsInSystem` is `0` (IE7+ `ieframe.dll` supersession is not
//!   modeled for this historical WS03 private ordinal).
//! - Genuinely modal interactive prompt: always uses an owned built-in
//!   `DLGTEMPLATE` (`0x1160`) with `IDYES` (`6`), `IDNO` (`7`), and checkbox
//!   `0x1161`, never executing or trusting guest `shdoclc.dll` templates.
//!   Non-interactive headless sessions without an active current-thread guest
//!   Win32 hook driver do not hang or fabricate `IDYES`; they set
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`) and return without
//!   mutating registry state.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExA, RegOpenKeyExA, RegQueryValueExA, RegSetValueExA, RegSetValueExW,
};
use crate::com::{guid, Guid};
use crate::heap::ProcessView;
use crate::kernel32::file::{GetLongPathNameA, GetShortPathNameA};
use crate::kernel32::module;
use crate::kernel32::sysinfo::GetSystemDirectoryA;
use crate::misc::combase::interface::MethodWatch;
use crate::misc::gdi32;
use crate::misc::ole32::CoCreateInstance;
use crate::misc::shcore::{self, IsOS};
use crate::misc::shell32;
use crate::misc::shlwapi;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, FALSE, HANDLE, HWND};
use crate::user32::{
    self, dialog, guest, message, misc as ui, register_typed_host_wndproc, window, wm, ws, LPARAM,
    LRESULT, RECT, WPARAM,
};

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;

const KEY_SET_VALUE: u32 = 0x0002;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_WOW64_32KEY: u32 = 0x0200;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const OS_NT: u32 = 1;
const OS_WIN2000ORGREATER: u32 = 7;
const OS_WHISTLERORGREATER: u32 = 0x12;

const PLATFORM_BROWSERONLY: u32 = 1;
const PLATFORM_INTEGRATED: u32 = 2;

const SHREGSET_HKCU: u32 = 0x1;
const SHREGSET_FORCE_HKCU: u32 = 0x2;

const CLSCTX_INPROC_SERVER: u32 = 0x1;
const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
const WM_SETTINGCHANGE: u32 = 0x001a;

const HORZRES: i32 = 8;
const VERTRES: i32 = 10;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOZORDER: u32 = 0x0004;

const IDC_CHECK_ASSOCIATIONS: i32 = 0x1161;
const IDC_STATIC_PROMPT: i32 = 0xFFFF;
const IDYES: i32 = 6;
const IDNO: i32 = 7;

const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const BS_TYPEMASK: u32 = 0x000F;
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

const ERROR_BUSY: u32 = 170;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const HTRF_NOCHECK: u32 = 0x01;
const HTRF_CHECKEXISTONLY: u32 = 0x02;
const HTRF_NOCLOBBER: u32 = 0x04;
const HTRF_NATIVE_VIEW: u32 = 0x40;

const IE_MAIN_KEY_A: &str = r"Software\Microsoft\Internet Explorer\Main";
const START_MENU_INTERNET_KEY: &str = r"Software\Clients\StartMenuInternet";
const APP_PATHS_IE_WOW64: &str =
    r"Software\Wow6432Node\Microsoft\Windows\CurrentVersion\App Paths\IEXPLORE.EXE";
const APP_PATHS_IE_NATIVE: &str =
    r"Software\Microsoft\Windows\CurrentVersion\App Paths\IEXPLORE.EXE";

/// Retail `CLSID_FtpInstaller` / `IID_IFtpInstaller` at RVA `0x15bf90`.
const CLSID_FTP_INSTALLER: Guid = guid("1abcfc13-2340-11d2-b601-006097df5bd4");

#[derive(Clone, Copy)]
enum RegRoot {
    Hkcr,
    Hkcu,
    Hklm,
}

impl RegRoot {
    fn as_hkey(self) -> HANDLE {
        match self {
            Self::Hkcr => HKEY_CLASSES_ROOT,
            Self::Hkcu => HKEY_CURRENT_USER,
            Self::Hklm => HKEY_LOCAL_MACHINE,
        }
    }
}

#[derive(Clone, Copy)]
enum RegPayload {
    Sz(&'static str),
    ResString(u32),
    RunDll(&'static str),
    Dword(u32),
    UrlIcon(u32),
    IeIcon(u32),
    IePath(Option<&'static str>),
    Ie64Path(Option<&'static str>),
}

#[derive(Clone, Copy)]
struct RegEntry {
    flags: u32,
    root: RegRoot,
    subkey: &'static str,
    value: &'static str,
    reg_type: u32,
    payload: RegPayload,
}

// Retail RegSet at RVA 0x162780 (entries at 0x15e030, count = 56)
const REGSET_COMMON_0: &[RegEntry] = &[
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "http", value: "", reg_type: 1, payload: RegPayload::ResString(0x350) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "http", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "http", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x05, root: RegRoot::Hkcr, subkey: "http\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "https", value: "", reg_type: 1, payload: RegPayload::ResString(0x351) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "https", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "https", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x05, root: RegRoot::Hkcr, subkey: "https\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "ftp", value: "", reg_type: 1, payload: RegPayload::ResString(0x352) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "ftp", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "ftp", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x05, root: RegRoot::Hkcr, subkey: "ftp\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "gopher", value: "", reg_type: 1, payload: RegPayload::ResString(0x353) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "gopher", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "gopher", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x05, root: RegRoot::Hkcr, subkey: "gopher\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "telnet", value: "", reg_type: 1, payload: RegPayload::ResString(0x354) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "telnet", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "telnet", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "telnet\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "telnet\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("url.dll,TelnetProtocolHandler %l") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "rlogin", value: "", reg_type: 1, payload: RegPayload::ResString(0x355) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "rlogin", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "rlogin", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "rlogin\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "rlogin\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("url.dll,TelnetProtocolHandler %l") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "tn3270", value: "", reg_type: 1, payload: RegPayload::ResString(0x356) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "tn3270", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "tn3270", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "tn3270\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "tn3270\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("url.dll,TelnetProtocolHandler %l") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "mailto", value: "", reg_type: 1, payload: RegPayload::ResString(0x357) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "mailto", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "mailto", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "mailto\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "mailto\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("url.dll,MailToProtocolHandler %l") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "news", value: "", reg_type: 1, payload: RegPayload::ResString(0x358) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "news", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "news", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "news\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(1) },
    RegEntry { flags: 0x02, root: RegRoot::Hkcr, subkey: "news\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("url.dll,NewsProtocolHandler %l") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: ".url", value: "", reg_type: 1, payload: RegPayload::Sz("InternetShortcut") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut", value: "", reg_type: 1, payload: RegPayload::ResString(0x35a) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "InternetShortcut", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut", value: "IsShortcut", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut", value: "NeverShowExt", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\CLSID", value: "", reg_type: 1, payload: RegPayload::Sz("{FBF23B40-E3F0-101B-8488-00AA003E56F8}") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "InternetShortcut\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shellex\\IconHandler", value: "", reg_type: 1, payload: RegPayload::Sz("{FBF23B40-E3F0-101B-8488-00AA003E56F8}") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shellex\\PropertySheetHandlers\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}", value: "", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}", value: "", reg_type: 1, payload: RegPayload::ResString(0x35a) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}\\InProcServer32", value: "", reg_type: 1, payload: RegPayload::Sz("shdocvw.dll") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}\\InProcServer32", value: "ThreadingModel", reg_type: 1, payload: RegPayload::Sz("Apartment") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}\\InProcServer32", value: "LoadWithoutCOM", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "htmlfile\\DefaultIcon", value: "", reg_type: 1, payload: RegPayload::IeIcon(1) },
    RegEntry { flags: 0x01, root: RegRoot::Hkcr, subkey: "mhtmlfile\\DefaultIcon", value: "", reg_type: 1, payload: RegPayload::IeIcon(22) },
];

// Retail RegSet at RVA 0x162790 (entries at 0x15f040, count = 4)
const REGSET_COMMON_1: &[RegEntry] = &[
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: ".htm", value: "", reg_type: 1, payload: RegPayload::Sz("htmlfile") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: ".htm", value: "Content Type", reg_type: 1, payload: RegPayload::Sz("text/html") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: ".html", value: "", reg_type: 1, payload: RegPayload::Sz("htmlfile") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: ".html", value: "Content Type", reg_type: 1, payload: RegPayload::Sz("text/html") },
];

// Retail RegSet at RVA 0x1627b0 (entries at 0x15f120, count = 34; platform == 1)
const REGSET_BROWSERONLY: &[RegEntry] = &[
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" %1")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\ifExec", value: "", reg_type: 1, payload: RegPayload::Sz("*") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "file", value: "", reg_type: 1, payload: RegPayload::ResString(0x359) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "file", value: "EditFlags", reg_type: 4, payload: RegPayload::Dword(0x2) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "file", value: "URL Protocol", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "file\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "file\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::Sz("url.dll,FileProtocolHandler %l") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"file://%1\",,-1,,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"file://%1\",,-1,,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shellex\\ContextMenuHandlers\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}", value: "", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("shdocvw.dll,OpenURL %l") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{0002DF01-0000-0000-C000-000000000046}\\LocalServer32", value: "", reg_type: 1, payload: RegPayload::IePath(None) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B42-E3F0-101B-8488-00AA003E56F8}\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(None) },
];

// Retail RegSet at RVA 0x1627c8 (entries at 0x15fc40, count = 57; platform == 2)
const REGSET_INTEGRATED: &[RegEntry] = &[
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "http\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "https\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" %1")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "ftp\\shell\\open\\ddeexec\\ifExec", value: "", reg_type: 1, payload: RegPayload::Sz("*") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "gopher\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell", value: "", reg_type: 1, payload: RegPayload::Sz("opennew") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open", value: "", reg_type: 1, payload: RegPayload::ResString(0x35e) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"file://%1\",,-1,,,,,") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell", value: "", reg_type: 1, payload: RegPayload::Sz("opennew") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew", value: "", reg_type: 1, payload: RegPayload::ResString(0x35d) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" %1")) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"%1\",,-1,0,,,,") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\ddeexec\\IfExec", value: "", reg_type: 1, payload: RegPayload::Sz("*") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "htmlfile\\shell\\opennew\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURLNewWindow") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open", value: "", reg_type: 1, payload: RegPayload::ResString(0x35e) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" -nohome")) },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"file://%1\",,-1,,,,,") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\open\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURL") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew", value: "", reg_type: 1, payload: RegPayload::ResString(0x35d) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" %1")) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\ddeexec", value: "", reg_type: 1, payload: RegPayload::Sz("\"file://%1\",,-1,,,,,") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\ddeexec\\IfExec", value: "", reg_type: 1, payload: RegPayload::Sz("*") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\ddeexec", value: "NoActivateHandler", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\ddeexec\\Application", value: "", reg_type: 1, payload: RegPayload::Sz("IExplore") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "mhtmlfile\\shell\\opennew\\ddeexec\\Topic", value: "", reg_type: 1, payload: RegPayload::Sz("WWW_OpenURLNewWindow") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{3DC7A020-0ACD-11CF-A9BB-00AA004AE837}", value: "", reg_type: 1, payload: RegPayload::ResString(0x35b) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::RunDll("shdocvw.dll,OpenURL %l") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shell\\open", value: "CLSID", reg_type: 1, payload: RegPayload::Sz("{FBF23B40-E3F0-101B-8488-00AA003E56F8}") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shell\\open", value: "LegacyDisable", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shellex\\ContextMenuHandlers\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}", value: "", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{FBF23B40-E3F0-101B-8488-00AA003E56F8}\\shellex\\MayChangeDefaultMenu", value: "", reg_type: 1, payload: RegPayload::Sz("") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "InternetShortcut\\shellex\\PropertyHandler", value: "", reg_type: 1, payload: RegPayload::Sz("{FBF23B40-E3F0-101B-8488-00AA003E56F8}") },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "Applications\\iexplore.exe\\shell\\open\\command", value: "", reg_type: 1, payload: RegPayload::IePath(Some(" %1")) },
    RegEntry { flags: 0x00, root: RegRoot::Hkcr, subkey: "CLSID\\{0002DF01-0000-0000-C000-000000000046}\\LocalServer32", value: "", reg_type: 1, payload: RegPayload::Ie64Path(None) },
];

// Retail RegSet at RVA 0x160bb0 (entries at 0x160bc0, count = 1; NT5 upgrade)
const REGSET_NT5_UPGRADE: &[RegEntry] = &[
    RegEntry { flags: 0x04, root: RegRoot::Hkcr, subkey: "InternetShortcut\\DefaultIcon", value: "", reg_type: 2, payload: RegPayload::UrlIcon(0) },
];

// Retail RegSet at RVA 0xbece0 (entries at 0x1610e0, count = 2)
const REGSET_STARTMENU_HKLM: &[RegEntry] = &[
    RegEntry { flags: 0x00, root: RegRoot::Hklm, subkey: "Software\\Clients\\StartMenuInternet", value: "", reg_type: 1, payload: RegPayload::Sz("IEXPLORE.EXE") },
    RegEntry { flags: 0x40, root: RegRoot::Hklm, subkey: "Software\\Clients\\StartMenuInternet", value: "", reg_type: 1, payload: RegPayload::Sz("IEXPLORE.EXE") },
];

// Retail RegSet at RVA 0xbecf0 (entries at 0x161160, count = 2)
const REGSET_STARTMENU_HKCU: &[RegEntry] = &[
    RegEntry { flags: 0x00, root: RegRoot::Hkcu, subkey: "Software\\Clients\\StartMenuInternet", value: "", reg_type: 1, payload: RegPayload::Sz("IEXPLORE.EXE") },
    RegEntry { flags: 0x40, root: RegRoot::Hkcu, subkey: "Software\\Clients\\StartMenuInternet", value: "", reg_type: 1, payload: RegPayload::Sz("IEXPLORE.EXE") },
];

/// Verbatim WS03 SP2 QFE x64 `shdocvw.dll` `.rsrc` `RT_STRING` entries `0x350..=0x35e`.
fn retail_shdocvw_string(id: u32) -> Option<&'static str> {
    match id {
        0x350 => Some("URL:HyperText Transfer Protocol"),
        0x351 => Some("URL:HyperText Transfer Protocol with Privacy"),
        0x352 => Some("URL:File Transfer Protocol"),
        0x353 => Some("URL:Gopher Protocol"),
        0x354 => Some("URL:Telnet Protocol"),
        0x355 => Some("URL:RLogin Protocol"),
        0x356 => Some("URL:TN3270 Protocol"),
        0x357 => Some("URL:MailTo Protocol"),
        0x358 => Some("URL:News Protocol"),
        0x359 => Some("URL:File Protocol"),
        0x35a => Some("Internet Shortcut"),
        0x35b => Some("The Internet"),
        0x35d => Some("&Open"),
        0x35e => Some("Open in S&ame Window"),
        _ => None,
    }
}

fn to_ansi_z(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 1);
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    out
}

fn cstr_from_buf(buf: &[u8], cb: u32) -> &str {
    let bound = (cb as usize).min(buf.len());
    let slice = &buf[..bound];
    let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..nul]).unwrap_or("")
}

/// Case-insensitive bounded C-string equality matching `SHLWAPI!StrCmpNIA(expected, actual, cb) == 0`.
fn str_cmp_ni_a_eq(expected: &str, actual: &[u8], cb: u32) -> bool {
    let max_n = (cb as usize).min(actual.len());
    let exp = expected.as_bytes();
    for i in 0..max_n {
        let a = actual[i];
        let e = if i < exp.len() { exp[i] } else { 0 };
        if !a.eq_ignore_ascii_case(&e) {
            return false;
        }
        if a == 0 {
            return true;
        }
    }
    true
}

/// Matching `SHLWAPI!PathFindFileNameA`.
fn path_file_name(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if (b == b'\\' || b == b'/' || b == b':') && i + 1 < bytes.len() {
            last = i + 1;
        }
    }
    &s[last..]
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

unsafe fn load_shdocvw_string(id: u32) -> String {
    if crate::try_loader().is_some() {
        let saved = teb::last_error();
        let hmod = module::GetModuleHandleW(to_wide_z("shdocvw.dll").as_ptr());
        if !hmod.is_null() {
            let mut buf = [0u8; 0x118];
            let n = ui::LoadStringA(hmod, id, buf.as_mut_ptr(), buf.len() as i32);
            if n > 0 {
                let len = (n as usize).min(buf.len() - 1);
                teb::set_last_error(saved);
                return String::from_utf8_lossy(&buf[..len]).into_owned();
            }
        }
        teb::set_last_error(saved);
    }
    retail_shdocvw_string(id).unwrap_or("").to_owned()
}

unsafe fn query_app_paths_ie(is64: bool) -> Option<String> {
    let subkey = if is64 {
        APP_PATHS_IE_NATIVE
    } else {
        APP_PATHS_IE_WOW64
    };
    let sub_z = to_ansi_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExA(HKEY_LOCAL_MACHINE, sub_z.as_ptr(), 0, KEY_READ, &mut hkey) != err::ERROR_SUCCESS
    {
        return None;
    }
    let mut buf = [0u8; 0x118];
    let mut ty = 0u32;
    let mut cb = (0x114 - 8) as u32;
    let rc = shcore::SHQueryValueExA(
        hkey,
        c"".as_ptr().cast(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    RegCloseKey(hkey);
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    let nul = buf
        .iter()
        .take((cb as usize).min(buf.len()))
        .position(|&b| b == 0)
        .unwrap_or((cb as usize).min(buf.len()));
    Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
}

/// Retail `HTReg_UrlIconProc` (`0xbd6c0`).
unsafe fn htreg_url_icon(
    entry: &RegEntry,
    icon_idx: u32,
    install: bool,
    actual: Option<(&[u8], u32)>,
    nt5_upgrade: &mut bool,
) -> bool {
    let is_nt = IsOS(OS_NT) != 0;
    let reg_type = if is_nt { entry.reg_type } else { REG_SZ };
    let prefix = if is_nt && reg_type == REG_EXPAND_SZ {
        "%SystemRoot%\\system32".to_owned()
    } else {
        let mut sys = [0u8; 0x118];
        let n = GetSystemDirectoryA(sys.as_mut_ptr(), sys.len() as u32) as usize;
        let len = n.min(sys.len());
        String::from_utf8_lossy(&sys[..len]).into_owned()
    };
    let expected = format!("{prefix}\\url.dll,{icon_idx}");

    if install {
        let sub_z = to_ansi_z(entry.subkey);
        let val_z = to_ansi_z(entry.value);
        let data_z = to_ansi_z(&expected);
        shcore::SHSetValueA(
            entry.root.as_hkey(),
            sub_z.as_ptr(),
            val_z.as_ptr(),
            reg_type,
            data_z.as_ptr().cast(),
            data_z.len() as u32,
        ) == err::ERROR_SUCCESS
    } else if let Some((buf, cb)) = actual {
        if str_cmp_ni_a_eq(&expected, buf, cb) {
            return true;
        }
        let actual_str = cstr_from_buf(buf, cb);
        if path_file_name(&expected).eq_ignore_ascii_case(path_file_name(actual_str)) {
            return true;
        }
        if IsOS(OS_WIN2000ORGREATER) != 0 && contains_ascii_ci(actual_str, "migicons.exe") {
            *nt5_upgrade = true;
            return true;
        }
        false
    } else {
        false
    }
}

/// Retail `HTReg_IEIconProc` (`0xbd880`).
unsafe fn htreg_ie_icon(
    entry: &RegEntry,
    icon_idx: u32,
    install: bool,
    actual: Option<(&[u8], u32)>,
) -> bool {
    let is_nt = IsOS(OS_NT) != 0;
    let reg_type = if is_nt { entry.reg_type } else { REG_SZ };
    let Some(ie_path) = query_app_paths_ie(false) else {
        return false;
    };
    let expected = format!("{ie_path},{icon_idx}");

    if install {
        let sub_z = to_ansi_z(entry.subkey);
        let val_z = to_ansi_z(entry.value);
        let data_z = to_ansi_z(&expected);
        shcore::SHSetValueA(
            entry.root.as_hkey(),
            sub_z.as_ptr(),
            val_z.as_ptr(),
            reg_type,
            data_z.as_ptr().cast(),
            data_z.len() as u32,
        ) == err::ERROR_SUCCESS
    } else if let Some((buf, cb)) = actual {
        if str_cmp_ni_a_eq(&expected, buf, cb) {
            return true;
        }
        let actual_str = cstr_from_buf(buf, cb);
        // Retail `0xbda1f` uses case-sensitive `lstrcmpA` on `PathFindFileNameA`.
        path_file_name(&expected) == path_file_name(actual_str)
    } else {
        false
    }
}

/// Retail `HTReg_IEPathProcHelper` (`0xbda90`), shared by `HTReg_IEPathProc`
/// (`is64 = false`, `0xbde50`) and `HTReg_IE64PathProc` (`is64 = true`, `0xbde70`).
unsafe fn htreg_ie_path(
    entry: &RegEntry,
    suffix: Option<&'static str>,
    is64: bool,
    install: bool,
    actual: Option<(&[u8], u32)>,
) -> bool {
    let is_nt = IsOS(OS_NT) != 0;
    let reg_type = if is_nt { entry.reg_type } else { REG_SZ };
    let Some(ie_path) = query_app_paths_ie(is64) else {
        // Retail `0xbdb3b` / `0xbdbd4`: returns TRUE without writing when
        // App Paths\IEXPLORE.EXE is absent.
        return true;
    };

    let mut primary = format!("\"{ie_path}\"");
    if primary.ends_with(';') {
        primary.pop();
    }

    let unquoted = primary
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&primary);
    let unquoted_z = to_ansi_z(unquoted);
    let mut alt_buf = [0u8; 0x116];
    let saved_err = teb::last_error();
    let short_len = GetShortPathNameA(unquoted_z.as_ptr(), alt_buf.as_mut_ptr(), alt_buf.len() as u32);
    let mut alternate: Option<String> = None;
    if short_len > 0 {
        let short_str = cstr_from_buf(&alt_buf, short_len.min(alt_buf.len() as u32));
        let chosen = if short_str.eq_ignore_ascii_case(unquoted) {
            let mut long_buf = [0u8; 0x116];
            let long_len =
                GetLongPathNameA(unquoted_z.as_ptr(), long_buf.as_mut_ptr(), long_buf.len() as u32);
            if long_len > 0 {
                cstr_from_buf(&long_buf, long_len.min(long_buf.len() as u32)).to_owned()
            } else {
                short_str.to_owned()
            }
        } else {
            short_str.to_owned()
        };
        if !chosen.is_empty() {
            alternate = Some(format!("\"{chosen}\""));
        }
    }
    teb::set_last_error(saved_err);

    if let Some(suf) = suffix {
        primary.push_str(suf);
        if let Some(alt) = alternate.as_mut() {
            alt.push_str(suf);
        }
    }

    if install {
        let sub_z = to_ansi_z(entry.subkey);
        let val_z = to_ansi_z(entry.value);
        let data_z = to_ansi_z(&primary);
        shcore::SHSetValueA(
            entry.root.as_hkey(),
            sub_z.as_ptr(),
            val_z.as_ptr(),
            reg_type,
            data_z.as_ptr().cast(),
            data_z.len() as u32,
        ) == err::ERROR_SUCCESS
    } else if let Some((buf, cb)) = actual {
        str_cmp_ni_a_eq(&primary, buf, cb)
            || alternate
                .as_deref()
                .is_some_and(|alt| str_cmp_ni_a_eq(alt, buf, cb))
    } else {
        false
    }
}

/// Retail `IsRegSetInstalled` (`0x47660`, cold `0x6a4f9..0x6a65f`).
unsafe fn is_reg_set_installed(entries: &[RegEntry], nt5_upgrade: &mut bool) -> bool {
    for entry in entries {
        if (entry.flags & HTRF_NOCHECK) != 0 {
            continue;
        }
        let wow_flag = if (entry.flags & HTRF_NATIVE_VIEW) == 0 {
            KEY_WOW64_32KEY
        } else {
            0
        };
        let sub_z = to_ansi_z(entry.subkey);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExA(
            entry.root.as_hkey(),
            sub_z.as_ptr(),
            0,
            KEY_READ | wow_flag,
            &mut hkey,
        ) != err::ERROR_SUCCESS
        {
            return false;
        }
        let val_z = to_ansi_z(entry.value);
        let mut buf = [0u8; 0x400];
        let mut cb = buf.len() as u32;
        let mut ty = 0u32;
        let rc = RegQueryValueExA(
            hkey,
            val_z.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut cb,
        );
        RegCloseKey(hkey);
        if rc != err::ERROR_SUCCESS {
            return false;
        }
        if (entry.flags & HTRF_CHECKEXISTONLY) != 0 {
            continue;
        }

        let matched = match entry.payload {
            RegPayload::UrlIcon(idx) => {
                htreg_url_icon(entry, idx, false, Some((&buf, cb)), nt5_upgrade)
            }
            RegPayload::IeIcon(idx) => htreg_ie_icon(entry, idx, false, Some((&buf, cb))),
            RegPayload::IePath(suf) => htreg_ie_path(entry, suf, false, false, Some((&buf, cb))),
            RegPayload::Ie64Path(suf) => htreg_ie_path(entry, suf, true, false, Some((&buf, cb))),
            RegPayload::Sz(s) => {
                ty == REG_SZ
                    && cb == (s.len() + 1) as u32
                    && str_cmp_ni_a_eq(s, &buf, cb)
            }
            RegPayload::ResString(id) => {
                let s = load_shdocvw_string(id);
                ty == REG_SZ
                    && cb == (s.len() + 1) as u32
                    && str_cmp_ni_a_eq(&s, &buf, cb)
            }
            RegPayload::RunDll(s) => {
                let expected = format!("rundll32.exe {s}");
                ty == REG_SZ
                    && cb == (expected.len() + 1) as u32
                    && str_cmp_ni_a_eq(&expected, &buf, cb)
            }
            RegPayload::Dword(v) => {
                ty != REG_SZ && cb == 4 && buf[..4] == v.to_le_bytes()
            }
        };
        if !matched {
            return false;
        }
    }
    true
}

/// Retail `InstallRegSet` (`0xbe480..0xbe814`).
unsafe fn install_reg_set(entries: &[RegEntry], f_no_clobber: bool) -> bool {
    let mut all_ok = true;
    for entry in entries {
        if f_no_clobber && (entry.flags & HTRF_NOCLOBBER) != 0 {
            continue;
        }
        let wow_flag = if (entry.flags & HTRF_NATIVE_VIEW) == 0 {
            KEY_WOW64_32KEY
        } else {
            0
        };
        let sub_z = to_ansi_z(entry.subkey);
        let val_z = to_ansi_z(entry.value);

        if (entry.flags & HTRF_CHECKEXISTONLY) != 0 {
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExA(
                entry.root.as_hkey(),
                sub_z.as_ptr(),
                0,
                KEY_READ | wow_flag,
                &mut hkey,
            ) == err::ERROR_SUCCESS
            {
                let exists = if entry.value.is_empty() {
                    let mut cb = 0u32;
                    let _ = RegQueryValueExA(
                        hkey,
                        val_z.as_ptr(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        &mut cb,
                    );
                    cb > 1
                } else {
                    RegQueryValueExA(
                        hkey,
                        val_z.as_ptr(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    ) == err::ERROR_SUCCESS
                };
                RegCloseKey(hkey);
                if exists {
                    continue;
                }
            }
        }

        match entry.payload {
            RegPayload::UrlIcon(idx) => {
                let mut ignored = false;
                let _ = htreg_url_icon(entry, idx, true, None, &mut ignored);
                continue;
            }
            RegPayload::IeIcon(idx) => {
                let _ = htreg_ie_icon(entry, idx, true, None);
                continue;
            }
            RegPayload::IePath(suf) => {
                let _ = htreg_ie_path(entry, suf, false, true, None);
                continue;
            }
            RegPayload::Ie64Path(suf) => {
                let _ = htreg_ie_path(entry, suf, true, true, None);
                continue;
            }
            _ => {}
        }

        let mut hkey: HANDLE = null_mut();
        if RegCreateKeyExA(
            entry.root.as_hkey(),
            sub_z.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_SET_VALUE | wow_flag,
            null_mut(),
            &mut hkey,
            null_mut(),
        ) != err::ERROR_SUCCESS
        {
            all_ok = false;
            continue;
        }

        let bytes: Vec<u8> = match entry.payload {
            RegPayload::Sz(s) => to_ansi_z(s),
            RegPayload::ResString(id) => to_ansi_z(&load_shdocvw_string(id)),
            RegPayload::RunDll(s) => to_ansi_z(&format!("rundll32.exe {s}")),
            RegPayload::Dword(v) => v.to_le_bytes().to_vec(),
            RegPayload::UrlIcon(_)
            | RegPayload::IeIcon(_)
            | RegPayload::IePath(_)
            | RegPayload::Ie64Path(_) => unreachable!(),
        };

        let rc = RegSetValueExA(
            hkey,
            val_z.as_ptr(),
            0,
            entry.reg_type,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        if rc != err::ERROR_SUCCESS {
            all_ok = false;
        }
        RegCloseKey(hkey);
    }
    all_ok
}

/// Retail `InstallRegAssoc` (`0xbeb40..0xbec44`).
unsafe fn install_reg_assoc(platform: u32, f_no_clobber: bool) -> bool {
    let ok0 = install_reg_set(REGSET_COMMON_0, f_no_clobber);
    let ok1 = install_reg_set(REGSET_COMMON_1, f_no_clobber);
    let plat = if platform == 0 {
        shlwapi::WhichPlatform()
    } else {
        platform
    };
    let ok_plat = match plat {
        PLATFORM_BROWSERONLY => install_reg_set(REGSET_BROWSERONLY, f_no_clobber),
        PLATFORM_INTEGRATED => install_reg_set(REGSET_INTEGRATED, f_no_clobber),
        _ => true,
    };

    // Retail `0xbebf1..0xbec2b`: optional `CLSID_FtpInstaller` (`msieftp.dll`).
    // Unregistered / uninitialized COM is ignored exactly as in retail.
    let clsid_bytes = CLSID_FTP_INSTALLER.to_bytes();
    let mut pftp: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        clsid_bytes.as_ptr(),
        &mut pftp,
    );
    if hr >= 0 && !pftp.is_null() {
        if let Ok(release) = MethodWatch::capture(pftp, [2]) {
            if let Ok(install) = MethodWatch::capture(pftp, [5]).and_then(|w| w.target(5)) {
                crate::call_guest8(install, pftp as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            if let Ok(target) = release.target(2) {
                crate::call_guest8(target, pftp as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }

    shell32::SHChangeNotify(SHCNE_ASSOCCHANGED, 0, null(), null());
    ok0 && ok1 && ok_plat
}

/// Retail `InstallAfterConfirmation` (`0xbec70..0xbecd5`).
unsafe fn install_after_confirmation(_f_no_clobber: bool) -> bool {
    if IsOS(OS_WHISTLERORGREATER) == 0 {
        return true;
    }
    let sub_w = to_wide_z(START_MENU_INTERNET_KEY);
    let ok = if install_reg_set(REGSET_STARTMENU_HKLM, false) {
        let _ = shcore::SHDeleteValueW(HKEY_CURRENT_USER, sub_w.as_ptr(), null());
        true
    } else {
        install_reg_set(REGSET_STARTMENU_HKCU, false)
    };
    let units: Vec<u16> = START_MENU_INTERNET_KEY.encode_utf16().collect();
    let Some(area_view) = ProcessView::wide(&units) else {
        return false;
    };
    let _ = shlwapi::SHSendMessageBroadcastW(
        WM_SETTINGCHANGE,
        0,
        area_view.as_ptr() as LPARAM,
    );
    ok
}

/// Retail `IsIEDefaultBrowser` (`0xbf630..0xbf71f`) parameterized by platform.
unsafe fn is_ie_default_browser_for_platform(platform: u32) -> bool {
    let mut nt5_upgrade = false;
    let mut installed = true;
    if !is_reg_set_installed(REGSET_COMMON_0, &mut nt5_upgrade) {
        installed = false;
    }
    if !is_reg_set_installed(REGSET_COMMON_1, &mut nt5_upgrade) {
        installed = false;
    }
    if installed {
        match platform {
            PLATFORM_BROWSERONLY => {
                if !is_reg_set_installed(REGSET_BROWSERONLY, &mut nt5_upgrade) {
                    installed = false;
                }
            }
            PLATFORM_INTEGRATED => {
                if !is_reg_set_installed(REGSET_INTEGRATED, &mut nt5_upgrade) {
                    installed = false;
                }
            }
            _ => {}
        }
    }
    if installed && nt5_upgrade {
        let _ = install_reg_set(REGSET_NT5_UPGRADE, false);
    }
    installed
}

/// Shared WS03 `IsIEDefaultBrowser` (`0xbf630`) helper for `detect_and_fix_associations`
/// and peer `reset450.rs`.
pub(super) unsafe fn is_ie_default_browser() -> bool {
    is_ie_default_browser_for_platform(shlwapi::WhichPlatform())
}

/// Shared WS03 post-confirmation installation (`InstallRegAssoc` `0xbeb40` +
/// `InstallAfterConfirmation` `0xbec70`) for `detect_and_fix_associations` and
/// peer `reset450.rs`.
pub(super) unsafe fn install_browser_associations() -> bool {
    let plat = shlwapi::WhichPlatform();
    let assoc_ok = install_reg_assoc(plat, false);
    let confirm_ok = install_after_confirmation(false);
    assoc_ok && confirm_ok
}

/// Retail `IsCheckAssociationsOn` (`0xbee02..0xbee8d`) and inlined check in
/// `DetectAndFixAssociations` (`0xbf53d..0xbf5a2`).
unsafe fn is_check_associations_on() -> bool {
    let sub_z = to_ansi_z(IE_MAIN_KEY_A);
    let val_z = to_ansi_z("Check_Associations");
    let mut buf = [0u8; 0x14];
    let mut cb = buf.len() as u32;
    let mut ty = 0u32;
    let rc = shcore::SHGetValueA(
        HKEY_CURRENT_USER,
        sub_z.as_ptr(),
        val_z.as_ptr(),
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if rc == err::ERROR_SUCCESS && ty == REG_SZ && cb < 0x14 {
        let text = cstr_from_buf(&buf, cb);
        if text.eq_ignore_ascii_case("No") {
            return false;
        }
    }
    true
}

/// Retail `SetCheckAssociations` (`0xbed50..0xbedec`).
unsafe fn set_check_associations(enabled: bool) {
    let sub_z = to_ansi_z(IE_MAIN_KEY_A);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExA(HKEY_CURRENT_USER, sub_z.as_ptr(), 0, KEY_WRITE, &mut hkey)
        != err::ERROR_SUCCESS
    {
        return;
    }
    let val_w = to_wide_z("Check_Associations");
    let data_w = to_wide_z(if enabled { "Yes" } else { "No" });
    let _ = RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_SZ,
        data_w.as_ptr().cast(),
        (data_w.len() * 2) as u32,
    );
    RegCloseKey(hkey);
}

/// Retail `CenterWindow` (`0xbe820..0xbe980`).
unsafe fn center_window(hwnd: HWND, hwnd_parent: HWND) {
    let mut rc_wnd = RECT::default();
    let mut rc_parent = RECT::default();
    window::GetWindowRect(hwnd, &mut rc_wnd);
    window::GetWindowRect(hwnd_parent, &mut rc_parent);

    let wnd_w = rc_wnd.right.saturating_sub(rc_wnd.left);
    let wnd_h = rc_wnd.bottom.saturating_sub(rc_wnd.top);
    let par_w = rc_parent.right.saturating_sub(rc_parent.left);
    let par_h = rc_parent.bottom.saturating_sub(rc_parent.top);

    let hdc = window::GetDC(hwnd);
    let (scr_w, scr_h) = if hdc != 0 {
        let w = gdi32::GetDeviceCaps(hdc, HORZRES);
        let h = gdi32::GetDeviceCaps(hdc, VERTRES);
        window::ReleaseDC(hwnd, hdc);
        (w, h)
    } else {
        (0, 0)
    };

    let mut x = rc_parent.left.saturating_add((par_w - wnd_w) / 2);
    if x < 0 {
        x = 0;
    } else if x.saturating_add(wnd_w) > scr_w {
        x = scr_w.saturating_sub(wnd_w);
    }

    let mut y = rc_parent.top.saturating_add((par_h - wnd_h) / 2);
    if y < 0 {
        y = 0;
    } else if y.saturating_add(wnd_h) > scr_h {
        y = scr_h.saturating_sub(wnd_h);
    }

    window::SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPhase {
    Init,
    Open,
    Confirming,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AssocOutcome {
    Pending,
    Accepted,
    Declined,
    Failed(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    PushButton,
    CheckBox,
}

struct AssocDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    prompt_win: RefCell<Option<Arc<window::Window>>>,
    chk_win: RefCell<Option<Arc<window::Window>>>,
    yes_win: RefCell<Option<Arc<window::Window>>>,
    no_win: RefCell<Option<Arc<window::Window>>>,
    require_native: bool,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    outcome: Cell<AssocOutcome>,
}

static NEXT_ASSOC_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static IN_ASSOC_DIALOG: Cell<bool> = const { Cell::new(false) };
    static ACTIVE_ASSOC_DLGS: RefCell<Vec<Rc<AssocDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_ASSOC_DIALOG.set(false);
    }
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_ASSOC_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

fn button_style_matches(style: u32, kind: Option<ButtonKind>) -> bool {
    match kind {
        None => true,
        Some(ButtonKind::PushButton) => (style & BS_TYPEMASK) <= BS_DEFPUSHBUTTON,
        Some(ButtonKind::CheckBox) => (style & BS_TYPEMASK) == BS_AUTOCHECKBOX,
    }
}

unsafe fn capture_control(
    hdlg: HWND,
    id: i32,
    class_name: &str,
    expected_wndproc: usize,
    btn_kind: Option<ButtonKind>,
    require_native: bool,
) -> Result<Arc<window::Window>, u32> {
    let ctrl_hwnd = dialog::GetDlgItem(hdlg, id);
    let Some(w) = window::get(ctrl_hwnd as usize).filter(|w| {
        let d = w.data();
        w.tid == teb::thread_id()
            && w.class.system
            && w.class.name.eq_ignore_ascii_case(class_name)
            && d.parent == hdlg as usize
            && d.id == id as usize
            && !d.destroying
            && d.wndproc == expected_wndproc
            && button_style_matches(d.style, btn_kind)
    }) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    if require_native && !w.data().native_control {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }
    Ok(w)
}

impl AssocDialogSession {
    fn disarm(&self) {
        self.phase.set(DialogPhase::Closed);
    }

    unsafe fn fail(&self, hdlg: HWND, code: u32) {
        if self.phase.get() == DialogPhase::Closed {
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.outcome.set(AssocOutcome::Failed(code));
        self.ended_by_us.set(false);
        if !hdlg.is_null() {
            dialog::EndDialog(hdlg, -1);
        }
    }

    fn verify_dialog_live(&self, hdlg: HWND) -> Option<Arc<window::Window>> {
        if hdlg.is_null() || self.hwnd.get() != hdlg as usize {
            return None;
        }
        let expected = self.dlg_win.borrow().clone()?;
        let live = window::get(hdlg as usize)?;
        if !Arc::ptr_eq(&live, &expected) || live.tid != teb::thread_id() {
            return None;
        }
        let d = live.data();
        if d.destroying || d.wndproc != user32::WNDPROC_HANDLE_DEF_DLG_W {
            return None;
        }
        drop(d);
        Some(live)
    }

    fn dialog_is_visible(&self, hdlg: HWND) -> bool {
        self.verify_dialog_live(hdlg)
            .is_some_and(|w| w.data().visible)
    }

    unsafe fn verify_control(
        &self,
        hdlg: HWND,
        id: i32,
        class_name: &str,
        expected_wndproc: usize,
        btn_kind: Option<ButtonKind>,
        require_native: bool,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_dialog_live(hdlg)?;
        let expected = slot.borrow().clone()?;
        let ctrl_hwnd = dialog::GetDlgItem(hdlg, id);
        if ctrl_hwnd.is_null() || ctrl_hwnd as usize != expected.hwnd {
            return None;
        }
        let live = window::get(ctrl_hwnd as usize)?;
        if !Arc::ptr_eq(&live, &expected)
            || live.tid != teb::thread_id()
            || !live.class.system
            || !live.class.name.eq_ignore_ascii_case(class_name)
        {
            return None;
        }
        let d = live.data();
        if d.parent != hdlg as usize
            || d.id != id as usize
            || d.destroying
            || d.wndproc != expected_wndproc
            || !button_style_matches(d.style, btn_kind)
            || (require_native && !d.native_control)
        {
            return None;
        }
        Some(ctrl_hwnd)
    }

    unsafe fn verify_push_button(
        &self,
        hdlg: HWND,
        id: i32,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_control(
            hdlg,
            id,
            "Button",
            user32::WNDPROC_HANDLE_BUTTON,
            Some(ButtonKind::PushButton),
            self.require_native,
            slot,
        )
    }

    unsafe fn verify_all_controls(&self, hdlg: HWND) -> Option<HWND> {
        self.verify_control(
            hdlg,
            IDC_STATIC_PROMPT,
            "Static",
            user32::WNDPROC_HANDLE_STATIC,
            None,
            false,
            &self.prompt_win,
        )?;
        let chk = self.verify_control(
            hdlg,
            IDC_CHECK_ASSOCIATIONS,
            "Button",
            user32::WNDPROC_HANDLE_BUTTON,
            Some(ButtonKind::CheckBox),
            self.require_native,
            &self.chk_win,
        )?;
        self.verify_push_button(hdlg, IDYES, &self.yes_win)?;
        self.verify_push_button(hdlg, IDNO, &self.no_win)?;
        Some(chk)
    }
}

/// Retail `AssociationDialogProc` (`0xbe990..0xbeb30`) for dialog `0x1160`.
unsafe extern "win64" fn association_dialog_proc(
    hdlg: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_ASSOC_DLGS.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0 && s.phase.get() == DialogPhase::Init)
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hdlg as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::GETMINMAXINFO => {
            if session.verify_dialog_live(hdlg).is_some() && lp != 0 {
                let mut rc = RECT::default();
                if window::GetWindowRect(hdlg, &mut rc) != FALSE && guest::valid(lp as usize, 40, true)
                {
                    let base = lp as *mut i32;
                    let w = rc.right.saturating_sub(rc.left);
                    let h = rc.bottom.saturating_sub(rc.top);
                    write_unaligned(base.add(2), w);
                    write_unaligned(base.add(3), h);
                    write_unaligned(base.add(4), rc.left);
                    write_unaligned(base.add(5), rc.top);
                    return 1;
                }
            }
            0
        }
        wm::INITDIALOG => {
            let Some(dlg_win) = window::get(hdlg as usize).filter(|w| {
                let d = w.data();
                w.tid == teb::thread_id()
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEF_DLG_W
            }) else {
                session.disarm();
                return 0;
            };
            session.hwnd.set(hdlg as usize);
            *session.dlg_win.borrow_mut() = Some(dlg_win);

            let prompt_win = match capture_control(
                hdlg,
                IDC_STATIC_PROMPT,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
                None,
                false,
            ) {
                Ok(w) => w,
                Err(code) => {
                    session.fail(hdlg, code);
                    return 0;
                }
            };
            let chk_win = match capture_control(
                hdlg,
                IDC_CHECK_ASSOCIATIONS,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::CheckBox),
                session.require_native,
            ) {
                Ok(w) => w,
                Err(code) => {
                    session.fail(hdlg, code);
                    return 0;
                }
            };
            let yes_win = match capture_control(
                hdlg,
                IDYES,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::PushButton),
                session.require_native,
            ) {
                Ok(w) => w,
                Err(code) => {
                    session.fail(hdlg, code);
                    return 0;
                }
            };
            let no_win = match capture_control(
                hdlg,
                IDNO,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::PushButton),
                session.require_native,
            ) {
                Ok(w) => w,
                Err(code) => {
                    session.fail(hdlg, code);
                    return 0;
                }
            };

            *session.prompt_win.borrow_mut() = Some(prompt_win);
            *session.chk_win.borrow_mut() = Some(chk_win);
            *session.yes_win.borrow_mut() = Some(yes_win);
            *session.no_win.borrow_mut() = Some(no_win);

            center_window(hdlg, window::GetDesktopWindow());
            if session.phase.get() != DialogPhase::Init {
                return 0;
            }
            let Some(chk) = session.verify_all_controls(hdlg) else {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
                return 0;
            };

            if IsOS(OS_WIN2000ORGREATER) != 0 {
                let main_w = to_wide_z(IE_MAIN_KEY_A);
                let showed_w = to_wide_z("ShowedCheckBrowser");
                if shlwapi::SHRegGetBoolUSValueW(main_w.as_ptr(), showed_w.as_ptr(), FALSE, FALSE)
                    == FALSE
                {
                    message::SendMessageW(chk, wm::BM_SETCHECK, 0, 0);
                    if session.phase.get() != DialogPhase::Init {
                        return 0;
                    }
                    if session.verify_all_controls(hdlg).is_none() {
                        session.fail(hdlg, err::ERROR_INVALID_DATA);
                        return 0;
                    }
                    let yes_w = to_wide_z("Yes");
                    let _ = shlwapi::SHRegSetUSValueW(
                        main_w.as_ptr(),
                        showed_w.as_ptr(),
                        REG_SZ,
                        yes_w.as_ptr().cast(),
                        (yes_w.len() * 2) as u32,
                        SHREGSET_HKCU | SHREGSET_FORCE_HKCU,
                    );
                    session.phase.set(DialogPhase::Open);
                    return 1;
                }
            }
            let checked = is_check_associations_on() as WPARAM;
            message::SendMessageW(chk, wm::BM_SETCHECK, checked, 0);
            if session.phase.get() != DialogPhase::Init {
                return 0;
            }
            if session.verify_all_controls(hdlg).is_none() {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
                return 0;
            }
            session.phase.set(DialogPhase::Open);
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xffff) as i32;
            let notify = (wp >> 16) as usize;
            if notify != 0 || !matches!(id, IDYES | IDNO) {
                return 0;
            }
            if session.phase.get() != DialogPhase::Open || !session.dialog_is_visible(hdlg) {
                return 0;
            }
            let slot = if id == IDYES {
                &session.yes_win
            } else {
                &session.no_win
            };
            let Some(target) = session.verify_push_button(hdlg, id, slot) else {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
                return 1;
            };
            if lp as usize != target as usize {
                return 0;
            }
            if window::IsWindowEnabled(target) == FALSE || window::IsWindowVisible(target) == FALSE
            {
                return 0;
            }
            let Some(chk) = session.verify_all_controls(hdlg) else {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
                return 1;
            };

            session.phase.set(DialogPhase::Confirming);
            let checked = message::SendMessageW(chk, wm::BM_GETCHECK, 0, 0) != 0;
            if session.phase.get() != DialogPhase::Confirming
                || !session.dialog_is_visible(hdlg)
                || session.verify_all_controls(hdlg).is_none()
            {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
                return 1;
            }

            let outcome = if id == IDYES {
                AssocOutcome::Accepted
            } else {
                AssocOutcome::Declined
            };
            // Lock active session outcome before registry write and EndDialog callbacks.
            session.phase.set(DialogPhase::Closed);
            session.outcome.set(outcome);
            session.ended_by_us.set(true);
            set_check_associations(checked);
            dialog::EndDialog(hdlg, id as isize);
            1
        }
        wm::SHOWWINDOW => {
            if wp == 0 && session.phase.get() != DialogPhase::Closed {
                session.fail(hdlg, err::ERROR_INVALID_DATA);
            }
            0
        }
        wm::WINDOWPOSCHANGING | wm::WINDOWPOSCHANGED => {
            if lp != 0
                && session.phase.get() != DialogPhase::Closed
                && guest::valid(lp as usize, size_of::<window::WINDOWPOS>(), false)
            {
                let wpos = read_unaligned(lp as *const window::WINDOWPOS);
                if (wpos.flags & window::SWP_HIDEWINDOW) != 0 {
                    session.fail(hdlg, err::ERROR_INVALID_DATA);
                }
            }
            0
        }
        wm::DESTROY => {
            if session.phase.get() != DialogPhase::Closed {
                session.disarm();
            }
            0
        }
        wm::NCDESTROY => {
            if session.phase.get() != DialogPhase::Closed {
                session.disarm();
            }
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

fn is_interactive_gui() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_str_z(bytes: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        if unit != 0 {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

/// Builds an in-memory Win32 `DLGTEMPLATE` matching `shdoclc.dll` dialog
/// `0x1160` (`4448`) with static prompt, checkbox `0x1161`, `IDYES` (`6`),
/// and `IDNO` (`7`).
fn build_association_dialog_template() -> Vec<u8> {
    let dialog_style = ws::POPUP | ws::CAPTION | DS_MODALFRAME | DS_CENTER;
    let ex_style = ws::EX_DLGMODALFRAME;
    let cdit = 4u16;

    let mut bytes = Vec::with_capacity(512);
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, 260, 88, 0, 0]);
    push_str_z(&mut bytes, "Internet Explorer");

    let mut add_item = |class: u16, id: i32, extra: u32, rect: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xffff, class]);
        push_str_z(&mut bytes, title);
        push_words(&mut bytes, &[0]);
    };

    add_item(
        CLASS_STATIC,
        IDC_STATIC_PROMPT,
        0,
        [10, 10, 240, 24],
        "Internet Explorer is not currently your default browser. Would you like to make it your default browser?",
    );
    add_item(
        CLASS_BUTTON,
        IDC_CHECK_ASSOCIATIONS,
        ws::TABSTOP | BS_AUTOCHECKBOX,
        [10, 42, 240, 12],
        "&Always perform this check when starting Internet Explorer.",
    );
    add_item(
        CLASS_BUTTON,
        IDYES,
        ws::TABSTOP | BS_DEFPUSHBUTTON,
        [146, 64, 50, 14],
        "&Yes",
    );
    add_item(
        CLASS_BUTTON,
        IDNO,
        ws::TABSTOP | BS_PUSHBUTTON,
        [200, 64, 50, 14],
        "&No",
    );

    bytes
}

/// Historical WS03 SP2 x64 `shdocvw.dll` ordinal `#175`
/// (`DetectAndFixAssociations`, RVA `0xbf520`, ordinal-only `-noname`).
///
/// `void WINAPI DetectAndFixAssociations(void)`
pub(super) unsafe extern "win64" fn detect_and_fix_associations() {
    if IN_ASSOC_DIALOG.replace(true) {
        teb::set_last_error(ERROR_BUSY);
        return;
    }
    let _reentry = ReentrancyGuard;

    if !is_check_associations_on() {
        return;
    }
    if is_ie_default_browser() {
        return;
    }
    let interactive = is_interactive_gui();
    if !interactive && !ui::has_modal_driver() {
        log::warn!(
            "DetectAndFixAssociations: non-interactive headless session -> skipping modal prompt (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)"
        );
        teb::set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return;
    }

    let token = NEXT_ASSOC_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(AssocDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        prompt_win: RefCell::new(None),
        chk_win: RefCell::new(None),
        yes_win: RefCell::new(None),
        no_win: RefCell::new(None),
        require_native: interactive,
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        outcome: Cell::new(AssocOutcome::Pending),
    });
    ACTIVE_ASSOC_DLGS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _session_guard = SessionGuard(token);

    let proc = register_typed_host_wndproc(association_dialog_proc);
    let template = build_association_dialog_template();
    let dlg_ret =
        dialog::DialogBoxIndirectParamW(null_mut(), template.as_ptr(), null_mut(), proc, token as LPARAM);

    match (dlg_ret, session.ended_by_us.get(), session.outcome.get()) {
        (ret, true, AssocOutcome::Accepted) if ret == IDYES as isize => {
            let _ = install_browser_associations();
        }
        (ret, true, AssocOutcome::Declined) if ret == IDNO as isize => {}
        (_, _, AssocOutcome::Failed(code)) => {
            teb::set_last_error(code);
        }
        _ => {
            teb::set_last_error(err::ERROR_INVALID_DATA);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use super::super::search94::sh_is_registered_client;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegOverridePredefKey,
    };
    use crate::kernel32::memory::{GetProcessHeap, HeapFree, HeapSize};
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::shlwapi::AssocQueryStringW;
    use crate::types::TRUE;
    use crate::user32::{class, defproc};
    use std::sync::{Mutex, MutexGuard};

    static REGISTRY_SANDBOX_LOCK: Mutex<()> = Mutex::new(());

    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const REG_OPTION_NON_VOLATILE: u32 = 0;
    const REG_OPTION_VOLATILE: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 0x0002;
    const RRF_RT_REG_EXPAND_SZ: u32 = 0x0004;
    const RRF_RT_REG_DWORD: u32 = 0x0010;
    const RRF_NOEXPAND: u32 = 0x1000_0000;

    pub(in crate::misc::shdocvw) struct RegistrySandbox {
        base_name: Vec<u16>,
        hkcr: HANDLE,
        hkcu: HANDLE,
        hklm: HANDLE,
        _lock: MutexGuard<'static, ()>,
    }

    impl RegistrySandbox {
        pub(in crate::misc::shdocvw) unsafe fn new(tag: &str) -> Self {
            let lock = REGISTRY_SANDBOX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let base = format!("PortTestsShdocvw450_{tag}");
            let base_name = to_wide_z(&base);
            let mut root: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    base_name.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut root,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let mut hkcr: HANDLE = null_mut();
            let mut hkcu: HANDLE = null_mut();
            let mut hklm: HANDLE = null_mut();
            for (sub, dst) in [("HKCR", &mut hkcr), ("HKCU", &mut hkcu), ("HKLM", &mut hklm)] {
                let w = to_wide_z(sub);
                assert_eq!(
                    RegCreateKeyExW(
                        root,
                        w.as_ptr(),
                        0,
                        null_mut(),
                        REG_OPTION_NON_VOLATILE,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        dst,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
            }
            RegCloseKey(root);
            assert_eq!(RegOverridePredefKey(HKEY_CLASSES_ROOT, hkcr), err::ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, hkcu), err::ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(HKEY_LOCAL_MACHINE, hklm), err::ERROR_SUCCESS);
            Self {
                base_name,
                hkcr,
                hkcu,
                hklm,
                _lock: lock,
            }
        }
    }

    impl Drop for RegistrySandbox {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_CLASSES_ROOT, null_mut());
                let _ = RegOverridePredefKey(HKEY_CURRENT_USER, null_mut());
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut());
                if !self.hkcr.is_null() {
                    RegCloseKey(self.hkcr);
                }
                if !self.hkcu.is_null() {
                    RegCloseKey(self.hkcu);
                }
                if !self.hklm.is_null() {
                    RegCloseKey(self.hklm);
                }
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, self.base_name.as_ptr());
            }
        }
    }

    unsafe fn set_sz(root: HANDLE, sub: &str, name: Option<&str>, val: &str) {
        let sub_w = to_wide_z(sub);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut(),
            ),
            err::ERROR_SUCCESS
        );
        let name_w = name.map(to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let val_w = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                hk,
                name_ptr,
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            err::ERROR_SUCCESS
        );
        RegCloseKey(hk);
    }

    unsafe fn create_empty_key(root: HANDLE, sub: &str) {
        let sub_w = to_wide_z(sub);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut(),
            ),
            err::ERROR_SUCCESS
        );
        RegCloseKey(hk);
    }

    unsafe fn get_sz(root: HANDLE, sub: &str, name: Option<&str>) -> Option<String> {
        let sub_w = to_wide_z(sub);
        let name_w = name.map(to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let mut buf = [0u16; 512];
        let mut cb = (buf.len() * 2) as u32;
        let rc = RegGetValueW(
            root,
            sub_w.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut cb,
        );
        if rc != err::ERROR_SUCCESS {
            return None;
        }
        let units = (cb as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..units.min(buf.len())]))
    }

    unsafe fn get_dword(root: HANDLE, sub: &str, name: &str) -> Option<u32> {
        let sub_w = to_wide_z(sub);
        let name_w = to_wide_z(name);
        let mut val = 0u32;
        let mut cb = 4u32;
        let rc = RegGetValueW(
            root,
            sub_w.as_ptr(),
            name_w.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            std::ptr::addr_of_mut!(val).cast(),
            &mut cb,
        );
        (rc == err::ERROR_SUCCESS && cb == 4).then_some(val)
    }

    unsafe fn query_assoc_str(kind: u32, assoc: &str, extra: Option<&str>) -> Option<String> {
        let assoc_w = to_wide_z(assoc);
        let extra_w = extra.map(to_wide_z);
        let extra_ptr = extra_w.as_ref().map_or(null(), |v| v.as_ptr());
        let mut buf = [0u16; 512];
        let mut cch = buf.len() as u32;
        let hr = AssocQueryStringW(
            0,
            kind,
            assoc_w.as_ptr(),
            extra_ptr,
            buf.as_mut_ptr(),
            &mut cch,
        );
        if hr < 0 {
            return None;
        }
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    thread_local! {
        static DRIVER_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const {
            RefCell::new(Vec::new())
        };
    }

    unsafe extern "win64" fn test_driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const ui::CWPSTRUCT).read_unaligned();
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDC_CHECK_ASSOCIATIONS).is_null() {
                    let step = DRIVER_STEPS.with(|q| {
                        let mut list = q.borrow_mut();
                        if list.is_empty() {
                            None
                        } else {
                            Some(list.remove(0))
                        }
                    });
                    if let Some(action) = step {
                        action(hdlg);
                    }
                }
            }
        }
        ui::CallNextHookEx(0, code, wp, lp)
    }

    struct HookGuard(usize);
    impl Drop for HookGuard {
        fn drop(&mut self) {
            DRIVER_STEPS.with(|q| q.borrow_mut().clear());
            if self.0 != 0 {
                unsafe {
                    ui::UnhookWindowsHookEx(self.0);
                }
            }
        }
    }

    #[test]
    fn retail_tables_counts_and_strings_match_ws03() {
        assert_eq!(REGSET_COMMON_0.len(), 56);
        assert_eq!(REGSET_COMMON_1.len(), 4);
        assert_eq!(REGSET_BROWSERONLY.len(), 34);
        assert_eq!(REGSET_INTEGRATED.len(), 57);
        assert_eq!(REGSET_NT5_UPGRADE.len(), 1);
        assert_eq!(REGSET_STARTMENU_HKLM.len(), 2);
        assert_eq!(REGSET_STARTMENU_HKCU.len(), 2);
        assert_eq!(retail_shdocvw_string(0x350), Some("URL:HyperText Transfer Protocol"));
        assert_eq!(retail_shdocvw_string(0x35a), Some("Internet Shortcut"));
        assert_eq!(retail_shdocvw_string(0x35d), Some("&Open"));
        assert_eq!(retail_shdocvw_string(0x35e), Some("Open in S&ame Window"));
    }

    #[test]
    fn headless_refuses_modal_without_driver_and_respects_check_associations_no() {
        unsafe {
            let _sb = RegistrySandbox::new("headless");
            create_empty_key(HKEY_CURRENT_USER, IE_MAIN_KEY_A);

            teb::set_last_error(0);
            detect_and_fix_associations();
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("ShowedCheckBrowser")), None);
            assert_eq!(get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations")), None);
            assert_eq!(get_sz(HKEY_CLASSES_ROOT, "http", None), None);
            assert!(!is_ie_default_browser());

            // A hook registered on another thread must NOT unlock the current thread.
            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let cur_tid = GetCurrentThreadId();
            let other_tid = if cur_tid == u32::MAX { 1 } else { cur_tid + 1 };
            let foreign_hhk =
                ui::SetWindowsHookExW(ui::WH_CALLWNDPROC, hook_proc, null_mut(), other_tid);
            assert_ne!(foreign_hhk, 0);
            let _foreign_guard = HookGuard(foreign_hhk);
            teb::set_last_error(0);
            detect_and_fix_associations();
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("ShowedCheckBrowser")), None);
            assert!(!is_ie_default_browser());

            // Check_Associations = "nO" short-circuits before modal prompt.
            set_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations"), "nO");
            teb::set_last_error(0);
            detect_and_fix_associations();
            assert_eq!(teb::last_error(), 0);
            assert_eq!(get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("ShowedCheckBrowser")), None);
        }
    }

    #[test]
    fn modal_first_run_checkbox_showed_idno_then_idyes_and_consumers() {
        unsafe {
            let _sb = RegistrySandbox::new("modal");
            create_empty_key(HKEY_CURRENT_USER, IE_MAIN_KEY_A);
            set_sz(HKEY_CURRENT_USER, START_MENU_INTERNET_KEY, None, "OtherBrowser");
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_WOW64,
                None,
                r"C:\Program Files (x86)\Internet Explorer\iexplore.exe",
            );
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_NATIVE,
                None,
                r"C:\Program Files\Internet Explorer\iexplore.exe",
            );

            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            // 1. First run: ShowedCheckBrowser absent -> checkbox 0x1161 starts unchecked,
            // ShowedCheckBrowser written as "Yes", clicking IDNO writes Check_Associations="No"
            // and leaves associations untouched.
            let first_obs = Rc::new(RefCell::new((0usize, -1isize, Option::<String>::None)));
            let obs1 = Rc::clone(&first_obs);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let chk = dialog::GetDlgItem(hdlg, IDC_CHECK_ASSOCIATIONS);
                    let state = message::SendMessageW(chk, wm::BM_GETCHECK, 0, 0);
                    let showed = get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("ShowedCheckBrowser"));
                    *obs1.borrow_mut() = (1, state, showed);
                    let no_btn = dialog::GetDlgItem(hdlg, IDNO);
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert_eq!(first_obs.borrow().0, 1);
            assert_eq!(first_obs.borrow().1, 0, "first run checkbox must start unchecked");
            assert_eq!(first_obs.borrow().2.as_deref(), Some("Yes"));
            assert_eq!(
                get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations")).as_deref(),
                Some("No")
            );
            assert!(!is_ie_default_browser());
            assert_eq!(
                get_sz(HKEY_CURRENT_USER, START_MENU_INTERNET_KEY, None).as_deref(),
                Some("OtherBrowser")
            );

            // 2. Subsequent call while Check_Associations="No" must not prompt.
            let skipped = Rc::new(RefCell::new(0usize));
            let skip_c = Rc::clone(&skipped);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    *skip_c.borrow_mut() += 1;
                    let no_btn = dialog::GetDlgItem(hdlg, IDNO);
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert_eq!(*skipped.borrow(), 0);
            DRIVER_STEPS.with(|q| q.borrow_mut().clear());

            // 3. Re-enable Check_Associations="Yes" with ShowedCheckBrowser="Yes":
            // checkbox 0x1161 must start checked; clicking IDYES installs all associations.
            set_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations"), "Yes");
            let second_obs = Rc::new(RefCell::new((0usize, -1isize)));
            let obs2 = Rc::clone(&second_obs);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let chk = dialog::GetDlgItem(hdlg, IDC_CHECK_ASSOCIATIONS);
                    let state = message::SendMessageW(chk, wm::BM_GETCHECK, 0, 0);
                    *obs2.borrow_mut() = (1, state);
                    let yes_btn = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert_eq!(second_obs.borrow().0, 1);
            assert_eq!(second_obs.borrow().1, 1, "subsequent run checkbox must reflect Check_Associations");
            assert_eq!(
                get_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations")).as_deref(),
                Some("Yes")
            );
            assert!(is_ie_default_browser());

            // Verify registry values and positive guest consumers.
            assert_eq!(get_dword(HKEY_CLASSES_ROOT, "http", "EditFlags"), Some(2));
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"http\DefaultIcon", None).as_deref(),
                Some(r"%SystemRoot%\system32\url.dll,0")
            );
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"htmlfile\DefaultIcon", None).as_deref(),
                Some(r"C:\Program Files (x86)\Internet Explorer\iexplore.exe,1")
            );
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"mhtmlfile\DefaultIcon", None).as_deref(),
                Some(r"C:\Program Files (x86)\Internet Explorer\iexplore.exe,22")
            );
            assert_eq!(
                get_sz(
                    HKEY_CLASSES_ROOT,
                    r"CLSID\{0002DF01-0000-0000-C000-000000000046}\LocalServer32",
                    None,
                )
                .as_deref(),
                Some(r#""C:\Program Files\Internet Explorer\iexplore.exe""#)
            );
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"telnet\shell\open\command", None).as_deref(),
                Some("rundll32.exe url.dll,TelnetProtocolHandler %l")
            );
            assert_eq!(
                get_sz(HKEY_LOCAL_MACHINE, START_MENU_INTERNET_KEY, None).as_deref(),
                Some("IEXPLORE.EXE")
            );
            assert_eq!(get_sz(HKEY_CURRENT_USER, START_MENU_INTERNET_KEY, None), None);

            assert_eq!(
                query_assoc_str(1 /* ASSOCSTR_COMMAND */, "http", Some("open")).as_deref(),
                Some(r#""C:\Program Files (x86)\Internet Explorer\iexplore.exe" -nohome"#)
            );
            assert_eq!(
                query_assoc_str(1 /* ASSOCSTR_COMMAND */, ".htm", None).as_deref(),
                Some(r#""C:\Program Files (x86)\Internet Explorer\iexplore.exe" %1"#)
            );
            assert_eq!(
                query_assoc_str(3 /* ASSOCSTR_FRIENDLYDOCNAME */, ".url", None).as_deref(),
                Some("Internet Shortcut")
            );
            assert_eq!(
                query_assoc_str(9 /* ASSOCSTR_DDEAPPLICATION */, "http", Some("open")).as_deref(),
                Some("IExplore")
            );
            assert_eq!(
                query_assoc_str(10 /* ASSOCSTR_DDETOPIC */, "http", Some("open")).as_deref(),
                Some("WWW_OpenURL")
            );
            assert_eq!(
                query_assoc_str(14 /* ASSOCSTR_CONTENTTYPE */, ".htm", None).as_deref(),
                Some("text/html")
            );
            assert_eq!(
                sh_is_registered_client(to_wide_z("StartMenuInternet").as_ptr()),
                TRUE
            );

            // 4. Repeat call when already default browser must not prompt.
            let repeat_hits = Rc::new(RefCell::new(0usize));
            let rep_c = Rc::clone(&repeat_hits);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    *rep_c.borrow_mut() += 1;
                    let no_btn = dialog::GetDlgItem(hdlg, IDNO);
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert_eq!(*repeat_hits.borrow(), 0);
        }
    }

    #[test]
    fn check_exist_only_nt5_upgrade_browseronly_and_hkcu_fallback() {
        unsafe {
            let _sb = RegistrySandbox::new("variants");
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_WOW64,
                None,
                r"C:\Program Files (x86)\Internet Explorer\iexplore.exe",
            );
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_NATIVE,
                None,
                r"C:\Program Files\Internet Explorer\iexplore.exe",
            );
            // Existing mailto command must be preserved (flags 0x02), while empty
            // telnet default (cb == 1) must be replaced.
            set_sz(HKEY_CLASSES_ROOT, r"mailto\shell\open\command", None, r"C:\Mail\custom.exe %1");
            set_sz(HKEY_CLASSES_ROOT, "telnet", None, "");

            assert!(install_browser_associations());
            assert!(is_ie_default_browser());
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"mailto\shell\open\command", None).as_deref(),
                Some(r"C:\Mail\custom.exe %1")
            );
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, "telnet", None).as_deref(),
                Some("URL:Telnet Protocol")
            );

            // NT5 upgrade: migicons.exe matches and repairs InternetShortcut\DefaultIcon.
            set_sz(
                HKEY_CLASSES_ROOT,
                r"InternetShortcut\DefaultIcon",
                None,
                r"C:\Windows\migicons.exe,0",
            );
            assert!(is_ie_default_browser());
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, r"InternetShortcut\DefaultIcon", None).as_deref(),
                Some(r"%SystemRoot%\system32\url.dll,0")
            );

            // Browser-only (platform 1) regset 0x1627a0 install + check.
            assert!(install_reg_assoc(PLATFORM_BROWSERONLY, false));
            assert!(is_ie_default_browser_for_platform(PLATFORM_BROWSERONLY));
            assert_eq!(
                get_sz(HKEY_CLASSES_ROOT, "file", None).as_deref(),
                Some("URL:File Protocol")
            );
            assert_eq!(
                get_sz(
                    HKEY_CLASSES_ROOT,
                    r"CLSID\{FBF23B42-E3F0-101B-8488-00AA003E56F8}\shell\open\command",
                    None,
                )
                .as_deref(),
                Some(r#""C:\Program Files (x86)\Internet Explorer\iexplore.exe""#)
            );

            // HKLM write failure (volatile HKLM override) falls back to HKCU StartMenuInternet.
            let vol_name = to_wide_z("VolatileHklmFallback");
            let mut vol_hklm: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    vol_name.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut vol_hklm,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(HKEY_LOCAL_MACHINE, vol_hklm), err::ERROR_SUCCESS);
            assert!(install_after_confirmation(false));
            assert_eq!(
                get_sz(HKEY_CURRENT_USER, START_MENU_INTERNET_KEY, None).as_deref(),
                Some("IEXPLORE.EXE")
            );
            assert_eq!(
                get_sz(HKEY_LOCAL_MACHINE, START_MENU_INTERNET_KEY, None),
                None
            );
            let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, _sb.hklm);
            RegCloseKey(vol_hklm);
        }
    }

    thread_local! {
        static SETTING_OBS: RefCell<(usize, usize, bool, u32)> = const {
            RefCell::new((0, 0, false, 0))
        };
    }

    unsafe extern "win64" fn setting_change_probe_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_SETTINGCHANGE && lp != 0 {
            let heap = GetProcessHeap();
            let sz = HeapSize(heap, 0, lp as *const c_void);
            let free_rejected = HeapFree(heap, 0, lp as *mut c_void) == FALSE;
            let text = crate::strings::read_wide_z(lp as *const u16, 128);
            if text.eq_ignore_ascii_case(START_MENU_INTERNET_KEY) {
                // Re-entering DetectAndFixAssociations inside WM_SETTINGCHANGE must fail ERROR_BUSY.
                teb::set_last_error(0);
                detect_and_fix_associations();
                let re_err = teb::last_error();
                SETTING_OBS.with(|obs| {
                    let mut st = obs.borrow_mut();
                    st.0 += 1;
                    st.1 = sz;
                    st.2 = free_rejected;
                    st.3 = re_err;
                });
            }
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn rejects_direct_enddialog_forged_command_reentry_and_uses_process_view_broadcast() {
        unsafe {
            let _sb = RegistrySandbox::new("hardening");
            create_empty_key(HKEY_CURRENT_USER, IE_MAIN_KEY_A);
            set_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("ShowedCheckBrowser"), "Yes");
            set_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations"), "Yes");
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_WOW64,
                None,
                r"C:\Program Files (x86)\Internet Explorer\iexplore.exe",
            );
            set_sz(
                HKEY_LOCAL_MACHINE,
                APP_PATHS_IE_NATIVE,
                None,
                r"C:\Program Files\Internet Explorer\iexplore.exe",
            );

            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            // 1. Direct EndDialog(hdlg, IDYES) bypass must NOT install associations.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    dialog::EndDialog(hdlg, IDYES as isize);
                }));
            });
            teb::set_last_error(0);
            detect_and_fix_associations();
            assert_eq!(teb::last_error(), err::ERROR_INVALID_DATA);
            assert!(!is_ie_default_browser());
            assert_eq!(get_sz(HKEY_CLASSES_ROOT, ".htm", None), None);

            // 2. Same-thread reentry inside hook returns ERROR_BUSY, and forged WM_COMMANDs
            //    (null lParam, mismatched lParam, non-zero notify code, disabled IDYES) are ignored.
            let reentry_err = Rc::new(Cell::new(0u32));
            let re_c = Rc::clone(&reentry_err);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    teb::set_last_error(0);
                    detect_and_fix_associations();
                    re_c.set(teb::last_error());

                    let yes_btn = dialog::GetDlgItem(hdlg, IDYES);
                    let no_btn = dialog::GetDlgItem(hdlg, IDNO);
                    assert!(!yes_btn.is_null() && !no_btn.is_null());

                    // Forged: null control HWND, wrong control HWND, non-zero notify code.
                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, 0);
                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, no_btn as LPARAM);
                    message::PostMessageW(
                        hdlg,
                        wm::COMMAND,
                        ((1usize << 16) | (IDYES as usize)) as WPARAM,
                        yes_btn as LPARAM,
                    );
                    // Disable IDYES then forge matching command -> must be ignored.
                    window::EnableWindow(yes_btn, FALSE);
                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, yes_btn as LPARAM);
                    // Legitimate IDNO click closes cleanly without installing.
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert_eq!(reentry_err.get(), ERROR_BUSY);
            assert!(!is_ie_default_browser());
            assert_eq!(get_sz(HKEY_CLASSES_ROOT, ".htm", None), None);

            // 3. WM_SETTINGCHANGE broadcast uses a ProcessView buffer (HeapSize matches,
            //    guest HeapFree rejected) and reentry during broadcast returns ERROR_BUSY.
            set_sz(HKEY_CURRENT_USER, IE_MAIN_KEY_A, Some("Check_Associations"), "Yes");
            let cls = to_wide_z("PortTestsAssoc450SettingProbe");
            let probe_proc = register_typed_host_wndproc(setting_change_probe_wndproc);
            let wc = class::WNDCLASSEX {
                cb_size: size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: probe_proc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            class::RegisterClassExW(&wc);
            let title = to_wide_z("Assoc450Probe");
            let hlisten = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hlisten.is_null());
            SETTING_OBS.with(|obs| *obs.borrow_mut() = (0, 0, false, 0));

            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    let yes_btn = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            detect_and_fix_associations();
            assert!(is_ie_default_browser());

            let expected_bytes = (START_MENU_INTERNET_KEY.encode_utf16().count() + 1) * 2;
            let (hits, sz, free_rejected, broadcast_re_err) = SETTING_OBS.with(|obs| *obs.borrow());
            assert!(hits >= 1);
            assert_eq!(sz, expected_bytes);
            assert!(free_rejected, "ProcessView must reject guest HeapFree");
            assert_eq!(broadcast_re_err, ERROR_BUSY);

            window::DestroyWindow(hlisten);
            class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
