//! Local NDR32 Oi2 object methods with integer or pointer arguments and an integer return value.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_stubless.c and .h, Copyright
//! 2001 Ove Kåven, TransGaming Technologies, 2003-2005 and 2007 Robert
//! Shearman for CodeWeavers, include/ndrtypes.h, Copyright 2006 Robert
//! Shearman for CodeWeavers, include/rpcndr.h and rpcdcep.h, Copyright 2000
//! Francois Gouget, and tools/widl/typegen.c, Copyright 2005-2006 Eric Kohl
//! and Robert Shearman, and dlls/rpcrt4/ndr_marshall.c, Copyright 2002
//! Greg Turner and 2003-2006 CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

pub(in super::super) mod client;
pub(in super::super) mod local;
mod record;
pub(in super::super) mod stubless;

use record::{Record, Value};

use super::super::{
    self as rpc,
    ndr::{
        convert::{convert, Format, NDR32},
        stub::{channel, scalar_layout, simple},
        LIMIT,
    },
    CANNOT_SUPPORT as UNSUPPORTED,
};
use super::{
    access, acquire_server, biased, call_method, drop_reference, guest_code, method, read, set, stub_header,
    stub_iid, Uuid, BAD,
};
use crate::types::S_OK;

type Result<T> = std::result::Result<T, i32>;
const ENUM_OUT_OF_RANGE: i32 = 1781; // RPC_X_ENUM_VALUE_OUT_OF_RANGE
const WRONG_VERSION: i32 = 1829; // RPC_X_WRONG_STUB_VERSION
const DISCONNECTED: i32 = 0x8001_0108u32 as i32; // RPC_E_DISCONNECTED
const STUB_UNMARSHAL: u32 = 0;
const STUB_CALL_SERVER: u32 = 1;
const STUB_MARSHAL: u32 = 2;
const FC_AUTO_HANDLE: u8 = 0x33;
const FC_ENUM16: u8 = 0x0d;
const OI_OBJECT_V2: u8 = 0x24;
const OI_RPCFLAGS: u8 = 0x08;
const OI_NEW_INIT: u8 = 0x40;
const OIF_RETURN: u8 = 0x04;
const OIF_EXTENSIONS: u8 = 0x40;
const MUST_SIZE: u16 = 1;
const MUST_FREE: u16 = 2;
const IN: u16 = 8;
const OUT: u16 = 16;
const RETURN: u16 = 32;
const BASETYPE: u16 = 64;
const SIMPLE_REF: u16 = 0x100;
const SERVER_ALLOC_8: u16 = 0x2000;
// The object path accepts This and seven arguments. Ordinary ncalrpc
// managers may also use the integer/pointer dispatcher's wider signatures.
// A final return description has no corresponding argument register.
const MAX_OBJECT_PARAMS: usize = 8;
const MAX_LOCAL_ARGS: usize = 13;
const MAX_PARAMS: usize = MAX_LOCAL_ARGS + 1;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
struct Param {
    attr: u16,
    stack: u16,
    code: u8,
    reserved: u8,
}
const _: () = assert!(size_of::<Param>() == 6);

impl Param {
    fn type_offset(self) -> usize {
        u16::from_le_bytes([self.code, self.reserved]) as usize
    }

    unsafe fn validate(self, desc: usize, offset: usize, last: bool) -> Result<Option<Record>> {
        if self.stack as usize != offset {
            return Err(BAD);
        }
        if self.attr & BASETYPE == 0 {
            // Only a simple reference to a fixed-size, pointer-free record.
            let direction = self.attr & (IN | OUT);
            let attr = self.attr & 0x1fff; // exclude ServerAllocSize
            if last || direction == 0 || attr != MUST_FREE | SIMPLE_REF | direction {
                return Err(UNSUPPORTED);
            }
            let record = Record::parse(desc, self.type_offset())?;
            let allocated = if direction == OUT {
                record.layout().1.div_ceil(8)
            } else {
                0
            };
            if (self.attr >> 13) as usize != allocated {
                return Err(BAD);
            }
            return Ok(Some(record));
        }
        if self.reserved != 0 {
            return Err(BAD);
        }
        // A simple reference points only at a local slot, never at a
        // pointer provided by the incoming wire data.
        let supported = if last {
            self.attr == BASETYPE | OUT | RETURN
        } else {
            self.attr == BASETYPE | IN
                || self.attr == BASETYPE | IN | SIMPLE_REF
                || self.attr == BASETYPE | IN | OUT | SIMPLE_REF
                || self.attr == BASETYPE | OUT | SIMPLE_REF | SERVER_ALLOC_8
        };
        // Floating scalars are safe only behind a pointer. No call here
        // crosses the Win64 XMM register or varargs promotion boundary.
        let scalar = matches!(self.code, 1..=9 | 0x0b | FC_ENUM16 | 0x0e | 0x10 | 0xb8 | 0xb9)
            || self.attr & SIMPLE_REF != 0 && matches!(self.code, 0x0a | 0x0c);
        if !supported || !scalar {
            return Err(UNSUPPORTED);
        }
        Ok(None)
    }
}

