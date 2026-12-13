//! Local RpcSm/RpcSs stub memory management. Contracts from Microsoft
//! Learn, RpcSs Memory Management Package and the RpcSm*/RpcSs* entries
//! in rpcndr.h. Win64 signatures checked against MinGW and windows-sys.
//! Wine 12.0-rc2 lists these as stubs in dlls/rpcrt4/rpcrt4.spec.
//!
//! OSF client callback selection adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_stubless.c, Copyright 2001 Ove Kåven, TransGaming
//! Technologies, 2003-2005 Robert Shearman for CodeWeavers.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{
    guest_callback, ndr::stub, writable_slot, NdrOleAllocate, NdrOleFree, NdrRpcSmClientAllocate,
    NdrRpcSmClientFree, RpcSsAllocate, RpcSsFree, BAD_STUB_DATA, INVALID_ARG, OK, OUT_OF_MEMORY,
};
use crate::ucrt::heap::{free as crt_free, malloc};
use std::ffi::c_void;
use std::ptr;

mod environments;
pub(super) use environments::{
    allocate, clear_thread_state, disable, enable, set_thread, thread_handle,
};

const INVALID_BUFFER: i32 = 1784;
const ALLOC: usize = 120; // MIDL_STUB_MESSAGE.pfnAllocate/pfnFree, Win64
type ClientPair = [usize; 2];

const MEMORY_LIST: usize = 312;

#[derive(Clone, Copy)]
struct StubScope {
    message: usize,
    callbacks: ClientPair,
    list: usize,
}

fn rpc_default_pair() -> ClientPair {
    [
        super::NdrRpcSsDefaultAllocate as *const () as usize,
        super::NdrRpcSsDefaultFree as *const () as usize,
    ]
}

pub(super) unsafe fn enable_stub(message: usize) -> Result<(), i32> {
    stub::access(message, MEMORY_LIST + 8, true)?;
    let callbacks = [
        super::builtin_thunk("rpcrt4.dll", "RpcSsAllocate").ok_or(super::CANNOT_SUPPORT)?,
        super::builtin_thunk("rpcrt4.dll", "RpcSsFree").ok_or(super::CANNOT_SUPPORT)?,
    ];
    install_scope(message, callbacks)
}

// The exported entry point supplies the actual PE thunks. Keeping the
// ownership operation independent of the loader also allows native tests
// to use the same callbacks directly on a native-only descriptor.
unsafe fn install_scope(message: usize, callbacks: ClientPair) -> Result<(), i32> {
    stub::access(message, MEMORY_LIST + 8, true)?;
    let scope = StubScope {
        message,
        callbacks: super::ndr::read(message, ALLOC)?,
        list: super::ndr::read(message, MEMORY_LIST)?,
    };
    environments::push_stub(scope)?;
    stub::set(message, ALLOC, callbacks);
    stub::set(message, MEMORY_LIST, 0usize);
    Ok(())
}

pub(super) unsafe fn disable_stub(message: usize) -> Result<(), i32> {
    stub::access(message, MEMORY_LIST + 8, true)?;
    let scope = environments::pop_stub(message)?;
    // All arena blocks, including the stub's temporary MEML chain, ended
    // together. Restore the outer chain before subsequent allocations.
    stub::set(message, ALLOC, scope.callbacks);
    stub::set(message, MEMORY_LIST, scope.list);
    Ok(())
}

fn default_pair() -> ClientPair {
    [malloc as *const () as usize, crt_free as *const () as usize]
}

fn managed_pair() -> ClientPair {
    [
        RpcSsAllocate as *const () as usize,
        RpcSsFree as *const () as usize,
    ]
}

fn ole_pair() -> ClientPair {
    [
        NdrOleAllocate as *const () as usize,
        NdrOleFree as *const () as usize,
    ]
}

fn osf_pair() -> ClientPair {
    [
        NdrRpcSmClientAllocate as *const () as usize,
        NdrRpcSmClientFree as *const () as usize,
    ]
}

#[derive(Clone, Copy)]
enum Client {
    Crt,
    Managed,
    Supplied(ClientPair),
}

impl Client {
    fn pair(self) -> ClientPair {
        match self {
            Self::Crt => default_pair(),
            Self::Managed => managed_pair(),
            Self::Supplied(pair) => pair,
        }
    }
}

fn builtins() -> [(&'static str, [&'static str; 2], ClientPair); 5] {
    [
        (
            "rpcrt4.dll",
            ["NdrRpcSsDefaultAllocate", "NdrRpcSsDefaultFree"],
            rpc_default_pair(),
        ),
        ("rpcrt4.dll", ["NdrOleAllocate", "NdrOleFree"], ole_pair()),
        ("rpcrt4.dll", ["RpcSsAllocate", "RpcSsFree"], managed_pair()),
        (
            "rpcrt4.dll",
            ["NdrRpcSmClientAllocate", "NdrRpcSmClientFree"],
            osf_pair(),
        ),
        ("ucrtbase.dll", ["malloc", "free"], default_pair()),
    ]
}

