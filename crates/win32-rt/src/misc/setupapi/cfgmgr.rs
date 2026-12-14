//! Local Configuration Manager bindings. The same HID registry and PCI adapter
//! back the SetupDi snapshot and ConfigMgr's live lookups. Driver packages
//! are inspected as guest data only. No remote or driver installation service.
//!
//! Adapted from Wine 12.0-rc2 dlls/cfgmgr32/cfgmgr32.c and
//! dlls/setupapi/devinst.c, with include/cfgmgr32.h and include/devpkey.h.
//! Copyright (C) 2023 Mohamad Al-Jaf, 2025 Vibhav Pant,
//! 2000 Andreas Mohr and 2010 Maarten Lankhorst for CodeWeavers.
//! Class labels from Wine 12.0-rc2 loader/wine.inf.in, Copyright (C) 2004
//! Chris Morgan, Brian Vincent and Alexandre Julliard. LGPL-2.1-or-later.
use super::*;
use crate::strings::to_wide_z;

const CR_SUCCESS: u32 = 0;
const CR_INVALID_POINTER: u32 = 3;
const CR_INVALID_FLAG: u32 = 4;
const CR_INVALID_DEVNODE: u32 = 5;
const CR_NO_SUCH_DEVNODE: u32 = 0x0d;
const CR_FAILURE: u32 = 0x13;
const CR_BUFFER_SMALL: u32 = 0x1a;
const CR_INVALID_DEVICE_ID: u32 = 0x1e;
const CR_INVALID_DATA: u32 = 0x1f;
const CR_NO_SUCH_VALUE: u32 = 0x25;
const CR_NO_SUCH_REGISTRY_KEY: u32 = 0x2e;
const CR_ACCESS_DENIED: u32 = 0x33;
const CR_CALL_NOT_IMPLEMENTED: u32 = 0x34;
const CR_INVALID_PROPERTY: u32 = 0x35;
const CR_NO_SUCH_DEVICE_INTERFACE: u32 = 0x37;

// Reserve a separate ID for the tree root. HID instance numbers start at one.
pub(super) const ROOT_DEVINST: u32 = 0x4450_0000;
pub(super) const ROOT_ID: &str = r"HTREE\ROOT\0";
const CLASSES: [[u8; 16]; 2] = [GUID_HIDCLASS, GUID_DEVCLASS_DISPLAY];
const INTERFACES: [[u8; 16]; 2] = [GUID_DEVINTERFACE_HID, GUID_DEVINTERFACE_DISPLAY_ADAPTER];

pub extern "win64" fn CM_MapCrToWin32Err(cr: u32, default_err: u32) -> u32 {
    match cr {
        CR_SUCCESS => 0,
        2 => 8, // CR_OUT_OF_MEMORY
        CR_INVALID_POINTER => ERROR_INVALID_USER_BUFFER,
        CR_INVALID_FLAG => ERROR_INVALID_FLAGS,
        CR_INVALID_DEVNODE | CR_INVALID_DEVICE_ID | 0x2f | CR_INVALID_PROPERTY | 0x38 => {
            ERROR_INVALID_DATA
        }
        CR_NO_SUCH_DEVNODE | CR_NO_SUCH_VALUE | CR_NO_SUCH_DEVICE_INTERFACE => ERROR_NOT_FOUND,
        0x10 => 183, // ERROR_ALREADY_EXISTS
        CR_BUFFER_SMALL => ERROR_INSUFFICIENT_BUFFER,
        0x1c => ERROR_INVALID_HANDLE,
        0x1d => 1015,        // ERROR_REGISTRY_CORRUPT
        CR_NO_SUCH_REGISTRY_KEY => 2,           // ERROR_FILE_NOT_FOUND
        0x30..=0x32 => 1062, // ERROR_SERVICE_NOT_ACTIVE
        CR_ACCESS_DENIED => 5,           // ERROR_ACCESS_DENIED
        CR_CALL_NOT_IMPLEMENTED => 120,
        _ => default_err,
    }
}

pub extern "win64" fn CM_Get_Version() -> u16 {
    0x0400
}

// HMACHINE is a local connection token. Never treat arbitrary non-null
// handles, including disconnected tokens, as permission to use this machine.
fn machines() -> &'static Mutex<std::collections::HashSet<usize>> {
    static MACHINES: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    MACHINES.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

pub(crate) fn local_machine(machine: HANDLE) -> bool {
    machine.is_null() || machines().lock().unwrap().contains(&(machine as usize))
}

unsafe fn connect<T: Unit>(name: *const T, machine: *mut HANDLE) -> u32 {
    if !accessible(machine as usize, std::mem::size_of::<HANDLE>(), true) {
        return CR_INVALID_POINTER;
    }
    let Ok(name) = devices::optional_input(name) else {
        return CR_INVALID_POINTER;
    };
    if name.is_some_and(|name| !name.is_empty()) {
        return CR_ACCESS_DENIED;
    }
    let token = devices::new_cookie();
    machines().lock().unwrap().insert(token);
    machine.write_unaligned(token as HANDLE);
    CR_SUCCESS
}

pub unsafe extern "win64" fn CM_Connect_MachineA(name: LPCSTR, machine: *mut HANDLE) -> u32 {
    connect(name, machine)
}

pub unsafe extern "win64" fn CM_Connect_MachineW(name: LPCWSTR, machine: *mut HANDLE) -> u32 {
    connect(name, machine)
}

pub extern "win64" fn CM_Disconnect_Machine(machine: HANDLE) -> u32 {
    if machines().lock().unwrap().remove(&(machine as usize)) {
        CR_SUCCESS
    } else {
        CR_INVALID_DATA
    }
}

// The Ex APIs share the exact local path. Never service a remote request by
// returning data for this machine instead.
macro_rules! local_cm {
    ($name:ident, $ex:ident, ($($arg:ident: $ty:ty),*), $body:block) => {
        pub unsafe extern "win64" fn $name($($arg: $ty),*) -> u32 $body

        pub unsafe extern "win64" fn $ex($($arg: $ty,)* machine: *mut c_void) -> u32 {
            if !local_machine(machine) {
                return CR_CALL_NOT_IMPLEMENTED;
            }
            $name($($arg),*)
        }
    };
}

local_cm!(CM_Enumerate_Classes, CM_Enumerate_Classes_Ex,
(index: u32, class: *mut u8, flags: u32), {
    if !accessible(class as usize, 16, true) {
        return CR_INVALID_POINTER;
    }
    let guid = match flags {
        0 => match registry::setup_classes(registry::ClassQuery::All) {
            Ok(classes) => classes.get(index as usize).copied(),
            Err(cr) => return cr,
        },
        1 => INTERFACES.get(index as usize).copied(),
        _ => return CR_INVALID_FLAG,
    };
    let Some(guid) = guid else {
        return CR_NO_SUCH_VALUE;
    };
    class.cast::<[u8; 16]>().write_unaligned(guid);
    CR_SUCCESS
});

// ANSI strings elsewhere in the runtime use UTF-8. Encode data before
// comparing lengths, especially for non-ASCII device descriptions.
pub(super) trait Unit: Copy + Default {
    fn input(text: *const Self) -> Option<String> {
        devices::optional_input(text).ok().flatten()
    }
    fn encode(text: &str) -> Vec<Self>;
}

impl Unit for u8 {
    fn encode(text: &str) -> Vec<Self> {
        text.as_bytes().to_vec()
    }
}

impl Unit for u16 {
    fn encode(text: &str) -> Vec<Self> {
        text.encode_utf16().collect()
    }
}

pub(crate) fn accessible(address: usize, size: usize, write: bool) -> bool {
    size == 0
        || address != 0 && crate::kernel32::memory::inaccessible(address, size, write).is_none()
}

pub(super) unsafe fn copy_units<T: Unit>(out: *mut T, data: &[T]) {
    std::ptr::copy_nonoverlapping(
        data.as_ptr().cast::<u8>(),
        out.cast::<u8>(),
        std::mem::size_of_val(data),
    );
}

unsafe fn copy_cm_text<T: Unit>(out: *mut T, data: &[T]) -> u32 {
    if !accessible(out as usize, std::mem::size_of_val(data), true) {
        return CR_INVALID_POINTER;
    }
    copy_units(out, data);
    CR_SUCCESS
}

