//! NDR32 Oi2 procedures on local RPC bindings. The Microsoft Win64 stack
//! layout, binding headers and syntax selection follow Wine 12.0-rc2
//! dlls/rpcrt4/ndr_stubless.c and .h (Copyright 2001 Ove Kåven for
//! TransGaming Technologies, 2003-2005 and 2007 Robert Shearman for
//! CodeWeavers), include/ndrtypes.h (Copyright 2006 Robert Shearman),
//! include/rpcndr.h (Copyright 2000 Francois Gouget) and tools/widl/typegen.c
//! (Copyright 2005-2006 Eric Kohl and Robert Shearman). LGPL-2.1-or-later.
//!
//! The object and non-object interpreters share the checked scalar and
//! fixed-record argument plans. A primitive binding and RPC_ASYNC_STATE
//! occupy Win64 argument slots but are absent from the wire parameters.

use super::{
    check_syntax,
    client::{self, Arguments},
    read, rpc, set, update_phase, Format, Param, Procedure, Result, Value, BAD, FC_AUTO_HANDLE, IN,
    MAX_LOCAL_ARGS, MAX_PARAMS, NDR32, OIF_EXTENSIONS, OIF_RETURN, OI_NEW_INIT, OI_RPCFLAGS, OUT,
    SIMPLE_REF, STUB_CALL_SERVER, STUB_MARSHAL, STUB_UNMARSHAL, UNSUPPORTED, WRONG_VERSION,
};
use rpc::{
    asynchronous,
    calls::{self, Signal},
    managers,
    ndr::stub,
    transport::{self, Message},
};
use std::ptr;
use std::sync::Arc;

const FC_BIND_PRIMITIVE: u8 = 0x32;
const OI_OBJECT: u8 = 4;
const OIF_ASYNC: u8 = 0x80;
const UNSUPPORTED_SYNTAX: i32 = 1730;
const SYNTAX_SIZE: usize = 80;
const MAX_SYNTAXES: usize = 16;

#[derive(Clone, Copy)]
enum Binding {
    Explicit { index: usize, indirect: bool },
    Implicit,
    Automatic,
}

struct Plan {
    proc: Procedure,
    binding: Binding,
    asynchronous: bool,
    returns: bool,
}

#[derive(Clone, Copy)]
struct Source {
    descriptor: usize,
    string: usize,
    offset: usize,
    index: Option<usize>,
    types: Option<usize>,
}

impl Source {
    unsafe fn select(
        descriptor: usize,
        mut string: usize,
        mut offsets: usize,
        syntax: usize,
        count: usize,
        syntaxes: usize,
        index: usize,
    ) -> Result<Self> {
        if index > 0x7fff {
            return Err(1745);
        }
        let types = if count == 0 {
            if syntaxes != 0 {
                return Err(BAD);
            }
            check_syntax(syntax)?;
            None
        } else {
            if count > MAX_SYNTAXES {
                return Err(UNSUPPORTED);
            }
            let table = Format::new(syntaxes)?;
            let mut selected = None;
            for i in 0..count {
                let pos = i * SYNTAX_SIZE;
                if table.get::<[u8; 20]>(pos)? == NDR32 {
                    string = table.get(pos + 32)?;
                    offsets = table.get(pos + 40)?;
                    selected = Some(table.get::<usize>(pos + 48)?);
                    break;
                }
            }
            Some(selected.ok_or(UNSUPPORTED_SYNTAX)?)
        };
        // Ordinary RPC starts at method 0. Only the COM form may omit
        // IUnknown and address a table through an artificial -3 bias.
        let offset = if index < 3 {
            read::<u16>(offsets, index * 2)?
        } else {
            super::biased::<u16>(offsets, index)?
        };
        if offset == u16::MAX {
            return Err(UNSUPPORTED);
        }
        Ok(Self {
            descriptor,
            string,
            offset: offset as usize,
            index: Some(index),
            types,
        })
    }

    unsafe fn header(&self) -> Result<[u8; 2]> {
        Format::new(self.string)?.get(self.offset)
    }

