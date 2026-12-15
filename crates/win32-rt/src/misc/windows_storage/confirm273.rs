//! Verified guest-local Win64 `windows.storage.dll!STORAGE_SHConfirmOperation`
//! export replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `STORAGE_SHConfirmOperation` (Wine 12 `windows.storage.spec`: named-only `-`,
//!   `@ stub STORAGE_SHConfirmOperation`; retail Windows 11 x64 `windows.storage.dll`
//!   `10.0.26100.863`, SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, retail ord `#557`, RVA `0x51eab0` -> `SHConfirmOperation`
//!   RVA `0x4fef58..0x4ff032`; matching public `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`).
//! - Cross-corroborated against retail Windows 11 x64 `shell32.dll` (SHA-256
//!   `79a12c14b5a6f8a9be1c0434fd08ba062991b179bb6e0d94f2ec54d622e5a94d`, matching
//!   public `shell32.pdb` SHA-256
//!   `2e480742ddc56ac5d8c1c86629123782d33861954d0c7f0bc0ec0899b60c67c6`):
//!   - `SHConfirmOperation` (`#760`, RVA `0x232f80`, tail-jump to `STORAGE_SHConfirmOperation`)
//!   - `SHELL32_CTransferConfirmation_CreateInstance` (`0x2b6020`)
//!   - `CTransferConfirmationProxy::Confirm` (`0x3a0950..0x3a0dc8`)
//!   - `CTransferConfirmation::Confirm` (`0x2e6460..0x2e65a9`)
//!   - `CTransferConfirmation::_GetDialogSettings` (`0x1b4c40..0x1b54b0`),
//!     `_SetDialog` (`0x2eade4`), `_SetResources` (`0x2eae78`),
//!     `_GetElevatedDialogSettings` (`0x2e9ba8`), `_AddItems` (`0x2e8e48`),
//!     `_AddStatus` (`0x2e8f28`), `_FormatDescriptionText` (`0x2e9740`),
//!     `_OnInitDialog` (`0x18697c`), `_OnCommand` (`0x2ea7f4`),
//!     `_OnTimer` (`0x2037d8`), `_SetupForInUseByApp` (`0x1874c4`),
//!     `_SetupForDeleteMultiple` (`0x2eaf14`), `_SetupForFileNotFound` (`0x2eb2cc`),
//!     and `_GetFileOpFromSTGOP` (`0x2e9e98`).
//!   - `CConfirmationInterrupt::_Initialize` (`0x2ea2f0`) & `_InitializeFromInterruptInfo`
//!     (`0x2ea578`), and `windows.storage.dll!CFileOperation::_Confirm` (`0x4fa1f8`)
//!     & `OpToStgOp` (`0x370644`).
//!
//! # Verified retail x64 ABI & behavioral semantics
//! - Signature:
//!   `HRESULT WINAPI STORAGE_SHConfirmOperation(const CONFIRMOP_WITH_SIZE *pco, CONFIRMATIONRESPONSE *pResponse, BOOL *pfAll)`
//! - `CONFIRMOP_WITH_SIZE` is `0x68` (104) bytes: `DWORD cbSize` (`+0x00`, must equal `0x68`,
//!   else returns `E_INVALIDARG`), 4-byte alignment pad (`+0x04`), and the `0x60` (96) byte
//!   `CONFIRMOP` payload (`+0x08..+0x68`).
//! - `CONFIRMOP` fields (offsets relative to `CONFIRMOP` start):
//!   - `+0x00`: `DWORD dwFlags` (`CONFIRM_FLAGS`)
//!   - `+0x04`: `STGOP op` (`1`=MOVE, `2`=COPY, `5`=REMOVE, `6`=RENAME, `8`=APPLYPROPERTIES, `10`=NEW)
//!   - `+0x08`: `BOOL fFolder` (item-is-folder selector for error/elevated strings)
//!   - `+0x0C`: `GUID cop` (`STCONFIRM_*` confirmation operation GUID)
//!   - `+0x1C`: `DWORD item_index` (conflict params `+0x10`)
//!   - `+0x20`: `DWORD item_total` (conflict params `+0x14`)
//!   - `+0x24`: `DWORD cItems` (`> 1` ORs `CONFIRM_FLAG_MULTIPLE_ITEMS = 0x20` into `dwFlags`)
//!   - `+0x28`: `IShellItem *psiItem`
//!   - `+0x30`: `IShellItem *psiDest`
//!   - `+0x38`: `HRESULT hrError`
//!   - `+0x40`: `LPCWSTR pszMsg` (required non-NULL when `(dwFlags & 1) ^ ((dwFlags >> 1) & 1) == 1`)
//!   - `+0x48`: `IConfirmationAutoRetry *pAutoRetry` (vtable slot 3 `GetRetryInterval`, slot 4 `ShouldRetry`)
//!   - `+0x50`: `HWND hwndOwner`
//!   - `+0x58`: `UINT cRemainingItems` (formats `RT_STRING 0x4220` onto checkbox `0x4117` when `dwFlags & 0x08`)
//! - `CONFIRMATIONRESPONSE` values (verified in `_OnCommand` `0x2ea7f4` and `CFileOperation::_Confirm` `0x4fa33d`):
//!   - `0` = `CONFRESP_YES` (`IDYES = 6`)
//!   - `1` = `CONFRESP_NO` (`IDNO = 7`)
//!   - `2` = `CONFRESP_RETRY` (`IDRETRY = 4` without in-use close, or auto-retry timer; clears `*pfAll`)
//!   - `3` = `CONFRESP_ABORT` (`IDOK = 1`)
//!   - `4` = `CONFRESP_CANCEL` (`IDCANCEL = 2`, default / `WM_CLOSE`)
//!   - `5` = `CONFRESP_KEEP_BOTH`
//!   - `7` = `CONFRESP_CONTINUE_ELEVATED` (`IDC_ELEVATE = 0x64` UAC shield button)
//!   - `8` = `CONFRESP_CLOSE_AND_RETRY` (`IDRETRY = 4` when `IFileIsInUse` reports `OF_CAP_CANCLOSE`)
//!
//! # Scope and invariants
//! - Zero invented fallback strings: description and title `RT_STRING` resources are
//!   loaded strictly from guest `shell32.dll.mui` / `shell32.dll` via the shared
//!   bounded resource reader (`undo200.rs`); missing/corrupt resources return `E_FAIL`.
//! - Zero headless auto-acceptance: non-interactive headless sessions without an
//!   active guest Win32 hook driver fail honestly with
//!   `HRESULT_FROM_WIN32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)` (`0x800705B3`).
//! - Safe unaligned guest reads/writes, `PAGE_NOACCESS` guard checking, checked COM
//!   vtable dispatch with reentrancy depth limit, monotonic modal dialog tokens
//!   (zero Rust pointers in `lParam` or `DWLP_USER`), and post-callback output
//!   pointer revalidation.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::com::{com_call_qi, com_call_release, com_call_slot, guid, Guid, IID_IShellItem2};
use crate::kernel32::process::FormatMessageW;
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32::accessible;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_POINTER, FALSE, HRESULT, HWND, LPCWSTR, S_OK, TRUE,
};
use crate::user32::{
    self, controls, cursor, dialog, input, message, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

use super::files124::GetInfoForFileInUse;
use super::undo200::{read_guest_wide_bounded, GuestStringResourceStore};

// ---------------------------------------------------------------------------
// Verified retail ABI structs, flags, and enums
// ---------------------------------------------------------------------------

const CONFIRMOP_SIZE: usize = 0x60;
const CONFIRMOP_WITH_SIZE_BYTES: usize = 0x68;

/// Verified retail `CONFIRMOP` (96 bytes = `0x60`, 8-byte aligned).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct ConfirmOp {
    dw_flags: u32,
    stg_op: u32,
    is_folder: u32,
    cop: Guid,
    item_index: u32,
    item_total: u32,
    c_items: u32,
    psi_item: *mut c_void,
    psi_dest: *mut c_void,
    hr_error: HRESULT,
    _pad1: u32,
    psz_msg: LPCWSTR,
    p_auto_retry: *mut c_void,
    hwnd_owner: HWND,
    c_remaining_items: u32,
    _pad2: u32,
}

/// Verified retail `CONFIRMOP_WITH_SIZE` (104 bytes = `0x68`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct ConfirmOpWithSize {
    cb_size: DWORD,
    _pad0: DWORD,
    op: ConfirmOp,
}

const _: () = assert!(size_of::<ConfirmOp>() == CONFIRMOP_SIZE);
const _: () = assert!(size_of::<ConfirmOpWithSize>() == CONFIRMOP_WITH_SIZE_BYTES);

// Verified `CONFIRM_FLAGS` bits (`shell32.dll` `0x2e6505`, `0x186eb4`, `0x1b4ccf`, `0x1b506c`).
const CONFIRM_FLAG_CLIP_TEXT: u32 = 0x0000_0001;
const CONFIRM_FLAG_APPLY_TO_ALL: u32 = 0x0000_0008;
const CONFIRM_FLAG_MULTIPLE_ITEMS: u32 = 0x0000_0020;
const CONFIRM_FLAG_ELEVATED: u32 = 0x0000_0040;
const CONFIRM_FLAG_CLOUD_SYNC_PROVIDER: u32 = 0x0000_0400;

// Verified `STGOP` enum (`windows.storage.dll!OpToStgOp` `0x370644`, `shell32!_GetFileOpFromSTGOP` `0x2e9e98`).
const STGOP_MOVE: u32 = 1;
const STGOP_COPY: u32 = 2;
const STGOP_REMOVE: u32 = 5;
const STGOP_RENAME: u32 = 6;
const STGOP_APPLYPROPERTIES: u32 = 8;
const STGOP_NEW: u32 = 10;

// Verified `CONFIRMATIONRESPONSE` enum (`shell32!_OnCommand` `0x2ea7f4`, `CFileOperation::_Confirm` `0x4fa33d`).
const CONFRESP_YES: u32 = 0;
const CONFRESP_NO: u32 = 1;
const CONFRESP_RETRY: u32 = 2;
const CONFRESP_ABORT: u32 = 3;
const CONFRESP_CANCEL: u32 = 4;
const CONFRESP_CONTINUE_ELEVATED: u32 = 7;
const CONFRESP_CLOSE_AND_RETRY: u32 = 8;

// Verified dialog control IDs (`shell32!_OnInitDialog` `0x18697c`, `_OnCommand` `0x2ea7f4`).
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDRETRY: i32 = 4;
const IDYES: i32 = 6;
const IDNO: i32 = 7;
const IDC_ELEVATE: i32 = 0x0064;
const IDC_ICON: i32 = 0x3009;
const IDC_APPLY_ALL: i32 = 0x4117;
const IDC_DESCRIPTION: i32 = 0x418B;
const IDC_SWITCH_TO: i32 = 0x420F;
const IDC_DO_NOT_SHOW: i32 = 0x4252;
const IDC_DESCRIPTION_LINK: i32 = 0x4260;

// Dialog template IDs (`shell32!_SetDialog` `0x2eade4`, `_GetDialogSettings` `0x1b4c40`).
const DLG_RETRY_SKIP_CANCEL: u32 = 0x4200;
const DLG_RETRY_CANCEL: u32 = 0x4201;
const DLG_YES_NO_CANCEL: u32 = 0x4202;
const DLG_YES_NO: u32 = 0x4203;
const DLG_REPLACE_STORAGE: u32 = 0x4206;
const DLG_SKIP_CANCEL: u32 = 0x4208;
const DLG_CANCEL_ONLY: u32 = 0x4209;
const DLG_CONFLICT_STATUS: u32 = 0x420A;
const DLG_IN_USE_MULTI: u32 = 0x420B;
const DLG_IN_USE_SINGLE: u32 = 0x420C;
const DLG_CONFLICT_PROXY: u32 = 0x4210;
const DLG_DISK_FULL_MULTI: u32 = 0x4211;
const DLG_DISK_FULL_SINGLE: u32 = 0x4212;
const DLG_CONFLICT_RESOLVE: u32 = 0x4216;
const DLG_OK_CANCEL: u32 = 0x4218;
const DLG_ELEVATED: u32 = 0x421A;
const DLG_RECYCLE_FULL_MULTI: u32 = 0x4227;
const DLG_RECYCLE_FULL_SINGLE: u32 = 0x4228;
const DLG_HIDDEN_JUNCTION_MULTI: u32 = 0x422B;
const DLG_HIDDEN_JUNCTION_SINGLE: u32 = 0x422C;
const DLG_CLOUD_DELETE: u32 = 0x4250;
const DLG_CLOUD_DELETE_SYNC: u32 = 0x425F;

const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;
const FORMAT_MESSAGE_ARGUMENT_ARRAY: u32 = 0x0000_2000;

const SIGDN_PARENTRELATIVEEDITING: u32 = 0x8003_1001;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

const OF_CAP_CANSWITCHTO: u32 = 0x0001;
const OF_CAP_CANCLOSE: u32 = 0x0002;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;

const MAX_GUEST_STR_CCH: usize = 4096;
const MAX_RESOURCE_CCH: usize = 4096;
const MAX_TITLE_CCH: usize = 256;
const MAX_DIALOG_STR_CCH: usize = 4095;
const MAX_ERR_MSG_CCH: usize = 0x208;
const MAX_CALLBACK_DEPTH: u32 = 16;
const AUTO_RETRY_TIMER_ID: usize = 1;

// Verified COM vtable slot indices.
const SLOT_SHELLITEM_GETPARENT: usize = 4; // +0x20
const SLOT_SHELLITEM_GETDISPLAYNAME: usize = 5; // +0x28
const SLOT_SHELLITEM2_GETSTRING: usize = 17; // +0x88
const SLOT_FILEISINUSE_GETAPPNAME: usize = 3; // +0x18
const SLOT_FILEISINUSE_GETUSAGE: usize = 4; // +0x20
const SLOT_FILEISINUSE_GETCAPABILITIES: usize = 5; // +0x28
const SLOT_FILEISINUSE_GETSWITCHTOHWND: usize = 6; // +0x30
const SLOT_FILEISINUSE_CLOSEFILE: usize = 7; // +0x38
const SLOT_AUTORETRY_GETINTERVAL: usize = 3; // +0x18
const SLOT_AUTORETRY_SHOULDRETRY: usize = 4; // +0x20

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

/// `PKEY_FileOwner` (`shell32.dll` `0x1805f3650`).
const PKEY_FILE_OWNER: PropertyKey = PropertyKey {
    fmtid: guid("9b174b34-40ff-11d2-a27e-00c04fc30871"),
    pid: 4,
};

/// `PKEY_ItemFolderPathDisplay` (`shell32.dll` `0x1805f3638`).
const PKEY_ITEM_FOLDER_PATH_DISPLAY: PropertyKey = PropertyKey {
    fmtid: guid("e3e0584c-b788-4a5a-bb20-7f5a44c9acdd"),
    pid: 6,
};

const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        0
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as HRESULT
    }
}

/// Constructs a verified retail `STCONFIRM_*` GUID (`{000000XX-0000-0000-0000-000000000000}`).
const fn stconfirm(id: u32) -> Guid {
    Guid {
        d1: id,
        d2: 0,
        d3: 0,
        d4: [0; 8],
    }
}

