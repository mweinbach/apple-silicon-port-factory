//! Process-local namespace notifications and automatic NDR32 handles.
//! ABI from rpcdcep.h and rpcndr.h. An export names an existing local
//! service and its listener snapshot. Never browse an external directory.

use super::{
    binding::{self, Peer, Text},
    endpoint::{self, Interface},
    managers, ndr, server, writable_slot, INVALID_ARG, INVALID_BINDING, OK, OUT_OF_MEMORY,
};
use crate::thread::defer_lock;
use std::sync::Mutex;

const UNKNOWN_IF: i32 = 1717;
const INCOMPLETE_NAME: i32 = 1755;
const ALREADY_EXISTS: i32 = 1760;
const NOT_FOUND: i32 = 1761;
const MAX_ENTRIES: usize = 4096;

type Result<T> = std::result::Result<T, i32>;

struct Entry {
    name: String,
    interface: Interface,
    peers: Vec<Peer>,
}

static EXPORTED: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static AUTO: Mutex<()> = Mutex::new(());

pub(super) unsafe fn notify(syntax: u32, name: *const u16, spec: *const u8, publish: bool) -> i32 {
    let result = (|| {
        binding::namespace(syntax)?;
        let name = u16::read_text(name)?;
        if name.is_empty() {
            return Err(INCOMPLETE_NAME);
        }
        let interface = endpoint::interface(spec)?;
        let peers = if publish {
            if !managers::interfaces()?.contains(&interface) {
                return Err(UNKNOWN_IF);
            }
            server::local_peers()?
        } else {
            Vec::new()
        };
        let mut entries = defer_lock(&EXPORTED);
        let existing = entries
            .iter()
            .position(|entry| entry.interface == interface && entry.name == name);
        if !publish {
            entries.remove(existing.ok_or(NOT_FOUND)?);
        } else if existing.is_some() {
            return Err(ALREADY_EXISTS);
        } else {
            if entries.len() >= MAX_ENTRIES {
                return Err(OUT_OF_MEMORY);
            }
            entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            entries.push(Entry {
                name,
                interface,
                peers,
            });
        }
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

unsafe fn find(spec: usize) -> Result<usize> {
    let requested = endpoint::interface(spec as _)?;
    let registered = managers::interfaces()?;
    let (peer, name) = {
        let entries = defer_lock(&EXPORTED);
        entries
            .iter()
            .filter(|entry| {
                registered.contains(&entry.interface)
                    && endpoint::matches(&entry.interface, &requested, 2)
            })
            .find_map(|entry| {
                entry
                    .peers
                    .iter()
                    .find(|peer| server::available(peer))
                    .map(|peer| (peer.clone(), entry.name.clone()))
            })
            .ok_or(NOT_FOUND)?
    };
    binding::named(&peer, name)
}

pub(super) unsafe fn buffer(stub: usize, size: u32, supplied: usize) -> Result<*mut u8> {
    if ndr::read::<u8>(stub, 56)? == 0 {
        return Err(super::BAD_STUB_DATA);
    }
    if supplied != 0 {
        binding::peer(supplied)?;
        return ndr::stub::get_buffer(stub, size, supplied);
    }

    // The caller's pAutoHandle persists beyond the message. Publish exactly
    // once, only after successfully allocating and installing the buffer.
    let msg = ndr::read::<usize>(stub, 0)?;
    let desc = ndr::read::<usize>(stub, 168)?;
    automatic(desc, &[(stub, 400), (msg, 80)], |handle| {
        ndr::stub::get_buffer(stub, size, handle)
    })
}

/// Reserve a local automatic binding until its first use succeeds. The
/// install closure only prepares storage and must not invoke guest code.
/// Subsequent calls use the caller's retained binding, even after unexport.
pub(super) unsafe fn automatic<T>(
    desc: usize,
    reserved: &[(usize, usize)],
    install: impl FnOnce(usize) -> Result<T>,
) -> Result<T> {
    let spec = ndr::read::<usize>(desc, 0)?;
    let slot = ndr::read::<usize>(desc, 24)?;
    if !writable_slot(slot as *mut usize)
        || [(desc, 152), (spec, 96)]
            .into_iter()
            .chain(reserved.iter().copied())
            .any(|(base, len)| {
                len != 0 && base < slot.saturating_add(8) && slot < base.saturating_add(len)
            })
    {
        return Err(INVALID_ARG);
    }
    let _serial = defer_lock(&AUTO);
    let previous = ndr::read::<usize>(slot, 0)?;
    if previous != 0 {
        binding::peer(previous)?;
        return install(previous);
    }
    let handle = find(spec)?;
    match install(handle) {
        Ok(value) => {
            ndr::stub::set(slot, 0, handle);
            Ok(value)
        }
        Err(e) => {
            binding::discard(handle);
            Err(e)
        }
    }
}

pub(super) unsafe fn exchange(stub: usize, end: usize, auto: usize) -> Result<*mut u8> {
    let owner = ndr::read::<usize>(stub, 0)?;
    let binding = ndr::read::<usize>(owner, 0)?;
    if binding == 0 || ndr::read::<usize>(auto, 0)? != binding {
        return Err(INVALID_BINDING);
    }
    super::transport::exchange_stub(stub, end)
}

#[cfg(test)]
mod tests {
    use super::super as rpc;
    use super::*;

    #[test]
    fn failed_publication_preserves_automatic_handle_and_buffer_slots() {
        unsafe {
            let mut spec = [0u8; 96];
            let base = spec.as_mut_ptr() as usize;
            ndr::stub::set(base, 0, 96u32);
            ndr::stub::set(base, 4, [0xa3u8; 20]);
            ndr::stub::set(base, 24, ndr::convert::NDR32);
            let name: Vec<u16> = "/.:/test\0".encode_utf16().collect();
            assert_eq!(notify(7, name.as_ptr(), spec.as_ptr(), true), 1737);
            assert_eq!(notify(3, name.as_ptr(), spec.as_ptr(), true), UNKNOWN_IF);
            assert_eq!(notify(0, name.as_ptr(), spec.as_ptr(), false), NOT_FOUND);
            let mut msg = [0usize; 10];
            let mut state = [0usize; 50];
            let mut auto = 0usize;
            let desc = [base, 0, 0, (&mut auto as *mut usize) as usize];
            let stub = state.as_mut_ptr() as usize;
            rpc::NdrClientInitialize(msg.as_mut_ptr() as usize, stub, desc.as_ptr() as usize, 0);
            assert_eq!(buffer(stub, 4, 0), Err(NOT_FOUND));
            assert_eq!((auto, msg[2], state[1]), (0, 0, 0));
            let aliases = [(std::ptr::addr_of!(auto) as usize + 7, 1)];
            assert_eq!(
                automatic(desc.as_ptr() as usize, &aliases, Ok),
                Err(INVALID_ARG)
            );
            assert_eq!(auto, 0);
        }
    }
}