    unsafe fn proxy(info: usize, index: usize) -> Result<Self> {
        let [desc, string, offsets, syntax, count, syntaxes] = read::<[usize; 6]>(info, 0)?;
        Self::select(desc, string, offsets, syntax, count, syntaxes, index)
    }

    unsafe fn server(msg: &Message) -> Result<Self> {
        let index = msg.op()?;
        let info = read::<usize>(msg.interface, 80)?;
        let [desc, _, string, offsets, thunks, syntax, count, syntaxes] =
            read::<[usize; 8]>(info, 0)?;
        if thunks != 0 && read::<usize>(thunks, index * 8)? != 0 {
            return Err(UNSUPPORTED);
        }
        if read::<usize>(desc, 0)? != msg.interface {
            return Err(BAD);
        }
        Self::select(desc, string, offsets, syntax, count, syntaxes, index)
    }
}

impl Plan {
    unsafe fn parse(src: Source, asynchronous: bool) -> Result<Self> {
        let descriptor = src.descriptor;
        if read::<u32>(descriptor, 76)? < 0x20000 {
            return Err(WRONG_VERSION);
        }
        let fmt = Format::new(src.string)?;
        let [kind, oi] = src.header()?;
        if oi & !(OI_RPCFLAGS | OI_NEW_INIT) != 0 {
            return Err(UNSUPPORTED);
        }
        let mut pos = src.offset + 2;
        let flags = if oi & OI_RPCFLAGS != 0 {
            let flags = fmt.get::<u32>(pos)?;
            if flags & !(1 | 0x2000_0000 | 0x4000_0000) != 0 {
                return Err(UNSUPPORTED);
            }
            pos += 4;
            Some(flags)
        } else {
            None
        };
        let [op, bytes] = fmt.get::<[u16; 2]>(pos)?;
        pos += 4;
        if op > 0x7fff || src.index.is_some_and(|v| v != op as usize) {
            return Err(BAD);
        }
        let binding = match kind {
            0 => {
                let [tag, flag] = fmt.get::<[u8; 2]>(pos)?;
                if tag != FC_BIND_PRIMITIVE || !matches!(flag, 0 | 1 | 0x80) {
                    return Err(UNSUPPORTED);
                }
                let offset = fmt.get::<u16>(pos + 2)? as usize;
                pos += 4;
                if offset % 8 != 0 || asynchronous && offset == 0 {
                    return Err(BAD);
                }
                Binding::Explicit {
                    index: offset / 8,
                    indirect: flag != 0,
                }
            }
            FC_BIND_PRIMITIVE => Binding::Implicit,
            FC_AUTO_HANDLE => Binding::Automatic,
            _ => return Err(UNSUPPORTED),
        };
        let [oif, number] = fmt.get::<[u8; 2]>(pos + 4)?;
        let count = number as usize;
        let returns = oif & OIF_RETURN != 0;
        if count > MAX_PARAMS
            || oif & !(OIF_RETURN | OIF_EXTENSIONS | OIF_ASYNC) != 0
            || (oif & OIF_ASYNC != 0) != asynchronous
        {
            return Err(UNSUPPORTED);
        }
        let slots = count
            + usize::from(matches!(binding, Binding::Explicit { .. }))
            + usize::from(asynchronous);
        if bytes as usize != slots * 8 || returns && count == 0 {
            return Err(BAD);
        }
        let arguments = slots - usize::from(returns);
        if arguments > MAX_LOCAL_ARGS {
            return Err(UNSUPPORTED);
        }
        if matches!(binding, Binding::Explicit {index, ..} if index >= arguments) {
            return Err(BAD);
        }
        pos += 6;
        if oif & OIF_EXTENSIONS != 0 {
            let [size, extra] = fmt.get::<[u8; 2]>(pos)?;
            if !matches!(size, 8 | 10)
                || extra & !1 != 0
                || fmt.get::<[u8; 6]>(pos + 2)? != [0; 6]
                || size == 10 && fmt.get::<u16>(pos + 8)? != 0
            {
                return Err(UNSUPPORTED);
            }
            pos += size as usize;
        }
        let mut slot = usize::from(asynchronous);
        let mut params = [Param::default(); MAX_PARAMS];
        let mut records = [None; MAX_PARAMS];
        for (i, param) in params[..count].iter_mut().enumerate() {
            if matches!(binding, Binding::Explicit {index, ..} if index == slot) {
                slot += 1;
            }
            *param = fmt.get(pos + 6 * i)?;
            records[i] = param.validate(descriptor, slot * 8, returns && i + 1 == count)?;
            if let (Some(_), Some(types)) = (&records[i], src.types) {
                if read::<usize>(descriptor, 64)? != types {
                    return Err(UNSUPPORTED);
                }
            }
            slot += 1;
        }
        let proc = Procedure {
            desc: descriptor,
            index: op as usize,
            flags,
            params,
            records,
            count,
        };
        Ok(Self {
            proc,
            binding,
            asynchronous,
            returns,
        })
    }

