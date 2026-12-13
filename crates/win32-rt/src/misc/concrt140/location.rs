//! ConcRT placement hints in the guest's processor topology.
//!
//! The x64 value layout and discriminants follow MSVC 14.16's concrt.h
//! (Concurrency::location). These static methods return a 24-byte class via
//! the first, hidden Win64 argument. The resource ID is the low 32 bits of
//! the ID/pointer union. Initialize its full width for inline comparisons.
//! No pointers into the host threadpool escape as tight scheduler bindings.

use super::resources::allowed_processors;
use std::ffi::c_void;

const SYSTEM: u32 = 0;
const NUMA_NODE: u32 = 1;
const SCHEDULING_NODE: u32 = 2;
const EXECUTION_RESOURCE: u32 = 3;

#[repr(C)]
pub(super) struct Location {
    kind: u32,
    binding_id: u32,
    id: usize,
    binding: *mut c_void,
}

unsafe fn write(out: *mut Location, kind: u32, id: u32) -> *mut Location {
    if !out.is_null() {
        out.write_unaligned(Location {
            kind,
            binding_id: 0,
            id: id as usize,
            binding: std::ptr::null_mut(),
        });
    }
    out
}

pub(super) unsafe extern "win64" fn from_numa_node(out: *mut Location, node: u16) -> *mut Location {
    // Constructing the hint and checking availability are separate operations.
    write(out, NUMA_NODE, node.into())
}

// VC11/12 check the guest NUMA topology during construction, before the
// hidden output object is touched. Later runtimes can defer availability.
pub(in crate::misc) unsafe extern "win64" fn legacy_from_numa_node(
    out: *mut c_void,
    node: u16,
) -> *mut c_void {
    use crate::ucrt::cxx::{throw_concurrency_failure, ConcurrencyFailure};
    let mut highest = 0;
    if crate::kernel32::sysinfo::GetNumaHighestNodeNumber(&mut highest) == 0
        || u32::from(node) > highest
    {
        throw_concurrency_failure(ConcurrencyFailure::InvalidOperation, None);
    }
    from_numa_node(out.cast(), node).cast()
}

pub(super) unsafe extern "win64" fn current_node(out: *mut Location) -> *mut Location {
    // The guest exposes one processor group and one scheduling domain.
    write(out, SCHEDULING_NODE, 0)
}

pub(super) unsafe extern "win64" fn current(out: *mut Location) -> *mut Location {
    // Kernel32 resolves any explicit worker affinity against the current
    // guest process mask. A caller outside the scheduler can obtain a hint
    // that is unavailable to a scheduler with a narrower resource set.
    write(
        out,
        EXECUTION_RESOURCE,
        crate::kernel32::threads::GetCurrentProcessorNumber(),
    )
}

