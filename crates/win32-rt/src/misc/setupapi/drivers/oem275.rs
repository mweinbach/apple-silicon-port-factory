//! Verified Windows SDK & retail `setupapi.dll!SetupDiSelectOEMDrv`
//! implementation replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `SetupDiSelectOEMDrv` (Wine 12 `setupapi.spec` named-only `-`; Windows SDK
//!   `setupapi.h`:
//!   `WINSETUPAPI BOOL WINAPI SetupDiSelectOEMDrv(HWND hwndParent, HDEVINFO DeviceInfoSet, PSP_DEVINFO_DATA DeviceInfoData)`).
//!
//! # Verified behavioral contract
//! - Validates `DeviceInfoSet` (`ERROR_INVALID_HANDLE`), optional writable
//!   `DeviceInfoData` (`ERROR_INVALID_PARAMETER` / `ERROR_NO_SUCH_DEVINST` /
//!   `ERROR_INVALID_USER_BUFFER`), and associated setup class GUID
//!   (`ERROR_NO_ASSOCIATED_CLASS`).
//! - Uses `hwndParent` as the modal owner when non-NULL (without overwriting
//!   `SP_DEVINSTALL_PARAMS.hwndParent`), or falls back to
//!   `SP_DEVINSTALL_PARAMS.hwndParent` when NULL, validating window existence
//!   (`ERROR_INVALID_WINDOW_HANDLE`) and thread ownership
//!   (`ERROR_WINDOW_OF_OTHER_THREAD`).
//! - Enforces quiet/non-interactive (`SetupGetNonInteractiveMode`,
//!   `DI_QUIETINSTALL`, headless without active guest hook ->
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION`), registered class/device
//!   installer (`ERROR_CALL_NOT_IMPLEMENTED`), `DI_NODI_DEFAULTACTION`
//!   (`ERROR_DI_DO_DEFAULT`), unsupported selection/search flag
//!   (`DI_USECI_SELECTSTRINGS`, `DI_FLAGSEX_DRIVERLIST_FROM_URL`,
//!   `DI_FLAGSEX_ALTPLATFORM_DRVSEARCH` -> `ERROR_NOT_SUPPORTED`), and
//!   reentrancy (`ERROR_BUSY`) gates before launching UI.
//! - Prompts for a local guest OEM path via `oemdisk269::prompt` (honoring
//!   `DI_NOBROWSE` and preserving `DI_SHOWOEM`), revalidates handle/device/
//!   params/installers after modal interaction, stages actual INF candidates
//!   from guest-local `.inf` files via `driver_scan::search` and
//!   `Request::candidates` without mutating `HDEVINFO` state, offers staged
//!   candidates via `"Select a driver"` modal dialogs matching `selection.rs`,
//!   revalidates after every modal interaction, and atomically commits
//!   `DriverPath`, flags, driver list(s), selected driver, and
//!   `DeviceInfoData.ClassGuid` ONLY on acceptance.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::selection::{MAX_CHOICES, SELECTING};

use super::super::oemdisk269;
use super::*;
use crate::kernel32::guest;
use crate::teb::thread_id;
use crate::types::err;
use crate::user32::window;

const DI_SHOWCOMPAT: u32 = 2;
const DI_SHOWCLASS: u32 = 4;
const DI_QUIETINSTALL: u32 = 0x0080_0000;
const DI_USECI_SELECTSTRINGS: u32 = 0x0800_0000;

const ERROR_BUSY: u32 = 170;
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;
const ERROR_DI_BAD_PATH: u32 = 0xe000_0214;

struct SearchGuard {
    id: usize,
    cookie: usize,
}

impl Drop for SearchGuard {
    fn drop(&mut self) {
        let (table, complete) = searches();
        let mut active = table.lock().unwrap();
        if active.get(&self.id).is_some_and(|s| s.cookie == self.cookie) {
            active.remove(&self.id);
            complete.notify_all();
        }
    }
}

#[derive(PartialEq)]
struct StateSnapshot {
    record: Option<[u8; 32]>,
    class: [u8; 16],
    flags: u32,
    flags_ex: u32,
    parent: usize,
    driver_path: Vec<u16>,
    selected: Option<(u32, usize)>,
    class_cookies: Vec<(usize, u32, u32, usize)>,
    compat_cookies: Vec<(usize, u32, u32, usize)>,
}

impl StateSnapshot {
    unsafe fn capture(
        state: &InstallParams,
        class: Option<[u8; 16]>,
        data: *mut u8,
    ) -> Result<Self, u32> {
        let class = class
            .filter(|g| *g != [0; 16])
            .ok_or(ERROR_NO_ASSOCIATED_CLASS)?;
        let record = if data.is_null() {
            None
        } else {
            if !guest::writable(data, 32) {
                return Err(ERROR_INVALID_USER_BUFFER);
            }
            Some(guest::read::<32>(data).map_err(|_| ERROR_INVALID_USER_BUFFER)?)
        };
        let identity = |d: &Driver| (d.cookie, d.rank, d.flags, d.private);
        Ok(Self {
            record,
            class,
            flags: state.flags,
            flags_ex: state.flags_ex,
            parent: state.parent,
            driver_path: state.driver_path.clone(),
            selected: state.drivers.selected,
            class_cookies: state.drivers.class.iter().map(identity).collect(),
            compat_cookies: state.drivers.compatible.iter().map(identity).collect(),
        })
    }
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

fn check_installers(device: Option<&DevEntry>, class: [u8; 16]) -> Result<(), u32> {
    let has_installer = match device {
        Some(dev) => cfgmgr::has_installer(dev)?,
        None => cfgmgr::has_class_installer(&class)?,
    };
    if has_installer {
        log::warn!("SetupDiSelectOEMDrv cannot run registered installers");
        return Err(ERROR_CALL_NOT_IMPLEMENTED);
    }
    Ok(())
}

unsafe fn check_preconditions(snapshot: &StateSnapshot) -> Result<(), u32> {
    if SetupGetNonInteractiveMode() != FALSE || snapshot.flags & DI_QUIETINSTALL != 0 {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }
    if snapshot.flags & DI_NODI_DEFAULTACTION != 0 {
        return Err(ERROR_DI_DO_DEFAULT);
    }
    if snapshot.flags & DI_USECI_SELECTSTRINGS != 0
        || snapshot.flags_ex
            & (DI_FLAGSEX_DRIVERLIST_FROM_URL | DI_FLAGSEX_ALTPLATFORM_DRVSEARCH)
            != 0
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

fn scan_oem_models(
    set: HANDLE,
    path: &str,
    single_inf: bool,
    recursive: bool,
    class: [u8; 16],
) -> Result<Vec<Arc<Model>>, u32> {
    let id = set as usize;
    let cookie = new_cookie();
    let (table, _) = searches();
    {
        let mut active = table.lock().unwrap();
        if active.contains_key(&id) {
            return Err(ERROR_BUSY);
        }
        active.insert(
            id,
            Pending {
                cookie,
                cancelled: false,
                owner: std::thread::current().id(),
            },
        );
    }
    let _guard = SearchGuard { id, cookie };
    let stop = || {
        table
            .lock()
            .unwrap()
            .get(&id)
            .is_none_or(|s| s.cancelled || s.cookie != cookie)
    };
    let models = driver_scan::search(path, single_inf, recursive, false, class, stop)?;
    if table
        .lock()
        .unwrap()
        .get(&id)
        .is_none_or(|s| s.cancelled || s.cookie != cookie)
    {
        return Err(ERROR_CANCELLED);
    }
    Ok(models)
}

fn stage_candidates(
    snapshot: &StateSnapshot,
    device: Option<&DevEntry>,
    oem_path: &str,
    single_inf: bool,
    models: Vec<Arc<Model>>,
) -> Result<(Vec<Driver>, Vec<Driver>, Vec<(u32, usize, Arc<Model>)>), u32> {
    let hardware = device
        .map(|d| positions(cfgmgr::device_ids(d, false)))
        .unwrap_or_default();
    let compatible = device
        .map(|d| positions(cfgmgr::device_ids(d, true)))
        .unwrap_or_default();
    let excluded_class = cfgmgr::excluded_class(snapshot.class)?;

    let mut scan_flags = snapshot.flags & !DI_COMPAT_FROM_CLASS;
    if single_inf {
        scan_flags |= DI_ENUMSINGLEINF;
    } else {
        scan_flags &= !DI_ENUMSINGLEINF;
    }
    let scan_flags_ex = snapshot.flags_ex & !DI_FLAGSEX_INSTALLEDDRIVER;

    let make_req = |kind, hw, compat| Request {
        class: snapshot.class,
        kind,
        path: oem_path.to_owned(),
        flags: scan_flags,
        flags_ex: scan_flags_ex,
        hardware: hw,
        compatible: compat,
        from_class: None,
        record: snapshot.record,
        installed: None,
        excluded_class,
        published: false,
    };

    let (staged_class, staged_compat) = if device.is_some() {
        let class_req = make_req(CLASS, hardware.clone(), compatible.clone());
        let compat_req = make_req(COMPAT, hardware, compatible);
        let staged_class = class_req.candidates(models.clone());
        let staged_compat = compat_req.candidates(models);
        (staged_class, staged_compat)
    } else {
        let class_req = make_req(CLASS, hardware, compatible);
        (class_req.candidates(models), Vec::new())
    };

    let show = snapshot.flags & (DI_SHOWCOMPAT | DI_SHOWCLASS);
    let mut choices = Vec::new();
    for (kind, bit, list) in [
        (COMPAT, DI_SHOWCOMPAT, &staged_compat),
        (CLASS, DI_SHOWCLASS, &staged_class),
    ] {
        if (kind == COMPAT && snapshot.record.is_none()) || (show != 0 && show & bit == 0) {
            continue;
        }
        for driver in list {
            if driver.flags & (DNF_BAD_DRIVER | DNF_EXCLUDEFROMLIST) == 0 {
                if choices.len() == MAX_CHOICES {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                choices.push((kind, driver.cookie, Arc::clone(&driver.model)));
            }
        }
        if show == 0 && !choices.is_empty() {
            break;
        }
    }
    if choices.is_empty() {
        return Err(ERROR_DI_BAD_PATH);
    }
    Ok((staged_class, staged_compat, choices))
}

unsafe fn revalidate_after_modal(
    set: HANDLE,
    data: *mut u8,
    effective_parent: HWND,
    before: &StateSnapshot,
) -> Result<Option<DevEntry>, u32> {
    validate_owner(effective_parent)?;
    if SetupGetNonInteractiveMode() != FALSE {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }
    let device = with_driver_scope(set, data, |state, class, device| {
        if StateSnapshot::capture(state, class, data)? != *before {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(device.cloned())
    })?;
    check_installers(device.as_ref(), before.class)?;
    Ok(device)
}

unsafe fn select_oem_drv(
    parent: HWND,
    set: HANDLE,
    data: *mut u8,
    prompt_disk: impl FnOnce(u32, HWND, &str) -> Result<(String, bool), u32>,
    mut ask_driver: impl FnMut(usize, &str) -> Result<bool, u32>,
) -> Result<(), u32> {
    // Snapshot initial scope without holding HDEVINFO lock across registry,
    // filesystem scanning, or modal Win32 dialogs.
    let (before, device) = with_driver_scope(set, data, |state, class, device| {
        let snap = StateSnapshot::capture(state, class, data)?;
        Ok((snap, device.cloned()))
    })?;

    let effective_parent = if !parent.is_null() {
        parent as usize
    } else {
        before.parent
    };

    validate_owner(effective_parent as HWND)?;
    check_preconditions(&before)?;
    check_installers(device.as_ref(), before.class)?;

    let initial_path = String::from_utf16_lossy(&before.driver_path);
    let (oem_path, single_inf) = prompt_disk(before.flags, effective_parent as HWND, &initial_path)?;

    // Revalidate handle, device, params, owner, non-interactive mode, and
    // registered installers after the "Install From Disk" modal dialog.
    let device = revalidate_after_modal(set, data, effective_parent as HWND, &before)?;

    let models = scan_oem_models(
        set,
        &oem_path,
        single_inf,
        before.flags_ex & DI_FLAGSEX_RECURSIVESEARCH != 0,
        before.class,
    )?;

    let (staged_class, staged_compat, choices) =
        stage_candidates(&before, device.as_ref(), &oem_path, single_inf, models)?;

    for (i, (kind, cookie, model)) in choices.iter().enumerate() {
        let body = selection::choice_text(model, i, choices.len())?;
        let accepted = ask_driver(effective_parent, &body)?;

        // Revalidate after every modal candidate prompt.
        let _ = revalidate_after_modal(set, data, effective_parent as HWND, &before)?;

        if accepted {
            let class_list = staged_class;
            let compat_list = staged_compat;
            let chosen = (*kind, *cookie);
            return with_driver_scope(set, data, |state, class, _| {
                if StateSnapshot::capture(state, class, data)? != before {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                // Write caller's SP_DEVINFO_DATA.ClassGuid before mutating
                // set state so a newly unwritable buffer leaves state intact.
                if before.record.is_some() {
                    guest::write(data.add(4), &before.class)
                        .map_err(|_| ERROR_INVALID_USER_BUFFER)?;
                }
                let mult_mfgs = class_list.first().is_some_and(|first| {
                    class_list.iter().skip(1).any(|other| {
                        !first
                            .model
                            .manufacturer
                            .eq_ignore_ascii_case(&other.model.manufacturer)
                    })
                });
                state.driver_path = oem_path.encode_utf16().collect();
                if single_inf {
                    state.flags |= DI_ENUMSINGLEINF;
                } else {
                    state.flags &= !DI_ENUMSINGLEINF;
                }
                state.flags &= !(DI_COMPAT_FROM_CLASS | DI_MULTMFGS | DI_DIDCOMPAT);
                state.flags |= DI_DIDCLASS;
                if mult_mfgs {
                    state.flags |= DI_MULTMFGS;
                }
                state.flags_ex &= !(DI_FLAGSEX_INSTALLEDDRIVER | DI_FLAGSEX_DIDCOMPATINFO);
                state.flags_ex |= DI_FLAGSEX_DIDINFOLIST;
                if before.record.is_some() {
                    state.flags |= DI_DIDCOMPAT;
                    state.flags_ex |= DI_FLAGSEX_DIDCOMPATINFO;
                }
                state.drivers.class = class_list;
                state.drivers.compatible = compat_list;
                state.drivers.selected = Some(chosen);
                Ok(())
            });
        }
    }

    Err(ERROR_CANCELLED)
}

/// `BOOL WINAPI SetupDiSelectOEMDrv(HWND hwndParent, HDEVINFO DeviceInfoSet, PSP_DEVINFO_DATA DeviceInfoData)`
pub unsafe extern "win64" fn SetupDiSelectOEMDrv(
    hwnd_parent: HWND,
    device_info_set: HANDLE,
    device_info_data: *mut u8,
) -> BOOL {
    if SELECTING.replace(true) {
        return finish(Err(ERROR_BUSY));
    }
    let result = select_oem_drv(
        hwnd_parent,
        device_info_set,
        device_info_data,
        |flags, parent, initial| oemdisk269::prompt(flags, parent, initial),
        |parent, body| selection::ask_driver(parent, body),
    );
    SELECTING.set(false);
    finish(result)
}

#[cfg(test)]
mod tests {
    use crate::teb::last_error;
    use super::*;
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::setupapi::devices::{
        SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDeleteDeviceInfo,
        SetupDiDestroyDeviceInfoList, SetupDiRegisterDeviceInfo, SetupDiRemoveDevice,
    };
    use crate::misc::setupapi::install::{
        SetupDiGetDeviceInstallParamsA, SetupDiGetDeviceInstallParamsW,
        SetupDiSetDeviceInstallParamsW,
    };
    use crate::misc::setupapi::strings::SetupSetNonInteractiveMode;
    use crate::misc::setupapi::{SetupDiCreateDevRegKeyW, SetupDiSetDeviceRegistryPropertyW};
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use crate::user32::{
        self, dialog,
        message::PostMessageW,
        misc::{self, CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT},
        window, ws, LPARAM, LRESULT, WPARAM,
    };

    const WM_SHOWWINDOW: u32 = 0x0018;
    const BM_CLICK: u32 = 0x00F5;
    const IDOK: i32 = 1;
    const IDCANCEL: i32 = 2;
    const IDYES: i32 = 6;
    const IDNO: i32 = 7;
    const IDC_PATH_EDIT: i32 = 102;
    const IDC_BROWSE: i32 = 103;
    const DI_SHOWOEM: u32 = 1;
    const DI_NOBROWSE: u32 = 0x0200;
    const DICD_GENERATE_ID: u32 = 1;
    const SPDRP_HARDWAREID: u32 = 1;
    const DICS_FLAG_GLOBAL: u32 = 1;
    const DIREG_DRV: u32 = 2;
    const PAGE_STRIDE: usize = 0x4000;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;

    // Synthetic test class GUID {7a4c2750-19b4-4e28-8c31-90a275000001}
    const SYNTH_CLASS_GUID: [u8; 16] = [
        0x50, 0x27, 0x4c, 0x7a, 0xb4, 0x19, 0x28, 0x4e, 0x8c, 0x31, 0x90, 0xa2, 0x75, 0x00, 0x00,
        0x01,
    ];
    const SYNTH_CLASS_SUBKEY: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{7a4c2750-19b4-4e28-8c31-90a275000001}";

    struct RestoreNonInteractive(BOOL);
    impl Drop for RestoreNonInteractive {
        fn drop(&mut self) {
            unsafe {
                SetupSetNonInteractiveMode(self.0);
            }
        }
    }

    struct ScopedRegKey(&'static str);
    impl Drop for ScopedRegKey {
        fn drop(&mut self) {
            unsafe {
                let sub = to_wide_z(self.0);
                let _ = RegDeleteTreeW(HKLM, sub.as_ptr());
            }
        }
    }

    struct TempOem275Mount {
        dir: std::path::PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl TempOem275Mount {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pf_oem275_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("Seed")).unwrap();
            std::fs::create_dir_all(dir.join("Multi")).unwrap();
            std::fs::create_dir_all(dir.join("Single")).unwrap();
            std::fs::create_dir_all(dir.join("WrongClass")).unwrap();

            std::fs::write(
                dir.join("Seed").join("seed.inf"),
                sample_inf(
                    "{7a4c2750-19b4-4e28-8c31-90a275000001}",
                    "SeedProvider",
                    &[("SeedMfg", "Seed Driver", "SeedSec", "ROOT\\OEM275_SEED")],
                ),
            )
            .unwrap();

            std::fs::write(
                dir.join("Multi").join("oem_multi.inf"),
                sample_inf(
                    "{7a4c2750-19b4-4e28-8c31-90a275000001}",
                    "OemProvider",
                    &[
                        ("AlphaMfg", "Alpha OEM Driver", "AlphaSec", "ROOT\\OEM275_ALPHA"),
                        ("BetaMfg", "Beta OEM Driver", "BetaSec", "ROOT\\OEM275_BETA"),
                    ],
                ),
            )
            .unwrap();

            std::fs::write(
                dir.join("Single").join("device.inf"),
                sample_inf(
                    "{7a4c2750-19b4-4e28-8c31-90a275000001}",
                    "DeviceProvider",
                    &[
                        ("DevMfg", "Unrelated Model", "UnrelSec", "ROOT\\OEM275_OTHER"),
                        ("DevMfg", "Matched Device Driver", "MatchSec", "ROOT\\OEM275_MATCH"),
                    ],
                ),
            )
            .unwrap();

            std::fs::write(
                dir.join("WrongClass").join("hid.inf"),
                sample_inf(
                    "{745a17a0-74d3-11d0-b6fe-00a0c90f57da}",
                    "HidProvider",
                    &[("HidMfg", "HID Model", "HidSec", "HID\\VID_0001&PID_0001")],
                ),
            )
            .unwrap();

            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &dir);
            Self { dir, _mount: mount }
        }
    }

    impl Drop for TempOem275Mount {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn sample_inf(class_guid: &str, provider: &str, models: &[(&str, &str, &str, &str)]) -> String {
        let mut s = format!(
            "[Version]\r\n\
             Signature=\"$Windows NT$\"\r\n\
             Class=Oem275Test\r\n\
             ClassGUID={class_guid}\r\n\
             Provider=\"{provider}\"\r\n\
             DriverVer=03/15/2025,4.5.6.7\r\n\
             [Manufacturer]\r\n"
        );
        for (idx, (mfg, _, _, _)) in models.iter().enumerate() {
            s.push_str(&format!("\"{mfg}\"=Models{idx},NTamd64\r\n"));
        }
        for (idx, (_, desc, sec, hwid)) in models.iter().enumerate() {
            s.push_str(&format!(
                "[Models{idx}.NTamd64]\r\n\
                 \"{desc}\"={sec},{hwid}\r\n\
                 [{sec}.NTamd64]\r\n"
            ));
        }
        s
    }

    #[derive(Clone)]
    enum Scenario {
        CancelDisk,
        PickPathThenSelect {
            path: String,
            accept_index: Option<usize>, // None => IDNO then IDCANCEL
            check_pre_commit_set: Option<(usize, String, String)>,
            recursive_check: Option<(usize, usize)>,
        },
        DeleteDevInDisk {
            set: usize,
            dev: [u8; 32],
            path: String,
        },
        MutateSelectionInDriverDlg {
            set: usize,
            path: String,
        },
        DestroySetInDriverDlg {
            set: usize,
            path: String,
        },
    }

    struct HookState {
        scenario: Scenario,
        owner: usize,
        disk_shown: usize,
        driver_shown: usize,
        saw_owner_disabled_disk: bool,
        saw_owner_disabled_driver: bool,
        saw_browse_enabled: bool,
        saw_pre_commit_preserved: bool,
        saw_recursive_busy: bool,
        driver_bodies: Vec<String>,
    }

    impl HookState {
        fn new(scenario: Scenario, owner: HWND) -> Self {
            Self {
                scenario,
                owner: owner as usize,
                disk_shown: 0,
                driver_shown: 0,
                saw_owner_disabled_disk: false,
                saw_owner_disabled_driver: false,
                saw_browse_enabled: false,
                saw_pre_commit_preserved: false,
                saw_recursive_busy: false,
                driver_bodies: Vec::new(),
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_cwp_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const CWPSTRUCT).read_unaligned();
            if cwp.message == WM_SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let is_disk = !dialog::GetDlgItem(hdlg, IDC_PATH_EDIT).is_null()
                    && !dialog::GetDlgItem(hdlg, IDC_BROWSE).is_null();
                let is_driver = !dialog::GetDlgItem(hdlg, 0xFFFF).is_null()
                    && !dialog::GetDlgItem(hdlg, IDYES).is_null();

                enum Action {
                    None,
                    Click(HWND),
                    SetPathAndOk { hdlg: HWND, path: String },
                    DeleteDevAndOk { hdlg: HWND, set: HANDLE, dev: [u8; 32], path: String },
                    ClearSelectionAndYes { hdlg: HWND, set: HANDLE },
                    DestroySetAndYes { hdlg: HWND, set: HANDLE },
                    CheckPreCommitAndClick {
                        set: HANDLE,
                        expect_path: String,
                        expect_desc: String,
                        btn: HWND,
                    },
                    CheckRecursiveAndClick {
                        owner: HWND,
                        set: HANDLE,
                        btn: HWND,
                    },
                }

                let mut action = Action::None;
                let body_text = if is_driver {
                    let lbl = dialog::GetDlgItem(hdlg, 0xFFFF);
                    let mut buf = [0u16; 512];
                    let n = window::GetWindowTextW(lbl, buf.as_mut_ptr(), buf.len() as i32);
                    Some(String::from_utf16_lossy(&buf[..n.max(0) as usize]))
                } else {
                    None
                };

                TEST_HOOK.with(|slot| {
                    let mut guard = slot.borrow_mut();
                    let Some(st) = guard.as_mut() else { return };

                    if is_disk {
                        st.disk_shown += 1;
                        if st.owner != 0 {
                            st.saw_owner_disabled_disk =
                                window::IsWindowEnabled(st.owner as HWND) == FALSE;
                        }
                        let browse = dialog::GetDlgItem(hdlg, IDC_BROWSE);
                        st.saw_browse_enabled =
                            !browse.is_null() && window::IsWindowEnabled(browse) != FALSE;
                        action = match &st.scenario {
                            Scenario::CancelDisk => {
                                Action::Click(dialog::GetDlgItem(hdlg, IDCANCEL))
                            }
                            Scenario::PickPathThenSelect { path, .. }
                            | Scenario::MutateSelectionInDriverDlg { path, .. }
                            | Scenario::DestroySetInDriverDlg { path, .. } => {
                                Action::SetPathAndOk {
                                    hdlg,
                                    path: path.clone(),
                                }
                            }
                            Scenario::DeleteDevInDisk { set, dev, path } => {
                                Action::DeleteDevAndOk {
                                    hdlg,
                                    set: *set as HANDLE,
                                    dev: *dev,
                                    path: path.clone(),
                                }
                            }
                        };
                    } else if is_driver {
                        let idx = st.driver_shown;
                        st.driver_shown += 1;
                        if st.owner != 0 {
                            st.saw_owner_disabled_driver =
                                window::IsWindowEnabled(st.owner as HWND) == FALSE;
                        }
                        if let Some(text) = body_text {
                            st.driver_bodies.push(text);
                        }
                        action = match &st.scenario {
                            Scenario::PickPathThenSelect {
                                accept_index,
                                check_pre_commit_set,
                                recursive_check,
                                ..
                            } => {
                                let btn_id = match accept_index {
                                    Some(target) if idx == *target => IDYES,
                                    Some(_) => IDNO,
                                    None if idx == 0 => IDNO,
                                    None => IDCANCEL,
                                };
                                let btn = dialog::GetDlgItem(hdlg, btn_id);
                                if idx == 0 {
                                    if let Some((set_id, ep, ed)) = check_pre_commit_set {
                                        Action::CheckPreCommitAndClick {
                                            set: *set_id as HANDLE,
                                            expect_path: ep.clone(),
                                            expect_desc: ed.clone(),
                                            btn,
                                        }
                                    } else if let Some((own, set_id)) = recursive_check {
                                        Action::CheckRecursiveAndClick {
                                            owner: *own as HWND,
                                            set: *set_id as HANDLE,
                                            btn,
                                        }
                                    } else {
                                        Action::Click(btn)
                                    }
                                } else {
                                    Action::Click(btn)
                                }
                            }
                            Scenario::MutateSelectionInDriverDlg { set, .. } => {
                                Action::ClearSelectionAndYes {
                                    hdlg,
                                    set: *set as HANDLE,
                                }
                            }
                            Scenario::DestroySetInDriverDlg { set, .. } => {
                                Action::DestroySetAndYes {
                                    hdlg,
                                    set: *set as HANDLE,
                                }
                            }
                            _ => Action::Click(dialog::GetDlgItem(hdlg, IDCANCEL)),
                        };
                    }
                });

                match action {
                    Action::None => {}
                    Action::Click(btn) => {
                        if !btn.is_null() {
                            PostMessageW(btn, BM_CLICK, 0, 0);
                        }
                    }
                    Action::SetPathAndOk { hdlg, path } => {
                        dialog::SetDlgItemTextW(hdlg, IDC_PATH_EDIT, to_wide_z(&path).as_ptr());
                        PostMessageW(dialog::GetDlgItem(hdlg, IDOK), BM_CLICK, 0, 0);
                    }
                    Action::DeleteDevAndOk { hdlg, set, dev, path } => {
                        assert_eq!(SetupDiDeleteDeviceInfo(set, dev.as_ptr()), TRUE);
                        dialog::SetDlgItemTextW(hdlg, IDC_PATH_EDIT, to_wide_z(&path).as_ptr());
                        PostMessageW(dialog::GetDlgItem(hdlg, IDOK), BM_CLICK, 0, 0);
                    }
                    Action::ClearSelectionAndYes { hdlg, set } => {
                        assert_eq!(SetupDiSetSelectedDriverW(set, null_mut(), null_mut()), TRUE);
                        PostMessageW(dialog::GetDlgItem(hdlg, IDYES), BM_CLICK, 0, 0);
                    }
                    Action::DestroySetAndYes { hdlg, set } => {
                        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
                        PostMessageW(dialog::GetDlgItem(hdlg, IDYES), BM_CLICK, 0, 0);
                    }
                    Action::CheckPreCommitAndClick {
                        set,
                        expect_path,
                        expect_desc,
                        btn,
                    } => {
                        let (_, cur_path) = get_install_params_w(set, null());
                        let cur_desc = get_selected_desc_w(set, null_mut());
                        let preserved = cur_path == expect_path
                            && cur_desc.as_deref() == Some(expect_desc.as_str());
                        TEST_HOOK.with(|s| {
                            if let Some(st) = s.borrow_mut().as_mut() {
                                st.saw_pre_commit_preserved = preserved;
                            }
                        });
                        PostMessageW(btn, BM_CLICK, 0, 0);
                    }
                    Action::CheckRecursiveAndClick { owner, set, btn } => {
                        let rec_ok = SetupDiSelectOEMDrv(owner, set, null_mut()) == FALSE
                            && last_error() == ERROR_BUSY;
                        TEST_HOOK.with(|s| {
                            if let Some(st) = s.borrow_mut().as_mut() {
                                st.saw_recursive_busy = rec_ok;
                            }
                        });
                        PostMessageW(btn, BM_CLICK, 0, 0);
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    unsafe fn with_hook<F: FnOnce()>(scenario: Scenario, owner: HWND, f: F) -> HookState {
        TEST_HOOK.with(|s| *s.borrow_mut() = Some(HookState::new(scenario, owner)));
        let hook_ptr = test_cwp_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, hook_ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK.with(|s| s.borrow_mut().take().unwrap())
    }

    unsafe fn make_window(title: &str) -> HWND {
        let hwnd = window::CreateWindowExW(
            0,
            to_wide_z("Static").as_ptr(),
            to_wide_z(title).as_ptr(),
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
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn set_install_params_w(
        set: HANDLE,
        dev: *const u8,
        flags: u32,
        flags_ex: u32,
        parent: HWND,
        path: &str,
    ) {
        let mut buf = [0u8; 586];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(584);
        p.add(4).cast::<u32>().write_unaligned(flags);
        p.add(8).cast::<u32>().write_unaligned(flags_ex);
        p.add(16).cast::<usize>().write_unaligned(parent as usize);
        let wide = to_wide_z(path);
        for (i, &u) in wide.iter().enumerate() {
            p.add(60 + i * 2).cast::<u16>().write_unaligned(u);
        }
        assert_eq!(SetupDiSetDeviceInstallParamsW(set, dev, p), TRUE);
    }

    unsafe fn get_install_params_w(set: HANDLE, dev: *const u8) -> (u32, String) {
        let mut buf = [0u8; 586];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(584);
        assert_eq!(SetupDiGetDeviceInstallParamsW(set, dev, p), TRUE);
        let flags = p.add(4).cast::<u32>().read_unaligned();
        let path = from_wide(p.add(60).cast::<u16>());
        (flags, path)
    }

    unsafe fn get_install_parent_w(set: HANDLE, dev: *const u8) -> usize {
        let mut buf = [0u8; 584];
        buf[..4].copy_from_slice(&584u32.to_le_bytes());
        assert_eq!(SetupDiGetDeviceInstallParamsW(set, dev, buf.as_mut_ptr()), TRUE);
        buf.as_ptr().add(16).cast::<usize>().read_unaligned()
    }

    unsafe fn get_selected_desc_w(set: HANDLE, dev: *mut u8) -> Option<String> {
        let mut drv = [0u8; 1568];
        drv[..4].copy_from_slice(&1568u32.to_le_bytes());
        if SetupDiGetSelectedDriverW(set, dev, drv.as_mut_ptr()) == FALSE {
            return None;
        }
        Some(from_wide(drv[16..].as_ptr().cast()))
    }

    unsafe fn set_hardware_id(set: HANDLE, dev: *const u8, id: &str) {
        let mut multi: Vec<u16> = id.encode_utf16().collect();
        multi.push(0);
        multi.push(0);
        let bytes: Vec<u8> = multi.into_iter().flat_map(u16::to_le_bytes).collect();
        assert_eq!(
            SetupDiSetDeviceRegistryPropertyW(
                set,
                dev,
                SPDRP_HARDWAREID,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            TRUE
        );
    }

    #[test]
    fn negative_validation_guards_quiet_installer_and_flag_gates() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _restore = RestoreNonInteractive(SetupSetNonInteractiveMode(FALSE));
            let _mount = TempOem275Mount::new();

            // Invalid HDEVINFO handles.
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), null_mut(), null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                SetupDiSelectOEMDrv(null_mut(), INVALID_HANDLE_VALUE, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Classless set with NULL DeviceInfoData -> ERROR_NO_ASSOCIATED_CLASS.
            let classless = SetupDiCreateDeviceInfoList(null(), null_mut());
            assert_ne!(classless, INVALID_HANDLE_VALUE);
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), classless, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_NO_ASSOCIATED_CLASS);
            assert_eq!(SetupDiDestroyDeviceInfoList(classless), TRUE);

            let set = SetupDiCreateDeviceInfoList(SYNTH_CLASS_GUID.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            // Bad SP_DEVINFO_DATA (wrong cbSize, foreign cookie, 0x4000 guard page).
            let mut bad_dev = [0u8; 32];
            bad_dev[..4].copy_from_slice(&28u32.to_le_bytes());
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, bad_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            bad_dev[..4].copy_from_slice(&32u32.to_le_bytes());
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, bad_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, guard), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, guard.sub(16)), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Valid device copied to a PAGE_READONLY buffer -> ERROR_INVALID_USER_BUFFER.
            let mut dev_rw = [0u8; 32];
            dev_rw[..4].copy_from_slice(&32u32.to_le_bytes());
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    to_wide_z("OEM275RO").as_ptr(),
                    SYNTH_CLASS_GUID.as_ptr(),
                    null(),
                    null_mut(),
                    DICD_GENERATE_ID,
                    dev_rw.as_mut_ptr(),
                ),
                TRUE
            );
            std::ptr::copy_nonoverlapping(dev_rw.as_ptr(), pages, 32);
            assert_eq!(
                VirtualProtect(pages.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                TRUE
            );
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, pages), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            // Invalid hwndParent via arg1 override and via SP_DEVINSTALL_PARAMS.
            let bogus = 0xDEAD_BEEFusize as HWND;
            assert_eq!(SetupDiSelectOEMDrv(bogus, set, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            set_install_params_w(set, null(), 0, 0, bogus, r"Q:\Multi");
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Cross-thread hwndParent -> ERROR_WINDOW_OF_OTHER_THREAD.
            let (tx, rx) = std::sync::mpsc::channel::<usize>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let w = make_window("OtherThreadOwner");
                tx.send(w as usize).unwrap();
                let _ = done_rx.recv();
                let _ = window::DestroyWindow(w);
            });
            let foreign = rx.recv().unwrap() as HWND;
            assert_eq!(SetupDiSelectOEMDrv(foreign, set, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_WINDOW_OF_OTHER_THREAD);
            let _ = done_tx.send(());
            worker.join().unwrap();

            // Headless without active guest hook -> 1459.
            set_install_params_w(set, null(), 0, 0, null_mut(), r"Q:\Multi");
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // Quiet & NonInteractiveMode gates block UI even with an active guest hook.
            SetupSetNonInteractiveMode(TRUE);
            let st = with_hook(Scenario::CancelDisk, null_mut(), || {
                assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            });
            assert_eq!(st.disk_shown, 0);
            SetupSetNonInteractiveMode(FALSE);

            set_install_params_w(set, null(), DI_QUIETINSTALL, 0, null_mut(), r"Q:\Multi");
            let st = with_hook(Scenario::CancelDisk, null_mut(), || {
                assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            });
            assert_eq!(st.disk_shown, 0);

            // DI_NODI_DEFAULTACTION -> ERROR_DI_DO_DEFAULT.
            set_install_params_w(set, null(), DI_NODI_DEFAULTACTION, 0, null_mut(), r"Q:\Multi");
            let st = with_hook(Scenario::CancelDisk, null_mut(), || {
                assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_DI_DO_DEFAULT);
            });
            assert_eq!(st.disk_shown, 0);

            // Unsupported selection/search flags -> ERROR_NOT_SUPPORTED.
            for (f, fx) in [
                (DI_USECI_SELECTSTRINGS, 0),
                (0, DI_FLAGSEX_DRIVERLIST_FROM_URL),
                (0, DI_FLAGSEX_ALTPLATFORM_DRVSEARCH),
            ] {
                set_install_params_w(set, null(), f, fx, null_mut(), r"Q:\Multi");
                assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            }
            set_install_params_w(set, null(), 0, 0, null_mut(), r"Q:\Multi");

            // Registered class installer (Installer32) -> ERROR_CALL_NOT_IMPLEMENTED.
            {
                let _cleanup = ScopedRegKey(SYNTH_CLASS_SUBKEY);
                let mut hkey = null_mut();
                let mut disp = 0u32;
                assert_eq!(
                    RegCreateKeyExW(
                        HKLM,
                        to_wide_z(SYNTH_CLASS_SUBKEY).as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut hkey,
                        &mut disp,
                    ),
                    0
                );
                let val = to_wide_z("custom_ci.dll,ClassInstaller");
                assert_eq!(
                    RegSetValueExW(
                        hkey,
                        to_wide_z("Installer32").as_ptr(),
                        0,
                        REG_SZ,
                        val.as_ptr().cast(),
                        (val.len() * 2) as u32,
                    ),
                    0
                );
                assert_eq!(RegCloseKey(hkey), 0);
                let st = with_hook(Scenario::CancelDisk, null_mut(), || {
                    assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
                    assert_eq!(last_error(), ERROR_CALL_NOT_IMPLEMENTED);
                });
                assert_eq!(st.disk_shown, 0);
            }

            // A newly registered devnode has no installed driver key. Register
            // a class co-installer and check it through the device-specific path.
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev_rw.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            let drv_key = SetupDiCreateDevRegKeyW(
                set,
                dev_rw.as_ptr(),
                DICS_FLAG_GLOBAL,
                0,
                DIREG_DRV,
                null_mut(),
                null(),
            );
            assert_eq!(drv_key, INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), 0xe000_0204);
            let mut key = null_mut();
            let class_name = to_wide_z(r"{7a4c2750-19b4-4e28-8c31-90a275000001}");
            assert_eq!(RegCreateKeyExW(
                HKLM, to_wide_z(r"SYSTEM\CurrentControlSet\Control\CoDeviceInstallers").as_ptr(),
                0, null_mut(), 0, KEY_ALL_ACCESS, null_mut(), &mut key, null_mut()
            ), 0);
            let co_val = to_wide_z("coinst.dll,Entry\0");
            assert_eq!(
                RegSetValueExW(
                    key,
                    class_name.as_ptr(),
                    0,
                    7, // REG_MULTI_SZ
                    co_val.as_ptr().cast(),
                    (co_val.len() * 2) as u32,
                ),
                0
            );
            let st = with_hook(Scenario::CancelDisk, null_mut(), || {
                assert_eq!(
                    SetupDiSelectOEMDrv(null_mut(), set, dev_rw.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_CALL_NOT_IMPLEMENTED);
            });
            assert_eq!(st.disk_shown, 0);
            assert_eq!(crate::advapi32::RegDeleteValueW(key, class_name.as_ptr()), 0);
            assert_eq!(RegCloseKey(key), 0);
            assert_eq!(SetupDiRemoveDevice(set, dev_rw.as_ptr()), TRUE);

            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn staged_oem_selection_global_per_device_parent_atomic_and_revalidation() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _restore = RestoreNonInteractive(SetupSetNonInteractiveMode(FALSE));
            let _mount = TempOem275Mount::new();

            let param_owner = make_window("ParamOwner");
            let arg_owner = make_window("ArgOwner");

            let set = SetupDiCreateDeviceInfoList(SYNTH_CLASS_GUID.as_ptr(), param_owner);
            assert_ne!(set, INVALID_HANDLE_VALUE);

            // Seed pre-existing global class list + selected driver + DI_SHOWOEM | DI_COMPAT_FROM_CLASS.
            set_install_params_w(
                set,
                null(),
                DI_ENUMSINGLEINF | DI_SHOWOEM | DI_COMPAT_FROM_CLASS,
                0,
                param_owner,
                r"Q:\Seed\seed.inf",
            );
            assert_eq!(SetupDiBuildDriverInfoList(set, null_mut(), CLASS), TRUE);
            let mut seed_drv = [0u8; 1568];
            seed_drv[..4].copy_from_slice(&1568u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDriverInfoW(set, null_mut(), CLASS, 0, seed_drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                SetupDiSetSelectedDriverW(set, null_mut(), seed_drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Seed Driver")
            );

            // 1. Cancel at "Install From Disk" preserves existing state and uses arg_owner.
            let st = with_hook(Scenario::CancelDisk, arg_owner, || {
                assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_CANCELLED);
            });
            assert_eq!((st.disk_shown, st.driver_shown), (1, 0));
            assert!(st.saw_owner_disabled_disk && st.saw_browse_enabled);
            assert_eq!(window::IsWindowEnabled(arg_owner), TRUE);
            assert_eq!(get_install_parent_w(set, null()), param_owner as usize);
            let (flags_after_cancel, path_after_cancel) = get_install_params_w(set, null());
            assert_eq!(path_after_cancel, r"Q:\Seed\seed.inf");
            assert_ne!(flags_after_cancel & DI_COMPAT_FROM_CLASS, 0);
            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Seed Driver")
            );

            // 2. Wrong-class INF directory -> ERROR_DI_BAD_PATH, existing state untouched.
            let st = with_hook(
                Scenario::PickPathThenSelect {
                    path: r"Q:\WrongClass".into(),
                    accept_index: Some(0),
                    check_pre_commit_set: None,
                    recursive_check: None,
                },
                arg_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), FALSE);
                    assert_eq!(last_error(), ERROR_DI_BAD_PATH);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 0));
            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Seed Driver")
            );

            // 3. Cancel at "Select a driver" after IDNO proves staged-only (no premature mutation).
            let st = with_hook(
                Scenario::PickPathThenSelect {
                    path: r"Q:\Multi".into(),
                    accept_index: None,
                    check_pre_commit_set: Some((
                        set as usize,
                        r"Q:\Seed\seed.inf".into(),
                        "Seed Driver".into(),
                    )),
                    recursive_check: None,
                },
                arg_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), FALSE);
                    assert_eq!(last_error(), ERROR_CANCELLED);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 2));
            assert!(st.saw_pre_commit_preserved && st.saw_owner_disabled_driver);
            assert_eq!(window::IsWindowEnabled(arg_owner), TRUE);
            assert_eq!(get_install_params_w(set, null()).1, r"Q:\Seed\seed.inf");
            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Seed Driver")
            );

            // 4. Global acceptance of candidate #2 ("Beta OEM Driver") with explicit arg_owner
            //    override, DI_NOBROWSE check, and recursive ERROR_BUSY check inside hook.
            set_install_params_w(
                set,
                null(),
                DI_ENUMSINGLEINF | DI_SHOWOEM | DI_COMPAT_FROM_CLASS | DI_NOBROWSE,
                0,
                param_owner,
                r"Q:\Seed\seed.inf",
            );
            let st = with_hook(
                Scenario::PickPathThenSelect {
                    path: r"Q:\Multi\".into(),
                    accept_index: Some(1),
                    check_pre_commit_set: None,
                    recursive_check: Some((arg_owner as usize, set as usize)),
                },
                arg_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), TRUE);
                    assert_eq!(last_error(), 0);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 2));
            assert!(!st.saw_browse_enabled);
            assert!(st.saw_owner_disabled_disk && st.saw_owner_disabled_driver);
            assert!(st.saw_recursive_busy);
            assert!(st.driver_bodies[0].contains("Alpha OEM Driver"));
            assert!(st.driver_bodies[1].contains("Beta OEM Driver"));
            assert_eq!(window::IsWindowEnabled(arg_owner), TRUE);
            assert_eq!(get_install_parent_w(set, null()), param_owner as usize);

            let (g_flags, g_path) = get_install_params_w(set, null());
            assert_eq!(g_path, r"Q:\Multi");
            assert_eq!(g_flags & DI_ENUMSINGLEINF, 0);
            assert_eq!(g_flags & DI_COMPAT_FROM_CLASS, 0);
            assert_ne!(g_flags & DI_SHOWOEM, 0);
            assert_eq!(g_flags & (DI_DIDCLASS | DI_MULTMFGS), DI_DIDCLASS | DI_MULTMFGS);
            assert_eq!(g_flags & DI_DIDCOMPAT, 0);

            let mut params_a = [0u8; 320];
            params_a[..4].copy_from_slice(&320u32.to_le_bytes());
            assert_eq!(
                SetupDiGetDeviceInstallParamsA(set, null(), params_a.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_ansi(params_a.as_ptr().add(60)), r"Q:\Multi");

            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Beta OEM Driver")
            );
            let mut enum_drv = [0u8; 1568];
            enum_drv[..4].copy_from_slice(&1568u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDriverInfoW(set, null_mut(), CLASS, 0, enum_drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(enum_drv[16..].as_ptr().cast()), "Alpha OEM Driver");
            assert_eq!(
                SetupDiEnumDriverInfoW(set, null_mut(), CLASS, 1, enum_drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(enum_drv[16..].as_ptr().cast()), "Beta OEM Driver");
            assert_eq!(
                SetupDiEnumDriverInfoW(set, null_mut(), CLASS, 2, enum_drv.as_mut_ptr()),
                FALSE
            );
            let mut detail_buf = [0u8; 2048];
            detail_buf[..4].copy_from_slice(&1584u32.to_le_bytes());
            let mut needed = 0u32;
            assert_eq!(
                SetupDiGetDriverInfoDetailW(
                    set,
                    null_mut(),
                    enum_drv.as_mut_ptr(),
                    detail_buf.as_mut_ptr(),
                    detail_buf.len() as u32,
                    &mut needed,
                ),
                TRUE
            );
            assert_eq!(from_wide(detail_buf[32..].as_ptr().cast()), "BetaSec");
            assert_eq!(
                from_wide(detail_buf[544..].as_ptr().cast()),
                r"Q:\Multi\oem_multi.inf"
            );

            // 5. Per-device scope with odd (+1) unaligned SP_DEVINFO_DATA, zeroed ClassGuid,
            //    registered HardwareID -> prefers matching COMPAT candidate from single .inf,
            //    leaves global scope untouched, writes back ClassGuid, respects param_owner when arg1=NULL.
            let mut dev_raw = [0xAAu8; 34];
            let dev_ptr = dev_raw.as_mut_ptr().add(1);
            dev_ptr.cast::<u32>().write_unaligned(32);
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    to_wide_z("OEM275DEV").as_ptr(),
                    SYNTH_CLASS_GUID.as_ptr(),
                    to_wide_z("Guest OEM275 Device").as_ptr(),
                    param_owner,
                    DICD_GENERATE_ID,
                    dev_ptr,
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev_ptr, 0, 0, null_mut(), null_mut()),
                TRUE
            );
            set_hardware_id(set, dev_ptr, r"ROOT\OEM275_MATCH");
            // Zero ClassGuid in caller's SP_DEVINFO_DATA to verify writeback.
            dev_raw[5..21].fill(0);

            let st = with_hook(
                Scenario::PickPathThenSelect {
                    path: r"Q:\Single\device.inf".into(),
                    accept_index: Some(0),
                    check_pre_commit_set: None,
                    recursive_check: None,
                },
                param_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(null_mut(), set, dev_ptr), TRUE);
                    assert_eq!(last_error(), 0);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 1));
            assert!(st.saw_owner_disabled_disk && st.saw_owner_disabled_driver);
            assert!(st.driver_bodies[0].contains("Matched Device Driver"));
            assert_eq!((dev_raw[0], dev_raw[33]), (0xAA, 0xAA));
            assert_eq!(&dev_raw[5..21], &SYNTH_CLASS_GUID);

            let (d_flags, d_path) = get_install_params_w(set, dev_ptr);
            assert_eq!(d_path, r"Q:\Single\device.inf");
            assert_ne!(d_flags & DI_ENUMSINGLEINF, 0);
            assert_eq!(d_flags & (DI_DIDCLASS | DI_DIDCOMPAT), DI_DIDCLASS | DI_DIDCOMPAT);
            assert_eq!(
                get_selected_desc_w(set, dev_ptr).as_deref(),
                Some("Matched Device Driver")
            );
            // Global set remains separate.
            assert_eq!(get_install_params_w(set, null()).1, r"Q:\Multi");
            assert_eq!(
                get_selected_desc_w(set, null_mut()).as_deref(),
                Some("Beta OEM Driver")
            );

            // 6. Revalidation catches reentrant state mutation, device deletion, and set destruction.
            let st = with_hook(
                Scenario::MutateSelectionInDriverDlg {
                    set: set as usize,
                    path: r"Q:\Multi".into(),
                },
                arg_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), FALSE);
                    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 1));
            // Reentrant clear of selected driver must NOT be clobbered.
            assert_eq!(get_selected_desc_w(set, null_mut()), None);

            assert_eq!(SetupDiRemoveDevice(set, dev_ptr as *const u8), TRUE);
            let mut dev2 = [0u8; 32];
            dev2[..4].copy_from_slice(&32u32.to_le_bytes());
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    to_wide_z("OEM275DEL").as_ptr(),
                    SYNTH_CLASS_GUID.as_ptr(),
                    null(),
                    param_owner,
                    DICD_GENERATE_ID,
                    dev2.as_mut_ptr(),
                ),
                TRUE
            );
            let st = with_hook(
                Scenario::DeleteDevInDisk {
                    set: set as usize,
                    dev: dev2,
                    path: r"Q:\Multi".into(),
                },
                arg_owner,
                || {
                    assert_eq!(
                        SetupDiSelectOEMDrv(arg_owner, set, dev2.as_mut_ptr()),
                        FALSE
                    );
                    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 0));

            let st = with_hook(
                Scenario::DestroySetInDriverDlg {
                    set: set as usize,
                    path: r"Q:\Multi".into(),
                },
                arg_owner,
                || {
                    assert_eq!(SetupDiSelectOEMDrv(arg_owner, set, null_mut()), FALSE);
                    assert_eq!(last_error(), ERROR_INVALID_HANDLE);
                },
            );
            assert_eq!((st.disk_shown, st.driver_shown), (1, 1));

            assert_eq!(window::DestroyWindow(param_owner), TRUE);
            assert_eq!(window::DestroyWindow(arg_owner), TRUE);
            assert!(!SELECTING.get());
        }
    }
}
