//! Root-enumerated records created by the guest. This is a separate namespace
//! from HID and PCI. Neither a registered record nor one of its symbolic links
//! implies that a driver has been installed, started, or opened.
//!
//! Device-ID generation, registry names and symbolic-link formatting adapted
//! from Wine 12.0-rc2 dlls/setupapi/devinst.c, Copyright 2000 Andreas Mohr
//! for CodeWeavers. ABI from include/cfgmgr32.h and the Windows SDK.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const CR_ALREADY_SUCH_DEVNODE: u32 = 0x10;
const CR_CREATE_BLOCKED: u32 = 0x15;
const CR_REMOVE_VETOED: u32 = 0x17;
const CR_NOT_DISABLEABLE: u32 = 0x28;
const CR_DEVICE_INTERFACE_ACTIVE: u32 = 0x36;
const CR_INVALID_REFERENCE_STRING: u32 = 0x38;
const CM_PROB_DISABLED: u32 = 0x16;
const CM_PROB_PHANTOM: u32 = 0x2d;
const CM_CREATE_DEVNODE_PHANTOM: u32 = 2;
const CM_CREATE_DEVNODE_GENERATE_ID: u32 = 4;
const CM_CREATE_DEVNODE_DO_NOT_INSTALL: u32 = 8;

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Software {
    pub(super) hardware: Vec<String>,
    pub(super) compatible: Vec<String>,
    pub(super) container: Option<[u8; 16]>,
    pub(super) location: Option<String>,
    pub(super) capabilities: u32,
}

pub(in super::super) struct Node {
    pub(super) software: Option<Software>,
    pub(in super::super) inst: u32,
    pub(in super::super) id: String,
    pub(in super::super) class: [u8; 16],
    pub(in super::super) description: Option<String>,
    owner: usize,
    phantom: AtomicBool,
    removed: AtomicBool,
    problem: AtomicU32,
    interfaces: Mutex<Vec<Arc<Interface>>>,
}

pub(in super::super) struct Interface {
    pub(in super::super) class: [u8; 16],
    pub(in super::super) path: String,
    reference: String,
    pub(super) enabled: AtomicBool,
    removed: AtomicBool,
}

impl Interface {
    pub(in super::super) fn removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }
}

impl Node {
    pub(in super::super) fn removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }
    pub(in super::super) fn present(&self) -> bool {
        !self.phantom.load(Ordering::Acquire) && !self.removed()
    }
    pub(in super::super) fn active(&self, endpoint: &Interface) -> bool {
        self.present()
            && self.problem.load(Ordering::Acquire) == 0
            && !endpoint.removed()
            && endpoint.enabled.load(Ordering::Acquire)
    }
    pub(in super::super) fn container(&self) -> Option<GUID> {
        let bytes = self.software.as_ref()?.container?;
        Some(unsafe { bytes.as_ptr().cast::<GUID>().read_unaligned() })
    }
    fn visible(&self) -> bool {
        self.owner == 0 || self.present()
    }
    pub(super) fn status(&self) -> (u32, u32) {
        let problem = if self.present() {
            self.problem.load(Ordering::Acquire)
        } else {
            CM_PROB_PHANTOM
        };
        // DN_ROOT_ENUMERATED, DN_DISABLEABLE and (if needed) DN_HAS_PROBLEM.
        // No DN_STARTED bit is inferred from setup class registration.
        (0x2001 | if problem != 0 { 0x400 } else { 0 }, problem)
    }
    pub(in super::super) fn property(&self, prop: u32) -> Option<(u32, Vec<String>)> {
        let value = match prop {
            0 => self.description.clone()?,
            7 if self.software.is_some() => "SoftwareDevice".into(),
            7 => registry::class_text(self.class, CLASS_NAME)?,
            0x0d => self.software.as_ref()?.location.clone()?,
            SPDRP_BASE_CONTAINERID => guid_string(self.software.as_ref()?.container?),
            0x16 if self.software.is_some() => "SWD".into(),
            8 => guid_string(self.class),
            0x16 => "ROOT".into(),
            _ => return None,
        };
        Some((REG_SZ, vec![value]))
    }
}

fn guid_string(bytes: [u8; 16]) -> String {
    let guid = unsafe { bytes.as_ptr().cast::<GUID>().read_unaligned() };
    format_guid(&guid).to_ascii_lowercase()
}

