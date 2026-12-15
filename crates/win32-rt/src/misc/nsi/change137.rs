//! NSI change notification registration and live guest mutation dispatch
//! replacing Wine 12 stub declarations in `db/wine12_exports.tsv`:
//!   - `NsiRegisterChangeNotification` (`nsi.dll` ord `#17`, RVA `0x3010`; `netio.sys` RVA `0x23780`)
//!   - `NsiRegisterChangeNotificationEx` (`nsi.dll` ord `#18`, RVA `0x1eb0`, IOCTL `0x12001f`, `0x48`-byte struct; `netio.sys` RVA `0x18ce0`)
//!   - `NsiDeregisterChangeNotification` (`nsi.dll` ord `#4`, RVA `0x2e60`; `netio.sys` RVA `0x43d80`)
//!   - `NsiDeregisterChangeNotificationEx` (`nsi.dll` ord `#5`, RVA `0x1e60`, IOCTL `0x120023`, `0x28`-byte struct; `netio.sys` RVA `0x18910`)
//!
//! # Verified retail Windows x64 contract
//! Verified statically via `xcrun llvm-objdump -d --print-imm-hex` and matched
//! Microsoft public PDB symbols against:
//! - `nsi.dll` `10.0.26100.1` (`sha256: 9743ccd89135f06c25ff86ad084bec263a29e3c019691eb115c5d2fdc47122e1`, `nsi.pdb`),
//!   plus historical `10.0.10240.16384` (`0x38`/`0x20`) and `10.0.14393.2969` (`0x40`/`0x20`)
//! - `netio.sys` `10.0.15063.608` (`sha256: 038fa5f774ebe00600790db0fd0d756b9cad2b23544e62cb05ffbd8593225ca3`, `netio.pdb`)
//! - `nsiproxy.sys` `10.0.17134.1` (`sha256: 0fce2ad4f705805d95993337915607f74ce2aa9ec92919dde3d2569d6b9b5c13`, `nsiproxy.pdb`)
//! - `winnsi.dll` `10.0.10240.16384` (`sha256: 01d8d9956f32a76f7369386eca996538ac80c5fa0cbfa5afec0f654e64cb5711`, `winnsi.pdb`)
//! - `nsisvc.dll` `10.0.10240.16384` (`sha256: 03ee7b6fafc0bb5c26793bc5ff8bd1019ac96b3104688009c1e062c3f4f34d6d`, `nsisvc.pdb`)
//!
//! ## Struct and callback layouts
//! - `NsiRegisterChangeNotificationExParams` (`0x48` bytes on Windows 10 RS2+ / 11):
//!   - `+0x00`: `module_handle: u32` (0 = resolve via `module_id`)
//!   - `+0x08`: `module_id: *const NpiModuleId` (24 bytes)
//!   - `+0x10`: `object_index: u32` (table ID)
//!   - `+0x18`: `callback: usize` (`PNSI_CHANGE_NOTIFICATION_CALLBACK`)
//!   - `+0x20`: `initial_notification: u8` (`BOOLEAN`)
//!   - `+0x28`: `caller_context: LPVOID`
//!   - `+0x30`: `compartment_scope: u32` (`0` = current, `1` = default, `0xFFFF_FFFF` = all)
//!   - `+0x34`: `compartment_id: u32` (`0` = current, `1` = default)
//!   - `+0x38`: `flags: u32`
//!   - `+0x40`: `notification_handle: *mut HANDLE`
//! - `NsiDeregisterChangeNotificationExParams` (`0x28` bytes on Windows 10 RS2+ / 11):
//!   - `+0x00`: `module_handle: u32`
//!   - `+0x08`: `module_id: *const NpiModuleId`
//!   - `+0x10`: `object_index: u32`
//!   - `+0x18`: `notification_handle: HANDLE`
//!   - `+0x20`: `flags: u32`
//! - Callback (`netio!NsiParameterChange`, `netio!NsiRegisterChangeNotificationEx`,
//!   `winnsi!NsiWorkerThread`):
//!   `VOID (WINAPI *)(PVOID CallerContext, PNSI_KEYSTRUCT_DESC KeyDesc, PNSI_SINGLE_PARAM_DESC ParamDesc, DWORD NotificationType)`
//!   where `NSI_KEYSTRUCT_DESC` is 16 bytes (`{ key_struct: PVOID, key_struct_length: u32 }`),
//!   `NSI_SINGLE_PARAM_DESC` is 24 bytes (`{ param_type: u32, param: PVOID, param_length: u32, param_offset: u32 }`),
//!   and `NotificationType` is `0` (`NsiParameterNotification`), `1` (`NsiAddInstance`),
//!   `2` (`NsiDeleteInstance`), or `3` (`NsiInitialNotification`).
//!
//! ## Scope & explicit contract note
//! - Retail user-mode `nsi.dll` forwards IOCTL `0x12001f` exclusively for `nsisvc`
//!   (`Callback == NULL`, gated by `NsippIsCallerNsiService` in `nsiproxy.sys`), while
//!   the unified NSI notification contract (`netio.sys` + `winnsi.dll`, identical 4
//!   exports and `0x48`/`0x28` structs) delivers real `PNSI_CHANGE_NOTIFICATION_CALLBACK`
//!   invocations. Here `Callback == NULL` is rejected with `ERROR_INVALID_PARAMETER`
//!   (matching `nsiproxy.sys` direct-client validation at `0x1c0005156`) so every
//!   returned handle is live and genuinely backed by guest IP/route/neighbor/interface/
//!   compartment mutations—never a no-op handle or simulated callback.
//! - All state is process-private and bounded (`MAX_REGISTRATIONS = 256`,
//!   `MAX_REENTRY_DEPTH = 8`). Host NICs, kernel routes, and host ARP caches are
//!   never modified.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    identify_module, NpiModuleId, NsiIpCmptRw, NsiIpv4ForwardKey, NsiIpv4NeighbourKey,
    NsiIpv4UnicastKey, NsiIpv6ForwardKey, NsiIpv6NeighbourKey, NsiIpv6UnicastKey, NsiModuleKind,
    NsiNdisIfinfoRw, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
    NSI_IP_COMPARTMENT_TABLE, NSI_IP_FORWARD_TABLE, NSI_IP_INTERFACE_TABLE, NSI_IP_NEIGHBOUR_TABLE,
    NSI_IP_UNICAST_TABLE, NSI_NDIS_IFINFO_TABLE, NSI_PARAM_TYPE_RW,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::ERROR_NOACCESS;
use crate::types::{DWORD, HANDLE, LPVOID};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Condvar, LazyLock, Mutex};
use std::thread::ThreadId;

/// Win32 mapping of `STATUS_INSUFFICIENT_RESOURCES` (`0xC000009A`).
const ERROR_NO_SYSTEM_RESOURCES: DWORD = 1450;

pub(in crate::misc) const NSI_PARAMETER_NOTIFICATION: DWORD = 0;
pub(in crate::misc) const NSI_ADD_INSTANCE: DWORD = 1;
pub(in crate::misc) const NSI_DELETE_INSTANCE: DWORD = 2;
pub(in crate::misc) const NSI_INITIAL_NOTIFICATION: DWORD = 3;

const NSI_COMPARTMENT_SCOPE_UNSPECIFIED: u32 = 0;
const NSI_COMPARTMENT_SCOPE_DEFAULT: u32 = 1;
const NSI_COMPARTMENT_SCOPE_ALL: u32 = u32::MAX;
const NSI_COMPARTMENT_ID_UNSPECIFIED: u32 = 0;
const NSI_COMPARTMENT_ID_DEFAULT: u32 = 1;

const MAX_REGISTRATIONS: usize = 256;
const MAX_REENTRY_DEPTH: usize = 8;
// High-tagged non-null opaque handle base distinct from Win32 kernel handle values.
const HANDLE_TAG_BASE: usize = 0x4E53_4900_0000_0008usize;
const HANDLE_STEP: usize = 8;

/// Verified 16-byte `NSI_KEYSTRUCT_DESC` passed as callback arg2 (`rdx`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiKeyStructDesc {
    pub key_struct: *mut c_void,
    pub key_struct_length: u32,
    pub _pad: u32,
}

impl Default for NsiKeyStructDesc {
    fn default() -> Self {
        Self {
            key_struct: null_mut(),
            key_struct_length: 0,
            _pad: 0,
        }
    }
}

/// Verified 24-byte `NSI_SINGLE_PARAM_DESC` passed as callback arg3 (`r8`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiSingleParamDesc {
    pub param_type: u32,
    pub _pad: u32,
    pub param: *mut c_void,
    pub param_length: u32,
    pub param_offset: u32,
}

impl Default for NsiSingleParamDesc {
    fn default() -> Self {
        Self {
            param_type: 0,
            _pad: 0,
            param: null_mut(),
            param_length: 0,
            param_offset: 0,
        }
    }
}

/// Verified 72-byte (`0x48`) Win10 RS2+/Win11 `NSI_REGISTER_CHANGE_NOTIFICATION_EX`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiRegisterChangeNotificationExParams {
    pub module_handle: u32,
    pub _pad0: u32,
    pub module_id: *const NpiModuleId,
    pub object_index: u32,
    pub _pad1: u32,
    pub callback: usize,
    pub initial_notification: u8,
    pub _pad2: [u8; 7],
    pub caller_context: LPVOID,
    pub compartment_scope: u32,
    pub compartment_id: u32,
    pub flags: u32,
    pub _pad3: u32,
    pub notification_handle: *mut HANDLE,
}

/// Verified 40-byte (`0x28`) Win10 RS2+/Win11 `NSI_DEREGISTER_CHANGE_NOTIFICATION_EX`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiDeregisterChangeNotificationExParams {
    pub module_handle: u32,
    pub _pad0: u32,
    pub module_id: *const NpiModuleId,
    pub object_index: u32,
    pub _pad1: u32,
    pub notification_handle: HANDLE,
    pub flags: u32,
    pub _pad2: u32,
}