#[derive(PartialEq, Eq)]
struct Procedure {
    desc: usize,
    index: usize,
    flags: Option<u32>,
    params: [Param; MAX_PARAMS],
    records: [Option<Record>; MAX_PARAMS],
    count: usize,
}

unsafe fn check_syntax(syntax: usize) -> Result<()> {
    if syntax != 0 && read::<[u8; 20]>(syntax, 0)? != NDR32 {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

impl Procedure {
    unsafe fn load(header: usize, index: usize) -> Result<Self> {
        if index < 3 || index > u16::MAX as usize || index >= read::<u32>(header, 16)? as usize {
            return Err(BAD);
        }
        // MIDL_SERVER_INFO. Both offsets and thunks can be biased by -3
        // to skip IUnknown. Do not inspect the three missing slots.
        let info = read::<usize>(header, 8)?;
        if info == 0 {
            log::warn!("rpcrt4 CStdStubBuffer_Invoke/NdrStubCall2 method {index} lacks MIDL_SERVER_INFO");
            return Err(BAD);
        }
        let [desc, _, string, offsets, thunks, syntax, count, syntaxes] = read::<[usize; 8]>(info, 0)?;
        if count != 0 || syntaxes != 0 || thunks != 0 && biased::<usize>(thunks, index)? != 0 {
            return Err(UNSUPPORTED);
        }
        check_syntax(syntax)?;
        let start = biased::<u16>(offsets, index)?;
        if start == u16::MAX {
            return Err(UNSUPPORTED);
        }
        let proc = Self::parse(desc, string, start as usize)?;
        if proc.index != index {
            return Err(BAD);
        }
        Ok(proc)
    }

    unsafe fn parse(desc: usize, string: usize, mut offset: usize) -> Result<Self> {
        if read::<u32>(desc, 76)? < 0x20000 {
            return Err(WRONG_VERSION); // older -Oi parameter encoding
        }
        let format = Format::new(string)?;
        let [handle, oi] = format.get::<[u8; 2]>(offset)?;
        if handle != FC_AUTO_HANDLE || oi & !(OI_RPCFLAGS | OI_NEW_INIT) != OI_OBJECT_V2 {
            return Err(UNSUPPORTED);
        }
        offset += 2;
        let flags = if oi & OI_RPCFLAGS != 0 {
            let flags = format.get::<u32>(offset)?;
            if flags != 0 {
                return Err(UNSUPPORTED);
            }
            offset += 4;
            Some(flags)
        } else {
            None
        };
        let [op, stack, client_bytes, server_bytes] = format.get::<[u16; 4]>(offset)?;
        let [oif, number] = format.get::<[u8; 2]>(offset + 8)?;
        let count = number as usize;
        // Wine ndr_typelib.c emits MustSize on both directions and
        // every base type. Accept only that complete x64 descriptor.
        let typelib = oif == 0x47 && oi == OI_OBJECT_V2 && client_bytes == 0 && server_bytes == 0;
        if (!typelib && oif & !(OIF_EXTENSIONS | 0x20) != OIF_RETURN) || count > MAX_OBJECT_PARAMS {
            return Err(UNSUPPORTED);
        }
        if op < 3 || count == 0 || stack as usize != (count + 1) * 8 {
            return Err(BAD);
        }
        offset += 10;
        if oif & OIF_EXTENSIONS != 0 {
            let [size, flags] = format.get::<[u8; 2]>(offset)?;
            // Win64 NDR_PROC_HEADER_EXTS64 appends a floating-register
            // mask. No notification, complex return or FP shuffle here.
            if !matches!(size, 8 | 10)
                || typelib && (size != 10 || flags != 1)
                || flags & !1 != 0
                || format.get::<[u8; 6]>(offset + 2)? != [0; 6]
                || size == 10 && format.get::<u16>(offset + 8)? != 0
            {
                return Err(UNSUPPORTED);
            }
            offset += size as usize;
        }
        // Snapshot each descriptor before calling any guest-provided method.
        let mut params = [Param::default(); MAX_PARAMS];
        let mut records = [None; MAX_PARAMS];
        for (i, param) in params[..count].iter_mut().enumerate() {
            *param = format.get(offset + i * 6)?;
            if typelib {
                if param.attr & (MUST_SIZE | BASETYPE) != MUST_SIZE | BASETYPE || i + 1 == count && param.code != 8
                {
                    return Err(UNSUPPORTED);
                }
                // wire_size always calculates the actual widths here.
                param.attr &= !MUST_SIZE;
            }
            records[i] = param.validate(desc, (i + 1) * 8, i == count - 1)?;
        }
        Ok(Self {
            desc,
            index: op as usize,
            flags,
            params,
            records,
            count,
        })
    }

    fn params(&self) -> &[Param] {
        &self.params[..self.count]
    }

    fn compatible(&self, other: &Self) -> bool {
        self.count == other.count
            && self.params().iter().zip(other.params()).enumerate().all(|(i, (a, b))| {
                match (&self.records[i], &other.records[i]) {
                    (Some(left), Some(right)) => a.stack == b.stack && a.attr == b.attr && left.same_shape(right),
                    (None, None) => a == b,
                    _ => false,
                }
            })
    }

    unsafe fn validate_records(&self) -> Result<()> {
        for (param, shape) in self.params().iter().zip(&self.records) {
            if let Some(record) = shape {
                if Record::parse(self.desc, param.type_offset())? != *record {
                    return Err(BAD);
                }
            }
        }
        Ok(())
    }

    fn native_size(&self, index: usize) -> Result<usize> {
        if let Some(record) = &self.records[index] {
            return Ok(record.layout().1);
        }
        Ok(scalar_layout(self.params[index].code)?.1)
    }

    fn wire_size(&self, start: usize, direction: u16, values: &[Value; MAX_PARAMS]) -> Result<usize> {
        let mut cursor = start;
        for (i, (param, value)) in self.params().iter().zip(values).enumerate() {
            if param.attr & direction == 0 {
                continue;
            }
            let (align, size) = if let Some(record) = &self.records[i] {
                record.layout()
            } else {
                // Only 0..=32767 fits the NDR32 enum16 marshal contract.
                if param.code == FC_ENUM16 && value.0[0] as u32 > i16::MAX as u32 {
                    return Err(ENUM_OUT_OF_RANGE);
                }
                let (wire, _) = scalar_layout(param.code)?;
                (wire, wire)
            };
            cursor = cursor
                .checked_next_multiple_of(align)
                .and_then(|n| n.checked_add(size))
                .ok_or(BAD)?;
        }
        Ok(cursor - start)
    }

    unsafe fn transfer(
        &self,
        stub: usize,
        values: &mut [Value; MAX_PARAMS],
        direction: u16,
        writing: bool,
    ) -> Result<()> {
        // Every channel operation can reenter guest code and replace the
        // type table. Validate it again before conversion or copying data.
        self.validate_records()?;
        if !writing {
            convert(stub, self.params.as_ptr() as usize, Some(self.count as i32))?;
        }
        for (i, (param, value)) in self.params().iter().zip(values).enumerate() {
            if param.attr & direction == 0 {
                continue;
            }
            if let Some(record) = &self.records[i] {
                record.transfer(stub, value, writing)?;
            } else {
                simple(stub, value.0.as_mut_ptr() as usize, param.code, writing)?;
            }
        }
        Ok(())
    }

    unsafe fn invoke(
        &self,
        iface: usize,
        index: usize,
        phase: *mut u32,
        data: &mut [Value; MAX_PARAMS],
    ) -> Result<()> {
        let object = acquire_server(iface)?;
        if object == 0 {
            return Err(DISCONNECTED);
        }
        let result = (|| {
            self.validate_records()?;
            let target = method(object, index)?;
            if !guest_code(target) {
                return Err(BAD);
            }
            let mut args = [0u64; 8];
            args[0] = object as u64;
            for (i, param) in self.params()[..self.count - 1].iter().enumerate() {
                args[i + 1] = if param.attr & SIMPLE_REF != 0 {
                    data.as_mut_ptr().add(i) as u64
                } else {
                    data[i].0[0]
                };
            }
            update_phase(phase, STUB_CALL_SERVER)?;
            let [a, b, c, d, e, f, g, h] = args;
            data[self.count - 1].0[0] = crate::call_guest8(target, a, b, c, d, e, f, g, h);
            Ok(())
        })();
        drop_reference(object);
        result
    }
}

unsafe fn update_phase(phase: *mut u32, value: u32) -> Result<()> {
    access(phase as usize, 4, true)?;
    phase.write_unaligned(value);
    Ok(())
}

pub(super) fn builtin(target: usize) -> bool {
    super::matches_export(target, "NdrStubCall2", rpc::NdrStubCall2 as *const () as usize)
        || super::matches_export(target, "NdrStubCall", rpc::NdrStubCall as *const () as usize)
}

pub(super) unsafe fn validate(header: usize, index: usize) -> Result<()> {
    Procedure::load(header, index).map(|_| ())
}

pub(in super::super) unsafe fn call(
    iface: *mut u8,
    channel: *mut u8,
    message: *mut u8,
    phase: *mut u32,
) -> Result<i32> {
    if iface.is_null() {
        return Err(UNSUPPORTED); // Non-object RPC requires a separate transport.
    }
    let (iface, channel, msg) = (iface as usize, channel as usize, message as usize);
    access(msg, 80, true)?;
    if (phase as usize) < msg + 80 && msg < (phase as usize).saturating_add(4) {
        return Err(BAD);
    }
    // Microsoft Learn's NdrStubCall2 contract exposes the active phase to
    // exception handlers. The phase pointer itself may be unaligned.
    update_phase(phase, STUB_UNMARSHAL)?;
    let index = read::<u32>(msg, 28)? as usize;
    let owner = super::typeinfo::retain(iface)?;
    let header = stub_header(iface)?;
    let iid = read::<Uuid>(stub_iid(iface)?, 0)?;
    let proc = Procedure::load(header, index)?;
    check_syntax(read(msg, 32)?)?;
    if read::<u32>(msg, 24)? as usize > LIMIT || !guest_code(method(channel, 3)?) {
        return Err(BAD);
    }
    let mut frame = [0u64; 50]; // Win64 MIDL_STUB_MESSAGE
    let stub = frame.as_mut_ptr() as usize;
    channel::stub_initialize(msg, stub, proc.desc, channel)?;
    access(msg, 80, true)?;
    if let Some(flags) = proc.flags {
        set(msg, 72, flags);
    }
    let mut data = [Value::default(); MAX_PARAMS];
    proc.transfer(stub, &mut data, IN, false)?;

    if let Some(owner) = &owner {
        owner.validate()?;
    }
    proc.invoke(iface, index, phase, &mut data)?;
    if let Some(owner) = &owner {
        owner.validate()?;
    }
    update_phase(phase, STUB_MARSHAL)?;
    if stub_header(iface)? != header
        || read::<Uuid>(stub_iid(iface)?, 0)? != iid
        || read::<u32>(msg, 28)? as usize != index
    {
        return Err(BAD);
    }
    proc.validate_records()?;
    let requested = proc.wire_size(0, OUT, &data)?;
    set(stub, 8, 0usize);
    set(stub, 40, requested as u32);
    channel::stub_get(iface, channel, stub)?;
    let result = (|| {
        if let Some(owner) = &owner {
            owner.validate()?;
        }
        let start = read::<usize>(msg, 16)?;
        // Preflight the entire reply including actual alignment before
        // modifying the first byte. The channel may return a larger buffer.
        if proc.wire_size(start, OUT, &data)? > requested {
            return Err(BAD);
        }
        proc.transfer(stub, &mut data, OUT, true)?;
        let used = read::<usize>(stub, 8)?.checked_sub(start).ok_or(BAD)?;
        if used > requested {
            return Err(BAD);
        }
        access(msg, 80, true)?;
        set(msg, 24, used as u32);
        Ok(S_OK)
    })();
    if result.is_err() && access(msg, 80, true).is_ok() {
        let _ = call_method(channel, 5, msg, 0);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::tests::Guest;
    use super::*;

    // Win64 -Oicf header followed by seven arguments and an HRESULT.
    // Offsets 32..56 exercise slots past RCX/RDX/R8/R9.
    const FORMAT: [u8; 74] = [
        0x33, 0x6c, 0, 0, 0, 0, 3, 0, 72, 0, 32, 0, 20, 0, 0x44, 8, 10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x48, 0, 8, 0,
        1, 0, // in BYTE
        0x48, 0, 16, 0, 9, 0, // in ULONG
        0x58, 1, 24, 0, 6, 0, // in/out SHORT *
        0x50, 0x21, 32, 0, 11, 0, // out hyper *
        0x48, 0, 40, 0, 11, 0, // in hyper
        0x48, 1, 48, 0, 9, 0, // in ULONG *
        0x48, 0, 56, 0, 0xb8, 0, // in INT3264
        0x70, 0, 64, 0, 8, 0, // return LONG
    ];
    const HYPER: u64 = 0x1234_5678_9abc_def0;
    const SENTINEL: u64 = 0xaaaa_aaaa_aaaa_aaaa;

    #[derive(Default)]
    struct Fixture {
        desc: [u64; 10],
        info: [usize; 8],
        offsets: [u16; 4],
        format: [u64; 10],
        iid: Uuid,
        header: [usize; 5],
        stub: [usize; 6],
        methods: [usize; 4],
        server: [usize; 4], // vtable, refs, phase, calls
        transport: [usize; 7],
        channel: [usize; 8], // vtable, iid, phase, reply, contexts, gets, frees, status
        msg: [u64; 11],
        phase: [u8; 6],
        request: [u64; 4],
        reply: [u64; 4],
    }

    impl Fixture {
        unsafe fn new(code: usize) -> Box<Self> {
            let mut f = Box::<Self>::default();
            f.format[0] = SENTINEL;
            set(f.format.as_mut_ptr() as usize, 1, FORMAT);
            set(f.desc.as_mut_ptr() as usize, 76, 0x50002u32);
            f.info[0] = f.desc.as_ptr() as usize;
            f.info[2] = f.format.as_ptr() as usize;
            f.info[3] = f.offsets.as_ptr() as usize;
            f.offsets[3] = 1;
            f.header = [f.iid.as_ptr() as usize, f.info.as_ptr() as usize, 4, 0, 0];
            f.stub[0] = f.header.as_ptr().add(4) as usize;
            f.stub[2] = f.server.as_mut_ptr() as usize;
            f.methods = [0, code + 0x10, code + 0x20, code + 0x30];
            f.phase.fill(0xa5);
            f.server = [f.methods.as_ptr() as usize, 1, f.phase.as_mut_ptr() as usize + 1, 0];
            f.transport = [0, 0, 0, code + 0x50, 0, code + 0x60, code + 0x70];
            f.channel[0] = f.transport.as_ptr() as usize;
            f.channel[1] = f.header[0];
            f.channel[2] = f.server[2];
            f.channel[3] = f.reply.as_mut_ptr() as usize;
            f.msg.fill(SENTINEL);
            f.reply.fill(SENTINEL);
            let msg = f.message() as usize;
            set(msg, 0, [0u64; 10]);
            set(msg, 8, 0x10u32);
            set(msg, 16, f.request.as_mut_ptr() as usize + 1);
            set(msg, 24, [31u32, 3]);
            set(msg, 72, u32::MAX);
            let base = f.request.as_mut_ptr() as usize;
            set(base, 1, 0x7fu8);
            set(base, 4, 0xfedc_ba98u32);
            set(base, 8, 0x1234u16);
            set(base, 16, HYPER);
            set(base, 24, 0x9876u32);
            set(base, 28, -3i32);
            f
        }

        unsafe fn message(&mut self) -> *mut u8 {
            self.msg.as_mut_ptr().cast::<u8>().add(1)
        }

        unsafe fn run(&mut self) -> Result<i32> {
            call(
                self.stub.as_mut_ptr().cast(),
                self.channel.as_mut_ptr().cast(),
                self.message(),
                self.phase.as_mut_ptr().add(1).cast(),
            )
        }
    }

    unsafe fn dispatch(target: u64, this: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
        let object = this as usize;
        let check_phase = |expected| {
            let phase = read::<usize>(object, 16).unwrap();
            if phase != 0 {
                assert_eq!(read::<u32>(phase, 0), Ok(expected));
            }
        };
        match target & 4095 {
            0x10 | 0x20 => {
                let refs = read::<usize>(object, 8).unwrap();
                let next = if target & 4095 == 0x10 { refs + 1 } else { refs - 1 };
                set(object, 8, next);
                next as u64
            }
            0x30 => {
                check_phase(STUB_CALL_SERVER);
                assert_eq!(read::<usize>(object, 8), Ok(2));
                assert_eq!((b, c, f, h), (0x7f, 0xfedc_ba98, HYPER, (-3i64) as u64));
                assert_eq!(read::<u16>(d as usize, 0), Ok(0x1234));
                assert_eq!(read::<u32>(g as usize, 0), Ok(0x9876));
                assert_eq!(read::<u64>(e as usize, 0), Ok(0));
                set(d as usize, 0, 0x4567u16);
                set(e as usize, 0, HYPER + 1);
                set(object, 24, 1usize);
                0xdead_beef_8000_4005 // application HRESULT is wire data
            }
            0x50 => {
                check_phase(STUB_MARSHAL);
                assert_eq!(read::<usize>(object, 8), Ok(c as usize));
                assert_eq!(read::<u32>(b as usize, 24), Ok(20));
                set(object, 40, 1usize);
                set(b as usize, 16, read::<usize>(object, 24).unwrap());
                set(b as usize, 24, 24u32); // allocator's larger capacity
                read::<usize>(object, 56).unwrap() as u64
            }
            0x60 => {
                set(object, 48, 1usize);
                0
            }
            0x70 => {
                check_phase(STUB_UNMARSHAL);
                set(object, 32, 1usize);
                set(b as usize, 0, 3u32);
                set(c as usize, 0, object);
                0
            }
            _ => panic!("unexpected interpreter callback {target:#x}"),
        }
    }

    #[test]
    fn oif_integer_call_observes_phase_stack_references_and_reply_length() {
        unsafe {
            let guest = Guest::with_dispatcher(dispatch);
            for mode in 0..6 {
                let mut f = Fixture::new(guest.code);
                if mode >= 4 {
                    // Identical wire widths, different native referents.
                    set(f.info[2], 1 + 42, FC_ENUM16);
                    set(f.info[2], 1 + 48, 0x0cu8); // double *
                    set(f.info[2], 1 + 60, 0x0au8); // float *
                }
                let stub = f.stub.as_mut_ptr().cast();
                let channel = f.channel.as_mut_ptr().cast();
                let message = f.message();
                let phase = f.phase.as_mut_ptr().add(1).cast::<u32>();
                if matches!(mode, 1 | 5) {
                    let input = f.request.as_mut_ptr().cast::<u8>();
                    for (offset, len) in [(4, 4), (8, 2), (16, 8), (24, 4), (28, 4)] {
                        std::slice::from_raw_parts_mut(input.add(offset), len).reverse();
                    }
                    set(message as usize, 8, 0u32); // big-endian NDR32
                    set(message as usize, 32, NDR32.as_ptr() as usize);
                }
                if mode < 2 {
                    let invoke = if mode == 0 { rpc::NdrStubCall2 } else { rpc::NdrStubCall };
                    assert_eq!(invoke(stub, channel, message, phase), S_OK);
                    assert_eq!(phase.read_unaligned(), STUB_MARSHAL);
                } else {
                    f.server[2] = 0;
                    f.channel[2] = 0;
                    let dispatch = [0usize, 0, 0, rpc::NdrStubCall2 as *const () as usize];
                    if mode == 3 {
                        f.header[3] = dispatch.as_ptr() as usize;
                    }
                    assert_eq!(rpc::CStdStubBuffer_Invoke(stub, message, channel), S_OK);
                }
                assert_eq!(read::<usize>(message as usize, 16), Ok(f.channel[3]));
                assert_eq!(read::<u32>(message as usize, 24), Ok(20));
                assert_eq!(read::<u32>(message as usize, 72), Ok(0));
                assert_eq!((f.server[1], f.server[3]), (1, 1));
                assert_eq!(&f.channel[4..7], &[1, 1, 0]);
                assert_eq!(f.reply, [0x4567, HYPER + 1, 0xaaaa_aaaa_8000_4005, SENTINEL]);
                assert_eq!((f.phase[0], f.phase[5]), (0xa5, 0xa5));
                assert_eq!((f.msg[0] as u8, f.msg[10] >> 8), (0xaa, SENTINEL >> 8));
            }
        }
    }

    #[test]
    fn invalid_oi2_shapes_and_short_inputs_never_call_the_object() {
        unsafe {
            let guest = Guest::with_dispatcher(dispatch);
            let mut f = Fixture::new(guest.code);
            let format = f.info[2] + 1;
            for (offset, value) in [
                (0, 0x31u8),
                (1, 0x6d),
                (6, 4),
                (8, 0),
                (14, 0x4c),
                (15, 9),
                (16, 255),
                (17, 8),
                (24, 1),
                (26, 0x58),
                (28, 0),
                (30, 0x0a),
                (54, 0x0c),
                (72, 0x0a),
                (72, 0x0c),
                (44, 0x11),
                (68, 0x48),
            ] {
                set(format, offset, value);
                assert!(f.run().is_err(), "accepted malformed field at {offset}");
                set(format, offset, FORMAT[offset]);
            }
            let short = crate::heap::alloc(9, true);
            assert!(!short.is_null());
            set(short as usize, 1, 0x33u8);
            set(short as usize, 2, 0x6cu8);
            f.info[2] = short as usize;
            assert_eq!(f.run(), Err(BAD));
            f.info[2] = format - 1;
            assert!(crate::heap::free(short));
            let thunks = [0usize, 0, 0, guest.code + 0x30];
            f.info[4] = thunks.as_ptr() as usize;
            assert_eq!(f.run(), Err(UNSUPPORTED));
            f.info[4] = 0;
            set(f.desc.as_mut_ptr() as usize, 76, 0x10001u32);
            assert_eq!(f.run(), Err(WRONG_VERSION));
            set(f.desc.as_mut_ptr() as usize, 76, 0x50002u32);
            assert_eq!(f.channel[4], 0);
            set(f.message() as usize, 24, 30u32);
            assert_eq!(f.run(), Err(BAD));
            assert_eq!((f.server[1], f.server[3], f.channel[5]), (1, 0, 0));
            assert_eq!(f.reply, [SENTINEL; 4]);
        }
    }

    #[test]
    fn truncated_server_metadata_and_out_of_range_enums_stop_before_reply_allocation() {
        unsafe {
            let guest = Guest::with_dispatcher(dispatch);
            let mut f = Fixture::new(guest.code);
            for (field, bytes) in [
                (std::ptr::addr_of_mut!(f.info[0]), 79),
                (std::ptr::addr_of_mut!(f.info[3]), 7),
                (std::ptr::addr_of_mut!(f.header[1]), 63),
            ] {
                let source = field.read_unaligned();
                let short = crate::heap::alloc(bytes, true);
                assert!(!short.is_null());
                std::ptr::copy_nonoverlapping(source as *const u8, short.cast(), bytes);
                field.write_unaligned(short as usize);
                assert_eq!(f.run(), Err(BAD));
                field.write_unaligned(source);
                assert!(crate::heap::free(short));
                assert_eq!(f.channel[4], 0);
            }
            // The server returns a DWORD outside the enum16 range. No
            // partial data or unused channel allocation may be published.
            set(f.info[2], 1 + 72, FC_ENUM16);
            assert_eq!(f.run(), Err(ENUM_OUT_OF_RANGE));
            assert_eq!(read::<u32>(f.server[2], 0), Ok(STUB_MARSHAL));
            assert_eq!((f.server[1], f.server[3]), (1, 1));
            assert_eq!(&f.channel[4..7], &[1, 0, 0]);
            assert_eq!(f.reply, [SENTINEL; 4]);
        }
    }

    #[test]
    fn failed_channel_or_invalid_reply_preserves_call_status_and_balances_storage() {
        unsafe {
            let guest = Guest::with_dispatcher(dispatch);
            for failed in [true, false] {
                let mut f = Fixture::new(guest.code);
                let error = if failed {
                    f.channel[7] = crate::types::E_FAIL as usize;
                    crate::types::E_FAIL
                } else {
                    f.channel[3] += 7;
                    BAD
                };
                assert_eq!(f.run(), Err(error));
                assert_eq!(read::<u32>(f.server[2], 0), Ok(STUB_MARSHAL));
                assert_eq!((f.server[1], f.server[3]), (1, 1));
                assert_eq!(&f.channel[4..7], &[1, 1, usize::from(!failed)]);
                assert_eq!(f.reply, [SENTINEL; 4]);
            }
        }
    }
}