    fn inputs(&self) -> usize {
        self.proc.count - usize::from(self.returns)
    }

    fn slots(&self) -> usize {
        self.inputs()
            + usize::from(self.asynchronous)
            + usize::from(matches!(self.binding, Binding::Explicit { .. }))
    }

    fn width(&self) -> Result<usize> {
        if self.returns {
            self.proc.native_size(self.inputs())
        } else {
            Ok(0)
        }
    }

    unsafe fn capture(
        &self,
        base: usize,
        limit: Option<usize>,
    ) -> Result<(usize, usize, Arguments)> {
        let slots = self.slots();
        let end = base.checked_add(8 * slots).ok_or(BAD)?;
        if limit.is_some_and(|bound| end > bound) {
            return Err(BAD);
        }
        let args = Format::new(base)?;
        let state = if self.asynchronous {
            args.get::<usize>(0)?
        } else {
            0
        };
        let values = Arguments::capture(&self.proc, &args, self.inputs())?;
        let handle = match self.binding {
            Binding::Explicit { index, indirect } => {
                let slot = args.get::<usize>(index * 8)?;
                if indirect {
                    read(slot, 0)?
                } else {
                    slot
                }
            }
            Binding::Implicit => {
                let slot = read::<usize>(self.proc.desc, 24)?;
                if slot == 0 {
                    return Err(rpc::INVALID_BINDING);
                }
                read(slot, 0)?
            }
            Binding::Automatic => {
                let mut reserved = [(0usize, 0usize); MAX_PARAMS + 2];
                reserved[..MAX_PARAMS].copy_from_slice(&values.destinations);
                reserved[MAX_PARAMS] = (base, slots * 8);
                if self.asynchronous {
                    reserved[MAX_PARAMS + 1] = (state, 112);
                }
                rpc::names::automatic(self.proc.desc, &reserved, Ok)?
            }
        };
        Ok((handle, state, values))
    }

    unsafe fn exchange(
        self,
        handle: usize,
        mut args: Arguments,
        signal: Arc<Signal>,
    ) -> Result<Reply> {
        let requested = self.proc.wire_size(0, IN, &args.values)?;
        let mut bytes = Vec::<u8>::new();
        bytes
            .try_reserve_exact(requested.max(8))
            .map_err(|_| rpc::OUT_OF_MEMORY)?;
        bytes.resize(requested, 0);
        let mut message = Message::request(
            handle,
            read(self.proc.desc, 0)?,
            self.proc.index,
            self.proc.flags.unwrap_or(0),
        );
        let address = ptr::addr_of_mut!(message) as usize;
        let mut frame = [0u64; 50];
        let stub = frame.as_mut_ptr() as usize;
        let window = |message: &mut Message, data: &mut [u8]| {
            let start = data.as_mut_ptr() as usize;
            message.buffer = start;
            message.length = data.len() as u32;
            set(stub, 0, [address, start, start, start + data.len()]);
            set(stub, 40, data.len() as u32);
            set(stub, 56, 1u8);
            set(stub, 168, self.proc.desc);
        };
        window(&mut message, &mut bytes);
        self.proc.transfer(stub, &mut args.values, IN, true)?;
        let mut response = transport::exchange(message, bytes, signal)?;
        window(&mut message, &mut response);
        self.proc.transfer(stub, &mut args.values, OUT, false)?;
        Ok(Reply { plan: self, args })
    }