// The table serializes publication, removal, and all edits to a devnode's
// lifetime. Never take a device set lock or call the guest while holding it.
fn table() -> &'static Mutex<BTreeMap<u32, Arc<Node>>> {
    static TABLE: OnceLock<Mutex<BTreeMap<u32, Arc<Node>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(in super::super) fn entries(interfaces: bool, include_phantom: bool) -> Vec<DevEntry> {
    let mut out = Vec::new();
    let guard = table().lock().unwrap();
    for node in guard.values() {
        if !node.visible() || (!include_phantom && !node.present()) {
            continue;
        }
        if interfaces {
            // ROOT registrations have no driver. Only a software-device
            // owner can publish an enabled interface without one.
            for endpoint in node.interfaces.lock().unwrap().iter() {
                if include_phantom || node.active(endpoint) {
                    out.push(DevEntry::Guest(node.clone(), Some(endpoint.clone())));
                }
            }
        } else {
            out.push(DevEntry::Guest(node.clone(), None));
        }
    }
    out
}

pub(super) fn by_number(node: u32) -> Option<DevEntry> {
    table()
        .lock()
        .unwrap()
        .get(&node)
        .cloned()
        .map(|n| DevEntry::Guest(n, None))
}
pub(super) fn by_id(id: &str) -> Option<DevEntry> {
    table()
        .lock()
        .unwrap()
        .values()
        .find(|n| n.visible() && n.id.eq_ignore_ascii_case(id))
        .cloned()
        .map(|n| DevEntry::Guest(n, None))
}
pub(super) fn by_path(path: &str) -> Option<DevEntry> {
    entries(true, true).into_iter().find(|e| {
        e.interface_path()
            .is_some_and(|s| s.eq_ignore_ascii_case(path))
    })
}

pub(super) fn component(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && !value.contains(['\\', '/', '#', ':', ','])
        && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub(in super::super) fn create(
    name: &str,
    generate: bool,
    class: [u8; 16],
    description: Option<String>,
    owner: usize,
    phantom: bool,
) -> Result<Arc<Node>, u32> {
    insert_node(name, generate, class, description, owner, phantom, None)
}

pub(super) fn software_node(
    name: &str,
    description: Option<String>,
    software: Software,
) -> Result<Arc<Node>, u32> {
    // Microsoft Learn, system-defined setup classes reserved for system use.
    const CLASS: [u8; 16] = crate::com::guid("62f9c741-b25a-46ce-b54c-9bccce08b6f2").to_bytes();
    insert_node(name, false, CLASS, description, 0, true, Some(software))
}

fn insert_node(
    name: &str,
    generate: bool,
    class: [u8; 16],
    description: Option<String>,
    owner: usize,
    phantom: bool,
    software: Option<Software>,
) -> Result<Arc<Node>, u32> {
    static NEXT: AtomicU32 = AtomicU32::new(0x524f_0001);
    let name = name.to_ascii_uppercase();
    if name.len() >= 200 {
        return Err(CR_INVALID_DEVICE_ID);
    }
    if generate {
        if !component(&name) || name.len() + 10 >= 200 {
            return Err(CR_INVALID_DEVICE_ID);
        }
    } else {
        if name.split('\\').count() != 3 || !name.split('\\').all(component) {
            return Err(CR_INVALID_DEVICE_ID);
        }
        let bus = if software.is_some() {
            "SWD\\"
        } else {
            "ROOT\\"
        };
        if !name.starts_with(bus) {
            return Err(if instance_entry(&name).is_some() {
                CR_ALREADY_SUCH_DEVNODE
            } else {
                CR_ACCESS_DENIED
            });
        }
    }
    let mut guard = table().lock().unwrap();
    for index in 0..=if generate { 9999 } else { 0 } {
        let id = if generate {
            format!(r"ROOT\{name}\{index:04}")
        } else {
            name.clone()
        };
        if guard.values().any(|n| n.id == id) {
            continue;
        }
        let inst = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| CR_CREATE_BLOCKED)?;
        let node = Arc::new(Node {
            inst,
            id,
            class,
            description: description.clone(),
            software: software.clone(),
            owner,
            phantom: AtomicBool::new(phantom),
            removed: AtomicBool::new(false),
            problem: AtomicU32::new(0),
            interfaces: Mutex::new(Vec::new()),
        });
        match registry::reserve_root(&node, phantom) {
            Ok(()) => {
                guard.insert(inst, node.clone());
                return Ok(node);
            }
            Err(CR_ALREADY_SUCH_DEVNODE) => continue,
            Err(cr) => return Err(cr),
        }
    }
    Err(if generate {
        CR_CREATE_BLOCKED
    } else {
        CR_ALREADY_SUCH_DEVNODE
    })
}

