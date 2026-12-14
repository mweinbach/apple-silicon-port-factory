//! HDEVINFO sets for HID, display and guest-created root-enumerated records.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c and include/setupapi.h.
//! Copyright (C) 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.

use super::cfgmgr::{accessible, copy_units, Unit};
use super::install::InstallParams;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

mod managed;
pub use managed::*;

const ERROR_NO_ASSOCIATED_CLASS: u32 = 0xe000_0200;
const ERROR_CLASS_MISMATCH: u32 = 0xe000_0201;
const ERROR_INVALID_DEVINST_NAME: u32 = 0xe000_0205;
const ERROR_NO_SUCH_DEVINST: u32 = 0xe000_020b;
const ERROR_NO_DEVICE_SELECTED: u32 = 0xe000_0211;
const ERROR_INVALID_MACHINENAME: u32 = 0xe000_0220;
const ERROR_NOT_SUPPORTED: u32 = 50;
const DIGCF_DEFAULT: u32 = 1;
const SPINT_DEFAULT: u32 = 2;
const DIGCF_PRESENT: u32 = 2;
const DIGCF_PROFILE: u32 = 8;
const MAX_DEVICE_ID_LEN: usize = 200;
const DATA_SIZE: u32 = 32;

// Reserved is opaque. Using a vector index or address here makes an old
// SP_DEVINFO_DATA silently refer to another device after deletion or re-open.
// A single sequence also disambiguates interfaces, devices and different sets.
pub(super) fn new_cookie() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x5344_0000_0000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// Snapshot the published paths before locking the set. A class can have no
// default even when it contains one live endpoint. Never promote the first
// entry or fall back to another device after a disconnect.
#[derive(Default)]
struct InterfaceDefaults {
    hid: Option<String>,
    display: Option<String>,
}

impl InterfaceDefaults {
    fn read(only: Option<[u8; 16]>) -> Self {
        let read = |guid| {
            if only.is_none_or(|class| class == guid) {
                cfgmgr::default_interface(guid)
            } else {
                None
            }
        };
        Self {
            hid: read(GUID_DEVINTERFACE_HID),
            display: read(GUID_DEVINTERFACE_DISPLAY_ADAPTER),
        }
    }

    fn flags(&self, entry: &DevEntry) -> u32 {
        if let DevEntry::Guest(node, Some(link)) = entry {
            return if node.removed() || link.removed() {
                SPINT_REMOVED
            } else if entry.interface_active() {
                SPINT_ACTIVE
            } else {
                0
            };
        }
        if !entry.interface_active() {
            return SPINT_REMOVED;
        }
        let published = match entry {
            DevEntry::Hid { .. } => self.hid.as_deref(),
            DevEntry::Display(_) => self.display.as_deref(),
            DevEntry::Root | DevEntry::Guest(..) => None,
        };
        if published
            .zip(entry.interface_path())
            .is_some_and(|(expected, actual)| expected.eq_ignore_ascii_case(actual))
        {
            SPINT_ACTIVE | SPINT_DEFAULT
        } else {
            SPINT_ACTIVE
        }
    }
}

struct Record {
    entry: DevEntry,
    device: usize,
    interfaces: Vec<Attached>,
    install: InstallParams,
}

impl Record {
    // SP_DEVINFO_DATA and SP_DEVICE_INTERFACE_DATA both occupy 32 bytes on
    // Win64, with different meanings for the GUID, DWORD and reserved token.
    unsafe fn write_device(&self, out: *mut u8) -> Result<(), u32> {
        check_output(out)?;
        out.add(4)
            .cast::<[u8; 16]>()
            .write_unaligned(*self.entry.class_guid());
        out.add(20)
            .cast::<u32>()
            .write_unaligned(self.entry.dev_inst());
        out.add(24).cast::<usize>().write_unaligned(self.device);
        Ok(())
    }
}

// An interface token identifies one symbolic link, not just the devnode.
// Deleting this set element leaves other classes on the same node intact.
struct Attached {
    entry: DevEntry,
    cookie: usize,
}

impl Attached {
    unsafe fn write_interface(
        &self,
        out: *mut u8,
        defaults: &InterfaceDefaults,
    ) -> Result<(), u32> {
        let cookie = self.cookie;
        check_output(out)?;
        out.add(4).cast::<[u8; 16]>().write_unaligned(
            *self
                .entry
                .interface_guid()
                .ok_or(ERROR_NO_SUCH_DEVICE_INTERFACE)?,
        );
        let flags = defaults.flags(&self.entry);
        out.add(20).cast::<u32>().write_unaligned(flags);
        out.add(24).cast::<usize>().write_unaligned(cookie);
        Ok(())
    }
}

unsafe fn check_output(out: *mut u8) -> Result<(), u32> {
    if out.is_null() {
        Err(ERROR_INVALID_PARAMETER)
    } else if !accessible(out as usize, DATA_SIZE as usize, true)
        || out.cast::<u32>().read_unaligned() != DATA_SIZE
    {
        Err(ERROR_INVALID_USER_BUFFER)
    } else {
        Ok(())
    }
}

struct DevSet {
    class: Option<[u8; 16]>,
    devices: Vec<Record>,
    selected: Option<usize>,
    install: InstallParams,
}

impl DevSet {
    fn accepts(&self, entry: &DevEntry) -> bool {
        self.class.is_none_or(|class| class == *entry.class_guid())
    }

    // The HID backend allocates a new devnode after a disconnect, even when
    // the same physical device returns with its previous symbolic link. Keep
    // the historical devnode, but never let its old interface token resolve
    // to the new endpoint or mask the active one during enumeration.
    fn attach(&mut self, index: usize, entry: DevEntry) -> usize {
        let (before, tail) = self.devices.split_at_mut(index);
        let (record, after) = tail.split_first_mut().unwrap();
        if entry.interface_active() {
            if let Some(path) = entry.interface_path() {
                for old in before.iter_mut().chain(after) {
                    old.interfaces.retain(|link| {
                        link.entry.interface_active()
                            || !link
                                .entry
                                .interface_path()
                                .is_some_and(|s| s.eq_ignore_ascii_case(path))
                    });
                }
            }
        }
        if let Some(i) = record
            .interfaces
            .iter()
            .position(|link| match (&link.entry, &entry) {
                (DevEntry::Guest(_, Some(a)), DevEntry::Guest(_, Some(b))) => Arc::ptr_eq(a, b),
                _ => link.entry.interface_path() == entry.interface_path(),
            })
        {
            return i;
        }
        let i = record.interfaces.len();
        record.interfaces.push(Attached {
            entry,
            cookie: new_cookie(),
        });
        i
    }