// Verified retail `STCONFIRM_*` GUIDs (`shell32.dll` `0x5c6078..0x5c8a80`).
const STCONFIRM_RENAME_SYSTEM_STREAM: Guid = stconfirm(0x01);
const STCONFIRM_MOVE_SYSTEM_STREAM: Guid = stconfirm(0x03);
const STCONFIRM_RECYCLE_STREAM: Guid = stconfirm(0x05);
const STCONFIRM_RECYCLE_STORAGE: Guid = stconfirm(0x06);
const STCONFIRM_RECYCLE_SYSTEM_STREAM: Guid = stconfirm(0x0B);
const STCONFIRM_RECYCLE_PROGRAM_STREAM: Guid = stconfirm(0x0F);
const STCONFIRM_REPLACE_STREAM: Guid = stconfirm(0x10);
const STCONFIRM_REPLACE_STORAGE: Guid = stconfirm(0x11);
const STCONFIRM_REPLACE_READONLY_STREAM: Guid = stconfirm(0x14);
const STCONFIRM_REPLACE_SYSTEM_STREAM: Guid = stconfirm(0x16);
const STCONFIRM_RENAME_REPLACE_STREAM: Guid = stconfirm(0x18);
const STCONFIRM_PERMANENTDELETE_STREAM: Guid = stconfirm(0x1B);
const STCONFIRM_PERMANENTDELETE_STORAGE: Guid = stconfirm(0x1C);
const STCONFIRM_PERMANENTDELETE_TOOLARGE_STREAM: Guid = stconfirm(0x1D);
const STCONFIRM_PERMANENTDELETE_TOOLARGE_STORAGE: Guid = stconfirm(0x1E);
const STCONFIRM_PERMANENTDELETE_TOOLARGE_MULTIPLE: Guid = stconfirm(0x1F);
const STCONFIRM_ENCRYPTION_LOSS_STREAM: Guid = stconfirm(0x21);
const STCONFIRM_ENCRYPTION_LOSS_STORAGE: Guid = stconfirm(0x22);
const STCONFIRM_STREAM_LOSS_STREAM: Guid = stconfirm(0x2A);
const STCONFIRM_STREAM_LOSS_STORAGE: Guid = stconfirm(0x2B);
const STCONFIRM_IN_USE_STREAM: Guid = stconfirm(0x2D);
const STCONFIRM_IN_USE_STORAGE: Guid = stconfirm(0x2E);
const STCONFIRM_ACCESS_DENIED_STREAM: Guid = stconfirm(0x2F);
const STCONFIRM_ACCESS_DENIED_STORAGE: Guid = stconfirm(0x30);
const STCONFIRM_RECYCLE_MULTIPLE: Guid = stconfirm(0x31);
const STCONFIRM_PERMANENTDELETE_MULTIPLE: Guid = stconfirm(0x32);
const STCONFIRM_RECYCLE_ARP: Guid = stconfirm(0x33);
const STCONFIRM_PERMANENTDELETE_PATH_TOO_LONG: Guid = stconfirm(0x34);
const STCONFIRM_PERMANENTDELETE_SYSTEM_STREAM: Guid = stconfirm(0x39);
const STCONFIRM_PERMANENTDELETE_PROGRAM_STREAM: Guid = stconfirm(0x3B);
const STCONFIRM_PERMANENTDELETE_ARP: Guid = stconfirm(0x3C);
const STCONFIRM_ACCESS_DENIED_DEST_STREAM: Guid = stconfirm(0x41);
const STCONFIRM_ACCESS_DENIED_DEST_STORAGE: Guid = stconfirm(0x42);
const STCONFIRM_TOO_LARGE_STREAM: Guid = stconfirm(0x43);
const STCONFIRM_DEST_PATH_TOO_LONG: Guid = stconfirm(0x44);
const STCONFIRM_SRC_PATH_TOO_LONG: Guid = stconfirm(0x45);
const STCONFIRM_RESOLVE_UPDATEDELETE: Guid = stconfirm(0x48);
const STCONFIRM_RESOLVE_DELETEUPDATE: Guid = stconfirm(0x49);
const STCONFIRM_PROPERTIES_LOSS_STREAM: Guid = stconfirm(0x4F);
const STCONFIRM_PROPERTIES_LOSS_STORAGE: Guid = stconfirm(0x50);
const STCONFIRM_PROPERTY_LOSS_STREAM: Guid = stconfirm(0x51);
const STCONFIRM_PROPERTY_LOSS_STORAGE: Guid = stconfirm(0x52);
const STCONFIRM_RESOLVE_CONFLICTS: Guid = stconfirm(0x53);
const STCONFIRM_COPY_DISK_FULL: Guid = stconfirm(0x54);
const STCONFIRM_MOVE_DISK_FULL: Guid = stconfirm(0x55);
const STCONFIRM_RECYCLE_DISK_FULL: Guid = stconfirm(0x56);
const STCONFIRM_OTHER_DISK_FULL: Guid = stconfirm(0x57);
const STCONFIRM_FILE_NOT_FOUND: Guid = stconfirm(0x58);
const STCONFIRM_NETWORK_DISCONNECT: Guid = stconfirm(0x5A);
const STCONFIRM_CONFLICT_MISSING: Guid = stconfirm(0x5B);
const STCONFIRM_CONFLICT_OPEN: Guid = stconfirm(0x5C);
const STCONFIRM_CONFLICT_RESOLVE: Guid = stconfirm(0x5D);
const STCONFIRM_REMOVABLE_FULL: Guid = stconfirm(0x5E);
const STCONFIRM_CREATE_DIRECTORY: Guid = stconfirm(0x5F);
const STCONFIRM_RENAME_CONNECTED_STREAM: Guid = stconfirm(0x61);
const STCONFIRM_RENAME_CONNECTED_STORAGE: Guid = stconfirm(0x62);
const STCONFIRM_RECYCLE_BIN_NOT_FOUND: Guid = stconfirm(0x63);
const STCONFIRM_CREATE_DIRECTORY_NAME_ONLY: Guid = stconfirm(0x64);
const STCONFIRM_CANT_REACH_SRC: Guid = stconfirm(0x66);
const STCONFIRM_DEVICE_NOT_READY: Guid = stconfirm(0x67);
const STCONFIRM_NEWFILE_NAME_TOO_LONG: Guid = stconfirm(0x68);
const STCONFIRM_NEWFOLDER_NAME_TOO_LONG: Guid = stconfirm(0x69);
const STCONFIRM_OUT_OF_MEMORY: Guid = stconfirm(0x6A);
const STCONFIRM_CONFLICT_HIDDEN_JUNCTION: Guid = stconfirm(0x6C);
const STCONFIRM_ELEVATED_LOGON_FAILURE: Guid = stconfirm(0x6D);
const STCONFIRM_ACCESSDENIED_READONLY: Guid = stconfirm(0x70);
const STCONFIRM_REDIRECTED_TO_WEB_PAGE: Guid = stconfirm(0x71);
const STCONFIRM_SERVER_BAD_FILE_TYPE: Guid = stconfirm(0x72);
const STCONFIRM_RECYCLE_SHORTCUT: Guid = stconfirm(0x73);
const STCONFIRM_PERMANENTDELETE_SHORTCUT: Guid = stconfirm(0x74);
const STCONFIRM_NETWORK_DISCONNECT_GENERIC: Guid = stconfirm(0x75);
const STCONFIRM_NETWORK_DISCONNECT_PREFLIGHT: Guid = stconfirm(0x76);
const STCONFIRM_FILE_OPERATION_REQUIRES_CONSENT: Guid = stconfirm(0x77);
const STCONFIRM_FILE_OPERATION_BLOCKEDBYEDP: Guid = stconfirm(0x78);
const STCONFIRM_KNOWN_FOLDER_COPY_HOOK_ERROR: Guid = stconfirm(0x80);
const STCONFIRM_DELETE_MULTIPLE_CLOUDFILE: Guid = stconfirm(0x82);
const STCONFIRM_DELETE_CLOUDFILE: Guid = stconfirm(0x83);
const STCONFIRM_DELETE_CLOUDFOLDER: Guid = stconfirm(0x84);
const STCONFIRM_PERMANENTDELETE_MULTIPLE_CLOUDFILE: Guid = stconfirm(0x85);
const STCONFIRM_PERMANENTDELETE_CLOUDFILE: Guid = stconfirm(0x86);
const STCONFIRM_PERMANENTDELETE_CLOUDFOLDER: Guid = stconfirm(0x87);
const STCONFIRM_FILE_OPERATION_REQUIRES_CONSENT_BY_DLP: Guid = stconfirm(0x88);
const STCONFIRM_FILE_OPERATION_BLOCKED_BY_DLP: Guid = stconfirm(0x89);
const STCONFIRM_ABSOLUTE_SYMLINK_STREAM: Guid = stconfirm(0x8A);
const STCONFIRM_ABSOLUTE_SYMLINK_STORAGE: Guid = stconfirm(0x8B);
const STCONFIRM_UNEXPECTED_ERROR: Guid = stconfirm(0xFF);

// ---------------------------------------------------------------------------
// Verified retail `shell32.dll` dialog descriptor tables
// ---------------------------------------------------------------------------

struct DlgInfoRow {
    cop: Guid,
    dlg_id: u32,
    title_id: u32,
    desc_id: u32,
    has_status: bool,
    num_items: u8,
    load_owner: bool,
    use_link_ctrl: bool,
}

/// Retail Table 1 (`shell32.dll` `c_rgDlgInfo` @ `0x56eb30`, 56 entries).
const DLG_INFO_TABLE1: &[DlgInfoRow] = &[
    DlgInfoRow { cop: STCONFIRM_RECYCLE_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x4152, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_STORAGE, dlg_id: 0x4202, title_id: 0x41F4, desc_id: 0x4153, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_SYSTEM_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x4158, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_TOOLARGE_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x4160, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_TOOLARGE_STORAGE, dlg_id: 0x4202, title_id: 0x41F4, desc_id: 0x4161, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x4154, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_STORAGE, dlg_id: 0x4202, title_id: 0x41F4, desc_id: 0x4155, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_PROGRAM_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x4162, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_MOVE_SYSTEM_STREAM, dlg_id: 0x4202, title_id: 0x41EB, desc_id: 0x4165, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RENAME_SYSTEM_STREAM, dlg_id: 0x4202, title_id: 0x41EE, desc_id: 0x4169, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CREATE_DIRECTORY, dlg_id: 0x4202, title_id: 0x41F3, desc_id: 0x1020, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RENAME_CONNECTED_STREAM, dlg_id: 0x4202, title_id: 0x41EE, desc_id: 0x1068, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RENAME_CONNECTED_STORAGE, dlg_id: 0x4202, title_id: 0x41F5, desc_id: 0x1069, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CREATE_DIRECTORY_NAME_ONLY, dlg_id: 0x4202, title_id: 0x41F3, desc_id: 0x1020, has_status: false, num_items: 0, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ABSOLUTE_SYMLINK_STREAM, dlg_id: 0x4202, title_id: 0x41EC, desc_id: 0x41FD, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ABSOLUTE_SYMLINK_STORAGE, dlg_id: 0x4202, title_id: 0x41EC, desc_id: 0x41FE, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_REPLACE_STORAGE, dlg_id: 0x4206, title_id: 0x4141, desc_id: 0x4187, has_status: false, num_items: 2, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CONFLICT_MISSING, dlg_id: 0x420A, title_id: 0x41E2, desc_id: 0x41E5, has_status: true, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CONFLICT_OPEN, dlg_id: 0x420A, title_id: 0x41E3, desc_id: 0x41E6, has_status: true, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CONFLICT_RESOLVE, dlg_id: 0x4216, title_id: 0x41E4, desc_id: 0x41E7, has_status: true, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_IN_USE_STREAM, dlg_id: 0x420B, title_id: 0x4142, desc_id: 0, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_IN_USE_STORAGE, dlg_id: 0x420B, title_id: 0x4143, desc_id: 0, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ACCESS_DENIED_STREAM, dlg_id: 0x4200, title_id: 0x4144, desc_id: 0x41B5, has_status: false, num_items: 1, load_owner: true, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ACCESS_DENIED_STORAGE, dlg_id: 0x4200, title_id: 0x4145, desc_id: 0x41B6, has_status: false, num_items: 1, load_owner: true, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ACCESS_DENIED_DEST_STREAM, dlg_id: 0x4200, title_id: 0x41B8, desc_id: 0x41B9, has_status: false, num_items: 1, load_owner: true, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ACCESS_DENIED_DEST_STORAGE, dlg_id: 0x4200, title_id: 0x41B8, desc_id: 0x41B9, has_status: false, num_items: 1, load_owner: true, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_ARP, dlg_id: 0x4202, title_id: 0x4199, desc_id: 0x419F, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: true },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_PATH_TOO_LONG, dlg_id: 0x4202, title_id: 0x41F4, desc_id: 0x41A2, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_BIN_NOT_FOUND, dlg_id: 0x4202, title_id: 0x421B, desc_id: 0x41A1, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_SYSTEM_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x41A6, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_PROGRAM_STREAM, dlg_id: 0x4202, title_id: 0x41ED, desc_id: 0x41A8, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_ARP, dlg_id: 0x4202, title_id: 0x4199, desc_id: 0x41A9, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: true },
    DlgInfoRow { cop: STCONFIRM_TOO_LARGE_STREAM, dlg_id: 0x4208, title_id: 0x41BA, desc_id: 0x41BB, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_DEST_PATH_TOO_LONG, dlg_id: 0x4208, title_id: 0x41BC, desc_id: 0x41BD, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_NEWFILE_NAME_TOO_LONG, dlg_id: 0x4208, title_id: 0x41D9, desc_id: 0x41D8, has_status: false, num_items: 0, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_NEWFOLDER_NAME_TOO_LONG, dlg_id: 0x4208, title_id: 0x41DB, desc_id: 0x41DA, has_status: false, num_items: 0, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_SRC_PATH_TOO_LONG, dlg_id: 0x4208, title_id: 0x41BE, desc_id: 0x41BF, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_REDIRECTED_TO_WEB_PAGE, dlg_id: 0x4209, title_id: 0x41FA, desc_id: 0x41FB, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_SERVER_BAD_FILE_TYPE, dlg_id: 0x4209, title_id: 0x41FA, desc_id: 0x41FC, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CANT_REACH_SRC, dlg_id: 0x4200, title_id: 0x4194, desc_id: 0x4197, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_DEVICE_NOT_READY, dlg_id: 0x4200, title_id: 0x4194, desc_id: 0x189A, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_FILE_NOT_FOUND, dlg_id: 0x4200, title_id: 0x41E0, desc_id: 0x41E1, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_NETWORK_DISCONNECT, dlg_id: 0x4200, title_id: 0x4214, desc_id: 0x188E, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_NETWORK_DISCONNECT_GENERIC, dlg_id: 0x4200, title_id: 0x4214, desc_id: 0x189C, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_NETWORK_DISCONNECT_PREFLIGHT, dlg_id: 0x4209, title_id: 0x4214, desc_id: 0x188E, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_REMOVABLE_FULL, dlg_id: 0x4200, title_id: 0x41F3, desc_id: 0x1003, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ACCESSDENIED_READONLY, dlg_id: 0x4200, title_id: 0x422D, desc_id: 0x422E, has_status: false, num_items: 1, load_owner: true, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_COPY_DISK_FULL, dlg_id: 0x4211, title_id: 0x4224, desc_id: 0x1888, has_status: false, num_items: 2, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_MOVE_DISK_FULL, dlg_id: 0x4211, title_id: 0x4225, desc_id: 0x188A, has_status: false, num_items: 2, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_DISK_FULL, dlg_id: 0x4227, title_id: 0x4226, desc_id: 0x1898, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_OTHER_DISK_FULL, dlg_id: 0x4211, title_id: 0x4213, desc_id: 0x188C, has_status: false, num_items: 2, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_OUT_OF_MEMORY, dlg_id: 0x4200, title_id: 0x4222, desc_id: 0x4223, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_CONFLICT_HIDDEN_JUNCTION, dlg_id: 0x422B, title_id: 0x41F2, desc_id: 0x4229, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_ELEVATED_LOGON_FAILURE, dlg_id: 0x4208, title_id: 0x4145, desc_id: 0x422A, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_RECYCLE_SHORTCUT, dlg_id: 0x4202, title_id: 0x4199, desc_id: 0x415A, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
    DlgInfoRow { cop: STCONFIRM_PERMANENTDELETE_SHORTCUT, dlg_id: 0x4202, title_id: 0x4199, desc_id: 0x415B, has_status: false, num_items: 1, load_owner: false, use_link_ctrl: false },
];