    unsafe fn invoke(
        &self,
        msg: &Message,
        target: usize,
        data: &mut [Value; MAX_PARAMS],
    ) -> Result<()> {
        let mut args = [0u64; MAX_LOCAL_ARGS];
        let mut handle = msg.handle;
        if let Binding::Explicit { index, indirect } = self.binding {
            args[index] = if indirect {
                ptr::addr_of_mut!(handle) as u64
            } else {
                handle as u64
            };
        }
        for (i, param) in self.proc.params()[..self.inputs()].iter().enumerate() {
            args[param.stack as usize / 8] = if param.attr & SIMPLE_REF != 0 {
                data.as_mut_ptr().add(i) as u64
            } else {
                data[i].0[0]
            };
        }
        if !rpc::guest_callback(target) {
            return Err(BAD);
        }
        let invoke = |slots: [u64; MAX_LOCAL_ARGS]| -> Result<u64> {
            let [a, b, c, d, e, f, g, h, i, j, k, l, _] = slots;
            match self.slots() {
                0..=8 => Ok(crate::call_guest8(target, a, b, c, d, e, f, g, h)),
                9 => crate::call_guest9(target, [a, b, c, d, e, f, g, h, i]).ok_or(UNSUPPORTED),
                10 => {
                    crate::call_guest10(target, [a, b, c, d, e, f, g, h, i, j]).ok_or(UNSUPPORTED)
                }
                11 => crate::call_guest11(target, [a, b, c, d, e, f, g, h, i, j, k])
                    .ok_or(UNSUPPORTED),
                12 => crate::call_guest12(target, [a, b, c, d, e, f, g, h, i, j, k, l])
                    .ok_or(UNSUPPORTED),
                13 => crate::call_guest13(target, slots).ok_or(UNSUPPORTED),
                _ => Err(UNSUPPORTED),
            }
        };
        let result = if self.asynchronous {
            asynchronous::server(self.width()?, |state| {
                args[0] = state as u64;
                invoke(args).map(|_| ())
            })?
        } else {
            invoke(args)?
        };
        if self.returns {
            data[self.inputs()].0[0] = result;
        }
        Ok(())
    }
}

pub(in super::super::super) struct Reply {
    plan: Plan,
    args: Arguments,
}

impl Reply {
    unsafe fn publish(&self) -> Result<u64> {
        self.plan.proc.validate_records()?;
        self.args.publish(&self.plan.proc, false)?;
        Ok(if self.plan.returns {
            self.args.values[self.plan.inputs()].0[0]
        } else {
            0
        })
    }

    pub(in super::super::super) unsafe fn complete(&self, destination: usize) -> Result<()> {
        let width = self.plan.width()?;
        if width == 0 {
            if destination != 0 {
                return Err(rpc::INVALID_ARG);
            }
        } else {
            stub::access(destination, width, true).map_err(|_| rpc::INVALID_ARG)?;
        }
        let result = self.publish()?;
        if width > 0 {
            ptr::copy_nonoverlapping(result.to_le_bytes().as_ptr(), destination as *mut u8, width);
        }
        Ok(())
    }
}

unsafe fn execute(
    src: Source,
    stack: usize,
    limit: Option<usize>,
    asynchronous: bool,
) -> Result<isize> {
    if src.header()?[1] & OI_OBJECT != 0 {
        if asynchronous {
            return Err(UNSUPPORTED);
        }
        let proc = Procedure::parse(src.descriptor, src.string, src.offset)?;
        if src.index.is_some_and(|i| proc.index != i) {
            return Err(BAD);
        }
        return Ok(client::result(client::execute(&proc, stack, limit)));
    }
    let plan = Plan::parse(src, asynchronous)?;
    let (handle, state, args) = plan.capture(stack, limit)?;
    let signal = Arc::new(Signal::default());
    if asynchronous {
        asynchronous::begin(state, signal.clone())?;
        let reply = plan.exchange(handle, args, signal);
        asynchronous::deliver(state, reply)?;
        Ok(0)
    } else {
        Ok(plan.exchange(handle, args, signal)?.publish()? as isize)
    }
}