    fn insert(&mut self, entry: DevEntry, interface: bool, parent: HWND) -> usize {
        let index = match self
            .devices
            .iter()
            .position(|record| record.entry.dev_inst() == entry.dev_inst())
        {
            Some(index) => index,
            None => {
                let index = self.devices.len();
                self.devices.push(Record {
                    entry: match &entry {
                        DevEntry::Guest(node, _) => DevEntry::Guest(node.clone(), None),
                        _ => entry.clone(),
                    },
                    device: new_cookie(),
                    interfaces: Vec::new(),
                    install: InstallParams::new(if parent.is_null() {
                        self.install.parent
                    } else {
                        parent as usize
                    }),
                });
                index
            }
        };
        if interface && entry.interface_guid().is_some() {
            self.attach(index, entry);
        }
        index
    }

    unsafe fn index(&self, data: *const u8, interface: bool) -> Result<usize, u32> {
        let index = self.raw_index(data, interface)?;
        if matches!(&self.devices[index].entry, DevEntry::Guest(node, _) if node.removed()) {
            return Err(ERROR_NO_SUCH_DEVINST);
        }
        Ok(index)
    }

    unsafe fn attached(&self, data: *const u8) -> Result<(usize, usize), u32> {
        let index = self.index(data, true)?;
        let cookie = data.add(24).cast::<usize>().read_unaligned();
        let link = self.devices[index]
            .interfaces
            .iter()
            .position(|e| e.cookie == cookie)
            .ok_or(ERROR_NO_SUCH_DEVICE_INTERFACE)?;
        Ok((index, link))
    }

    unsafe fn raw_index(&self, data: *const u8, interface: bool) -> Result<usize, u32> {
        if !accessible(data as usize, DATA_SIZE as usize, false)
            || data.cast::<u32>().read_unaligned() != DATA_SIZE
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let cookie = data.add(24).cast::<usize>().read_unaligned();
        self.devices
            .iter()
            .position(|record| {
                if interface {
                    record.interfaces.iter().any(|link| link.cookie == cookie)
                } else {
                    record.device == cookie
                }
            })
            .ok_or(ERROR_INVALID_PARAMETER)
    }
}

fn sets() -> &'static Mutex<HashMap<usize, DevSet>> {
    static SETS: OnceLock<Mutex<HashMap<usize, DevSet>>> = OnceLock::new();
    SETS.get_or_init(|| Mutex::new(HashMap::new()))
}

// Never enter HID, Metal or the registry with the set table locked.
fn access<R>(set: HANDLE, f: impl FnOnce(&mut DevSet) -> Result<R, u32>) -> Result<R, u32> {
    let mut table = sets().lock().unwrap();
    f(table.get_mut(&(set as usize)).ok_or(ERROR_INVALID_HANDLE)?)
}

pub(super) fn set_class(set: HANDLE) -> Result<Option<[u8; 16]>, u32> {
    access(set, |list| Ok(list.class))
}

pub(super) unsafe fn entry(set: HANDLE, data: *const u8, interface: bool) -> Result<DevEntry, u32> {
    access(set, |list| {
        if interface {
            let (index, link) = list.attached(data)?;
            let entry = &list.devices[index].interfaces[link].entry;
            if matches!(entry, DevEntry::Guest(_, Some(endpoint)) if endpoint.removed()) {
                return Err(ERROR_NO_SUCH_DEVICE_INTERFACE);
            }
            Ok(entry.clone())
        } else {
            Ok(list.devices[list.index(data, false)?].entry.clone())
        }
    })
}

pub(super) unsafe fn with_params<R>(
    set: HANDLE,
    data: *const u8,
    f: impl FnOnce(&mut InstallParams) -> Result<R, u32>,
) -> Result<R, u32> {
    with_driver_scope(set, data, |state, _, _| f(state))
}

pub(super) unsafe fn with_driver_scope<R>(
    set: HANDLE,
    data: *const u8,
    f: impl FnOnce(&mut InstallParams, Option<[u8; 16]>, Option<&DevEntry>) -> Result<R, u32>,
) -> Result<R, u32> {
    access(set, |list| {
        if data.is_null() {
            f(&mut list.install, list.class, None)
        } else {
            let index = list.index(data, false)?;
            let record = &mut list.devices[index];
            f(
                &mut record.install,
                Some(*record.entry.class_guid()),
                Some(&record.entry),
            )
        }
    })
}

pub(super) fn finish(result: Result<(), u32>) -> BOOL {
    set_err(result.err().unwrap_or(0));
    result.is_ok() as BOOL
}

fn handle(result: Result<HANDLE, u32>) -> HANDLE {
    set_err(result.err().unwrap_or(0));
    result.unwrap_or(INVALID_HANDLE_VALUE)
}

// The distinction between a missing argument and a bad guest address is
// significant. A NULL device ID means the root, and a NULL class or filter
// can make a much wider query than the one requested.
pub(super) unsafe fn optional_class(class: *const u8) -> Result<Option<[u8; 16]>, u32> {
    if class.is_null() {
        return Ok(None);
    }
    read_guid(class).map(Some).ok_or(ERROR_INVALID_PARAMETER)
}

pub(super) fn optional_input<T: Unit>(text: *const T) -> Result<Option<String>, u32> {
    if text.is_null() {
        return Ok(None);
    }
    crate::kernel32::memory::read_terminated_text(
        text as usize,
        std::mem::size_of::<T>() == 2,
        32768,
    )
    .map(Some)
    .map_err(|_| ERROR_INVALID_PARAMETER)
}

