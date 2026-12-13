//! NDR32 scalar and fixed-record object calls over a caller-supplied IRpcChannelBuffer.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_stubless.c,
//! Copyright 2001 Ove Kåven, TransGaming Technologies, and 2003-2005
//! Robert Shearman for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{
    access, channel, check_syntax, read, rpc, set, Format, Procedure, Result, Value, BAD, IN, MAX_PARAMS, OUT,
    SIMPLE_REF,
};
use std::ptr;

const NULL_REF: i32 = 1780; // RPC_X_NULL_REF_POINTER

pub(super) fn result(value: Result<u64>) -> isize {
    match value {
        Ok(bits) => bits as isize,
        // NdrpClientCall2 catches RPC exceptions for OLE methods, returning
        // the translated HRESULT. The application result is not an exception.
        Err(code) => {
            if code == super::UNSUPPORTED {
                log::warn!(
                    "rpcrt4 NdrClientCall2/NdrpClientCall2 unsupported Oi2 object method or transfer syntax"
                );
            }
            unsafe { rpc::NdrProxyErrorHandler(code as u32) as isize }
        }
    }
}

pub(in super::super::super) unsafe fn direct(
    desc: *const u8,
    format: *const u8,
    stack: *const u64,
    _fpu_args: u8,
) -> isize {
    // fpu_args only affects float widening. The descriptor parser rejects
    // floating arguments by value and nonzero floating-register masks.
    result(invoke(desc as usize, format as usize, stack as usize, None))
}

pub(in super::super::super) unsafe extern "win64" fn variadic(slots: *const u64) -> isize {
    // win64_varargs_thunk homes RCX/RDX/R8/R9. On Win64 the object begins
    // in R8 and the first explicit argument begins in R9.
    result((|| {
        let args = slots as usize;
        let [desc, format] = read::<[usize; 2]>(args, 0)?;
        let (low, high) = crate::incoming_rsp();
        let limit = (low != 0 && low as usize == args).then_some(high as usize);
        invoke(desc, format, args.checked_add(16).ok_or(BAD)?, limit)
    })())
}

#[derive(Default)]
pub(super) struct Arguments {
    pub(super) values: [Value; MAX_PARAMS],
    pub(super) destinations: [(usize, usize); MAX_PARAMS],
}

unsafe fn reference(address: usize, size: usize, writing: bool) -> Result<()> {
    if address == 0 {
        return Err(NULL_REF);
    }
    access(address, size, writing)
}

impl Arguments {
    unsafe fn load(proc: &Procedure, stack: usize, limit: Option<usize>) -> Result<(usize, Self)> {
        let end = stack.checked_add(proc.count * 8).ok_or(BAD)?;
        if limit.is_some_and(|max| end > max) {
            return Err(BAD);
        }
        // One slot for This, then all arguments except the return value.
        let slots = Format::new(stack)?;
        let object = slots.get::<usize>(0)?;
        Ok((object, Self::capture(proc, &slots, proc.count - 1)?))
    }

    pub(super) unsafe fn capture(proc: &Procedure, slots: &Format, count: usize) -> Result<Self> {
        let mut args = Self::default();
        for (i, param) in proc.params()[..count].iter().enumerate() {
            let slot = slots.get::<u64>(param.stack as usize)?;
            if param.attr & SIMPLE_REF == 0 {
                args.values[i].0[0] = slot;
                continue;
            }
            let address = slot as usize;
            let size = proc.native_size(i)?;
            let writing = param.attr & OUT != 0;
            reference(address, size, writing)?;
            if param.attr & IN != 0 {
                ptr::copy(address as *const u8, args.values.as_mut_ptr().add(i).cast(), size);
            }
            if writing {
                args.destinations[i] = (address, size);
            }
        }
        Ok(args)
    }

    pub(super) unsafe fn publish(&self, proc: &Procedure, init: bool) -> Result<()> {
        // Validate all outputs after the final guest callback. A short reply
        // cannot partially commit an in/out parameter.
        for &(address, size) in &self.destinations {
            if address != 0 {
                reference(address, size, true)?;
            }
        }
        for (i, &(address, size)) in self.destinations.iter().enumerate() {
            if address == 0 {
                continue;
            }
            if init {
                // INITOUT clears only the caller's pure [out] referents.
                if proc.params[i].attr & IN == 0 {
                    ptr::write_bytes(address as *mut u8, 0, size);
                }
            } else {
                ptr::copy(self.values.as_ptr().add(i).cast(), address as *mut u8, size);
            }
        }
        Ok(())
    }
}

unsafe fn invoke(desc: usize, format: usize, stack: usize, limit: Option<usize>) -> Result<u64> {
    let proc = Procedure::parse(desc, format, 0)?;
    execute(&proc, stack, limit)
}

