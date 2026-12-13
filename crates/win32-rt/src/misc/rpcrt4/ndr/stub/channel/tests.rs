//! Guest channel tests, including the proxy disconnect lifetime from
//! Wine 12.0-rc2 dlls/rpcrt4/tests/cstub.c. Copyright 2006 Huw Davies.
//! LGPL-2.1-or-later.

use super::super::super::super as rpc;
use super::*;
use crate::kernel32::memory::{
    virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
};

const FAIL: i32 = 0x8000_4005u32 as i32;
const SHORT_REQUEST: usize = 1;
const FAIL_GET: usize = 2;
const FAULT_REPLY: usize = 3;
const SHORT_FAULT: usize = 4;
const FAIL_EXCHANGE: usize = 5;
const OVERLAP_REQUEST: usize = 6;
const OVERLAP_REPLY: usize = 7;

struct Fixture {
    _guard: crate::tests::ScopedGuestDispatcherGuard,
    code: usize,
    table: [usize; 7],
    // vtable, refs, iid, request, reply, used, frees, mode, stub
    channel: [usize; 9],
    iid: [u8; 16],
    iface: [usize; 9],
    request: [u64; 4],
    reply: [u64; 1],
    msg: [u8; 82],
    stub: [u8; 402],
    desc: [usize; 3],
}

impl Fixture {
    unsafe fn new() -> Box<Self> {
        let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
        let mut f = Box::new(Self {
            _guard: crate::tests::install_test_guest_dispatcher(Some(invoke)),
            code,
            table: std::array::from_fn(|slot| code + 16 * slot),
            channel: [0; 9],
            iid: [0xb2; 16],
            iface: [0; 9],
            request: [u64::MAX; 4],
            reply: [0x55aa_0011],
            msg: [0xcc; 82],
            stub: [0x5a; 402],
            desc: [0; 3],
        });
        f.channel[0] = f.table.as_ptr() as usize;
        f.channel[1] = 1;
        f.channel[2] = f.iid.as_ptr() as usize;
        f.channel[3] = f.request.as_mut_ptr() as usize;
        f.channel[4] = f.reply.as_mut_ptr() as usize;
        f.channel[8] = f.stub.as_mut_ptr().add(1) as usize;
        f.iface[2] = f.channel[2];
        f.iface[8] = f.channel.as_mut_ptr() as usize;
        f
    }

