//! Process-local RPC interface and manager entry-point vector metadata.
//! Registration, manager selection and wildcard removal follow Microsoft's
//! Registering Interfaces, RpcServerInqIf and RpcServerUnregisterIfEx.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/rpc_server.c, Copyright 2001
//! Ove Kåven, TransGaming Technologies, 2004 Filip Navara and 2006-2008
//! Robert Shearman for CodeWeavers, and tools/widl/server.c, Copyright
//! 2005-2006 Eric Kohl. LGPL-2.1-or-later.
//!
//! Registration and lookup never invoke a manager. Local message dispatch
//! revalidates the interface and borrowed EPV before entering guest code.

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

/// This runtime negotiates a single ordinary NDR32 transfer syntax. Do
/// not advertise an additional syntax from an unavailable interpreter.
pub(super) unsafe fn transfer_syntaxes(
    spec: usize,
    buffer: *mut InterfaceId,
    capacity: u32,
    count: *mut u32,
) -> i32 {
    if let Err(e) = interface(spec) {
        return e;
    }
    if !writable_slot(count)
        || capacity != 0
            && (buffer.is_null() || !super::outputs(&[(buffer as usize, 20), (count as usize, 4)]))
    {
        return INVALID_ARG;
    }
    let syntax = match field::<InterfaceId>(spec, 24) {
        Ok(syntax) if syntax == ndr::convert::NDR32 => syntax,
        Ok(_) => return UNSUPPORTED_TRANS_SYN,
        Err(e) => return e,
    };
    if capacity == 0 {
        count.write_unaligned(1);
        return 122; // ERROR_INSUFFICIENT_BUFFER
    }
    buffer.write_unaligned(syntax);
    count.write_unaligned(1);
    OK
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
    is_dispatch: bool,
}

impl Entries {
    unsafe fn capture(base: usize, count: usize, is_dispatch: bool) -> Result<Self> {
        readable(base, count * 8)?;
        let mut methods = Vec::new();
        methods
            .try_reserve_exact(count)
            .map_err(|_| OUT_OF_MEMORY)?;
        for i in 0..count {
            let target = field(base, i * 8)?;
            if !crate::unwind::is_validated_guest_callback_target(target)
                && !(is_dispatch && builtin_dispatch(target)) {
                return Err(INVALID_ARG);
            }
            methods.push(target);
        }
        Ok(Self {
            base,
            heap: crate::heap::size(base as _).is_some(),
            methods,
            is_dispatch,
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
                && (crate::unwind::is_validated_guest_callback_target(target)
                    || self.is_dispatch && builtin_dispatch(target))
        })
    }
}