pub(super) unsafe fn execute(proc: &Procedure, stack: usize, limit: Option<usize>) -> Result<u64> {
    let (object, mut args) = Arguments::load(proc, stack, limit)?;
    let mut frame = [0u64; 50]; // MIDL_STUB_MESSAGE
    let mut message = [0u64; 10]; // RPC_MESSAGE
    let stub = frame.as_mut_ptr() as usize;
    let msg = message.as_mut_ptr() as usize;
    channel::proxy_initialize(object, msg, stub, proc.desc, proc.index as u32)?;
    let sent = (|| {
        proc.validate_records()?;
        args.publish(proc, true)?;
        if let Some(flags) = proc.flags {
            set(msg, 72, flags);
        }
        let requested = proc.wire_size(0, IN, &args.values)?;
        set(stub, 40, requested as u32);
        channel::proxy_get(object, stub)?;
        if proc.wire_size(read(stub, 8)?, IN, &args.values)? > requested {
            return Err(BAD);
        }
        proc.transfer(stub, &mut args.values, IN, true)?;
        channel::proxy_exchange(stub)?;
        check_syntax(read(msg, 32)?)?;
        proc.transfer(stub, &mut args.values, OUT, false)?;
        Ok(())
    })();
    // Balance NdrProxyInitialize even on a failed allocation or exchange.
    let cleanup = channel::proxy_free(stub);
    sent?;
    cleanup?;
    proc.validate_records()?;
    args.publish(proc, false)?;
    Ok(args.values[proc.count - 1].0[0])
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::Guest;
    use super::*;
    use crate::types::E_FAIL;

    // Compact Oif header with no RPC flags or extensions, a DWORD, an
    // in/out 16-bit reference, an out hyper reference and a hyper result.
    const FORMAT: [u8; 36] = [
        0x33, 0x64, 3, 0, 40, 0, 6, 0, 24, 0, 4, 4, 0x48, 0, 8, 0, 9, 0, 0x58, 1, 16, 0, 6, 0, 0x50, 0x21, 24, 0,
        11, 0, 0x70, 0, 32, 0, 11, 0,
    ];
    const DATA: u64 = 0x1234_5678_89ab_cdef;
    const RESULT: u64 = 0xfedc_ba98_7654_3210;
    const BIG_ENDIAN: usize = 1;
    const FAIL_GET: usize = 2;
    const FAIL_SEND: usize = 3;
    const SHORT_REPLY: usize = 4;
    const NULL_OUTPUT: usize = 5;

    unsafe fn callback(
        target: u64,
        this: u64,
        b: u64,
        c: u64,
        _d: u64,
        _e: u64,
        _f: u64,
        _g: u64,
        _h: u64,
    ) -> u64 {
        let object = this as usize;
        let msg = b as usize;
        let mode = read::<usize>(object, 72).unwrap();
        let references = read::<usize>(object, 8).unwrap();
        let request = read::<usize>(object, 16).unwrap();
        let reply = read::<usize>(object, 24).unwrap();
        match target & 4095 {
            0x10 | 0x20 => {
                let next = if target & 4095 == 0x10 {
                    references + 1
                } else {
                    references - 1
                };
                set(object, 8, next);
                next as u64
            }
            0x30 => {
                assert_eq!(references, 2);
                assert_eq!(read::<usize>(object, 32), Ok(c as usize));
                assert_eq!(read::<u32>(msg, 28), Ok(0x8003));
                assert_eq!(read::<u32>(msg, 24), Ok(6));
                assert_eq!(read::<u64>(read(object, 40).unwrap(), 0), Ok(0));
                set(object, 48, 1usize);
                if mode == FAIL_GET {
                    return E_FAIL as u64;
                }
                set(msg, 16, request);
                0
            }
            0x40 => {
                assert_eq!(references, 2);
                assert_eq!(read::<usize>(msg, 16), Ok(request));
                assert_eq!(read::<u32>(request, 0), Ok(0x89ab_cdef));
                assert_eq!(read::<u16>(request, 4), Ok(0x1234));
                assert_eq!(read::<u16>(request, 6), Ok(0xffff));
                set(object, 56, 1usize);
                set(msg, 16, reply);
                set(msg, 24, if mode == SHORT_REPLY { 16u32 } else { 24u32 });
                set(c as usize, 0, 0u32);
                if mode == BIG_ENDIAN {
                    set(msg, 8, 0u32);
                    set(reply, 0, 0x4321u16.to_be());
                    set(reply, 8, DATA.to_be());
                    set(reply, 16, RESULT.to_be());
                } else {
                    set(reply, 0, 0x4321u16);
                    set(reply, 8, DATA);
                    set(reply, 16, RESULT);
                }
                if mode == FAIL_SEND {
                    E_FAIL as u64
                } else {
                    0
                }
            }
            0x50 => {
                assert_eq!(references, 2);
                assert_eq!(read::<usize>(msg, 16), Ok(reply));
                set(object, 64, read::<usize>(object, 64).unwrap() + 1);
                0
            }
            0x60 => {
                assert_eq!(references, 2);
                set(b as usize, 0, 3u32);
                set(c as usize, 0, object);
                0
            }
            _ => panic!("unexpected proxy callback {target:#x}"),
        }
    }

    unsafe fn run(guest: &Guest, mode: usize, variadic: bool, numeric: bool) {
        let table: [usize; 7] = std::array::from_fn(|slot| guest.code + 16 * slot);
        let mut request = u64::MAX;
        let mut reply = [0u64; 3];
        let mut input = [0xccu8, 0x34, 0x12, 0xcc, 0xcc, 0xcc];
        let mut format = FORMAT;
        if numeric {
            format[22] = super::super::FC_ENUM16;
            format[28] = 0x0c; // double *
            input[3..5].fill(0);
        }
        let mut output = [0xccu8; 10];
        let iid = [0x42u8; 16];
        let mut channel = [
            table.as_ptr() as usize,
            1,
            ptr::addr_of_mut!(request) as usize,
            reply.as_mut_ptr() as usize,
            iid.as_ptr() as usize,
            output.as_mut_ptr().add(1) as usize,
            0,
            0,
            0,
            mode,
        ];
        let mut iface = [0usize; 9];
        iface[2] = channel[4];
        iface[8] = channel.as_mut_ptr() as usize;
        let mut desc = [0u64; 10];
        set(desc.as_mut_ptr() as usize, 76, 0x20000u32);
        let slots = [
            desc.as_ptr() as u64,
            format.as_ptr() as u64,
            iface.as_mut_ptr() as u64,
            DATA, // upper bits must not widen the ULONG parameter
            input.as_mut_ptr().add(1) as u64,
            if mode == NULL_OUTPUT { 0 } else { channel[5] as u64 },
        ];
        let status = if variadic {
            let [a, b, c, d, e, f] = slots;
            #[cfg(not(target_arch = "x86_64"))]
            {
                rpc::NdrClientCall2(a, b, c, d, e, f, 0, 0, 0, 0, 0, 0)
            }
            #[cfg(target_arch = "x86_64")]
            {
                let call: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64) -> isize =
                    std::mem::transmute(rpc::NdrClientCall2 as *const ());
                call(a, b, c, d, e, f)
            }
        } else {
            let mut storage = [0u8; 49];
            let args = storage.as_mut_ptr().add(1).cast::<u64>();
            args.cast::<[u64; 6]>().write_unaligned(slots);
            rpc::NdrpClientCall2(desc.as_ptr().cast(), format.as_ptr(), args.add(2), 1)
        };
        assert_eq!(channel[1], 1);
        assert_eq!((input[0], input[5], output[0], output[9]), (0xcc, 0xcc, 0xcc, 0xcc));
        assert_eq!(&input[3..5], &[if numeric { 0 } else { 0xcc }; 2]);
        if mode <= BIG_ENDIAN {
            assert_eq!(status as u64, RESULT);
            assert_eq!(&input[1..3], &[0x21, 0x43]);
            assert_eq!(&output[1..9], &DATA.to_le_bytes());
        } else {
            let error = match mode {
                FAIL_GET | FAIL_SEND => E_FAIL,
                SHORT_REPLY => rpc::NdrProxyErrorHandler(BAD as u32),
                NULL_OUTPUT => rpc::NdrProxyErrorHandler(NULL_REF as u32),
                _ => unreachable!(),
            };
            assert_eq!(status as i32, error);
            assert_eq!(&input[1..3], &[0x34, 0x12]);
            assert_eq!(&output[1..9], &[if mode == NULL_OUTPUT { 0xcc } else { 0 }; 8]);
        }
        let expected = match mode {
            NULL_OUTPUT => [0, 0, 0],
            FAIL_GET => [1, 0, 0],
            _ => [1, 1, 1],
        };
        assert_eq!(&channel[6..9], &expected);
    }

    #[test]
    fn both_client_entry_points_preserve_pointer_width_and_commit_complete_replies() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            for variadic in [false, true] {
                for mode in 0..=NULL_OUTPUT {
                    for numeric in [false, true] {
                        run(&guest, mode, variadic, numeric);
                    }
                }
            }
        }
    }

    #[test]
    fn short_stack_and_unsupported_floating_parameters_do_not_enter_com() {
        unsafe {
            let mut desc = [0u64; 10];
            let desc = desc.as_mut_ptr() as usize;
            set(desc, 76, 0x50002u32);
            let format = FORMAT.as_ptr() as usize;
            let slots = [0u64; 4];
            let stack = slots.as_ptr() as usize;
            assert_eq!(invoke(desc, format, stack, Some(stack + 31)), Err(BAD));
            assert_eq!(invoke(desc, format, usize::MAX - 7, None), Err(BAD));
            let mut float = FORMAT;
            float[16] = 0x0a;
            assert_eq!(
                invoke(desc, float.as_ptr() as usize, stack, None),
                Err(super::super::UNSUPPORTED)
            );
        }
    }
}