fn native(target: usize, index: usize) -> bool {
    builtins().iter().any(|(_, _, pair)| pair[index] == target)
}

// Runtime-selected callbacks use the same addresses as GetProcAddress
// when their built-in DLL is loaded. Swapped-out custom callbacks retain
// the exact identities supplied by the caller.
fn publish(mut pair: ClientPair, prefer_thunks: bool) -> ClientPair {
    for (index, target) in pair.iter_mut().enumerate() {
        let Some((dll, names, _)) = builtins()
            .into_iter()
            .find(|(_, _, native)| native[index] == *target)
        else {
            continue;
        };
        if prefer_thunks {
            if let Some(thunk) = super::builtin_thunk(dll, names[index]) {
                *target = thunk;
                continue;
            }
        }
        crate::register_native_va(*target as u64, *target);
    }
    pair
}

pub(super) unsafe fn sm_allocate(size: usize, status: *mut i32) -> *mut c_void {
    if !writable_slot(status) {
        return ptr::null_mut();
    }
    match allocate(size) {
        Ok(block) => {
            status.write_unaligned(OK);
            block
        }
        Err(error) => {
            status.write_unaligned(error);
            ptr::null_mut()
        }
    }
}

pub(super) unsafe fn sm_thread_handle(status: *mut i32) -> usize {
    if !writable_slot(status) {
        return 0;
    }
    let handle = thread_handle();
    status.write_unaligned(OK);
    handle
}

pub(super) fn free(node: *mut c_void) -> Result<(), i32> {
    if node.is_null() {
        return Ok(());
    }
    environments::check_or_mark(node as usize, 0, true)
}

// A Win64 caller may pass a synthetic GetProcAddress thunk instead of
// the native address returned from a previous swap. Admit only the exact
// allocator or deallocator for the requested slot. Never dispatch an
// arbitrary built-in PE address through call_guest8.
fn resolve(target: usize, index: usize) -> Option<usize> {
    if target == 0 {
        return None;
    }
    if native(target, index) || guest_callback(target) {
        return Some(target);
    }
    for (dll, names, pair) in builtins() {
        if super::builtin_thunk(dll, names[index]) == Some(target) {
            return Some(pair[index]);
        }
    }
    None
}

pub(super) fn valid_free_callback(target: usize) -> bool {
    resolve(target, 1).is_some()
}

fn checked_pair([alloc, free]: ClientPair) -> Result<ClientPair, i32> {
    let alloc = resolve(alloc, 0).ok_or(INVALID_ARG)?;
    let free = resolve(free, 1).ok_or(INVALID_ARG)?;
    // Installing the client dispatch functions as their own hooks would
    // recurse, including when installed through an export thunk.
    if alloc == osf_pair()[0] || free == osf_pair()[1] {
        return Err(INVALID_ARG);
    }
    if native(alloc, 0)
        && native(free, 1)
        && ((alloc == managed_pair()[0]) != (free == managed_pair()[1]))
    {
        return Err(INVALID_ARG);
    }
    Ok([alloc, free])
}

pub(super) fn set_client(alloc: usize, free: usize) -> Result<(), i32> {
    // Swap must return the exact identities originally supplied by callers.
    checked_pair([alloc, free])?;
    environments::replace_client([alloc, free])?;
    Ok(())
}

pub(super) unsafe fn swap_client(
    alloc: usize,
    free: usize,
    old_alloc: *mut usize,
    old_free: *mut usize,
) -> Result<(), i32> {
    if !writable_slot(old_alloc)
        || !writable_slot(old_free)
        || (old_alloc as usize).abs_diff(old_free as usize) < size_of::<usize>()
    {
        return Err(INVALID_ARG);
    }
    checked_pair([alloc, free])?;
    let previous = environments::replace_client([alloc, free])?;
    let pair = publish(previous.pair(), !matches!(previous, Client::Supplied(_)));
    old_alloc.write_unaligned(pair[0]);
    old_free.write_unaligned(pair[1]);
    Ok(())
}

pub(super) unsafe fn set_client_osf(message: *mut u8) -> Result<(), i32> {
    // NdrRpcSmSetClientToOsf in Wine describes this selection under #if 0
    // because its client callbacks are unimplemented.
    stub::access(message as usize, ALLOC + size_of::<ClientPair>(), true)?;
    // As specified by Microsoft Learn for MIDL [enable_allocate], an OSF
    // client keeps its ordinary MIDL callbacks while the package is disabled.
    if thread_handle() == 0 {
        let user = super::ndr::read::<ClientPair>(message as usize, ALLOC)?;
        if user != [0, 0] {
            storage_callbacks(user[0], user[1])?;
            publish(user, false);
            return Ok(());
        }
    }
    let pair = publish(osf_pair(), true);
    stub::set(message as usize, ALLOC, pair);
    Ok(())
}