struct OpTwoDescRow {
    cop: Guid,
    dlg_id: u32,
    title_id: u32,
    desc_copy: u32,
    desc_other: u32,
    num_items: u8,
}

/// Retail Table 2 (`shell32.dll` @ `0x598b40`, 8 entries).
const DLG_INFO_TABLE2: &[OpTwoDescRow] = &[
    OpTwoDescRow { cop: STCONFIRM_STREAM_LOSS_STREAM, dlg_id: 0x4202, title_id: 0x4132, desc_copy: 0x416B, desc_other: 0x416D, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_STREAM_LOSS_STORAGE, dlg_id: 0x4202, title_id: 0x4132, desc_copy: 0x416C, desc_other: 0x416E, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_ENCRYPTION_LOSS_STREAM, dlg_id: 0x4202, title_id: 0x4135, desc_copy: 0x4179, desc_other: 0x4181, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_ENCRYPTION_LOSS_STORAGE, dlg_id: 0x4202, title_id: 0x4135, desc_copy: 0x4180, desc_other: 0x4182, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_FILE_OPERATION_REQUIRES_CONSENT, dlg_id: 0x4202, title_id: 0x4240, desc_copy: 0x4230, desc_other: 0x4230, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_FILE_OPERATION_BLOCKEDBYEDP, dlg_id: 0x4200, title_id: 0x4231, desc_copy: 0x4232, desc_other: 0x4232, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_FILE_OPERATION_REQUIRES_CONSENT_BY_DLP, dlg_id: 0x4200, title_id: 0x4231, desc_copy: 0x4241, desc_other: 0x4241, num_items: 1 },
    OpTwoDescRow { cop: STCONFIRM_FILE_OPERATION_BLOCKED_BY_DLP, dlg_id: 0x4208, title_id: 0x4231, desc_copy: 0x4242, desc_other: 0x4242, num_items: 1 },
];

struct PropLossRow {
    cop: Guid,
    dlg_id: u32,
    title_id: u32,
    desc_copy: u32,
    desc_move: u32,
    desc_rename: u32,
    desc_default: u32,
    dlg_default: u32,
    title_default: u32,
    num_items: u8,
}

/// Retail Table 3 (`shell32.dll` @ `0x598a20`, 4 entries).
const DLG_INFO_TABLE3: &[PropLossRow] = &[
    PropLossRow { cop: STCONFIRM_PROPERTIES_LOSS_STORAGE, dlg_id: 0x4202, title_id: 0x41C0, desc_copy: 0x41CA, desc_move: 0x41CC, desc_rename: 0x41D0, desc_default: 0x41D3, dlg_default: 0x4200, title_default: 0x41D1, num_items: 1 },
    PropLossRow { cop: STCONFIRM_PROPERTIES_LOSS_STREAM, dlg_id: 0x4202, title_id: 0x41C0, desc_copy: 0x41C9, desc_move: 0x41CB, desc_rename: 0x41CF, desc_default: 0x41D2, dlg_default: 0x4200, title_default: 0x41D1, num_items: 1 },
    PropLossRow { cop: STCONFIRM_PROPERTY_LOSS_STORAGE, dlg_id: 0x4202, title_id: 0x41C1, desc_copy: 0x41C6, desc_move: 0x41C8, desc_rename: 0x41CE, desc_default: 0x41C4, dlg_default: 0x4200, title_default: 0x41C2, num_items: 1 },
    PropLossRow { cop: STCONFIRM_PROPERTY_LOSS_STREAM, dlg_id: 0x4202, title_id: 0x41C1, desc_copy: 0x41C5, desc_move: 0x41C7, desc_rename: 0x41CD, desc_default: 0x41C3, dlg_default: 0x4200, title_default: 0x41C2, num_items: 1 },
];

struct UnexpectedErrRow {
    hr: u32,
    dlg_id: u32,
    desc_file: u32,
    desc_dir: u32,
}

/// Retail Table 4 (`shell32.dll` @ `0x5dade0`, 54 entries).
const UNEXPECTED_ERR_TABLE: &[UnexpectedErrRow] = &[
    UnexpectedErrRow { hr: 0x8027_0022, dlg_id: 0x4200, desc_file: 0x1805, desc_dir: 0x1805 },
    UnexpectedErrRow { hr: 0x8027_0021, dlg_id: 0x4200, desc_file: 0x1878, desc_dir: 0x1878 },
    UnexpectedErrRow { hr: 0x8027_000A, dlg_id: 0x4208, desc_file: 0x187D, desc_dir: 0x187D },
    UnexpectedErrRow { hr: 0x8027_0009, dlg_id: 0x4208, desc_file: 0x1876, desc_dir: 0x1876 },
    UnexpectedErrRow { hr: 0x8027_0011, dlg_id: 0x4200, desc_file: 0x1884, desc_dir: 0x1884 },
    UnexpectedErrRow { hr: 0x8027_0014, dlg_id: 0x4200, desc_file: 0x1886, desc_dir: 0x1886 },
    UnexpectedErrRow { hr: 0x8027_000F, dlg_id: 0x4200, desc_file: 0x1882, desc_dir: 0x1882 },
    UnexpectedErrRow { hr: 0x8027_0012, dlg_id: 0x4200, desc_file: 0x1883, desc_dir: 0x1883 },
    UnexpectedErrRow { hr: 0x8027_0010, dlg_id: 0x4200, desc_file: 0x1884, desc_dir: 0x1884 },
    UnexpectedErrRow { hr: 0x8027_0013, dlg_id: 0x4200, desc_file: 0x1886, desc_dir: 0x1886 },
    UnexpectedErrRow { hr: 0x8027_003E, dlg_id: 0x4200, desc_file: 0x189B, desc_dir: 0x189B },
    UnexpectedErrRow { hr: 0x8027_0017, dlg_id: 0x4200, desc_file: 0x1891, desc_dir: 0x1891 },
    UnexpectedErrRow { hr: 0x8027_001A, dlg_id: 0x4200, desc_file: 0x1893, desc_dir: 0x1893 },
    UnexpectedErrRow { hr: 0x8027_0015, dlg_id: 0x4200, desc_file: 0x188F, desc_dir: 0x188F },
    UnexpectedErrRow { hr: 0x8027_0018, dlg_id: 0x4200, desc_file: 0x1890, desc_dir: 0x1890 },
    UnexpectedErrRow { hr: 0x8027_0016, dlg_id: 0x4200, desc_file: 0x1892, desc_dir: 0x1892 },
    UnexpectedErrRow { hr: 0x8027_0019, dlg_id: 0x4200, desc_file: 0x1894, desc_dir: 0x1894 },
    UnexpectedErrRow { hr: 0x8027_0004, dlg_id: 0x4208, desc_file: 0x1873, desc_dir: 0x1873 },
    UnexpectedErrRow { hr: 0x8027_000B, dlg_id: 0x4200, desc_file: 0x187E, desc_dir: 0x187E },
    UnexpectedErrRow { hr: 0x8027_000C, dlg_id: 0x4200, desc_file: 0x1880, desc_dir: 0x1880 },
    UnexpectedErrRow { hr: 0x8027_001C, dlg_id: 0x4208, desc_file: 0x187C, desc_dir: 0x187C },
    UnexpectedErrRow { hr: 0x8027_001B, dlg_id: 0x4208, desc_file: 0x187C, desc_dir: 0x187C },
    UnexpectedErrRow { hr: 0x8027_0005, dlg_id: 0x4208, desc_file: 0x1872, desc_dir: 0x1872 },
    UnexpectedErrRow { hr: 0x8027_001E, dlg_id: 0x4208, desc_file: 0x1879, desc_dir: 0x1879 },
    UnexpectedErrRow { hr: 0x8027_001D, dlg_id: 0x4208, desc_file: 0x1879, desc_dir: 0x1879 },
    UnexpectedErrRow { hr: 0x8027_001F, dlg_id: 0x4208, desc_file: 0x1874, desc_dir: 0x1874 },
    UnexpectedErrRow { hr: 0x8027_0003, dlg_id: 0x4208, desc_file: 0x1871, desc_dir: 0x1871 },
    UnexpectedErrRow { hr: 0x8027_0032, dlg_id: 0x4200, desc_file: 0x1895, desc_dir: 0x1895 },
    UnexpectedErrRow { hr: 0x8027_0033, dlg_id: 0x4218, desc_file: 0x1896, desc_dir: 0x1896 },
    UnexpectedErrRow { hr: 0x8027_0042, dlg_id: 0x4200, desc_file: 0x18A6, desc_dir: 0x18A6 },
    UnexpectedErrRow { hr: 0x8027_0045, dlg_id: 0x4200, desc_file: 0x18A4, desc_dir: 0x18A4 },
    UnexpectedErrRow { hr: 0x8027_0046, dlg_id: 0x4200, desc_file: 0x18A5, desc_dir: 0x18A5 },
    UnexpectedErrRow { hr: 0x8027_0043, dlg_id: 0x4208, desc_file: 0x189E, desc_dir: 0x189E },
    UnexpectedErrRow { hr: 0x8027_0044, dlg_id: 0x4208, desc_file: 0x18A0, desc_dir: 0x18A0 },
    UnexpectedErrRow { hr: 0x8027_0112, dlg_id: 0x4208, desc_file: 0x18A1, desc_dir: 0x18A1 },
    UnexpectedErrRow { hr: 0x8027_0111, dlg_id: 0x4200, desc_file: 0x18A2, desc_dir: 0x18A2 },
    UnexpectedErrRow { hr: 0x8802_C002, dlg_id: 0x4200, desc_file: 0x18A3, desc_dir: 0x18A3 },
    UnexpectedErrRow { hr: 0x8007_00B7, dlg_id: 0x4200, desc_file: 0x18B7, desc_dir: 0x18B7 },
    UnexpectedErrRow { hr: 0x8007_00A1, dlg_id: 0x4200, desc_file: 0x187C, desc_dir: 0x187C },
    UnexpectedErrRow { hr: 0x8007_0010, dlg_id: 0x4208, desc_file: 0x1810, desc_dir: 0x1810 },
    UnexpectedErrRow { hr: 0x8007_0002, dlg_id: 0x4200, desc_file: 0x1802, desc_dir: 0x1802 },
    UnexpectedErrRow { hr: 0x8007_001F, dlg_id: 0x4200, desc_file: 0x181F, desc_dir: 0x181F },
    UnexpectedErrRow { hr: 0x8007_000C, dlg_id: 0x4200, desc_file: 0x180C, desc_dir: 0x180C },
    UnexpectedErrRow { hr: 0x8007_0001, dlg_id: 0x4200, desc_file: 0x1801, desc_dir: 0x1801 },
    UnexpectedErrRow { hr: 0x8007_0006, dlg_id: 0x4200, desc_file: 0x1806, desc_dir: 0x1806 },
    UnexpectedErrRow { hr: 0x8007_007B, dlg_id: 0x4200, desc_file: 0x187C, desc_dir: 0x187C },
    UnexpectedErrRow { hr: 0x8007_0041, dlg_id: 0x4200, desc_file: 0x1841, desc_dir: 0x1841 },
    UnexpectedErrRow { hr: 0x8007_0012, dlg_id: 0x4200, desc_file: 0x1812, desc_dir: 0x1812 },
    UnexpectedErrRow { hr: 0x8007_0008, dlg_id: 0x4200, desc_file: 0x1808, desc_dir: 0x1808 },
    UnexpectedErrRow { hr: 0x8007_0011, dlg_id: 0x4208, desc_file: 0x1811, desc_dir: 0x1811 },
    UnexpectedErrRow { hr: 0x8007_04E3, dlg_id: 0x4200, desc_file: 0x1897, desc_dir: 0x1897 },
    UnexpectedErrRow { hr: 0x8007_0004, dlg_id: 0x4200, desc_file: 0x1804, desc_dir: 0x1804 },
    UnexpectedErrRow { hr: 0x8007_001D, dlg_id: 0x4200, desc_file: 0x181D, desc_dir: 0x181D },
    UnexpectedErrRow { hr: 0x8007_0013, dlg_id: 0x4200, desc_file: 0x1813, desc_dir: 0x1813 },
];

// ---------------------------------------------------------------------------
// Reentrancy guard & COM helpers
// ---------------------------------------------------------------------------

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Option<Self> {
        CALLBACK_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_CALLBACK_DEPTH {
                return None;
            }
            d.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct ComReleaseGuard(*mut c_void);

impl Drop for ComReleaseGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if checked_com_method(self.0, 2).is_ok() {
                    let _ = com_call_release(self.0);
                }
            }
        }
    }
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn is_conflict_proxy_guid(cop: &Guid) -> bool {
    *cop == STCONFIRM_RESOLVE_CONFLICTS
        || *cop == STCONFIRM_RESOLVE_UPDATEDELETE
        || *cop == STCONFIRM_RESOLVE_DELETEUPDATE
        || *cop == STCONFIRM_REPLACE_STREAM
        || *cop == STCONFIRM_REPLACE_READONLY_STREAM
        || *cop == STCONFIRM_REPLACE_SYSTEM_STREAM
        || *cop == STCONFIRM_RENAME_REPLACE_STREAM
}

/// Retail `shell32!_GetFileOpFromSTGOP` (`0x2e9e98`).
fn file_op_from_stgop(stg_op: u32) -> u32 {
    match stg_op {
        STGOP_MOVE => 1,
        STGOP_COPY => 2,
        STGOP_REMOVE => 3,
        STGOP_RENAME => 4,
        STGOP_APPLYPROPERTIES => 6,
        STGOP_NEW => 7,
        _ => 0,
    }
}