fn output_dword(out: *mut u32) -> Result<(), u32> {
    if !out.is_null() && !accessible(out as usize, 4, true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn local<T: Unit>(machine: *const T, reserved: *mut c_void) -> Result<(), u32> {
    if !reserved.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if optional_input(machine)?.is_some_and(|name| !name.is_empty()) {
        return Err(ERROR_INVALID_MACHINENAME);
    }
    Ok(())
}

fn create(class: Option<[u8; 16]>, parent: HWND) -> HANDLE {
    let cookie = new_cookie();
    sets().lock().unwrap().insert(
        cookie,
        DevSet {
            class: class.filter(|g| *g != [0; 16]),
            devices: Vec::new(),
            selected: None,
            install: InstallParams::new(parent as usize),
        },
    );
    cookie as HANDLE
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInfoList(class: *const u8, parent: HWND) -> HANDLE {
    handle(optional_class(class).map(|guid| create(guid, parent)))
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInfoListExA(
    class: *const u8,
    parent: HWND,
    machine: LPCSTR,
    reserved: *mut c_void,
) -> HANDLE {
    handle(
        local(machine, reserved)
            .and_then(|_| optional_class(class))
            .map(|guid| create(guid, parent)),
    )
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInfoListExW(
    class: *const u8,
    parent: HWND,
    machine: LPCWSTR,
    reserved: *mut c_void,
) -> HANDLE {
    handle(
        local(machine, reserved)
            .and_then(|_| optional_class(class))
            .map(|guid| create(guid, parent)),
    )
}

pub unsafe extern "win64" fn SetupDiDestroyDeviceInfoList(set: HANDLE) -> BOOL {
    let removed = sets().lock().unwrap().remove(&(set as usize));
    finish(removed.ok_or(ERROR_INVALID_HANDLE).map(|list| {
        for record in list.devices {
            managed::discard_provisional(set, &record.entry);
        }
    }))
}

pub unsafe extern "win64" fn SetupDiGetDeviceInfoListClass(set: HANDLE, out: *mut u8) -> BOOL {
    finish(access(set, |list| {
        if !accessible(out as usize, 16, true) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let class = list.class.ok_or(ERROR_NO_ASSOCIATED_CLASS)?;
        out.cast::<[u8; 16]>().write_unaligned(class);
        Ok(())
    }))
}

// SP_DEVINFO_LIST_DETAIL_DATA: 4-byte cbSize, GUID, padding, HMACHINE,
// then MAX_PATH+3 characters. The Win64 struct is padded to 8 bytes.
unsafe fn detail<T: Unit>(set: HANDLE, out: *mut u8) -> BOOL {
    let expected = (32 + 263 * std::mem::size_of::<T>()).next_multiple_of(8) as u32;
    finish(access(set, |list| {
        if !accessible(out as usize, expected as usize, true)
            || out.cast::<u32>().read_unaligned() != expected
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        out.add(4)
            .cast::<[u8; 16]>()
            .write_unaligned(list.class.unwrap_or_default());
        out.add(24).cast::<usize>().write_unaligned(0);
        out.add(32).cast::<T>().write_unaligned(T::default());
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiGetDeviceInfoListDetailA(set: HANDLE, out: *mut u8) -> BOOL {
    detail::<u8>(set, out)
}

pub unsafe extern "win64" fn SetupDiGetDeviceInfoListDetailW(set: HANDLE, out: *mut u8) -> BOOL {
    detail::<u16>(set, out)
}

unsafe fn get_class_devs<T: Unit>(
    class: *const u8,
    enumerator: *const T,
    parent: HWND,
    flags: u32,
    existing: HANDLE,
    machine: *const T,
    reserved: *mut c_void,
) -> Result<HANDLE, u32> {
    local(machine, reserved)?;
    let all = flags & DIGCF_ALLCLASSES != 0;
    let interfaces = flags & DIGCF_DEVICEINTERFACE != 0;
    if !all && class.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags
        & !(DIGCF_DEFAULT
            | DIGCF_PRESENT
            | DIGCF_ALLCLASSES
            | DIGCF_PROFILE
            | DIGCF_DEVICEINTERFACE)
        != 0
    {
        return Err(ERROR_INVALID_FLAGS);
    }
    // Only the root-enumerated provider can supply phantom records.
    let guid = if all { None } else { optional_class(class)? };
    let setup_class = if interfaces { None } else { guid };
    let filter = optional_input(enumerator)?.map(|s| s.to_ascii_uppercase());
    let bus = filter
        .as_deref()
        .map(|s| s.split('\\').next().unwrap_or_default());
    // Retain the runtime's full-instance filter for both setup and interface
    // enumerations. A full ID must match exactly (e.g. slot 1 vs slot 10).
    if filter
        .as_ref()
        .is_some_and(|s| s.split('\\').any(str::is_empty) || s.matches('\\').count() > 2)
    {
        return Err(ERROR_INVALID_DATA);
    }
    let restriction = if existing.is_null() {
        setup_class
    } else {
        access(existing, |list| {
            if setup_class.is_some() && list.class != setup_class {
                return Err(ERROR_CLASS_MISMATCH);
            }
            Ok(list.class)
        })?
    };
    let matches = |name, setup, interface| {
        bus.is_none_or(|b| b == name)
            && restriction.is_none_or(|g| g == setup)
            && guid.is_none_or(|g| g == if interfaces { interface } else { setup })
    };
    let defaults =
        (interfaces && flags & DIGCF_DEFAULT != 0).then(|| InterfaceDefaults::read(guid));
    let mut snapshot = cfgmgr::snapshot(
        defaults.as_ref().is_none_or(|d| d.hid.is_some())
            && matches("HID", GUID_HIDCLASS, GUID_DEVINTERFACE_HID),
        defaults.as_ref().is_none_or(|d| d.display.is_some())
            && matches(
                "PCI",
                GUID_DEVCLASS_DISPLAY,
                GUID_DEVINTERFACE_DISPLAY_ADAPTER,
            ),
    );
    if bus.is_none_or(|b| matches!(b, "ROOT" | "SWD")) {
        snapshot.extend(
            cfgmgr::local::entries(interfaces, flags & DIGCF_PRESENT == 0)
                .into_iter()
                .filter(|dev| {
                    bus.is_none_or(|b| dev.instance_id().split('\\').next()==Some(b))
                        && restriction.is_none_or(|g| g == *dev.class_guid())
                        && guid.is_none_or(|g| {
                            if interfaces {
                                dev.interface_guid() == Some(&g)
                            } else {
                                *dev.class_guid() == g
                            }
                        })
                }),
        );
    }
    let set = if existing.is_null() {
        create(setup_class, parent)
    } else {
        existing
    };
    access(set, |list| {
        for dev in snapshot {
            if defaults
                .as_ref()
                .is_some_and(|d| d.flags(&dev) & SPINT_DEFAULT == 0)
            {
                continue;
            }
            if let Some(id) = filter.as_deref().filter(|s| s.contains('\\')) {
                let candidate = dev.instance_id();
                if !candidate.eq_ignore_ascii_case(id)
                    && !candidate
                        .rsplit_once('\\')
                        .is_some_and(|(base, _)| base.eq_ignore_ascii_case(id))
                {
                    continue;
                }
            }
            list.insert(dev, true, parent);
        }
        Ok(set)
    })
}

pub unsafe extern "win64" fn SetupDiGetClassDevsW(
    class: *const u8,
    enumerator: LPCWSTR,
    parent: HWND,
    flags: u32,
) -> HANDLE {
    SetupDiGetClassDevsExW(
        class,
        enumerator,
        parent,
        flags,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn SetupDiGetClassDevsA(
    class: *const u8,
    enumerator: LPCSTR,
    parent: HWND,
    flags: u32,
) -> HANDLE {
    SetupDiGetClassDevsExA(
        class,
        enumerator,
        parent,
        flags,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn SetupDiGetClassDevsExA(
    class: *const u8,
    enumerator: LPCSTR,
    parent: HWND,
    flags: u32,
    existing: HANDLE,
    machine: LPCSTR,
    reserved: *mut c_void,
) -> HANDLE {
    handle(get_class_devs(
        class, enumerator, parent, flags, existing, machine, reserved,
    ))
}

pub unsafe extern "win64" fn SetupDiGetClassDevsExW(
    class: *const u8,
    enumerator: LPCWSTR,
    parent: HWND,
    flags: u32,
    existing: HANDLE,
    machine: LPCWSTR,
    reserved: *mut c_void,
) -> HANDLE {
    handle(get_class_devs(
        class, enumerator, parent, flags, existing, machine, reserved,
    ))
}

pub unsafe extern "win64" fn SetupDiEnumDeviceInfo(set: HANDLE, index: u32, out: *mut u8) -> BOOL {
    finish(access(set, |list| {
        check_output(out)?;
        list.devices
            .get(index as usize)
            .ok_or(ERROR_NO_MORE_ITEMS)?
            .write_device(out)
    }))
}

pub unsafe extern "win64" fn SetupDiEnumDeviceInterfaces(
    set: HANDLE,
    data: *const u8,
    class: *const u8,
    index: u32,
    out: *mut u8,
) -> BOOL {
    let requested = optional_class(class).and_then(|v| v.ok_or(ERROR_INVALID_PARAMETER));
    let defaults = requested
        .as_ref()
        .map(|guid| InterfaceDefaults::read(Some(*guid)))
        .unwrap_or_default();
    finish(access(set, |list| {
        check_output(out)?;
        let guid = requested?;
        let filter = if data.is_null() {
            None
        } else {
            Some(list.index(data, false)?)
        };
        let link = list
            .devices
            .iter()
            .enumerate()
            .filter(|(i, _)| filter.is_none_or(|n| *i == n))
            .flat_map(|(_, record)| &record.interfaces)
            .filter(|link| link.entry.interface_guid() == Some(&guid))
            .nth(index as usize)
            .ok_or(ERROR_NO_MORE_ITEMS)?;
        link.write_interface(out, &defaults)
    }))
}

unsafe fn open_device<T: Unit>(
    set: HANDLE,
    instance: *const T,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> Result<(), u32> {
    access(set, |_| Ok(()))?;
    let id = optional_input(instance)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfgmgr::ROOT_ID.to_owned());
    let mut parts = id.split('\\');
    let bus = parts.next().unwrap_or_default();
    if bus.is_empty()
        || id.encode_utf16().count() >= MAX_DEVICE_ID_LEN
        || parts.next().is_none_or(str::is_empty)
        || parts.next().is_none_or(str::is_empty)
        || parts.next().is_some()
    {
        return Err(ERROR_INVALID_DEVINST_NAME);
    }
    if flags & !0x6 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & 0x4 != 0 {
        // DIOD_CANCEL_REMOVE requires an actual pending-removal operation.
        return Err(ERROR_NOT_SUPPORTED);
    }
    let device = cfgmgr::instance_entry(&id).ok_or(ERROR_NO_SUCH_DEVINST)?;
    if matches!(&device, DevEntry::Guest(node, _) if !node.present()) {
        return Err(ERROR_NO_SUCH_DEVINST);
    }
    access(set, |list| {
        if !list.accepts(&device) {
            return Err(ERROR_CLASS_MISMATCH);
        }
        // The device is added even on a bad output cbSize, matching the
        // native case in dlls/setupapi/tests/devinst.c.
        let index = list.insert(device, false, parent);
        let record = &mut list.devices[index];
        if flags & 2 != 0 {
            // DIOD_INHERIT_CLASSDRVS
            super::drivers::inherit_class(&list.install, &mut record.install);
        }
        if !out.is_null() {
            record.write_device(out)?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn SetupDiOpenDeviceInfoA(
    set: HANDLE,
    instance: LPCSTR,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(open_device(set, instance, parent, flags, out))
}

pub unsafe extern "win64" fn SetupDiOpenDeviceInfoW(
    set: HANDLE,
    instance: LPCWSTR,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(open_device(set, instance, parent, flags, out))
}

// The HID and display backends already expose one interface per device.
// Registering it again attaches that interface to the caller's device-info
// element and makes its guest registry storage available. We cannot create
// a new driver or reference-string endpoint on those physical backends.
// Driverless guest records can register inactive links with a reference.
unsafe fn create_interface<T: Unit + PartialEq>(
    set: HANDLE,
    data: *const u8,
    class: *const u8,
    reference: *const T,
    flags: u32,
    out: *mut u8,
) -> Result<(), u32> {
    let (token, entry) = access(set, |list| {
        let record = &list.devices[list.index(data, false)?];
        Ok((record.device, record.entry.clone()))
    })?;
    let class = optional_class(class)?.ok_or(ERROR_INVALID_USER_BUFFER)?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if let DevEntry::Guest(node, _) = &entry {
        let reference = optional_input(reference)?.unwrap_or_default();
        let endpoint =
            cfgmgr::local::attach(node, class, &reference).map_err(managed::setup_status)?;
        return managed::attach_endpoint(set, token, endpoint, out);
    }
    if !entry.interface_active() {
        return Err(ERROR_NO_SUCH_DEVINST);
    }
    // Neither active backend uses a reference string. Only inspect the first
    // code unit, and never treat guest text as part of a registry path.
    if !reference.is_null() && !accessible(reference as usize, std::mem::size_of::<T>(), false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let referenced = !reference.is_null() && reference.read_unaligned() != T::default();
    if entry.interface_guid() != Some(&class) || referenced {
        log::warn!(
            "SetupDiCreateDeviceInterface cannot register another driver endpoint for devnode {:#x} (reference string: {referenced})",
            entry.dev_inst()
        );
        return Err(ERROR_NOT_SUPPORTED);
    }
    cfgmgr::ensure_interface_parameters(&entry)?;
    let defaults = InterfaceDefaults::read(Some(class));
    access(set, |list| {
        let index = list
            .devices
            .iter()
            .position(|r| r.device == token)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        if !list.devices[index].entry.interface_active() {
            return Err(ERROR_NO_SUCH_DEVINST);
        }
        let position = list.attach(index, entry);
        let record = &list.devices[index].interfaces[position];
        // Windows keeps the registration even when the output cbSize is bad.
        if !out.is_null() {
            record.write_interface(out, &defaults)?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInterfaceA(
    set: HANDLE,
    data: *const u8,
    class: *const u8,
    reference: LPCSTR,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(create_interface(set, data, class, reference, flags, out))
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInterfaceW(
    set: HANDLE,
    data: *const u8,
    class: *const u8,
    reference: LPCWSTR,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(create_interface(set, data, class, reference, flags, out))
}

pub(super) unsafe fn open_interface<T: Unit>(
    set: HANDLE,
    path: *const T,
    flags: u32,
    out: *mut u8,
) -> Result<(), u32> {
    let target = optional_input(path)?.ok_or(ERROR_INVALID_PARAMETER)?;
    if flags & !DIODI_NO_ADD != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let defaults = if out.is_null() {
        InterfaceDefaults::default()
    } else {
        InterfaceDefaults::read(None)
    };
    if access(set, |list| {
        for record in &list.devices {
            if let Some(existing) = record.interfaces.iter().find(|link| {
                link.entry
                    .interface_path()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&target))
                    && defaults.flags(&link.entry) & SPINT_REMOVED == 0
            }) {
                if !out.is_null() {
                    existing.write_interface(out, &defaults)?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    })? {
        return Ok(());
    }

    let device = cfgmgr::interface_entry(&target).ok_or(ERROR_NO_SUCH_DEVICE_INTERFACE)?;
    access(set, |list| {
        if defaults.flags(&device) & SPINT_REMOVED != 0 {
            return Err(ERROR_NO_SUCH_DEVICE_INTERFACE);
        }
        if !list.accepts(&device) {
            return Err(ERROR_CLASS_MISMATCH);
        }
        if flags & DIODI_NO_ADD != 0
            && !list
                .devices
                .iter()
                .any(|r| r.entry.dev_inst() == device.dev_inst())
        {
            return Err(ERROR_NO_SUCH_DEVICE_INTERFACE);
        }
        let index = list.insert(device.clone(), false, std::ptr::null_mut());
        let link = list.attach(index, device);
        if !out.is_null() {
            list.devices[index].interfaces[link].write_interface(out, &defaults)?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn SetupDiOpenDeviceInterfaceW(
    set: HANDLE,
    path: LPCWSTR,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(open_interface(set, path, flags, out))
}

pub unsafe extern "win64" fn SetupDiDeleteDeviceInfo(set: HANDLE, data: *const u8) -> BOOL {
    let removed = access(set, |list| {
        let index = list.raw_index(data, false)?;
        let removed = list.devices.remove(index);
        if list.selected == Some(removed.device) {
            list.selected = None;
        }
        Ok(removed)
    });
    finish(removed.map(|record| managed::discard_provisional(set, &record.entry)))
}

pub unsafe extern "win64" fn SetupDiDeleteDeviceInterfaceData(
    set: HANDLE,
    data: *const u8,
) -> BOOL {
    finish(access(set, |list| {
        let (index, link) = list.attached(data)?;
        list.devices[index].interfaces.remove(link);
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiSetSelectedDevice(set: HANDLE, data: *const u8) -> BOOL {
    finish(access(set, |list| {
        list.selected = Some(list.devices[list.index(data, false)?].device);
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiGetSelectedDevice(set: HANDLE, out: *mut u8) -> BOOL {
    finish(access(set, |list| {
        check_output(out)?;
        list.devices
            .iter()
            .find(|r| Some(r.device) == list.selected)
            .ok_or(ERROR_NO_DEVICE_SELECTED)?
            .write_device(out)
    }))
}

// SP_DEVICE_INTERFACE_DETAIL_DATA has an 8-byte cbSize in the Win64 ABI,
// but its variable tail begins at byte 4. RequiredSize is measured in bytes.
unsafe fn interface_detail<T: Unit>(
    set: HANDLE,
    iface: *const u8,
    detail: *mut u8,
    size: u32,
    required: *mut u32,
    device: *mut u8,
) -> BOOL {
    finish(access(set, |list| {
        let (index, link) = list.attached(iface)?;
        let record = &list.devices[index];
        if (detail.is_null() && size != 0)
            || (!detail.is_null()
                && (!accessible(detail as usize, 4, false)
                    || detail.cast::<u32>().read_unaligned() != 8))
        {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let mut path = T::encode(
            record.interfaces[link]
                .entry
                .interface_path()
                .ok_or(ERROR_NO_SUCH_DEVICE_INTERFACE)?,
        );
        path.push(T::default());
        let need = u32::try_from(std::mem::size_of_val(path.as_slice()))
            .ok()
            .and_then(|n| n.checked_add(4))
            .ok_or(ERROR_INVALID_DATA)?;
        output_dword(required)?;
        if size >= need && !accessible(detail as usize, need as usize, true) {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        if !required.is_null() {
            required.write_unaligned(need);
        }
        // A zero-length sizing query can also request the owning devnode.
        if !device.is_null() {
            record.write_device(device)?;
        }
        if size < need {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        copy_units(detail.add(4).cast(), &path);
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailW(
    set: HANDLE,
    iface: *const u8,
    detail: *mut u8,
    size: u32,
    required: *mut u32,
    device: *mut u8,
) -> BOOL {
    interface_detail::<u16>(set, iface, detail, size, required, device)
}

pub unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailA(
    set: HANDLE,
    iface: *const u8,
    detail: *mut u8,
    size: u32,
    required: *mut u32,
    device: *mut u8,
) -> BOOL {
    interface_detail::<u8>(set, iface, detail, size, required, device)
}

pub(super) unsafe fn write_text<T: Unit>(
    text: &str,
    out: *mut T,
    capacity: u32,
    required: *mut u32,
) -> Result<(), u32> {
    let mut value = T::encode(text);
    value.push(T::default());
    let count = u32::try_from(value.len()).map_err(|_| ERROR_INVALID_DATA)?;
    output_dword(required)?;
    if !out.is_null()
        && capacity >= count
        && !accessible(out as usize, std::mem::size_of_val(value.as_slice()), true)
    {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    if !required.is_null() {
        required.write_unaligned(count);
    }
    if capacity < count || out.is_null() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    copy_units(out, &value);
    Ok(())
}

pub unsafe extern "win64" fn SetupDiGetDeviceInstanceIdW(
    set: HANDLE,
    data: *const u8,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    finish(
        entry(set, data, false)
            .and_then(|dev| write_text(&dev.instance_id(), out, capacity, required)),
    )
}

pub unsafe extern "win64" fn SetupDiGetDeviceInstanceIdA(
    set: HANDLE,
    data: *const u8,
    out: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    finish(
        entry(set, data, false)
            .and_then(|dev| write_text(&dev.instance_id(), out, capacity, required)),
    )
}

unsafe fn registry_property(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
    ansi: bool,
) -> Result<(), u32> {
    let dev = entry(set, data, false)?;
    // SPDRP_BASE_CONTAINERID is a UTF-16LE string even through SetupDi's ANSI
    // API. All other property encodings are shared with Configuration Manager.
    let (kind, bytes) = cfgmgr::registry_value(&dev, prop, ansi && prop != SPDRP_BASE_CONTAINERID)
        .ok_or(ERROR_INVALID_DATA)?;
    let size = u32::try_from(bytes.len()).map_err(|_| ERROR_INVALID_DATA)?;
    output_dword(required)?;
    output_dword(ty)?;
    if !out.is_null() && capacity >= size && !accessible(out as usize, bytes.len(), true) {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    if !required.is_null() {
        required.write_unaligned(size);
    }
    if !ty.is_null() {
        ty.write_unaligned(kind);
    }
    if out.is_null() || capacity < size {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    Ok(())
}

pub unsafe extern "win64" fn SetupDiGetDeviceRegistryPropertyW(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    finish(registry_property(
        set, data, prop, ty, out, capacity, required, false,
    ))
}

pub unsafe extern "win64" fn SetupDiGetDeviceRegistryPropertyA(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    finish(registry_property(
        set, data, prop, ty, out, capacity, required, true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn defaults_match_only_the_published_link_and_class_of_an_active_endpoint() {
        let entry = DevEntry::Display(primary_display_adapter());
        let path = entry.interface_path().unwrap().to_ascii_uppercase();
        let mut defaults = InterfaceDefaults::default();
        assert_eq!(defaults.flags(&entry), SPINT_ACTIVE);
        defaults.hid = Some(path.clone());
        assert_eq!(defaults.flags(&entry), SPINT_ACTIVE);
        for mismatch in [
            entry.instance_id(),
            format!("{path}x"),
            path[1..].to_owned(),
        ] {
            defaults.display = Some(mismatch);
            assert_eq!(defaults.flags(&entry), SPINT_ACTIVE);
        }
        defaults.display = Some(path);
        assert_eq!(defaults.flags(&entry), SPINT_ACTIVE | SPINT_DEFAULT);
        assert_eq!(defaults.flags(&DevEntry::Root), SPINT_REMOVED);
        let mut set = DevSet {
            class: None,
            devices: Vec::new(),
            selected: None,
            install: InstallParams::new(0),
        };
        set.insert(entry, true, null_mut());
        let mut data = [0xccu8; 34];
        unsafe {
            let out = data.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(32);
            set.devices[0].interfaces[0]
                .write_interface(out, &defaults)
                .unwrap();
            assert_eq!(out.add(20).cast::<u32>().read_unaligned(), 3);
            set.devices[0].interfaces[0]
                .write_interface(out, &InterfaceDefaults::default())
                .unwrap();
            assert_eq!(out.add(20).cast::<u32>().read_unaligned(), 1);
        }
        assert_eq!((data[0], data[33]), (0xcc, 0xcc));
    }

    #[test]
    fn shared_inf_and_queue_text_conversion_keeps_absent_and_empty_distinct() {
        fn query<T: Unit>(ptr: *const T) -> Option<String> {
            T::input(ptr)
        }
        let text = "módèle.inf";
        let narrow = format!("{text}\0");
        let mut wide = vec![0xcc];
        wide.extend(narrow.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(query::<u8>(null()), None);
        assert_eq!(query::<u16>(std::ptr::dangling()), None);
        assert_eq!(query(b"\0".as_ptr()), Some(String::new()));
        assert_eq!(query(narrow.as_ptr()).as_deref(), Some(text));
        assert_eq!(
            query(wide[1..].as_ptr().cast::<u16>()).as_deref(),
            Some(text)
        );
    }

    #[test]
    fn inaccessible_optional_arguments_do_not_select_the_root_or_a_wildcard() {
        use std::ptr::{dangling, dangling_mut};
        unsafe {
            assert_eq!(
                SetupDiCreateDeviceInfoList(dangling(), null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupDiGetClassDevsA(null(), dangling(), null_mut(), DIGCF_ALLCLASSES),
                INVALID_HANDLE_VALUE
            );
            let set = SetupDiCreateDeviceInfoList(null(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            assert_eq!(
                SetupDiOpenDeviceInfoW(set, dangling(), null_mut(), 0, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupDiOpenDeviceInterfaceA(set, dangling(), 0, null_mut()),
                FALSE
            );
            assert_eq!(SetupDiGetDeviceInfoListDetailW(set, dangling_mut()), FALSE);
            let mut info = [0u8; 32];
            info[0] = 32;
            let out = info.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, out), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(
                SetupDiOpenDeviceInfoW(set, null(), null_mut(), 0, out),
                TRUE
            );
            assert_eq!(SetupDiSetSelectedDevice(set, dangling()), FALSE);
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, dangling_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            let mut size = 0xcccccccc;
            assert_eq!(
                SetupDiGetDeviceInstanceIdW(set, out, dangling_mut(), 256, &mut size),
                FALSE
            );
            assert_eq!(size, 0xcccccccc);
            assert_eq!(
                SetupDiGetDeviceInstanceIdW(set, out, null_mut(), 0, dangling_mut()),
                FALSE
            );
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn local_list_details_are_class_bound_and_sized_for_win64() {
        unsafe {
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            let create: unsafe extern "win64" fn(*const u8, HWND, LPCSTR, *mut c_void) -> HANDLE =
                SetupDiCreateDeviceInfoListExA;
            assert_eq!(
                crate::lookup("setupapi.dll", "SetupDiCreateDeviceInfoListExA"),
                Some(create as *const ())
            );
            assert_eq!(
                create(class, null_mut(), b"server\0".as_ptr(), null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_MACHINENAME);
            assert_eq!(
                create(class, null_mut(), null(), std::ptr::dangling_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let set = create(class, null_mut(), b"\0".as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            let mut buf = [0xcc; 562];
            let p = buf.as_mut_ptr().add(1);
            assert_eq!(SetupDiGetDeviceInfoListClass(set, p), TRUE);
            assert_eq!(&buf[1..17], &GUID_DEVCLASS_DISPLAY);
            p.cast::<u32>().write_unaligned(296);
            assert_eq!(SetupDiGetDeviceInfoListDetailW(set, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiGetDeviceInfoListDetailA(set, p), TRUE);
            assert_eq!(&buf[5..21], &GUID_DEVCLASS_DISPLAY);
            assert_eq!(&buf[25..34], &[0; 9]);
            assert_eq!(buf[34], 0xcc);
            p.cast::<u32>().write_unaligned(560);
            assert_eq!(SetupDiGetDeviceInfoListDetailW(set, p), TRUE);
            assert_eq!(&buf[25..35], &[0; 10]);
            assert_eq!((buf[0], buf[561]), (0xcc, 0xcc));
            p.cast::<u32>().write_unaligned(32);
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(
                SetupDiGetClassDevsExA(
                    GUID_HIDCLASS.as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    set,
                    null(),
                    null_mut()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CLASS_MISMATCH);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

            let list = SetupDiCreateDeviceInfoListExW(null(), null_mut(), null(), null_mut());
            assert_ne!(list, set);
            assert_eq!(SetupDiGetDeviceInfoListClass(list, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_ASSOCIATED_CLASS);
            p.cast::<u32>().write_unaligned(560);
            assert_eq!(SetupDiGetDeviceInfoListDetailW(list, p), TRUE);
            assert_eq!(&buf[5..21], &[0; 16]);
            assert_eq!(SetupDiDestroyDeviceInfoList(list), TRUE);
            assert_eq!(
                SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_PRESENT),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn merge_selection_and_deletion_reject_stale_and_foreign_records() {
        unsafe {
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            let set = SetupDiCreateDeviceInfoList(class, null_mut());
            let other = SetupDiGetClassDevsA(class, null(), null_mut(), DIGCF_PRESENT);
            let mut data = [0xccu8; 34];
            let p = data.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(32);
            assert_eq!(SetupDiGetSelectedDevice(set, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DEVICE_SELECTED);
            assert_eq!(SetupDiEnumDeviceInfo(other, 0, p), TRUE);
            let mut id = [0xccu8; 402];
            let id_ptr = id.as_mut_ptr().add(1).cast::<u16>();
            let mut count = 0;
            assert_eq!(
                SetupDiGetDeviceInstanceIdW(other, p, id_ptr, 200, &mut count),
                TRUE
            );
            assert_eq!(
                crate::strings::from_wide(id_ptr),
                primary_display_adapter().instance_id
            );
            assert_eq!((id[0], id[1 + count as usize * 2]), (0xcc, 0xcc));
            assert_eq!(SetupDiOpenDeviceInfoW(set, id_ptr, null_mut(), 0, p), TRUE);
            let selected = data;
            assert_eq!(SetupDiSetSelectedDevice(set, p), TRUE);
            assert_eq!(SetupDiSetSelectedDevice(other, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiDeleteDeviceInfo(other, p), FALSE);
            assert_eq!(
                SetupDiGetClassDevsExW(
                    class,
                    null(),
                    null_mut(),
                    DIGCF_PRESENT,
                    set,
                    null(),
                    null_mut()
                ),
                set
            );
            assert_eq!(
                SetupDiGetClassDevsExA(
                    null(),
                    b"PCI\0".as_ptr(),
                    null_mut(),
                    DIGCF_ALLCLASSES,
                    set,
                    null(),
                    null_mut()
                ),
                set
            );
            assert_eq!(SetupDiEnumDeviceInfo(set, 1, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(SetupDiGetSelectedDevice(set, p), TRUE);
            assert_eq!(data, selected);
            assert_eq!(SetupDiSetSelectedDevice(set, null()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiGetSelectedDevice(set, p), TRUE);
            assert_eq!(data, selected);
            assert_eq!(SetupDiDeleteDeviceInfo(set, p), TRUE);
            assert_eq!(SetupDiGetSelectedDevice(set, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DEVICE_SELECTED);
            assert_eq!(
                SetupDiOpenDeviceInfoA(set, b"PCI\\bad\0".as_ptr(), null_mut(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DEVINST_NAME);
            let mut ascii = primary_display_adapter()
                .instance_id
                .to_ascii_lowercase()
                .into_bytes();
            ascii.push(0);
            p.cast::<u32>().write_unaligned(31);
            assert_eq!(
                SetupDiOpenDeviceInfoA(set, ascii.as_ptr(), null_mut(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            p.cast::<u32>().write_unaligned(32);
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, p), TRUE);
            assert_ne!(data, selected);
            assert_eq!(
                SetupDiSetSelectedDevice(set, selected.as_ptr().add(1)),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiDestroyDeviceInfoList(other), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn opening_the_existing_tree_root_does_not_create_an_interface() {
        unsafe {
            let set = SetupDiCreateDeviceInfoList(null(), null_mut());
            let mut data = [0u8; 32];
            let p = data.as_mut_ptr();
            p.cast::<u32>().write_unaligned(32);
            assert_eq!(SetupDiOpenDeviceInfoW(set, null(), null_mut(), 0, p), TRUE);
            assert_eq!(
                p.add(20).cast::<u32>().read_unaligned(),
                cfgmgr::ROOT_DEVINST
            );
            assert_eq!(&data[4..20], &[0; 16]);
            assert_eq!(
                SetupDiOpenDeviceInfoA(set, b"\0".as_ptr(), null_mut(), 0, p),
                TRUE
            );
            assert_eq!(SetupDiEnumDeviceInfo(set, 1, p), FALSE);
            let mut id = [0u8; 200];
            assert_eq!(
                SetupDiGetDeviceInstanceIdA(set, p, id.as_mut_ptr(), 200, null_mut()),
                TRUE
            );
            assert_eq!(crate::strings::from_ansi(id.as_ptr()), cfgmgr::ROOT_ID);
            assert_eq!(
                SetupDiEnumDeviceInterfaces(set, p, GUID_DEVINTERFACE_HID.as_ptr(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            let restricted = SetupDiCreateDeviceInfoList(GUID_HIDCLASS.as_ptr(), null_mut());
            assert_eq!(
                SetupDiOpenDeviceInfoW(restricted, null(), null_mut(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CLASS_MISMATCH);
            assert_eq!(SetupDiDestroyDeviceInfoList(restricted), TRUE);
        }
    }

    #[test]
    fn deleting_an_interface_preserves_its_device_and_invalidates_old_data() {
        unsafe {
            let guid = GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr();
            let set = SetupDiGetClassDevsW(guid, null(), null_mut(), DIGCF_DEVICEINTERFACE);
            let mut dev = [0u8; 32];
            let mut iface = [0u8; 32];
            dev[0] = 32;
            iface[0] = 32;
            let d = dev.as_mut_ptr();
            let i = iface.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), guid, 0, i), TRUE);
            let old = iface;
            let mut need = 0;
            assert_eq!(
                SetupDiGetDeviceInterfaceDetailA(set, i, null_mut(), 0, &mut need, d),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                need as usize,
                primary_display_adapter().interface_path.len() + 5
            );
            assert_eq!(&dev[4..20], &GUID_DEVCLASS_DISPLAY);
            assert_eq!(SetupDiDeleteDeviceInfo(set, i), FALSE);
            assert_eq!(SetupDiDeleteDeviceInterfaceData(set, i), TRUE);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, d, guid, 0, i), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(SetupDiSetSelectedDevice(set, d), TRUE);
            let path = crate::strings::to_wide_z(&primary_display_adapter().interface_path);
            assert_eq!(
                SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), DIODI_NO_ADD, i),
                TRUE
            );
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, i), TRUE);
            assert_ne!(iface, old);
            assert_eq!(SetupDiDeleteDeviceInterfaceData(set, old.as_ptr()), FALSE);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, d, guid, 0, i), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn a_reconnected_hid_reopens_the_live_endpoint_without_reusing_stale_tokens() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        const ID: u64 = 0xd5_1214;
        struct Remove;
        impl Drop for Remove {
            fn drop(&mut self) {
                hid::device_removed(ID);
            }
        }
        hid::tests::install_fake_dualsense(ID);
        let first = Remove;
        let current = || {
            hid::devices()
                .into_iter()
                .find(|d| d.desc.id == ID)
                .unwrap()
        };
        let old = current();
        let path = crate::strings::to_wide_z(&old.path);
        let guid = GUID_DEVINTERFACE_HID.as_ptr();
        unsafe {
            let set = SetupDiCreateDeviceInfoList(GUID_HIDCLASS.as_ptr(), null_mut());
            let mut info = [0u8; 34];
            let p = info.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(32);
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, p), TRUE);
            let stale = info;
            let flags = || p.add(20).cast::<u32>().read_unaligned();
            assert_ne!(flags() & SPINT_ACTIVE, 0);
            drop(first);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), guid, 0, p), TRUE);
            assert_eq!(flags(), SPINT_REMOVED);
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_SUCH_DEVICE_INTERFACE);

            hid::tests::install_fake_dualsense(ID);
            let _second = Remove;
            let active = current();
            assert_eq!(old.path, active.path);
            assert_ne!(old.inst, active.inst);
            assert_eq!(
                SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), DIODI_NO_ADD, p),
                FALSE
            );
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, p), TRUE);
            assert_ne!(flags() & SPINT_ACTIVE, 0);
            assert_ne!(&stale[25..33], &info[25..33]);
            assert_eq!(
                SetupDiDeleteDeviceInterfaceData(set, stale.as_ptr().add(1)),
                FALSE
            );
            assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), guid, 0, p), TRUE);
            assert_eq!(entry(set, p, true).unwrap().dev_inst(), active.inst);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), guid, 1, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, p), TRUE);
            assert_eq!(entry(set, p, false).unwrap().dev_inst(), old.inst);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