pub(in super::super::super) unsafe fn ordinary(format: usize) -> bool {
    matches!(read::<[u8;2]>(format,0), Ok([0 | FC_BIND_PRIMITIVE | FC_AUTO_HANDLE,oi]) if oi & OI_OBJECT == 0)
}

/// Serialization uses the same Oi2 header, parameter directions and Win64
/// stack offsets as the interpreter. It has no transport or server manager.
/// The synthetic return slot lives in the native operation frame.
pub(in super::super::super) unsafe fn serialized_fields(
    descriptor: usize,
    string: usize,
    stack: usize,
    bound: Option<usize>,
    handle: usize,
    encode: bool,
    result: usize,
) -> Result<(u32, Vec<(usize, u8)>)> {
    let src = Source {
        descriptor,
        string,
        offset: 0,
        index: None,
        types: None,
    };
    let plan = Plan::parse(src, false)?;
    if plan.proc.flags.is_some_and(|flags| flags != 0)
        || plan.proc.records.iter().any(Option::is_some)
    {
        return Err(UNSUPPORTED);
    }
    let slots = plan.inputs() + usize::from(matches!(plan.binding, Binding::Explicit { .. }));
    let end = stack.checked_add(slots * 8).ok_or(BAD)?;
    if bound.is_some_and(|limit| end > limit) {
        return Err(BAD);
    }
    if slots != 0 {
        stub::access(stack, slots * 8, false)?;
    }
    if let Binding::Explicit { index, indirect } = plan.binding {
        if indirect {
            return Err(UNSUPPORTED);
        }
        if read::<usize>(stack, index * 8)? != handle {
            return Err(BAD);
        }
    }
    let mut fields = Vec::new();
    fields
        .try_reserve_exact(plan.proc.count)
        .map_err(|_| rpc::OUT_OF_MEMORY)?;
    let direction = if encode { IN } else { OUT };
    for (i, param) in plan.proc.params().iter().enumerate() {
        if param.attr & direction == 0 {
            continue;
        }
        let address = if plan.returns && i == plan.inputs() {
            result
        } else if param.attr & SIMPLE_REF != 0 {
            read::<usize>(stack, param.stack as usize)?
        } else {
            stack.checked_add(param.stack as usize).ok_or(BAD)?
        };
        if address == 0 {
            return Err(1780);
        }
        let (_, native) = stub::scalar_layout(param.code)?;
        if !encode && address < end && stack < address.saturating_add(native) {
            return Err(1784);
        }
        fields.push((address, param.code));
    }
    Ok((plan.proc.index as u32, fields))
}

pub(in super::super::super) unsafe fn direct(
    descriptor: usize,
    string: usize,
    stack: usize,
    limit: Option<usize>,
    asynchronous: bool,
) -> Result<isize> {
    let src = Source {
        descriptor,
        string,
        offset: 0,
        index: None,
        types: None,
    };
    execute(src, stack, limit, asynchronous)
}

// On ARM64 win64_varargs_thunk can use the guest's full incoming stack
// range. Direct native calls instead spill into a fixed twelve-slot array.
pub(in super::super::super) fn variadic_limit(base: usize) -> Result<Option<usize>> {
    let (low, high) = crate::incoming_rsp();
    if low != 0 && low as usize == base {
        Ok(Some(high as usize))
    } else if cfg!(target_arch = "x86_64") {
        Ok(None)
    } else {
        Ok(Some(base.checked_add(12 * 8).ok_or(BAD)?))
    }
}