unsafe fn class_key<T: Unit>(class: *const u8, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if !accessible(class as usize, 16, false) || !accessible(len as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let capacity = len.read_unaligned();
    if capacity != 0 && out.is_null() {
        return CR_INVALID_POINTER;
    }
    let guid = class.cast::<GUID>().read_unaligned();
    len.write_unaligned(39);
    if capacity < 39 {
        return CR_BUFFER_SMALL;
    }
    let name = format_guid(&guid).to_ascii_lowercase();
    copy_cm_text(out, &T::encode(&format!("{name}\0")))
}

local_cm!(CM_Get_Class_Key_NameA, CM_Get_Class_Key_Name_ExA,
(class: *const u8, out: LPSTR, len: *mut u32, flags: u32), {
    class_key(class, out, len, flags)
});
local_cm!(CM_Get_Class_Key_NameW, CM_Get_Class_Key_Name_ExW,
(class: *const u8, out: LPWSTR, len: *mut u32, flags: u32), {
    class_key(class, out, len, flags)
});

pub(super) fn snapshot(need_hid: bool, need_pci: bool) -> Vec<DevEntry> {
    let mut devices = if need_hid {
        hid::ensure_started();
        hid_entries_with_identity(hid::devices())
    } else {
        Vec::new()
    };
    if need_pci {
        devices.push(DevEntry::Display(primary_display_adapter()));
    }
    devices
}

fn live_nodes() -> Vec<DevEntry> {
    let mut nodes = snapshot(true, true);
    nodes.extend(local::entries(false, false));
    nodes
}

fn device(node: u32) -> Option<DevEntry> {
    match node {
        0 | ROOT_DEVINST => None,
        DISPLAY_DEVINST => Some(DevEntry::Display(primary_display_adapter())),
        0x524f_0001.. => local::by_number(node),
        _ => snapshot(true, false)
            .into_iter()
            .find(|d| d.dev_inst() == node),
    }
}

pub extern "win64" fn CM_Get_Version_Ex(machine: *mut c_void) -> u16 {
    if local_machine(machine) {
        CM_Get_Version()
    } else {
        0
    }
}

pub extern "win64" fn CM_Is_Version_Available(version: u16) -> BOOL {
    (version <= CM_Get_Version()) as BOOL
}

pub extern "win64" fn CM_Is_Version_Available_Ex(version: u16, machine: *mut c_void) -> BOOL {
    (local_machine(machine) && version <= CM_Get_Version()) as BOOL
}

unsafe fn cm_class_name<T: Unit>(class: *const u8, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if !accessible(class as usize, 16, false) || !accessible(len as usize, 4, true)
        || (out.is_null() && len.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(name) = read_guid(class).and_then(|g| registry::class_text(g, CLASS_NAME)) else {
        return CR_NO_SUCH_VALUE;
    };
    let data = T::encode(&format!("{name}\0"));
    let capacity = len.read_unaligned() as usize;
    len.write_unaligned(data.len() as u32);
    if capacity < data.len() {
        return CR_BUFFER_SMALL;
    }
    copy_cm_text(out, &data)
}
local_cm!(CM_Get_Class_NameA, CM_Get_Class_Name_ExA,
    (class: *const u8, out: LPSTR, len: *mut u32, flags: u32), { cm_class_name(class, out, len, flags) });
local_cm!(CM_Get_Class_NameW, CM_Get_Class_Name_ExW,
    (class: *const u8, out: LPWSTR, len: *mut u32, flags: u32), { cm_class_name(class, out, len, flags) });

// Only the tree root and the devices registered with this runtime exist in
// the guest PnP tree. Do not claim intermediate host bus nodes or drivers.
enum Relation {
    Child,
    Parent,
    Sibling,
    Depth,
}

unsafe fn relation(out: *mut u32, node: u32, flags: u32, relation: Relation) -> u32 {
    if !accessible(out as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    out.write_unaligned(0);
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let value = match (node, relation) {
        (0, _) => return CR_INVALID_DEVNODE,
        (ROOT_DEVINST, Relation::Depth) => 0,
        (ROOT_DEVINST, Relation::Child) => match live_nodes().first() {
            Some(child) => child.dev_inst(),
            None => return CR_NO_SUCH_DEVNODE,
        },
        (ROOT_DEVINST, _) => return CR_NO_SUCH_DEVNODE,
        (_, Relation::Sibling) => {
            let nodes = live_nodes();
            let Some(i) = nodes.iter().position(|d| d.dev_inst() == node) else {
                return CR_INVALID_DEVNODE;
            };
            let Some(next) = nodes.get(i + 1) else {
                return CR_NO_SUCH_DEVNODE;
            };
            next.dev_inst()
        }
        (_, relation) => {
            if device(node).is_none() {
                return CR_INVALID_DEVNODE;
            }
            match relation {
                Relation::Parent => ROOT_DEVINST,
                Relation::Depth => 1,
                _ => return CR_NO_SUCH_DEVNODE,
            }
        }
    };
    out.write_unaligned(value);
    CR_SUCCESS
}

local_cm!(CM_Get_Child, CM_Get_Child_Ex,
    (out: *mut u32, node: u32, flags: u32), { relation(out, node, flags, Relation::Child) });
local_cm!(CM_Get_Parent, CM_Get_Parent_Ex,
    (out: *mut u32, node: u32, flags: u32), { relation(out, node, flags, Relation::Parent) });
local_cm!(CM_Get_Sibling, CM_Get_Sibling_Ex,
    (out: *mut u32, node: u32, flags: u32), { relation(out, node, flags, Relation::Sibling) });
local_cm!(CM_Get_Depth, CM_Get_Depth_Ex,
    (out: *mut u32, node: u32, flags: u32), { relation(out, node, flags, Relation::Depth) });

fn node_status(entry: Option<&DevEntry>) -> (u32, u32) {
    const DN_ROOT_ENUMERATED: u32 = 1;
    const DN_STARTED: u32 = 8;
    const DN_HAS_PROBLEM: u32 = 0x400;
    const DN_REMOVABLE: u32 = 0x4000;
    const CM_PROB_PHANTOM: u32 = 0x2d;
    match entry {
        None | Some(DevEntry::Root) => (DN_ROOT_ENUMERATED | DN_STARTED, 0),
        Some(DevEntry::Display(_)) => (DN_STARTED, 0),
        Some(DevEntry::Guest(node, _)) => node.status(),
        Some(DevEntry::Hid { dev, .. }) if dev.connected() => (DN_STARTED | DN_REMOVABLE, 0),
        Some(DevEntry::Hid { .. }) => (DN_HAS_PROBLEM | DN_REMOVABLE, CM_PROB_PHANTOM),
    }
}

local_cm!(CM_Get_DevNode_Status, CM_Get_DevNode_Status_Ex,
(status: *mut u32, problem: *mut u32, node: u32, flags: u32), {
    if !accessible(status as usize, 4, true) || !accessible(problem as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 { return CR_INVALID_FLAG; }
    let entry = device(node);
    if entry.is_none() && node != ROOT_DEVINST { return CR_INVALID_DEVNODE; }
    let (bits, code) = node_status(entry.as_ref());
    status.write_unaligned(bits);
    problem.write_unaligned(code);
    CR_SUCCESS
});

fn device_id(node: u32) -> Option<String> {
    if node == ROOT_DEVINST {
        Some(ROOT_ID.to_owned())
    } else {
        device(node).map(|entry| entry.instance_id())
    }
}

pub(super) fn instance_entry(id: &str) -> Option<DevEntry> {
    if id.eq_ignore_ascii_case(ROOT_ID) {
        return Some(DevEntry::Root);
    }
    let (bus, _) = id.split_once('\\')?;
    if bus.eq_ignore_ascii_case("ROOT") {
        return local::by_id(id);
    }
    snapshot(bus.eq_ignore_ascii_case("HID"), bus.eq_ignore_ascii_case("PCI"))
        .into_iter()
        .find(|entry| entry.instance_id().eq_ignore_ascii_case(id))
}

unsafe fn locate<T: Unit>(out: *mut u32, id: *const T, flags: u32) -> u32 {
    if !accessible(out as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    let Ok(id) = devices::optional_input(id) else {
        return CR_INVALID_POINTER;
    };
    let id = id.unwrap_or_default();
    out.write_unaligned(0);
    // The optional phantom lookup also accepts currently present devices.
    if flags & !1 != 0 {
        return CR_INVALID_FLAG;
    }
    if id.is_empty() || id.eq_ignore_ascii_case(ROOT_ID) {
        out.write_unaligned(ROOT_DEVINST);
        return CR_SUCCESS;
    }
    if !id.contains('\\') {
        return CR_INVALID_DEVICE_ID;
    }
    let Some(entry) = instance_entry(&id) else {
        return CR_NO_SUCH_DEVNODE;
    };
    if flags & 1 == 0 && matches!(&entry, DevEntry::Guest(node, _) if !node.present()) {
        return CR_NO_SUCH_DEVNODE;
    }
    out.write_unaligned(entry.dev_inst());
    CR_SUCCESS
}

local_cm!(CM_Locate_DevNodeA, CM_Locate_DevNode_ExA,
    (out: *mut u32, id: LPCSTR, flags: u32), { locate(out, id, flags) });
local_cm!(CM_Locate_DevNodeW, CM_Locate_DevNode_ExW,
    (out: *mut u32, id: LPCWSTR, flags: u32), { locate(out, id, flags) });

local_cm!(CM_Get_Device_ID_Size, CM_Get_Device_ID_Size_Ex,
(len: *mut u32, node: u32, flags: u32), {
    if !accessible(len as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(id) = device_id(node) else {
        return CR_INVALID_DEVNODE;
    };
    len.write_unaligned(id.encode_utf16().count() as u32);
    CR_SUCCESS
});

unsafe fn get_id<T: Unit>(
    node: u32,
    out: *mut T,
    capacity: u32,
    flags: u32,
    allow_exact: bool,
) -> u32 {
    if out.is_null() || capacity == 0 {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(id) = device_id(node) else {
        return CR_INVALID_DEVNODE;
    };
    let mut units = T::encode(&id.to_ascii_uppercase());
    // ConfigMgr's W version accepts an exact fit without a terminator.
    // The A version requires room for the terminator during conversion.
    if (capacity as usize) < units.len() + usize::from(!allow_exact) {
        return CR_BUFFER_SMALL;
    }
    if capacity as usize > units.len() {
        units.push(T::default());
    }
    copy_cm_text(out, &units)
}

local_cm!(CM_Get_Device_IDA, CM_Get_Device_ID_ExA,
    (node: u32, out: LPSTR, capacity: u32, flags: u32), { get_id(node, out, capacity, flags, false) });
local_cm!(CM_Get_Device_IDW, CM_Get_Device_ID_ExW,
    (node: u32, out: LPWSTR, capacity: u32, flags: u32), { get_id(node, out, capacity, flags, true) });

fn id_list(filter: Option<&str>, flags: u32) -> Result<String, u32> {
    const ENUMERATOR: u32 = 1;
    const SERVICE: u32 = 2;
    const PRESENT: u32 = 0x100;
    const CLASS: u32 = 0x200;
    const DO_NOT_GENERATE: u32 = 0x1000_0040;
    let mut result = String::new();
    let mut service = None;
    let (hid, pci, root) = match flags & !(PRESENT | DO_NOT_GENERATE) {
        0 => (true, true, true),
        ENUMERATOR => {
            let bus = filter.ok_or(CR_INVALID_POINTER)?;
            if bus.is_empty() {
                return Err(CR_NO_SUCH_VALUE);
            }
            (
                bus.eq_ignore_ascii_case("HID"),
                bus.eq_ignore_ascii_case("PCI"),
                bus.eq_ignore_ascii_case("HTREE"),
            )
        }
        CLASS => {
            let name = filter.ok_or(CR_INVALID_POINTER)?;
            if name.len() != 38
                || !name.starts_with('{')
                || !name.ends_with('}')
                || !name.is_ascii()
            {
                return Err(CR_INVALID_DATA);
            }
            let class = crate::misc::ole32::parse_guid_str(name).ok_or(CR_INVALID_DATA)?;
            (
                class == GUID_HIDCLASS,
                class == GUID_DEVCLASS_DISPLAY,
                false,
            )
        }
        SERVICE => {
            let name = filter.ok_or(CR_INVALID_POINTER)?;
            service = (!name.is_empty()).then_some(name);
            (true, true, service.is_none())
        }
        flag => return relations::list(filter, flag),
    };
    if root {
        result.push_str(ROOT_ID);
        result.push('\0');
    }
    let guest = local::entries(false, flags & PRESENT == 0).into_iter().filter(|entry| {
        match flags & !(PRESENT | DO_NOT_GENERATE) {
            ENUMERATOR => filter.is_some_and(|name| {
                entry.instance_id().split('\\').next().is_some_and(|s| s.eq_ignore_ascii_case(name))
            }),
            CLASS => filter.and_then(crate::misc::ole32::parse_guid_str)
                .is_some_and(|guid| guid == *entry.class_guid()),
            _ => true,
        }
    });
    for device in snapshot(hid, pci).into_iter().chain(guest) {
        // Match the guest's published service on actual devnodes only.
        if let Some(name) = service {
            let Some((REG_SZ, data)) = registry_value(&device, 4, true) else {
                continue;
            };
            if !data.strip_suffix(&[0]).is_some_and(|s| s.eq_ignore_ascii_case(name.as_bytes())) {
                continue;
            }
        }
        result.push_str(&device.instance_id());
        result.push('\0');
    }
    result.push('\0');
    Ok(result)
}

fn interface_list(class: [u8; 16], id: Option<&str>, flags: u32) -> Result<String, u32> {
    if flags & !1 != 0 {
        return Err(CR_INVALID_FLAG);
    }
    let id = id.filter(|s| !s.is_empty());
    if id.is_some_and(|s| s.split('\\').count() != 3 || s.split('\\').any(str::is_empty)) {
        return Err(CR_INVALID_DEVNODE);
    }
    let devices = snapshot(
        class == GUID_DEVINTERFACE_HID,
        class == GUID_DEVINTERFACE_DISPLAY_ADAPTER,
    );
    let mut result = String::new();
    for entry in devices.into_iter().chain(local::entries(true, flags & 1 != 0)) {
        if entry.interface_guid() != Some(&class) {
            continue;
        }
        if id.is_none_or(|s| s.eq_ignore_ascii_case(&entry.instance_id())) {
            result.push_str(entry.interface_path().ok_or(CR_NO_SUCH_DEVICE_INTERFACE)?);
            result.push('\0');
        }
    }
    result.push('\0');
    Ok(result)
}

unsafe fn list_size<T: Unit>(
    count: *mut u32,
    filter: *const T,
    flags: u32,
    class: Option<[u8; 16]>,
) -> u32 {
    if !accessible(count as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    let Ok(filter) = devices::optional_input(filter) else {
        return CR_INVALID_POINTER;
    };
    let list = match class {
        Some(guid) => interface_list(guid, filter.as_deref(), flags),
        None => id_list(filter.as_deref(), flags),
    };
    match list {
        Ok(list) => {
            count.write_unaligned(T::encode(&list).len() as u32);
            CR_SUCCESS
        }
        Err(e) => {
            count.write_unaligned(0);
            e
        }
    }
}

unsafe fn list_data<T: Unit>(
    filter: *const T,
    out: *mut T,
    capacity: u32,
    flags: u32,
    class: Option<[u8; 16]>,
) -> u32 {
    if out.is_null() || (capacity == 0 && class.is_none()) {
        return CR_INVALID_POINTER;
    }
    if capacity == 0 {
        return CR_BUFFER_SMALL;
    }
    let Ok(filter) = devices::optional_input(filter) else {
        return CR_INVALID_POINTER;
    };
    let list = match class {
        Some(guid) => interface_list(guid, filter.as_deref(), flags),
        None => id_list(filter.as_deref(), flags),
    };
    let list = match list {
        Ok(s) => T::encode(&s),
        Err(e) => return e,
    };
    let units = if (capacity as usize) < list.len() { 1 } else { list.len() };
    if !accessible(out as usize, units * std::mem::size_of::<T>(), true) {
        return CR_INVALID_POINTER;
    }
    if (capacity as usize) < list.len() {
        out.write_unaligned(T::default());
        return CR_BUFFER_SMALL;
    }
    copy_units(out, &list);
    CR_SUCCESS
}

local_cm!(CM_Get_Device_ID_List_SizeA, CM_Get_Device_ID_List_Size_ExA,
    (count: *mut u32, filter: LPCSTR, flags: u32), { list_size(count, filter, flags, None) });
local_cm!(CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_List_Size_ExW,
    (count: *mut u32, filter: LPCWSTR, flags: u32), { list_size(count, filter, flags, None) });
local_cm!(CM_Get_Device_ID_ListA, CM_Get_Device_ID_List_ExA,
    (filter: LPCSTR, out: LPSTR, capacity: u32, flags: u32), { list_data(filter, out, capacity, flags, None) });
local_cm!(CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_ExW,
    (filter: LPCWSTR, out: LPWSTR, capacity: u32, flags: u32), { list_data(filter, out, capacity, flags, None) });

local_cm!(CM_Get_Device_Interface_List_SizeA, CM_Get_Device_Interface_List_Size_ExA,
(count: *mut u32, class: *const u8, id: LPCSTR, flags: u32), {
    let Some(guid) = read_guid(class) else { return CR_FAILURE; };
    list_size(count, id, flags, Some(guid))
});
local_cm!(CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_List_Size_ExW,
(count: *mut u32, class: *const u8, id: LPCWSTR, flags: u32), {
    let Some(guid) = read_guid(class) else { return CR_FAILURE; };
    list_size(count, id, flags, Some(guid))
});
local_cm!(CM_Get_Device_Interface_ListA, CM_Get_Device_Interface_List_ExA,
(class: *const u8, id: LPCSTR, out: LPSTR, capacity: u32, flags: u32), {
    let Some(guid) = read_guid(class) else { return CR_FAILURE; };
    list_data(id, out, capacity, flags, Some(guid))
});
local_cm!(CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_ExW,
(class: *const u8, id: LPCWSTR, out: LPWSTR, capacity: u32, flags: u32), {
    let Some(guid) = read_guid(class) else { return CR_FAILURE; };
    list_data(id, out, capacity, flags, Some(guid))
});

unsafe fn enumerator<T: Unit>(index: u32, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if out.is_null() || !accessible(len as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    let capacity = len.read_unaligned();
    if capacity == 0 {
        return CR_INVALID_DATA;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    // The buses supported by get_class_devs exist even with no controller attached.
    let mut buses = vec!["HID\0", "HTREE\0", "PCI\0"];
    let guest = local::entries(false, true);
    for (prefix, name) in [(r"ROOT\", "ROOT\0"), (r"SWD\", "SWD\0")] {
        if guest.iter().any(|entry| entry.instance_id().starts_with(prefix)) {
            buses.push(name);
        }
    }
    let Some(&name) = buses.get(index as usize) else { return CR_NO_SUCH_VALUE };
    let data = T::encode(name);
    len.write_unaligned(data.len() as u32);
    if (capacity as usize) < data.len() {
        return CR_BUFFER_SMALL;
    }
    copy_cm_text(out, &data)
}

local_cm!(CM_Enumerate_EnumeratorsA, CM_Enumerate_Enumerators_ExA,
    (index: u32, out: LPSTR, len: *mut u32, flags: u32), { enumerator(index, out, len, flags) });
local_cm!(CM_Enumerate_EnumeratorsW, CM_Enumerate_Enumerators_ExW,
    (index: u32, out: LPWSTR, len: *mut u32, flags: u32), { enumerator(index, out, len, flags) });

// DEVPROPKEY includes a 16-byte GUID followed by the 32-bit PID. Its native
// layout is intentionally separate from the internal tuple below.
type Key = ([u8; 16], u32);
type Value = (u32, Vec<u8>);
const DEVICE: [u8; 16] = crate::com::guid("a45c254e-df1c-4efd-8020-67d146a850e0").to_bytes();
const DEVICE_DRIVER: [u8; 16] = crate::com::guid("a8b865dd-2e3d-4094-ad97-e593a70c75d6").to_bytes();
const GPU_LUID: Key = (
    crate::com::guid("60b193cb-5276-4d0f-96fc-f173abad3ec6").to_bytes(),
    2,
);
const INSTANCE_ID: Key = (
    DEVPKEY_DEVICE_INSTANCEID_FMTID,
    DEVPKEY_DEVICE_INSTANCEID_PID,
);
const CONTAINER_ID: Key = (
    DEVPKEY_DEVICE_CONTAINERID_FMTID,
    DEVPKEY_DEVICE_CONTAINERID_PID,
);
const ENABLED: Key = (
    DEVPKEY_DEVICEINTERFACE_FMTID,
    DEVPKEY_DEVICEINTERFACE_ENABLED_PID,
);
const INTERFACE_CLASS: Key = (
    DEVPKEY_DEVICEINTERFACE_FMTID,
    DEVPKEY_DEVICEINTERFACE_CLASSGUID_PID,
);
const DEVPROP_TYPE_UINT64: u32 = 9;
const RELATIONS: [u8; 16] = crate::com::guid("4340a6c5-93fa-4706-972c-7b648008a5a7").to_bytes();
const PRESENCE: [u8; 16] = crate::com::guid("540b947e-8b40-45bc-a8a2-6a0b894cbda2").to_bytes();
const DEVNODE_STATUS: Key = (RELATIONS, 2);
const PROBLEM_CODE: Key = (RELATIONS, 3);
const PARENT: Key = (RELATIONS, 8);
const CHILDREN: Key = (RELATIONS, 9);
const SIBLINGS: Key = (RELATIONS, 10);
const IS_PRESENT: Key = (PRESENCE, 5);
const HAS_PROBLEM: Key = (PRESENCE, 6);
const DEVPROP_TYPE_UINT32: u32 = 7;
const DEVPROP_TYPE_STRING_LIST: u32 = 0x2012;

unsafe fn read_key(ptr: *const u8) -> Option<Key> {
    if !accessible(ptr as usize, 20, false) {
        return None;
    }
    let fmtid = ptr.cast::<[u8; 16]>().read_unaligned();
    Some((fmtid, ptr.add(16).cast::<u32>().read_unaligned()))
}

fn wide_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

pub(super) fn registry_value(entry: &DevEntry, prop: u32, ansi: bool) -> Option<Value> {
    if let Some(value) = registry::properties::legacy_value(entry, prop, ansi) {
        return Some(value);
    }
    let (kind, strings) = property(entry, prop)?;
    let mut text = strings.join("\0");
    text.push('\0');
    if kind == REG_MULTI_SZ {
        text.push('\0');
    }
    Some((
        kind,
        if ansi {
            text.into_bytes()
        } else {
            wide_bytes(&text)
        },
    ))
}

// Driver ranking and container presentation must see identical IDs in
// the same order as SPDRP_HARDWAREID and SPDRP_COMPATIBLEIDS.
pub(super) fn device_ids(entry: &DevEntry, compatible: bool) -> Vec<String> {
    let prop = if compatible { 2 } else { 1 };
    let Some((REG_MULTI_SZ, bytes)) = registry_value(entry, prop, true) else {
        return Vec::new();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    text.split('\0').filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn node_property(entry: Option<&DevEntry>, key: Key) -> Option<Value> {
    let (status, problem) = node_status(entry);
    match key {
        DEVNODE_STATUS => Some((DEVPROP_TYPE_UINT32, status.to_le_bytes().to_vec())),
        PROBLEM_CODE => Some((DEVPROP_TYPE_UINT32, problem.to_le_bytes().to_vec())),
        IS_PRESENT => Some((
            DEVPROP_TYPE_BOOLEAN,
            vec![if problem == 0x2d { 0 } else { 0xff }],
        )),
        HAS_PROBLEM => Some((
            DEVPROP_TYPE_BOOLEAN,
            vec![if problem != 0 { 0xff } else { 0 }],
        )),
        PARENT if entry.is_some() => {
            Some((DEVPROP_TYPE_STRING, wide_bytes(&format!("{ROOT_ID}\0"))))
        }
        CHILDREN if entry.is_none() => {
            let mut data = String::new();
            for child in live_nodes() {
                data.push_str(&child.instance_id());
                data.push('\0');
            }
            data.push('\0');
            Some((DEVPROP_TYPE_STRING_LIST, wide_bytes(&data)))
        }
        _ => None,
    }
}

fn value(entry: &DevEntry, key: Key, interface: bool) -> Option<Value> {
    builtin_value(entry, key, interface)
        .or_else(|| registry::properties::Target::entry(entry, interface).get(key))
}

fn builtin_value(entry: &DevEntry, key: Key, interface: bool) -> Option<Value> {
    match key {
        INSTANCE_ID => Some((
            DEVPROP_TYPE_STRING,
            wide_bytes(&format!("{}\0", entry.instance_id())),
        )),
        _ if matches!(entry, DevEntry::Root) => node_property(None, key),
        CONTAINER_ID => Some((
            DEVPROP_TYPE_GUID,
            guid_to_bytes(&device_container_guid(entry)?).to_vec(),
        )),
        ENABLED if interface => {
            let enabled = entry.interface_active();
            Some((DEVPROP_TYPE_BOOLEAN, vec![if enabled { 0xff } else { 0 }]))
        }
        INTERFACE_CLASS if interface => Some((DEVPROP_TYPE_GUID, entry.interface_guid()?.to_vec())),
        NAME if interface => registry::properties::Target::entry(entry, true)
            .get((DEVPKEY_DEVICEINTERFACE_FMTID, 2)),
        _ if interface => None,
        NAME => {
            let (_, text) = registry_value(entry, 0x0c, false)
                .or_else(|| registry_value(entry, 0, false))?;
            Some((DEVPROP_TYPE_STRING, text))
        }
        DEVNODE_STATUS | PROBLEM_CODE | IS_PRESENT | HAS_PROBLEM | PARENT => {
            node_property(Some(entry), key)
        }
        SIBLINGS => relations::siblings(entry),
        GPU_LUID if matches!(entry, DevEntry::Display(_)) => {
            let luid = crate::dxgi::adapter::adapter_luid();
            (luid != 0).then(|| (DEVPROP_TYPE_UINT64, luid.to_le_bytes().to_vec()))
        }
        (DEVICE_DRIVER, pid) => registry::properties::driver_value(entry, pid),
        (DEVICE, 10) => Some((DEVPROP_TYPE_GUID, entry.class_guid().to_vec())),
        (DEVICE, 38) => Some((
            DEVPROP_TYPE_GUID,
            guid_to_bytes(&device_container_guid(entry)?).to_vec(),
        )),
        (DEVICE, pid @ 2..=38) => {
            let (kind, data) = registry_value(entry, pid - 2, false)?;
            Some((
                match kind {
                    REG_MULTI_SZ => DEVPROP_TYPE_STRING_LIST,
                    // Microsoft devpkey.h specifies UINT32 for ConfigFlags,
                    // Capabilities and UINumber, including the high bit.
                    registry::REG_DWORD => DEVPROP_TYPE_UINT32,
                    REG_SZ => DEVPROP_TYPE_STRING,
                    _ => return None,
                },
                data,
            ))
        }
        _ => None,
    }
}

const ROOT_KEYS: [Key; 6] = [INSTANCE_ID, DEVNODE_STATUS, PROBLEM_CODE, IS_PRESENT, HAS_PROBLEM, CHILDREN];

fn keys(entry: &DevEntry, interface: bool) -> Vec<Key> {
    let mut keys = builtin_keys(entry, interface);
    registry::properties::Target::entry(entry, interface).extend_keys(&mut keys);
    keys
}

fn builtin_keys(entry: &DevEntry, interface: bool) -> Vec<Key> {
    if matches!(entry, DevEntry::Root) {
        return ROOT_KEYS.to_vec();
    }
    if interface {
        let mut result = vec![ENABLED, INSTANCE_ID, INTERFACE_CLASS];
        if device_container_guid(entry).is_some() {
            result.push(CONTAINER_ID);
        }
        if builtin_value(entry, NAME, true).is_some() {
            result.push(NAME);
        }
        return result;
    }
    (2..=38)
        .map(|pid| (DEVICE, pid))
        .chain((2..=9).map(|pid| (DEVICE_DRIVER, pid)))
        .chain([
            INSTANCE_ID,
            CONTAINER_ID,
            NAME,
            GPU_LUID,
            DEVNODE_STATUS,
            PROBLEM_CODE,
            IS_PRESENT,
            HAS_PROBLEM,
            PARENT,
            SIBLINGS,
        ])
        .filter(|&key| builtin_value(entry, key, false).is_some())
        .collect()
}

unsafe fn write_keys(out: *mut u8, capacity: u32, count: *mut u32, keys: &[Key]) -> u32 {
    if (!count.is_null() && !accessible(count as usize, 4, true))
        || (!out.is_null() && (capacity as usize) >= keys.len()
            && !accessible(out as usize, 20 * keys.len(), true))
    {
        return CR_INVALID_POINTER;
    }
    if !count.is_null() {
        count.write_unaligned(keys.len() as u32);
    }
    if (capacity as usize) < keys.len() || out.is_null() {
        return CR_BUFFER_SMALL;
    }
    for (index, (guid, pid)) in keys.iter().enumerate() {
        let dst = out.add(20 * index);
        dst.cast::<[u8; 16]>().write_unaligned(*guid);
        dst.add(16).cast::<u32>().write_unaligned(*pid);
    }
    CR_SUCCESS
}

unsafe fn write_value(
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
    value: Option<Value>,
) -> u32 {
    if (!ty.is_null() && !accessible(ty as usize, 4, true))
        || (!size.is_null() && !accessible(size as usize, 4, true))
    {
        return CR_INVALID_POINTER;
    }
    let Some((kind, bytes)) = value else {
        if !size.is_null() {
            size.write_unaligned(0);
        }
        return CR_NO_SUCH_VALUE;
    };
    if !out.is_null() && (capacity as usize) >= bytes.len()
        && !accessible(out as usize, bytes.len(), true)
    {
        return CR_INVALID_POINTER;
    }
    if !ty.is_null() {
        ty.write_unaligned(kind);
    }
    if !size.is_null() {
        size.write_unaligned(bytes.len() as u32);
    }
    if out.is_null() || (capacity as usize) < bytes.len() {
        return CR_BUFFER_SMALL;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    CR_SUCCESS
}

unsafe fn cm_property(
    entry: Option<&DevEntry>,
    interface: bool,
    key: *const u8,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(key) = read_key(key) else {
        return CR_FAILURE;
    };
    if ty.is_null() || !accessible(size as usize, 4, true) || (out.is_null() && size.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    let result = if let Some(device) = entry {
        value(device, key, interface)
    } else if key == INSTANCE_ID {
        // The tree root has an identity but no backing device.
        Some((DEVPROP_TYPE_STRING, wide_bytes(&format!("{ROOT_ID}\0"))))
    } else {
        node_property(None, key)
    };
    write_value(ty, out, size.read_unaligned(), size, result)
}

unsafe fn registry_property(
    node: u32,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
    ansi: bool,
) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(entry) = device(node) else {
        return CR_INVALID_DEVNODE;
    };
    if !accessible(size as usize, 4, true) || (out.is_null() && size.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    if !(1..=0x25).contains(&prop) {
        return CR_INVALID_PROPERTY;
    }
    // CM_DRP starts at one, SPDRP starts at zero.
    write_value(
        ty,
        out,
        size.read_unaligned(),
        size,
        registry_value(&entry, prop - 1, ansi),
    )
}

local_cm!(CM_Get_DevNode_Registry_PropertyA, CM_Get_DevNode_Registry_Property_ExA,
(node: u32, prop: u32, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    registry_property(node, prop, ty, out, size, flags, true)
});
local_cm!(CM_Get_DevNode_Registry_PropertyW, CM_Get_DevNode_Registry_Property_ExW,
(node: u32, prop: u32, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    registry_property(node, prop, ty, out, size, flags, false)
});
local_cm!(CM_Get_DevNode_PropertyW, CM_Get_DevNode_Property_ExW,
(node: u32, key: *const u8, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    let entry = device(node);
    if entry.is_none() && node != ROOT_DEVINST { return CR_INVALID_DEVNODE; }
    cm_property(entry.as_ref(), false, key, ty, out, size, flags)
});
local_cm!(CM_Get_DevNode_Property_Keys, CM_Get_DevNode_Property_Keys_Ex,
(node: u32, out: *mut u8, count: *mut u32, flags: u32), {
    if flags != 0 { return CR_INVALID_FLAG; }
    if !accessible(count as usize, 4, true) || (out.is_null() && count.read_unaligned() != 0) { return CR_INVALID_POINTER; }
    let keys = match device(node) {
        Some(entry) => keys(&entry, false),
        None if node == ROOT_DEVINST => ROOT_KEYS.to_vec(),
        None => return CR_INVALID_DEVNODE,
    };
    write_keys(out, count.read_unaligned(), count, &keys)
});

pub(super) fn interface_entry(path: &str) -> Option<DevEntry> {
    let bus = path.split('#').next()?;
    if bus.eq_ignore_ascii_case(r"\\?\root") {
        return local::by_path(path);
    }
    let entries = snapshot(
        bus.eq_ignore_ascii_case(r"\\?\hid"),
        bus.eq_ignore_ascii_case(r"\\?\pci"),
    );
    entries
        .into_iter()
        .find(|d| d.interface_path().is_some_and(|p| path.eq_ignore_ascii_case(p)))
}

local_cm!(CM_Get_Device_Interface_PropertyW, CM_Get_Device_Interface_Property_ExW,
(path: LPCWSTR, key: *const u8, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    let Ok(Some(path)) = devices::optional_input(path) else { return CR_INVALID_POINTER; };
    if !accessible(size as usize, 4, true) { return CR_INVALID_POINTER; }
    let Some(entry) = interface_entry(&path) else {
        size.write_unaligned(0);
        return CR_NO_SUCH_DEVICE_INTERFACE;
    };
    cm_property(Some(&entry), true, key, ty, out, size, flags)
});
local_cm!(CM_Get_Device_Interface_Property_KeysW, CM_Get_Device_Interface_Property_Keys_ExW,
(path: LPCWSTR, out: *mut u8, count: *mut u32, flags: u32), {
    if flags != 0 { return CR_INVALID_FLAG; }
    if !accessible(count as usize, 4, true) || (out.is_null() && count.read_unaligned() != 0) { return CR_INVALID_POINTER; }
    let Ok(Some(path)) = devices::optional_input(path) else { return CR_INVALID_POINTER; };
    let Some(entry) = interface_entry(&path) else {
        count.write_unaligned(0);
        let valid = path.starts_with(r"\\?\") && path.rsplit_once('#').is_some_and(|(_, class)| {
            class.len() == 38 && class.is_ascii() && class.starts_with('{')
                && crate::misc::ole32::parse_guid_str(class).is_some()
        });
        return if valid { CR_NO_SUCH_DEVICE_INTERFACE } else { CR_INVALID_DATA };
    };
    write_keys(out, count.read_unaligned(), count, &keys(&entry, true))
});

// SetupDi uses the retained set snapshot, whereas CM resolves live device IDs.
// Share property data and enumeration to prevent disagreement on types and PIDs.
fn setup_error(error: u32) -> BOOL {
    set_err(error);
    FALSE
}

fn setup_result(cr: u32) -> BOOL {
    set_err(CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER));
    if cr == CR_SUCCESS {
        TRUE
    } else {
        FALSE
    }
}

pub(super) unsafe fn setup_property(
    set: *mut c_void,
    data: *const u8,
    key: *const u8,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
    flags: u32,
    interface: bool,
) -> BOOL {
    if flags != 0 {
        return setup_error(ERROR_INVALID_FLAGS);
    }
    let Some(key) = read_key(key) else {
        return setup_error(ERROR_INVALID_DATA);
    };
    if ty.is_null() || (capacity != 0 && out.is_null()) {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    let entry = match devices::entry(set, data, interface) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    setup_result(write_value(
        ty,
        out,
        capacity,
        size,
        value(&entry, key, interface),
    ))
}

unsafe fn setup_keys(
    set: *mut c_void,
    data: *const u8,
    out: *mut u8,
    capacity: u32,
    count: *mut u32,
    flags: u32,
    interface: bool,
) -> BOOL {
    if flags != 0 {
        return setup_error(ERROR_INVALID_FLAGS);
    }
    if out.is_null() && capacity != 0 {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    let entry = match devices::entry(set, data, interface) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    setup_result(write_keys(out, capacity, count, &keys(&entry, interface)))
}

pub unsafe extern "win64" fn SetupDiGetDevicePropertyKeys(
    set: *mut c_void,
    data: *const u8,
    out: *mut u8,
    capacity: u32,
    count: *mut u32,
    flags: u32,
) -> BOOL {
    setup_keys(set, data, out, capacity, count, flags, false)
}

pub unsafe extern "win64" fn SetupDiGetDeviceInterfacePropertyKeys(
    set: *mut c_void,
    data: *const u8,
    out: *mut u8,
    capacity: u32,
    count: *mut u32,
    flags: u32,
) -> BOOL {
    setup_keys(set, data, out, capacity, count, flags, true)
}

pub unsafe extern "win64" fn SetupDiOpenDeviceInterfaceA(
    set: *mut c_void,
    path: LPCSTR,
    flags: u32,
    data: *mut u8,
) -> BOOL {
    devices::finish(devices::open_interface(set, path, flags, data))
}

fn local_setup(machine: *const c_void, reserved: *mut c_void) -> bool {
    if !reserved.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        false
    } else if !machine.is_null() {
        set_err(50); // ERROR_NOT_SUPPORTED
        false
    } else {
        true
    }
}

pub unsafe extern "win64" fn SetupDiBuildClassInfoList(
    flags: u32,
    out: *mut u8,
    capacity: u32,
    count: *mut u32,
) -> BOOL {
    if flags & !3 != 0 {
        return setup_error(ERROR_INVALID_FLAGS);
    }
    if out.is_null() && capacity != 0 {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    write_class_list(None, flags, out, capacity, count)
}

pub(super) unsafe fn write_class_list(
    name: Option<&str>,
    flags: u32,
    out: *mut u8,
    capacity: u32,
    count: *mut u32,
) -> BOOL {
    let query = name.map_or(registry::ClassQuery::Visible(flags), registry::ClassQuery::ByName);
    let classes = match registry::setup_classes(query) {
        Ok(classes) => classes,
        Err(cr) => return setup_result(cr),
    };
    if (!count.is_null() && !accessible(count as usize, 4, true))
        || !accessible(out as usize, 16 * classes.len().min(capacity as usize), true)
    {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    if !count.is_null() {
        count.write_unaligned(classes.len() as u32);
    }
    for (i, guid) in classes.iter().take(capacity as usize).enumerate() {
        out.add(i * 16).cast::<[u8; 16]>().write_unaligned(*guid);
    }
    if (capacity as usize) < classes.len() {
        return setup_error(ERROR_INSUFFICIENT_BUFFER);
    }
    setup_result(CR_SUCCESS)
}

unsafe fn class_name<T: Unit>(
    class: *const u8,
    out: *mut T,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    let Some(guid) = read_guid(class) else {
        return setup_error(ERROR_INVALID_PARAMETER);
    };
    let Some(name) = registry::class_text(guid, CLASS_NAME) else {
        return setup_error(2); // ERROR_FILE_NOT_FOUND
    };
    devices::finish(devices::write_text(&name, out, capacity, required))
}

pub unsafe extern "win64" fn SetupDiClassNameFromGuidA(
    class: *const u8,
    out: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    class_name(class, out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiClassNameFromGuidW(
    class: *const u8,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    class_name(class, out, capacity, required)
}

macro_rules! local_setup_ex {
    ($name:ident, $local:ident, $machine:ty, ($($arg:ident: $ty:ty),*)) => {
        pub unsafe extern "win64" fn $name(
            $($arg: $ty,)* machine: $machine, reserved: *mut c_void,
        ) -> BOOL {
            if !local_setup(machine.cast(), reserved) { return FALSE; }
            $local($($arg),*)
        }
    };
}

local_setup_ex!(SetupDiClassNameFromGuidExA, SetupDiClassNameFromGuidA, LPCSTR,
    (class: *const u8, out: LPSTR, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiClassNameFromGuidExW, SetupDiClassNameFromGuidW, LPCWSTR,
    (class: *const u8, out: LPWSTR, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiClassGuidsFromNameExA, SetupDiClassGuidsFromNameA, LPCSTR,
    (name: LPCSTR, out: *mut u8, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiClassGuidsFromNameExW, SetupDiClassGuidsFromNameW, LPCWSTR,
    (name: LPCWSTR, out: *mut u8, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiBuildClassInfoListExA, SetupDiBuildClassInfoList, LPCSTR,
    (flags: u32, out: *mut u8, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiBuildClassInfoListExW, SetupDiBuildClassInfoList, LPCWSTR,
    (flags: u32, out: *mut u8, capacity: u32, required: *mut u32));

// The two local setup classes and their unlocalized labels match the
// Class and default values from Wine's loader/wine.inf.in.
const DEVICE_CLASS: [u8; 16] = crate::com::guid("259abffc-50a7-47ce-af08-68c9a7d73366").to_bytes();
const CLASS_NAME: Key = (DEVICE_CLASS, 3);
const CLASS_DESCRIPTION: Key = (DEVICE_CLASS, 2);
const NAME: Key = (crate::com::guid("b725f130-47ef-101a-a5f1-02608c9eebac").to_bytes(), 10);

pub(super) mod local;
pub use local::*;
mod ranges;
pub use ranges::*;
mod callback;
use callback::Callback;
mod relations;
pub(super) mod icons;
pub use icons::*;
pub(crate) mod query;
pub use query::*;
mod notifications;
pub(crate) use notifications::notify_hid_change;
pub use notifications::{CM_Register_Notification, CM_Unregister_Notification};
mod registry;
pub use registry::*;

local_cm!(CM_Get_Class_PropertyW, CM_Get_Class_Property_ExW,
(class: *const u8, key: *const u8, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    if flags > 1 { return CR_INVALID_FLAG; }
    let Some(guid) = read_guid(class) else { return CR_INVALID_POINTER; };
    let Some(key) = read_key(key) else { return CR_FAILURE; };
    if ty.is_null() || !accessible(size as usize, 4, true) || (out.is_null() && size.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    match registry::class_value(guid, key, flags) {
        Ok(value) => write_value(ty, out, size.read_unaligned(), size, Some(value)),
        Err(cr) => { size.write_unaligned(0); cr }
    }
});

local_cm!(CM_Get_Class_Property_Keys, CM_Get_Class_Property_Keys_Ex,
(class: *const u8, out: *mut u8, count: *mut u32, flags: u32), {
    if flags > 1 { return CR_INVALID_FLAG; }
    let Some(guid) = read_guid(class) else { return CR_INVALID_POINTER; };
    if !accessible(count as usize, 4, true) || (out.is_null() && count.read_unaligned() != 0) { return CR_INVALID_POINTER; }
    match registry::class_keys(guid, flags) {
        Ok(keys) if keys.is_empty() => { count.write_unaligned(0); CR_SUCCESS }
        Ok(keys) => write_keys(out, count.read_unaligned(), count, &keys),
        Err(cr) => { count.write_unaligned(0); cr }
    }
});

unsafe fn class_description<T: Unit>(
    class: *const u8,
    out: *mut T,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    let Some(guid) = read_guid(class) else {
        return setup_error(ERROR_INVALID_PARAMETER);
    };
    let Some(description) = registry::class_text(guid, CLASS_DESCRIPTION) else {
        return setup_error(0xe000_0206); // ERROR_INVALID_CLASS
    };
    devices::finish(devices::write_text(&description, out, capacity, required))
}

pub unsafe extern "win64" fn SetupDiGetClassDescriptionA(
    class: *const u8,
    out: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    class_description(class, out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiGetClassDescriptionW(
    class: *const u8,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    class_description(class, out, capacity, required)
}

local_setup_ex!(SetupDiGetClassDescriptionExA, SetupDiGetClassDescriptionA, LPCSTR,
    (class: *const u8, out: LPSTR, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiGetClassDescriptionExW, SetupDiGetClassDescriptionW, LPCWSTR,
    (class: *const u8, out: LPWSTR, capacity: u32, required: *mut u32));

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn local_machine_connections_are_independent_and_revocable() {
        unsafe {
            let mut bytes = [0xccu8; 10];
            let output = bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(CM_Connect_MachineW(null(), null_mut()), CR_INVALID_POINTER);
            assert_eq!(CM_Connect_MachineA(b"server\0".as_ptr(), output), CR_ACCESS_DENIED);
            assert_eq!(bytes, [0xcc; 10]);
            assert_eq!(CM_Connect_MachineW(null(), output), CR_SUCCESS);
            let machine = output.read_unaligned();
            assert!(!machine.is_null());
            assert_eq!(CM_Connect_MachineA(b"\0".as_ptr(), output), CR_SUCCESS);
            let other = output.read_unaligned();
            assert_ne!(machine, other);
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            let mut guid = [0u8; 16];
            assert_eq!(CM_Enumerate_Classes_Ex(1, guid.as_mut_ptr(), 0, machine), CR_SUCCESS);
            assert_eq!(guid, GUID_DEVCLASS_DISPLAY);
            assert_eq!(CM_Get_Version_Ex(machine), CM_Get_Version());
            assert_eq!(CM_Disconnect_Machine(machine), CR_SUCCESS);
            assert_eq!(CM_Get_Version_Ex(machine), 0);
            assert_eq!(CM_Enumerate_Classes_Ex(1, guid.as_mut_ptr(), 0, machine), CR_CALL_NOT_IMPLEMENTED);
            assert_eq!(CM_Disconnect_Machine(machine), CR_INVALID_DATA);
            assert_eq!(CM_Is_Version_Available_Ex(CM_Get_Version(), other), TRUE);
            assert_eq!(CM_Disconnect_Machine(other), CR_SUCCESS);
        }
    }

    #[test]
    fn setup_description_counts_characters_and_cm_class_properties_count_bytes() {
        unsafe {
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            let mut buf = [0xccu8; 100];
            let mut keys = [0xccu8; 282];
            let p = buf.as_mut_ptr().add(1);
            let first = keys.as_mut_ptr().add(1);
            let mut size = 0;
            assert_eq!(SetupDiGetClassDescriptionA(class, null_mut(), 0, &mut size), FALSE);
            assert_eq!((crate::teb::last_error(), size), (ERROR_INSUFFICIENT_BUFFER, 17));
            assert_eq!(SetupDiGetClassDescriptionExW(class, p.cast(), 16, &mut size, null(), null_mut()), FALSE);
            assert_eq!(buf, [0xcc; 100]);
            assert_eq!(SetupDiGetClassDescriptionW(class, p.cast(), size, null_mut()), TRUE);
            assert_eq!(crate::strings::from_wide(p.cast()), "Display adapters");
            assert_eq!((buf[0], buf[35]), (0xcc, 0xcc));
            let desc = buf[1..35].to_vec();
            assert_eq!(SetupDiGetClassDescriptionExA(GUID_HIDCLASS.as_ptr(), p, 99, &mut size, null(), null_mut()), TRUE);
            assert_eq!(crate::strings::from_ansi(p), "Human Interface Devices");
            assert_eq!(size, 24);
            assert_eq!(SetupDiGetClassDescriptionA([0x99; 16].as_ptr(), p, 99, &mut size), FALSE);
            assert_eq!((crate::teb::last_error(), size), (0xe000_0206, 24));
            let mut count = 0;
            assert_eq!(CM_Get_Class_Property_Keys(class, null_mut(), &mut count, 0), CR_BUFFER_SMALL);
            assert!((4..=14).contains(&count));
            assert_eq!(CM_Get_Class_Property_Keys_Ex(class, first, &mut count, 0, null_mut()), CR_SUCCESS);
            assert_eq!((keys[0], keys[1 + count as usize * 20]), (0xcc, 0xcc));
            assert_eq!(read_key(first), Some(CLASS_NAME));
            assert_eq!(read_key(first.add(20)), Some(CLASS_DESCRIPTION));
            assert_eq!(read_key(first.add(40)), Some(NAME));
            let mut ty = 0;
            for i in 0..3 {
                let key = first.add(i * 20);
                size = 0;
                assert_eq!(CM_Get_Class_PropertyW(class, key, &mut ty, null_mut(), &mut size, 0), CR_BUFFER_SMALL);
                assert_eq!(ty, DEVPROP_TYPE_STRING);
                assert_eq!(size, if i == 0 { 16 } else { 34 });
                assert_eq!(CM_Get_Class_Property_ExW(class, key, &mut ty, p, &mut size, 0, null_mut()), CR_SUCCESS);
                if i == 0 {
                    assert_eq!(crate::strings::from_wide(p.cast()), "Display");
                } else {
                    assert_eq!(&buf[1..35], desc.as_slice());
                }
            }
            assert_eq!(CM_Get_Class_PropertyW(class, null(), &mut ty, p, &mut size, 0), CR_FAILURE);
            assert_eq!(CM_Get_Class_PropertyW([0x99; 16].as_ptr(), first, &mut ty, p, &mut size, 0), CR_NO_SUCH_REGISTRY_KEY);
            assert_eq!(size, 0);
            assert_eq!(crate::lookup("cfgmgr32.dll", "CM_Get_Class_PropertyW"), Some(CM_Get_Class_PropertyW as *const ()));
        }
    }

    #[test]
    fn configmgr_tree_and_property_status_share_the_live_nodes() {
        let mut bytes = [0xccu8; 64];
        unsafe {
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let problem = bytes.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(CM_Get_Depth(out, ROOT_DEVINST, 0), CR_SUCCESS);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(CM_Get_Parent(out, DISPLAY_DEVINST, 0), CR_SUCCESS);
            assert_eq!(out.read_unaligned(), ROOT_DEVINST);
            assert_eq!(CM_Get_Child(out, DISPLAY_DEVINST, 0), CR_NO_SUCH_DEVNODE);
            assert_eq!(CM_Get_Parent(out, ROOT_DEVINST, 0), CR_NO_SUCH_DEVNODE);
            assert_eq!(CM_Get_Child(out, ROOT_DEVINST, 0), CR_SUCCESS);
            let mut node = out.read_unaligned();
            while node != DISPLAY_DEVINST {
                assert_eq!(CM_Get_Sibling(out, node, 0), CR_SUCCESS);
                node = out.read_unaligned();
            }
            assert_eq!(CM_Get_Sibling(out, node, 0), CR_NO_SUCH_DEVNODE);
            assert_eq!(CM_Get_Depth_Ex(out, node, 0, null_mut()), CR_SUCCESS);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(CM_Get_DevNode_Status(out, problem, node, 0), CR_SUCCESS);
            let status = out.read_unaligned();
            assert_eq!(status & 8, 8);
            assert_eq!(problem.read_unaligned(), 0);
            let key = bytes.as_mut_ptr().add(9);
            key.cast::<[u8; 16]>().write_unaligned(RELATIONS);
            key.add(16).cast::<u32>().write_unaligned(2);
            let mut len = 4;
            assert_eq!(
                CM_Get_DevNode_PropertyW(node, key, problem, out.cast(), &mut len, 0),
                CR_SUCCESS
            );
            assert_eq!(
                (out.read_unaligned(), problem.read_unaligned()),
                (status, DEVPROP_TYPE_UINT32)
            );
            key.add(16).cast::<u32>().write_unaligned(8);
            let mut parent = [0u16; 32];
            len = 64;
            assert_eq!(
                CM_Get_DevNode_PropertyW(
                    node,
                    key,
                    problem,
                    parent.as_mut_ptr().cast(),
                    &mut len,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(parent.as_ptr()), ROOT_ID);
            assert_eq!(
                CM_Get_DevNode_Status(out, problem, 0, 0),
                CR_INVALID_DEVNODE
            );
            assert_eq!(CM_Get_Depth(out, node, 1), CR_INVALID_FLAG);
            assert_eq!(
                CM_Get_Depth_Ex(out, node, 0, 1usize as *mut c_void),
                CR_CALL_NOT_IMPLEMENTED
            );
            len = 0;
            assert_eq!(
                CM_Get_Class_NameW(GUID_DEVCLASS_DISPLAY.as_ptr(), null_mut(), &mut len, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(len, 8);
            assert_eq!(
                CM_Get_Class_NameW(
                    GUID_DEVCLASS_DISPLAY.as_ptr(),
                    parent.as_mut_ptr(),
                    &mut len,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(parent.as_ptr()), "Display");
            assert_eq!(CM_Is_Version_Available(CM_Get_Version()), TRUE);
            assert_eq!(CM_Is_Version_Available(CM_Get_Version() + 1), FALSE);
        }
    }

    #[test]
    fn configmgr_id_lists_and_setupdi_agree_on_unaligned_buffers() {
        unsafe {
            let filter = to_wide_z(DISPLAY_CLASS_GUID_STR);
            let mut size = [0x55u8; 6];
            let len = size.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                CM_Get_Device_ID_List_SizeW(len, filter.as_ptr(), 0x300),
                CR_SUCCESS
            );
            let n = len.read_unaligned();
            let mut storage = vec![0xcc; n as usize * 2 + 2];
            let ids = storage.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                CM_Get_Device_ID_ListW(filter.as_ptr(), ids, n - 1, 0x300),
                CR_BUFFER_SMALL
            );
            assert_eq!(
                CM_Get_Device_ID_ListW(filter.as_ptr(), ids, n, 0x300),
                CR_SUCCESS
            );
            assert_eq!(
                crate::strings::from_wide(ids),
                primary_display_adapter().instance_id
            );
            assert_eq!(ids.add(n as usize - 1).read_unaligned(), 0);
            assert_eq!(ids.add(n as usize - 2).read_unaligned(), 0);
            assert_eq!(
                (size[0], size[5], storage[0], *storage.last().unwrap()),
                (0x55, 0x55, 0xcc, 0xcc)
            );
            let mut node = 0;
            assert_eq!(CM_Locate_DevNodeW(&mut node, ids, 0), CR_SUCCESS);
            let set = SetupDiGetClassDevsW(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
            let mut info = [0u8; 32];
            info[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, info.as_mut_ptr()), TRUE);
            assert_eq!(node, info.as_ptr().add(20).cast::<u32>().read_unaligned());
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(
                CM_Get_Device_ID_Size_Ex(len, node, 0, null_mut()),
                CR_SUCCESS
            );
            let exact = len.read_unaligned();
            assert_eq!(exact + 2, n);
            ids.add(exact as usize).write_unaligned(0xaaaa);
            assert_eq!(CM_Get_Device_IDW(node, ids, exact, 0), CR_SUCCESS);
            assert_eq!(ids.add(exact as usize).read_unaligned(), 0xaaaa);
            let mut ansi = vec![0x55u8; exact as usize + 1];
            assert_eq!(
                CM_Get_Device_IDA(node, ansi.as_mut_ptr(), exact, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(
                CM_Get_Device_IDA(node, ansi.as_mut_ptr(), exact + 1, 0),
                CR_SUCCESS
            );
            assert_eq!(CM_Locate_DevNodeA(&mut node, ansi.as_ptr(), 0), CR_SUCCESS);
            assert_eq!(node, DISPLAY_DEVINST);
        }
    }

    #[test]
    fn invalid_id_size_outputs_are_rejected_before_missing_interface_updates() {
        use std::ptr::dangling_mut;
        unsafe {
            assert_eq!(
                CM_Get_Device_ID_Size(dangling_mut(), DISPLAY_DEVINST, 0),
                CR_INVALID_POINTER
            );
            let missing = to_wide_z("missing");
            let mut ty = 0xcc;
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(
                    missing.as_ptr(), null(), &mut ty, null_mut(), dangling_mut(), 0
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(ty, 0xcc);
            let malformed = to_wide_z(r"\\?\pci#missing#{5b45201d-f2f2-4f3b-aé2-30ff1f953599}");
            let mut count = 0;
            assert_eq!(
                CM_Get_Device_Interface_Property_KeysW(malformed.as_ptr(), null_mut(), &mut count, 0),
                CR_INVALID_DATA
            );
            assert_eq!(count, 0);
        }
    }

    #[test]
    fn configmgr_filters_and_invalid_nodes_fail_without_aliasing_the_first_controller() {
        unsafe {
            let mut len = 42;
            assert_eq!(
                CM_Get_Device_ID_List_SizeA(&mut len, null(), 1),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Get_Device_ID_List_SizeA(&mut len, b"invalid\0".as_ptr(), 0x200),
                CR_INVALID_DATA
            );
            assert_eq!(
                CM_Get_Device_ID_List_SizeA(&mut len, b"invalid\0".as_ptr(), 1),
                CR_SUCCESS
            );
            assert_eq!(len, 1);
            let mut buf = [0xcc; 2];
            assert_eq!(
                CM_Get_Device_ID_ListA(b"invalid\0".as_ptr(), buf.as_mut_ptr(), 1, 1),
                CR_SUCCESS
            );
            assert_eq!(buf, [0, 0xcc]);
            assert_eq!(
                CM_Get_Device_ID_List_SizeW(&mut len, null(), 0x8000),
                CR_INVALID_FLAG
            );
            assert_eq!(CM_Get_Device_ID_Size(&mut len, 0, 0), CR_INVALID_DEVNODE);
            let mut node = 1;
            assert_eq!(
                CM_Locate_DevNodeA(&mut node, b"INVALID\0".as_ptr(), 0),
                CR_INVALID_DEVICE_ID
            );
            assert_eq!(node, 0);
            assert_eq!(
                CM_Locate_DevNodeA(&mut node, b"NO\\NOT\\HERE\0".as_ptr(), 0),
                CR_NO_SUCH_DEVNODE
            );
            assert_eq!(CM_Locate_DevNodeW(&mut node, null(), 0), CR_SUCCESS);
            assert_eq!(node, ROOT_DEVINST);
            assert_eq!(
                CM_Get_Device_ID_Size_Ex(&mut len, node, 0, 1usize as *mut c_void),
                CR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(CM_MapCrToWin32Err(CR_NO_SUCH_DEVNODE, 42), ERROR_NOT_FOUND);
            assert_eq!(CM_MapCrToWin32Err(0xffff, 42), 42);
        }
    }

    #[test]
    fn device_interface_properties_round_trip_real_key_identifiers() {
        unsafe {
            let class = GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr();
            let mut size = 0;
            assert_eq!(
                CM_Get_Device_Interface_List_SizeW(&mut size, class, null(), 0),
                CR_SUCCESS
            );
            let mut iface = vec![0; size as usize];
            assert_eq!(
                CM_Get_Device_Interface_ListW(class, null(), iface.as_mut_ptr(), size, 0),
                CR_SUCCESS
            );
            assert_eq!(
                crate::strings::from_wide(iface.as_ptr()),
                primary_display_adapter().interface_path
            );
            let mut count = 0;
            assert_eq!(
                CM_Get_Device_Interface_Property_KeysW(iface.as_ptr(), null_mut(), &mut count, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(count, 4);
            let mut key_bytes = [0xccu8; 82];
            let keys = key_bytes.as_mut_ptr().add(1);
            assert_eq!(
                CM_Get_Device_Interface_Property_KeysW(iface.as_ptr(), keys, &mut count, 0),
                CR_SUCCESS
            );
            // Independent SDK literals guard against stale PID constants.
            assert_eq!(read_key(keys), Some((DEVPKEY_DEVICEINTERFACE_FMTID, 3)));
            assert_eq!(
                read_key(keys.add(40)),
                Some((DEVPKEY_DEVICEINTERFACE_FMTID, 4))
            );
            let mut ty = 0;
            let mut data = [0xccu8; 32];
            size = data.len() as u32;
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(
                    iface.as_ptr(),
                    keys,
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut size,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!((ty, size, data[0], data[1]), (17, 1, 0xff, 0xcc));
            size = 0;
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(
                    iface.as_ptr(),
                    keys.add(40),
                    &mut ty,
                    null_mut(),
                    &mut size,
                    0
                ),
                CR_BUFFER_SMALL
            );
            assert_eq!((ty, size), (13, 16));
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(
                    iface.as_ptr(),
                    keys.add(40),
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut size,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!(&data[..16], &GUID_DEVINTERFACE_DISPLAY_ADAPTER);
            assert_eq!((key_bytes[0], key_bytes[81]), (0xcc, 0xcc));
            let invalid = to_wide_z("missing");
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(
                    invalid.as_ptr(),
                    keys,
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut size,
                    0
                ),
                CR_NO_SUCH_DEVICE_INTERFACE
            );
            assert_eq!(size, 0);
        }
    }

    #[test]
    fn class_names_and_registry_data_distinguish_byte_and_character_counts() {
        unsafe {
            let mut buf = [0xccu8; 90];
            let data = buf.as_mut_ptr().add(1);
            let mut len = 0;
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            assert_eq!(
                CM_Get_Class_Key_NameW(class, null_mut(), &mut len, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(len, 39);
            assert_eq!(
                CM_Get_Class_Key_NameW(class, data.cast(), &mut len, 0),
                CR_SUCCESS
            );
            assert_eq!(
                crate::strings::from_wide(data.cast()),
                DISPLAY_CLASS_GUID_STR
            );
            let mut ty = 0;
            len = 0;
            assert_eq!(
                CM_Get_DevNode_Registry_PropertyW(
                    DISPLAY_DEVINST,
                    9,
                    &mut ty,
                    null_mut(),
                    &mut len,
                    0
                ),
                CR_BUFFER_SMALL
            );
            assert_eq!((len, ty), (78, REG_SZ));
            assert_eq!(
                CM_Get_DevNode_Registry_PropertyW(DISPLAY_DEVINST, 9, &mut ty, data, &mut len, 0),
                CR_SUCCESS
            );
            assert_eq!(
                crate::strings::from_wide(data.cast()),
                DISPLAY_CLASS_GUID_STR
            );
            assert_eq!((buf[0], buf[79]), (0xcc, 0xcc));
            assert_eq!(
                SetupDiClassNameFromGuidW(class, data.cast(), 7, &mut len),
                FALSE
            );
            assert_eq!(len, 8);
            assert_eq!(
                SetupDiClassNameFromGuidW(class, data.cast(), len, &mut len),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(data.cast()), "Display");
            assert_eq!(SetupDiBuildClassInfoList(0, data, 1, &mut len), FALSE);
            assert_eq!(len, 2);
            assert_eq!(SetupDiBuildClassInfoList(0, data, 2, &mut len), TRUE);
            assert_eq!(&buf[17..33], &GUID_DEVCLASS_DISPLAY);
        }
    }
}