/// Retail `shell32!CTransferConfirmation::_SetDialog` (`0x2eade4`).
fn resolve_dialog_id(dlg_id: u32, dw_flags: u32) -> u32 {
    if (dw_flags & CONFIRM_FLAG_MULTIPLE_ITEMS) == 0 {
        match dlg_id {
            DLG_RETRY_SKIP_CANCEL => DLG_RETRY_CANCEL,
            DLG_YES_NO_CANCEL | DLG_REPLACE_STORAGE => DLG_YES_NO,
            DLG_SKIP_CANCEL => DLG_CANCEL_ONLY,
            DLG_IN_USE_MULTI => DLG_IN_USE_SINGLE,
            DLG_DISK_FULL_MULTI => DLG_DISK_FULL_SINGLE,
            DLG_RECYCLE_FULL_MULTI => DLG_RECYCLE_FULL_SINGLE,
            DLG_HIDDEN_JUNCTION_MULTI => DLG_HIDDEN_JUNCTION_SINGLE,
            other => other,
        }
    } else {
        match dlg_id {
            DLG_REPLACE_STORAGE => DLG_YES_NO_CANCEL,
            0x4207 => DLG_YES_NO,
            other => other,
        }
    }
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn validate_owner(hwnd: HWND) -> Result<(), u32> {
    if hwnd.is_null() {
        return Ok(());
    }
    let Some(w) = window::get(hwnd as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(())
}

unsafe fn qi_shell_item2(item: *mut c_void) -> Result<ComReleaseGuard, HRESULT> {
    if item.is_null() {
        return Err(E_POINTER);
    }
    checked_com_method(item, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(item, &IID_IShellItem2, &mut out);
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_POINTER);
    }
    Ok(ComReleaseGuard(out))
}

unsafe fn query_item_display_name(item: *mut c_void, sigdn: u32) -> Option<Vec<u16>> {
    if item.is_null() || checked_com_method(item, SLOT_SHELLITEM_GETDISPLAYNAME).is_err() {
        return None;
    }
    let mut raw: *mut u16 = null_mut();
    let hr = com_call_slot(
        item,
        SLOT_SHELLITEM_GETDISPLAYNAME,
        sigdn as u64,
        (&mut raw as *mut *mut u16) as u64,
        0,
    );
    if hr < 0 || raw.is_null() {
        return None;
    }
    let text = read_guest_wide_bounded(raw as LPCWSTR, MAX_GUEST_STR_CCH);
    CoTaskMemFree(raw.cast());
    text
}

unsafe fn query_item2_string_prop(item2: *mut c_void, pkey: &PropertyKey) -> Option<Vec<u16>> {
    if item2.is_null() || checked_com_method(item2, SLOT_SHELLITEM2_GETSTRING).is_err() {
        return None;
    }
    let mut raw: *mut u16 = null_mut();
    let hr = com_call_slot(
        item2,
        SLOT_SHELLITEM2_GETSTRING,
        (pkey as *const PropertyKey) as u64,
        (&mut raw as *mut *mut u16) as u64,
        0,
    );
    if hr < 0 || raw.is_null() {
        return None;
    }
    let text = read_guest_wide_bounded(raw as LPCWSTR, MAX_GUEST_STR_CCH);
    CoTaskMemFree(raw.cast());
    text
}

unsafe fn query_item_parent_path(item2: *mut c_void) -> Option<Vec<u16>> {
    if let Some(s) = query_item2_string_prop(item2, &PKEY_ITEM_FOLDER_PATH_DISPLAY) {
        return Some(s);
    }
    if checked_com_method(item2, SLOT_SHELLITEM_GETPARENT).is_err() {
        return None;
    }
    let mut parent: *mut c_void = null_mut();
    let hr = com_call_slot(
        item2,
        SLOT_SHELLITEM_GETPARENT,
        (&mut parent as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 || parent.is_null() {
        return None;
    }
    let _guard = ComReleaseGuard(parent);
    query_item_display_name(parent, SIGDN_FILESYSPATH)
        .or_else(|| query_item_display_name(parent, SIGDN_PARENTRELATIVEEDITING))
}

/// Loads `CConfirmItemInfo` display name and optional owner for `psi` (retail `_AddItems` `0x2e8e48`).
unsafe fn load_confirm_item(
    psi: *mut c_void,
    load_owner: bool,
    store: &GuestStringResourceStore,
) -> Result<(Option<Vec<u16>>, Option<Vec<u16>>, Option<ComReleaseGuard>), HRESULT> {
    if psi.is_null() {
        return Ok((None, None, None));
    }
    let item2 = qi_shell_item2(psi)?;
    let name = query_item_display_name(item2.0, SIGDN_PARENTRELATIVEEDITING)
        .or_else(|| query_item_display_name(item2.0, SIGDN_FILESYSPATH));
    let owner = if load_owner {
        query_item2_string_prop(item2.0, &PKEY_FILE_OWNER)
            .or_else(|| store.load_string(0x41B7, MAX_RESOURCE_CCH))
    } else {
        None
    };
    Ok((name, owner, Some(item2)))
}

// ---------------------------------------------------------------------------
// Bounded UTF-16 formatting helpers (no varargs dereference)
// ---------------------------------------------------------------------------

fn add_commas_utf16(value: u32) -> Vec<u16> {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out.encode_utf16().collect()
}

/// Safe bounded UTF-16 `FormatMessageW(FORMAT_MESSAGE_FROM_STRING, ...)` for up to 8 arguments.
fn format_message_args(template: &[u16], args: &[&[u16]], cap: usize) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let push_u16 = |dst: &mut Vec<u16>, u: u16| {
        if dst.len() < cap {
            dst.push(u);
        }
    };
    let push_slice = |dst: &mut Vec<u16>, s: &[u16]| {
        let room = cap.saturating_sub(dst.len());
        dst.extend_from_slice(&s[..s.len().min(room)]);
    };

    while i < template.len() {
        let ch = template[i];
        if ch != b'%' as u16 {
            push_u16(&mut out, ch);
            i += 1;
            continue;
        }
        i += 1;
        if i >= template.len() {
            push_u16(&mut out, b'%' as u16);
            break;
        }
        let next = template[i];
        match next {
            0x30 => break, // %0
            0x31..=0x39 => {
                let mut num = (next - 0x30) as usize;
                i += 1;
                if i < template.len() && (0x30..=0x39).contains(&template[i]) {
                    num = num * 10 + (template[i] - 0x30) as usize;
                    i += 1;
                }
                if num == 0 || num > args.len() {
                    return None;
                }
                let val = args[num - 1];
                if i < template.len() && template[i] == b'!' as u16 {
                    let spec_start = i + 1;
                    let rel_end = template[spec_start..]
                        .iter()
                        .position(|&u| u == b'!' as u16)?;
                    let spec = &template[spec_start..spec_start + rel_end];
                    i = spec_start + rel_end + 1;
                    // Accept standard string/integer-rendered-as-string specifiers (`s`, `ls`, `ws`, `S`).
                    let Some(&last) = spec.last() else {
                        return None;
                    };
                    if !matches!(last, 0x73 | 0x53 | 0x64 | 0x69 | 0x75 | 0x78 | 0x58) {
                        return None;
                    }
                }
                push_slice(&mut out, val);
            }
            0x25 => {
                push_u16(&mut out, b'%' as u16);
                i += 1;
            }
            0x20 | 0x2E | 0x21 => {
                push_u16(&mut out, next);
                i += 1;
            }
            0x6E => {
                push_u16(&mut out, b'\r' as u16);
                push_u16(&mut out, b'\n' as u16);
                i += 1;
            }
            0x72 => {
                push_u16(&mut out, b'\r' as u16);
                i += 1;
            }
            0x74 => {
                push_u16(&mut out, b'\t' as u16);
                i += 1;
            }
            _ => {
                push_u16(&mut out, next);
                i += 1;
            }
        }
    }
    Some(out)
}

/// Safe bounded `StringCchPrintfW` replacement for `0x41e9` (`hrError`, `pszMsg`) and `_AddStatus` (`%s`).
fn format_printf_hr_and_str(template: &[u16], hr: u32, msg: &[u16], cap: usize) -> Vec<u16> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    let push_slice = |dst: &mut Vec<u16>, s: &[u16]| {
        let room = cap.saturating_sub(dst.len());
        dst.extend_from_slice(&s[..s.len().min(room)]);
    };

    while i < template.len() && out.len() < cap {
        if template[i] != b'%' as u16 {
            out.push(template[i]);
            i += 1;
            continue;
        }
        if i + 1 >= template.len() {
            out.push(b'%' as u16);
            break;
        }
        if template[i + 1] == b'%' as u16 {
            out.push(b'%' as u16);
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < template.len() && matches!(template[j], 0x2D | 0x2B | 0x20 | 0x23 | 0x30) {
            j += 1;
        }
        while j < template.len() && (0x30..=0x39).contains(&template[j]) {
            j += 1;
        }
        if j < template.len() && template[j] == b'.' as u16 {
            j += 1;
            while j < template.len() && (0x30..=0x39).contains(&template[j]) {
                j += 1;
            }
        }
        if j < template.len() && matches!(template[j], 0x6C | 0x77 | 0x68) {
            j += 1;
        }
        if j < template.len() {
            match template[j] {
                0x78 => {
                    let s: Vec<u16> = format!("{hr:08x}").encode_utf16().collect();
                    push_slice(&mut out, &s);
                    arg_idx += 1;
                    i = j + 1;
                }
                0x58 => {
                    let s: Vec<u16> = format!("{hr:08X}").encode_utf16().collect();
                    push_slice(&mut out, &s);
                    arg_idx += 1;
                    i = j + 1;
                }
                0x75 | 0x64 | 0x69 => {
                    let s: Vec<u16> = if template[j] == 0x75 {
                        format!("{hr}").encode_utf16().collect()
                    } else {
                        format!("{}", hr as i32).encode_utf16().collect()
                    };
                    push_slice(&mut out, &s);
                    arg_idx += 1;
                    i = j + 1;
                }
                0x73 | 0x53 => {
                    if arg_idx <= 1 {
                        push_slice(&mut out, msg);
                    }
                    arg_idx += 1;
                    i = j + 1;
                }
                _ => {
                    out.push(b'%' as u16);
                    i += 1;
                }
            }
        } else {
            out.push(b'%' as u16);
            i += 1;
        }
    }
    out
}

unsafe fn format_system_hr_message(hr: HRESULT, arg1: Option<&[u16]>) -> Option<Vec<u16>> {
    let mut buf = [0u16; MAX_ERR_MSG_CCH];
    let saved = last_error();
    let written = if let Some(a1) = arg1 {
        let mut a1_z = Vec::with_capacity(a1.len() + 1);
        a1_z.extend_from_slice(a1);
        a1_z.push(0);
        let empty_z: [u16; 1] = [0];
        let args: [u64; 5] = [
            a1_z.as_ptr() as u64,
            empty_z.as_ptr() as u64,
            empty_z.as_ptr() as u64,
            empty_z.as_ptr() as u64,
            empty_z.as_ptr() as u64,
        ];
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_ARGUMENT_ARRAY,
            null(),
            hr as DWORD,
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            args.as_ptr(),
        )
    } else {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            null(),
            hr as DWORD,
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            null(),
        )
    };
    set_last_error(saved);
    if written == 0 {
        return None;
    }
    let len = (written as usize).min(buf.len() - 1);
    let end = buf[..len].iter().position(|&u| u == 0).unwrap_or(len);
    Some(buf[..end].to_vec())
}

// ---------------------------------------------------------------------------
// Dialog template construction & modal dialog proc
// ---------------------------------------------------------------------------

struct DialogPlan {
    dlg_id: u32,
    caption: String,
    body: String,
    desc_ctrl_id: i32,
    show_apply_all: bool,
    apply_all_label: String,
    initial_f_all: BOOL,
    show_do_not_show: bool,
    show_switch_to: bool,
    in_use_can_close: bool,
    retry_button_label: Option<String>,
    force_focus_yes: bool,
}

fn dialog_buttons(dlg_id: u32) -> (&'static [(&'static str, i32)], i32) {
    match dlg_id {
        DLG_RETRY_SKIP_CANCEL | DLG_CONFLICT_STATUS | DLG_IN_USE_MULTI | DLG_DISK_FULL_MULTI => (
            &[("Try Again", IDRETRY), ("Skip", IDNO), ("Cancel", IDCANCEL)],
            IDRETRY,
        ),
        DLG_RETRY_CANCEL | DLG_IN_USE_SINGLE | DLG_DISK_FULL_SINGLE => {
            (&[("Try Again", IDRETRY), ("Cancel", IDCANCEL)], IDRETRY)
        }
        DLG_YES_NO_CANCEL | DLG_CONFLICT_RESOLVE | DLG_CONFLICT_PROXY => {
            (&[("Yes", IDYES), ("No", IDNO), ("Cancel", IDCANCEL)], IDYES)
        }
        DLG_YES_NO | DLG_CLOUD_DELETE | DLG_CLOUD_DELETE_SYNC => {
            (&[("Yes", IDYES), ("No", IDNO)], IDYES)
        }
        DLG_SKIP_CANCEL => (&[("Skip", IDNO), ("Cancel", IDCANCEL)], IDCANCEL),
        DLG_CANCEL_ONLY => (&[("Cancel", IDCANCEL)], IDCANCEL),
        DLG_OK_CANCEL => (&[("OK", IDOK), ("Cancel", IDCANCEL)], IDOK),
        DLG_ELEVATED => (
            &[("Continue", IDC_ELEVATE), ("Skip", IDNO), ("Cancel", IDCANCEL)],
            IDC_ELEVATE,
        ),
        DLG_RECYCLE_FULL_MULTI | DLG_HIDDEN_JUNCTION_MULTI => {
            (&[("Yes", IDYES), ("Skip", IDNO), ("Cancel", IDCANCEL)], IDYES)
        }
        DLG_RECYCLE_FULL_SINGLE | DLG_HIDDEN_JUNCTION_SINGLE => {
            (&[("Yes", IDYES), ("Cancel", IDCANCEL)], IDYES)
        }
        _ => (
            &[("Try Again", IDRETRY), ("Skip", IDNO), ("Cancel", IDCANCEL)],
            IDRETRY,
        ),
    }
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for &v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_wide_z_sanitized(bytes: &mut Vec<u8>, text: &str, max_units: usize) {
    let mut count = 0usize;
    for unit in text.encode_utf16() {
        if unit == 0 {
            continue;
        }
        if count >= max_units {
            break;
        }
        bytes.extend_from_slice(&unit.to_le_bytes());
        count += 1;
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

fn build_confirm_dialog_template(plan: &DialogPlan) -> (Vec<u8>, i32) {
    let (buttons, base_default) = dialog_buttons(plan.dlg_id);
    let default_button = if plan.force_focus_yes && buttons.iter().any(|&(_, id)| id == IDYES) {
        IDYES
    } else {
        base_default
    };

    let (mut columns, mut rows) = (0u16, 0usize);
    for line in plan.body.lines() {
        let units = line.encode_utf16().count();
        columns = columns.max(units.min(72) as u16);
        rows += units.max(1).div_ceil(72);
    }
    let btn_count = buttons.len() + usize::from(plan.show_switch_to);
    let width = (columns.saturating_mul(4).saturating_add(44))
        .max(66u16.saturating_mul(btn_count as u16).saturating_add(16))
        .max(180);
    let extra_rows = u16::from(plan.show_apply_all) * 16 + u16::from(plan.show_do_not_show) * 16;
    let height = (rows.clamp(2, 24) as u16 * 10 + 48 + extra_rows).max(80);

    // Omit WS_VISIBLE so DialogBoxIndirectParamW finishes WM_INITDIALOG before WM_SHOWWINDOW.
    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
    let ex_style = ws::EX_DLGMODALFRAME;

    let cdit = 2u16 // icon + description
        + buttons.len() as u16
        + u16::from(plan.show_switch_to)
        + u16::from(plan.show_apply_all)
        + u16::from(plan.show_do_not_show);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, width, height, 0, 0]);
    push_wide_z_sanitized(&mut bytes, &plan.caption, MAX_DIALOG_STR_CCH);

    let mut add_item = |class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra_style).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xFFFF, class_atom]);
        if title.starts_with('\u{ffff}') {
            push_words(&mut bytes, &[0x200B]);
            push_wide_z_sanitized(&mut bytes, title, MAX_DIALOG_STR_CCH - 1);
        } else {
            push_wide_z_sanitized(&mut bytes, title, MAX_DIALOG_STR_CCH);
        }
        push_words(&mut bytes, &[0]);
    };

    // Icon & description controls matching retail IDs (`0x3009` and `0x418b` / `0x4260`).
    add_item(0x0082, IDC_ICON, controls::SS_ICON, [8, 10, 20, 20], "");
    add_item(
        0x0082,
        plan.desc_ctrl_id,
        SS_NOPREFIX,
        [34, 10, width - 42, height - 42 - extra_rows],
        &plan.body,
    );

    let mut check_y = height - 26 - extra_rows;
    if plan.show_apply_all {
        add_item(
            0x0080,
            IDC_APPLY_ALL,
            ws::TABSTOP | controls::BS_AUTOCHECKBOX,
            [12, check_y, width - 24, 14],
            &plan.apply_all_label,
        );
        check_y += 16;
    }
    if plan.show_do_not_show {
        add_item(
            0x0080,
            IDC_DO_NOT_SHOW,
            ws::TABSTOP | controls::BS_AUTOCHECKBOX,
            [12, check_y, width - 24, 14],
            "",
        );
    }

    let mut left = (width - (btn_count as u16) * 66) / 2;
    if plan.show_switch_to {
        add_item(
            0x0080,
            IDC_SWITCH_TO,
            ws::TABSTOP,
            [left + 2, height - 22, 62, 15],
            "Switch To",
        );
        left += 66;
    }
    for &(label, id) in buttons {
        let def_style = if id == default_button {
            controls::BS_DEFPUSHBUTTON
        } else {
            0
        };
        let actual_label = if id == IDRETRY {
            plan.retry_button_label.as_deref().unwrap_or(label)
        } else {
            label
        };
        add_item(
            0x0080,
            id,
            ws::TABSTOP | def_style,
            [left + 2, height - 22, 62, 15],
            actual_label,
        );
        left += 66;
    }

    (bytes, default_button)
}