struct Registration {
    spec: usize,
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
        let dispatch = Entries::capture(field(table, 8)?, count, true)?;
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
        let epv = Entries::capture(address, count, false)?;
        Ok(Self { spec, dispatch, epv })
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

pub(super) unsafe fn unregister(spec: *const u8, ty: *const u8, rundown: bool) -> i32 {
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
        drop(registry);
        if rundown {
            super::context::server::unregister(interface_id, type_id);
        }
        Ok(())
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn interfaces() -> Result<Vec<InterfaceId>> {
    let keys = {
        let registry = defer_lock(&REGISTERED);
        let mut keys = Vec::new();
        keys.try_reserve_exact(registry.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        keys.extend(registry.keys().copied());
        keys
    };
    let mut ids = Vec::new();
    ids.try_reserve_exact(keys.len())
        .map_err(|_| OUT_OF_MEMORY)?;
    for key in keys {
        // Validate outside the registry guard just as RpcServerInqIf does.
        if get(&key).is_ok() {
            ids.push(key.0);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(super) struct Route {
    pub service: Key,
    pub spec: usize,
    pub epv: usize,
    pub dispatch: usize,
}

pub(super) unsafe fn route(requested: &InterfaceId, object: Uuid, op: usize) -> Result<Route> {
    let mut ty = [0u8; 16];
    let status = super::object::query(object.as_ptr(), ty.as_mut_ptr());
    match status {
        OK => {}
        1710 => ty = [0; 16], // untyped objects use the default manager
        e => return Err(e),
    }
    let candidates = interfaces()?;
    let id = candidates
        .into_iter()
        .filter(|id| super::endpoint::matches(id, requested, 2))
        .min_by_key(|id| u16::from_le_bytes([id[18], id[19]]))
        .ok_or(UNKNOWN_IF)?;
    let registration = get(&(id, ty))?;
    if interface(registration.spec)? != id
        || field::<InterfaceId>(registration.spec, 24)? != ndr::convert::NDR32
        || field::<u32>(registration.spec, 88)? != 0
    {
        return Err(UNKNOWN_IF);
    }
    let dispatch = *registration.dispatch.methods.get(op).ok_or(1745)?; // RPC_S_PROCNUM_OUT_OF_RANGE
    if !super::guest_callback(dispatch) && !builtin_dispatch(dispatch) {
        return Err(CANNOT_SUPPORT);
    }
    Ok(Route {
        service: (id, ty),
        spec: registration.spec,
        epv: registration.epv.base,
        dispatch,
    })
}

pub(super) unsafe fn method(service: Key, msg: &super::transport::Message) -> Result<usize> {
    let entry = get(&service)?;
    if entry.spec != msg.interface
        || entry.epv.base != msg.epv
        || interface(entry.spec)? != service.0
        || field::<InterfaceId>(entry.spec, 24)? != ndr::convert::NDR32
    {
        return Err(UNKNOWN_IF);
    }
    let op = msg.op()?;
    if !super::calls::current().is_some_and(|frame| frame.op == op) {
        return Err(1745);
    }
    let target = *entry.epv.methods.get(op).ok_or(1745)?;
    if !super::guest_callback(target) {
        return Err(INVALID_ARG);
    }
    Ok(target)
}

pub(super) fn interpreter(target: usize) -> Option<bool> {
    if target == 0 {
        return None;
    }
    for (name, address, asynchronous) in [
        ("NdrServerCall", super::NdrServerCall as *const (), false),
        ("NdrServerCall2", super::NdrServerCall2 as *const (), false),
        (
            "NdrServerCallAll",
            super::NdrServerCallAll as *const (),
            false,
        ),
        (
            "NdrAsyncServerCall",
            super::NdrAsyncServerCall as *const (),
            true,
        ),
    ] {
        if target == address as usize || super::builtin_thunk("rpcrt4.dll", name) == Some(target) {
            return Some(asynchronous);
        }
    }
    None
}

fn builtin_dispatch(target: usize) -> bool {
    interpreter(target).is_some()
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
    fn local_request_checks_frames_bounds_and_owned_reply() {
        unsafe fn dispatch(
            _entry: u64,
            message: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let address = message as usize;
            let mut borrowed = rpc::I_RpcGetCurrentCallHandle();
            assert_ne!(borrowed, 0);
            assert_eq!(ndr::read::<usize>(address, 0), Ok(borrowed));
            assert_eq!(rpc::RpcBindingFree(&mut borrowed), rpc::INVALID_BINDING);
            assert_eq!(rpc::RpcTestCancel(), 1826);
            let mut transport = 0;
            assert_eq!(rpc::I_RpcServerInqTransportType(&mut transport), OK);
            assert_eq!(transport, 4);
            let mut pid = 0;
            assert_eq!(rpc::I_RpcBindingInqLocalClientPID(0, &mut pid), OK);
            assert_eq!(pid, std::process::id());
            let input = ndr::read::<usize>(address, 16).unwrap();
            let n = ndr::read::<u32>(input, 0).unwrap();
            if n == 11 {
                assert_eq!(rpc::RpcCancelThread(crate::handles::CURRENT_THREAD), OK);
                assert_eq!(rpc::RpcServerTestCancel(borrowed), OK);
                return 0;
            }
            set(address, 24, 8u32);
            assert_eq!(rpc::I_RpcGetBuffer(address), OK);
            let buffer = ndr::read::<usize>(address, 16).unwrap();
            assert_ne!(buffer, input);
            set(buffer, 0, n as u64 + 0x1_0000_0000);
            if n == 13 {
                // The caller must never receive a forged pointer or length.
                set(address, 24, 9u32);
            }
            0
        }
        unsafe {
            let _server = rpc::server::tests::Reset::new();
            let _guest = crate::tests::install_test_guest_dispatcher(Some(dispatch));
            let f = Fixture::new(3);
            let none = ptr::null();
            let mut client = 0;
            assert_eq!(
                rpc::RpcBindingFromStringBindingA(b"ncalrpc:[exchange]\0".as_ptr(), &mut client),
                OK
            );
            assert_eq!(
                rpc::RpcServerUseProtseqEpA(b"ncalrpc\0".as_ptr(), 2, b"exchange\0".as_ptr(), none),
                OK
            );
            assert_eq!(rpc::RpcServerRegisterIf(f.spec(), ptr::null(), none), OK);
            let mut bytes = [0u8; 82];
            let msg = bytes.as_mut_ptr().add(1) as usize;
            set(msg, 0, client);
            set(msg, 8, 0x10u32);
            set(msg, 24, [4u32, 0x8000]);
            set(msg, 40, f.spec() as usize);
            assert_eq!(rpc::I_RpcGetBuffer(msg), 1722);
            assert_eq!(rpc::RpcServerListen(1, 2, 1), OK);
            assert_eq!(rpc::I_RpcNegotiateTransferSyntax(msg), OK);
            assert_eq!(rpc::I_RpcGetBuffer(msg), OK);
            let input = ndr::read::<usize>(msg, 16).unwrap();
            set(input, 0, 7u32);
            set(msg, 24, 5u32);
            assert_eq!(rpc::I_RpcSend(msg), rpc::BAD_STUB_DATA);
            set(msg, 24, 4u32);
            assert_eq!(rpc::I_RpcSend(msg), OK);
            assert_eq!(rpc::I_RpcSend(msg), 1791);
            assert_eq!(rpc::I_RpcReceive(msg), OK);
            assert_eq!(rpc::I_RpcReceive(msg), 1725);
            let reply = ndr::read::<usize>(msg, 16).unwrap();
            assert_eq!(ndr::read::<u64>(reply, 0), Ok(0x1_0000_0007));
            for (n, status) in [(11u32, 1818), (13, rpc::BAD_STUB_DATA)] {
                set(msg, 24, 4u32);
                set(reply, 0, n);
                assert_eq!(rpc::I_RpcSendReceive(msg), status);
                assert_eq!(ndr::read::<usize>(msg, 16), Ok(reply));
                assert_eq!(rpc::I_RpcGetCurrentCallHandle(), 0);
            }
            assert_eq!(rpc::I_RpcFreeBuffer(msg), OK);
            assert_eq!(rpc::I_RpcFreeBuffer(msg), rpc::INVALID_BINDING);
            assert_eq!([bytes[0], bytes[81]], [0; 2]);

            let mut stub = [0u8; 353];
            let stub = stub.as_mut_ptr().add(1) as usize;
            let desc = [f.spec() as usize, 0, 0];
            ndr::stub::initialize(msg, stub, desc.as_ptr() as usize, Some(0)).unwrap();
            let input = ndr::stub::get_buffer(stub, 4, client).unwrap() as usize;
            set(input, 0, 42u32);
            assert_eq!(
                rpc::transport::exchange_stub(stub, input + 5),
                Err(rpc::BAD_STUB_DATA)
            );
            assert_eq!(
                rpc::transport::exchange_stub(stub, input + 4),
                Ok(ptr::null_mut())
            );
            let [cursor, start, end] = ndr::read::<[usize; 3]>(stub, 8).unwrap();
            assert_eq!((start, end), (cursor, cursor + 8));
            assert_eq!(ndr::read::<u64>(start, 0), Ok(0x1_0000_002a));
            ndr::stub::free_buffer(stub).unwrap();
            assert_eq!(rpc::RpcBindingFree(&mut client), OK);
            assert_eq!(rpc::RpcMgmtStopServerListening(0), OK);
            assert_eq!(rpc::RpcMgmtWaitServerListen(), OK);
        }
    }

    #[test]
    fn syntax_selection_and_inline_async_manager_preserve_result_width_and_output_lifetime() {
        const A: u64 = 0xa234_5678_0000_0000;
        const B: u64 = 0x1122_3344_0000_0000;
        unsafe fn invoke(
            _entry: u64,
            a: u64,
            b: u64,
            c: u64,
            d: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let server = rpc::I_RpcGetCurrentCallHandle() as u64;
            let (state, n, output) = if a == server {
                (0, b, c)
            } else {
                assert_eq!(b, server);
                assert_eq!(rpc::RpcAsyncGetCallStatus(a as usize), 997);
                (a as usize, c, d)
            };
            assert_ne!(server, 0);
            if n == 23 {
                assert_eq!(rpc::RpcAsyncAbortCall(state, 5), OK);
                return 0;
            }
            set(output as usize, 0, A + n);
            let mut value = B + 2 * n;
            if state == 0 {
                return value;
            }
            let out = ptr::addr_of_mut!(value).cast::<c_void>();
            assert_eq!(rpc::RpcAsyncCompleteCall(state, out), OK);
            assert_eq!(rpc::RpcAsyncCompleteCall(state, out), 1915);
            0
        }
        unsafe {
            let _reset = rpc::server::tests::Reset::new();
            let _guest = crate::tests::install_test_guest_dispatcher(Some(invoke));
            let mut f = Fixture::new(7);
            f.dispatch = [
                rpc::NdrServerCallAll as *const () as usize,
                rpc::NdrAsyncServerCall as *const () as usize,
            ];
            let mut formats = [
                0u8, 0x40, 0, 0, 32, 0, 0x32, 0, 0, 0, 4, 0, 16, 0, 4, 3, 0x48, 0, 8, 0, 9, 0, 0x50,
                0x21, 16, 0, 11, 0, 0x70, 0, 24, 0, 11, 0, 0, 0x40, 1, 0, 40, 0, 0x32, 0, 8, 0, 4, 0,
                16, 0, 0x84, 3, 0x48, 0, 16, 0, 9, 0, 0x50, 0x21, 24, 0, 11, 0, 0x70, 0, 32, 0, 11, 0,
            ];
            let offsets = [0u16, 34];
            let mut desc = [0usize; 20];
            desc[0] = f.spec() as usize;
            set(desc.as_mut_ptr() as usize, 76, 0x50002u32);
            let descriptor = desc.as_ptr() as usize;
            let mut syntaxes = [0usize; 20];
            let syntax = syntaxes.as_mut_ptr() as usize;
            set(syntax, 80, ndr::convert::NDR32);
            syntaxes[14] = formats.as_ptr() as usize;
            syntaxes[15] = offsets.as_ptr() as usize;
            let mut info = [descriptor, 0, 0, 0, 2, syntax];
            f.info[0] = descriptor;
            f.info[6] = 2;
            f.info[7] = syntax;
            set(f.spec.as_mut_ptr().add(1) as usize, 80, f.info.as_ptr() as usize);
            let none = ptr::null();
            assert_eq!(
                rpc::RpcServerUseProtseqEpA(b"ncalrpc\0".as_ptr(), 2, b"interp\0".as_ptr(), none),
                OK
            );
            assert_eq!(rpc::RpcServerRegisterIf(f.spec(), ptr::null(), none), OK);
            assert_eq!(rpc::RpcServerListen(1, 2, 1), OK);
            let mut handle = 0;
            assert_eq!(
                rpc::RpcBindingFromStringBindingA(b"ncalrpc:[interp]\0".as_ptr(), &mut handle),
                OK
            );
            let mut out = [0xccu8; 10];
            let dest = out.as_mut_ptr().add(1) as usize;
            let args = [info.as_ptr() as u64, 0, 0, handle as u64, 7, dest as u64];
            info[4] = 1;
            assert_eq!(rpc::local::variadic(args.as_ptr(), true, false), Err(1730));
            info[4] = 2;
            formats[20] = 0x0a; // by-value float would require XMM dispatch
            assert_eq!(
                rpc::local::variadic(args.as_ptr(), true, false),
                Err(CANNOT_SUPPORT)
            );
            formats[20] = 9;
            formats[18] = 0; // aliases binding
            assert_eq!(
                rpc::local::variadic(args.as_ptr(), true, false),
                Err(rpc::BAD_STUB_DATA)
            );
            formats[18] = 8;
            assert_eq!(out, [0xcc; 10]);
            assert_eq!(
                rpc::local::variadic(args.as_ptr(), true, false),
                Ok((B + 14) as isize)
            );
            assert_eq!(ndr::read::<u64>(dest, 0), Ok(A + 7));

            let direct = [
                descriptor as u64, formats.as_ptr() as u64, handle as u64, 7, dest as u64,
            ];
            assert_eq!(
                rpc::local::variadic(direct.as_ptr(), false, false),
                Ok((B + 14) as isize)
            );
            assert_eq!(ndr::read::<u64>(dest, 0), Ok(A + 7));
            let mut storage = [0usize; 14];
            let state = storage.as_mut_ptr() as usize;
            assert_eq!(rpc::RpcAsyncInitializeHandle(state as _, 112), OK);
            let mut output = 0u64;
            let result = ptr::addr_of_mut!(output).cast::<c_void>();
            let mut args = [
                info.as_ptr() as u64,
                1,
                0,
                state as u64,
                handle as u64,
                9,
                dest as u64,
            ];
            assert_eq!(rpc::local::variadic(args.as_ptr(), true, true), Ok(0));
            assert_eq!(rpc::RpcAsyncGetCallStatus(state), OK);
            assert_eq!(ndr::read::<u64>(dest, 0), Ok(A + 7));
            assert_eq!(
                rpc::RpcAsyncCompleteCall(state, ptr::null_mut()),
                INVALID_ARG
            );
            assert_eq!(rpc::RpcAsyncCompleteCall(state, result), OK);
            assert_eq!(output, B + 18);
            assert_eq!(ndr::read::<u64>(dest, 0), Ok(A + 9));
            args[5] = 23;
            assert_eq!(rpc::local::variadic(args.as_ptr(), true, true), Ok(0));
            assert_eq!(rpc::RpcAsyncGetCallStatus(state), 5);
            assert_eq!(rpc::RpcAsyncCompleteCall(state, result), 5);
            assert_eq!(output, B + 18);
            assert_eq!(ndr::read::<u64>(dest, 0), Ok(A + 9));
            assert_eq!((out[0], out[9]), (0xcc, 0xcc));
            assert_eq!(formats[18], 8);
            assert_eq!(&syntaxes[14..16], &[formats.as_ptr() as usize, offsets.as_ptr() as usize]);
            assert_eq!(rpc::RpcBindingFree(&mut handle), OK);
            assert_eq!(rpc::RpcMgmtStopServerListening(0), OK);
            assert_eq!(rpc::RpcMgmtWaitServerListen(), OK);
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
