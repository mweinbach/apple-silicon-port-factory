//! Process-local RPC interface and manager entry-point vector metadata.
//! Registration, manager selection and wildcard removal follow Microsoft's
//! Registering Interfaces, RpcServerInqIf and RpcServerUnregisterIfEx.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/rpc_server.c, Copyright 2001
//! Ove Kåven, TransGaming Technologies, 2004 Filip Navara and 2006-2008
//! Robert Shearman for CodeWeavers, and tools/widl/server.c, Copyright
//! 2005-2006 Eric Kohl. LGPL-2.1-or-later.
//!
//! Neither registration nor lookup invokes a manager. There are no local
//! server call frames, listeners or server context handles in this registry.

use super::{ndr, writable_slot, Uuid, CANNOT_SUPPORT, INVALID_ARG, OK, OUT_OF_MEMORY};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, LazyLock, Mutex};

const TYPE_ALREADY_REGISTERED: i32 = 1712;
const UNKNOWN_MGR_TYPE: i32 = 1716;
const UNKNOWN_IF: i32 = 1717;
const UNSUPPORTED_TRANS_SYN: i32 = 1730;
const SERVER_INTERFACE_SIZE: usize = 96;
const MAX_METHODS: usize = 1 << 16; // NDR procedure number is a USHORT.

type InterfaceId = [u8; 20]; // UUID, major, minor
type Key = (InterfaceId, Uuid);
type Result<T> = std::result::Result<T, i32>;
type Registry = HashMap<Key, Arc<Registration>>;
static REGISTERED: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

unsafe fn field<T: Copy>(base: usize, offset: usize) -> Result<T> {
    ndr::read(base, offset).map_err(|_| INVALID_ARG)
}

unsafe fn readable(address: usize, bytes: usize) -> Result<()> {
    ndr::stub::access(address, bytes, false).map_err(|_| INVALID_ARG)?;
    if crate::heap::size(address as _).is_some_and(|len| len < bytes) {
        return Err(INVALID_ARG);
    }
    Ok(())
}

unsafe fn interface(spec: usize) -> Result<InterfaceId> {
    readable(spec, SERVER_INTERFACE_SIZE)?;
    if field::<u32>(spec, 0)? as usize != SERVER_INTERFACE_SIZE {
        return Err(INVALID_ARG);
    }
    field(spec, 4)
}

unsafe fn manager(uuid: *const u8) -> Result<Uuid> {
    if uuid.is_null() {
        return Ok([0; 16]);
    }
    readable(uuid as usize, 16)?;
    field(uuid as usize, 0)
}

// The caller still owns the actual EPV and dispatch vectors. Save a
// validated snapshot to recognize stale or substituted entries on query.
// A registration never makes guest or host code callable by address.
struct Entries {
    base: usize,
    heap: bool,
    methods: Vec<usize>,
}

impl Entries {
    unsafe fn capture(base: usize, count: usize) -> Result<Self> {
        readable(base, count * 8)?;
        let mut methods = Vec::new();
        methods
            .try_reserve_exact(count)
            .map_err(|_| OUT_OF_MEMORY)?;
        for i in 0..count {
            let target = field(base, i * 8)?;
            if !crate::unwind::is_validated_guest_callback_target(target) {
                return Err(INVALID_ARG);
            }
            methods.push(target);
        }
        Ok(Self {
            base,
            heap: crate::heap::size(base as _).is_some(),
            methods,
        })
    }

    unsafe fn live(&self) -> bool {
        let bytes = self.methods.len() * 8;
        if self.heap && !crate::heap::size(self.base as _).is_some_and(|len| len >= bytes) {
            return false;
        }
        if ndr::stub::access(self.base, bytes, false).is_err() {
            return false;
        }
        self.methods.iter().enumerate().all(|(i, &target)| {
            field::<usize>(self.base, i * 8) == Ok(target)
                && crate::unwind::is_validated_guest_callback_target(target)
        })
    }
}

struct Registration {
    dispatch: Entries,
    epv: Entries,
}

