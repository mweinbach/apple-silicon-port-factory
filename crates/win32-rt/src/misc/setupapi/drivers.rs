//! In-memory class and compatible driver lists over guest INF metadata, plus
//! guest-local device installation for registered synthetic guest devnodes.
//! Host hardware is never modified and no external process is ever launched.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c, tests/devinst.c and
//! include/setupapi.h, Copyright (C) 2000 Andreas Mohr for CodeWeavers,
//! 2006 Christian Gmeiner. LGPL-2.1-or-later.

use super::devices::{finish, new_cookie, with_driver_scope, with_params};
use super::inf::driver_scan::{self, Model, ERROR_CANCELLED};
use super::install::InstallParams;
use super::*;
use std::sync::Condvar;

mod apply;
pub use apply::*;

mod records;
pub use records::*;

mod selection;
pub use selection::SetupDiSelectDevice;
mod oem275;
pub use oem275::SetupDiSelectOEMDrv;

mod state;
pub use state::{SetupDiChangeState, SetupDiUnremoveDevice};

const CLASS: u32 = 1; // SPDIT_CLASSDRIVER
const COMPAT: u32 = 2; // SPDIT_COMPATDRIVER
const DI_ENUMSINGLEINF: u32 = 0x10000;
const DI_COMPAT_FROM_CLASS: u32 = 0x80000;
const DI_NODI_DEFAULTACTION: u32 = 0x0020_0000;
const DIF_SELECTDEVICE: u32 = 1;
const DIF_SELECTBESTCOMPATDRV: u32 = 0x17;
const ERROR_DI_DO_DEFAULT: u32 = 0xe000_020e;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const ERROR_NOT_SUPPORTED: u32 = 50;
const DI_DIDCOMPAT: u32 = 0x10;
const DI_DIDCLASS: u32 = 0x20;
const DI_MULTMFGS: u32 = 0x400;
const DI_FLAGSEX_DIDINFOLIST: u32 = 0x10;
const DI_FLAGSEX_DIDCOMPATINFO: u32 = 0x20;
const DI_FLAGSEX_ALLOWEXCLUDEDDRVS: u32 = 0x800;
const DI_FLAGSEX_APPENDDRIVERLIST: u32 = 0x40000;
const DI_FLAGSEX_DRIVERLIST_FROM_URL: u32 = 0x0020_0000;
const DI_FLAGSEX_ALTPLATFORM_DRVSEARCH: u32 = 0x1000_0000;
const DI_FLAGSEX_INSTALLEDDRIVER: u32 = 0x0400_0000;
const DI_FLAGSEX_NO_CLASSLIST_NODE_MERGE: u32 = 0x0800_0000;
const DI_FLAGSEX_RECURSIVESEARCH: u32 = 0x4000_0000;
const DI_FLAGSEX_SEARCH_PUBLISHED_INFS: u32 = 0x8000_0000;
const DNF_CLASS_DRIVER: u32 = 0x20;
const DNF_COMPATIBLE_DRIVER: u32 = 0x40;
const DNF_EXCLUDEFROMLIST: u32 = 4;
const DNF_BAD_DRIVER: u32 = 0x800;
const DNF_INSTALLEDDRIVER: u32 = 0x40000;
const ERROR_NO_ASSOCIATED_CLASS: u32 = 0xe000_0200;
const ERROR_NO_DRIVER_SELECTED: u32 = 0xe000_0203;
const ERROR_NO_CLASS_DRIVER_LIST: u32 = 0xe000_0218;
const ERROR_NO_COMPAT_DRIVERS: u32 = 0xe000_0228;

struct Driver {
    model: Arc<Model>,
    cookie: usize,
    kind: u32,
    rank: u32,
    flags: u32,
    private: usize,
}

#[derive(Default)]
pub(super) struct Lists {
    class: Vec<Driver>,
    compatible: Vec<Driver>,
    selected: Option<(u32, usize)>,
}