// Resolve both callbacks together for storage (such as a dynamic MES
// buffer) whose lifetime can cross a change of allocator.
pub(super) fn storage_callbacks(alloc: usize, free: usize) -> Result<ClientPair, i32> {
    let mut alloc = resolve(alloc, 0).ok_or(BAD_STUB_DATA)?;
    let mut free = resolve(free, 1).ok_or(BAD_STUB_DATA)?;
    let osf = osf_pair();
    if alloc == osf[0] || free == osf[1] {
        let client = environments::client();
        if alloc == osf[0] {
            alloc = client[0];
        }
        if free == osf[1] {
            free = client[1];
        }
    }
    checked_pair([alloc, free]).map_err(|_| BAD_STUB_DATA)
}

fn active_callback(target: usize, index: usize) -> Result<usize, i32> {
    let target = resolve(target, index).ok_or(BAD_STUB_DATA)?;
    if target != osf_pair()[index] {
        return Ok(target);
    }
    let current = environments::client()[index];
    resolve(current, index)
        .filter(|&address| address != osf_pair()[index])
        .ok_or(BAD_STUB_DATA)
}

// A deferred record may need several allocations before publication.
// Restrict this transactional path to tracked, non-reentrant allocators.
pub(super) fn local_storage_callbacks([alloc, free]: ClientPair) -> Result<ClientPair, i32> {
    let pair = storage_callbacks(alloc, free)?;
    if !native(pair[0], 0) || !native(pair[1], 1) {
        return Err(super::CANNOT_SUPPORT);
    }
    Ok(pair)
}

pub(super) fn local_deallocator(target: usize) -> Result<usize, i32> {
    let free = active_callback(target, 1)?;
    native(free, 1).then_some(free).ok_or(super::CANNOT_SUPPORT)
}

pub(super) unsafe fn alloc_callback(target: usize, size: usize) -> Result<usize, i32> {
    let target = active_callback(target, 0)?;
    if target == managed_pair()[0] {
        Ok(allocate(size)? as usize)
    } else if target == ole_pair()[0] {
        Ok(NdrOleAllocate(size) as usize)
    } else if target == rpc_default_pair()[0] {
        Ok(super::NdrRpcSsDefaultAllocate(size) as usize)
    } else if target == default_pair()[0] {
        Ok(malloc(size) as usize)
    } else if guest_callback(target) {
        // No registry lock or mutable session survives a guest callback.
        Ok(crate::call_guest8(target, size as u64, 0, 0, 0, 0, 0, 0, 0) as usize)
    } else {
        Err(BAD_STUB_DATA)
    }
}

// The caller must still check access to the requested bytes. A private
// guest allocator gives us no way to inspect the allocation's true size.
pub(super) unsafe fn check_block(target: usize, block: usize, minimum: usize) -> Result<(), i32> {
    let target = active_callback(target, 1)?;
    if target == managed_pair()[1] {
        environments::check_or_mark(block, minimum, false).map_err(|_| INVALID_BUFFER)
    } else if target == ole_pair()[1]
        || target == default_pair()[1]
        || target == rpc_default_pair()[1]
    {
        let size = crate::heap::size_in(
            crate::heap::process_heap(),
            crate::heap::HEAP_NO_SERIALIZE,
            block as *const c_void,
        );
        size.is_some_and(|n| n >= minimum)
            .then_some(())
            .ok_or(INVALID_BUFFER)
    } else if guest_callback(target) {
        Ok(())
    } else {
        Err(BAD_STUB_DATA)
    }
}

pub(super) unsafe fn free_callback(target: usize, memory: usize) -> Result<(), i32> {
    let target = active_callback(target, 1)?;
    let node = memory as *mut c_void;
    if target == managed_pair()[1] {
        return free(node);
    }
    if target == ole_pair()[1] || target == default_pair()[1] || target == rpc_default_pair()[1] {
        if !node.is_null() {
            check_block(target, memory, 0).map_err(|_| BAD_STUB_DATA)?;
        }
        if target == ole_pair()[1] {
            NdrOleFree(node);
        } else if target == rpc_default_pair()[1] {
            super::NdrRpcSsDefaultFree(node);
        } else {
            crt_free(node);
        }
    } else if guest_callback(target) {
        crate::call_guest8(target, memory as u64, 0, 0, 0, 0, 0, 0, 0);
    } else {
        return Err(BAD_STUB_DATA);
    }
    Ok(())
}

pub(super) unsafe fn client_allocate(size: usize) -> Result<*mut c_void, i32> {
    let address = alloc_callback(osf_pair()[0], size)?;
    if address != 0 {
        stub::access(address, size.max(1), true)?;
    }
    Ok(address as *mut c_void)
}

pub(super) unsafe fn client_free(node: *mut c_void) -> Result<(), i32> {
    free_callback(osf_pair()[1], node as usize)
}

#[cfg(test)]
mod tests;