impl Registration {
    unsafe fn load(spec: usize, ty: Uuid, explicit: usize) -> Result<Self> {
        if field::<InterfaceId>(spec, 24)? != ndr::convert::NDR32 {
            return Err(UNSUPPORTED_TRANS_SYN);
        }
        if field::<u32>(spec, 88)? != 0 {
            return Err(CANNOT_SUPPORT); // Only the ordinary NDR32 interface layout.
        }
        let table = field(spec, 48)?;
        readable(table, 24)?;
        let count = field::<u32>(table, 0)? as usize;
        if !(1..=MAX_METHODS).contains(&count) {
            return Err(INVALID_ARG);
        }
        let dispatch = Entries::capture(field(table, 8)?, count)?;
        let mut address = explicit;
        if address == 0 {
            if ty != [0; 16] {
                return Err(INVALID_ARG);
            }
            address = field(spec, 72)?; // DefaultManagerEpv
            if address == 0 {
                // Interpreted stubs place their default SERVER_ROUTINE
                // vector in MIDL_SERVER_INFO.DispatchTable (WIDL server.c).
                let info = field(spec, 80)?;
                readable(info, 16)?;
                address = field(info, 8)?;
            }
        }
        let epv = Entries::capture(address, count)?;
        Ok(Self { dispatch, epv })
    }

    unsafe fn live(&self) -> bool {
        self.dispatch.live() && self.epv.live()
    }
}

// Inspect guest memory and loader mappings outside the registry lock.
// A concurrent unregister/re-register can replace an entry in the interim.
// Use the Arc identity to avoid removing its replacement.
unsafe fn get(key: &Key) -> Result<Arc<Registration>> {
    loop {
        let entry = {
            let registry = defer_lock(&REGISTERED);
            match registry.get(key) {
                Some(entry) => Arc::clone(entry),
                None if registry.keys().any(|(id, _)| *id == key.0) => {
                    return Err(UNKNOWN_MGR_TYPE)
                }
                None => return Err(UNKNOWN_IF),
            }
        };
        let live = entry.live();
        let mut registry = defer_lock(&REGISTERED);
        if !registry
            .get(key)
            .is_some_and(|stored| Arc::ptr_eq(stored, &entry))
        {
            continue;
        }
        if live {
            return Ok(entry);
        }
        registry.remove(key);
    }
}