pub(in super::super::super) unsafe fn variadic(
    args: *const u64,
    proxy: bool,
    asynchronous: bool,
) -> Result<isize> {
    let base = args as usize;
    let limit = variadic_limit(base)?;
    let stack = base.checked_add(if proxy { 24 } else { 16 }).ok_or(BAD)?;
    if limit.is_some_and(|bound| stack > bound) {
        return Err(BAD);
    }
    if proxy {
        let [info, op, retval] = read::<[usize; 3]>(base, 0)?;
        if retval != 0 {
            return Err(UNSUPPORTED);
        } // complex return pointer
        let src = Source::proxy(info, op as u32 as usize)?;
        execute(src, stack, limit, asynchronous)
    } else {
        let [desc, format] = read::<[usize; 2]>(base, 0)?;
        direct(desc, format, stack, limit, asynchronous)
    }
}

pub(in super::super::super) unsafe fn server(
    address: usize,
    asynchronous: bool,
    phase: *mut u32,
) -> Result<i32> {
    let current = calls::current().ok_or(calls::NO_CALL)?;
    if current.message != address {
        return Err(rpc::INVALID_BINDING);
    }
    let msg = Message::load(address)?;
    if msg.handle != current.server
        || msg.representation != 0x10
        || msg.length as usize > rpc::ndr::LIMIT
        || !rpc::outputs(&[(address, 80), (phase as usize, 4)])
    {
        return Err(BAD);
    }
    let target = managers::method(current.service, &msg)?;
    check_syntax(msg.syntax)?;
    update_phase(phase, STUB_UNMARSHAL)?;
    let src = Source::server(&msg)?;
    let plan = Plan::parse(src, asynchronous)?;
    let mut frame = [0u64; 50];
    let stub = frame.as_mut_ptr() as usize;
    stub::initialize(address, stub, plan.proc.desc, None)?;
    let mut data = [Value::default(); MAX_PARAMS];
    plan.proc.transfer(stub, &mut data, IN, false)?;
    update_phase(phase, STUB_CALL_SERVER)?;
    current.signal.result()?;
    plan.invoke(&msg, target, &mut data)?;
    current.signal.result()?;
    if Message::load(address)? != msg || managers::method(current.service, &msg)? != target {
        return Err(BAD);
    }
    update_phase(phase, STUB_MARSHAL)?;
    let length = plan.proc.wire_size(0, OUT, &data)?;
    stub::get_buffer(stub, length as u32, msg.handle)?;
    plan.proc.transfer(stub, &mut data, OUT, true)?;
    Ok(rpc::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_call_validates_all_stack_slots_before_dispatch() {
        unsafe {
            let mut desc = [0u32; 40];
            desc[19] = 0x50002;
            let mut fmt = vec![0u8, 0x40, 2, 0, 112, 0, 0x32, 0, 0, 0, 96, 0, 8, 0, 4, 13];
            for i in 1..=12 {
                fmt.extend_from_slice(&[0x48, 0, i * 8, 0, 11, 0]);
            }
            fmt.extend_from_slice(&[0x70, 0, 104, 0, 11, 0]);
            let source = Source {
                descriptor: desc.as_ptr() as usize,
                string: fmt.as_ptr() as usize,
                offset: 0,
                index: Some(2),
                types: None,
            };
            let bytes = [0x66u8; 105];
            let base = bytes.as_ptr().add(1) as usize;
            let plan = Plan::parse(source, false).unwrap();
            assert_eq!(plan.slots(), 13);
            assert!(matches!(plan.capture(base, Some(base + 103)), Err(BAD)));
            let (_, _, values) = plan.capture(base, Some(base + 104)).unwrap();
            assert_eq!(values.values[11].0[0], 0x6666_6666_6666_6666);
            fmt[4] = 120;
            fmt[15] = 14;
            assert!(matches!(Plan::parse(source, false), Err(UNSUPPORTED)));
            fmt[4] = 112;
            fmt[15] = 13;
            fmt[16 + 6 * 11 + 2] = 104;
            assert!(matches!(Plan::parse(source, false), Err(BAD)));
        }
    }
}