// Serialize the final AddReg publication with removal and transitions to
// phantom. Use the pinned node directly; never reacquire a device-set lock.
pub(in super::super) fn install_parameters(
    node: &Arc<Node>,
    values: Vec<(String, u32, Vec<u8>)>,
    publish: impl FnOnce() -> Result<(), u32>,
) -> Result<(), u32> {
    let nodes = table().lock().unwrap();
    if !node.present() || !nodes.get(&node.inst).is_some_and(|live| Arc::ptr_eq(node, live)) {
        return Err(0xe000_020b); // ERROR_NO_SUCH_DEVINST
    }
    if values.is_empty() {
        return publish();
    }
    registry::install_parameters(node, values, publish)
}

pub(in super::super) fn register(node: &Arc<Node>) -> Result<(), u32> {
    let guard = table().lock().unwrap();
    if !guard.contains_key(&node.inst) {
        return Err(CR_NO_SUCH_DEVNODE);
    }
    if !node.present() {
        registry::publish_root(node)?;
        node.phantom.store(false, Ordering::Release);
    }
    Ok(())
}

pub(in super::super) fn remove(node: &Arc<Node>, owner: Option<usize>) -> Result<(), u32> {
    let mut guard = table().lock().unwrap();
    if !guard.contains_key(&node.inst) {
        return Err(CR_NO_SUCH_DEVNODE);
    }
    // Destruction of an HDEVINFO retires only provisional records that this
    // set created, never ones registered in the meantime.
    if owner.is_some_and(|set| node.owner != set || node.present()) {
        return Ok(());
    }
    registry::retire_root(node)?;
    node.removed.store(true, Ordering::Release);
    for endpoint in node.interfaces.lock().unwrap().drain(..) {
        endpoint.removed.store(true, Ordering::Release);
        if let Err(cr) = registry::retire_endpoint(node, &endpoint) {
            log::warn!("Device interface registry cleanup failed with CONFIGRET {cr:#x}");
        }
    }
    guard.remove(&node.inst);
    Ok(())
}

pub(super) fn unplug_software(node: &Arc<Node>) -> Result<(), u32> {
    let nodes = table().lock().unwrap();
    if !nodes.contains_key(&node.inst) || node.software.is_none() {
        return Err(CR_INVALID_DEVNODE);
    }
    node.phantom.store(true, Ordering::Release);
    for link in node.interfaces.lock().unwrap().iter() {
        link.enabled.store(false, Ordering::Release);
    }
    registry::set_phantom_marker(node)
}

unsafe fn create_node<T: Unit>(out: *mut u32, id: *const T, parent: u32, flags: u32) -> u32 {
    if !accessible(out as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    let Some(name) = T::input(id) else {
        return CR_INVALID_POINTER;
    };
    if flags & !0xf != 0 {
        return CR_INVALID_FLAG;
    }
    if parent != ROOT_DEVINST {
        return if device(parent).is_some() {
            CR_CREATE_BLOCKED
        } else {
            CR_INVALID_DEVNODE
        };
    }
    let generate = flags & CM_CREATE_DEVNODE_GENERATE_ID != 0;
    let name = if generate
        && name
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("ROOT\\"))
    {
        &name[5..]
    } else {
        &name
    };
    if name.is_empty()
        || name.len() >= 200
        || (generate && !component(name))
        || (!generate && (name.split('\\').count() != 3 || !name.split('\\').all(component)))
    {
        return CR_INVALID_DEVICE_ID;
    }
    let phantom = flags & CM_CREATE_DEVNODE_PHANTOM != 0;
    // A normal create requests driver installation. This guest token has
    // no SeLoadDriverPrivilege, so only metadata-only creates can proceed.
    if !phantom && flags & CM_CREATE_DEVNODE_DO_NOT_INSTALL == 0 {
        return CR_ACCESS_DENIED;
    }
    match create(name, generate, [0; 16], None, 0, phantom) {
        Ok(node) => {
            out.write_unaligned(node.inst);
            CR_SUCCESS
        }
        Err(cr) => cr,
    }
}
local_cm!(CM_Create_DevNodeA, CM_Create_DevNode_ExA, (out:*mut u32,id:LPSTR,parent:u32,flags:u32),{create_node(out,id,parent,flags)});
local_cm!(CM_Create_DevNodeW, CM_Create_DevNode_ExW, (out:*mut u32,id:LPWSTR,parent:u32,flags:u32),{create_node(out,id,parent,flags)});