pub(super) unsafe fn register(
    spec: *const u8,
    ty: *const u8,
    epv: *const c_void,
    flags: u32,
    max_rpc_size: u32,
    callback: usize,
    security: *const c_void,
) -> i32 {
    let result = (|| {
        // MaxCalls applies only to auto-listen, which is not available.
        // Refuse any requested access policy or incoming data enforcement.
        if flags != 0 || max_rpc_size != u32::MAX || callback != 0 || !security.is_null() {
            return Err(CANNOT_SUPPORT);
        }
        let key = (interface(spec as usize)?, manager(ty)?);
        let entry = Arc::new(Registration::load(spec as usize, key.1, epv as usize)?);
        if get(&key).is_ok() {
            return Err(TYPE_ALREADY_REGISTERED);
        }
        let mut registry = defer_lock(&REGISTERED);
        if registry.contains_key(&key) {
            return Err(TYPE_ALREADY_REGISTERED);
        }
        registry.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        registry.insert(key, entry);
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn inquire(spec: *const u8, ty: *const u8, output: *mut *mut c_void) -> i32 {
    let result = (|| {
        if !writable_slot(output) {
            return Err(INVALID_ARG);
        }
        let key = (interface(spec as usize)?, manager(ty)?);
        let registration = get(&key)?;
        output.write_unaligned(registration.epv.base as _);
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn unregister(spec: *const u8, ty: *const u8) -> i32 {
    let result = (|| {
        let interface_id = (!spec.is_null())
            .then(|| interface(spec as usize))
            .transpose()?;
        let type_id = (!ty.is_null()).then(|| manager(ty)).transpose()?;
        // A NULL type matches all managers. An explicit nil UUID selects
        // only the default type. The EPVs themselves remain caller-owned.
        let mut registry = defer_lock(&REGISTERED);
        registry.retain(|(id, uuid), _| {
            interface_id.is_some_and(|wanted| *id != wanted)
                || type_id.is_some_and(|wanted| *uuid != wanted)
        });
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

#[cfg(test)]
mod tests {
    use super::super as rpc;
    use super::*;
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
    };
    use ndr::stub::set;
    use std::ptr;

    struct Fixture {
        code: usize,
        spec: [u8; 98],
        table: [usize; 3],
        dispatch: [usize; 2],
        standard: [usize; 2],
        custom: [usize; 2],
        info: [usize; 8],
    }

    impl Fixture {
        unsafe fn new(minor: u16) -> Box<Self> {
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            let mut f = Box::new(Self {
                code,
                spec: [0; 98],
                table: [2, 0, 0],
                dispatch: [code, code + 16],
                standard: [code + 32, code + 48],
                custom: [code + 64, code + 80],
                info: [0; 8],
            });
            f.table[1] = f.dispatch.as_ptr() as usize;
            f.info[1] = f.standard.as_ptr() as usize;
            let s = f.spec.as_mut_ptr().add(1) as usize;
            set(s, 0, 96u32);
            set(s, 4, [0x8au8; 16]);
            set(s, 20, [7u16, minor]);
            set(s, 24, ndr::convert::NDR32);
            set(s, 48, f.table.as_ptr() as usize);
            set(s, 72, f.standard.as_ptr() as usize);
            f
        }

        fn spec(&self) -> *const u8 {
            self.spec.as_ptr().wrapping_add(1)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                rpc::RpcServerUnregisterIfEx(self.spec(), ptr::null(), 0);
                virtual_free(self.code, 0, MEM_RELEASE).unwrap();
            }
        }
    }

    #[test]
    fn managers_are_selected_by_interface_version_and_type() {
        unsafe {
            let a = Fixture::new(1);
            let b = Fixture::new(2);
            let t = [0xbdu8; 16];
            let nil = [0u8; 16];
            let mut storage = [0x88u8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let custom = a.custom.as_ptr().cast();
            assert_eq!(rpc::RpcServerInqIf(a.spec(), ptr::null(), out), UNKNOWN_IF);
            assert_eq!(storage, [0x88; 10]);
            assert_eq!(
                rpc::RpcServerRegisterIf(a.spec(), ptr::null(), ptr::null()),
                OK
            );
            assert_eq!(
                rpc::RpcServerRegisterIf(a.spec(), nil.as_ptr(), ptr::null()),
                TYPE_ALREADY_REGISTERED
            );
            assert_eq!(
                rpc::RpcServerInqIf(a.spec(), t.as_ptr(), out),
                UNKNOWN_MGR_TYPE
            );
            assert_eq!(
                rpc::RpcServerRegisterIfEx(a.spec(), t.as_ptr(), custom, 0, 11, 0),
                OK
            );
            assert_eq!(
                rpc::RpcServerRegisterIf3(
                    b.spec(),
                    t.as_ptr(),
                    custom,
                    0,
                    17,
                    u32::MAX,
                    0,
                    ptr::null()
                ),
                OK
            );
            let copied = a.spec;
            assert_eq!(
                rpc::RpcServerInqIf(copied.as_ptr().add(1), nil.as_ptr(), out),
                OK
            );
            assert_eq!(out.read_unaligned() as usize, a.standard.as_ptr() as usize);
            assert_eq!(rpc::RpcServerInqIf(a.spec(), t.as_ptr(), out), OK);
            assert_eq!(out.read_unaligned().cast_const(), custom);
            assert_eq!(rpc::RpcServerUnregisterIfEx(a.spec(), nil.as_ptr(), 1), OK);
            assert_eq!(
                rpc::RpcServerInqIf(a.spec(), ptr::null(), out),
                UNKNOWN_MGR_TYPE
            );
            assert_eq!(rpc::RpcServerInqIf(b.spec(), t.as_ptr(), out), OK);
            assert_eq!(rpc::RpcServerUnregisterIfEx(ptr::null(), t.as_ptr(), 0), OK);
            for spec in [a.spec(), b.spec()] {
                assert_eq!(rpc::RpcServerInqIf(spec, t.as_ptr(), out), UNKNOWN_IF);
            }
            assert_eq!(a.standard, [a.code + 32, a.code + 48]);
            assert_eq!((storage[0], storage[9]), (0x88, 0x88));
        }
    }

    #[test]
    fn midl_default_and_explicit_entry_points_are_borrowed() {
        unsafe {
            let mut f = Fixture::new(3);
            let spec = f.spec.as_mut_ptr().add(1);
            let mut out = ptr::null_mut();
            set(spec as usize, 72, 0usize);
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, ptr::null(), ptr::null()),
                INVALID_ARG
            );
            set(spec as usize, 80, f.info.as_ptr() as usize);
            assert_eq!(rpc::RpcServerRegisterIf(spec, ptr::null(), ptr::null()), OK);
            assert_eq!(rpc::RpcServerInqIf(spec, ptr::null(), &mut out), OK);
            assert_eq!(out as usize, f.standard.as_ptr() as usize);
            f.standard[1] = 1;
            assert_eq!(rpc::RpcServerInqIf(spec, ptr::null(), &mut out), UNKNOWN_IF);
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, ptr::null(), f.custom.as_ptr().cast()),
                OK
            );
            assert_eq!(rpc::RpcServerInqIf(spec, ptr::null(), &mut out), OK);
            assert_eq!(out as usize, f.custom.as_ptr() as usize);
            assert_eq!(rpc::RpcServerUnregisterIfEx(spec, ptr::null(), 0), OK);
            assert_eq!(rpc::RpcServerInqIf(spec, ptr::null(), &mut out), UNKNOWN_IF);
        }
    }

    #[test]
    fn unsupported_flags_and_malformed_tables_never_publish() {
        unsafe {
            let mut f = Fixture::new(4);
            let spec = f.spec.as_mut_ptr().add(1);
            let null = ptr::null();
            let mut out = ptr::null_mut();
            assert_eq!(
                rpc::RpcServerRegisterIfEx(spec, null, ptr::null(), 1, 0, 0),
                CANNOT_SUPPORT
            );
            for (limit, cb, sec) in [(32, 0, 0usize), (u32::MAX, f.code, 0), (u32::MAX, 0, 1)] {
                assert_eq!(
                    rpc::RpcServerRegisterIf3(spec, null, ptr::null(), 0, 1, limit, cb, sec as _),
                    CANNOT_SUPPORT
                );
            }
            assert_eq!(
                rpc::RpcServerRegisterIf(null, null, ptr::null()),
                INVALID_ARG
            );
            set(spec as usize, 0, 95u32);
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, null, ptr::null()),
                INVALID_ARG
            );
            set(spec as usize, 0, 96u32);
            set(spec as usize, 24, [0u8; 20]);
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, null, ptr::null()),
                UNSUPPORTED_TRANS_SYN
            );
            set(spec as usize, 24, ndr::convert::NDR32);
            f.table[0] = u32::MAX as usize;
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, null, ptr::null()),
                INVALID_ARG
            );
            f.table[0] = 2;
            f.dispatch[1] = 1;
            assert_eq!(
                rpc::RpcServerRegisterIf(spec, null, ptr::null()),
                INVALID_ARG
            );
            assert_eq!(
                rpc::RpcServerInqIf(spec, null, ptr::null_mut()),
                INVALID_ARG
            );
            assert_eq!(rpc::RpcServerInqIf(spec, null, &mut out), UNKNOWN_IF);
            assert!(out.is_null());
        }
    }

    #[test]
    fn manager_exports_resolve() {
        type Spec = *const u8;
        type Epv = *const c_void;
        let _: unsafe extern "win64" fn(Spec, Spec, Epv) -> i32 = rpc::RpcServerRegisterIf;
        let _: unsafe extern "win64" fn(Spec, Spec, Epv, u32, u32, usize) -> i32 =
            rpc::RpcServerRegisterIfEx;
        let _: unsafe extern "win64" fn(Spec, Spec, Epv, u32, u32, u32, usize, Epv) -> i32 =
            rpc::RpcServerRegisterIf3;
        let _: unsafe extern "win64" fn(Spec, Spec, *mut *mut c_void) -> i32 = rpc::RpcServerInqIf;
        let _: unsafe extern "win64" fn(Spec, Spec, i32) -> i32 = rpc::RpcServerUnregisterIfEx;
        for (name, address) in [
            ("RpcServerRegisterIf", rpc::RpcServerRegisterIf as *const ()),
            (
                "RpcServerRegisterIfEx",
                rpc::RpcServerRegisterIfEx as *const (),
            ),
            (
                "RpcServerRegisterIf3",
                rpc::RpcServerRegisterIf3 as *const (),
            ),
            ("RpcServerInqIf", rpc::RpcServerInqIf as *const ()),
            (
                "RpcServerUnregisterIfEx",
                rpc::RpcServerUnregisterIfEx as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(address), "{name}");
        }
    }
}