struct ConfirmDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    default_button: i32,
    show_apply_all: bool,
    initial_f_all: BOOL,
    in_use_can_close: bool,
    file_in_use: *mut c_void,
    auto_retry: *mut c_void,
    timer_active: Cell<bool>,
    response: Cell<u32>,
    f_all: Cell<BOOL>,
}

static NEXT_CONFIRM_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_CONFIRM_DIALOGS: RefCell<Vec<Rc<ConfirmDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct ConfirmSessionGuard(usize);

impl Drop for ConfirmSessionGuard {
    fn drop(&mut self) {
        ACTIVE_CONFIRM_DIALOGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

unsafe extern "win64" fn confirm_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_CONFIRM_DIALOGS.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0)
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            session.hwnd.set(hwnd as usize);
            if interactive() {
                let def_btn = dialog::GetDlgItem(hwnd, session.default_button);
                if !window::get(def_btn as usize).is_some_and(|w| w.data().native_control) {
                    set_last_error(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, 0);
                    return 1;
                }
            }
            // Load standard warning icon into IDC_ICON if available.
            let hicon = cursor::LoadIconW(null_mut(), 32515usize as LPCWSTR);
            let icon_ctrl = dialog::GetDlgItem(hwnd, IDC_ICON);
            if hicon != 0 && !icon_ctrl.is_null() {
                message::send_message(icon_ctrl as usize, wm::STM_SETICON, hicon, 0);
            }
            if session.show_apply_all && session.initial_f_all != FALSE {
                dialog::CheckDlgButton(hwnd, IDC_APPLY_ALL, controls::BST_CHECKED);
            }
            // Retail `_OnInitDialog` (`0x1870a2`): arm auto-retry timer via `pAutoRetry->GetRetryInterval`.
            if !session.auto_retry.is_null()
                && checked_com_method(session.auto_retry, SLOT_AUTORETRY_GETINTERVAL).is_ok()
            {
                let mut interval_ms: u32 = 0;
                let hr = com_call_slot(
                    session.auto_retry,
                    SLOT_AUTORETRY_GETINTERVAL,
                    (&mut interval_ms as *mut u32) as u64,
                    0,
                    0,
                );
                if hr >= 0 {
                    let tid = message::SetTimer(hwnd, AUTO_RETRY_TIMER_ID, interval_ms, 0);
                    if tid != 0 {
                        session.timer_active.set(true);
                    }
                }
            }
            let button = dialog::GetDlgItem(hwnd, session.default_button);
            if !button.is_null() {
                input::SetFocus(button);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify == 0 && id == IDC_APPLY_ALL {
                let checked = dialog::SendDlgItemMessageW(hwnd, IDC_APPLY_ALL, wm::BM_GETCHECK, 0, 0);
                session.f_all.set(if checked == controls::BST_CHECKED as LRESULT {
                    TRUE
                } else {
                    FALSE
                });
                return 1;
            }
            if notify == 0 && id == IDC_DO_NOT_SHOW {
                return 1;
            }
            if notify != 0 {
                return 0;
            }
            // Retail `_OnCommand` (`0x2ea7f4..0x2ea99c`).
            match id {
                IDC_SWITCH_TO => {
                    if !session.file_in_use.is_null()
                        && checked_com_method(session.file_in_use, SLOT_FILEISINUSE_GETSWITCHTOHWND)
                            .is_ok()
                    {
                        let mut target_hwnd: HWND = null_mut();
                        let hr = com_call_slot(
                            session.file_in_use,
                            SLOT_FILEISINUSE_GETSWITCHTOHWND,
                            (&mut target_hwnd as *mut HWND) as u64,
                            0,
                            0,
                        );
                        if hr >= 0 && !target_hwnd.is_null() {
                            input::SetForegroundWindow(target_hwnd);
                        }
                    }
                    1
                }
                IDOK | IDCANCEL | IDRETRY | IDYES | IDNO | IDC_ELEVATE => {
                    let target = dialog::GetDlgItem(hwnd, id);
                    if target.is_null() && id != IDCANCEL {
                        return 0;
                    }
                    if lp != 0 && !target.is_null() && lp as HWND != target {
                        return 0;
                    }
                    let resp = match id {
                        IDOK => CONFRESP_ABORT,
                        IDCANCEL => CONFRESP_CANCEL,
                        IDYES => CONFRESP_YES,
                        IDNO => CONFRESP_NO,
                        IDC_ELEVATE => CONFRESP_CONTINUE_ELEVATED,
                        IDRETRY => {
                            if session.in_use_can_close {
                                if !session.file_in_use.is_null()
                                    && checked_com_method(
                                        session.file_in_use,
                                        SLOT_FILEISINUSE_CLOSEFILE,
                                    )
                                    .is_ok()
                                {
                                    let _ = com_call_slot(
                                        session.file_in_use,
                                        SLOT_FILEISINUSE_CLOSEFILE,
                                        0,
                                        0,
                                        0,
                                    );
                                }
                                CONFRESP_CLOSE_AND_RETRY
                            } else {
                                // Retail `0x2ea8e1`: IDRETRY without close clears *pfAll.
                                session.f_all.set(FALSE);
                                CONFRESP_RETRY
                            }
                        }
                        _ => unreachable!(),
                    };
                    session.response.set(resp);
                    dialog::EndDialog(hwnd, id as isize);
                    1
                }
                _ => 0,
            }
        }
        wm::TIMER => {
            // Retail `_OnTimer` (`0x2037d8`): poll `pAutoRetry->ShouldRetry()` -> `S_OK` ends with CONFRESP_RETRY (2).
            if wp == AUTO_RETRY_TIMER_ID
                && !session.auto_retry.is_null()
                && checked_com_method(session.auto_retry, SLOT_AUTORETRY_SHOULDRETRY).is_ok()
            {
                let hr = com_call_slot(session.auto_retry, SLOT_AUTORETRY_SHOULDRETRY, 0, 0, 0);
                if hr == S_OK {
                    if session.timer_active.replace(false) {
                        message::KillTimer(hwnd, AUTO_RETRY_TIMER_ID);
                    }
                    session.response.set(CONFRESP_RETRY);
                    dialog::EndDialog(hwnd, IDRETRY as isize);
                }
            }
            0
        }
        wm::CLOSE => {
            session.response.set(CONFRESP_CANCEL);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
            1
        }
        wm::NCDESTROY => {
            if session.timer_active.replace(false) {
                message::KillTimer(hwnd, AUTO_RETRY_TIMER_ID);
            }
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Dialog resolution & execution
// ---------------------------------------------------------------------------

unsafe fn prepare_conflict_proxy_plan(
    op: &ConfirmOp,
    dw_flags: u32,
    store: &GuestStringResourceStore,
) -> Result<DialogPlan, HRESULT> {
    // Retail `CTransferConfirmationProxy::Confirm` (`0x3a0ae0..0x3a0b27`):
    // QIs both psiItem and psiDest for IID_IShellItem2.
    let item1 = qi_shell_item2(op.psi_item)?;
    let item2 = qi_shell_item2(op.psi_dest)?;

    let name1 = query_item_display_name(item1.0, SIGDN_PARENTRELATIVEEDITING)
        .or_else(|| query_item_display_name(item1.0, SIGDN_FILESYSPATH))
        .unwrap_or_default();
    let name2 = query_item_display_name(item2.0, SIGDN_PARENTRELATIVEEDITING)
        .or_else(|| query_item_display_name(item2.0, SIGDN_FILESYSPATH))
        .unwrap_or_default();

    // Retail `CConflictResolutionDlg::ShowDialog` (`0x3242ac`, `0x32432f`):
    // title `0x4284`, description template `0x4285`.
    let desc_tpl = store.load_string(0x4285, MAX_RESOURCE_CCH).ok_or(E_FAIL)?;
    let body_units =
        format_message_args(&desc_tpl, &[&name1, &name2], MAX_DIALOG_STR_CCH).ok_or(E_INVALIDARG)?;
    let caption = store
        .load_string(0x4284, MAX_TITLE_CCH)
        .map(|u| String::from_utf16_lossy(&u))
        .unwrap_or_default();

    let show_apply_all = (dw_flags & CONFIRM_FLAG_APPLY_TO_ALL) != 0;
    let apply_all_label = if show_apply_all && op.c_remaining_items != 0 {
        let count_u = add_commas_utf16(op.c_remaining_items);
        store
            .load_string(0x4220, MAX_TITLE_CCH)
            .and_then(|tpl| format_message_args(&tpl, &[&count_u], MAX_TITLE_CCH))
            .map(|u| String::from_utf16_lossy(&u))
            .unwrap_or_default()
    } else {
        String::new()
    };

    Ok(DialogPlan {
        dlg_id: DLG_CONFLICT_PROXY,
        caption,
        body: String::from_utf16_lossy(&body_units),
        desc_ctrl_id: IDC_DESCRIPTION,
        show_apply_all,
        apply_all_label,
        initial_f_all: FALSE,
        show_do_not_show: false,
        show_switch_to: false,
        in_use_can_close: false,
        retry_button_label: None,
        force_focus_yes: false,
    })
}

unsafe fn prepare_transfer_confirmation_plan(
    op: &ConfirmOp,
    dw_flags_in: u32,
    msg_units: Option<&[u16]>,
    store: &GuestStringResourceStore,
) -> Result<(DialogPlan, Option<ComReleaseGuard>), HRESULT> {
    let mut dw_flags = dw_flags_in;
    let dlg_id: u32;
    let title_id: u32;
    let desc_id: u32;
    let mut has_status = false;
    let mut num_items: u8 = 0;
    let mut load_owner = false;
    let mut use_link_ctrl = false;
    let mut initial_f_all: BOOL = FALSE;
    let mut is_delete_multiple = false;
    let mut is_cloud_delete = false;
    let mut show_do_not_show = false;
    let mut unexpected_err_text: Option<Vec<u16>> = None;

    if let Some(row) = DLG_INFO_TABLE1.iter().find(|r| r.cop == op.cop) {
        if (dw_flags & CONFIRM_FLAG_ELEVATED) != 0 {
            // Retail `_GetElevatedDialogSettings` (`0x2e9ba8`).
            dlg_id = resolve_dialog_id(DLG_ELEVATED, dw_flags);
            let file_op = file_op_from_stgop(op.stg_op);
            let base = if op.cop == STCONFIRM_ACCESS_DENIED_DEST_STREAM
                || op.cop == STCONFIRM_ACCESS_DENIED_DEST_STORAGE
            {
                if op.is_folder != 0 { 0x42D8 } else { 0x42D1 }
            } else if op.is_folder != 0 {
                0x42C9
            } else {
                0x42C1
            };
            desc_id = base + file_op;
            title_id = row.title_id;
            has_status = row.has_status;
            num_items = row.num_items;
            load_owner = row.load_owner;
            use_link_ctrl = row.use_link_ctrl;
            initial_f_all = TRUE; // Retail `0x2e9c9f`.
        } else {
            dlg_id = resolve_dialog_id(row.dlg_id, dw_flags);
            title_id = row.title_id;
            desc_id = row.desc_id;
            has_status = row.has_status;
            num_items = row.num_items;
            load_owner = row.load_owner;
            use_link_ctrl = row.use_link_ctrl;
        }
    } else if let Some(row) = DLG_INFO_TABLE2.iter().find(|r| r.cop == op.cop) {
        dlg_id = resolve_dialog_id(row.dlg_id, dw_flags);
        title_id = row.title_id;
        desc_id = if op.stg_op == STGOP_COPY {
            row.desc_copy
        } else {
            row.desc_other
        };
        num_items = row.num_items;
    } else if let Some(row) = DLG_INFO_TABLE3.iter().find(|r| r.cop == op.cop) {
        let (raw_dlg, tid, did) = match op.stg_op {
            STGOP_MOVE => (row.dlg_id, row.title_id, row.desc_move),
            STGOP_COPY => (row.dlg_id, row.title_id, row.desc_copy),
            STGOP_RENAME => (row.dlg_id, row.title_id, row.desc_rename),
            _ => (row.dlg_default, row.title_default, row.desc_default),
        };
        dlg_id = resolve_dialog_id(raw_dlg, dw_flags);
        title_id = tid;
        desc_id = did;
        num_items = row.num_items;
    } else if op.cop == STCONFIRM_RECYCLE_MULTIPLE {
        // Retail `0x1b4ead..0x1b4eef`.
        dlg_id = DLG_YES_NO;
        dw_flags &= !(CONFIRM_FLAG_APPLY_TO_ALL | CONFIRM_FLAG_MULTIPLE_ITEMS);
        title_id = 0x4198;
        desc_id = if op.c_items != 0 { 0x419E } else { 0x41D6 };
        is_delete_multiple = true;
    } else if op.cop == STCONFIRM_PERMANENTDELETE_MULTIPLE {
        // Retail `0x1b4ef1..0x1b4f40`.
        dlg_id = DLG_YES_NO;
        dw_flags &= !(CONFIRM_FLAG_APPLY_TO_ALL | CONFIRM_FLAG_MULTIPLE_ITEMS);
        title_id = 0x4198;
        desc_id = if op.c_items != 0 { 0x41A0 } else { 0x41D7 };
        is_delete_multiple = true;
    } else if op.cop == STCONFIRM_UNEXPECTED_ERROR || op.cop == STCONFIRM_KNOWN_FOLDER_COPY_HOOK_ERROR {
        // Retail `0x1b5245..0x1b5448`.
        let file_op = file_op_from_stgop(op.stg_op);
        title_id = if op.is_folder != 0 {
            0x41F1 + file_op
        } else {
            0x41EA + file_op
        };
        if let Some(erow) = UNEXPECTED_ERR_TABLE
            .iter()
            .find(|r| r.hr == op.hr_error as u32)
        {
            dlg_id = resolve_dialog_id(erow.dlg_id, dw_flags);
            desc_id = if op.is_folder != 0 {
                erow.desc_dir
            } else {
                erow.desc_file
            };
        } else {
            let raw_dlg = if op.cop == STCONFIRM_KNOWN_FOLDER_COPY_HOOK_ERROR {
                DLG_SKIP_CANCEL
            } else {
                DLG_RETRY_SKIP_CANCEL
            };
            dlg_id = resolve_dialog_id(raw_dlg, dw_flags);
            desc_id = if op.is_folder != 0 {
                0x42E8 + file_op
            } else {
                0x42E0 + file_op
            };
            let target_item = if !op.psi_dest.is_null() {
                op.psi_dest
            } else {
                op.psi_item
            };
            let arg_name = query_item_display_name(target_item, SIGDN_PARENTRELATIVEEDITING);
            let sys_msg = format_system_hr_message(op.hr_error, arg_name.as_deref())
                .or_else(|| store.load_string(0x41EA, MAX_RESOURCE_CCH))
                .ok_or(E_FAIL)?;
            let err_fmt = store.load_string(0x41E9, MAX_RESOURCE_CCH).ok_or(E_FAIL)?;
            unexpected_err_text = Some(format_printf_hr_and_str(
                &err_fmt,
                op.hr_error as u32,
                &sys_msg,
                MAX_RESOURCE_CCH,
            ));
        }
        if !op.psi_item.is_null() {
            num_items = 1;
        }
    } else if op.cop == STCONFIRM_DELETE_CLOUDFILE
        || op.cop == STCONFIRM_DELETE_MULTIPLE_CLOUDFILE
        || op.cop == STCONFIRM_DELETE_CLOUDFOLDER
        || op.cop == STCONFIRM_PERMANENTDELETE_CLOUDFILE
        || op.cop == STCONFIRM_PERMANENTDELETE_MULTIPLE_CLOUDFILE
        || op.cop == STCONFIRM_PERMANENTDELETE_CLOUDFOLDER
    {
        // Retail `0x1b505e..0x1b5240`.
        is_cloud_delete = true;
        let is_sync = (dw_flags & CONFIRM_FLAG_CLOUD_SYNC_PROVIDER) != 0;
        dw_flags &= !(CONFIRM_FLAG_APPLY_TO_ALL | CONFIRM_FLAG_MULTIPLE_ITEMS);
        let (raw_dlg, tid, did, dns, items_n) = if op.cop == STCONFIRM_DELETE_CLOUDFILE {
            (
                if is_sync { DLG_CLOUD_DELETE_SYNC } else { DLG_CLOUD_DELETE },
                0x41ED,
                if is_sync { 0x4259 } else { 0x4254 },
                true,
                0u8,
            )
        } else if op.cop == STCONFIRM_DELETE_MULTIPLE_CLOUDFILE {
            (
                if is_sync { DLG_CLOUD_DELETE_SYNC } else { DLG_CLOUD_DELETE },
                0x4253,
                if is_sync { 0x425A } else { 0x4255 },
                true,
                0u8,
            )
        } else if op.cop == STCONFIRM_DELETE_CLOUDFOLDER {
            (
                if is_sync { DLG_CLOUD_DELETE_SYNC } else { DLG_CLOUD_DELETE },
                0x41F4,
                if is_sync { 0x425B } else { 0x4256 },
                true,
                0u8,
            )
        } else if op.cop == STCONFIRM_PERMANENTDELETE_CLOUDFILE {
            (
                DLG_YES_NO,
                0x41ED,
                if is_sync { 0x425C } else { 0x4251 },
                false,
                u8::from(!op.psi_item.is_null()),
            )
        } else if op.cop == STCONFIRM_PERMANENTDELETE_MULTIPLE_CLOUDFILE {
            (
                DLG_YES_NO,
                0x4253,
                if is_sync { 0x425D } else { 0x4257 },
                false,
                0u8,
            )
        } else {
            (
                DLG_YES_NO,
                0x41F4,
                if is_sync { 0x425E } else { 0x4258 },
                false,
                u8::from(!op.psi_item.is_null()),
            )
        };
        dlg_id = raw_dlg;
        title_id = tid;
        desc_id = did;
        show_do_not_show = dns;
        num_items = items_n;
        if is_sync && !op.psi_item.is_null() {
            use_link_ctrl = true;
        }
    } else {
        // Retail default unmatched GUID fallback (`0x1b5000..0x1b5059`).
        dlg_id = resolve_dialog_id(DLG_RETRY_SKIP_CANCEL, dw_flags);
        title_id = 0x4112;
        desc_id = 0x4183;
        num_items = if op.psi_item.is_null() {
            0
        } else if op.psi_dest.is_null() {
            1
        } else {
            2
        };
        if op.cop == STCONFIRM_PERMANENTDELETE_TOOLARGE_MULTIPLE {
            is_delete_multiple = true;
        }
    }

    // Load items per retail `_AddItems` (`0x2e8e48`).
    let mut name_dest: Option<Vec<u16>> = None;
    let mut name_item: Option<Vec<u16>> = None;
    let mut owner_name: Option<Vec<u16>> = None;
    let mut first_item2: Option<ComReleaseGuard> = None;

    match num_items {
        1 => {
            let (n, own, item2) = load_confirm_item(op.psi_item, load_owner, store)?;
            name_dest = n;
            owner_name = own;
            first_item2 = item2;
        }
        2 => {
            let (n0, own0, item2_0) = load_confirm_item(op.psi_dest, load_owner, store)?;
            let (n1, own1, _item2_1) = load_confirm_item(op.psi_item, load_owner, store)?;
            name_dest = n0;
            name_item = n1;
            owner_name = own0.or(own1);
            first_item2 = item2_0;
        }
        _ => {}
    }

    // Handle special initialization for IN_USE (`0x1874c4`) and FILE_NOT_FOUND (`0x2eb2cc`).
    let mut file_in_use_guard: Option<ComReleaseGuard> = None;
    let mut show_switch_to = false;
    let mut in_use_can_close = false;
    let mut retry_button_label: Option<String> = None;
    let mut effective_msg: Option<Vec<u16>> = msg_units.map(|s| s.to_vec());

    let body_units = if op.cop == STCONFIRM_IN_USE_STREAM || op.cop == STCONFIRM_IN_USE_STORAGE {
        let is_dir_flag = u32::from(op.cop == STCONFIRM_IN_USE_STORAGE);
        let mut rendered: Option<Vec<u16>> = None;
        if !op.psi_item.is_null() {
            let mut pfiu: *mut c_void = null_mut();
            let hr = GetInfoForFileInUse(op.psi_item, &mut pfiu);
            if hr >= 0 && !pfiu.is_null() {
                file_in_use_guard = Some(ComReleaseGuard(pfiu));
                if checked_com_method(pfiu, SLOT_FILEISINUSE_GETCAPABILITIES).is_ok() {
                    let mut caps: u32 = 0;
                    if com_call_slot(
                        pfiu,
                        SLOT_FILEISINUSE_GETCAPABILITIES,
                        (&mut caps as *mut u32) as u64,
                        0,
                        0,
                    ) >= 0
                    {
                        if (caps & OF_CAP_CANCLOSE) != 0 {
                            in_use_can_close = true;
                            if let Some(lbl) = store.load_string(0x41B3 + is_dir_flag, MAX_TITLE_CCH) {
                                retry_button_label = Some(String::from_utf16_lossy(&lbl));
                            }
                        }
                        if (caps & OF_CAP_CANSWITCHTO) != 0 {
                            show_switch_to = true;
                        }
                    }
                }
                if checked_com_method(pfiu, SLOT_FILEISINUSE_GETAPPNAME).is_ok()
                    && checked_com_method(pfiu, SLOT_FILEISINUSE_GETUSAGE).is_ok()
                {
                    let mut app_raw: *mut u16 = null_mut();
                    let hr_app = com_call_slot(
                        pfiu,
                        SLOT_FILEISINUSE_GETAPPNAME,
                        (&mut app_raw as *mut *mut u16) as u64,
                        0,
                        0,
                    );
                    if hr_app >= 0 && !app_raw.is_null() {
                        let app_units = read_guest_wide_bounded(app_raw as LPCWSTR, MAX_GUEST_STR_CCH);
                        CoTaskMemFree(app_raw.cast());
                        let mut usage: u32 = 2;
                        let hr_usage = com_call_slot(
                            pfiu,
                            SLOT_FILEISINUSE_GETUSAGE,
                            (&mut usage as *mut u32) as u64,
                            0,
                            0,
                        );
                        if hr_usage >= 0 {
                            let base_id = match usage {
                                0 => 0x41AD,
                                1 => 0x41AE,
                                _ => 0x41AC,
                            };
                            let in_use_id = base_id + if is_dir_flag != 0 { 4 } else { 0 };
                            if let (Some(tpl), Some(app)) =
                                (store.load_string(in_use_id, MAX_RESOURCE_CCH), app_units)
                            {
                                rendered = format_message_args(&tpl, &[&app], MAX_DIALOG_STR_CCH);
                            }
                        }
                    }
                }
            }
        }
        if let Some(u) = rendered {
            u
        } else {
            let fallback_id = 0x41AB + if is_dir_flag != 0 { 4 } else { 0 };
            store.load_string(fallback_id, MAX_RESOURCE_CCH).ok_or(E_FAIL)?
        }
    } else {
        // Retail `_SetResources` (`0x2eae78`): loads `desc_id` from guest `shell32.dll.mui`, returning `E_FAIL` if missing.
        let mut desc_tpl = store.load_string(desc_id, MAX_RESOURCE_CCH).ok_or(E_FAIL)?;

        if has_status {
            // Retail `_AddStatus` (`0x2e8f28`): append system message for `hr_error` or fallback `0x421c`.
            let status_msg = if op.hr_error != 0 {
                format_system_hr_message(op.hr_error, None)
            } else {
                None
            }
            .or_else(|| store.load_string(0x421C, MAX_RESOURCE_CCH))
            .ok_or(E_FAIL)?;
            desc_tpl = format_printf_hr_and_str(&desc_tpl, 0, &status_msg, MAX_RESOURCE_CCH);
        }

        if is_delete_multiple {
            // Retail `_SetupForDeleteMultiple` (`0x2eaf14`): formats `%1 = AddCommas(cItems)`.
            let count_u = add_commas_utf16(op.c_items);
            format_message_args(&desc_tpl, &[&count_u], MAX_DIALOG_STR_CCH).ok_or(E_INVALIDARG)?
        } else {
            if op.cop == STCONFIRM_FILE_NOT_FOUND && effective_msg.is_none() {
                if let Some(ref item2) = first_item2 {
                    effective_msg = query_item_parent_path(item2.0);
                }
            }

            // Retail `_FormatDescriptionText` (`0x2e9740`): 8-argument FormatMessageW.
            let count_u = add_commas_utf16(op.c_items);
            let empty: &[u16] = &[];
            let clipped_msg: Option<Vec<u16>> = if (dw_flags & CONFIRM_FLAG_CLIP_TEXT) != 0 {
                effective_msg
                    .as_ref()
                    .map(|m| m.iter().copied().take(0x104).collect())
            } else {
                None
            };
            let arg1: &[u16] = name_dest.as_deref().unwrap_or(empty);
            let arg2: &[u16] = name_item.as_deref().unwrap_or(empty);
            let arg3: &[u16] = clipped_msg
                .as_deref()
                .or(effective_msg.as_deref())
                .unwrap_or(empty);
            let arg4: &[u16] = owner_name.as_deref().unwrap_or(empty);
            let arg5: &[u16] = unexpected_err_text.as_deref().unwrap_or(empty);
            let arg6: &[u16] = &count_u;
            let arg7: &[u16] = empty;
            let arg8: &[u16] = empty;
            format_message_args(
                &desc_tpl,
                &[arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8],
                MAX_DIALOG_STR_CCH,
            )
            .ok_or(E_INVALIDARG)?
        }
    };

    let caption = if title_id != 0 {
        store
            .load_string(title_id, MAX_TITLE_CCH)
            .map(|u| String::from_utf16_lossy(&u))
            .unwrap_or_default()
    } else {
        String::new()
    };

    let show_apply_all = (dw_flags & CONFIRM_FLAG_APPLY_TO_ALL) != 0;
    let apply_all_label = if show_apply_all && op.c_remaining_items != 0 {
        let count_u = add_commas_utf16(op.c_remaining_items);
        store
            .load_string(0x4220, MAX_TITLE_CCH)
            .and_then(|tpl| format_message_args(&tpl, &[&count_u], MAX_TITLE_CCH))
            .map(|u| String::from_utf16_lossy(&u))
            .unwrap_or_default()
    } else {
        String::new()
    };

    let desc_ctrl_id = if use_link_ctrl {
        IDC_DESCRIPTION_LINK
    } else {
        IDC_DESCRIPTION
    };

    Ok((
        DialogPlan {
            dlg_id,
            caption,
            body: String::from_utf16_lossy(&body_units),
            desc_ctrl_id,
            show_apply_all,
            apply_all_label,
            initial_f_all,
            show_do_not_show,
            show_switch_to,
            in_use_can_close,
            retry_button_label,
            force_focus_yes: is_cloud_delete,
        },
        file_in_use_guard,
    ))
}

unsafe fn run_confirm_modal(
    owner: HWND,
    plan: &DialogPlan,
    file_in_use: *mut c_void,
    auto_retry: *mut c_void,
) -> Result<(u32, BOOL), HRESULT> {
    if !interactive() && !misc::has_modal_driver() {
        return Err(hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION));
    }
    if let Err(code) = validate_owner(owner) {
        return Err(hresult_from_win32(code));
    }

    let (template, default_button) = build_confirm_dialog_template(plan);
    let token = NEXT_CONFIRM_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(ConfirmDialogSession {
        token,
        hwnd: Cell::new(0),
        default_button,
        show_apply_all: plan.show_apply_all,
        initial_f_all: plan.initial_f_all,
        in_use_can_close: plan.in_use_can_close,
        file_in_use,
        auto_retry,
        timer_active: Cell::new(false),
        response: Cell::new(CONFRESP_CANCEL),
        f_all: Cell::new(plan.initial_f_all),
    });

    ACTIVE_CONFIRM_DIALOGS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _guard = ConfirmSessionGuard(token);

    let proc = user32::register_typed_host_wndproc(confirm_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );
    if res <= 0 {
        return Err(E_FAIL);
    }

    Ok((session.response.get(), session.f_all.get()))
}

// ---------------------------------------------------------------------------
// Exported Win64 API (re-exported via misc/windows_storage.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI STORAGE_SHConfirmOperation(const CONFIRMOP_WITH_SIZE *pco, CONFIRMATIONRESPONSE *pResponse, BOOL *pfAll)`
/// (`windows.storage.dll` Win11 `#557`, Wine 12 named-only `-`, RVA `0x51eab0` -> `0x4fef58`).
pub unsafe extern "win64" fn STORAGE_SHConfirmOperation(
    pco: *const c_void,
    p_response: *mut u32,
    pf_all: *mut BOOL,
) -> HRESULT {
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    // 1. Validate caller input & output pointers using checked unaligned reads/writes.
    if pco.is_null() {
        return E_INVALIDARG;
    }
    if !accessible(pco.cast::<u8>(), size_of::<DWORD>(), false) {
        return hresult_from_win32(err::ERROR_NOACCESS);
    }
    // Retail `windows.storage.dll` `0x4fef77`: `cmp dword ptr [rcx], 0x68; jne -> E_INVALIDARG`.
    let cb_size = read_unaligned(pco.cast::<DWORD>());
    if cb_size as usize != CONFIRMOP_WITH_SIZE_BYTES {
        return E_INVALIDARG;
    }
    if !accessible(pco.cast::<u8>(), CONFIRMOP_WITH_SIZE_BYTES, false) {
        return hresult_from_win32(err::ERROR_NOACCESS);
    }
    // Retail `shell32!CTransferConfirmation::Confirm` (`0x2e64cd`): `pResponse` is required.
    if p_response.is_null() {
        return E_INVALIDARG;
    }
    if !accessible(p_response, 1, true) {
        return hresult_from_win32(err::ERROR_NOACCESS);
    }
    if !pf_all.is_null() {
        if !accessible(pf_all, 1, true) {
            return hresult_from_win32(err::ERROR_NOACCESS);
        }
        if ranges_overlap(
            p_response as usize,
            size_of::<u32>(),
            pf_all as usize,
            size_of::<BOOL>(),
        ) {
            return E_INVALIDARG;
        }
    }

    // Snapshot the 104-byte CONFIRMOP_WITH_SIZE (`+0x00..+0x68`) before any COM or dialog calls.
    let raw = read_unaligned(pco.cast::<ConfirmOpWithSize>());
    let op = raw.op;

    // Retail `CTransferConfirmation::Confirm` (`0x2e6505..0x2e6522`):
    // bits 0 and 1 are mutually exclusive, and if either is set `pszMsg` must be non-NULL.
    let text_bits = (op.dw_flags & 1) + ((op.dw_flags >> 1) & 1);
    if text_bits > 1 || (text_bits == 1 && op.psz_msg.is_null()) {
        return E_INVALIDARG;
    }

    let msg_units: Option<Vec<u16>> = if op.psz_msg.is_null() {
        None
    } else {
        match read_guest_wide_bounded(op.psz_msg, MAX_GUEST_STR_CCH) {
            Some(v) => Some(v),
            None => return hresult_from_win32(err::ERROR_NOACCESS),
        }
    };

    if let Err(code) = validate_owner(op.hwnd_owner) {
        return hresult_from_win32(code);
    }

    if !op.p_auto_retry.is_null() {
        if let Err(hr) = checked_com_method(op.p_auto_retry, SLOT_AUTORETRY_GETINTERVAL) {
            return hr;
        }
    }

    // Retail `0x2e6524..0x2e652d`: `cItems > 1` sets `CONFIRM_FLAG_MULTIPLE_ITEMS (0x20)`.
    let mut dw_flags = op.dw_flags;
    if op.c_items > 1 {
        dw_flags |= CONFIRM_FLAG_MULTIPLE_ITEMS;
    }

    // 2. Load guest `shell32.dll.mui` / `shell32.dll` string resources (zero invented fallbacks).
    let Some(store) = GuestStringResourceStore::open_for_module("shell32.dll", "shell32.dll.mui") else {
        return E_FAIL;
    };

    let (plan, file_in_use_guard) = if is_conflict_proxy_guid(&op.cop) {
        match prepare_conflict_proxy_plan(&op, dw_flags, &store) {
            Ok(p) => (p, None),
            Err(hr) => return hr,
        }
    } else {
        match prepare_transfer_confirmation_plan(&op, dw_flags, msg_units.as_deref(), &store) {
            Ok(pair) => pair,
            Err(hr) => return hr,
        }
    };

    // Release the resource store before entering the modal message loop.
    drop(store);

    // 3. Present genuine Win32 modal confirmation dialog (no headless auto-acceptance).
    let file_in_use_ptr = file_in_use_guard.as_ref().map_or(null_mut(), |g| g.0);
    let (response, f_all) = match run_confirm_modal(op.hwnd_owner, &plan, file_in_use_ptr, op.p_auto_retry) {
        Ok(res) => res,
        Err(hr) => return hr,
    };

    // Release may invoke guest code, so finish it before validating the outputs.
    drop(file_in_use_guard);
    // 4. Revalidate caller output buffers after modal guest callbacks before committing results.
    if !accessible(p_response, 1, true) {
        return hresult_from_win32(err::ERROR_NOACCESS);
    }
    if !pf_all.is_null() && !accessible(pf_all, 1, true) {
        return hresult_from_win32(err::ERROR_NOACCESS);
    }

    write_unaligned(p_response, response);
    if !pf_all.is_null() {
        write_unaligned(pf_all, f_all);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    use super::super::undo200::tests::{build_non_string_rsrc_pe, build_synthetic_mui_pe};
    use super::super::undo200::{LANG_EN_US, LANG_NEUTRAL};
    use crate::com::IID_IUnknown;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::path::tests::temp_mount;
    use crate::strings::to_wide_z;
    use crate::types::E_NOINTERFACE;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const PAGE_STRIDE: usize = 0x4000;
    const HR_NOACCESS: HRESULT = hresult_from_win32(err::ERROR_NOACCESS);
    const HR_INVALID_HWND: HRESULT = hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE);
    const HR_REQUIRES_INTERACTIVE: HRESULT =
        hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

    fn zeroed_confirm_op(cop: Guid) -> ConfirmOpWithSize {
        ConfirmOpWithSize {
            cb_size: CONFIRMOP_WITH_SIZE_BYTES as DWORD,
            _pad0: 0,
            op: ConfirmOp {
                dw_flags: 0,
                stg_op: STGOP_COPY,
                is_folder: 0,
                cop,
                item_index: 0,
                item_total: 0,
                c_items: 1,
                psi_item: null_mut(),
                psi_dest: null_mut(),
                hr_error: 0,
                _pad1: 0,
                psz_msg: null(),
                p_auto_retry: null_mut(),
                hwnd_owner: null_mut(),
                c_remaining_items: 0,
                _pad2: 0,
            },
        }
    }

    fn base_confirm_entries() -> Vec<(u16, &'static str)> {
        vec![
            // Recycle & permanent delete
            (0x41ED, "Delete File"),
            (0x41F4, "Delete Folder"),
            (0x4152, "Recycle file %1?"),
            (0x4154, "Permanently delete %1?"),
            (0x4198, "Delete Multiple Items"),
            (0x419E, "Recycle %1 items?"),
            (0x41A0, "Permanently delete %1 items?"),
            (0x41D6, "Recycle these items?"),
            // Access denied & elevated
            (0x4144, "File Access Denied"),
            (0x41B5, "Need permission from %4 to change %1"),
            (0x41B7, "SYSTEM"),
            (0x42C3, "Need admin permission to copy file"),
            (0x42D2, "Need admin permission to move to dest"),
            // Dest path too long
            (0x41BC, "Destination Path Too Long"),
            (0x41BD, "File name %1 is too long"),
            // Table 2 stream loss
            (0x4132, "Confirm Stream Loss"),
            (0x416B, "Copy %1 without extra properties?"),
            (0x416D, "Move %1 without extra properties?"),
            // Table 3 property loss
            (0x41C0, "Confirm Property Loss"),
            (0x41C9, "Copy %1 losing properties?"),
            (0x41CB, "Move %1 losing properties?"),
            (0x41CF, "Rename %1 losing properties?"),
            (0x41D1, "Property Loss Fallback"),
            (0x41D2, "Default op %1 losing properties?"),
            // Table 4 / unexpected error
            (0x41EC, "Error Copying File"),
            (0x41F3, "Error Copying Folder"),
            (0x1802, "Item %1 could not be found"),
            (0x42E2, "Unexpected error: %5 (%3)"),
            (0x41E9, "Error 0x%08X: %s"),
            (0x41EA, "Unspecified shell error"),
            // Cloud delete
            (0x4254, "Delete cloud file?"),
            (0x4251, "Permanently delete cloud file?"),
            // Conflict resolution proxy
            (0x4284, "Replace or Skip Files"),
            (0x4285, "Replace %2 with %1?"),
            // Apply-to-all remaining count
            (0x4220, "Do this for the next %1 conflicts"),
            // Unmatched GUID fallback
            (0x4112, "File Operation"),
            (0x4183, "Confirm operation on %1 (%3)"),
            // In-use fallback
            (0x4142, "File In Use"),
            (0x41AB, "The file is open in another program"),
        ]
    }

    // Minimal native mock IShellItem2 for unit tests.
    #[allow(dead_code)]
    #[repr(C)]
    struct MockShellItem {
        vtbl: *const [usize; 18],
        refs: AtomicU32,
        name: Vec<u16>,
        owner: Option<Vec<u16>>,
        support_item2: bool,
    }

    unsafe extern "win64" fn mock_item_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const MockShellItem);
        let iid = read_unaligned(riid);
        if iid == IID_IUnknown || (obj.support_item2 && iid == IID_IShellItem2) {
            obj.refs.fetch_add(1, Ordering::Relaxed);
            write_unaligned(ppv, this);
            S_OK
        } else {
            write_unaligned(ppv, null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_item_addref(this: *mut c_void) -> u32 {
        let obj = &*(this as *const MockShellItem);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_item_release(this: *mut c_void) -> u32 {
        let obj = &*(this as *const MockShellItem);
        obj.refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_item_stub() -> HRESULT {
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_item_get_display_name(
        this: *mut c_void,
        _sigdn: u32,
        ppsz: *mut *mut u16,
    ) -> HRESULT {
        let obj = &*(this as *const MockShellItem);
        let bytes = obj.name.len() * 2;
        let mem = CoTaskMemAlloc(bytes) as *mut u16;
        if mem.is_null() {
            return E_FAIL;
        }
        std::ptr::copy_nonoverlapping(obj.name.as_ptr(), mem, obj.name.len());
        write_unaligned(ppsz, mem);
        S_OK
    }

    unsafe extern "win64" fn mock_item_get_string(
        this: *mut c_void,
        _pkey: *const PropertyKey,
        ppsz: *mut *mut u16,
    ) -> HRESULT {
        let obj = &*(this as *const MockShellItem);
        let Some(ref own) = obj.owner else {
            return E_FAIL;
        };
        let mem = CoTaskMemAlloc(own.len() * 2) as *mut u16;
        if mem.is_null() {
            return E_FAIL;
        }
        std::ptr::copy_nonoverlapping(own.as_ptr(), mem, own.len());
        write_unaligned(ppsz, mem);
        S_OK
    }

    fn mock_item_vtable() -> &'static [usize; 18] {
        static VTBL: std::sync::OnceLock<[usize; 18]> = std::sync::OnceLock::new();
        VTBL.get_or_init(|| {
            let qi = mock_item_qi as *const () as usize;
            let addref = mock_item_addref as *const () as usize;
            let release = mock_item_release as *const () as usize;
            let stub = mock_item_stub as *const () as usize;
            let disp = mock_item_get_display_name as *const () as usize;
            let gstr = mock_item_get_string as *const () as usize;
            for f in [qi, addref, release, stub, disp, gstr] {
                crate::register_native_va(f as u64, f);
            }
            let mut v = [stub; 18];
            v[0] = qi;
            v[1] = addref;
            v[2] = release;
            v[5] = disp;
            v[17] = gstr;
            v
        })
    }

    fn make_mock_item(name: &str, owner: Option<&str>, support_item2: bool) -> Box<MockShellItem> {
        Box::new(MockShellItem {
            vtbl: mock_item_vtable(),
            refs: AtomicU32::new(1),
            name: to_wide_z(name),
            owner: owner.map(to_wide_z),
            support_item2,
        })
    }

    // Minimal native mock IConfirmationAutoRetry for timer auto-retry testing.
    #[allow(dead_code)]
    #[repr(C)]
    struct MockAutoRetry {
        vtbl: *const [usize; 5],
        interval_ms: u32,
        polls: AtomicU32,
        trigger_on_poll: u32,
    }

    unsafe extern "win64" fn mock_ar_qi(_: *mut c_void, _: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        write_unaligned(ppv, null_mut());
        E_NOINTERFACE
    }
    unsafe extern "win64" fn mock_ar_ref(_: *mut c_void) -> u32 { 1 }
    unsafe extern "win64" fn mock_ar_get_interval(this: *mut c_void, pms: *mut u32) -> HRESULT {
        let obj = &*(this as *const MockAutoRetry);
        write_unaligned(pms, obj.interval_ms);
        S_OK
    }
    unsafe extern "win64" fn mock_ar_should_retry(this: *mut c_void) -> HRESULT {
        let obj = &*(this as *const MockAutoRetry);
        let n = obj.polls.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= obj.trigger_on_poll { S_OK } else { 1 }
    }

    fn mock_auto_retry_vtable() -> &'static [usize; 5] {
        static VTBL: std::sync::OnceLock<[usize; 5]> = std::sync::OnceLock::new();
        VTBL.get_or_init(|| {
            let qi = mock_ar_qi as *const () as usize;
            let r = mock_ar_ref as *const () as usize;
            let gi = mock_ar_get_interval as *const () as usize;
            let sr = mock_ar_should_retry as *const () as usize;
            for f in [qi, r, gi, sr] {
                crate::register_native_va(f as u64, f);
            }
            [qi, r, r, gi, sr]
        })
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn read_dlg_item_text(hdlg: HWND, id: i32) -> String {
        let item = dialog::GetDlgItem(hdlg, id);
        if item.is_null() {
            return String::new();
        }
        read_window_text(item)
    }

    enum HookAction {
        ClickButton { toggle_apply_all: bool, button_id: i32 },
        Close,
        SendTimer,
    }

    struct HookPlan {
        action: HookAction,
        owner_to_check: HWND,
        captured_caption: String,
        captured_body: String,
        captured_apply_all_text: String,
        captured_focus_id: i32,
        has_apply_all: bool,
        has_do_not_show: bool,
        has_skip_button: bool,
        owner_disabled: bool,
        fired: bool,
    }

    impl HookPlan {
        fn new(action: HookAction, owner_to_check: HWND) -> Self {
            Self {
                action,
                owner_to_check,
                captured_caption: String::new(),
                captured_body: String::new(),
                captured_apply_all_text: String::new(),
                captured_focus_id: 0,
                has_apply_all: false,
                has_do_not_show: false,
                has_skip_button: false,
                owner_disabled: false,
                fired: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookPlan>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_confirm_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let has_desc = !dialog::GetDlgItem(hdlg, IDC_DESCRIPTION).is_null()
                    || !dialog::GetDlgItem(hdlg, IDC_DESCRIPTION_LINK).is_null();
                if has_desc {
                    let should_run = TEST_HOOK.with(|p| {
                        p.borrow_mut().as_mut().is_some_and(|pl| {
                            if pl.fired {
                                false
                            } else {
                                pl.fired = true;
                                true
                            }
                        })
                    });
                    if should_run {
                        let caption = read_window_text(hdlg);
                        let body = if !dialog::GetDlgItem(hdlg, IDC_DESCRIPTION).is_null() {
                            read_dlg_item_text(hdlg, IDC_DESCRIPTION)
                        } else {
                            read_dlg_item_text(hdlg, IDC_DESCRIPTION_LINK)
                        };
                        let chk = dialog::GetDlgItem(hdlg, IDC_APPLY_ALL);
                        let has_apply_all = !chk.is_null();
                        let apply_all_text = if has_apply_all {
                            read_window_text(chk)
                        } else {
                            String::new()
                        };
                        let has_do_not_show = !dialog::GetDlgItem(hdlg, IDC_DO_NOT_SHOW).is_null();
                        let has_skip = !dialog::GetDlgItem(hdlg, IDNO).is_null();
                        let focus_h = input::GetFocus();
                        let focus_id = if focus_h.is_null() {
                            0
                        } else {
                            dialog::GetDlgCtrlID(focus_h)
                        };
                        let owner = TEST_HOOK
                            .with(|p| p.borrow().as_ref().map_or(null_mut(), |pl| pl.owner_to_check));
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;

                        TEST_HOOK.with(|p| {
                            if let Some(pl) = p.borrow_mut().as_mut() {
                                pl.captured_caption = caption;
                                pl.captured_body = body;
                                pl.captured_apply_all_text = apply_all_text;
                                pl.captured_focus_id = focus_id;
                                pl.has_apply_all = has_apply_all;
                                pl.has_do_not_show = has_do_not_show;
                                pl.has_skip_button = has_skip;
                                pl.owner_disabled = owner_disabled;
                            }
                        });

                        let act = TEST_HOOK.with(|p| {
                            let b = p.borrow();
                            match b.as_ref().unwrap().action {
                                HookAction::ClickButton { toggle_apply_all, button_id } => {
                                    (0, toggle_apply_all, button_id)
                                }
                                HookAction::Close => (1, false, 0),
                                HookAction::SendTimer => (2, false, 0),
                            }
                        });
                        match act {
                            (0, toggle_all, btn_id) => {
                                if toggle_all {
                                    assert!(!chk.is_null(), "expected IDC_APPLY_ALL checkbox");
                                    message::PostMessageW(chk, wm::BM_CLICK, 0, 0);
                                }
                                let btn = dialog::GetDlgItem(hdlg, btn_id);
                                assert!(!btn.is_null(), "expected dialog button {btn_id}");
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (1, _, _) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            (2, _, _) => {
                                message::PostMessageW(hdlg, wm::TIMER, AUTO_RETRY_TIMER_ID, 0);
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_hook<F: FnOnce()>(plan: HookPlan, f: F) -> HookPlan {
        TEST_HOOK.with(|p| *p.borrow_mut() = Some(plan));
        let ptr = test_confirm_hook as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK.with(|p| p.borrow_mut().take().unwrap())
    }

    unsafe fn create_owner_window(title: &str) -> HWND {
        let cls = to_wide_z("Static");
        let name = to_wide_z(title);
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            name.as_ptr(),
            ws::POPUP,
            0,
            0,
            100,
            40,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    #[test]
    fn export_registered_named_only_without_ordinal_557_conflict() {
        let _: unsafe extern "win64" fn(*const c_void, *mut u32, *mut BOOL) -> HRESULT =
            STORAGE_SHConfirmOperation;

        let ptr = crate::lookup("windows.storage.dll", "STORAGE_SHConfirmOperation")
            .expect("windows.storage.dll!STORAGE_SHConfirmOperation");
        assert_eq!(ptr, STORAGE_SHConfirmOperation as *const ());
        assert!(!crate::is_wine_stub(ptr));

        // Wine 12 windows.storage.spec declares STORAGE_SHConfirmOperation named-only (`-`).
        if let Some(ord_ptr) = crate::lookup_ordinal("windows.storage.dll", 557) {
            assert_ne!(
                ord_ptr, ptr,
                "ordinal #557 must not alias named-only STORAGE_SHConfirmOperation"
            );
        }
    }

    #[test]
    fn negative_validation_missing_mui_headless_and_guard_pages() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let mui_path = en_dir.join("shell32.dll.mui");

        unsafe {
            let mut resp: u32 = 0xDEAD_BEEF;
            let mut f_all: BOOL = 99;
            let mut op = zeroed_confirm_op(STCONFIRM_RECYCLE_STREAM);

            // 1. NULL / wrong cbSize / NULL pResponse / overlapping outputs / invalid text flag bits.
            assert_eq!(STORAGE_SHConfirmOperation(null(), &mut resp, &mut f_all), E_INVALIDARG);
            assert_eq!(resp, 0xDEAD_BEEF);

            op.cb_size = 0x60;
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_INVALIDARG
            );
            op.cb_size = CONFIRMOP_WITH_SIZE_BYTES as DWORD;

            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), null_mut(), &mut f_all),
                E_INVALIDARG
            );

            assert_eq!(
                STORAGE_SHConfirmOperation(
                    (&op as *const ConfirmOpWithSize).cast(),
                    &mut resp,
                    (&mut resp as *mut u32).cast::<BOOL>()
                ),
                E_INVALIDARG
            );

            // dwFlags bits 0 and 1 mutually exclusive; either requires pszMsg != NULL.
            op.op.dw_flags = 0x3;
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_INVALIDARG
            );
            op.op.dw_flags = 0x1;
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_INVALIDARG
            );
            op.op.dw_flags = 0x2;
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_INVALIDARG
            );
            op.op.dw_flags = 0;

            // Invalid owner HWND.
            op.op.hwnd_owner = 0xDEAD_BEEFusize as HWND;
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                HR_INVALID_HWND
            );
            op.op.hwnd_owner = null_mut();

            // 2. Missing / corrupt / non-string / truncated shell32.dll.mui -> E_FAIL (zero invented strings).
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_FAIL
            );
            assert_eq!(resp, 0xDEAD_BEEF);

            std::fs::write(&mui_path, b"not a valid PE mui").unwrap();
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_FAIL
            );

            std::fs::write(&mui_path, build_non_string_rsrc_pe()).unwrap();
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_FAIL
            );

            let entries = base_confirm_entries();
            let valid_pe = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
            std::fs::write(&mui_path, &valid_pe[..0x220]).unwrap();
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                E_FAIL
            );

            // Install valid shell32.dll.mui.
            std::fs::write(&mui_path, &valid_pe).unwrap();

            // 3. Headless without any guest hook MUST refuse honestly (zero auto-acceptance).
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                HR_REQUIRES_INTERACTIVE
            );
            assert_eq!(resp, 0xDEAD_BEEF);
            assert_eq!(f_all, 99);

            // 4. Conflict proxy GUID requires two valid IShellItem2 objects.
            let mut conflict_op = zeroed_confirm_op(STCONFIRM_REPLACE_STREAM);
            assert_eq!(
                STORAGE_SHConfirmOperation(
                    (&conflict_op as *const ConfirmOpWithSize).cast(),
                    &mut resp,
                    &mut f_all
                ),
                E_POINTER
            );
            let mut bad_item = make_mock_item("a.txt", None, false);
            let mut good_item = make_mock_item("b.txt", None, true);
            conflict_op.op.psi_item = (&mut *bad_item as *mut MockShellItem).cast();
            conflict_op.op.psi_dest = (&mut *good_item as *mut MockShellItem).cast();
            assert_eq!(
                STORAGE_SHConfirmOperation(
                    (&conflict_op as *const ConfirmOpWithSize).cast(),
                    &mut resp,
                    &mut f_all
                ),
                E_NOINTERFACE
            );

            // 5. 0x4000 PAGE_NOACCESS guard boundaries for pco, pResponse, pfAll, and pszMsg.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let guard = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );

            assert_eq!(
                STORAGE_SHConfirmOperation(guard.cast(), &mut resp, &mut f_all),
                HR_NOACCESS
            );
            // Partial struct crossing into guard page (cbSize valid at guard - 16).
            let partial = guard.sub(16);
            write_unaligned(partial.cast::<DWORD>(), CONFIRMOP_WITH_SIZE_BYTES as DWORD);
            assert_eq!(
                STORAGE_SHConfirmOperation(partial.cast(), &mut resp, &mut f_all),
                HR_NOACCESS
            );
            // Wrong cbSize right before guard page still returns E_INVALIDARG before touching rest.
            write_unaligned(guard.sub(4).cast::<DWORD>(), 0x40);
            assert_eq!(
                STORAGE_SHConfirmOperation(guard.sub(4).cast(), &mut resp, &mut f_all),
                E_INVALIDARG
            );

            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), guard.cast(), &mut f_all),
                HR_NOACCESS
            );
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, guard.cast()),
                HR_NOACCESS
            );
            op.op.psz_msg = guard.cast();
            assert_eq!(
                STORAGE_SHConfirmOperation((&op as *const ConfirmOpWithSize).cast(), &mut resp, &mut f_all),
                HR_NOACCESS
            );

            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn interactive_modal_confirmations_cover_tables_flags_items_timers_and_unaligned() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let entries = base_confirm_entries();
        let pe64 = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
        std::fs::write(en_dir.join("shell32.dll.mui"), &pe64).unwrap();

        unsafe {
            let owner = create_owner_window("Owner");
            let mut item_a = make_mock_item("report.docx", Some("Alice"), true);
            let mut item_b = make_mock_item("dest.docx", None, true);
            let mut resp: u32 = 99;
            let mut f_all: BOOL = 99;
            let mut hr: HRESULT = E_FAIL;

            // 1. Table 1 single-item STCONFIRM_RECYCLE_STREAM (0x4202 -> 0x4203 Yes/No) + ApplyAll + remaining count.
            let mut op = zeroed_confirm_op(STCONFIRM_RECYCLE_STREAM);
            op.op.hwnd_owner = owner;
            op.op.dw_flags = CONFIRM_FLAG_APPLY_TO_ALL;
            op.op.c_remaining_items = 1234;
            op.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: true, button_id: IDYES },
                    owner,
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&op as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_YES);
            assert_eq!(f_all, TRUE);
            assert!(plan.fired && plan.owner_disabled && plan.has_apply_all);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(plan.captured_caption, "Delete File");
            assert_eq!(plan.captured_body, "Recycle file report.docx?");
            assert_eq!(plan.captured_apply_all_text, "Do this for the next 1,234 conflicts");

            // 2. Table 1 multi-item (cItems > 1 auto-sets 0x20 -> 0x4200 Retry/Skip/Cancel) + IDRETRY clears fAll.
            let mut acc_op = zeroed_confirm_op(STCONFIRM_ACCESS_DENIED_STREAM);
            acc_op.op.dw_flags = CONFIRM_FLAG_APPLY_TO_ALL;
            acc_op.op.c_items = 3;
            acc_op.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: true, button_id: IDRETRY },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&acc_op as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_RETRY);
            assert_eq!(f_all, FALSE); // Retail 0x2ea8e1 clears fAll on Retry.
            assert!(plan.has_skip_button);
            assert_eq!(plan.captured_body, "Need permission from Alice to change report.docx");

            // 3. Elevated CONFIRM_FLAG_ELEVATED (0x40) -> 0x421a, focus IDC_ELEVATE (0x64), initial fAll == TRUE.
            acc_op.op.dw_flags = CONFIRM_FLAG_ELEVATED | CONFIRM_FLAG_APPLY_TO_ALL;
            acc_op.op.stg_op = STGOP_COPY;
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDC_ELEVATE },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&acc_op as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_CONTINUE_ELEVATED);
            assert_eq!(f_all, TRUE);
            assert_eq!(plan.captured_focus_id, IDC_ELEVATE);
            assert_eq!(plan.captured_body, "Need admin permission to copy file");

            // 4. Table 2 (STCONFIRM_STREAM_LOSS_STREAM: STGOP_COPY vs STGOP_MOVE) & Table 3 (STCONFIRM_PROPERTIES_LOSS_STREAM).
            let mut t2 = zeroed_confirm_op(STCONFIRM_STREAM_LOSS_STREAM);
            t2.op.stg_op = STGOP_MOVE;
            t2.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDNO },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&t2 as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        null_mut(), // optional pfAll == NULL
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_NO);
            assert_eq!(plan.captured_body, "Move report.docx without extra properties?");

            let mut t3 = zeroed_confirm_op(STCONFIRM_PROPERTIES_LOSS_STREAM);
            t3.op.stg_op = STGOP_RENAME;
            t3.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(HookAction::Close, null_mut()),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&t3 as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_CANCEL);
            assert_eq!(plan.captured_body, "Rename report.docx losing properties?");

            // 5. Multiple delete (STCONFIRM_RECYCLE_MULTIPLE) formats AddCommas(cItems) & strips ApplyAll.
            let mut del_multi = zeroed_confirm_op(STCONFIRM_RECYCLE_MULTIPLE);
            del_multi.op.dw_flags = CONFIRM_FLAG_APPLY_TO_ALL;
            del_multi.op.c_items = 2500;
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDYES },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&del_multi as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_YES);
            assert!(!plan.has_apply_all);
            assert_eq!(plan.captured_body, "Recycle 2,500 items?");

            // 6. Unexpected error: Table 4 hit (0x80070002) and Table 4 miss (FormatMessageW + 0x41e9).
            let mut unexp = zeroed_confirm_op(STCONFIRM_UNEXPECTED_ERROR);
            unexp.op.stg_op = STGOP_COPY;
            unexp.op.hr_error = 0x8007_0002u32 as i32;
            unexp.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDCANCEL },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&unexp as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_CANCEL);
            assert_eq!(plan.captured_caption, "Error Copying File");
            assert_eq!(plan.captured_body, "Item report.docx could not be found");

            let custom_msg = to_wide_z("disk");
            unexp.op.hr_error = 0x8000_1234u32 as i32;
            unexp.op.dw_flags = CONFIRM_FLAG_CLIP_TEXT;
            unexp.op.psz_msg = custom_msg.as_ptr();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDCANCEL },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&unexp as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(
                plan.captured_body,
                "Unexpected error: Error 0x80001234: Unspecified shell error (disk)"
            );

            // 7. Cloud file delete shows IDC_DO_NOT_SHOW and focuses IDYES.
            let cloud = zeroed_confirm_op(STCONFIRM_DELETE_CLOUDFILE);
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDYES },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&cloud as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_YES);
            assert!(plan.has_do_not_show);
            assert_eq!(plan.captured_focus_id, IDYES);
            assert_eq!(plan.captured_body, "Delete cloud file?");

            // 8. Conflict resolution proxy GUID (STCONFIRM_REPLACE_STREAM) with two IShellItem2s.
            let mut conflict = zeroed_confirm_op(STCONFIRM_REPLACE_STREAM);
            conflict.op.dw_flags = CONFIRM_FLAG_APPLY_TO_ALL;
            conflict.op.psi_item = (&mut *item_a as *mut MockShellItem).cast();
            conflict.op.psi_dest = (&mut *item_b as *mut MockShellItem).cast();
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: true, button_id: IDNO },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&conflict as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_NO);
            assert_eq!(f_all, TRUE);
            assert_eq!(plan.captured_caption, "Replace or Skip Files");
            assert_eq!(plan.captured_body, "Replace dest.docx with report.docx?");

            // 9. Auto-retry COM callback (`pAutoRetry`) dismisses dialog with CONFRESP_RETRY on WM_TIMER.
            let mut auto_retry = MockAutoRetry {
                vtbl: mock_auto_retry_vtable(),
                interval_ms: 50,
                polls: AtomicU32::new(0),
                trigger_on_poll: 1,
            };
            let mut ar_op = zeroed_confirm_op(STCONFIRM_IN_USE_STREAM);
            ar_op.op.p_auto_retry = (&mut auto_retry as *mut MockAutoRetry).cast();
            let _ = with_hook(
                HookPlan::new(HookAction::SendTimer, null_mut()),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        (&ar_op as *const ConfirmOpWithSize).cast(),
                        &mut resp,
                        &mut f_all,
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(resp, CONFRESP_RETRY);
            assert!(auto_retry.polls.load(Ordering::Relaxed) >= 1);

            // 10. Unaligned (+1 byte) ConfirmOpWithSize, pResponse, pfAll + unknown GUID fallback + PE32 flat MUI.
            std::fs::remove_file(en_dir.join("shell32.dll.mui")).unwrap();
            let pe32 = build_synthetic_mui_pe(
                false,
                &[(LANG_NEUTRAL, &[(0x4112, "FlatTitle"), (0x4183, "Fallback %3")])],
            );
            std::fs::write(mount.root.join("shell32.dll.mui"), &pe32).unwrap();

            let mut odd_msg = [0xAAu8; 20];
            let odd_units = to_wide_z("Odd");
            for (i, &u) in odd_units.iter().enumerate() {
                odd_msg[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut raw_op = [0x55u8; CONFIRMOP_WITH_SIZE_BYTES + 4];
            let mut unk_op = zeroed_confirm_op(stconfirm(0x1234));
            unk_op.op.dw_flags = 0x2;
            unk_op.op.psz_msg = odd_msg.as_ptr().add(1).cast::<u16>();
            std::ptr::copy_nonoverlapping(
                (&unk_op as *const ConfirmOpWithSize).cast::<u8>(),
                raw_op.as_mut_ptr().add(1),
                CONFIRMOP_WITH_SIZE_BYTES,
            );
            let mut raw_out = [0xCCu8; 16];
            let plan = with_hook(
                HookPlan::new(
                    HookAction::ClickButton { toggle_apply_all: false, button_id: IDRETRY },
                    null_mut(),
                ),
                || {
                    hr = STORAGE_SHConfirmOperation(
                        raw_op.as_ptr().add(1).cast(),
                        raw_out.as_mut_ptr().add(1).cast::<u32>(),
                        raw_out.as_mut_ptr().add(7).cast::<BOOL>(),
                    );
                },
            );
            assert_eq!(hr, S_OK);
            assert_eq!(read_unaligned(raw_out.as_ptr().add(1).cast::<u32>()), CONFRESP_RETRY);
            assert_eq!(read_unaligned(raw_out.as_ptr().add(7).cast::<BOOL>()), FALSE);
            assert_eq!(plan.captured_caption, "FlatTitle");
            assert_eq!(plan.captured_body, "Fallback Odd");

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }
}
