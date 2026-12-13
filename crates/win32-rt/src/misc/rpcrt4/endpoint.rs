//! Process-local endpoint mapper for the ncalrpc descriptor table.
//! Filtering and tuple layout adapted from Wine 12.0-rc2
//! dlls/rpcrt4/rpc_epmap.c (2002 Greg Turner, 2001 Ove Kåven, TransGaming
//! Technologies, 2008 Robert Shearman for CodeWeavers), programs/rpcss/epmp.c
//! (2007 Robert Shearman for CodeWeavers) and include/wine/epm.idl (2006
//! Robert Shearman for CodeWeavers). LGPL-2.1-or-later.
//!
//! The mapper never contacts the host RPC service. Requests snapshot the
//! complete cross product before committing any registration or removal.

use super::binding::{Peer, Text};
use super::*;
use crate::thread::defer_lock;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

const INVALID_ENTRY: i32 = 1751;
const NOT_REGISTERED: i32 = 1753;
const INVALID_VERS_OPTION: i32 = 1756;
const NO_MORE_ENTRIES: i32 = 1772;
const MAX_ENTRIES: usize = 65536;
const MAX_ANNOTATION: usize = 64;

pub(super) type Interface = [u8; 20]; // RPC_IF_ID
type Result<T> = std::result::Result<T, i32>;

pub(super) unsafe fn interface(spec: *const u8) -> Result<Interface> {
    if !readable_slot(spec.cast::<[u8; 96]>()) || spec.cast::<u32>().read_unaligned() != 96 {
        return Err(INVALID_ARG);
    }
    if spec.add(24).cast::<Interface>().read_unaligned() != ndr::convert::NDR32 {
        return Err(1730); // RPC_S_UNSUPPORTED_TRANS_SYN
    }
    Ok(spec.add(4).cast::<Interface>().read_unaligned())
}

fn versions(id: &Interface) -> (u16, u16) {
    (
        u16::from_le_bytes([id[16], id[17]]),
        u16::from_le_bytes([id[18], id[19]]),
    )
}

pub(super) fn matches(registered: &Interface, requested: &Interface, option: u32) -> bool {
    if registered[..16] != requested[..16] {
        return false;
    }
    let a = versions(registered);
    let b = versions(requested);
    match option {
        1 => true,                     // RPC_C_VERS_ALL
        2 => a.0 == b.0 && a.1 >= b.1, // COMPATIBLE
        3 => a == b,                   // EXACT
        4 => a.0 == b.0,               // MAJOR_ONLY
        5 => a <= b,                   // UPTO
        _ => false,
    }
}

// Server registrations may use a stack-allocated vector. These inputs are
// borrowed, so the ownership checks in RpcBindingVectorFree do not apply.
unsafe fn vector(input: *const u8) -> Result<Vec<usize>> {
    let count = ndr::read::<u32>(input as usize, 0).map_err(|_| INVALID_ARG)? as usize;
    if count > MAX_ENTRIES || !accessible(input as usize, (count + 1) * 8, false) {
        return Err(INVALID_ARG);
    }
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(count)
        .map_err(|_| OUT_OF_MEMORY)?;
    for i in 1..=count {
        entries.push(input.cast::<usize>().add(i).read_unaligned());
    }
    Ok(entries)
}

unsafe fn object(input: *const u8) -> Result<Uuid> {
    uuid::inputs([input], ptr::null_mut())
        .map(|[value]| value)
        .ok_or(INVALID_ARG)
}

struct Entry {
    interface: Interface,
    object: Uuid,
    peer: Arc<Peer>,
    annotation: Arc<str>,
}

struct Inquiry {
    entries: std::vec::IntoIter<Arc<Entry>>,
}

#[derive(Default)]
struct Directory {
    entries: Vec<Arc<Entry>>,
    next: u32,
    inquiries: HashMap<usize, Inquiry>,
}

static DIRECTORY: LazyLock<Mutex<Directory>> = LazyLock::new(Default::default);

// Local protocol sequences all refer to this same guest. Keep a stable
// spelling for rendering but compare endpoint keys case-insensitively.
fn key(peer: &Peer) -> String {
    peer.endpoint.to_ascii_lowercase()
}

pub(super) enum Change {
    Replace,
    Append,
    Remove,
}

