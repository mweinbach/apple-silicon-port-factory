//! Guest shell settings and restrictions, adapted from Wine 12.0-rc2.
//! dlls/shell32/shellord.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied.
//! dlls/shell32/shell32_main.c, Copyright 1998 Marcus Meissner and Juergen Schmied.
//! dlls/shell32/shpolicy.c, Copyright 1999 Ian Schmidt.
//! dlls/shlwapi/ordinal.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001–2003 Jon Griffiths.
//! include/shlobj.h, Copyright (C) the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_paths::{readable, writable};
use crate::advapi32 as reg;
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::thread::defer_lock;
use crate::types::*;
use std::ptr::null_mut;
use std::sync::Mutex;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const CABINET: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\CabinetState";
const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies";
const REG_BINARY: DWORD = 3;
const REG_DWORD: DWORD = 4;
const RRF_RT_REG_BINARY: DWORD = 8;
const RRF_RT_REG_DWORD: DWORD = 16;

fn get_value(
    root: HANDLE,
    key: &str,
    name: &str,
    types: DWORD,
    dst: &mut [u8],
) -> Result<usize, DWORD> {
    let mut bytes = dst.len() as DWORD;
    let status = unsafe {
        reg::RegGetValueW(
            root,
            to_wide_z(key).as_ptr(),
            to_wide_z(name).as_ptr(),
            types,
            null_mut(),
            dst.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status == err::ERROR_SUCCESS {
        Ok(bytes as usize)
    } else {
        Err(status)
    }
}

fn get_dword(root: HANDLE, key: &str, name: &str, types: DWORD) -> Option<DWORD> {
    let mut raw = [0; 4];
    (get_value(root, key, name, types, &mut raw) == Ok(4)).then(|| DWORD::from_le_bytes(raw))
}

fn set_value(root: HANDLE, key: &str, name: &str, ty: DWORD, data: &[u8]) -> Result<(), DWORD> {
    let status = unsafe {
        reg::RegSetKeyValueW(
            root,
            to_wide_z(key).as_ptr(),
            to_wide_z(name).as_ptr(),
            ty,
            data.as_ptr().cast(),
            data.len() as DWORD,
        )
    };
    if status == err::ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

// CABINETSTATE is 12 bytes even on Win64. Its cLength includes the WORD
// header and may include trailing data from a later version.
const CABINET_SIZE: usize = 12;
const CABINET_DEFAULT: [u8; CABINET_SIZE] = [
    CABINET_SIZE as u8,
    0,
    2,
    0, // cLength, CABINETSTATE_VERSION
    0x0a,
    0x01,
    0,
    0, // SaveLocalView, SimpleDefault, AdminsCreateCommonGroups
    96,
    0,
    0,
    0, // fMenuEnumFilter
];

/// SHELL32.651 and .654. The documented return value tells the caller
/// whether we loaded a stored record. A fallback fills *only* CABINETSTATE.
pub unsafe extern "win64" fn ReadCabinetState(state: *mut u8, length: i32) -> BOOL {
    if state.is_null() || length < CABINET_SIZE as i32 {
        return FALSE;
    }
    let mut data = vec![0; (length as usize).min(u16::MAX as usize)];
    let bytes = get_value(HKCU, CABINET, "Settings", RRF_RT_REG_BINARY, &mut data);
    let size = u16::from_le_bytes([data[0], data[1]]) as usize;
    let stored = bytes == Ok(size) && size >= CABINET_SIZE;
    let out = if stored {
        &data[..size]
    } else {
        &CABINET_DEFAULT[..]
    };
    if !writable(state, out.len()) {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), state, out.len());
    stored as BOOL
}

pub(super) unsafe extern "win64" fn WriteCabinetState(state: *const u8) -> BOOL {
    if !readable(state, 2) {
        return FALSE;
    }
    let size = state.cast::<u16>().read_unaligned() as usize;
    if size < CABINET_SIZE || !readable(state, size) {
        return FALSE;
    }
    let data = std::slice::from_raw_parts(state, size).to_vec();
    set_value(HKCU, CABINET, "Settings", REG_BINARY, &data).is_ok() as BOOL
}

const SSF_SHOWALLOBJECTS: DWORD = 0x0001;
const SSF_SHOWEXTENSIONS: DWORD = 0x0002;
const SSF_SORTCOLUMNS: DWORD = 0x0010;
const SSF_SHOWSYSFILES: DWORD = 0x0020;
const SSF_HIDDEN: DWORD = SSF_SHOWALLOBJECTS | SSF_SHOWSYSFILES;
const SSF_AUTOCHECKSELECT: DWORD = 0x0080_0000;
const SSF_ICONSONLY: DWORD = 0x0100_0000;

// SSF mask, DWORD offset in SHELLSTATE, bit in that word, Explorer\Advanced
// value (where defined). Layout from ShlObj_core.h, mappings from shellord.c,
// MS-GPPREF GlobalFolderOptions and Windows.Data.FileExplorerClassic.
// The two visibility bits share one three-way value, handled together below.
const FIELDS: &[(DWORD, usize, u32, Option<&str>)] = &[
    (SSF_SHOWALLOBJECTS, 0, 0, Some("Hidden")),
    (SSF_SHOWEXTENSIONS, 0, 1, Some("HideFileExt")),
    (0x0000_8000, 0, 2, None), // NoConfirmRecycle
    (SSF_SHOWSYSFILES, 0, 3, Some("Hidden")),
    (0x0000_0008, 0, 4, Some("ShowCompColor")),
    (0x0000_0080, 0, 5, None), // DoubleClickInWebView
    (0x0000_0200, 0, 6, None), // DesktopHTML
    (0x0000_0400, 0, 7, None), // Win95Classic
    (0x0000_0800, 0, 8, Some("DontPrettyPath")),
    (0x0000_0100, 0, 9, Some("ShowAttribCol")),
    (0x0000_1000, 0, 10, Some("MapNetDrvBtn")),
    (0x0000_2000, 0, 11, Some("ShowInfoTip")),
    (0x0000_4000, 0, 12, Some("HideIcons")),
    (0x0002_0000, 0, 13, None), // WebView
    (0x0001_0000, 0, 14, None), // Filter
    (0x0004_0000, 0, 15, Some("ShowSuperHidden")),
    (0x0010_0000, 0, 16, Some("NoNetCrawling")),
    (0x0008_0000, 7, 0, Some("SeparateProcess")),
    (0x0020_0000, 7, 1, None), // StartPanelOn
    (0x0040_0000, 7, 2, None), // ShowStartPage
    (SSF_AUTOCHECKSELECT, 7, 3, Some("UseCheckBoxes")),
    (SSF_ICONSONLY, 7, 4, Some("IconsOnly")),
    (0x0200_0000, 7, 5, Some("ShowTypeOverlay")),
    (0x0400_0000, 7, 6, Some("ShowStatusBar")),
];

fn compact_position(mask: DWORD, word: usize, bit: u32) -> Option<u32> {
    match mask {
        SSF_AUTOCHECKSELECT => Some(13),
        SSF_ICONSONLY => Some(14),
        _ if word == 0 && bit < 13 => Some(bit),
        _ => None,
    }
}

fn replace_bit(word: &mut DWORD, bit: u32, on: bool) {
    *word = (*word & !(1 << bit)) | ((on as DWORD) << bit);
}

// Explorer\ShellState is a byte count followed by the persisted SHELLSTATE.
// Its LONG sort column is 32 bits, including on a 64-bit system. Preserve
// reserved bits and bytes in old records. Ignore malformed or future blobs
// when reading, and never overwrite them to store an unrecognized layout.
const BLOB_SIZE: usize = 36;
struct Settings {
    blob: [u8; BLOB_SIZE],
    bytes: usize,
    known: DWORD,
    on: DWORD,
    sort: [DWORD; 2],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            blob: [0; BLOB_SIZE],
            bytes: 0,
            known: 0,
            on: 0,
            sort: [0; 2],
        }
    }
}