pub(super) fn endpoint_path(node: &Node, class: [u8; 16], reference: &str) -> Result<String, u32> {
    if !reference.is_empty() && (!component(reference) || reference.len() >= 200) {
        return Err(CR_INVALID_REFERENCE_STRING);
    }
    let mut path = format!(r"\\?\{}#{}", node.id.replace('\\', "#"), guid_string(class));
    if !reference.is_empty() {
        path.push('\\');
        path.push_str(reference);
    }
    Ok(path.to_ascii_lowercase())
}

pub(in super::super) fn attach(
    node: &Arc<Node>,
    class: [u8; 16],
    reference: &str,
) -> Result<DevEntry, u32> {
    let path = endpoint_path(node, class, reference)?;
    let guard = table().lock().unwrap();
    if !guard.contains_key(&node.inst) {
        return Err(CR_NO_SUCH_DEVNODE);
    }
    let mut links = node.interfaces.lock().unwrap();
    if let Some(endpoint) = links.iter().find(|e| e.path == path) {
        return Ok(DevEntry::Guest(node.clone(), Some(endpoint.clone())));
    }
    let endpoint = Arc::new(Interface {
        class,
        path,
        reference: reference.to_ascii_lowercase(),
        enabled: AtomicBool::new(false),
        removed: AtomicBool::new(false),
    });
    let entry = DevEntry::Guest(node.clone(), Some(endpoint.clone()));
    registry::reserve_endpoint(&entry)?;
    links.push(endpoint);
    Ok(entry)
}

pub(in super::super) fn detach(entry: &DevEntry) -> Result<(), u32> {
    let DevEntry::Guest(node, Some(endpoint)) = entry else {
        return Err(CR_DEVICE_INTERFACE_ACTIVE);
    };
    let guard = table().lock().unwrap();
    if !guard.contains_key(&node.inst) {
        return Err(CR_NO_SUCH_DEVNODE);
    }
    let mut links = node.interfaces.lock().unwrap();
    let index = links
        .iter()
        .position(|e| Arc::ptr_eq(e, endpoint))
        .ok_or(CR_NO_SUCH_DEVICE_INTERFACE)?;
    registry::retire_endpoint(node, endpoint)?;
    links.remove(index);
    endpoint.removed.store(true, Ordering::Release);
    Ok(())
}

pub(in super::super) fn alias(entry: &DevEntry, class: [u8; 16]) -> Option<DevEntry> {
    // Aliases require different interface classes on the *same* device
    // with matching reference strings. One physical endpoint has no alias.
    let DevEntry::Guest(node, Some(endpoint)) = entry else {
        return None;
    };
    if endpoint.removed() || endpoint.class == class || node.removed() {
        return None;
    }
    let links = node.interfaces.lock().unwrap();
    let found = links
        .iter()
        .find(|e| e.class == class && e.reference == endpoint.reference)?;
    Some(DevEntry::Guest(node.clone(), Some(found.clone())))
}

unsafe fn emit_path<T: Unit>(
    path: &str,
    out: *mut T,
    len: *mut u32,
    register: impl FnOnce() -> Result<(), u32>,
) -> u32 {
    if !accessible(len as usize, 4, true) || out.is_null() {
        return CR_INVALID_POINTER;
    }
    let capacity = len.read_unaligned();
    if capacity == 0 {
        return CR_INVALID_DATA;
    }
    let mut chars = T::encode(path);
    chars.push(T::default());
    if (capacity as usize) < chars.len() {
        len.write_unaligned(chars.len() as u32);
        return CR_BUFFER_SMALL;
    }
    if !accessible(out as usize, std::mem::size_of_val(chars.as_slice()), true) {
        return CR_INVALID_POINTER;
    }
    if let Err(cr) = register() {
        return cr;
    }
    copy_units(out, &chars);
    len.write_unaligned(chars.len() as u32);
    CR_SUCCESS
}