const _: () = {
    assert!(size_of::<NsiKeyStructDesc>() == 0x10);
    assert!(offset_of!(NsiKeyStructDesc, key_struct) == 0x00);
    assert!(offset_of!(NsiKeyStructDesc, key_struct_length) == 0x08);

    assert!(size_of::<NsiSingleParamDesc>() == 0x18);
    assert!(offset_of!(NsiSingleParamDesc, param_type) == 0x00);
    assert!(offset_of!(NsiSingleParamDesc, param) == 0x08);
    assert!(offset_of!(NsiSingleParamDesc, param_length) == 0x10);
    assert!(offset_of!(NsiSingleParamDesc, param_offset) == 0x14);

    assert!(size_of::<NsiRegisterChangeNotificationExParams>() == 0x48);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, module_handle) == 0x00);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, module_id) == 0x08);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, object_index) == 0x10);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, callback) == 0x18);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, initial_notification) == 0x20);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, caller_context) == 0x28);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, compartment_scope) == 0x30);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, compartment_id) == 0x34);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, flags) == 0x38);
    assert!(offset_of!(NsiRegisterChangeNotificationExParams, notification_handle) == 0x40);

    assert!(size_of::<NsiDeregisterChangeNotificationExParams>() == 0x28);
    assert!(offset_of!(NsiDeregisterChangeNotificationExParams, module_handle) == 0x00);
    assert!(offset_of!(NsiDeregisterChangeNotificationExParams, module_id) == 0x08);
    assert!(offset_of!(NsiDeregisterChangeNotificationExParams, object_index) == 0x10);
    assert!(offset_of!(NsiDeregisterChangeNotificationExParams, notification_handle) == 0x18);
    assert!(offset_of!(NsiDeregisterChangeNotificationExParams, flags) == 0x20);
};

struct Subscription {
    module: NsiModuleKind,
    table: DWORD,
    callback: usize,
    caller_context: usize,
    compartment_scope: u32,
    compartment_id: u32,
    in_flight: usize,
    invoking_threads: Vec<ThreadId>,
}

struct Registry {
    next_handle: usize,
    active: BTreeMap<usize, Subscription>,
    deregistering: BTreeMap<usize, Subscription>,
}

impl Registry {
    fn new() -> Self {
        Self {
            next_handle: HANDLE_TAG_BASE,
            active: BTreeMap::new(),
            deregistering: BTreeMap::new(),
        }
    }

    fn alloc_handle(&mut self) -> Option<usize> {
        let h = self.next_handle;
        let next = h.checked_add(HANDLE_STEP)?;
        self.next_handle = next;
        Some(h)
    }
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::new()));
static DRAIN_CV: Condvar = Condvar::new();

thread_local! {
    static DISPATCH_DEPTH: Cell<usize> = const { Cell::new(0) };
}

fn lock_registry() -> crate::thread::DeferLockGuard<std::sync::MutexGuard<'static, Registry>> {
    crate::thread::defer_lock(&REGISTRY)
}

fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn supports_change_notification(module: NsiModuleKind, table: DWORD) -> bool {
    matches!(
        (module, table),
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE)
            | (
                NsiModuleKind::Ipv4 | NsiModuleKind::Ipv6,
                NSI_IP_COMPARTMENT_TABLE
                    | NSI_IP_INTERFACE_TABLE
                    | NSI_IP_UNICAST_TABLE
                    | NSI_IP_NEIGHBOUR_TABLE
                    | NSI_IP_FORWARD_TABLE
            )
    )
}