impl Settings {
    fn word(&self, idx: usize) -> DWORD {
        DWORD::from_le_bytes(self.blob[idx * 4..idx * 4 + 4].try_into().unwrap())
    }

    fn put(&mut self, idx: usize, value: DWORD) {
        self.blob[idx * 4..idx * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn load_binary(&mut self) -> Result<(), DWORD> {
        let size = match get_value(
            HKCU,
            EXPLORER,
            "ShellState",
            RRF_RT_REG_BINARY,
            &mut self.blob,
        ) {
            Ok(bytes) => bytes,
            Err(err::ERROR_FILE_NOT_FOUND) => return Ok(()),
            Err(status) => return Err(status),
        };
        // SHELLSTATE_SIZE_{WIN95,NT4,IE4,WIN2K} + sizeof(DWORD)
        if !matches!(size, 16 | 24 | 28 | 36) || self.word(0) as usize != size {
            return Err(err::ERROR_INVALID_DATA);
        }
        self.bytes = size;
        for &(mask, word, bit, _) in FIELDS {
            if 4 * (word + 2) <= size {
                self.known |= mask;
                if self.word(word + 1) & (1 << bit) != 0 {
                    self.on |= mask;
                }
            }
        }
        if size >= 24 {
            self.sort = [self.word(4), self.word(5)];
            self.known |= SSF_SORTCOLUMNS;
        }
        Ok(())
    }

    fn load_advanced(&mut self, selection: DWORD) {
        let value = |name: &str| get_dword(HKCU, ADVANCED, name, RRF_RT_REG_DWORD);
        if selection & SSF_HIDDEN != 0 {
            if let Some(hidden @ 0..=2) = value("Hidden") {
                self.known |= SSF_HIDDEN;
                self.on &= !SSF_HIDDEN;
                self.on |= match hidden {
                    1 => SSF_SHOWALLOBJECTS,
                    2 => SSF_SHOWSYSFILES,
                    _ => 0,
                };
            }
        }
        for &(mask, _, _, name) in FIELDS {
            if mask & selection == 0 || mask & SSF_HIDDEN != 0 {
                continue;
            }
            let Some(raw) = name.and_then(value) else {
                continue;
            };
            self.known |= mask;
            self.on &= !mask;
            // A set HideFileExt suppresses extensions, the inverse of the
            // positive fShowExtensions bit (see Wine shfldr_fs.c).
            if (raw != 0) != (mask == SSF_SHOWEXTENSIONS) {
                self.on |= mask;
            }
        }
    }

    fn store_binary(&mut self, changed: DWORD) -> Result<(), DWORD> {
        let mut needed = if changed & SSF_SORTCOLUMNS != 0 {
            24
        } else {
            16
        };
        for &(mask, word, bit, _) in FIELDS {
            if mask & changed == 0 {
                continue;
            }
            let mut raw = self.word(word + 1);
            replace_bit(&mut raw, bit, self.on & mask != 0);
            self.put(word + 1, raw);
            if word == 7 {
                needed = BLOB_SIZE;
            }
        }
        if changed & SSF_SORTCOLUMNS != 0 {
            self.put(4, self.sort[0]);
            self.put(5, self.sort[1]);
        }
        if self.bytes < needed {
            self.bytes = BLOB_SIZE;
            self.put(0, BLOB_SIZE as DWORD);
            self.put(6, 10); // SHELLSTATEVERSION_WIN2K
        }
        set_value(
            HKCU,
            EXPLORER,
            "ShellState",
            REG_BINARY,
            &self.blob[..self.bytes],
        )
    }
}

impl Settings {
    // Only fields selected by SSF_* may be moved, in either direction.
    // SHELLFLAGSTATE is one DWORD, and the last two flags have moved.
    unsafe fn transfer(
        &mut self,
        words: *mut DWORD,
        mask: DWORD,
        set: bool,
        compact: bool,
    ) -> DWORD {
        let mut changed = 0;
        for &(flag, word, bit, _) in FIELDS {
            if flag & mask == 0 {
                continue;
            }
            let (word, bit) = if compact {
                let Some(bit) = compact_position(flag, word, bit) else {
                    continue;
                };
                (0, bit)
            } else {
                (word, bit)
            };
            let dst = words.add(word);
            if set {
                let enabled = dst.read_unaligned() & (1 << bit) != 0;
                if self.known & flag == 0 || (self.on & flag != 0) != enabled {
                    changed |= flag;
                    self.on = (self.on & !flag) | (if enabled { flag } else { 0 });
                    self.known |= flag;
                }
            } else if self.known & flag != 0 {
                let mut raw = dst.read_unaligned();
                replace_bit(&mut raw, bit, self.on & flag != 0);
                dst.write_unaligned(raw);
            }
        }
        if !compact && mask & SSF_SORTCOLUMNS != 0 {
            if set {
                let sort = [words.add(3).read_unaligned(), words.add(4).read_unaligned()];
                if self.known & SSF_SORTCOLUMNS == 0 || self.sort != sort {
                    changed |= SSF_SORTCOLUMNS;
                    self.known |= SSF_SORTCOLUMNS;
                    self.sort = sort;
                }
            } else if self.known & SSF_SORTCOLUMNS != 0 {
                words.add(3).write_unaligned(self.sort[0]);
                words.add(4).write_unaligned(self.sort[1]);
            }
        }
        changed
    }

    fn save(&mut self, changed: DWORD, new_record: bool, notify: &mut bool) -> Result<(), DWORD> {
        let mut store = |name: &str, value: DWORD| {
            set_value(HKCU, ADVANCED, name, REG_DWORD, &value.to_le_bytes())?;
            *notify = true;
            Ok::<_, DWORD>(())
        };
        if changed & SSF_HIDDEN != 0 {
            // SHOWALLOBJECTS takes precedence when both bits are set.
            let hidden = if self.on & SSF_SHOWALLOBJECTS != 0 {
                1
            } else if self.on & SSF_SHOWSYSFILES != 0 {
                2
            } else {
                0
            };
            store("Hidden", hidden)?;
        }
        for &(mask, _, _, name) in FIELDS {
            if mask & changed == 0 || mask & SSF_HIDDEN != 0 {
                continue;
            }
            if let Some(name) = name {
                let raw = (self.on & mask != 0) != (mask == SSF_SHOWEXTENSIONS);
                store(name, raw as DWORD)?;
            }
        }
        if self.bytes != 0 || new_record {
            // A new record starts with all known settings, including those
            // already backed by Advanced. Otherwise patch selected bits only.
            self.store_binary(if new_record { self.known } else { changed })?;
            *notify = true;
        }
        Ok(())
    }
}

unsafe fn settings(state: LPVOID, mask: DWORD, set: bool, compact: bool) {
    static LOCK: Mutex<()> = Mutex::new(());
    if state.is_null() || mask == 0 {
        return;
    }
    let required = if compact {
        4
    } else if FIELDS
        .iter()
        .any(|&(flag, word, _, _)| mask & flag != 0 && word == 7)
    {
        32
    } else if mask & SSF_SORTCOLUMNS != 0 {
        20
    } else {
        4
    };
    if !readable(state.cast::<u8>(), required) || (!set && !writable(state.cast::<u8>(), required))
    {
        set_last_error(err::ERROR_NOACCESS);
        return;
    }
    let mut notify = false;
    let result = {
        let _guard = defer_lock(&LOCK);
        let mut current = Settings::default();
        let record = current.load_binary();
        // Ordinary Advanced changes do not need to create a second record.
        // Legacy-only options and the sort pair live in the binary structure.
        let new_record = set
            && current.bytes == 0
            && (mask & SSF_SORTCOLUMNS != 0
                || FIELDS
                    .iter()
                    .any(|&(flag, _, _, name)| mask & flag != 0 && name.is_none()));
        if new_record {
            if let Err(status) = record {
                set_last_error(status);
                return;
            }
        }
        current.load_advanced(if new_record { DWORD::MAX } else { mask });
        let changed = current.transfer(state.cast(), mask, set, compact);
        if changed == 0 {
            return;
        }
        current.save(changed, new_record, &mut notify)
    };
    if notify {
        // ShlObj_core.h specifies WM_SETTINGCHANGE with lParam "ShellState".
        // Drop the lock before calling window procedures. Keep the string
        // alive even when a slow guest window outlives the send timeout.
        static NAME: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
        let name = NAME.get_or_init(|| to_wide_z("ShellState"));
        crate::user32::message::SendMessageTimeoutW(
            0xffffusize as HWND,
            0x001a,
            0,
            name.as_ptr() as isize,
            2,
            1000,
            null_mut(),
        );
    }
    if let Err(status) = result {
        set_last_error(status)
    }
}

pub unsafe extern "win64" fn SHGetSetSettings(state: LPVOID, mask: DWORD, set: BOOL) {
    settings(state, mask, set != FALSE, false)
}

pub unsafe extern "win64" fn SHGetSettings(state: LPVOID, mask: DWORD) {
    settings(state, mask, false, true)
}

// RESTRICTIONS values from include/shlobj.h, exact application and value
// spellings from shell32/shpolicy.c. This table is sorted for binary search.
// REST_GREYMSIADS asks for the unnamed value, as it does in Wine.
const POLICY_TABLE: &[(DWORD, &str, &str)] = &[
    (0x0000_0001, "Explorer", "NoRun"),
    (0x0000_0002, "Explorer", "NoClose"),
    (0x0000_0004, "Explorer", "NoSaveSettings"),
    (0x0000_0008, "Explorer", "NoFileMenu"),
    (0x0000_0010, "Explorer", "NoSetFolders"),
    (0x0000_0020, "Explorer", "NoSetTaskbar"),
    (0x0000_0040, "Explorer", "NoDesktop"),
    (0x0000_0080, "Explorer", "NoFind"),
    (0x0000_0100, "Explorer", "NoDrives"),
    (0x0000_0200, "Explorer", "NoDriveAutoRun"),
    (0x0000_0400, "Explorer", "NoDriveTypeAutoRun"),
    (0x0000_0800, "Explorer", "NoNetHood"),
    (0x0000_1000, "Explorer", "NoStartBanner"),
    (0x0000_2000, "Explorer", "RestrictRun"),
    (0x0000_4000, "Explorer", "NoPrinterTabs"),
    (0x0000_8000, "Explorer", "NoDeletePrinter"),
    (0x0001_0000, "Explorer", "NoAddPrinter"),
    (0x0002_0000, "Explorer", "NoStartMenuSubFolders"),
    (0x0004_0000, "Explorer", "MyDocsOnNet"),
    (0x0008_0000, "WinOldApp", "NoRealMode"),
    (0x0010_0000, "Explorer", "EnforceShellExtensionSecurity"),
    (0x0020_0000, "Explorer", "LinkResolveIgnoreLinkInfo"),
    (0x0040_0000, "Explorer", "NoCommonGroups"),
    (0x0080_0000, "Explorer", "SeparateProcess"),
    (0x0100_0000, "Explorer", "NoWebMenu"),
    (0x0200_0000, "Explorer", "NoTrayContextMenu"),
    (0x0400_0000, "Explorer", "NoViewContextMenu"),
    (0x0800_0000, "Explorer", "NoNetConnectDisconnect"),
    (0x1000_0000, "Explorer", "NoLogoff"),
    (0x2000_0000, "Explorer", "NoSettingsWizards"),
    (0x4000_0001, "Explorer", "NoInternetIcon"),
    (0x4000_0002, "Explorer", "NoRecentDocsHistory"),
    (0x4000_0003, "Explorer", "NoRecentDocsMenu"),
    (0x4000_0004, "Explorer", "NoActiveDesktop"),
    (0x4000_0005, "Explorer", "NoActiveDesktopChanges"),
    (0x4000_0006, "Explorer", "NoFavoritesMenu"),
    (0x4000_0007, "Explorer", "ClearRecentDocsOnExit"),
    (0x4000_0008, "Explorer", "ClassicShell"),
    (0x4000_0009, "Explorer", "NoCustomizeWebView"),
    (0x4000_0010, "ActiveDesktop", "NoHTMLWallpaper"),
    (0x4000_0011, "ActiveDesktop", "NoChangingWallpaper"),
    (0x4000_0012, "ActiveDesktop", "NoComponents"),
    (0x4000_0013, "ActiveDesktop", "NoAddingComponents"),
    (0x4000_0014, "ActiveDesktop", "NoDeletingComponents"),
    (0x4000_0015, "ActiveDesktop", "NoClosingComponents"),
    (0x4000_0016, "ActiveDesktop", "NoCloseDragDropBands"),
    (0x4000_0017, "ActiveDesktop", "NoMovingBands"),
    (0x4000_0018, "ActiveDesktop", "NoEditingComponents"),
    (0x4000_0019, "Explorer", "NoResolveSearch"),
    (0x4000_001a, "Explorer", "NoResolveTrack"),
    (0x4000_001b, "Explorer", "ForceCopyACLWithFile"),
    (0x4000_001c, "Explorer", "NoMSAppLogo5ChannelNotify"),
    (0x4000_001d, "Explorer", "NoForgetSoftwareUpdate"),
    (0x4000_001e, "Explorer", "NoSetActiveDesktop"),
    (0x4000_001f, "Explorer", "NoWindowsUpdate"),
    (0x4000_0020, "Explorer", "NoChangeStartMenu"),
    (0x4000_0021, "Explorer", "NoFolderOptions"),
    (0x4000_0022, "Explorer", "FindComputers"),
    (0x4000_0023, "Explorer", "IntelliMenus"),
    (0x4000_0024, "Explorer", "MemCheckBoxInRunDlg"),
    (0x4000_0025, "AddRemoveProgs", "ShowPostSetup"),
    (0x4000_0026, "Explorer", "NoSyncAll"),
    (0x4000_0027, "Explorer", "NoControlPanel"),
    (0x4000_0028, "Explorer", "EnumWorkgroup"),
    (0x4000_0029, "AddRemoveProgs", "NoAddRemovePrograms"),
    (0x4000_002a, "AddRemoveProgs", "NoRemovePage"),
    (0x4000_002b, "AddRemoveProgs", "NoAddPage"),
    (0x4000_002c, "AddRemoveProgs", "NoWindowsSetupPage"),
    (0x4000_002d, "Explorer", ""),
    (0x4000_002e, "Explorer", "NoChangeMappedDriveLabel"),
    (0x4000_002f, "Explorer", "NoChangeMappedDriveComment"),
    (0x4000_0030, "Explorer", "MaxRecentDocs"),
    (0x4000_0031, "Explorer", "NoNetworkConnections"),
    (0x4000_0032, "Explorer", "ForceStartMenuLogoff"),
    (0x4000_0033, "Explorer", "NoWebView"),
    (0x4000_0034, "Explorer", "NoCustomizeThisFolder"),
    (0x4000_0035, "Explorer", "NoEncryption"),
    (0x4000_0036, "Explorer", "AllowFrenchEncryption"),
    (0x4000_0037, "Explorer", "DontShowSuperHidden"),
    (0x4000_0038, "Explorer", "NoShellSearchButton"),
    (0x4000_0039, "Explorer", "NoHardwareTab"),
    (0x4000_003a, "Explorer", "NoRunasInstallPrompt"),
    (0x4000_003b, "Explorer", "PromptRunasInstallNetPath"),
    (0x4000_003c, "Explorer", "NoManageMyComputerVerb"),
    (0x4000_003d, "Explorer", "NoRecentDocsNetHood"),
    (0x4000_003e, "Explorer", "DisallowRun"),
    (0x4000_003f, "Explorer", "NoWelcomeScreen"),
    (0x4000_0040, "Explorer", "RestrictCpl"),
    (0x4000_0041, "Explorer", "DisallowCpl"),
    (0x4000_0042, "Explorer", "NoSMBalloonTip"),
    (0x4000_0043, "Explorer", "NoSMHelp"),
    (0x4000_0044, "Explorer", "NoWinKeys"),
    (0x4000_0045, "Explorer", "NoEncryptOnMove"),
    (0x4000_0046, "Explorer", "DisableLocalMachineRun"),
    (0x4000_0047, "Explorer", "DisableCurrentUserRun"),
    (0x4000_0048, "Explorer", "DisableLocalMachineRunOnce"),
    (0x4000_0049, "Explorer", "DisableCurrentUserRunOnce"),
    (0x4000_004a, "Explorer", "ForceActiveDesktopOn"),
    (0x4000_004b, "Explorer", "NoComputersNearMe"),
    (0x4000_004c, "Explorer", "NoViewOnDrive"),
    (0x4000_004d, "Explorer", "NoNetCrawl"),
    (0x4000_004e, "Explorer", "NoSharedDocs"),
    (0x4000_004f, "Explorer", "NoSMMyDocs"),
    (0x4000_0052, "Explorer", "NoneLegacyShellMode"),
    (0x4000_0061, "Explorer", "StartRunNoHOMEPATH"),
    (0x4100_0001, "Explorer", "NoDisconnect"),
    (0x4100_0002, "Explorer", "NoNTSecurity"),
    (0x4100_0003, "Explorer", "NoFileAssociate"),
    (0x5000_0024, "Explorer", "NoFileUrl"),
];
const NO_POLICY: DWORD = DWORD::MAX;
static CACHE: Mutex<[DWORD; POLICY_TABLE.len()]> = Mutex::new([NO_POLICY; POLICY_TABLE.len()]);

fn restriction(root: HANDLE, sub: &str, name: &str) -> Option<DWORD> {
    // Policy data can also be a four-byte REG_BINARY (e.g. a drive mask).
    get_dword(root, sub, name, RRF_RT_REG_BINARY | RRF_RT_REG_DWORD)
}

/// SHELL32.100 uses its own HKCU table. An absent or malformed policy
/// returns zero without suppressing future lookups.
pub unsafe extern "win64" fn SHRestricted(policy: DWORD) -> DWORD {
    let Ok(index) = POLICY_TABLE.binary_search_by_key(&policy, |&(id, _, _)| id) else {
        return 0;
    };
    let mut cache = defer_lock(&CACHE);
    if cache[index] == NO_POLICY {
        let (_, app, name) = POLICY_TABLE[index];
        let Some(value) = restriction(HKCU, &format!(r"{POLICIES}\{app}"), name) else {
            return 0;
        };
        cache[index] = value;
    }
    cache[index]
}

unsafe fn checked_string(input: LPCWSTR, limit: usize) -> Option<String> {
    let raw = super::wine_paths::checked_units(input, limit).ok()?;
    if raw.len() == limit {
        return None;
    }
    String::from_utf16(&raw).ok()
}

unsafe fn policy_name(input: LPCWSTR) -> Option<String> {
    if input.is_null() {
        Some(String::new())
    } else {
        checked_string(input, 32768)
    }
}

pub(super) unsafe extern "win64" fn SHInitRestricted(_reserved: LPCVOID, key: LPCWSTR) -> BOOL {
    if !key.is_null() {
        let Some(key) = policy_name(key) else {
            return FALSE;
        };
        if !key.eq_ignore_ascii_case("Policy") && !key.eq_ignore_ascii_case(POLICIES) {
            return FALSE;
        }
    }
    defer_lock(&CACHE).fill(NO_POLICY);
    TRUE
}

/// SHLWAPI.271. The fallback applies to opening the root, not to a missing
/// value under an existing machine policy key.
pub(crate) unsafe extern "win64" fn SHGetRestriction(
    key: LPCWSTR,
    sub: LPCWSTR,
    value: LPCWSTR,
) -> DWORD {
    let main = if key.is_null() {
        POLICIES.to_owned()
    } else {
        let Some(name) = policy_name(key) else {
            return 0;
        };
        name
    };
    let (Some(sub), Some(value)) = (policy_name(sub), policy_name(value)) else {
        return 0;
    };
    let main = to_wide_z(&main);
    for root in [HKLM, HKCU] {
        let mut handle = null_mut();
        if reg::RegOpenKeyExW(root, main.as_ptr(), 0, 1, &mut handle) == err::ERROR_SUCCESS {
            let result = restriction(handle, &sub, &value);
            reg::RegCloseKey(handle);
            return result.unwrap_or(0);
        }
    }
    0
}

/// SHLWAPI.266 uses a caller-owned cache parallel to a zero-terminated
/// Win64 POLICYDATA array. Each entry is DWORD, padding, LPCWSTR, LPCWSTR.
pub(crate) unsafe extern "win64" fn SHRestrictionLookup(
    policy: DWORD,
    initial: LPCWSTR,
    table: *const u8,
    cache: *mut DWORD,
) -> DWORD {
    if policy == 0 || !readable(table, 4) || !readable(cache, 1) {
        return 0;
    }
    let table_bytes = crate::heap::size(table.cast_mut().cast()).unwrap_or(usize::MAX);
    let slots = crate::heap::size(cache.cast()).map_or(usize::MAX, |bytes| bytes / 4);
    for i in 0..65536 {
        let entry = table.wrapping_add(i * 24);
        if i * 24 + 4 > table_bytes || !readable(entry, 4) {
            return 0;
        }
        let id = entry.cast::<DWORD>().read_unaligned();
        if id == 0 {
            break;
        }
        if id != policy {
            continue;
        }
        let slot = cache.wrapping_add(i);
        if i >= slots || !readable(slot, 1) {
            return 0;
        }
        let previous = slot.read_unaligned();
        if previous != NO_POLICY {
            return previous;
        }
        if (i + 1) * 24 > table_bytes || !readable(entry, 24) || !writable(slot, 1) {
            return 0;
        }
        let app = entry.add(8).cast::<LPCWSTR>().read_unaligned();
        let name = entry.add(16).cast::<LPCWSTR>().read_unaligned();
        let result = SHGetRestriction(initial, app, name);
        slot.write_unaligned(result);
        return result;
    }
    0
}

// SHSetUnreadMailCountW and SHEnumerateUnreadMailAccountsW are named in
// Wine shell32.spec. Their implementation follows the shellapi.h contracts
// on Microsoft Learn. Only guest HKCU (or an explicit guest HKEY to read)
// participates. The stored command is opaque UTF-16 and is never executed.
const UNREAD_MAIL: &str = r"Software\Microsoft\Windows\CurrentVersion\UnreadMail";
const MAX_ACCOUNT: usize = 256; // registry key component plus terminator
const REG_SZ: DWORD = 1;
static MAIL_LOCK: Mutex<()> = Mutex::new(());

pub unsafe extern "win64" fn SHSetUnreadMailCountW(
    address: LPCWSTR,
    count: DWORD,
    command: LPCWSTR,
) -> HRESULT {
    let Some(address) = checked_string(address, MAX_ACCOUNT) else {
        return E_INVALIDARG;
    };
    // This must remain a single registry key component. The registry
    // accepts '/' and '\' as path separators.
    if address.trim().is_empty()
        || address.contains(['\\', '/'])
        || address.chars().any(char::is_control)
    {
        return E_INVALIDARG;
    }
    let Some(command) = checked_string(command, 32768) else {
        return E_INVALIDARG;
    };
    if command.trim().is_empty() {
        return E_INVALIDARG;
    }
    let command: Vec<u8> = command
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let account = to_wide_z(&format!(r"{UNREAD_MAIL}\{address}"));
    let _guard = defer_lock(&MAIL_LOCK);
    let mut key = null_mut();
    let status = reg::RegCreateKeyExW(
        HKCU,
        account.as_ptr(),
        0,
        null_mut(),
        0,
        2, /* KEY_SET_VALUE */
        null_mut(),
        &mut key,
        null_mut(),
    );
    if status != err::ERROR_SUCCESS {
        return super::hresult_from_win32(status);
    }
    // A repeated address replaces the previous record, including its time.
    // Write the count last so failed metadata writes don't publish a new count.
    let result = set_value(key, "", "Application", REG_SZ, &command)
        .and_then(|_| {
            set_value(
                key,
                "",
                "TimeStamp",
                REG_BINARY,
                &now_filetime().to_le_bytes(),
            )
        })
        .and_then(|_| set_value(key, "", "MessageCount", REG_DWORD, &count.to_le_bytes()));
    reg::RegCloseKey(key);
    result.map_or_else(super::hresult_from_win32, |_| S_OK)
}

pub unsafe extern "win64" fn SHEnumerateUnreadMailAccountsW(
    user: HANDLE,
    index: DWORD,
    address: LPWSTR,
    capacity: i32,
) -> HRESULT {
    if address.is_null() || capacity <= 0 {
        return E_INVALIDARG;
    }
    let user = if user.is_null() { HKCU } else { user };
    let mut buffer = [0u16; MAX_ACCOUNT];
    let mut units = buffer.len() as DWORD;
    let status = {
        let _guard = defer_lock(&MAIL_LOCK);
        let mut key = null_mut();
        let status = reg::RegOpenKeyExW(
            user,
            to_wide_z(UNREAD_MAIL).as_ptr(),
            0,
            8, /* KEY_ENUMERATE_SUB_KEYS */
            &mut key,
        );
        if status != err::ERROR_SUCCESS {
            return super::hresult_from_win32(status);
        }
        let status = reg::RegEnumKeyExW(
            key,
            index,
            buffer.as_mut_ptr(),
            &mut units,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        reg::RegCloseKey(key);
        status
    };
    if status != err::ERROR_SUCCESS {
        return super::hresult_from_win32(status);
    }
    if units >= capacity as DWORD {
        return super::hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let bytes = (units as usize + 1) * 2;
    if !writable(address.cast::<u8>(), bytes) {
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(buffer.as_ptr().cast::<u8>(), address.cast(), bytes);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const HKU: HANDLE = 0x8000_0003usize as HANDLE;

    // Isolate each test from both the default guest registry and its peers.
    // The runtime's registry tests run serially because root overrides are
    // process-wide. Never remove anything except this newly created subtree.
    struct Hive {
        root: HANDLE,
        name: Vec<u16>,
    }

    impl Hive {
        unsafe fn new(root: HANDLE) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let name = to_wide_z(&format!("ShellSettings_{:x}_{nonce}", root as usize));
            let mut key = null_mut();
            let mut disp = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut key,
                    &mut disp
                ),
                0
            );
            assert_eq!(disp, 1);
            let hive = Self { root, name };
            assert_eq!(reg::RegOverridePredefKey(root, key), 0);
            assert_eq!(reg::RegCloseKey(key), 0);
            SHInitRestricted(null(), null());
            hive
        }
    }

    impl Drop for Hive {
        fn drop(&mut self) {
            unsafe {
                reg::RegOverridePredefKey(self.root, null_mut());
                reg::RegDeleteTreeW(HKU, self.name.as_ptr());
                SHInitRestricted(null(), null());
            }
        }
    }

    #[test]
    fn settings_registration_keeps_private_ordinals_unnamed() {
        let enumerate: unsafe extern "win64" fn(HANDLE, DWORD, LPWSTR, i32) -> HRESULT =
            SHEnumerateUnreadMailAccountsW;
        let mail: unsafe extern "win64" fn(LPCWSTR, DWORD, LPCWSTR) -> HRESULT =
            SHSetUnreadMailCountW;
        assert_eq!(
            crate::lookup("shell32.dll", "SHEnumerateUnreadMailAccountsW"),
            Some(enumerate as *const ())
        );
        assert_eq!(
            crate::lookup("shell32.dll", "SHSetUnreadMailCountW"),
            Some(mail as *const ())
        );
        let get: unsafe extern "win64" fn(LPVOID, DWORD) = SHGetSettings;
        let settings: unsafe extern "win64" fn(LPVOID, DWORD, BOOL) = SHGetSetSettings;
        let restricted: unsafe extern "win64" fn(DWORD) -> DWORD = SHRestricted;
        let read: unsafe extern "win64" fn(*mut u8, i32) -> BOOL = ReadCabinetState;
        let write: unsafe extern "win64" fn(*const u8) -> BOOL = WriteCabinetState;
        let init: unsafe extern "win64" fn(LPCVOID, LPCWSTR) -> BOOL = SHInitRestricted;
        let lookup: unsafe extern "win64" fn(DWORD, LPCWSTR, *const u8, *mut DWORD) -> DWORD =
            SHRestrictionLookup;
        let restriction: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR) -> DWORD =
            SHGetRestriction;
        assert_eq!(
            crate::lookup("shell32.dll", "SHGetSettings"),
            Some(get as *const ())
        );
        for (slot, name, addr) in [
            (68, "SHGetSetSettings", settings as *const ()),
            (100, "SHRestricted", restricted as *const ()),
            (654, "ReadCabinetState", read as *const ()),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(addr), "{name}");
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", slot),
                Some(addr),
                "{name}"
            );
        }
        for (slot, name, addr) in [
            (68, "SHGetSetSettings", settings as *const ()),
            (100, "SHRestricted", restricted as *const ()),
        ] {
            assert_eq!(
                crate::lookup("windows_storage.dll", name),
                Some(addr),
                "{name}"
            );
            assert_eq!(
                crate::lookup_ordinal("windows_storage.dll", slot),
                Some(addr),
                "{name}"
            );
        }
        for (dll, slot, name, addr) in [
            ("shell32.dll", 244, "SHInitRestricted", init as *const ()),
            ("shell32.dll", 651, "OldReadCabinetState", read as *const ()),
            ("shell32.dll", 652, "WriteCabinetState", write as *const ()),
            (
                "shlwapi.dll",
                266,
                "SHRestrictionLookup",
                lookup as *const (),
            ),
            (
                "shlwapi.dll",
                271,
                "SHGetRestriction",
                restriction as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal(dll, slot), Some(addr), "{name}");
            assert_eq!(crate::lookup(dll, name), None);
            assert_eq!(crate::lookup(dll, &format!("#{slot}")), None);
        }
    }

    #[test]
    fn cabinet_default_roundtrip_and_invalid_size_preserve_guards() {
        unsafe {
            let _user = Hive::new(HKCU);
            let mut raw = [0xabu8; 16];
            let ptr = raw.as_mut_ptr().add(1);
            assert_eq!(ReadCabinetState(null_mut(), 12), FALSE);
            assert_eq!(ReadCabinetState(ptr, 11), FALSE);
            assert_eq!(ReadCabinetState(ptr, -1), FALSE);
            assert_eq!(raw, [0xab; 16]);
            assert_eq!(ReadCabinetState(ptr, 14), FALSE);
            assert_eq!(&raw[1..13], &[12, 0, 2, 0, 10, 1, 0, 0, 96, 0, 0, 0]);
            assert_eq!(&raw[13..], &[0xab; 3]);
            assert_eq!(WriteCabinetState(null()), FALSE);
            ptr.cast::<u16>().write_unaligned(11);
            assert_eq!(WriteCabinetState(ptr), FALSE);
            let record = [14, 0, 3, 0, 0x21, 1, 0, 0, 0x40, 0, 0, 0, 0x55, 0x66];
            raw[1..15].copy_from_slice(&record);
            assert_eq!(WriteCabinetState(ptr), TRUE);
            raw[1..15].fill(0xff);
            assert_eq!(ReadCabinetState(ptr, 12), FALSE);
            assert_eq!(&raw[1..13], &CABINET_DEFAULT);
            assert_eq!(&raw[13..15], &[0xff; 2]);
            assert_eq!(ReadCabinetState(ptr, 14), TRUE);
            assert_eq!(&raw[1..15], &record);
            set_value(HKCU, CABINET, "Settings", REG_BINARY, &record[..12]).unwrap();
            assert_eq!(ReadCabinetState(ptr, 14), FALSE);
            assert_eq!(&raw[1..13], &CABINET_DEFAULT);
            assert_eq!((raw[0], raw[15]), (0xab, 0xab));
        }
    }

    fn advanced(name: &str, value: DWORD) {
        set_value(HKCU, ADVANCED, name, REG_DWORD, &value.to_le_bytes()).unwrap();
    }

    #[test]
    fn short_guest_structures_leave_memory_and_the_registry_unchanged() {
        unsafe {
            let _user = Hive::new(HKCU);
            let raw = crate::heap::alloc(4, true).cast::<u8>();
            assert!(!raw.is_null());
            raw.cast::<DWORD>().write_unaligned(12);
            assert_eq!(WriteCabinetState(raw), FALSE);
            assert_eq!(ReadCabinetState(raw, 12), FALSE);
            assert_eq!(raw.cast::<DWORD>().read_unaligned(), 12);
            let mut cabinet = [0u8; 12];
            assert_eq!(ReadCabinetState(cabinet.as_mut_ptr(), 12), FALSE);
            assert_eq!(cabinet, CABINET_DEFAULT);
            SHGetSetSettings(raw.cast(), SSF_SORTCOLUMNS, TRUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            let mut cache = DWORD::MAX;
            assert_eq!(SHRestrictionLookup(12, null(), raw, &mut cache), 0);
            assert_eq!(cache, DWORD::MAX);
            assert_eq!(raw.cast::<DWORD>().read_unaligned(), 12);
            assert!(crate::heap::free(raw.cast()));
        }
    }

    #[test]
    fn advanced_masking_and_compact_layout_are_distinct_from_shellstate() {
        unsafe {
            let _user = Hive::new(HKCU);
            let mut raw = [0xa5u8; 6];
            let compact = raw.as_mut_ptr().add(1).cast::<DWORD>();
            SHGetSettings(compact.cast(), DWORD::MAX);
            assert_eq!(raw, [0xa5; 6]); // absent values leave the caller's flags alone
            advanced("Hidden", 2);
            advanced("HideFileExt", 0);
            advanced("ShowInfoTip", 0);
            advanced("UseCheckBoxes", 1);
            advanced("IconsOnly", 0);
            set_value(HKCU, ADVANCED, "MapNetDrvBtn", REG_BINARY, &[0; 4]).unwrap();
            compact.write_unaligned(0xffff_ffff);
            SHGetSettings(
                compact.cast(),
                SSF_HIDDEN | SSF_SHOWEXTENSIONS | 0x3800 | SSF_AUTOCHECKSELECT | SSF_ICONSONLY,
            );
            assert_eq!(
                compact.read_unaligned(),
                !((1 << 0) | (1 << 11) | (1 << 14))
            );
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));

            let mut full = [0x3cu8; 34];
            let words = full.as_mut_ptr().add(1).cast::<DWORD>();
            words.write_unaligned(0);
            words.add(7).write_unaligned(0);
            SHGetSetSettings(
                words.cast(),
                SSF_HIDDEN | SSF_SHOWEXTENSIONS | SSF_AUTOCHECKSELECT | SSF_ICONSONLY,
                FALSE,
            );
            assert_eq!(words.read_unaligned(), (1 << 1) | (1 << 3));
            assert_eq!(words.add(7).read_unaligned(), 1 << 3);
            assert_eq!(&full[5..29], &[0x3c; 24]);
            words.write_unaligned((1 << 0) | (1 << 11));
            words.add(7).write_unaligned((1 << 4) | (1 << 6));
            SHGetSetSettings(
                words.cast(),
                SSF_HIDDEN | SSF_SHOWEXTENSIONS | 0x2000 | SSF_ICONSONLY | 0x0400_0000,
                TRUE,
            );
            for (name, expected) in [
                ("Hidden", 1),
                ("HideFileExt", 1),
                ("ShowInfoTip", 1),
                ("IconsOnly", 1),
                ("UseCheckBoxes", 1),
                ("ShowStatusBar", 1),
            ] {
                assert_eq!(
                    get_dword(HKCU, ADVANCED, name, RRF_RT_REG_DWORD),
                    Some(expected),
                    "{name}"
                );
            }
            compact.write_unaligned(0);
            SHGetSettings(compact.cast(), DWORD::MAX);
            assert_eq!(
                compact.read_unaligned(),
                (1 << 0) | (1 << 11) | (1 << 13) | (1 << 14)
            );
            assert_eq!((full[0], full[33]), (0x3c, 0x3c));
        }
    }

    #[test]
    fn hidden_value_selects_only_requested_fields_and_preserves_unrelated_settings() {
        unsafe {
            let _user = Hive::new(HKCU);
            let mut compact = DWORD::MAX;
            advanced("Hidden", 0);
            SHGetSettings((&mut compact as *mut DWORD).cast(), SSF_SHOWALLOBJECTS);
            assert_eq!(compact, DWORD::MAX & !1);
            advanced("Hidden", 1);
            SHGetSettings((&mut compact as *mut DWORD).cast(), SSF_SHOWSYSFILES);
            assert_eq!(compact, DWORD::MAX & !9);
            let mut full = [0u32; 8];
            advanced("SomeOtherSetting", 1234);
            SHGetSetSettings(full.as_mut_ptr().cast(), SSF_SHOWALLOBJECTS, TRUE);
            assert_eq!(
                get_dword(HKCU, ADVANCED, "Hidden", RRF_RT_REG_DWORD),
                Some(0)
            );
            full[0] = 1 << 3;
            SHGetSetSettings(full.as_mut_ptr().cast(), SSF_SHOWSYSFILES, TRUE);
            assert_eq!(
                get_dword(HKCU, ADVANCED, "Hidden", RRF_RT_REG_DWORD),
                Some(2)
            );
            assert_eq!(
                get_dword(HKCU, ADVANCED, "SomeOtherSetting", RRF_RT_REG_DWORD),
                Some(1234)
            );
        }
    }

    #[test]
    fn persisted_sort_pair_and_legacy_flags_preserve_reserved_words() {
        unsafe {
            let _user = Hive::new(HKCU);
            let mut raw = [0x42u8; 34];
            let words = raw.as_mut_ptr().add(1).cast::<DWORD>();
            words.write_unaligned(1 << 2);
            words.add(3).write_unaligned(17);
            words.add(4).write_unaligned((-1i32) as DWORD);
            SHGetSetSettings(words.cast(), SSF_SORTCOLUMNS | 0x8000, TRUE);
            let mut stored = Settings::default();
            stored.load_binary().unwrap();
            assert_eq!(stored.bytes, 36);
            assert_eq!(stored.word(1), 1 << 2);
            assert_eq!(stored.word(6), 10);
            stored.put(2, 0xf00d);
            stored.put(8, 0x8000_0002);
            set_value(HKCU, EXPLORER, "ShellState", REG_BINARY, &stored.blob).unwrap();
            words.write_unaligned(0);
            words.add(3).write_unaligned(0);
            words.add(4).write_unaligned(0);
            words.add(7).write_unaligned(0);
            SHGetSetSettings(words.cast(), SSF_SORTCOLUMNS | 0x8000 | 0x0020_0000, FALSE);
            assert_eq!(words.read_unaligned(), 1 << 2);
            assert_eq!(words.add(3).read_unaligned(), 17);
            assert_eq!(words.add(4).read_unaligned(), DWORD::MAX);
            assert_eq!(words.add(7).read_unaligned(), 2);
            assert_eq!(words.add(5).read_unaligned(), 0x4242_4242);
            words.write_unaligned(1 << 11);
            SHGetSetSettings(words.cast(), 0x2000, TRUE);
            let mut updated = Settings::default();
            updated.load_binary().unwrap();
            assert_eq!(updated.word(1), (1 << 2) | (1 << 11));
            assert_eq!(updated.word(2), 0xf00d);
            assert_eq!(updated.word(8), 0x8000_0002);
            let malformed = [0x42u8; 16];
            set_value(HKCU, EXPLORER, "ShellState", REG_BINARY, &malformed).unwrap();
            SHGetSetSettings(words.cast(), SSF_SORTCOLUMNS, TRUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            let mut result = [0u8; 16];
            assert_eq!(
                get_value(HKCU, EXPLORER, "ShellState", RRF_RT_REG_BINARY, &mut result),
                Ok(16)
            );
            assert_eq!(result, malformed);
            assert_eq!((raw[0], raw[33]), (0x42, 0x42));
        }
    }

    #[test]
    fn policy_cache_and_shell_restriction_lookup_have_distinct_scopes() {
        unsafe {
            let _user = Hive::new(HKCU);
            let _machine = Hive::new(HKLM);
            assert!(POLICY_TABLE.windows(2).all(|pair| pair[0].0 < pair[1].0));
            let app = to_wide_z("Explorer");
            let name = to_wide_z("NoDrives");
            let key = format!(r"{POLICIES}\Explorer");
            assert_eq!(SHRestricted(0x100), 0);
            set_value(HKCU, &key, "NoDrives", REG_BINARY, &0x140u32.to_le_bytes()).unwrap();
            assert_eq!(SHRestricted(0x100), 0x140);
            set_value(HKCU, &key, "NoDrives", REG_DWORD, &7u32.to_le_bytes()).unwrap();
            assert_eq!(SHInitRestricted(null(), to_wide_z("Other").as_ptr()), FALSE);
            assert_eq!(SHRestricted(0x100), 0x140);
            assert_eq!(SHInitRestricted(null(), to_wide_z("pOLicY").as_ptr()), TRUE);
            assert_eq!(SHRestricted(0x100), 7);
            assert_eq!(SHRestricted(0x1234_5678), 0);
            assert_eq!(SHInitRestricted(null(), to_wide_z(POLICIES).as_ptr()), TRUE);
            assert_eq!(SHGetRestriction(null(), app.as_ptr(), name.as_ptr()), 7);
            set_value(HKLM, &key, "OtherName", REG_DWORD, &11u32.to_le_bytes()).unwrap();
            assert_eq!(SHGetRestriction(null(), app.as_ptr(), name.as_ptr()), 0);
            set_value(HKLM, &key, "NoDrives", REG_DWORD, &31u32.to_le_bytes()).unwrap();
            assert_eq!(SHGetRestriction(null(), app.as_ptr(), name.as_ptr()), 31);
            assert_eq!(SHRestricted(0x100), 7);

            let mut table = [0u8; 54];
            let entry = table.as_mut_ptr().add(1);
            entry.cast::<DWORD>().write_unaligned(0x111);
            entry.add(24).cast::<DWORD>().write_unaligned(0x222);
            entry
                .add(32)
                .cast::<LPCWSTR>()
                .write_unaligned(app.as_ptr());
            entry
                .add(40)
                .cast::<LPCWSTR>()
                .write_unaligned(name.as_ptr());
            let mut data = [0xffu8; 10];
            let cache = data.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(SHRestrictionLookup(0x333, null(), entry, cache), 0);
            assert_eq!(SHRestrictionLookup(0x222, null(), entry, cache), 31);
            assert_eq!(cache.read_unaligned(), DWORD::MAX);
            assert_eq!(cache.add(1).read_unaligned(), 31);
            cache.add(1).write_unaligned(42);
            assert_eq!(SHRestrictionLookup(0x222, null(), entry, cache), 42);
            assert_eq!(SHRestrictionLookup(0x222, null(), entry, null_mut()), 0);
            assert_eq!(SHRestrictionLookup(0x222, null(), null(), cache), 0);
            assert_eq!((data[0], data[9]), (0xff, 0xff));
        }
    }

    #[test]
    fn restrictions_resolve_policy_subkeys_and_ignore_malformed_records() {
        unsafe {
            let _user = Hive::new(HKCU);
            let old_app = format!(r"{POLICIES}\WinOldApp");
            let desktop = format!(r"{POLICIES}\ActiveDesktop");
            set_value(HKCU, &old_app, "NoRealMode", REG_BINARY, &[9, 0]).unwrap();
            assert_eq!(SHRestricted(0x0008_0000), 0);
            set_value(HKCU, &old_app, "NoRealMode", REG_DWORD, &3u32.to_le_bytes()).unwrap();
            set_value(
                HKCU,
                &desktop,
                "NoChangingWallpaper",
                REG_DWORD,
                &9u32.to_le_bytes(),
            )
            .unwrap();
            assert_eq!(SHRestricted(0x0008_0000), 3);
            assert_eq!(SHRestricted(0x4000_0011), 9);
            set_value(
                HKCU,
                &desktop,
                "NoChangingWallpaper",
                REG_DWORD,
                &7u32.to_le_bytes(),
            )
            .unwrap();
            assert_eq!(SHInitRestricted(null(), usize::MAX as LPCWSTR), FALSE);
            assert_eq!(SHRestricted(0x4000_0011), 9);
            assert_eq!(SHInitRestricted(null(), null()), TRUE);
            assert_eq!(SHRestricted(0x4000_0011), 7);
        }
    }

    #[test]
    fn unread_settings_update_only_the_selected_guest_hive_and_account() {
        unsafe {
            let _user = Hive::new(HKCU);
            let title = "Demo@Example.Invalid";
            let account = to_wide_z(title);
            let command = to_wide_z("reader.exe --test");
            let mut raw = [0x57u8; 80];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                SHSetUnreadMailCountW(null(), 1, command.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SHSetUnreadMailCountW(account.as_ptr(), 1, null()),
                E_INVALIDARG
            );
            assert_eq!(
                SHSetUnreadMailCountW(to_wide_z("nested/name").as_ptr(), 1, command.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SHSetUnreadMailCountW(account.as_ptr(), 1, to_wide_z("").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(null_mut(), 0, out, 36),
                super::super::hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(
                SHSetUnreadMailCountW(account.as_ptr(), 7, command.as_ptr()),
                S_OK
            );
            let key = format!(r"{UNREAD_MAIL}\{title}");
            assert_eq!(
                get_dword(HKCU, &key, "MessageCount", RRF_RT_REG_DWORD),
                Some(7)
            );
            let mut time = [0; 8];
            assert_eq!(
                get_value(HKCU, &key, "TimeStamp", RRF_RT_REG_BINARY, &mut time),
                Ok(8)
            );
            assert_ne!(u64::from_le_bytes(time), 0);
            let replacement = to_wide_z("opaque text ☃");
            assert_eq!(
                SHSetUnreadMailCountW(account.as_ptr(), 0, replacement.as_ptr()),
                S_OK
            );
            assert_eq!(
                get_dword(HKCU, &key, "MessageCount", RRF_RT_REG_DWORD),
                Some(0)
            );
            let mut bytes = [0; 64];
            let expected: Vec<u8> = replacement.iter().flat_map(|v| v.to_le_bytes()).collect();
            assert_eq!(
                get_value(HKCU, &key, "Application", 2, &mut bytes),
                Ok(expected.len())
            );
            assert_eq!(&bytes[..expected.len()], expected);
            let mut user = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(HKU, _user.name.as_ptr(), 0, 0x20019, &mut user),
                0
            );
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 0, out, account.len() as i32 - 1),
                super::super::hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(raw, [0x57; 80]);
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 0, out, account.len() as i32),
                S_OK
            );
            assert_eq!(crate::strings::from_wide(out), title);
            assert_eq!(raw[0], 0x57);
            assert_eq!(raw[account.len() * 2 + 1], 0x57);
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 1, out, 36),
                super::super::hresult_from_win32(259)
            );
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 0, out, 0),
                E_INVALIDARG
            );
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 0, null_mut(), 36),
                E_INVALIDARG
            );
            assert_eq!(reg::RegCloseKey(user), 0);
            assert_eq!(
                SHEnumerateUnreadMailAccountsW(user, 0, out, 36),
                super::super::hresult_from_win32(err::ERROR_INVALID_HANDLE)
            );
            assert_eq!(SHEnumerateUnreadMailAccountsW(null_mut(), 0, out, 36), S_OK);
        }
    }
}