unsafe fn get_alias<T: Unit>(
    path: *const T,
    class: *const u8,
    out: *mut T,
    len: *mut u32,
    flags: u32,
) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let (Some(path), Some(class)) = (T::input(path), read_guid(class)) else {
        return CR_INVALID_POINTER;
    };
    if !accessible(len as usize, 4, true) || out.is_null() {
        return CR_INVALID_POINTER;
    }
    if len.read_unaligned() == 0 {
        return CR_INVALID_DATA;
    }
    let Some(found) = interface_entry(&path).and_then(|e| alias(&e, class)) else {
        return CR_NO_SUCH_DEVICE_INTERFACE;
    };
    let Some(path) = found.interface_path() else {
        return CR_NO_SUCH_DEVICE_INTERFACE;
    };
    emit_path(path, out, len, || Ok(()))
}

local_cm!(CM_Get_Device_Interface_AliasA,CM_Get_Device_Interface_Alias_ExA,
    (path:LPCSTR,class:*const u8,out:LPSTR,len:*mut u32,flags:u32),{get_alias(path,class,out,len,flags)});
local_cm!(CM_Get_Device_Interface_AliasW,CM_Get_Device_Interface_Alias_ExW,
    (path:LPCWSTR,class:*const u8,out:LPWSTR,len:*mut u32,flags:u32),{get_alias(path,class,out,len,flags)});

unsafe fn register_interface<T: Unit>(
    inst: u32,
    class: *const u8,
    reference: *const T,
    out: *mut T,
    len: *mut u32,
    flags: u32,
) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(class) = read_guid(class) else {
        return CR_INVALID_POINTER;
    };
    let Ok(reference) = devices::optional_input(reference) else {
        return CR_INVALID_POINTER;
    };
    if !accessible(len as usize, 4, true) || out.is_null() {
        return CR_INVALID_POINTER;
    }
    let Some(entry) = device(inst) else {
        return CR_INVALID_DEVNODE;
    };
    let reference = reference.unwrap_or_default();
    if let DevEntry::Guest(node, _) = &entry {
        let path = match endpoint_path(node, class, &reference) {
            Ok(path) => path,
            Err(cr) => return cr,
        };
        emit_path(&path, out, len, || {
            attach(node, class, &reference).map(drop)
        })
    } else if entry.interface_guid() == Some(&class) && reference.is_empty() {
        let Some(path) = entry.interface_path() else {
            return CR_NO_SUCH_DEVICE_INTERFACE;
        };
        emit_path(path, out, len, || {
            registry::ensure_interface_parameters(&entry).map_err(registry::map_status)
        })
    } else {
        CR_ACCESS_DENIED
    }
}

local_cm!(CM_Register_Device_InterfaceA,CM_Register_Device_Interface_ExA,
    (node:u32,class:*const u8,reference:LPCSTR,out:LPSTR,len:*mut u32,flags:u32),{register_interface(node,class,reference,out,len,flags)});
local_cm!(CM_Register_Device_InterfaceW,CM_Register_Device_Interface_ExW,
    (node:u32,class:*const u8,reference:LPCWSTR,out:LPWSTR,len:*mut u32,flags:u32),{register_interface(node,class,reference,out,len,flags)});

unsafe fn unregister<T: Unit>(path: *const T, flags: u32) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(path) = T::input(path) else {
        return CR_INVALID_POINTER;
    };
    let Some(entry) = interface_entry(&path) else {
        return CR_NO_SUCH_DEVICE_INTERFACE;
    };
    detach(&entry).err().unwrap_or(CR_SUCCESS)
}
local_cm!(CM_Unregister_Device_InterfaceA,CM_Unregister_Device_Interface_ExA,
    (path:LPCSTR,flags:u32),{unregister(path,flags)});
local_cm!(CM_Unregister_Device_InterfaceW,CM_Unregister_Device_Interface_ExW,
    (path:LPCWSTR,flags:u32),{unregister(path,flags)});

fn known(node: u32) -> bool {
    node == ROOT_DEVINST || device(node).is_some()
}