pub(super) unsafe fn available(placement: *const c_void) -> bool {
    if placement.is_null() {
        return false;
    }
    let loc = placement.cast::<Location>();
    // Do not follow an optional tight binding, which is only a cache for
    // the originating scheduler. The high four bits of the type are reserved.
    let kind = std::ptr::addr_of!((*loc).kind).read_unaligned() & 0x0fff_ffff;
    if kind == SYSTEM {
        return true;
    }
    let id = std::ptr::addr_of!((*loc).id).cast::<u32>().read_unaligned();
    match kind {
        NUMA_NODE | SCHEDULING_NODE => id == 0 && allowed_processors() != 0,
        EXECUTION_RESOURCE => allowed_processors() & 1usize.checked_shl(id).unwrap_or(0) != 0,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        current_scheduler_get, current_scheduler_id, current_scheduler_is_available_location,
        scheduler_is_available_location,
    };
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn location_methods_return_complete_unaligned_win64_values() {
        let _: unsafe extern "win64" fn(*mut Location) -> *mut Location = current;
        let _: unsafe extern "win64" fn(*mut Location) -> *mut Location = current_node;
        let _: unsafe extern "win64" fn(*mut Location, u16) -> *mut Location = from_numa_node;
        // Distinct codegen units can emit separate function addresses.
        // Exercise the actual exported entry points with unaligned returns.
        let resolve =
            |name| crate::lookup("concrt140.dll", name).unwrap_or_else(|| panic!("{name}"));
        type Query = unsafe extern "win64" fn(*mut Location) -> *mut Location;
        let current: Query =
            unsafe { std::mem::transmute(resolve("?current@location@Concurrency@@SA?AV12@XZ")) };
        let current_node: Query = unsafe {
            std::mem::transmute(resolve("?_Current_node@location@Concurrency@@SA?AV12@XZ"))
        };
        let from_numa_node: unsafe extern "win64" fn(*mut Location, u16) -> *mut Location = unsafe {
            std::mem::transmute(resolve("?from_numa_node@location@Concurrency@@SA?AV12@G@Z"))
        };
        assert_eq!(size_of::<Location>(), 24);
        assert_eq!(offset_of!(Location, binding_id), 4);
        assert_eq!(offset_of!(Location, id), 8);
        assert_eq!(offset_of!(Location, binding), 16);
        unsafe {
            let mut bytes = [0xa5; 26];
            let out = bytes.as_mut_ptr().add(1).cast::<Location>();
            assert_eq!(from_numa_node(out, u16::MAX), out);
            let value = out.read_unaligned();
            assert_eq!((value.kind, value.id), (NUMA_NODE, u16::MAX as usize));
            assert_eq!(value.binding_id, 0);
            assert!(value.binding.is_null());
            assert!(!available(out.cast()));
            assert_eq!(from_numa_node(out, 0), out);
            assert!(available(out.cast()));
            assert_eq!(current_node(out), out);
            let value = out.read_unaligned();
            assert_eq!((value.kind, value.id), (SCHEDULING_NODE, 0));
            assert_eq!(current(out), out);
            let value = out.read_unaligned();
            assert_eq!(value.kind, EXECUTION_RESOURCE);
            assert!(value.id < crate::process::num_cpus() as usize);
            assert!(available(out.cast()));
            assert_eq!((bytes[0], bytes[25]), (0xa5, 0xa5));
            assert!(current(std::ptr::null_mut()).is_null());
        }
    }

    #[test]
    fn legacy_locations_are_limited_to_vc11_and_newer() {
        let name = "?from_numa_node@location@Concurrency@@SA?AV12@G@Z";
        assert!(crate::lookup("msvcr100.dll", name).is_none());
        for dll in ["msvcr110.dll", "msvcr120.dll"] {
            let address = crate::lookup(dll, name).unwrap();
            assert_ne!(address, crate::lookup("concrt140.dll", name).unwrap());
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut Location, u16) -> *mut Location =
                    std::mem::transmute(address);
                let mut bytes = [0x5du8; 26];
                let out = bytes.as_mut_ptr().add(1).cast::<Location>();
                assert_eq!(ctor(out, 0), out);
                let value = out.read_unaligned();
                assert_eq!((value.kind, value.id), (NUMA_NODE, 0));
                assert_eq!((bytes[0], bytes[25]), (0x5d, 0x5d));
            }
        }
    }

    #[test]
    fn location_query_does_not_attach_or_accept_invalid_resources() {
        std::thread::spawn(|| unsafe {
            let mut out = std::mem::MaybeUninit::<Location>::uninit();
            let loc = current_node(out.as_mut_ptr());
            let placement = loc.cast();
            assert_eq!(current_scheduler_id(), u32::MAX);
            assert_eq!(current_scheduler_is_available_location(placement), 0);
            assert_eq!(current_scheduler_id(), u32::MAX);
            let sched = current_scheduler_get();
            assert_eq!(current_scheduler_is_available_location(placement), 1);
            assert_eq!(scheduler_is_available_location(sched, std::ptr::null()), 0);
            assert_eq!(
                scheduler_is_available_location(std::ptr::null(), placement),
                0
            );
            for (kind, id, expected) in [
                (SYSTEM, 0, 1),
                (NUMA_NODE, 42, 0),
                (SCHEDULING_NODE, 1, 0),
                (EXECUTION_RESOURCE, usize::BITS, 0),
                (EXECUTION_RESOURCE, u32::MAX, 0),
                (42, 0, 0),
            ] {
                write(loc, kind, id);
                assert_eq!(scheduler_is_available_location(sched, placement), expected);
                assert_eq!(current_scheduler_is_available_location(placement), expected);
            }
        })
        .join()
        .unwrap();
    }
}