impl Lists {
    fn list(&self, kind: u32) -> Result<&[Driver], u32> {
        match kind {
            CLASS => Ok(&self.class),
            COMPAT => Ok(&self.compatible),
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }

    fn list_mut(&mut self, kind: u32) -> Result<&mut Vec<Driver>, u32> {
        match kind {
            CLASS => Ok(&mut self.class),
            COMPAT => Ok(&mut self.compatible),
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }

    fn lookup(&mut self, kind: u32, cookie: usize) -> Result<&mut Driver, u32> {
        self.list_mut(kind)?
            .iter_mut()
            .find(|d| d.cookie == cookie)
            .ok_or(ERROR_INVALID_PARAMETER)
    }
}

fn remove_list(state: &mut InstallParams, kind: u32) -> Result<(), u32> {
    state.drivers.list_mut(kind)?.clear();
    if state
        .drivers
        .selected
        .is_some_and(|(selected, _)| selected == kind)
    {
        state.drivers.selected = None;
    }
    if kind == CLASS {
        state.flags &= !(DI_DIDCLASS | DI_MULTMFGS);
        state.flags_ex &= !DI_FLAGSEX_DIDINFOLIST;
    } else {
        state.flags &= !DI_DIDCOMPAT;
        state.flags_ex &= !DI_FLAGSEX_DIDCOMPATINFO;
    }
    Ok(())
}

// DIOD_INHERIT_CLASSDRVS replaces only the per-device class list. Model
// metadata can be shared, but each record gets a new scope-specific token.
pub(super) fn inherit_class(source: &InstallParams, target: &mut InstallParams) {
    let selected = source.drivers.selected;
    let mut inherited = None;
    target.drivers.class = source
        .drivers
        .class
        .iter()
        .map(|driver| {
            let cookie = new_cookie();
            if selected == Some((CLASS, driver.cookie)) {
                inherited = Some((CLASS, cookie));
            }
            Driver {
                model: Arc::clone(&driver.model),
                cookie,
                kind: CLASS,
                rank: driver.rank,
                flags: driver.flags,
                private: driver.private,
            }
        })
        .collect();
    if inherited.is_some() || target.drivers.selected.is_some_and(|s| s.0 == CLASS) {
        target.drivers.selected = inherited;
    }
    let mask = DI_DIDCLASS | DI_MULTMFGS;
    target.flags = (target.flags & !mask) | (source.flags & mask);
    target.flags_ex =
        (target.flags_ex & !DI_FLAGSEX_DIDINFOLIST) | (source.flags_ex & DI_FLAGSEX_DIDINFOLIST);
}

fn validate_kind(kind: u32, data: *const u8) -> Result<(), u32> {
    if kind == CLASS || (kind == COMPAT && !data.is_null()) {
        Ok(())
    } else {
        Err(ERROR_INVALID_PARAMETER)
    }
}

pub unsafe extern "win64" fn SetupDiDestroyDriverInfoList(
    set: HANDLE,
    data: *mut u8,
    kind: u32,
) -> BOOL {
    finish(with_params(set, data, |state| {
        validate_kind(kind, data)?;
        remove_list(state, kind)
    }))
}

// One cancellable scan per HDEVINFO. The search thread never holds either
// registry lock while reading the filesystem. Cancellation waits for the
// matching generation only, including when a new scan starts immediately.
struct Pending {
    cookie: usize,
    cancelled: bool,
    owner: std::thread::ThreadId,
}

fn searches() -> &'static (Mutex<HashMap<usize, Pending>>, Condvar) {
    static TABLE: OnceLock<(Mutex<HashMap<usize, Pending>>, Condvar)> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub extern "win64" fn SetupDiCancelDriverInfoSearch(set: HANDLE) -> BOOL {
    let id = set as usize;
    let (table, complete) = searches();
    let mut active = table.lock().unwrap();
    let Some(scan) = active.get_mut(&id) else {
        return finish(Err(ERROR_INVALID_HANDLE));
    };
    if scan.owner == std::thread::current().id() {
        return finish(Err(ERROR_INVALID_HANDLE));
    }
    scan.cancelled = true;
    let cookie = scan.cookie;
    while active.get(&id).is_some_and(|s| s.cookie == cookie) {
        active = complete.wait(active).unwrap();
    }
    finish(Ok(()))
}

// InfPath is a single filename in the guest system INF directory, not a
// driver-supplied search path. Only accept a model corroborated by both
// InfSection and MatchingDeviceId, never a package inferred from its name.
struct Installed {
    path: String,
    section: String,
    id: String,
}

impl Installed {
    fn registered(read: impl Fn(u32) -> Option<String>) -> Result<Self, u32> {
        let field = |pid, name| {
            read(pid).ok_or_else(|| {
            log::warn!(
                "SetupDiBuildDriverInfoList needs registered {name} metadata for DI_FLAGSEX_INSTALLEDDRIVER"
            );
            ERROR_NOT_SUPPORTED
        })
        };
        let name = field(5, "InfPath")?;
        if name.contains(['/', '\\', ':', '%']) || !name.to_ascii_lowercase().ends_with(".inf") {
            return Err(ERROR_INVALID_DATA);
        }
        Ok(Self {
            path: format!(r"{}\inf\{name}", crate::kernel32::sysinfo::WINDOWS_DIR),
            section: field(6, "InfSection")?,
            id: field(8, "MatchingDeviceId")?,
        })
    }

    fn matches(&self, model: &Model) -> bool {
        self.path.eq_ignore_ascii_case(&model.source.path)
            && self.section.eq_ignore_ascii_case(&model.section)
            && model.ids.iter().any(|id| self.id.eq_ignore_ascii_case(id))
    }
}

struct Request {
    class: [u8; 16],
    kind: u32,
    path: String,
    flags: u32,
    flags_ex: u32,
    hardware: HashMap<String, u32>,
    compatible: HashMap<String, u32>,
    from_class: Option<Vec<Arc<Model>>>,
    record: Option<[u8; 32]>,
    installed: Option<Installed>,
    excluded_class: bool,
    published: bool,
}

// Preserve the first occurrence of each bus-reported identifier. Index once
// per scan so every model can be ranked without a cross product of ID lists.
fn positions(ids: Vec<String>) -> HashMap<String, u32> {
    let mut positions = HashMap::with_capacity(ids.len());
    for (index, id) in ids.into_iter().enumerate() {
        positions
            .entry(id.to_ascii_lowercase())
            .or_insert(index.min(0xfff) as u32);
    }
    positions
}

impl Request {
    unsafe fn snapshot(set: HANDLE, data: *const u8, kind: u32) -> Result<Self, u32> {
        let (mut request, device) = with_driver_scope(set, data, |state, class, device| {
            validate_kind(kind, data)?;
            let class = class
                .filter(|guid| *guid != [0; 16])
                .ok_or(ERROR_NO_ASSOCIATED_CLASS)?;
            let flags = state.flags;
            let flags_ex = state.flags_ex;
            let from_class = if kind == COMPAT && flags & DI_COMPAT_FROM_CLASS != 0 {
                if flags & DI_DIDCLASS == 0 {
                    return Err(ERROR_NO_CLASS_DRIVER_LIST);
                }
                Some(
                    state
                        .drivers
                        .class
                        .iter()
                        .map(|d| Arc::clone(&d.model))
                        .collect(),
                )
            } else {
                // Don't silently widen a URL or alternate
                // platform search into every file under the guest INF path.
                if flags_ex & (DI_FLAGSEX_DRIVERLIST_FROM_URL | DI_FLAGSEX_ALTPLATFORM_DRVSEARCH)
                    != 0
                {
                    log::warn!(
                        "SetupDiBuildDriverInfoList supports local guest INF packages only. FlagsEx={flags_ex:#x}"
                    );
                    return Err(ERROR_NOT_SUPPORTED);
                }
                None
            };
            // Revalidate the same opaque element after scanning, even if the
            // caller reuses its original SP_DEVINFO_DATA while we are away.
            let record = device.map(|_| data.cast::<[u8; 32]>().read_unaligned());
            Ok((
                Self {
                    kind,
                    class,
                    path: String::from_utf16_lossy(&state.driver_path),
                    flags,
                    flags_ex,
                    hardware: HashMap::new(),
                    compatible: HashMap::new(),
                    from_class,
                    record,
                    installed: None,
                    excluded_class: false,
                    published: flags_ex & DI_FLAGSEX_SEARCH_PUBLISHED_INFS != 0
                        && state.driver_path.is_empty(),
                },
                device.cloned(),
            ))
        })?;
        // Never enter the registry while the HDEVINFO lock is held.
        if let Some(device) = device.as_ref() {
            request.hardware = positions(cfgmgr::device_ids(device, false));
            request.compatible = positions(cfgmgr::device_ids(device, true));
        }
        request.excluded_class = cfgmgr::excluded_class(request.class)?;
        if request.flags_ex & DI_FLAGSEX_INSTALLEDDRIVER != 0 {
            let device = device.ok_or(ERROR_INVALID_PARAMETER)?;
            let installed = Installed::registered(|pid| cfgmgr::driver_text(&device, pid))?;
            if request.path.is_empty() {
                request.path.clone_from(&installed.path);
                request.flags |= DI_ENUMSINGLEINF;
            }
            request.installed = Some(installed);
        }
        Ok(request)
    }

    // https://learn.microsoft.com/windows-hardware/drivers/install/how-windows-ranks-driver-packages
    // Rank is 0xSSGGTHHH. INF parsing alone says nothing about a package's
    // signature or its chain of trust, so SS remains the unknown value FF.
    fn rank(&self, model: &Model) -> Option<u32> {
        let mut best = None;
        for (index, id) in model.ids.iter().enumerate() {
            let id = id.to_ascii_lowercase();
            let score = if let Some(&device) = self.hardware.get(&id) {
                if index == 0 {
                    device
                } else {
                    0x1000 + device
                }
            } else if let Some(&device) = self.compatible.get(&id) {
                if index == 0 {
                    0x2000 + device
                } else {
                    let inf = (index - 1).min(16) as u32;
                    0x3000 + (device + inf * 0x100).min(0xfff)
                }
            } else {
                continue;
            };
            best = Some(best.map_or(score, |previous: u32| previous.min(score)));
            if score == 0 {
                break;
            }
        }
        best.map(|id| 0xff00_0000 | ((model.feature as u32) << 16) | id)
    }

    fn candidates(&self, models: Vec<Arc<Model>>) -> Vec<Driver> {
        let mut seen = std::collections::HashSet::new();
        let mut drivers = Vec::new();
        for model in models {
            if self.installed.as_ref().is_some_and(|i| !i.matches(&model)) {
                continue;
            }
            let excluded = self.excluded_class || model.excluded;
            if excluded && self.flags_ex & DI_FLAGSEX_ALLOWEXCLUDEDDRVS == 0 {
                continue;
            }
            let rank = self.rank(&model);
            if self.kind == COMPAT && rank.is_none() {
                continue;
            }
            let rank = rank.unwrap_or(u32::MAX);
            if self.kind == CLASS
                && self.flags_ex & DI_FLAGSEX_NO_CLASSLIST_NODE_MERGE == 0
                && !seen.insert((
                    model.source.path.to_lowercase(),
                    model.description.to_lowercase(),
                    rank,
                ))
            {
                continue;
            }
            let mut flags = if self.kind == CLASS {
                DNF_CLASS_DRIVER
            } else {
                DNF_COMPATIBLE_DRIVER
            };
            if excluded {
                flags |= DNF_EXCLUDEFROMLIST;
            }
            if self.installed.is_some() {
                flags |= DNF_INSTALLEDDRIVER;
            }
            drivers.push(Driver {
                model,
                cookie: new_cookie(),
                kind: self.kind,
                rank,
                flags,
                private: 0,
            });
        }
        drivers
    }

    unsafe fn commit(&self, set: HANDLE, found: Vec<Driver>) -> Result<(), u32> {
        let data = self
            .record
            .as_ref()
            .map_or(std::ptr::null(), |bytes| bytes.as_ptr());
        with_params(set, data, |state| {
            if self.flags_ex & DI_FLAGSEX_APPENDDRIVERLIST == 0 {
                remove_list(state, self.kind)?;
            }
            let list = state.drivers.list_mut(self.kind)?;
            list.extend(found);
            if self.kind == CLASS {
                state.flags |= DI_DIDCLASS;
                state.flags_ex |= DI_FLAGSEX_DIDINFOLIST;
                if list.first().is_some_and(|first| {
                    list.iter().skip(1).any(|other| {
                        !first
                            .model
                            .manufacturer
                            .eq_ignore_ascii_case(&other.model.manufacturer)
                    })
                }) {
                    state.flags |= DI_MULTMFGS;
                }
            } else {
                state.flags |= DI_DIDCOMPAT;
                state.flags_ex |= DI_FLAGSEX_DIDCOMPATINFO;
            }
            Ok(())
        })
    }
}

unsafe fn build(
    set: HANDLE,
    data: *const u8,
    kind: u32,
    scan: impl FnOnce(&Request, &dyn Fn() -> bool) -> Result<Vec<Arc<Model>>, u32>,
) -> Result<(), u32> {
    let mut request = Request::snapshot(set, data, kind)?;
    let id = set as usize;
    let (table, complete) = searches();
    {
        let mut active = table.lock().unwrap();
        if active.contains_key(&id) {
            return Err(170);
        } // ERROR_BUSY
        active.insert(
            id,
            Pending {
                cookie: new_cookie(),
                cancelled: false,
                owner: std::thread::current().id(),
            },
        );
    }
    let cancelled = || table.lock().unwrap().get(&id).is_none_or(|s| s.cancelled);
    let models = match request.from_class.take() {
        Some(models) => Ok(models),
        None => scan(&request, &cancelled),
    };
    let found = models.map(|models| request.candidates(models));
    let mut active = table.lock().unwrap();
    let result = if active.get(&id).is_none_or(|s| s.cancelled) {
        Err(ERROR_CANCELLED)
    } else {
        found.and_then(|drivers| request.commit(set, drivers))
    };
    active.remove(&id);
    complete.notify_all();
    result
}

pub unsafe extern "win64" fn SetupDiBuildDriverInfoList(
    set: HANDLE,
    data: *mut u8,
    kind: u32,
) -> BOOL {
    finish(build(set, data, kind, |request, stop| {
        driver_scan::search(
            &request.path,
            request.flags & DI_ENUMSINGLEINF != 0,
            request.flags_ex & DI_FLAGSEX_RECURSIVESEARCH != 0,
            request.published,
            request.class,
            stop,
        )
    }))
}

unsafe fn select_best(set: HANDLE, data: *const u8) -> Result<(), u32> {
    with_params(set, data, |state| {
        validate_kind(COMPAT, data)?;
        let best = state
            .drivers
            .compatible
            .iter()
            .filter(|driver| driver.flags & DNF_BAD_DRIVER == 0)
            // Prefer the newest DriverVer date, then the highest version,
            // only among candidates with the same complete rank.
            .min_by_key(|driver| {
                (
                    driver.rank,
                    std::cmp::Reverse((driver.model.date, driver.model.version)),
                )
            })
            .ok_or(ERROR_NO_COMPAT_DRIVERS)?;
        state.drivers.selected = Some((COMPAT, best.cookie));
        Ok(())
    })
}

pub unsafe extern "win64" fn SetupDiSelectBestCompatDrv(set: HANDLE, data: *mut u8) -> BOOL {
    finish(select_best(set, data))
}

unsafe fn class_request(function: u32, set: HANDLE, data: *mut u8) -> Result<(), u32> {
    let (device, snapshot, flags, class) = with_driver_scope(set, data, |state, class, device| {
        let snapshot = device.map(|_| data.cast::<[u8; 32]>().read_unaligned());
        Ok((device.cloned(), snapshot, state.flags, class))
    })?;
    // Only guest-created nodes can be registered or removed. File queue
    // construction and candidate selection are also safe for host devices.
    let local = matches!(&device, Some(DevEntry::Guest(..)));
    if !matches!(function, DIF_SELECTDEVICE | DIF_SELECTBESTCOMPATDRV | 0x15)
        && !(local && matches!(function, 2 | 5 | 0x12 | 0x16 | 0x19 | 0x20 | 0x22))
    {
        log::warn!(
            "SetupDiCallClassInstaller has no default handler for DIF request {function:#x}"
        );
        return Err(ERROR_CALL_NOT_IMPLEMENTED);
    }
    let has_installer = match &device {
        Some(device) => cfgmgr::has_installer(device)?,
        None if function == DIF_SELECTDEVICE => {
            cfgmgr::has_class_installer(&class.ok_or(ERROR_NO_ASSOCIATED_CLASS)?)?
        }
        None => return Err(ERROR_INVALID_PARAMETER),
    };
    if has_installer {
        log::warn!(
            "SetupDiCallClassInstaller cannot run registered installers for DIF {function:#x}"
        );
        return Err(ERROR_CALL_NOT_IMPLEMENTED);
    }
    if flags & DI_NODI_DEFAULTACTION != 0 {
        return Err(ERROR_DI_DO_DEFAULT);
    }
    if function == DIF_SELECTBESTCOMPATDRV {
        return select_best(set, snapshot.ok_or(ERROR_INVALID_PARAMETER)?.as_ptr());
    }
    // The registered-installer and DI_NODI_DEFAULTACTION checks above
    // apply before dispatching any of the supported default handlers.
    let ok = match function {
        DIF_SELECTDEVICE => SetupDiSelectDevice(set, data),
        2 => SetupDiInstallDevice(set, data),
        5 if flags & 0x0010_0000 == 0 => SetupDiRemoveDevice(set, data),
        0x12 => SetupDiChangeState(set, data),
        0x15 => SetupDiInstallDriverFiles(set, data),
        0x16 => SetupDiUnremoveDevice(set, data),
        0x19 => SetupDiRegisterDeviceInfo(set, data, 0, 0, NULL, std::ptr::null_mut()),
        0x20 => SetupDiInstallDeviceInterfaces(set, data),
        0x22 => SetupDiRegisterCoDeviceInstallers(set, data),
        _ => return Err(ERROR_NOT_SUPPORTED),
    };
    if ok == FALSE {
        Err(crate::teb::last_error())
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn SetupDiCallClassInstaller(
    function: u32,
    set: HANDLE,
    data: *mut u8,
) -> BOOL {
    finish(class_request(function, set, data))
}

#[cfg(test)]
mod tests;
