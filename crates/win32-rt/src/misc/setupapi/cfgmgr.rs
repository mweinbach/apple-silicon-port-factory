//! Local Configuration Manager bindings. The same HID registry and PCI adapter
//! back the SetupDi snapshot and ConfigMgr's live lookups. We have no offline
//! driver store, remote machines or synthetic driver installation service.
//!
//! Adapted from Wine 12.0-rc2 dlls/cfgmgr32/cfgmgr32.c and
//! dlls/setupapi/devinst.c, with include/cfgmgr32.h and include/devpkey.h.
//! Copyright (C) 2023 Mohamad Al-Jaf, 2025 Vibhav Pant,
//! 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.
use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt, to_wide_z};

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
const CR_CALL_NOT_IMPLEMENTED: u32 = 0x34;
const CR_INVALID_PROPERTY: u32 = 0x35;
const CR_NO_SUCH_DEVICE_INTERFACE: u32 = 0x37;

// Reserve a separate ID for the tree root. HID instance numbers start at one.
const ROOT_DEVINST: u32 = 0x4450_0000;
const ROOT_ID: &str = r"HTREE\ROOT\0";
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
        0x2e => 2,           // ERROR_FILE_NOT_FOUND
        0x30..=0x32 => 1062, // ERROR_SERVICE_NOT_ACTIVE
        0x33 => 5,           // ERROR_ACCESS_DENIED
        CR_CALL_NOT_IMPLEMENTED => 120,
        _ => default_err,
    }
}

pub extern "win64" fn CM_Get_Version() -> u16 {
    0x0400
}

// The Ex APIs share the exact local path. Never service a remote request by
// returning data for this machine instead.
macro_rules! local_cm {
    ($name:ident, $ex:ident, ($($arg:ident: $ty:ty),*), $body:block) => {
        pub unsafe extern "win64" fn $name($($arg: $ty),*) -> u32 $body

        pub unsafe extern "win64" fn $ex($($arg: $ty,)* machine: *mut c_void) -> u32 {
            if !machine.is_null() {
                return CR_CALL_NOT_IMPLEMENTED;
            }
            $name($($arg),*)
        }
    };
}

local_cm!(CM_Enumerate_Classes, CM_Enumerate_Classes_Ex,
(index: u32, class: *mut u8, flags: u32), {
    if class.is_null() {
        return CR_INVALID_POINTER;
    }
    let classes = match flags {
        0 => &CLASSES,
        1 => &INTERFACES,
        _ => return CR_INVALID_FLAG,
    };
    let Some(guid) = classes.get(index as usize) else {
        return CR_NO_SUCH_VALUE;
    };
    class.cast::<[u8; 16]>().write_unaligned(*guid);
    CR_SUCCESS
});

// ANSI strings elsewhere in the runtime use UTF-8. Encode data before
// comparing lengths, especially for non-ASCII device descriptions.
pub(super) trait Unit: Copy + Default {
    unsafe fn input(p: *const Self) -> Option<String>;
    fn encode(text: &str) -> Vec<Self>;
}

impl Unit for u8 {
    unsafe fn input(p: LPCSTR) -> Option<String> {
        from_ansi_opt(p)
    }
    fn encode(text: &str) -> Vec<Self> {
        text.as_bytes().to_vec()
    }
}

impl Unit for u16 {
    unsafe fn input(p: LPCWSTR) -> Option<String> {
        from_wide_opt(p)
    }
    fn encode(text: &str) -> Vec<Self> {
        text.encode_utf16().collect()
    }
}

pub(super) unsafe fn copy_units<T: Unit>(out: *mut T, data: &[T]) {
    std::ptr::copy_nonoverlapping(
        data.as_ptr().cast::<u8>(),
        out.cast::<u8>(),
        std::mem::size_of_val(data),
    );
}