unsafe fn resolve_module_and_table(
    module_handle: u32,
    module_ptr: *const NpiModuleId,
    table: DWORD,
) -> Result<NsiModuleKind, DWORD> {
    if module_handle != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if module_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(module_ptr as usize, size_of::<NpiModuleId>(), false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mod_id = module_ptr.read_unaligned();
    if usize::from(mod_id.length) != size_of::<NpiModuleId>() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let module = identify_module(&mod_id).ok_or(ERROR_NOT_SUPPORTED)?;
    if !supports_change_notification(module, table) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(module)
}

fn normalize_compartment(scope: u32, id: u32) -> Result<(u32, u32), DWORD> {
    match scope {
        NSI_COMPARTMENT_SCOPE_UNSPECIFIED => match id {
            NSI_COMPARTMENT_ID_UNSPECIFIED | NSI_COMPARTMENT_ID_DEFAULT => {
                Ok((NSI_COMPARTMENT_SCOPE_DEFAULT, NSI_COMPARTMENT_ID_DEFAULT))
            }
            _ => Err(ERROR_NOT_FOUND),
        },
        NSI_COMPARTMENT_SCOPE_DEFAULT => match id {
            NSI_COMPARTMENT_ID_UNSPECIFIED | NSI_COMPARTMENT_ID_DEFAULT => {
                Ok((NSI_COMPARTMENT_SCOPE_DEFAULT, NSI_COMPARTMENT_ID_DEFAULT))
            }
            _ => Err(ERROR_NOT_FOUND),
        },
        NSI_COMPARTMENT_SCOPE_ALL => match id {
            NSI_COMPARTMENT_ID_UNSPECIFIED | NSI_COMPARTMENT_ID_DEFAULT => {
                Ok((NSI_COMPARTMENT_SCOPE_ALL, id))
            }
            _ => Err(ERROR_NOT_FOUND),
        },
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

struct InFlightGuard {
    handle: usize,
    thread: ThreadId,
    prev_depth: usize,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        DISPATCH_DEPTH.with(|d| d.set(self.prev_depth));
        let mut reg = lock_registry();
        let finished = if let Some(sub) = reg.active.get_mut(&self.handle) {
            release_in_flight(sub, self.thread);
            false
        } else if let Some(sub) = reg.deregistering.get_mut(&self.handle) {
            release_in_flight(sub, self.thread);
            sub.in_flight == 0
        } else {
            false
        };
        if finished {
            reg.deregistering.remove(&self.handle);
        }
        DRAIN_CV.notify_all();
    }
}

fn release_in_flight(sub: &mut Subscription, thread: ThreadId) {
    sub.in_flight = sub.in_flight.saturating_sub(1);
    if let Some(pos) = sub.invoking_threads.iter().position(|&t| t == thread) {
        sub.invoking_threads.swap_remove(pos);
    }
}

unsafe fn invoke_callback_unlocked(
    handle: usize,
    callback: usize,
    caller_context: usize,
    key_bytes: &[u8],
    param_info: Option<(u32, &[u8], u32)>,
    notification: DWORD,
    prev_depth: usize,
) {
    let _guard = InFlightGuard {
        handle,
        thread: std::thread::current().id(),
        prev_depth,
    };
    if !crate::kernel32::threadpool::valid_callback(callback) {
        return;
    }

    // Largest supported NSI key is NsiIpv6ForwardKey (72 bytes).
    let mut key_copy = [0u8; 80];
    let mut key_desc = NsiKeyStructDesc::default();
    if !key_bytes.is_empty() {
        let len = key_bytes.len().min(key_copy.len());
        key_copy[..len].copy_from_slice(&key_bytes[..len]);
        key_desc.key_struct = key_copy.as_mut_ptr().cast();
        key_desc.key_struct_length = len as u32;
    }

    let mut param_copy = [0u8; 64];
    let mut param_desc = NsiSingleParamDesc::default();
    if let Some((param_type, bytes, offset)) = param_info {
        param_desc.param_type = param_type;
        param_desc.param_offset = offset;
        if !bytes.is_empty() {
            let len = bytes.len().min(param_copy.len());
            param_copy[..len].copy_from_slice(&bytes[..len]);
            param_desc.param = param_copy.as_mut_ptr().cast();
            param_desc.param_length = len as u32;
        }
    }

    crate::call_guest8(
        callback,
        caller_context as u64,
        (&mut key_desc as *mut NsiKeyStructDesc) as u64,
        (&mut param_desc as *mut NsiSingleParamDesc) as u64,
        notification as u64,
        0,
        0,
        0,
        0,
    );
}

fn dispatch_table_change(
    module: NsiModuleKind,
    table: DWORD,
    compartment_id: u32,
    notification: DWORD,
    key_bytes: &[u8],
    param_info: Option<(u32, &[u8], u32)>,
) {
    let prev_depth = DISPATCH_DEPTH.with(|d| d.get());
    if prev_depth >= MAX_REENTRY_DEPTH {
        log::warn!(
            "nsi: change137 re-entry depth cap ({MAX_REENTRY_DEPTH}) reached for {module:?} table {table}"
        );
        return;
    }

    // Snapshot matching handle IDs first; re-check each handle before invoking so
    // an earlier callback deregistering a sibling suppresses the sibling cleanly.
    let candidates: Vec<usize> = {
        let reg = lock_registry();
        if reg.active.is_empty() {
            return;
        }
        reg.active
            .iter()
            .filter_map(|(&handle, sub)| {
                let comp_match = sub.compartment_scope == NSI_COMPARTMENT_SCOPE_ALL
                    || compartment_id == 0
                    || sub.compartment_id == compartment_id;
                (sub.module == module && sub.table == table && comp_match).then_some(handle)
            })
            .collect()
    };

    if candidates.is_empty() {
        return;
    }

    let me = std::thread::current().id();
    for handle in candidates {
        let target = {
            let mut reg = lock_registry();
            match reg.active.get_mut(&handle) {
                Some(sub) => {
                    if inaccessible(sub.callback, 1, false).is_some() {
                        None
                    } else {
                        sub.in_flight += 1;
                        sub.invoking_threads.push(me);
                        Some((sub.callback, sub.caller_context))
                    }
                }
                None => None,
            }
        };

        if let Some((callback, caller_context)) = target {
            DISPATCH_DEPTH.with(|d| d.set(prev_depth + 1));
            unsafe {
                invoke_callback_unlocked(
                    handle,
                    callback,
                    caller_context,
                    key_bytes,
                    param_info,
                    notification,
                    prev_depth,
                );
            }
        }
    }
}

fn copy_key_bytes<T: Copy>(val: &T) -> Vec<u8> {
    let mut out = vec![0u8; size_of::<T>()];
    unsafe {
        copy_nonoverlapping((val as *const T).cast::<u8>(), out.as_mut_ptr(), out.len());
    }
    out
}

// ---------------------------------------------------------------------------
// Internal runtime mutation hooks (called AFTER releasing table/settings locks)
// ---------------------------------------------------------------------------

/// Notify subscribers of a guest IPv4 unicast address mutation (`NSI_IP_UNICAST_TABLE`).
/// Callers MUST drop internal locks (`SETTINGS` / `GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv4_unicast(luid: u64, addr: [u8; 4], notification: DWORD) {
    let key = NsiIpv4UnicastKey { luid, addr, pad: 0 };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv4,
        NSI_IP_UNICAST_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IPv6 unicast address mutation (`NSI_IP_UNICAST_TABLE`).
/// Callers MUST drop internal locks (`SETTINGS` / `GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv6_unicast(luid: u64, addr: [u8; 16], notification: DWORD) {
    let key = NsiIpv6UnicastKey { luid, addr };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv6,
        NSI_IP_UNICAST_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IPv4 forward route mutation (`NSI_IP_FORWARD_TABLE`).
/// Callers MUST drop internal locks (`TABLES` / `GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv4_route(
    luid: u64,
    prefix: [u8; 4],
    prefix_len: u8,
    next_hop: [u8; 4],
    notification: DWORD,
) {
    super::notify::route_changed(false);
    dispatch_ipv4_route(luid, prefix, prefix_len, next_hop, notification);
}

/// Server 2003 AddRoute/DeleteRoute flag 2 suppresses the second IP
/// change list, without suppressing the normal route table notification.
pub(in crate::misc) fn notify_ipv4_route_restricted(
    luid: u64,
    prefix: [u8; 4],
    prefix_len: u8,
    next_hop: [u8; 4],
    notification: DWORD,
) {
    super::notify::route_changed(true);
    dispatch_ipv4_route(luid, prefix, prefix_len, next_hop, notification);
}

fn dispatch_ipv4_route(
    luid: u64,
    prefix: [u8; 4],
    prefix_len: u8,
    next_hop: [u8; 4],
    notification: DWORD,
) {
    let key = NsiIpv4ForwardKey {
        unk: 0,
        prefix,
        prefix_len,
        unk2: [0; 3],
        unk3: [0; 3],
        luid,
        luid2: luid,
        next_hop,
        pad: 0,
    };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv4,
        NSI_IP_FORWARD_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IPv6 forward route mutation (`NSI_IP_FORWARD_TABLE`).
/// Callers MUST drop internal locks (`GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv6_route(
    luid: u64,
    prefix: [u8; 16],
    prefix_len: u8,
    next_hop: [u8; 16],
    notification: DWORD,
) {
    let key = NsiIpv6ForwardKey {
        unk: 0,
        prefix,
        prefix_len,
        unk2: [0; 3],
        unk3: [0; 3],
        pad: 0,
        luid,
        luid2: luid,
        next_hop,
    };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv6,
        NSI_IP_FORWARD_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IPv4 neighbor cache mutation (`NSI_IP_NEIGHBOUR_TABLE`).
/// Callers MUST drop internal locks (`TABLES` / `GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv4_neighbour(luid: u64, addr: [u8; 4], notification: DWORD) {
    let key = NsiIpv4NeighbourKey {
        luid,
        luid2: luid,
        addr,
        pad: 0,
    };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv4,
        NSI_IP_NEIGHBOUR_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IPv6 neighbor cache mutation (`NSI_IP_NEIGHBOUR_TABLE`).
/// Callers MUST drop internal locks (`GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ipv6_neighbour(luid: u64, addr: [u8; 16], notification: DWORD) {
    let key = NsiIpv6NeighbourKey {
        luid,
        luid2: luid,
        addr,
    };
    let bytes = copy_key_bytes(&key);
    dispatch_table_change(
        NsiModuleKind::Ipv6,
        NSI_IP_NEIGHBOUR_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &bytes,
        None,
    );
}

/// Notify subscribers of a guest IP interface entry mutation (`NSI_IP_INTERFACE_TABLE`).
/// Callers MUST drop internal locks (`GUEST_NETIO`) before invoking.
pub(in crate::misc) fn notify_ip_interface(ipv6: bool, luid: u64, notification: DWORD) {
    let key = luid.to_le_bytes();
    dispatch_table_change(
        if ipv6 {
            NsiModuleKind::Ipv6
        } else {
            NsiModuleKind::Ipv4
        },
        NSI_IP_INTERFACE_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &key,
        None,
    );
}

/// Notify subscribers of a guest NDIS interface admin-status mutation (`NSI_NDIS_IFINFO_TABLE`).
/// Callers MUST drop internal locks (`SETTINGS`) before invoking.
pub(in crate::misc) fn notify_ndis_interface(luid: u64, admin_status: u32, notification: DWORD) {
    let key = luid.to_le_bytes();
    let val = admin_status.to_le_bytes();
    dispatch_table_change(
        NsiModuleKind::Ndis,
        NSI_NDIS_IFINFO_TABLE,
        NSI_COMPARTMENT_ID_DEFAULT,
        notification,
        &key,
        Some((
            NSI_PARAM_TYPE_RW,
            &val,
            offset_of!(NsiNdisIfinfoRw, admin_status) as u32,
        )),
    );
}

/// Notify subscribers of a guest IP compartment parameter mutation (`NSI_IP_COMPARTMENT_TABLE`).
/// Callers MUST drop internal locks before invoking.
pub(in crate::misc) fn notify_ip_compartment(
    ipv6: bool,
    compartment_id: u32,
    default_ttl: u32,
    notification: DWORD,
) {
    let key = compartment_id.to_le_bytes();
    let val = default_ttl.to_le_bytes();
    dispatch_table_change(
        if ipv6 {
            NsiModuleKind::Ipv6
        } else {
            NsiModuleKind::Ipv4
        },
        NSI_IP_COMPARTMENT_TABLE,
        compartment_id,
        notification,
        &key,
        Some((
            NSI_PARAM_TYPE_RW,
            &val,
            offset_of!(NsiIpCmptRw, default_ttl) as u32,
        )),
    );
}

// ---------------------------------------------------------------------------
// Exported Win64 NSI change notification APIs (column-0 for win32-rt/build.rs)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NsiRegisterChangeNotificationEx(
    params: *mut NsiRegisterChangeNotificationExParams,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(
        params as usize,
        size_of::<NsiRegisterChangeNotificationExParams>(),
        false,
    )
    .is_some()
    {
        return ERROR_NOACCESS;
    }
    let p = params.read_unaligned();

    if p.notification_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(p.notification_handle as usize, size_of::<HANDLE>(), true).is_some() {
        return ERROR_NOACCESS;
    }
    if spans_overlap(
        p.notification_handle as usize,
        size_of::<HANDLE>(),
        params as usize,
        size_of::<NsiRegisterChangeNotificationExParams>(),
    ) || (!p.module_id.is_null()
        && spans_overlap(
            p.notification_handle as usize,
            size_of::<HANDLE>(),
            p.module_id as usize,
            size_of::<NpiModuleId>(),
        ))
    {
        return ERROR_INVALID_PARAMETER;
    }

    // Zero output handle slot early so callers never observe stale garbage on error.
    p.notification_handle.write_unaligned(null_mut());

    if p.callback == 0 || p.flags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !crate::kernel32::threadpool::valid_callback(p.callback) {
        return ERROR_NOACCESS;
    }

    let module = match resolve_module_and_table(p.module_handle, p.module_id, p.object_index) {
        Ok(m) => m,
        Err(code) => return code,
    };
    let (compartment_scope, compartment_id) =
        match normalize_compartment(p.compartment_scope, p.compartment_id) {
            Ok(pair) => pair,
            Err(code) => return code,
        };

    // Check registration, but allow subscribers to tear down an existing
    // notification even if the object DACL has since changed.
    if let Err(code) = super::security215::check_read(module, p.object_index) {
        return code;
    }
    let want_initial = p.initial_notification != 0;
    let prev_depth = DISPATCH_DEPTH.with(|d| d.get());
    if want_initial && prev_depth >= MAX_REENTRY_DEPTH {
        return ERROR_NO_SYSTEM_RESOURCES;
    }

    let me = std::thread::current().id();
    let handle = {
        let mut reg = lock_registry();
        if reg.active.len() + reg.deregistering.len() >= MAX_REGISTRATIONS {
            return ERROR_NO_SYSTEM_RESOURCES;
        }
        let Some(handle) = reg.alloc_handle() else {
            return ERROR_NO_SYSTEM_RESOURCES;
        };
        let mut sub = Subscription {
            module,
            table: p.object_index,
            callback: p.callback,
            caller_context: p.caller_context as usize,
            compartment_scope,
            compartment_id,
            in_flight: usize::from(want_initial),
            invoking_threads: Vec::new(),
        };
        if want_initial {
            sub.invoking_threads.push(me);
        }
        reg.active.insert(handle, sub);
        // A concurrent mutation must never see the subscription before
        // the callback can read its handle.
        p.notification_handle.write_unaligned(handle as HANDLE);
        handle
    };

    if want_initial {
        DISPATCH_DEPTH.with(|d| d.set(prev_depth + 1));
        invoke_callback_unlocked(
            handle,
            p.callback,
            p.caller_context as usize,
            &[],
            None,
            NSI_INITIAL_NOTIFICATION,
            prev_depth,
        );
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NsiRegisterChangeNotification(
    module: *const NpiModuleId,
    table: DWORD,
    callback: usize,
    initial_notification: u8,
    caller_context: LPVOID,
    notification_handle: *mut HANDLE,
) -> DWORD {
    let mut params = NsiRegisterChangeNotificationExParams {
        module_handle: 0,
        _pad0: 0,
        module_id: module,
        object_index: table,
        _pad1: 0,
        callback,
        initial_notification,
        _pad2: [0; 7],
        caller_context,
        compartment_scope: NSI_COMPARTMENT_SCOPE_UNSPECIFIED,
        compartment_id: NSI_COMPARTMENT_ID_UNSPECIFIED,
        flags: 0,
        _pad3: 0,
        notification_handle,
    };
    NsiRegisterChangeNotificationEx(&mut params)
}

pub unsafe extern "win64" fn NsiDeregisterChangeNotificationEx(
    params: *mut NsiDeregisterChangeNotificationExParams,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(
        params as usize,
        size_of::<NsiDeregisterChangeNotificationExParams>(),
        false,
    )
    .is_some()
    {
        return ERROR_NOACCESS;
    }
    let p = params.read_unaligned();
    if p.notification_handle.is_null() || p.flags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let module = match resolve_module_and_table(p.module_handle, p.module_id, p.object_index) {
        Ok(m) => m,
        Err(code) => return code,
    };

    let handle = p.notification_handle as usize;
    let me = std::thread::current().id();
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let matches = reg
        .active
        .get(&handle)
        .is_some_and(|sub| sub.module == module && sub.table == p.object_index);
    if !matches {
        return ERROR_INVALID_PARAMETER;
    }

    let sub = reg.active.remove(&handle).unwrap();
    if sub.in_flight > 0 {
        reg.deregistering.insert(handle, sub);
        // Wait for any OTHER thread currently inside this subscription's callback
        // to return before deregistration completes. Never deadlock on self-deregister.
        while reg
            .deregistering
            .get(&handle)
            .is_some_and(|s| s.invoking_threads.iter().any(|&t| t != me))
        {
            if crate::thread::is_current_terminate_requested() {
                break;
            }
            reg = DRAIN_CV
                .wait_timeout(reg, std::time::Duration::from_millis(5))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    drop(reg);
    drop(_defer);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NsiDeregisterChangeNotification(
    module: *const NpiModuleId,
    table: DWORD,
    notification_handle: HANDLE,
) -> DWORD {
    let mut params = NsiDeregisterChangeNotificationExParams {
        module_handle: 0,
        _pad0: 0,
        module_id: module,
        object_index: table,
        _pad1: 0,
        notification_handle,
        flags: 0,
        _pad2: 0,
    };
    NsiDeregisterChangeNotificationEx(&mut params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{self, Event};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::iphlpapi::{
        self, AddIPAddress, CreateIpForwardEntry, CreateIpForwardEntry2, CreateIpNetEntry,
        CreateIpNetEntry2, CreateUnicastIpAddressEntry, DeleteIPAddress, DeleteIpForwardEntry,
        DeleteIpForwardEntry2, DeleteIpNetEntry, DeleteIpNetEntry2, DeleteUnicastIpAddressEntry,
        FlushIpNetTable, FlushIpNetTable2, GetIpInterfaceEntry, InitializeIpForwardEntry,
        InitializeIpInterfaceEntry, InitializeUnicastIpAddressEntry, SetIfEntry,
        SetIpForwardEntry, SetIpForwardEntry2, SetIpInterfaceEntry, SetIpNetEntry, SetIpNetEntry2,
        SetIpTTL, SetUnicastIpAddressEntry,
    };
    use crate::misc::nsi::interfaces::try_enumerate_host_interfaces;
    use crate::misc::nsi::{
        NsiIpForwardRw, NsiSetAllParameters, MIT_GUID, NPI_MS_IPV4_MODULEID, NPI_MS_IPV6_MODULEID,
        NPI_MS_NDIS_MODULEID, NPI_MS_TCP_MODULEID, NSI_IP_ICMPSTATS_TABLE,
        NSI_NDIS_INDEX_LUID_TABLE, NSI_TCP_ALL_TABLE,
    };
    use crate::types::GUID;
    use std::ptr::null;
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedEvent {
        notification: DWORD,
        key: Vec<u8>,
        param_type: u32,
        param: Vec<u8>,
        param_offset: u32,
    }

    struct Recorder {
        events: Mutex<Vec<RecordedEvent>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
            }
        }

        fn take(&self) -> Vec<RecordedEvent> {
            std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    unsafe extern "win64" fn record_cb(
        ctx: u64,
        key_ptr: u64,
        param_ptr: u64,
        notification: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let rec = &*(ctx as *const Recorder);
        let key_desc = (key_ptr as *const NsiKeyStructDesc).read_unaligned();
        let param_desc = (param_ptr as *const NsiSingleParamDesc).read_unaligned();
        let key = if !key_desc.key_struct.is_null() && key_desc.key_struct_length > 0 {
            std::slice::from_raw_parts(
                key_desc.key_struct.cast::<u8>(),
                key_desc.key_struct_length as usize,
            )
            .to_vec()
        } else {
            Vec::new()
        };
        let param = if !param_desc.param.is_null() && param_desc.param_length > 0 {
            std::slice::from_raw_parts(
                param_desc.param.cast::<u8>(),
                param_desc.param_length as usize,
            )
            .to_vec()
        } else {
            Vec::new()
        };
        rec.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedEvent {
                notification: notification as DWORD,
                key,
                param_type: param_desc.param_type,
                param,
                param_offset: param_desc.param_offset,
            });
        0
    }

    struct SubGuard {
        module: NpiModuleId,
        table: DWORD,
        handle: HANDLE,
    }

    impl Drop for SubGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = NsiDeregisterChangeNotification(&self.module, self.table, self.handle);
                }
            }
        }
    }

    #[test]
    fn change137_exports_registered_and_abi_layouts_verified() {
        let _serial = serial_guard();
        for (name, expected) in [
            (
                "NsiRegisterChangeNotification",
                NsiRegisterChangeNotification as *const (),
            ),
            (
                "NsiRegisterChangeNotificationEx",
                NsiRegisterChangeNotificationEx as *const (),
            ),
            (
                "NsiDeregisterChangeNotification",
                NsiDeregisterChangeNotification as *const (),
            ),
            (
                "NsiDeregisterChangeNotificationEx",
                NsiDeregisterChangeNotificationEx as *const (),
            ),
        ] {
            let ptr = crate::lookup("nsi.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
        assert_eq!(size_of::<NsiRegisterChangeNotificationExParams>(), 0x48);
        assert_eq!(size_of::<NsiDeregisterChangeNotificationExParams>(), 0x28);
        assert_eq!(size_of::<NsiKeyStructDesc>(), 0x10);
        assert_eq!(size_of::<NsiSingleParamDesc>(), 0x18);
    }

    #[test]
    fn register_and_deregister_validation_unaligned_and_guard_pages() {
        let _serial = serial_guard();
        let cb = record_cb as *const () as usize;
        let rec = Recorder::new();
        let ctx = (&rec as *const Recorder).cast_mut().cast();

        let unknown_mod = NpiModuleId {
            length: size_of::<NpiModuleId>() as u16,
            _pad: 0,
            module_type: MIT_GUID,
            guid: GUID {
                data1: 0xDEAD_BEEF,
                data2: 0x9B1A,
                data3: 0x11D4,
                data4: [0x91, 0x23, 0x00, 0x50, 0x04, 0x77, 0x59, 0xBC],
            },
        };
        let bad_len_mod = NpiModuleId {
            length: 8,
            ..NPI_MS_IPV4_MODULEID
        };

        unsafe {
            // Null & invalid parameters
            assert_eq!(NsiRegisterChangeNotificationEx(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiDeregisterChangeNotificationEx(null_mut()), ERROR_INVALID_PARAMETER);

            let mut handle = 0x1234usize as HANDLE;
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    0,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_INVALID_PARAMETER
            );
            assert!(handle.is_null());

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiRegisterChangeNotification(null(), NSI_IP_UNICAST_TABLE, cb, 0, ctx, &mut handle),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &bad_len_mod,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &unknown_mod,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_ICMPSTATS_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_INDEX_LUID_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_TCP_MODULEID,
                    NSI_TCP_ALL_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOT_SUPPORTED
            );

            // Non-zero module handle & bad compartment scope/id
            let mut ex = NsiRegisterChangeNotificationExParams {
                module_handle: 1,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_UNICAST_TABLE,
                _pad1: 0,
                callback: cb,
                initial_notification: 0,
                _pad2: [0; 7],
                caller_context: ctx,
                compartment_scope: 0,
                compartment_id: 0,
                flags: 0,
                _pad3: 0,
                notification_handle: &mut handle,
            };
            assert_eq!(NsiRegisterChangeNotificationEx(&mut ex), ERROR_NOT_SUPPORTED);

            ex.module_handle = 0;
            ex.compartment_scope = 77;
            assert_eq!(NsiRegisterChangeNotificationEx(&mut ex), ERROR_INVALID_PARAMETER);

            ex.compartment_scope = 1;
            ex.compartment_id = 77;
            assert_eq!(NsiRegisterChangeNotificationEx(&mut ex), ERROR_NOT_FOUND);

            // Overlap between output handle slot and params struct
            ex.compartment_id = 1;
            ex.notification_handle = (&mut ex as *mut NsiRegisterChangeNotificationExParams).cast();
            assert_eq!(NsiRegisterChangeNotificationEx(&mut ex), ERROR_INVALID_PARAMETER);

            // Guard-page & read-only page probes (0x4000 ARM64 page stride)
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let second = region.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(second.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), 0);

            assert_eq!(
                NsiRegisterChangeNotificationEx(second.sub(16).cast()),
                ERROR_NOACCESS
            );
            assert_eq!(
                NsiDeregisterChangeNotificationEx(second.sub(8).cast()),
                ERROR_NOACCESS
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    second.sub(8).cast(),
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOACCESS
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    second as usize,
                    0,
                    ctx,
                    &mut handle
                ),
                ERROR_NOACCESS
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    second.sub(4).cast()
                ),
                ERROR_NOACCESS
            );

            assert_ne!(VirtualProtect(second.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot), 0);
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    second.cast()
                ),
                ERROR_NOACCESS
            );
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), 0);

            // Odd-aligned Ex structs, odd-aligned NpiModuleId, and odd-aligned HANDLE slot
            let mut raw_mod = [0xA5u8; size_of::<NpiModuleId>() + 2];
            raw_mod
                .as_mut_ptr()
                .add(1)
                .cast::<NpiModuleId>()
                .write_unaligned(NPI_MS_IPV4_MODULEID);
            let mut raw_handle = [0x5Au8; size_of::<HANDLE>() + 2];
            let out_slot = raw_handle.as_mut_ptr().add(1).cast::<HANDLE>();

            let mut raw_reg = [0xCCu8; size_of::<NsiRegisterChangeNotificationExParams>() + 2];
            let reg_ptr = raw_reg
                .as_mut_ptr()
                .add(1)
                .cast::<NsiRegisterChangeNotificationExParams>();
            reg_ptr.write_unaligned(NsiRegisterChangeNotificationExParams {
                module_handle: 0,
                _pad0: 0,
                module_id: raw_mod.as_ptr().add(1).cast(),
                object_index: NSI_IP_FORWARD_TABLE,
                _pad1: 0,
                callback: cb,
                initial_notification: 0,
                _pad2: [0; 7],
                caller_context: ctx,
                compartment_scope: NSI_COMPARTMENT_SCOPE_ALL,
                compartment_id: 0,
                flags: 0,
                _pad3: 0,
                notification_handle: out_slot,
            });
            assert_eq!(NsiRegisterChangeNotificationEx(reg_ptr), ERROR_SUCCESS);
            assert_eq!((raw_reg[0], raw_reg[raw_reg.len() - 1]), (0xCC, 0xCC));
            assert_eq!((raw_handle[0], raw_handle[raw_handle.len() - 1]), (0x5A, 0x5A));
            let live = out_slot.read_unaligned();
            assert!(!live.is_null());
            assert!(rec.take().is_empty());

            // Forged Win32 Event handle & wrong module/table must be rejected without removing live
            let ev = handles::insert(Arc::new(Event::new(true, false, None)));
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_FORWARD_TABLE, ev),
                ERROR_INVALID_PARAMETER
            );
            assert!(handles::close(ev));
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV6_MODULEID, NSI_IP_FORWARD_TABLE, live),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_UNICAST_TABLE, live),
                ERROR_INVALID_PARAMETER
            );

            // Odd-aligned NsiDeregisterChangeNotificationEx succeeds once, then rejects double-deregister
            let mut raw_dereg = [0x33u8; size_of::<NsiDeregisterChangeNotificationExParams>() + 2];
            let dereg_ptr = raw_dereg
                .as_mut_ptr()
                .add(1)
                .cast::<NsiDeregisterChangeNotificationExParams>();
            dereg_ptr.write_unaligned(NsiDeregisterChangeNotificationExParams {
                module_handle: 0,
                _pad0: 0,
                module_id: raw_mod.as_ptr().add(1).cast(),
                object_index: NSI_IP_FORWARD_TABLE,
                _pad1: 0,
                notification_handle: live,
                flags: 0,
                _pad2: 0,
            });
            assert_eq!(NsiDeregisterChangeNotificationEx(dereg_ptr), ERROR_SUCCESS);
            assert_eq!((raw_dereg[0], raw_dereg[raw_dereg.len() - 1]), (0x33, 0x33));
            assert_eq!(
                NsiDeregisterChangeNotificationEx(dereg_ptr),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn initial_notification_synchronous_and_bounded_capacity() {
        let _serial = serial_guard();
        let cb = record_cb as *const () as usize;
        let rec = Recorder::new();
        let ctx = (&rec as *const Recorder).cast_mut().cast();

        unsafe {
            let mut h = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    1,
                    ctx,
                    &mut h
                ),
                ERROR_SUCCESS
            );
            let _guard = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_UNICAST_TABLE,
                handle: h,
            };
            let events = rec.take();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].notification, NSI_INITIAL_NOTIFICATION);
            assert!(events[0].key.is_empty());
            assert!(events[0].param.is_empty());
            drop(_guard);

            // Fill bounded capacity and verify clean rejection + full recovery on deregister
            let mut handles = Vec::with_capacity(MAX_REGISTRATIONS);
            for _ in 0..MAX_REGISTRATIONS {
                let mut cur = null_mut();
                assert_eq!(
                    NsiRegisterChangeNotification(
                        &NPI_MS_IPV4_MODULEID,
                        NSI_IP_UNICAST_TABLE,
                        cb,
                        0,
                        ctx,
                        &mut cur
                    ),
                    ERROR_SUCCESS
                );
                handles.push(cur);
            }
            let mut extra = 0x9999usize as HANDLE;
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    ctx,
                    &mut extra
                ),
                ERROR_NO_SYSTEM_RESOURCES
            );
            assert!(extra.is_null());

            for cur in handles {
                assert_eq!(
                    NsiDeregisterChangeNotification(
                        &NPI_MS_IPV4_MODULEID,
                        NSI_IP_UNICAST_TABLE,
                        cur
                    ),
                    ERROR_SUCCESS
                );
            }
        }
    }

    #[test]
    fn reentry_self_deregister_peer_deregister_and_cross_thread_drain() {
        let _serial = serial_guard();

        // 1. Self-deregister during synchronous InitialNotification
        struct SelfDeregCtx {
            slot: *mut HANDLE,
            calls: usize,
            dereg_rc: DWORD,
        }
        unsafe extern "win64" fn self_dereg_cb(
            ctx: u64,
            _: u64,
            _: u64,
            notif: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let state = &mut *(ctx as *mut SelfDeregCtx);
            state.calls += 1;
            if notif as DWORD == NSI_INITIAL_NOTIFICATION {
                let h = state.slot.read_unaligned();
                state.dereg_rc =
                    NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_UNICAST_TABLE, h);
            }
            0
        }
        unsafe {
            let mut h = null_mut();
            let mut sd = SelfDeregCtx {
                slot: &mut h,
                calls: 0,
                dereg_rc: 999,
            };
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    self_dereg_cb as *const () as usize,
                    1,
                    (&mut sd as *mut SelfDeregCtx).cast(),
                    &mut h
                ),
                ERROR_SUCCESS
            );
            assert_eq!(sd.calls, 1);
            assert_eq!(sd.dereg_rc, ERROR_SUCCESS);
            // Already deregistered; subsequent mutation must not invoke it and double-dereg fails
            notify_ipv4_unicast(1, [192, 0, 2, 10], NSI_ADD_INSTANCE);
            assert_eq!(sd.calls, 1);
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_UNICAST_TABLE, h),
                ERROR_INVALID_PARAMETER
            );
        }

        // 2. Callback A deregisters sibling B during fanout -> B is suppressed
        struct PeerCtx {
            peer: HANDLE,
            a_calls: usize,
            b_calls: usize,
            dereg_rc: DWORD,
        }
        unsafe extern "win64" fn peer_a_cb(
            ctx: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let st = &mut *(ctx as *mut PeerCtx);
            st.a_calls += 1;
            if !st.peer.is_null() {
                st.dereg_rc = NsiDeregisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    st.peer,
                );
                st.peer = null_mut();
            }
            0
        }
        unsafe extern "win64" fn peer_b_cb(
            ctx: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let st = &mut *(ctx as *mut PeerCtx);
            st.b_calls += 1;
            0
        }
        unsafe {
            let mut pctx = PeerCtx {
                peer: null_mut(),
                a_calls: 0,
                b_calls: 0,
                dereg_rc: 999,
            };
            let mut ha = null_mut();
            let mut hb = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    peer_a_cb as *const () as usize,
                    0,
                    (&mut pctx as *mut PeerCtx).cast(),
                    &mut ha
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    peer_b_cb as *const () as usize,
                    0,
                    (&mut pctx as *mut PeerCtx).cast(),
                    &mut hb
                ),
                ERROR_SUCCESS
            );
            pctx.peer = hb;
            notify_ipv4_route(1, [198, 51, 100, 0], 24, [0; 4], NSI_ADD_INSTANCE);
            assert_eq!(pctx.a_calls, 1);
            assert_eq!(pctx.b_calls, 0);
            assert_eq!(pctx.dereg_rc, ERROR_SUCCESS);
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_FORWARD_TABLE, ha),
                ERROR_SUCCESS
            );
        }

        // 3. Cross-thread deregister blocks until active callback finishes
        struct BlockCtx {
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        unsafe extern "win64" fn block_cb(
            ctx: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let bc = &*(ctx as *const BlockCtx);
            let _ = bc.entered.send(());
            let _ = bc
                .release
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv_timeout(Duration::from_secs(5));
            0
        }
        unsafe {
            let (tx_in, rx_in) = mpsc::channel();
            let (tx_rel, rx_rel) = mpsc::channel();
            let bctx = Arc::new(BlockCtx {
                entered: tx_in,
                release: Mutex::new(rx_rel),
            });
            let mut h = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    block_cb as *const () as usize,
                    0,
                    Arc::as_ptr(&bctx).cast_mut().cast(),
                    &mut h
                ),
                ERROR_SUCCESS
            );
            let h_val = h as usize;
            let producer = std::thread::spawn(move || {
                notify_ipv4_neighbour(1, [192, 0, 2, 55], NSI_ADD_INSTANCE);
            });
            rx_in.recv_timeout(Duration::from_secs(5)).unwrap();

            let (tx_done, rx_done) = mpsc::channel();
            let dereg = std::thread::spawn(move || {
                let rc = NsiDeregisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    h_val as HANDLE,
                );
                let _ = tx_done.send(rc);
            });

            // Deregister must still be waiting while callback is blocked
            assert!(rx_done.recv_timeout(Duration::from_millis(50)).is_err());
            tx_rel.send(()).unwrap();
            assert_eq!(rx_done.recv_timeout(Duration::from_secs(5)).unwrap(), ERROR_SUCCESS);
            producer.join().unwrap();
            dereg.join().unwrap();
        }

        // 4. Recursive mutation re-entry terminates cleanly at MAX_REENTRY_DEPTH
        struct StormCtx {
            calls: usize,
        }
        unsafe extern "win64" fn storm_cb(
            ctx: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let st = &mut *(ctx as *mut StormCtx);
            st.calls += 1;
            notify_ipv4_unicast(1, [192, 0, 2, 99], NSI_PARAMETER_NOTIFICATION);
            0
        }
        unsafe {
            let mut st = StormCtx { calls: 0 };
            let mut h = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    storm_cb as *const () as usize,
                    0,
                    (&mut st as *mut StormCtx).cast(),
                    &mut h
                ),
                ERROR_SUCCESS
            );
            notify_ipv4_unicast(1, [192, 0, 2, 99], NSI_PARAMETER_NOTIFICATION);
            assert_eq!(st.calls, MAX_REENTRY_DEPTH);
            assert_eq!(
                NsiDeregisterChangeNotification(&NPI_MS_IPV4_MODULEID, NSI_IP_UNICAST_TABLE, h),
                ERROR_SUCCESS
            );
        }
    }

    #[test]
    fn real_guest_ip_route_neighbour_interface_compartment_mutations_fire_notifications() {
        let _serial = serial_guard();
        let _token = crate::advapi32::test_admin_token();

        let ifaces = try_enumerate_host_interfaces().unwrap();
        let lo = ifaces.iter().find(|i| i.is_loopback()).unwrap();
        let non_lo = ifaces.iter().find(|i| !i.is_loopback());

        let cb = record_cb as *const () as usize;
        let rec_ucast = Recorder::new();
        let rec_route = Recorder::new();
        let rec_neigh = Recorder::new();
        let rec_cmpt = Recorder::new();
        let rec_ipif = Recorder::new();
        let rec_ndis = Recorder::new();

        unsafe {
            let mut h_ucast = null_mut();
            let mut h_route = null_mut();
            let mut h_neigh = null_mut();
            let mut h_cmpt = null_mut();
            let mut h_ipif = null_mut();
            let mut h_ndis = null_mut();

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    (&rec_ucast as *const Recorder).cast_mut().cast(),
                    &mut h_ucast,
                ),
                ERROR_SUCCESS
            );
            let _g_ucast = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_UNICAST_TABLE,
                handle: h_ucast,
            };

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    cb,
                    0,
                    (&rec_route as *const Recorder).cast_mut().cast(),
                    &mut h_route,
                ),
                ERROR_SUCCESS
            );
            let _g_route = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_FORWARD_TABLE,
                handle: h_route,
            };

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    cb,
                    0,
                    (&rec_neigh as *const Recorder).cast_mut().cast(),
                    &mut h_neigh,
                ),
                ERROR_SUCCESS
            );
            let _g_neigh = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_NEIGHBOUR_TABLE,
                handle: h_neigh,
            };

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    cb,
                    0,
                    (&rec_cmpt as *const Recorder).cast_mut().cast(),
                    &mut h_cmpt,
                ),
                ERROR_SUCCESS
            );
            let _g_cmpt = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_COMPARTMENT_TABLE,
                handle: h_cmpt,
            };

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_INTERFACE_TABLE,
                    cb,
                    0,
                    (&rec_ipif as *const Recorder).cast_mut().cast(),
                    &mut h_ipif,
                ),
                ERROR_SUCCESS
            );
            let _g_ipif = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_INTERFACE_TABLE,
                handle: h_ipif,
            };

            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    cb,
                    0,
                    (&rec_ndis as *const Recorder).cast_mut().cast(),
                    &mut h_ndis,
                ),
                ERROR_SUCCESS
            );
            let _g_ndis = SubGuard {
                module: NPI_MS_NDIS_MODULEID,
                table: NSI_NDIS_IFINFO_TABLE,
                handle: h_ndis,
            };

            // 1. Unicast IPv4: AddIPAddress / DeleteIPAddress + Create/Set/DeleteUnicastIpAddressEntry
            let mut nte_ctx = 0u32;
            let mut nte_inst = 0u32;
            let lo_addr = u32::from_ne_bytes([127, 0, 137, 1]);
            let lo_mask = u32::from_ne_bytes([255, 255, 255, 0]);
            assert_eq!(
                AddIPAddress(lo_addr, lo_mask, lo.index, &mut nte_ctx, &mut nte_inst),
                ERROR_SUCCESS
            );
            assert_eq!(DeleteIPAddress(nte_ctx), ERROR_SUCCESS);

            let mut urow = [0u8; 80];
            InitializeUnicastIpAddressEntry(urow.as_mut_ptr());
            urow[0..2].copy_from_slice(&2u16.to_le_bytes()); // AF_INET
            urow[4..8].copy_from_slice(&[127, 0, 137, 2]);
            urow[32..40].copy_from_slice(&lo.luid().to_le_bytes());
            urow[40..44].copy_from_slice(&lo.index.to_le_bytes());
            urow[60] = 24; // OnLinkPrefixLength
            assert_eq!(CreateUnicastIpAddressEntry(urow.as_ptr()), ERROR_SUCCESS);
            urow[60] = 16;
            assert_eq!(SetUnicastIpAddressEntry(urow.as_ptr()), ERROR_SUCCESS);
            assert_eq!(DeleteUnicastIpAddressEntry(urow.as_ptr()), ERROR_SUCCESS);

            let u_events = rec_ucast.take();
            assert_eq!(u_events.len(), 5);
            assert_eq!(
                u_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![
                    NSI_ADD_INSTANCE,
                    NSI_DELETE_INSTANCE,
                    NSI_ADD_INSTANCE,
                    NSI_PARAMETER_NOTIFICATION,
                    NSI_DELETE_INSTANCE,
                ]
            );
            let k0 = (u_events[0].key.as_ptr() as *const NsiIpv4UnicastKey).read_unaligned();
            assert_eq!((k0.luid, k0.addr), (lo.luid(), [127, 0, 137, 1]));
            let k2 = (u_events[2].key.as_ptr() as *const NsiIpv4UnicastKey).read_unaligned();
            assert_eq!((k2.luid, k2.addr), (lo.luid(), [127, 0, 137, 2]));

            // 2. IPv4 Routes: CreateIpForwardEntry / SetIpForwardEntry / DeleteIpForwardEntry + NsiSetAllParameters
            let mut fwd = [0u32; 14];
            fwd[0] = u32::from_ne_bytes([198, 51, 100, 0]);
            fwd[1] = u32::from_ne_bytes([255, 255, 255, 0]);
            fwd[4] = lo.index;
            fwd[5] = 3; // MIB_IPROUTE_TYPE_DIRECT
            fwd[6] = 3; // MIB_IPROUTE_PROTO_NETMGMT
            fwd[9] = lo.metric().saturating_add(15);
            assert_eq!(CreateIpForwardEntry(fwd.as_ptr().cast()), ERROR_SUCCESS);
            fwd[9] = lo.metric().saturating_add(25);
            assert_eq!(SetIpForwardEntry(fwd.as_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(DeleteIpForwardEntry(fwd.as_ptr().cast()), ERROR_SUCCESS);

            let nsi_rkey = NsiIpv4ForwardKey {
                unk: 0,
                prefix: [203, 0, 113, 0],
                prefix_len: 24,
                unk2: [0; 3],
                unk3: [0; 3],
                luid: lo.luid(),
                luid2: lo.luid(),
                next_hop: [0; 4],
                pad: 0,
            };
            let nsi_rrw = NsiIpForwardRw {
                metric: 19,
                protocol: 3,
                ..Default::default()
            };
            assert_eq!(
                NsiSetAllParameters(
                    1,
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    (&nsi_rkey as *const NsiIpv4ForwardKey).cast(),
                    size_of::<NsiIpv4ForwardKey>() as DWORD,
                    (&nsi_rrw as *const NsiIpForwardRw).cast(),
                    size_of::<NsiIpForwardRw>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NsiSetAllParameters(
                    1,
                    3,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    (&nsi_rkey as *const NsiIpv4ForwardKey).cast(),
                    size_of::<NsiIpv4ForwardKey>() as DWORD,
                    null(),
                    0,
                ),
                ERROR_SUCCESS
            );

            let r_events = rec_route.take();
            assert_eq!(
                r_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![
                    NSI_ADD_INSTANCE,
                    NSI_PARAMETER_NOTIFICATION,
                    NSI_DELETE_INSTANCE,
                    NSI_ADD_INSTANCE,
                    NSI_DELETE_INSTANCE,
                ]
            );
            let rk0 = (r_events[0].key.as_ptr() as *const NsiIpv4ForwardKey).read_unaligned();
            assert_eq!((rk0.luid, rk0.prefix, rk0.prefix_len), (lo.luid(), [198, 51, 100, 0], 24));
            let rk3 = (r_events[3].key.as_ptr() as *const NsiIpv4ForwardKey).read_unaligned();
            assert_eq!((rk3.luid, rk3.prefix, rk3.prefix_len), (lo.luid(), [203, 0, 113, 0], 24));

            // 3. IPv4 Neighbours: Create/Set/DeleteIpNetEntry + FlushIpNetTable
            let mut nrow = [0u8; 24];
            nrow[0..4].copy_from_slice(&lo.index.to_le_bytes());
            nrow[4..8].copy_from_slice(&6u32.to_le_bytes());
            nrow[8..14].copy_from_slice(&[0x02, 0x00, 0x5E, 0x10, 0x20, 0x30]);
            nrow[16..20].copy_from_slice(&[192, 0, 2, 137]);
            nrow[20..24].copy_from_slice(&3u32.to_le_bytes()); // dynamic
            assert_eq!(CreateIpNetEntry(nrow.as_ptr()), ERROR_SUCCESS);
            nrow[13] = 0x31;
            assert_eq!(SetIpNetEntry(nrow.as_ptr()), ERROR_SUCCESS);
            assert_eq!(FlushIpNetTable(lo.index), ERROR_SUCCESS);
            // Re-add static & delete explicitly
            nrow[20..24].copy_from_slice(&4u32.to_le_bytes());
            assert_eq!(CreateIpNetEntry(nrow.as_ptr()), ERROR_SUCCESS);
            assert_eq!(DeleteIpNetEntry(nrow.as_ptr()), ERROR_SUCCESS);

            let n_events = rec_neigh.take();
            assert_eq!(
                n_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![
                    NSI_ADD_INSTANCE,
                    NSI_PARAMETER_NOTIFICATION,
                    NSI_DELETE_INSTANCE,
                    NSI_ADD_INSTANCE,
                    NSI_DELETE_INSTANCE,
                ]
            );
            let nk0 = (n_events[0].key.as_ptr() as *const NsiIpv4NeighbourKey).read_unaligned();
            assert_eq!((nk0.luid, nk0.addr), (lo.luid(), [192, 0, 2, 137]));

            // 4. IPv6 Unicast, Route, and Neighbour mutations
            let rec_u6 = Recorder::new();
            let rec_r6 = Recorder::new();
            let rec_n6 = Recorder::new();
            let mut h_u6 = null_mut();
            let mut h_r6 = null_mut();
            let mut h_n6 = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    cb,
                    0,
                    (&rec_u6 as *const Recorder).cast_mut().cast(),
                    &mut h_u6,
                ),
                ERROR_SUCCESS
            );
            let _g_u6 = SubGuard {
                module: NPI_MS_IPV6_MODULEID,
                table: NSI_IP_UNICAST_TABLE,
                handle: h_u6,
            };
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    cb,
                    0,
                    (&rec_r6 as *const Recorder).cast_mut().cast(),
                    &mut h_r6,
                ),
                ERROR_SUCCESS
            );
            let _g_r6 = SubGuard {
                module: NPI_MS_IPV6_MODULEID,
                table: NSI_IP_FORWARD_TABLE,
                handle: h_r6,
            };
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    cb,
                    0,
                    (&rec_n6 as *const Recorder).cast_mut().cast(),
                    &mut h_n6,
                ),
                ERROR_SUCCESS
            );
            let _g_n6 = SubGuard {
                module: NPI_MS_IPV6_MODULEID,
                table: NSI_IP_NEIGHBOUR_TABLE,
                handle: h_n6,
            };

            let v6_ip: [u8; 16] = [
                0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0x37,
            ];
            let mut u6 = [0u8; 80];
            InitializeUnicastIpAddressEntry(u6.as_mut_ptr());
            u6[0..2].copy_from_slice(&23u16.to_le_bytes()); // AF_INET6
            u6[8..24].copy_from_slice(&v6_ip);
            u6[32..40].copy_from_slice(&lo.luid().to_le_bytes());
            u6[40..44].copy_from_slice(&lo.index.to_le_bytes());
            u6[60] = 64;
            assert_eq!(CreateUnicastIpAddressEntry(u6.as_ptr()), ERROR_SUCCESS);
            u6[60] = 128;
            assert_eq!(SetUnicastIpAddressEntry(u6.as_ptr()), ERROR_SUCCESS);
            assert_eq!(DeleteUnicastIpAddressEntry(u6.as_ptr()), ERROR_SUCCESS);
            let u6_events = rec_u6.take();
            assert_eq!(
                u6_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![NSI_ADD_INSTANCE, NSI_PARAMETER_NOTIFICATION, NSI_DELETE_INSTANCE]
            );
            let k6 = (u6_events[0].key.as_ptr() as *const NsiIpv6UnicastKey).read_unaligned();
            assert_eq!((k6.luid, k6.addr), (lo.luid(), v6_ip));

            let v6_prefix: [u8; 16] = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let mut r6 = [0u8; 104];
            InitializeIpForwardEntry(r6.as_mut_ptr());
            r6[0..8].copy_from_slice(&lo.luid().to_le_bytes());
            r6[8..12].copy_from_slice(&lo.index.to_le_bytes());
            r6[12..14].copy_from_slice(&23u16.to_le_bytes());
            r6[20..36].copy_from_slice(&v6_prefix);
            r6[40] = 32;
            r6[44..46].copy_from_slice(&23u16.to_le_bytes());
            r6[84..88].copy_from_slice(&20u32.to_le_bytes());
            r6[88..92].copy_from_slice(&3u32.to_le_bytes());
            assert_eq!(CreateIpForwardEntry2(r6.as_ptr()), ERROR_SUCCESS);
            r6[84..88].copy_from_slice(&30u32.to_le_bytes());
            assert_eq!(SetIpForwardEntry2(r6.as_ptr()), ERROR_SUCCESS);
            assert_eq!(DeleteIpForwardEntry2(r6.as_ptr()), ERROR_SUCCESS);
            let r6_events = rec_r6.take();
            assert_eq!(
                r6_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![NSI_ADD_INSTANCE, NSI_PARAMETER_NOTIFICATION, NSI_DELETE_INSTANCE]
            );
            let rk6 = (r6_events[0].key.as_ptr() as *const NsiIpv6ForwardKey).read_unaligned();
            assert_eq!((rk6.luid, rk6.prefix, rk6.prefix_len), (lo.luid(), v6_prefix, 32));

            let mut n6 = [0u8; 88];
            n6[0..2].copy_from_slice(&23u16.to_le_bytes());
            n6[8..24].copy_from_slice(&v6_ip);
            n6[28..32].copy_from_slice(&lo.index.to_le_bytes());
            n6[32..40].copy_from_slice(&lo.luid().to_le_bytes());
            n6[40..46].copy_from_slice(&[0x02, 0x00, 0x5E, 0x00, 0x01, 0x37]);
            n6[72..76].copy_from_slice(&6u32.to_le_bytes());
            n6[76..80].copy_from_slice(&5u32.to_le_bytes()); // NlnsReachable -> mutable for flush
            assert_eq!(CreateIpNetEntry2(n6.as_ptr()), ERROR_SUCCESS);
            n6[45] = 0x38;
            n6[76..80].copy_from_slice(&5u32.to_le_bytes()); // NlnsReachable (non-permanent)
            assert_eq!(SetIpNetEntry2(n6.as_ptr()), ERROR_SUCCESS);
            assert_eq!(FlushIpNetTable2(23, lo.index), ERROR_SUCCESS);
            assert_eq!(CreateIpNetEntry2(n6.as_ptr()), ERROR_SUCCESS);
            assert_eq!(DeleteIpNetEntry2(n6.as_ptr()), ERROR_SUCCESS);
            let n6_events = rec_n6.take();
            assert_eq!(
                n6_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![
                    NSI_ADD_INSTANCE,
                    NSI_PARAMETER_NOTIFICATION,
                    NSI_DELETE_INSTANCE,
                    NSI_ADD_INSTANCE,
                    NSI_DELETE_INSTANCE,
                ]
            );
            let nk6 = (n6_events[0].key.as_ptr() as *const NsiIpv6NeighbourKey).read_unaligned();
            assert_eq!((nk6.luid, nk6.addr), (lo.luid(), v6_ip));

            // 5. IPv4 Compartment: SetIpTTL (save & restore via RAII guard)
            struct RestoreTtl(u8);
            impl Drop for RestoreTtl {
                fn drop(&mut self) {
                    iphlpapi::admin::set_ipv4_default_ttl_local(self.0);
                }
            }
            let _restore_ttl = RestoreTtl(iphlpapi::admin::ipv4_default_ttl().unwrap_or(0));
            assert_eq!(SetIpTTL(77), ERROR_SUCCESS);
            let c_events = rec_cmpt.take();
            assert_eq!(c_events.len(), 1);
            assert_eq!(c_events[0].notification, NSI_PARAMETER_NOTIFICATION);
            assert_eq!(c_events[0].key, 1u32.to_le_bytes());
            assert_eq!(c_events[0].param_offset, offset_of!(NsiIpCmptRw, default_ttl) as u32);
            assert_eq!(c_events[0].param, 77u32.to_le_bytes());
            drop(_restore_ttl);
            let _ = rec_cmpt.take();

            // 6. IPv4 IP Interface: SetIpInterfaceEntry (save & restore)
            let mut ifrow = [0u8; 168];
            InitializeIpInterfaceEntry(ifrow.as_mut_ptr());
            ifrow[0..2].copy_from_slice(&2u16.to_le_bytes());
            ifrow[8..16].copy_from_slice(&lo.luid().to_le_bytes());
            assert_eq!(GetIpInterfaceEntry(ifrow.as_mut_ptr()), ERROR_SUCCESS);
            let saved_ifrow = ifrow;
            let orig_mtu = u32::from_le_bytes(ifrow[152..156].try_into().unwrap());
            let next_mtu: u32 = if orig_mtu == 1500 { 1480 } else { 1500 };
            ifrow[152..156].copy_from_slice(&next_mtu.to_le_bytes());
            assert_eq!(SetIpInterfaceEntry(ifrow.as_ptr()), ERROR_SUCCESS);
            let ipif_events = rec_ipif.take();
            assert_eq!(ipif_events.len(), 1);
            assert_eq!(ipif_events[0].notification, NSI_PARAMETER_NOTIFICATION);
            assert_eq!(ipif_events[0].key, lo.luid().to_le_bytes());
            assert_eq!(SetIpInterfaceEntry(saved_ifrow.as_ptr()), ERROR_SUCCESS);
            let _ = rec_ipif.take();

            // 7. NDIS Interface Info: SetIfEntry on non-loopback interface if present
            if let Some(nic) = non_lo {
                let orig_status = if (nic.flags & (libc::IFF_UP as u32)) != 0 {
                    1u32
                } else {
                    2u32
                };
                let toggled = if orig_status == 1 { 2u32 } else { 1u32 };
                let mut mib_if = [0u8; 0x220];
                mib_if[0x200..0x204].copy_from_slice(&nic.index.to_le_bytes());
                mib_if[0x21c..0x220].copy_from_slice(&toggled.to_le_bytes());
                assert_eq!(SetIfEntry(mib_if.as_ptr()), ERROR_SUCCESS);
                mib_if[0x21c..0x220].copy_from_slice(&orig_status.to_le_bytes());
                assert_eq!(SetIfEntry(mib_if.as_ptr()), ERROR_SUCCESS);
                let ndis_events = rec_ndis.take();
                assert_eq!(ndis_events.len(), 2);
                assert_eq!(ndis_events[0].key, nic.luid().to_le_bytes());
                assert_eq!(
                    ndis_events[0].param_offset,
                    offset_of!(NsiNdisIfinfoRw, admin_status) as u32
                );
                assert_eq!(ndis_events[0].param, toggled.to_le_bytes());
                assert_eq!(ndis_events[1].param, orig_status.to_le_bytes());
            }

            // 8. After explicit deregistration, further mutations fire zero callbacks
            drop(_g_u6);
            drop(_g_r6);
            drop(_g_n6);
            drop(_g_ucast);
            drop(_g_route);
            drop(_g_neigh);
            drop(_g_cmpt);
            drop(_g_ipif);
            drop(_g_ndis);

            let mut nte2 = 0u32;
            let mut inst2 = 0u32;
            assert_eq!(
                AddIPAddress(lo_addr, lo_mask, lo.index, &mut nte2, &mut inst2),
                ERROR_SUCCESS
            );
            assert_eq!(DeleteIPAddress(nte2), ERROR_SUCCESS);
            assert!(rec_ucast.take().is_empty());
        }
    }

    #[test]
    fn restricted_and_unrestricted_ipv4_route_mutations_dispatch_callbacks_and_update_generations() {
        let _serial = serial_guard();
        let _token = crate::advapi32::test_admin_token();
        let cb = record_cb as *const () as usize;
        let rec = Recorder::new();

        unsafe {
            let mut h_route = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    cb,
                    0,
                    (&rec as *const Recorder).cast_mut().cast(),
                    &mut h_route,
                ),
                ERROR_SUCCESS
            );
            let _guard = SubGuard {
                module: NPI_MS_IPV4_MODULEID,
                table: NSI_IP_FORWARD_TABLE,
                handle: h_route,
            };

            let (all0, sub0) = super::super::notify::route_generations();
            notify_ipv4_route_restricted(
                0x42,
                [198, 51, 100, 0],
                24,
                [198, 51, 100, 1],
                NSI_ADD_INSTANCE,
            );
            assert_eq!(super::super::notify::route_generations(), (all0 + 1, sub0));

            notify_ipv4_route(
                0x42,
                [198, 51, 100, 0],
                24,
                [0; 4],
                NSI_DELETE_INSTANCE,
            );
            assert_eq!(super::super::notify::route_generations(), (all0 + 2, sub0 + 1));

            let events = rec.take();
            assert_eq!(
                events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![NSI_ADD_INSTANCE, NSI_DELETE_INSTANCE]
            );
            let k0 = (events[0].key.as_ptr() as *const NsiIpv4ForwardKey).read_unaligned();
            assert_eq!(
                (k0.luid, k0.prefix, k0.prefix_len, k0.next_hop),
                (0x42, [198, 51, 100, 0], 24, [198, 51, 100, 1])
            );
            let k1 = (events[1].key.as_ptr() as *const NsiIpv4ForwardKey).read_unaligned();
            assert_eq!(
                (k1.luid, k1.prefix, k1.prefix_len, k1.next_hop),
                (0x42, [198, 51, 100, 0], 24, [0; 4])
            );

            // Real SetIpMultihopRouteEntryToStack vs Create/DeleteIpForwardEntry on loopback.
            let ifaces = try_enumerate_host_interfaces().unwrap();
            let lo = ifaces.iter().find(|i| i.is_loopback()).unwrap();
            let dest = [198, 51, 100, 128];
            let mask = [255, 255, 255, 192];
            let metric = lo.metric().saturating_add(30);

            let build_multihop = |kind: u32, proto: u32, metric1: u32| -> [u8; 76] {
                let words: [u32; 13] = [
                    u32::from_ne_bytes(dest),
                    lo.index,
                    metric1,
                    u32::MAX,
                    u32::MAX,
                    u32::MAX,
                    0,
                    kind,
                    proto,
                    0,
                    u32::from_ne_bytes(mask),
                    u32::MAX,
                    0,
                ];
                let mut buf = [0u8; 76];
                buf[0..4].copy_from_slice(&1u32.to_le_bytes());
                buf[4..8].copy_from_slice(&0u32.to_le_bytes());
                for (i, w) in words.iter().enumerate() {
                    let at = 8 + i * 4;
                    buf[at..at + 4].copy_from_slice(&w.to_le_bytes());
                }
                buf
            };

            let mh_add = build_multihop(3, 3, metric);
            let mh_del = build_multihop(2, 0, 0);
            struct CleanupMultihop([u8; 76]);
            impl Drop for CleanupMultihop {
                fn drop(&mut self) {
                    unsafe {
                        let _ = iphlpapi::SetIpMultihopRouteEntryToStack(self.0.as_ptr());
                    }
                }
            }
            let _cleanup = CleanupMultihop(mh_del);

            let (all1, sub1) = super::super::notify::route_generations();
            assert_eq!(
                iphlpapi::SetIpMultihopRouteEntryToStack(mh_add.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                iphlpapi::SetIpMultihopRouteEntryToStack(mh_del.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(super::super::notify::route_generations(), (all1 + 2, sub1));
            let mh_events = rec.take();
            assert_eq!(
                mh_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![NSI_ADD_INSTANCE, NSI_DELETE_INSTANCE]
            );
            let mk0 = (mh_events[0].key.as_ptr() as *const NsiIpv4ForwardKey).read_unaligned();
            assert_eq!((mk0.luid, mk0.prefix, mk0.prefix_len), (lo.luid(), dest, 26));

            let mut fwd = [0u32; 14];
            fwd[0] = u32::from_ne_bytes(dest);
            fwd[1] = u32::from_ne_bytes(mask);
            fwd[4] = lo.index;
            fwd[5] = 3; // MIB_IPROUTE_TYPE_DIRECT
            fwd[6] = 3; // MIB_IPROUTE_PROTO_NETMGMT
            fwd[9] = metric;
            assert_eq!(CreateIpForwardEntry(fwd.as_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(DeleteIpForwardEntry(fwd.as_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(
                super::super::notify::route_generations(),
                (all1 + 4, sub1 + 2)
            );
            let std_events = rec.take();
            assert_eq!(
                std_events.iter().map(|e| e.notification).collect::<Vec<_>>(),
                vec![NSI_ADD_INSTANCE, NSI_DELETE_INSTANCE]
            );
        }
    }

    #[test]
    fn deregister_drain_wait_is_cancellation_safe_under_terminate_thread() {
        let _serial = serial_guard();
        struct BlockCtx {
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        unsafe extern "win64" fn block_cb(
            ctx: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let bc = &*(ctx as *const BlockCtx);
            let _ = bc.entered.send(());
            let _ = bc
                .release
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv_timeout(Duration::from_secs(5));
            0
        }

        unsafe {
            let (tx_in, rx_in) = mpsc::channel();
            let (tx_rel, rx_rel) = mpsc::channel();
            let bctx = Arc::new(BlockCtx {
                entered: tx_in,
                release: Mutex::new(rx_rel),
            });
            let mut h = null_mut();
            assert_eq!(
                NsiRegisterChangeNotification(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    block_cb as *const () as usize,
                    0,
                    Arc::as_ptr(&bctx).cast_mut().cast(),
                    &mut h
                ),
                ERROR_SUCCESS
            );
            let h_val = h as usize;
            let producer = std::thread::spawn(move || {
                notify_ipv4_neighbour(1, [192, 0, 2, 77], NSI_ADD_INSTANCE);
            });
            rx_in.recv_timeout(Duration::from_secs(5)).unwrap();

            let dereg_obj = crate::thread::spawn(
                Box::new(move || {
                    NsiDeregisterChangeNotification(
                        &NPI_MS_IPV4_MODULEID,
                        NSI_IP_NEIGHBOUR_TABLE,
                        h_val as HANDLE,
                    )
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn deregister thread");
            let h_thread = handles::insert(dereg_obj);

            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !lock_registry().deregistering.contains_key(&h_val) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "deregister thread did not enter drain wait"
                );
                std::thread::yield_now();
            }

            assert_eq!(
                crate::kernel32::threads::TerminateThread(h_thread, 0x5151),
                crate::types::TRUE
            );
            assert!(matches!(
                handles::wait_single_handle(h_thread, Some(Duration::from_secs(5)), false),
                handles::WaitResult::Object(0)
            ));
            assert!(handles::close(h_thread));

            // Registry lock must remain healthy and in-flight callback still tracked until it exits.
            assert!(lock_registry().deregistering.contains_key(&h_val));
            tx_rel.send(()).unwrap();
            producer.join().unwrap();
            assert!(!lock_registry().deregistering.contains_key(&h_val));
        }
    }
}