local_cm!(CM_Reenumerate_DevNode,CM_Reenumerate_DevNode_Ex,(node:u32,flags:u32),{
    if flags & !7 != 0 || flags & 5 == 5 {return CR_INVALID_FLAG;}
    if !known(node) {return CR_INVALID_DEVNODE;}
    // CM_Reenumerate_DevNode requires SeLoadDriverPrivilege. Do not signal a
    // re-enumeration or try a host hardware rescan without that privilege.
    if DoesUserHavePrivilege(to_wide_z("SeLoadDriverPrivilege").as_ptr())==FALSE {
        return CR_ACCESS_DENIED;
    }
    if flags & 6 != 0 {return CR_CALL_NOT_IMPLEMENTED;}
    if node==ROOT_DEVINST { drop(snapshot(true,true)); }
    CR_SUCCESS
});

fn change_problem(inst: u32, problem: u32, override_old: bool) -> u32 {
    let Some(DevEntry::Guest(node, _)) = device(inst) else {
        return if known(inst) {
            CR_NOT_DISABLEABLE
        } else {
            CR_INVALID_DEVNODE
        };
    };
    if !node.present() {
        return CR_NO_SUCH_DEVNODE;
    }
    if node
        .problem
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
            (old == 0 || override_old || old == problem).then_some(problem)
        })
        .is_err()
    {
        return CR_FAILURE;
    }
    CR_SUCCESS
}

local_cm!(CM_Set_DevNode_Problem,CM_Set_DevNode_Problem_Ex,(node:u32,problem:u32,flags:u32),{
    if flags & !1 != 0 {return CR_INVALID_FLAG;}
    if problem >= 0x3a || problem == CM_PROB_PHANTOM {return CR_INVALID_DATA;}
    change_problem(node,problem,flags!=0)
});
local_cm!(CM_Disable_DevNode,CM_Disable_DevNode_Ex,(node:u32,flags:u32),{
    if flags & !0xf != 0 {return CR_INVALID_FLAG;}
    if flags & (2|8)!=0 {return CR_ACCESS_DENIED;} // Hardware or persisted change.
    change_problem(node,CM_PROB_DISABLED,true)
});
local_cm!(CM_Enable_DevNode,CM_Enable_DevNode_Ex,(node:u32,flags:u32),{
    if flags!=0 {return CR_INVALID_FLAG;}
    if let Some(DevEntry::Guest(node,_))=device(node) {
        if !node.present() {return CR_NO_SUCH_DEVNODE;}
        return match node.problem.compare_exchange(CM_PROB_DISABLED,0,Ordering::AcqRel,Ordering::Acquire){
            Ok(_)|Err(0)=>CR_SUCCESS,
            Err(_)=>CR_FAILURE,
        };
    }
    if known(node){CR_ACCESS_DENIED}else{CR_INVALID_DEVNODE}
});

fn release(inst: u32, flags: u32, query: bool, uninstall: bool) -> u32 {
    if flags
        & !(if query {
            1
        } else if uninstall {
            0
        } else {
            7
        })
        != 0
    {
        return CR_INVALID_FLAG;
    }
    let Some(DevEntry::Guest(node, _)) = device(inst) else {
        return if !known(inst) {
            CR_INVALID_DEVNODE
        } else if uninstall {
            CR_ACCESS_DENIED
        } else if query {
            0x2a
        } else {
            CR_REMOVE_VETOED
        };
    };
    if query {
        return CR_SUCCESS;
    }
    if flags & 4 != 0 {
        return change_problem(inst, CM_PROB_DISABLED, true);
    }
    remove(&node, None).err().unwrap_or(CR_SUCCESS)
}
local_cm!(CM_Query_Remove_SubTree,CM_Query_Remove_SubTree_Ex,(node:u32,flags:u32),{release(node,flags,true,false)});
local_cm!(CM_Remove_SubTree,CM_Remove_SubTree_Ex,(node:u32,flags:u32),{release(node,flags,false,false)});
local_cm!(CM_Uninstall_DevNode,CM_Uninstall_DevNode_Ex,(node:u32,flags:u32),{release(node,flags,false,true)});