pub(super) unsafe fn change<T: Text>(
    spec: *const u8,
    bindings: *const u8,
    objects: *const u8,
    annotation: *const T,
    action: Change,
) -> i32 {
    let result = (|| {
        let interface = interface(spec)?;
        let handles = vector(bindings)?;
        let object_ptrs = if objects.is_null() {
            vec![0]
        } else {
            vector(objects)?
        };
        if handles.len() * object_ptrs.len() > MAX_ENTRIES {
            return Err(OUT_OF_MEMORY);
        }
        let mut ids = HashSet::new();
        ids.try_reserve(object_ptrs.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        for address in object_ptrs {
            ids.insert(object(address as _)?);
        }
        let annotation: Arc<str> = {
            let mut text = T::read_text(annotation)?;
            if text.len() >= MAX_ANNOTATION {
                let mut end = MAX_ANNOTATION - 1;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            Arc::from(text)
        };
        let mut peers = Vec::new();
        let mut keys = HashSet::new();
        keys.try_reserve(handles.len()).map_err(|_| OUT_OF_MEMORY)?;
        peers
            .try_reserve_exact(handles.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        for handle in handles {
            let peer = binding::peer(handle)?;
            if peer.endpoint.is_empty() {
                return Err(INVALID_ENTRY);
            }
            if keys.insert(key(&peer)) {
                peers.push(Arc::new(peer));
            }
        }
        if peers.is_empty() || ids.is_empty() {
            return Ok(());
        }
        let mut directory = defer_lock(&DIRECTORY);
        if matches!(action, Change::Remove) {
            let mut found = HashSet::new();
            found
                .try_reserve(peers.len() * ids.len())
                .map_err(|_| OUT_OF_MEMORY)?;
            for entry in &directory.entries {
                if entry.interface == interface && ids.contains(&entry.object) {
                    let name = key(&entry.peer);
                    if keys.contains(&name) {
                        found.insert((entry.object, name));
                    }
                }
            }
            if found.len() != peers.len() * ids.len() {
                return Err(NOT_REGISTERED);
            }
            directory.entries.retain(|e| {
                e.interface != interface
                    || !ids.contains(&e.object)
                    || !keys.contains(&key(&e.peer))
            });
            return Ok(());
        }
        let mut new = Vec::new();
        new.try_reserve_exact(peers.len() * ids.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        for &object in &ids {
            for peer in &peers {
                new.push(Arc::new(Entry {
                    interface,
                    object,
                    peer: peer.clone(),
                    annotation: annotation.clone(),
                }));
            }
        }
        let replaces = |entry: &Arc<Entry>| {
            entry.interface == interface
                && ids.contains(&entry.object)
                && (matches!(action, Change::Replace) || keys.contains(&key(&entry.peer)))
        };
        let retained = directory.entries.iter().filter(|e| !replaces(e)).count();
        if retained + new.len() > MAX_ENTRIES {
            return Err(OUT_OF_MEMORY);
        }
        directory
            .entries
            .try_reserve(new.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        directory.entries.retain(|e| !replaces(e));
        directory.entries.extend(new);
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn resolve(handle: usize, spec: *const u8) -> Result<()> {
    if !binding::peer(handle)?.endpoint.is_empty() {
        return Ok(());
    }
    let requested = interface(spec)?;
    let id = binding::object(handle)?;
    let endpoint = defer_lock(&DIRECTORY)
        .entries
        .iter()
        .find(|e| e.object == id && matches(&e.interface, &requested, 2))
        .map(|e| e.peer.endpoint.clone())
        .ok_or(NOT_REGISTERED)?;
    binding::resolve(handle, id, &endpoint)
}

fn local_mapper(handle: usize) -> Result<()> {
    if handle != 0 {
        binding::peer(handle)?;
        if binding::auth(handle)?.is_some() {
            return Err(CANNOT_SUPPORT);
        }
    }
    Ok(())
}

pub(super) unsafe fn remove(
    mapper: usize,
    interface: *const u8,
    handle: usize,
    obj: *const u8,
) -> i32 {
    let result = (|| {
        local_mapper(mapper)?;
        let id = ndr::read::<Interface>(interface as usize, 0).map_err(|_| INVALID_ARG)?;
        let peer = binding::peer(handle)?;
        let object = object(obj)?;
        let mut directory = defer_lock(&DIRECTORY);
        let old = directory.entries.len();
        directory.entries.retain(|e| {
            e.interface != id
                || e.object != object
                || !e.peer.endpoint.eq_ignore_ascii_case(&peer.endpoint)
        });
        if old == directory.entries.len() {
            return Err(NOT_REGISTERED);
        }
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn begin(
    mapper: usize,
    kind: u32,
    interface: *const u8,
    option: u32,
    obj: *const u8,
    out: *mut usize,
) -> i32 {
    let result = (|| {
        local_mapper(mapper)?;
        if kind > 3 || !writable_slot(out) {
            return Err(INVALID_ARG);
        }
        let filter = if kind & 1 != 0 {
            if !(1..=5).contains(&option) {
                return Err(INVALID_VERS_OPTION);
            }
            Some(ndr::read::<Interface>(interface as usize, 0).map_err(|_| INVALID_ARG)?)
        } else {
            None
        };
        let uuid = if kind & 2 != 0 {
            Some(object(obj)?)
        } else {
            None
        };
        let mut directory = defer_lock(&DIRECTORY);
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(directory.entries.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        entries.extend(
            directory
                .entries
                .iter()
                .filter(|e| {
                    filter
                        .as_ref()
                        .is_none_or(|id| matches(&e.interface, id, option))
                        && uuid.is_none_or(|id| e.object == id)
                })
                .cloned(),
        );
        let next = directory.next.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        directory
            .inquiries
            .try_reserve(1)
            .map_err(|_| OUT_OF_MEMORY)?;
        let id = 0x4550_4d00_0000_0000usize | next as usize;
        directory.next = next;
        directory.inquiries.insert(
            id,
            Inquiry {
                entries: entries.into_iter(),
            },
        );
        out.write_unaligned(id);
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn next<T: Text>(
    id: usize,
    interface: *mut u8,
    handle: *mut usize,
    obj: *mut u8,
    annotation: *mut *mut T,
) -> i32 {
    if !outputs(&[
        (interface as usize, 20),
        (handle as usize, 8),
        (obj as usize, 16),
        (annotation as usize, 8),
    ]) {
        return INVALID_ARG;
    }
    let mut directory = defer_lock(&DIRECTORY);
    let Some(inquiry) = directory.inquiries.get_mut(&id) else {
        return INVALID_ARG;
    };
    let Some(entry) = inquiry.entries.as_slice().first() else {
        return NO_MORE_ENTRIES;
    };
    let mut allocated = ptr::null_mut();
    if !annotation.is_null() {
        let status = put(&mut allocated, &T::encode(&entry.annotation));
        if status != OK {
            return status;
        }
    }
    if !handle.is_null() {
        match binding::local(&entry.peer, false, [0; 16]) {
            Ok(id) => handle.write_unaligned(id),
            Err(e) => {
                if !allocated.is_null() {
                    crate::heap::free(allocated.cast());
                }
                return e;
            }
        }
    }
    if !interface.is_null() {
        interface
            .cast::<Interface>()
            .write_unaligned(entry.interface);
    }
    if !obj.is_null() {
        obj.cast::<Uuid>().write_unaligned(entry.object);
    }
    if !annotation.is_null() {
        annotation.write_unaligned(allocated);
    }
    inquiry.entries.next();
    OK
}

pub(super) unsafe fn done(slot: *mut usize) -> i32 {
    if !readable_slot(slot) || !writable_slot(slot) {
        return INVALID_ARG;
    }
    if defer_lock(&DIRECTORY)
        .inquiries
        .remove(&slot.read_unaligned())
        .is_none()
    {
        return INVALID_ARG;
    }
    slot.write_unaligned(0);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(major: u16, minor: u16) -> [u8; 96] {
        let mut bytes = [0u8; 96];
        bytes[..4].copy_from_slice(&96u32.to_le_bytes());
        bytes[4..20].fill(0x9a);
        bytes[20..22].copy_from_slice(&major.to_le_bytes());
        bytes[22..24].copy_from_slice(&minor.to_le_bytes());
        bytes[24..44].copy_from_slice(&ndr::convert::NDR32);
        bytes
    }

    #[test]
    fn version_matching_compares_words_not_bytes() {
        let id = |x, y| -> Interface { spec(x, y)[4..24].try_into().unwrap() };
        let a = id(3, 256);
        let b = id(3, 255);
        let c = id(4, 0);
        assert!(matches(&a, &c, 1));
        assert!(matches(&a, &b, 2));
        assert!(!matches(&b, &a, 2));
        assert!(!matches(&a, &c, 2));
        assert!(!matches(&a, &b, 3));
        assert!(matches(&b, &b, 3));
        assert!(matches(&b, &a, 4));
        assert!(matches(&b, &c, 5));
        assert!(!matches(&c, &a, 5));
        assert!(!matches(&a, &b, 0));
    }

    #[test]
    fn object_specific_resolution_survives_removal_only_in_open_snapshots() {
        unsafe {
            let server = spec(1, 4);
            let request = spec(1, 1);
            let id = request.as_ptr().add(4);
            let object = [0xab; 16];
            let objects = [1usize, object.as_ptr() as usize];
            let mut source = 0;
            let mut client = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:.[mapper]\0".as_ptr(), &mut source),
                OK
            );
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:\0".as_ptr(), &mut client),
                OK
            );
            let mut raw = [0u8; 25];
            let vector = raw.as_mut_ptr().add(1);
            vector
                .cast::<[usize; 3]>()
                .write_unaligned([2, source, usize::MAX]);
            assert_eq!(
                RpcEpRegisterA(
                    server.as_ptr(),
                    vector,
                    objects.as_ptr().cast(),
                    ptr::null()
                ),
                INVALID_BINDING
            );
            assert_eq!(RpcBindingSetObject(client, object.as_ptr()), OK);
            assert_eq!(
                RpcEpResolveBinding(client, request.as_ptr()),
                NOT_REGISTERED
            );
            vector.cast::<u32>().write_unaligned(1);
            let label = crate::strings::to_wide_z("mapped");
            assert_eq!(
                RpcEpRegisterW(
                    server.as_ptr(),
                    vector,
                    objects.as_ptr().cast(),
                    label.as_ptr()
                ),
                OK
            );
            assert_eq!(RpcBindingSetObject(client, ptr::null()), OK);
            assert_eq!(
                RpcEpResolveBinding(client, request.as_ptr()),
                NOT_REGISTERED
            );
            assert_eq!(RpcBindingSetObject(client, object.as_ptr()), OK);
            assert_eq!(RpcEpResolveBinding(client, request.as_ptr()), OK);
            assert_eq!(binding::peer(client).unwrap().endpoint, "mapper");
            let mut dynamic = ptr::null_mut();
            assert_eq!(I_RpcBindingInqDynamicEndPointA(client, &mut dynamic), OK);
            assert_eq!(binding::component(dynamic).unwrap(), b"mapper");
            assert_eq!(RpcStringFreeA(&mut dynamic), OK);
            let mut inquiry = usize::MAX;
            assert_eq!(
                RpcMgmtEpEltInqBegin(0, 3, id, 6, object.as_ptr(), &mut inquiry),
                INVALID_VERS_OPTION
            );
            assert_eq!(inquiry, usize::MAX);
            assert_eq!(
                RpcMgmtEpEltInqBegin(0, 3, id, 2, object.as_ptr(), &mut inquiry),
                OK
            );
            assert_eq!(
                RpcEpUnregister(server.as_ptr(), vector, objects.as_ptr().cast()),
                OK
            );
            assert_eq!(
                RpcEpUnregister(server.as_ptr(), vector, objects.as_ptr().cast()),
                NOT_REGISTERED
            );
            assert_eq!(RpcBindingFree(&mut source), OK);
            assert_eq!(RpcBindingReset(client), OK);
            assert_eq!(
                RpcEpResolveBinding(client, request.as_ptr()),
                NOT_REGISTERED
            );
            let mut outputs = [0x5a; 22];
            let out = outputs.as_mut_ptr().add(1);
            let mut name = ptr::dangling_mut();
            let mut binding = 0;
            assert_eq!(
                RpcMgmtEpEltInqNextA(inquiry, out, out.cast(), ptr::null_mut(), &mut name),
                INVALID_ARG
            );
            assert_eq!(outputs, [0x5a; 22]);
            assert_eq!(name, ptr::dangling_mut());
            assert_eq!(
                RpcMgmtEpEltInqNextA(inquiry, out, &mut binding, ptr::null_mut(), &mut name),
                OK
            );
            assert_eq!(&outputs[1..21], &server[4..24]);
            assert_eq!((outputs[0], outputs[21]), (0x5a, 0x5a));
            assert_eq!(binding::component(name).unwrap(), b"mapped");
            assert_eq!(RpcStringFreeA(&mut name), OK);
            assert_eq!(binding::render(binding).unwrap(), "ncalrpc:.[mapper]");
            assert_eq!(RpcBindingFree(&mut binding), OK);
            assert_eq!(
                RpcMgmtEpEltInqNextA(inquiry, out, &mut binding, ptr::null_mut(), &mut name),
                NO_MORE_ENTRIES
            );
            assert_eq!(binding, 0);
            assert_eq!(RpcMgmtEpEltInqDone(&mut inquiry), OK);
            assert_eq!(inquiry, 0);
            assert_eq!(RpcMgmtEpEltInqDone(&mut inquiry), INVALID_ARG);
            assert_eq!(RpcBindingFree(&mut client), OK);
        }
    }
}