unsafe fn class_key<T: Unit>(class: *const u8, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if class.is_null() || len.is_null() {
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
    copy_units(out, &T::encode(&format!("{name}\0")));
    CR_SUCCESS
}

local_cm!(CM_Get_Class_Key_NameA, CM_Get_Class_Key_Name_ExA,
(class: *const u8, out: LPSTR, len: *mut u32, flags: u32), {
    class_key(class, out, len, flags)
});
local_cm!(CM_Get_Class_Key_NameW, CM_Get_Class_Key_Name_ExW,
(class: *const u8, out: LPWSTR, len: *mut u32, flags: u32), {
    class_key(class, out, len, flags)
});

fn snapshot(need_hid: bool, need_pci: bool) -> Vec<DevEntry> {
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

fn device(node: u32) -> Option<DevEntry> {
    match node {
        0 | ROOT_DEVINST => None,
        DISPLAY_DEVINST => Some(DevEntry::Display(primary_display_adapter())),
        _ => snapshot(true, false)
            .into_iter()
            .find(|d| d.dev_inst() == node),
    }
}

pub extern "win64" fn CM_Get_Version_Ex(machine: *mut c_void) -> u16 {
    if machine.is_null() {
        CM_Get_Version()
    } else {
        0
    }
}

pub extern "win64" fn CM_Is_Version_Available(version: u16) -> BOOL {
    (version <= CM_Get_Version()) as BOOL
}

pub extern "win64" fn CM_Is_Version_Available_Ex(version: u16, machine: *mut c_void) -> BOOL {
    (machine.is_null() && version <= CM_Get_Version()) as BOOL
}

unsafe fn cm_class_name<T: Unit>(class: *const u8, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if class.is_null() || len.is_null() || (out.is_null() && len.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let text = match read_guid(class) {
        Some(GUID_HIDCLASS) => "HIDClass\0",
        Some(GUID_DEVCLASS_DISPLAY) => "Display\0",
        _ => return CR_NO_SUCH_VALUE,
    };
    let data = T::encode(text);
    let capacity = len.read_unaligned() as usize;
    len.write_unaligned(data.len() as u32);
    if capacity < data.len() {
        return CR_BUFFER_SMALL;
    }
    copy_units(out, &data);
    CR_SUCCESS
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
    if out.is_null() {
        return CR_INVALID_POINTER;
    }
    out.write_unaligned(0);
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let value = match (node, relation) {
        (0, _) => return CR_INVALID_DEVNODE,
        (ROOT_DEVINST, Relation::Depth) => 0,
        (ROOT_DEVINST, Relation::Child) => match snapshot(true, true).first() {
            Some(child) => child.dev_inst(),
            None => return CR_NO_SUCH_DEVNODE,
        },
        (ROOT_DEVINST, _) => return CR_NO_SUCH_DEVNODE,
        (_, Relation::Sibling) => {
            let nodes = snapshot(true, true);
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
        None => (DN_ROOT_ENUMERATED | DN_STARTED, 0),
        Some(DevEntry::Display(_)) => (DN_STARTED, 0),
        Some(DevEntry::Hid { dev, .. }) if dev.connected() => (DN_STARTED | DN_REMOVABLE, 0),
        Some(DevEntry::Hid { .. }) => (DN_HAS_PROBLEM | DN_REMOVABLE, CM_PROB_PHANTOM),
    }
}

local_cm!(CM_Get_DevNode_Status, CM_Get_DevNode_Status_Ex,
(status: *mut u32, problem: *mut u32, node: u32, flags: u32), {
    if status.is_null() || problem.is_null() { return CR_INVALID_POINTER; }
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

unsafe fn locate<T: Unit>(out: *mut u32, id: *const T, flags: u32) -> u32 {
    if out.is_null() {
        return CR_INVALID_POINTER;
    }
    let id = T::input(id).unwrap_or_default();
    out.write_unaligned(0);
    // The optional phantom lookup also accepts currently present devices.
    if flags & !1 != 0 {
        return CR_INVALID_FLAG;
    }
    if id.is_empty() || id.eq_ignore_ascii_case(ROOT_ID) {
        out.write_unaligned(ROOT_DEVINST);
        return CR_SUCCESS;
    }
    let Some((bus, _)) = id.split_once('\\') else {
        return CR_INVALID_DEVICE_ID;
    };
    let devices = snapshot(
        bus.eq_ignore_ascii_case("HID"),
        bus.eq_ignore_ascii_case("PCI"),
    );
    let Some(entry) = devices
        .iter()
        .find(|d| d.instance_id().eq_ignore_ascii_case(&id))
    else {
        return CR_NO_SUCH_DEVNODE;
    };
    out.write_unaligned(entry.dev_inst());
    CR_SUCCESS
}

local_cm!(CM_Locate_DevNodeA, CM_Locate_DevNode_ExA,
    (out: *mut u32, id: LPCSTR, flags: u32), { locate(out, id, flags) });
local_cm!(CM_Locate_DevNodeW, CM_Locate_DevNode_ExW,
    (out: *mut u32, id: LPCWSTR, flags: u32), { locate(out, id, flags) });

local_cm!(CM_Get_Device_ID_Size, CM_Get_Device_ID_Size_Ex,
(len: *mut u32, node: u32, flags: u32), {
    if len.is_null() {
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
    copy_units(out, &units);
    CR_SUCCESS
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
            // None of the local device nodes registers an SCM service.
            let empty = filter.ok_or(CR_INVALID_POINTER)?.is_empty();
            (empty, empty, empty)
        }
        4 | 8 | 16 | 32 | 128 => return Err(CR_CALL_NOT_IMPLEMENTED), // relation filters
        _ => return Err(CR_INVALID_FLAG),
    };
    if root {
        result.push_str(ROOT_ID);
        result.push('\0');
    }
    for device in snapshot(hid, pci) {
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
    for entry in devices {
        if id.is_none_or(|s| s.eq_ignore_ascii_case(&entry.instance_id())) {
            result.push_str(entry.interface_path());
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
    if count.is_null() {
        return CR_INVALID_POINTER;
    }
    let filter = T::input(filter);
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
    let filter = T::input(filter);
    let list = match class {
        Some(guid) => interface_list(guid, filter.as_deref(), flags),
        None => id_list(filter.as_deref(), flags),
    };
    let list = match list {
        Ok(s) => T::encode(&s),
        Err(e) => return e,
    };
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
    if class.is_null() { return CR_FAILURE; }
    list_size(count, id, flags, read_guid(class))
});
local_cm!(CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_List_Size_ExW,
(count: *mut u32, class: *const u8, id: LPCWSTR, flags: u32), {
    if class.is_null() { return CR_FAILURE; }
    list_size(count, id, flags, read_guid(class))
});
local_cm!(CM_Get_Device_Interface_ListA, CM_Get_Device_Interface_List_ExA,
(class: *const u8, id: LPCSTR, out: LPSTR, capacity: u32, flags: u32), {
    if class.is_null() { return CR_FAILURE; }
    list_data(id, out, capacity, flags, read_guid(class))
});
local_cm!(CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_ExW,
(class: *const u8, id: LPCWSTR, out: LPWSTR, capacity: u32, flags: u32), {
    if class.is_null() { return CR_FAILURE; }
    list_data(id, out, capacity, flags, read_guid(class))
});

unsafe fn enumerator<T: Unit>(index: u32, out: *mut T, len: *mut u32, flags: u32) -> u32 {
    if out.is_null() || len.is_null() {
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
    let Some(name) = ["HID\0", "HTREE\0", "PCI\0"].get(index as usize) else {
        return CR_NO_SUCH_VALUE;
    };
    let data = T::encode(name);
    len.write_unaligned(data.len() as u32);
    if (capacity as usize) < data.len() {
        return CR_BUFFER_SMALL;
    }
    copy_units(out, &data);
    CR_SUCCESS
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
const IS_PRESENT: Key = (PRESENCE, 5);
const HAS_PROBLEM: Key = (PRESENCE, 6);
const DEVPROP_TYPE_UINT32: u32 = 7;
const DEVPROP_TYPE_STRING_LIST: u32 = 0x2012;

unsafe fn read_key(ptr: *const u8) -> Option<Key> {
    let fmtid = read_guid(ptr)?;
    Some((fmtid, ptr.add(16).cast::<u32>().read_unaligned()))
}

fn wide_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn registry_value(entry: &DevEntry, prop: u32, ansi: bool) -> Option<Value> {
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
            for child in snapshot(true, true) {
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
    match key {
        INSTANCE_ID => Some((
            DEVPROP_TYPE_STRING,
            wide_bytes(&format!("{}\0", entry.instance_id())),
        )),
        CONTAINER_ID => Some((
            DEVPROP_TYPE_GUID,
            guid_to_bytes(&device_container_guid(entry)).to_vec(),
        )),
        ENABLED if interface => {
            let enabled = match entry {
                DevEntry::Hid { dev, .. } => dev.connected(),
                DevEntry::Display(_) => true,
            };
            Some((DEVPROP_TYPE_BOOLEAN, vec![if enabled { 0xff } else { 0 }]))
        }
        INTERFACE_CLASS if interface => Some((DEVPROP_TYPE_GUID, entry.interface_guid().to_vec())),
        _ if interface => None,
        DEVNODE_STATUS | PROBLEM_CODE | IS_PRESENT | HAS_PROBLEM | PARENT => {
            node_property(Some(entry), key)
        }
        GPU_LUID if matches!(entry, DevEntry::Display(_)) => {
            let luid = crate::dxgi::adapter::adapter_luid();
            (luid != 0).then(|| (DEVPROP_TYPE_UINT64, luid.to_le_bytes().to_vec()))
        }
        (DEVICE, 10) => Some((DEVPROP_TYPE_GUID, entry.class_guid().to_vec())),
        (DEVICE, 38) => Some((
            DEVPROP_TYPE_GUID,
            guid_to_bytes(&device_container_guid(entry)).to_vec(),
        )),
        (DEVICE, pid @ 2..=38) => {
            let (kind, data) = registry_value(entry, pid - 2, false)?;
            Some((
                if kind == REG_MULTI_SZ {
                    DEVPROP_TYPE_STRING_LIST
                } else {
                    DEVPROP_TYPE_STRING
                },
                data,
            ))
        }
        _ => None,
    }
}

fn keys(entry: &DevEntry, interface: bool) -> Vec<Key> {
    if interface {
        return vec![ENABLED, INSTANCE_ID, INTERFACE_CLASS, CONTAINER_ID];
    }
    (2..=38)
        .map(|pid| (DEVICE, pid))
        .chain([
            INSTANCE_ID,
            CONTAINER_ID,
            GPU_LUID,
            DEVNODE_STATUS,
            PROBLEM_CODE,
            IS_PRESENT,
            HAS_PROBLEM,
            PARENT,
        ])
        .filter(|&key| value(entry, key, false).is_some())
        .collect()
}

unsafe fn write_keys(out: *mut u8, capacity: u32, count: *mut u32, keys: &[Key]) -> u32 {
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
    let Some((kind, bytes)) = value else {
        if !size.is_null() {
            size.write_unaligned(0);
        }
        return CR_NO_SUCH_VALUE;
    };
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
    if ty.is_null() || size.is_null() || (out.is_null() && size.read_unaligned() != 0) {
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
    if size.is_null() || (out.is_null() && size.read_unaligned() != 0) {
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
    if count.is_null() || (out.is_null() && count.read_unaligned() != 0) { return CR_INVALID_POINTER; }
    let keys = match device(node) {
        Some(entry) => keys(&entry, false),
        None if node == ROOT_DEVINST => vec![INSTANCE_ID, DEVNODE_STATUS, PROBLEM_CODE, IS_PRESENT, HAS_PROBLEM, CHILDREN],
        None => return CR_INVALID_DEVNODE,
    };
    write_keys(out, count.read_unaligned(), count, &keys)
});

fn interface_entry(path: &str) -> Option<DevEntry> {
    let bus = path.split('#').next()?;
    let entries = snapshot(
        bus.eq_ignore_ascii_case(r"\\?\hid"),
        bus.eq_ignore_ascii_case(r"\\?\pci"),
    );
    entries
        .into_iter()
        .find(|d| path.eq_ignore_ascii_case(d.interface_path()))
}

local_cm!(CM_Get_Device_Interface_PropertyW, CM_Get_Device_Interface_Property_ExW,
(path: LPCWSTR, key: *const u8, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    let Some(path) = from_wide_opt(path) else { return CR_INVALID_POINTER; };
    let Some(entry) = interface_entry(&path) else {
        if !size.is_null() { size.write_unaligned(0); }
        return CR_NO_SUCH_DEVICE_INTERFACE;
    };
    cm_property(Some(&entry), true, key, ty, out, size, flags)
});
local_cm!(CM_Get_Device_Interface_Property_KeysW, CM_Get_Device_Interface_Property_Keys_ExW,
(path: LPCWSTR, out: *mut u8, count: *mut u32, flags: u32), {
    if flags != 0 { return CR_INVALID_FLAG; }
    if count.is_null() || (out.is_null() && count.read_unaligned() != 0) { return CR_INVALID_POINTER; }
    let Some(path) = from_wide_opt(path) else { return CR_INVALID_POINTER; };
    let Some(entry) = interface_entry(&path) else {
        count.write_unaligned(0);
        let valid = path.starts_with(r"\\?\") && path.rsplit_once('#').is_some_and(|(_, class)| {
            class.len() == 38 && class.starts_with('{') && crate::misc::ole32::parse_guid_str(class).is_some()
        });
        return if valid { CR_NO_SUCH_DEVICE_INTERFACE } else { CR_INVALID_DATA };
    };
    write_keys(out, count.read_unaligned(), count, &keys(&entry, true))
});

// SetupDi uses the retained set snapshot, whereas CM resolves live device IDs.
// Share property data and enumeration to prevent disagreement on types and PIDs.
unsafe fn setup_entry(set: *mut c_void, data: *const u8) -> Result<DevEntry, u32> {
    let index = devinfo_index(data).ok_or(ERROR_INVALID_PARAMETER)?;
    with_set(set, |set| set.devices.get(index).cloned())
        .ok_or(ERROR_INVALID_HANDLE)?
        .ok_or(ERROR_INVALID_PARAMETER)
}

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
    let entry = match setup_entry(set, data) {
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
    let entry = match setup_entry(set, data) {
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
    let Some(path) = from_ansi_opt(path) else {
        return setup_error(ERROR_INVALID_PARAMETER);
    };
    SetupDiOpenDeviceInterfaceW(set, to_wide_z(&path).as_ptr(), flags, data)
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
    if !count.is_null() {
        count.write_unaligned(CLASSES.len() as u32);
    }
    // Both exposed classes are installable and visible. The DIBCI filters
    // therefore retain them even when no matching controller is plugged in.
    for (i, guid) in CLASSES.iter().take(capacity as usize).enumerate() {
        out.add(i * 16).cast::<[u8; 16]>().write_unaligned(*guid);
    }
    if (capacity as usize) < CLASSES.len() {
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
    let name = match read_guid(class) {
        None => return setup_error(ERROR_INVALID_PARAMETER),
        Some(GUID_HIDCLASS) => "HIDClass\0",
        Some(GUID_DEVCLASS_DISPLAY) => "Display\0",
        Some(_) => return setup_error(2), // ERROR_FILE_NOT_FOUND
    };
    let units = T::encode(name);
    if !required.is_null() {
        required.write_unaligned(units.len() as u32);
    }
    if (capacity as usize) < units.len() || out.is_null() {
        return setup_error(ERROR_INSUFFICIENT_BUFFER);
    }
    copy_units(out, &units);
    setup_result(CR_SUCCESS)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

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