unsafe fn request<T: Unit>(
    node: u32,
    veto: *mut u32,
    name: *mut T,
    len: u32,
    flags: u32,
    eject: bool,
) -> u32 {
    if flags & !(if eject { 0 } else { 7 }) != 0 {
        return CR_INVALID_FLAG;
    }
    if !veto.is_null() && !accessible(veto as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    if !name.is_null()
        && (len == 0 || !accessible(name as usize, len as usize * std::mem::size_of::<T>(), true))
    {
        return CR_INVALID_POINTER;
    }
    let Some(id) = device_id(node) else {
        return CR_INVALID_DEVNODE;
    };
    if !eject && by_number(node).is_some() {
        return release(node, flags, false, false);
    }
    // No host device can be ejected by the guest. A removable HID device
    // requires rights the guest lacks. Root, display and software records
    // have no physical ejection mechanism.
    let hid = matches!(device(node), Some(DevEntry::Hid { .. }));
    let mut text = if hid { Vec::new() } else { T::encode(&id) };
    text.push(T::default());
    if !name.is_null() && (len as usize) < text.len() {
        return CR_BUFFER_SMALL;
    }
    if !veto.is_null() {
        veto.write_unaligned(if hid { 12 } else { 10 });
    }
    if !name.is_null() {
        copy_units(name, &text);
    }
    CR_REMOVE_VETOED
}

local_cm!(CM_Request_Device_EjectA,CM_Request_Device_Eject_ExA,(node:u32,veto:*mut u32,name:LPSTR,len:u32,flags:u32),{request(node,veto,name,len,flags,true)});
local_cm!(CM_Request_Device_EjectW,CM_Request_Device_Eject_ExW,(node:u32,veto:*mut u32,name:LPWSTR,len:u32,flags:u32),{request(node,veto,name,len,flags,true)});
local_cm!(CM_Query_And_Remove_SubTreeA,CM_Query_And_Remove_SubTree_ExA,(node:u32,veto:*mut u32,name:LPSTR,len:u32,flags:u32),{request(node,veto,name,len,flags,false)});
local_cm!(CM_Query_And_Remove_SubTreeW,CM_Query_And_Remove_SubTree_ExW,(node:u32,veto:*mut u32,name:LPWSTR,len:u32,flags:u32),{request(node,veto,name,len,flags,false)});

local_cm!(CM_Move_DevNode,CM_Move_DevNode_Ex,(from:u32,to:u32,flags:u32),{
    if flags!=0{return CR_INVALID_FLAG;}
    if !known(from) || !known(to){return CR_INVALID_DEVNODE;}
    if from==to || from==ROOT_DEVINST {return CR_INVALID_DATA;}
    // Moving *between* existing devnodes requires driver state transfer.
    log::warn!("CM_Move_DevNode cannot transfer a device stack");
    CR_ACCESS_DENIED
});
local_cm!(CM_Register_Device_Driver,CM_Register_Device_Driver_Ex,(node:u32,flags:u32),{
    if flags & !3 != 0 {return CR_INVALID_FLAG;}
    if !known(node){return CR_INVALID_DEVNODE;}
    CR_ACCESS_DENIED
});
local_cm!(CM_Setup_DevNode,CM_Setup_DevNode_Ex,(node:u32,flags:u32),{
    if flags>8 {return CR_INVALID_FLAG;}
    if !known(node){return CR_INVALID_DEVNODE;}
    CR_ACCESS_DENIED
});

local_cm!(CM_Get_Global_State,CM_Get_Global_State_Ex,(output:*mut u32,flags:u32),{
    if flags!=0{return CR_INVALID_FLAG;}
    if !accessible(output as usize,4,true){return CR_INVALID_POINTER;}
    // The setup provider has synchronous, local registration only. No PnP
    // services, installer UI, detection worker, or reboot is pending.
    output.write_unaligned(0);
    CR_SUCCESS
});

pub extern "win64" fn CMP_WaitNoPendingInstallEvents(_timeout: u32) -> u32 {
    // An unsupported driver install never goes onto a pending install queue.
    // All successful devnode mutations are complete before returning.
    0 // WAIT_OBJECT_0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn root_creation_status_identifiers_and_cleanup() {
        unsafe {
            let mut bytes = [0xccu8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let mut name = to_wide_z(r"ROOT\PORTCONFIG\0001");
            let id = name.as_mut_ptr();
            assert_eq!(
                CM_Create_DevNodeW(out, id, ROOT_DEVINST, 0x8000),
                CR_INVALID_FLAG
            );
            assert_eq!(CM_Create_DevNodeW(out, id, 0, 8), CR_INVALID_DEVNODE);
            assert_eq!(
                CM_Create_DevNodeW(out, id, ROOT_DEVINST, 0),
                CR_ACCESS_DENIED
            );
            assert_eq!(
                CM_Create_DevNode_ExW(out, id, ROOT_DEVINST, 8, 1usize as HANDLE),
                CR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(bytes, [0xcc; 6]);
            assert_eq!(CM_Create_DevNodeW(out, id, ROOT_DEVINST, 8), 0);
            let node = out.read_unaligned();
            assert_ne!(node, 0);
            assert_eq!(
                CM_Create_DevNodeW(out, id, ROOT_DEVINST, 8),
                CR_ALREADY_SUCH_DEVNODE
            );
            assert_eq!(CM_Locate_DevNodeW(out, id, 0), 0);
            assert_eq!(out.read_unaligned(), node);
            assert_eq!(CM_Get_Parent(out, node, 0), 0);
            assert_eq!(out.read_unaligned(), ROOT_DEVINST);
            let mut hardware = to_wide_z(r"ROOT\PORTCONFIG");
            for _ in 0..2 {
                assert_eq!(CM_Add_IDW(node, hardware.as_mut_ptr(), 0), 0);
            }
            let entry = device(node).unwrap();
            assert_eq!(device_ids(&entry, false), [r"ROOT\PORTCONFIG"]);
            assert_eq!(CM_Disable_DevNode(node, 0), 0);
            let mut problem = 0;
            assert_eq!(CM_Get_DevNode_Status(out, &mut problem, node, 0), 0);
            assert_eq!(problem, CM_PROB_DISABLED);
            assert_eq!(CM_Enable_DevNode(node, 0), 0);
            assert_eq!(CM_Get_DevNode_Status(out, &mut problem, node, 0), 0);
            assert_eq!(problem, 0);
            assert_eq!(out.read_unaligned() & 8, 0);
            assert_eq!(CM_Query_Remove_SubTree(node, 0), 0);
            assert_eq!(CM_Uninstall_DevNode(node, 0), 0);
            assert_eq!(CM_Uninstall_DevNode(node, 0), CR_INVALID_DEVNODE);
            assert_eq!(CM_Locate_DevNodeW(out, id, 1), CR_NO_SUCH_DEVNODE);
            assert_eq!(CM_Create_DevNodeW(out, id, ROOT_DEVINST, 2), 0);
            let phantom = out.read_unaligned();
            assert_ne!(phantom, node);
            assert_eq!(CM_Locate_DevNodeW(out, id, 0), CR_NO_SUCH_DEVNODE);
            assert_eq!(CM_Locate_DevNodeW(out, id, 1), 0);
            assert_eq!(out.read_unaligned(), phantom);
            assert_eq!(CM_Uninstall_DevNode(phantom, 0), 0);
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            assert_eq!(CM_Reenumerate_DevNode(ROOT_DEVINST, 5), CR_INVALID_FLAG);
            assert_eq!(CM_Reenumerate_DevNode(ROOT_DEVINST, 0), CR_ACCESS_DENIED);
            assert_eq!(CMP_WaitNoPendingInstallEvents(0), 0);
        }
    }

    #[test]
    fn veto_never_removes_a_published_display_or_writes_short_buffers() {
        let mut buffer = [0xccu8; 260];
        let mut veto = 0x7777;
        unsafe {
            assert_eq!(
                CM_Request_Device_EjectA(DISPLAY_DEVINST, &mut veto, buffer.as_mut_ptr(), 1, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(veto, 0x7777);
            assert_eq!(buffer, [0xcc; 260]);
            assert_eq!(
                CM_Request_Device_EjectA(DISPLAY_DEVINST, &mut veto, buffer.as_mut_ptr(), 260, 0),
                CR_REMOVE_VETOED
            );
            assert_eq!(veto, 10);
            assert_eq!(
                crate::strings::from_ansi(buffer.as_ptr()),
                primary_display_adapter().instance_id
            );
            assert!(device(DISPLAY_DEVINST).is_some());
            assert_eq!(
                CM_Query_And_Remove_SubTreeW(0, null_mut(), null_mut(), 0, 0),
                CR_INVALID_DEVNODE
            );
            assert_eq!(
                CM_Get_Device_Interface_AliasA(null(), null(), null_mut(), null_mut(), 0),
                CR_INVALID_POINTER
            );
        }
    }
}