    unsafe fn fields(&mut self) -> (usize, usize, usize, usize) {
        (
            self.iface.as_mut_ptr() as usize,
            self.msg.as_mut_ptr().add(1) as usize,
            self.channel[8],
            self.desc.as_ptr() as usize,
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe { virtual_free(self.code, 0, MEM_RELEASE).unwrap() }
    }
}

unsafe fn invoke(
    target: u64,
    this: u64,
    second: u64,
    third: u64,
    _a: u64,
    _b: u64,
    _c: u64,
    _d: u64,
    _e: u64,
) -> u64 {
    let channel = this as *mut usize;
    let arg = second as usize;
    let mode = channel.add(7).read_unaligned();
    let status = match (target as usize & 4095) >> 4 {
        index @ (1 | RELEASE) => {
            let refs = channel.add(1);
            let count = refs.read_unaligned();
            let count = if index == 1 { count + 1 } else { count - 1 };
            refs.write_unaligned(count);
            count as i32
        }
        GET_DEST_CTX => {
            (arg as *mut u32).write_unaligned(3); // MSHCTX_INPROC
            (third as *mut usize).write_unaligned(this as usize);
            0
        }
        GET_BUFFER => {
            assert_eq!(third as usize, channel.add(2).read_unaligned());
            if mode == FAIL_GET {
                FAIL
            } else {
                set(arg, MSG_BUFFER, channel.add(3).read_unaligned());
                if mode == SHORT_REQUEST {
                    set(arg, MSG_LENGTH, 1u32);
                } else if mode == OVERLAP_REQUEST {
                    set(arg, MSG_BUFFER, arg + 24);
                }
                0
            }
        }
        SEND_RECEIVE => {
            let stub = channel.add(8).read_unaligned();
            assert_eq!(read::<u32>(stub, PHASE).unwrap(), 3);
            assert_eq!(proxy_free(stub), Err(CALL_IN_PROGRESS));
            channel
                .add(5)
                .write_unaligned(read::<u32>(arg, MSG_LENGTH).unwrap() as usize);
            (third as *mut u32).write_unaligned(0);
            set(
                arg,
                MSG_BUFFER,
                if mode == OVERLAP_REPLY {
                    stub + START
                } else {
                    channel.add(4).read_unaligned()
                },
            );
            set(
                arg,
                MSG_LENGTH,
                if mode == SHORT_FAULT { 2u32 } else { 4u32 },
            );
            match mode {
                FAULT_REPLY | SHORT_FAULT => CALL_FAILED,
                FAIL_EXCHANGE => FAIL,
                _ => 0,
            }
        }
        FREE_BUFFER => {
            channel
                .add(5)
                .write_unaligned(read::<u32>(arg, MSG_LENGTH).unwrap() as usize);
            let frees = channel.add(6);
            frees.write_unaligned(frees.read_unaligned() + 1);
            0
        }
        _ => panic!("unexpected channel slot"),
    };
    0xf0f0_f0f0_0000_0000 | status as u32 as u64
}

#[test]
fn proxy_keeps_channel_and_uses_marshaled_length_and_reply_bounds() {
    unsafe {
        let mut f = Fixture::new();
        let (iface, msg, stub, desc) = f.fields();
        rpc::NdrProxyInitialize(iface as _, msg as _, stub as _, desc as _, 7);
        assert_eq!(f.channel[1], 2);
        assert_eq!(read::<u32>(msg, 28), Ok(0x8007));
        assert_eq!(read::<u32>(stub, DEST_CONTEXT), Ok(3));
        assert_eq!(read::<usize>(stub, DEST_DATA), Ok(f.iface[8]));
        let mut version = [0u16; 2];
        assert_eq!(rpc::NdrGetDcomProtocolVersion(stub, &mut version), 0);
        assert_eq!(version, [5, 3]);
        let copy = f.stub;
        let detached = copy.as_ptr().add(1) as usize;
        version = [11, 22];
        assert_eq!(rpc::NdrGetDcomProtocolVersion(detached, &mut version), UNSUPPORTED);
        assert_eq!(version, [11, 22]);
        assert_eq!(
            proxy_initialize(iface, msg, stub, desc, 8),
            Err(CALL_IN_PROGRESS)
        );
        set(stub, LENGTH, 12u32);
        rpc::NdrProxyGetBuffer(iface as _, stub as _);
        assert_eq!(read::<u32>(stub, PHASE), Ok(2));
        assert_eq!(read::<usize>(stub, END), Ok(f.channel[3] + 12));
        assert_eq!(proxy_get(iface, stub), Err(CALL_IN_PROGRESS));
        let input = 1234u32;
        rpc::NdrSimpleTypeMarshall(stub as _, ptr::addr_of!(input).cast(), 9);
        assert_eq!(f.request[0], 0xffff_ffff_0000_04d2);
        rpc::NdrProxySendReceive(iface as _, stub as _);
        assert_eq!(f.channel[5], 4);
        assert_eq!(read::<u32>(stub, PHASE), Ok(4));
        assert_eq!(read::<u32>(stub, LENGTH), Ok(4));
        assert_eq!(read::<usize>(stub, END), Ok(f.channel[4] + 4));
        let mut value = 0u32;
        rpc::NdrSimpleTypeUnmarshall(stub as _, ptr::addr_of_mut!(value).cast(), 9);
        assert_eq!(value, 0x55aa_0011);
        assert!(window(stub, 1, 1, false).is_err());
        assert_eq!(proxy_exchange(stub), Err(BAD));
        f.iface[8] = 0;
        rpc::NdrProxyFreeBuffer(usize::MAX as _, stub as _);
        assert_eq!(read::<usize>(stub, CHANNEL), Ok(0));
        assert_eq!(read::<[usize; 3]>(stub, BUFFER), Ok([0; 3]));
        assert!(window(stub, 1, 1, false).is_err());
        assert_eq!(read::<u16>(stub, FLAGS).unwrap() & BUFFER_VALID, 0);
        assert_eq!((f.channel[1], f.channel[6]), (1, 1));
        assert_eq!(proxy_free(stub), Ok(()));
        assert_eq!((f.channel[1], f.channel[6]), (1, 1));
        assert_eq!(
            (f.msg[0], f.msg[81], f.stub[0], f.stub[401]),
            (0xcc, 0xcc, 0x5a, 0x5a)
        );
    }
}

#[test]
fn channel_retention_does_not_require_a_buffer_or_a_live_proxy() {
    unsafe {
        let mut f = Fixture::new();
        let (iface, msg, stub, desc) = f.fields();
        let channel = f.iface[8];
        f.iface[8] = 0;
        assert_eq!(
            proxy_initialize(iface, msg, stub, desc, 0),
            Err(NOT_CONNECTED)
        );
        assert_eq!(f.channel[1], 1);
        f.iface[8] = channel;
        f.table[GET_DEST_CTX] = 1;
        assert_eq!(proxy_initialize(iface, msg, stub, desc, 0), Err(BAD));
        assert_eq!(f.channel[1], 1);
        f.table[GET_DEST_CTX] = f.code + 16 * GET_DEST_CTX;
        proxy_initialize(iface, msg, stub, desc, 0).unwrap();
        f.iface[8] = 0;
        assert_eq!(f.channel[1], 2);
        rpc::NdrProxyFreeBuffer(ptr::null_mut(), stub as _);
        assert_eq!((f.channel[1], f.channel[6]), (1, 0));
    }
}

#[test]
fn channel_callback_failures_and_fault_codes_still_balance_ownership() {
    unsafe {
        for (mode, failure) in [
            (SHORT_REQUEST, BAD),
            (OVERLAP_REQUEST, BAD),
            (OVERLAP_REPLY, BAD),
            (FAIL_GET, FAIL),
            (FAULT_REPLY, 0x55aa_0011),
            (SHORT_FAULT, BAD),
            (FAIL_EXCHANGE, FAIL),
        ] {
            let mut f = Fixture::new();
            let (iface, msg, stub, desc) = f.fields();
            f.channel[7] = mode;
            proxy_initialize(iface, msg, stub, desc, 0).unwrap();
            set(stub, LENGTH, 8u32);
            let result = proxy_get(iface, stub).and_then(|_| proxy_exchange(stub));
            assert_eq!(result, Err(failure));
            if mode == OVERLAP_REPLY {
                assert_eq!(proxy_get(iface, stub), Err(BAD));
                assert!(window(stub, 1, 1, false).is_err());
            }
            proxy_free(stub).unwrap();
            assert_eq!(
                (f.channel[1], f.channel[6]),
                (1, usize::from(mode != FAIL_GET))
            );
        }
    }
}

#[test]
fn channel_descriptor_substitution_cannot_enlarge_or_free_foreign_storage() {
    unsafe {
        let mut f = Fixture::new();
        let (iface, msg, stub, desc) = f.fields();
        proxy_initialize(iface, msg, stub, desc, 0).unwrap();
        set(stub, LENGTH, 4u32);
        proxy_get(iface, stub).unwrap();
        let base = f.channel[3];
        set(stub, END, base + 32);
        set(msg, MSG_LENGTH, 32u32);
        assert!(window(stub, 1, 5, true).is_err());
        set(stub, BUFFER, base + 5);
        assert_eq!(proxy_exchange(stub), Err(BAD));
        set(stub, BUFFER, base + 4);
        set(stub, START, base + 1);
        assert_eq!(proxy_exchange(stub), Err(BAD));
        set(stub, START, base);
        set(stub, LENGTH, 3u32);
        assert_eq!(proxy_exchange(stub), Err(BAD));
        set(msg, MSG_BUFFER, f.channel[4]);
        assert_eq!(proxy_free(stub), Err(BAD));
        assert_eq!((f.channel[1], f.channel[6]), (2, 0));
        set(msg, MSG_BUFFER, base);
        proxy_free(stub).unwrap();
        assert_eq!(f.channel[5], 4);
        assert_eq!((f.channel[1], f.channel[6]), (1, 1));
    }
}

#[test]
fn server_window_switches_to_reply_without_losing_request_bounds() {
    unsafe {
        let mut f = Fixture::new();
        let (_, msg, stub, desc) = f.fields();
        let channel = f.iface[8];
        let header = [f.channel[2], 0, 4, 0, 0];
        let object = [header.as_ptr().add(4) as usize];
        set(msg, MSG_BUFFER, f.channel[4]);
        set(msg, MSG_LENGTH, 4u32);
        rpc::NdrStubInitialize(msg as _, stub as _, desc as _, channel as _);
        assert_eq!(read::<u8>(stub, IS_CLIENT), Ok(0));
        assert_eq!(read::<usize>(stub, CHANNEL), Ok(channel));
        let mut version = [0u16; 2];
        assert_eq!(rpc::NdrGetDcomProtocolVersion(stub, &mut version), 0);
        assert_eq!(version, [5, 3]);
        let destination = f.table[GET_DEST_CTX];
        f.table[GET_DEST_CTX] = 1;
        version = [7, 8];
        assert_eq!(rpc::NdrGetDcomProtocolVersion(stub, &mut version), UNSUPPORTED);
        assert_eq!(version, [7, 8]);
        f.table[GET_DEST_CTX] = destination;
        assert_eq!(f.channel[1], 1);
        let mut argument = 0u32;
        rpc::NdrSimpleTypeUnmarshall(stub as _, ptr::addr_of_mut!(argument).cast(), 9);
        assert_eq!(argument, 0x55aa_0011);
        set(stub, LENGTH, 4u32);
        rpc::NdrStubGetBuffer(object.as_ptr() as _, channel as _, stub as _);
        assert_eq!(read::<usize>(stub, START), Ok(f.channel[4]));
        assert_eq!(read::<usize>(stub, END), Ok(f.channel[4] + 4));
        assert_eq!(read::<usize>(stub, BUFFER), Ok(f.channel[3]));
        rpc::NdrSimpleTypeMarshall(stub as _, ptr::addr_of!(argument).cast(), 9);
        assert_eq!(f.request[0], 0xffff_ffff_55aa_0011);
        assert!(window(stub, 1, 1, true).is_err());
        assert_eq!((f.channel[1], f.channel[6]), (1, 0));
    }
}

#[test]
fn channel_exports_resolve_to_their_typed_wrappers() {
    let _: unsafe extern "win64" fn(*mut u8, *mut u8, *mut u8, *const u8, u32) =
        rpc::NdrProxyInitialize;
    let _: [unsafe extern "win64" fn(*mut u8, *mut u8); 3] = [
        rpc::NdrProxyGetBuffer,
        rpc::NdrProxySendReceive,
        rpc::NdrProxyFreeBuffer,
    ];
    let _: unsafe extern "win64" fn(*mut u8, *mut u8, *const u8, *mut u8) = rpc::NdrStubInitialize;
    let _: unsafe extern "win64" fn(*mut u8, *mut u8, *mut u8) = rpc::NdrStubGetBuffer;
    for (name, address) in [
        ("NdrProxyInitialize", rpc::NdrProxyInitialize as *const ()),
        ("NdrProxyGetBuffer", rpc::NdrProxyGetBuffer as *const ()),
        ("NdrProxySendReceive", rpc::NdrProxySendReceive as *const ()),
        ("NdrProxyFreeBuffer", rpc::NdrProxyFreeBuffer as *const ()),
        ("NdrStubInitialize", rpc::NdrStubInitialize as *const ()),
        ("NdrStubGetBuffer", rpc::NdrStubGetBuffer as *const ()),
    ] {
        assert_eq!(crate::lookup("rpcrt4.dll", name), Some(address), "{name}");
    }
}
