//! One guest x64 virtual unwind, with no handler dispatch.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{unwind.c,tests/unwind.c} and
//! include/winnt.h. Copyright 1999, 2005, 2009, 2019, 2024 Alexandre Julliard
//! Copyright 2020, 2021 Martin Storsjö
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Microsoft Learn, RtlVirtualUnwind2 (Wdm.h), documents the optional
//! stack bounds, STATUS_BAD_STACK, and the distinction between ControlPc
//! and ContextRecord.Rip. The latter is an output of this operation.

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
};
use crate::kernel32::memory::inaccessible;
use crate::types::NTSTATUS;
use crate::unwind::{
    lookup_function_entry_no_callbacks, safe_virtual_unwind_with, Context, RSP, UNW_FLAG_CHAININFO,
    UNW_FLAG_EHANDLER, UNW_FLAG_UHANDLER,
};
use pe_image::RuntimeFunction;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

const STATUS_BAD_STACK: NTSTATUS = 0xc000_0028u32 as i32;
const STATUS_BAD_FUNCTION_TABLE: NTSTATUS = 0xc000_00ffu32 as i32;
const HANDLERS: u32 = UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER;
const MAX_CHAIN: usize = 32; // same depth as safe_virtual_unwind_with
type Checked<T> = Result<T, NTSTATUS>;

// KNONVOLATILE_CONTEXT_POINTERS on x64. These are original guest stack
// addresses, never addresses in a copied context or metadata snapshot.
#[repr(C)]
pub struct NonvolatileContextPointers {
    floating: [*const [u8; 16]; 16],
    integer: [*const u64; 16],
}

const _: () = {
    assert!(size_of::<Context>() == 0x4d0 && size_of::<RuntimeFunction>() == 12);
    assert!(size_of::<NonvolatileContextPointers>() == 256);
    assert!(offset_of!(NonvolatileContextPointers, integer) == 128);
};

fn read(address: u64, bytes: &mut [u8]) -> Checked<()> {
    if address < 0x10000
        || inaccessible(address as usize, bytes.len(), false).is_some()
        || !crate::crash::safe_read(address, bytes)
    {
        Err(STATUS_ACCESS_VIOLATION)
    } else {
        Ok(())
    }
}

fn bytes<const N: usize>(address: u64) -> Checked<[u8; N]> {
    let mut data = [0; N];
    read(address, &mut data)?;
    Ok(data)
}

fn limit(pointer: *const u64, default: u64) -> Checked<u64> {
    if pointer.is_null() {
        Ok(default)
    } else {
        Ok(u64::from_le_bytes(bytes(pointer as u64)?))
    }
}

#[derive(Clone, Copy)]
struct Stack {
    low: u64,
    high: u64,
}

impl Stack {
    fn check(self, address: u64, length: u64) -> Checked<()> {
        if address < self.low
            || address
                .checked_add(length)
                .is_none_or(|end| end > self.high)
        {
            return Err(STATUS_BAD_STACK);
        }
        Ok(())
    }

    fn pop(self, context: &mut Context) -> Checked<u64> {
        let rsp = context.gpr[RSP];
        self.check(rsp, 8)?;
        let value = u64::from_le_bytes(bytes(rsp)?);
        context.gpr[RSP] = rsp + 8;
        Ok(value)
    }
}

// The API accepts caller-provided function entries as well as the loader's
// .pdata entries. Bound every RVA in a registered image by its mapping and
// every dynamic RVA by the 32-bit offset space. Probe each actual read.
#[derive(Clone, Copy)]
struct Image {
    base: u64,
    size: u64,
}

impl Image {
    fn at(base: u64) -> Checked<Self> {
        let mut size = 1u64 << 32;
        if let Some(loader) = crate::try_loader() {
            if let Some(module) = loader.module_from_address(base as usize) {
                let (length, _) = loader
                    .module_image_info(module)
                    .ok_or(STATUS_BAD_FUNCTION_TABLE)?;
                size = (module as u64)
                    .checked_add(length as u64)
                    .and_then(|end| end.checked_sub(base))
                    .ok_or(STATUS_BAD_FUNCTION_TABLE)?;
            }
        }
        Ok(Self { base, size })
    }

    fn address(self, rva: u32, length: usize) -> Checked<u64> {
        let rva = u64::from(rva);
        if rva + length as u64 > self.size {
            return Err(STATUS_BAD_FUNCTION_TABLE);
        }
        let start = self
            .base
            .checked_add(rva)
            .ok_or(STATUS_BAD_FUNCTION_TABLE)?;
        start
            .checked_add(length as u64)
            .ok_or(STATUS_BAD_FUNCTION_TABLE)?;
        Ok(start)
    }

    fn chain(self, mut f: RuntimeFunction) -> Checked<Vec<Info>> {
        let mut chain = Vec::new();
        for _ in 0..MAX_CHAIN {
            let info = Info::load(self, f)?;
            // A cycle or a chained entry pointing into another entry's
            // operands would give one address two different meanings.
            // Info::load has already checked both ends for overflow.
            if chain.iter().any(|prior: &Info| {
                prior.address < info.address + info.raw.len() as u64
                    && info.address < prior.address + prior.raw.len() as u64
            }) {
                return Err(STATUS_BAD_FUNCTION_TABLE);
            }
            let next = info.next();
            chain.push(info);
            let Some(next) = next else { return Ok(chain) };
            f = next;
        }
        Err(STATUS_BAD_FUNCTION_TABLE)
    }
}

// Snapshot each UNWIND_INFO once, including its optional chained
// RUNTIME_FUNCTION or handler RVA. Never follow a guest pointer twice to
// interpret the same byte as two different metadata values.
struct Info {
    begin: u64,
    end: u64,
    address: u64,
    raw: Vec<u8>,
}

impl Info {
    fn load(image: Image, f: RuntimeFunction) -> Checked<Self> {
        if f.begin_rva >= f.end_rva || f.unwind_rva == 0 || f.unwind_rva & 3 != 0 {
            return Err(STATUS_BAD_FUNCTION_TABLE);
        }
        let begin = image.address(f.begin_rva, (f.end_rva - f.begin_rva) as usize)?;
        let end = image.address(f.end_rva, 0)?;
        let address = image.address(f.unwind_rva, 4)?;
        let header = bytes::<4>(address)?;
        let flags = (header[0] >> 3) as u32;
        let frame_reg = header[3] & 15;
        if !matches!(header[0] & 7, 1 | 2)
            || flags > UNW_FLAG_CHAININFO
            || u64::from(header[1]) > end - begin
            || frame_reg as usize == RSP
            || (frame_reg == 0 && header[3] != 0)
        {
            return Err(STATUS_BAD_FUNCTION_TABLE);
        }
        let codes_end = 4 + header[2] as usize * 2;
        let length = match flags {
            0 => codes_end,
            UNW_FLAG_CHAININFO => codes_end.next_multiple_of(4) + size_of::<RuntimeFunction>(),
            _ => codes_end.next_multiple_of(4) + 4,
        };
        image.address(f.unwind_rva, length)?;
        let mut raw = vec![0; length];
        raw[..4].copy_from_slice(&header);
        if length > 4 {
            read(address + 4, &mut raw[4..])?;
        }
        Ok(Self {
            begin,
            end,
            address,
            raw,
        })
    }

    fn flags(&self) -> u32 {
        (self.raw[0] >> 3) as u32
    }

    fn next(&self) -> Option<RuntimeFunction> {
        if self.flags() != UNW_FLAG_CHAININFO {
            return None;
        }
        let offset = self.raw.len() - size_of::<RuntimeFunction>();
        Some(unsafe {
            self.raw
                .as_ptr()
                .add(offset)
                .cast::<RuntimeFunction>()
                .read_unaligned()
        })
    }

    fn prologue(&self, pc: u64) -> Option<u64> {
        pc.checked_sub(self.begin)
            .filter(|&offset| offset < u64::from(self.raw[1]))
    }

    fn get(&self, address: u64, len: usize) -> Option<&[u8]> {
        let offset = address.checked_sub(self.address)? as usize;
        self.raw.get(offset..offset.checked_add(len)?)
    }
}

struct ResultFrame {
    frame: u64,
    saved: [u64; 32],
    routine: u64,
    data: Option<u64>,
    machine: bool,
}

impl ResultFrame {
    fn new(rsp: u64) -> Self {
        Self {
            frame: rsp,
            saved: [0; 32],
            routine: 0,
            data: None,
            machine: false,
        }
    }
}

// Metadata consumes 1, 2, 4 or 12 bytes per read in the shared x64
// unwinder. Stack restores consume 8 or 16. Decode their destinations in
// advance, then record the actual slot addresses read by the unwinder.
// A different width, extra read or missing restore fails the whole call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Integer(usize),
    Vector(usize),
    Control,
}

struct FrameRegister {
    index: usize,
    offset: u64,
    // A previous fragment may already have restored this register.
    prior_slots: usize,
}

#[derive(Default)]
struct Plan {
    slots: Vec<Slot>,
    frame: Option<FrameRegister>,
    machine: bool,
}

impl Plan {
    fn add(&mut self, info: &Info, pc: u64) -> Checked<()> {
        let prior_slots = self.slots.len();
        let prologue = info.prologue(pc);
        let mut at = 4;
        let end = at + info.raw[2] as usize * 2;
        while at < end {
            let offset = u64::from(info.raw[at]);
            let code = info.raw[at + 1] & 15;
            let arg = (info.raw[at + 1] >> 4) as usize;
            let words = match code {
                0 if arg != RSP => 1,            // PUSH_NONVOL
                1 if arg <= 1 => 2 + arg,        // ALLOC_LARGE
                2 => 1,                          // ALLOC_SMALL
                3 if info.raw[3] & 15 != 0 => 1, // SET_FPREG
                4 if arg != RSP => 2,            // SAVE_NONVOL
                5 if arg != RSP => 3,            // SAVE_NONVOL_FAR
                6 if info.raw[0] & 7 == 2 => 1,  // EPILOG
                8 => 2,                          // SAVE_XMM128
                9 => 3,                          // SAVE_XMM128_FAR
                10 if arg <= 1 && at + 2 == end && info.flags() != UNW_FLAG_CHAININFO => 1,
                _ => return Err(STATUS_BAD_FUNCTION_TABLE),
            };
            at += words * 2;
            if at > end {
                return Err(STATUS_BAD_FUNCTION_TABLE);
            }
            if prologue.is_some_and(|executed| offset > executed) {
                continue;
            }
            match code {
                0 | 4 | 5 => self.slots.push(Slot::Integer(arg)),
                3 => {
                    self.frame = Some(FrameRegister {
                        index: (info.raw[3] & 15) as usize,
                        offset: u64::from(info.raw[3] >> 4) * 16,
                        prior_slots,
                    });
                }
                8 | 9 => self.slots.push(Slot::Vector(arg)),
                10 => {
                    self.machine = true;
                    self.slots.extend([Slot::Control, Slot::Control]);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn apply(
        mut self,
        chain: &[Info],
        image: Image,
        pc: u64,
        f: RuntimeFunction,
        stack: Stack,
        ctx: &mut Context,
        result: &mut ResultFrame,
    ) -> Checked<()> {
        if !self.machine {
            self.slots.push(Slot::Control);
        }
        let mut frame_reg = self.frame.as_ref().map_or(0, |r| ctx.gpr[r.index]);
        let mut slot = 0;
        let mut status = STATUS_BAD_FUNCTION_TABLE;
        let mut reader = |address: u64, dst: &mut [u8]| {
            if !matches!(dst.len(), 8 | 16) {
                let Some(data) = chain.iter().find_map(|info| info.get(address, dst.len())) else {
                    return false;
                };
                dst.copy_from_slice(data);
                return true;
            }
            let Some(&restore) = self.slots.get(slot) else {
                return false;
            };
            if (dst.len() == 16) != matches!(restore, Slot::Vector(_)) {
                return false;
            }
            if let Err(error) = stack
                .check(address, dst.len() as u64)
                .and_then(|_| read(address, dst))
            {
                status = error;
                return false;
            }
            match restore {
                Slot::Integer(index) => {
                    result.saved[16 + index] = address;
                    if self
                        .frame
                        .as_ref()
                        .is_some_and(|r| r.index == index && slot < r.prior_slots)
                    {
                        frame_reg = u64::from_le_bytes(dst.try_into().unwrap());
                    }
                }
                Slot::Vector(index) => result.saved[index] = address,
                Slot::Control => {}
            }
            slot += 1;
            true
        };
        // Epilogues are handled separately to support Windows tail jumps
        // and the context-pointer outputs of individual POP instructions.
        if !safe_virtual_unwind_with(image.base, pc, f, ctx, false, &mut reader)
            || slot != self.slots.len()
        {
            return Err(status);
        }
        if let Some(register) = self.frame {
            result.frame = frame_reg
                .checked_sub(register.offset)
                .ok_or(STATUS_BAD_STACK)?;
            stack.check(result.frame, 0)?;
        }
        result.machine = self.machine;
        Ok(())
    }
}

// Decode only the subset of AMD64 instructions permitted in a function
// epilogue. Never dereference jump operands or execute guest instructions.
struct Code {
    at: u64,
    end: u64,
}

impl Code {
    fn take<const N: usize>(&mut self) -> Checked<[u8; N]> {
        if self.end - self.at < N as u64 {
            return Err(STATUS_BAD_FUNCTION_TABLE);
        }
        let value = bytes(self.at)?;
        self.at += N as u64;
        Ok(value)
    }

    fn byte(&mut self) -> Checked<u8> {
        Ok(self.take::<1>()?[0])
    }

    fn opcode(&mut self) -> Checked<(u8, u8)> {
        let first = self.byte()?;
        if first & 0xf0 == 0x40 {
            Ok((first & 15, self.byte()?))
        } else {
            Ok((0, first))
        }
    }

    fn signed(&mut self, short: bool) -> Checked<i64> {
        Ok(if short {
            self.byte()? as i8 as i64
        } else {
            i32::from_le_bytes(self.take()?) as i64
        })
    }

    fn indirect_operand(&mut self, modrm: u8) -> Checked<()> {
        let mode = modrm >> 6;
        if mode == 3 {
            return Ok(());
        }
        let mut base = modrm & 7;
        if base == 4 {
            base = self.byte()? & 7; // SIB
        }
        if mode == 1 {
            self.byte()?;
        } else if mode == 2 || base == 5 {
            self.take::<4>()?;
        }
        Ok(())
    }
}

fn same_function(info: &Info, primary: u64, target: u64) -> Checked<bool> {
    if (info.begin..info.end).contains(&target) {
        return Ok(true);
    }
    // A jump into another registered fragment of the same primary
    // function is not a tail return. Do not invoke user lookup callbacks.
    let Some((base, entry)) = lookup_function_entry_no_callbacks(target) else {
        return Ok(false);
    };
    let image = Image::at(base)?;
    let start = if entry.unwind_rva == 0 {
        image.address(entry.begin_rva, 1)?
    } else {
        image
            .chain(entry)?
            .last()
            .ok_or(STATUS_BAD_FUNCTION_TABLE)?
            .begin
    };
    Ok(start == primary)
}

#[derive(Default)]
struct Epilogue {
    adjustment: Option<(usize, i64)>,
    pops: Vec<usize>,
    cleanup: u16,
}

impl Epilogue {
    fn decode(pc: u64, info: &Info, primary: u64) -> Checked<Option<Self>> {
        if info.raw[2] == 0 || info.prologue(pc).is_some() {
            return Ok(None);
        }
        let mut code = Code {
            at: pc,
            end: info.end,
        };
        let mut epilogue = Self::default();
        let (mut rex, mut op) = code.opcode()?;
        if rex & 8 != 0 {
            epilogue.adjustment = match op {
                0x81 | 0x83 => {
                    if rex != 8 || code.byte()? != 0xc4 {
                        return Ok(None);
                    }
                    Some((RSP, code.signed(op == 0x83)?))
                }
                0x8d => {
                    let modrm = code.byte()?;
                    if rex & 6 != 0
                        || (modrm >> 3) & 7 != 4
                        || modrm & 7 == 4
                        || !matches!(modrm >> 6, 1 | 2)
                    {
                        return Ok(None);
                    }
                    let base = (modrm & 7) | ((rex & 1) << 3);
                    Some((base as usize, code.signed(modrm >> 6 == 1)?))
                }
                _ => None,
            };
            if epilogue.adjustment.is_some() {
                (rex, op) = code.opcode()?;
            }
        }
        while (0x58..=0x5f).contains(&op) {
            let index = usize::from((op - 0x58) | ((rex & 1) << 3));
            if index == RSP || epilogue.pops.len() >= 16 {
                return Err(STATUS_BAD_FUNCTION_TABLE);
            }
            epilogue.pops.push(index);
            (rex, op) = code.opcode()?;
        }
        match op {
            0xc3 => {}
            0xc2 => epilogue.cleanup = u16::from_le_bytes(code.take()?),
            0xf3 if code.byte()? == 0xc3 => {}
            0xe9 | 0xeb => {
                let relative = code.signed(op == 0xeb)?;
                let target = code
                    .at
                    .checked_add_signed(relative)
                    .ok_or(STATUS_BAD_FUNCTION_TABLE)?;
                if same_function(info, primary, target)? {
                    return Ok(None);
                }
            }
            0xff => {
                let modrm = code.byte()?;
                if !((matches!(rex, 0 | 8) && modrm == 0x25) || (rex == 8 && (modrm >> 3) & 7 == 4))
                {
                    return Ok(None);
                }
                code.indirect_operand(modrm)?;
            }
            _ => return Ok(None),
        }
        Ok(Some(epilogue))
    }

    fn apply(
        self,
        frame_pointer: bool,
        ctx: &mut Context,
        stack: Stack,
        result: &mut ResultFrame,
    ) -> Checked<()> {
        if let Some((register, offset)) = self.adjustment {
            ctx.gpr[RSP] = ctx.gpr[register]
                .checked_add_signed(offset)
                .ok_or(STATUS_BAD_STACK)?;
        }
        for register in self.pops {
            result.saved[16 + register] = ctx.gpr[RSP];
            ctx.gpr[register] = stack.pop(ctx)?;
        }
        ctx.rip = stack.pop(ctx)?;
        ctx.gpr[RSP] = ctx.gpr[RSP]
            .checked_add(u64::from(self.cleanup))
            .ok_or(STATUS_BAD_STACK)?;
        if frame_pointer {
            result.frame = ctx.gpr[RSP] - 8;
        }
        Ok(())
    }
}

fn unwind(
    kind: u32,
    base: u64,
    pc: u64,
    entry: *const RuntimeFunction,
    ctx: &mut Context,
    stack: Stack,
) -> Checked<ResultFrame> {
    stack.check(ctx.gpr[RSP], 0)?;
    let mut result = ResultFrame::new(ctx.gpr[RSP]);
    if entry.is_null() {
        ctx.rip = stack.pop(ctx)?;
        if kind != 0 {
            result.data = Some(0);
        }
        return Ok(result);
    }
    let raw = bytes::<12>(entry as u64)?;
    let function = unsafe { raw.as_ptr().cast::<RuntimeFunction>().read_unaligned() };
    let image = Image::at(base)?;
    let chain = image.chain(function)?;
    let first = &chain[0];
    let last = chain.last().ok_or(STATUS_BAD_FUNCTION_TABLE)?;
    if !(first.begin..first.end).contains(&pc) || crate::is_unregistered_host_text(pc as usize) {
        return Err(STATUS_BAD_FUNCTION_TABLE);
    }

    let mut plan = Plan::default();
    for info in &chain {
        plan.add(info, pc)?;
    }
    if let Some(epilogue) = Epilogue::decode(pc, first, last.begin)? {
        epilogue.apply(first.raw[3] & 15 != 0, ctx, stack, &mut result)?;
    } else {
        plan.apply(&chain, image, pc, function, stack, ctx, &mut result)?;
        if last.flags() & kind != 0 && last.prologue(pc).is_none() {
            let end = last.raw.len();
            let rva = u32::from_le_bytes(last.raw[end - 4..].try_into().unwrap());
            let handler = image.address(rva, 1)?;
            if rva == 0 || crate::is_unregistered_host_text(handler as usize) {
                return Err(STATUS_BAD_FUNCTION_TABLE);
            }
            bytes::<1>(handler)?;
            let data = last.address + end as u64;
            if data - base >= image.size || inaccessible(data as usize, 1, false).is_some() {
                return Err(STATUS_ACCESS_VIOLATION);
            }
            result.routine = handler;
            result.data = Some(data);
        }
    }
    stack.check(ctx.gpr[RSP], 0)?;
    Ok(result)
}

struct Outputs {
    context: *mut Context,
    machine: *mut u8,
    data: *mut *mut c_void,
    frame: *mut u64,
    pointers: *mut NonvolatileContextPointers,
    routine: *mut *const c_void,
}

impl Outputs {
    fn validate(&self) -> Checked<()> {
        if self.context.is_null() || self.frame.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let spans = [
            (self.context as usize, size_of::<Context>()),
            (self.machine as usize, 1),
            (self.data as usize, 8),
            (self.frame as usize, 8),
            (
                self.pointers as usize,
                size_of::<NonvolatileContextPointers>(),
            ),
            (self.routine as usize, 8),
        ];
        for (i, &(start, length)) in spans.iter().enumerate() {
            if start == 0 {
                continue;
            }
            let end = start.checked_add(length).ok_or(STATUS_ACCESS_VIOLATION)?;
            if inaccessible(start, length, true).is_some() {
                return Err(STATUS_ACCESS_VIOLATION);
            }
            for &(prior, len) in &spans[..i] {
                if prior != 0 && prior < end && start < prior + len {
                    return Err(STATUS_INVALID_PARAMETER);
                }
            }
        }
        Ok(())
    }

    unsafe fn publish(&self, ctx: Context, result: ResultFrame) -> Checked<()> {
        if result.data.is_some() && self.data.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.context.write_unaligned(ctx);
        self.frame.write_unaligned(result.frame);
        if !self.machine.is_null() && result.machine {
            self.machine.write(1);
        }
        if !self.routine.is_null() {
            self.routine
                .write_unaligned(result.routine as *const c_void);
        }
        if let Some(data) = result.data {
            self.data.write_unaligned(data as *mut c_void);
        }
        if !self.pointers.is_null() {
            for (i, address) in result.saved.into_iter().enumerate() {
                if address != 0 {
                    self.pointers.cast::<u64>().add(i).write_unaligned(address);
                }
            }
        }
        Ok(())
    }
}

pub unsafe extern "win64" fn RtlVirtualUnwind2(
    handler_type: u32,
    image_base: u64,
    control_pc: u64,
    entry: *const RuntimeFunction,
    context: *mut Context,
    machine: *mut u8,
    data: *mut *mut c_void,
    frame: *mut u64,
    pointers: *mut NonvolatileContextPointers,
    low: *const u64,
    high: *const u64,
    routine: *mut *const c_void,
    flags: u32,
) -> NTSTATUS {
    if flags != 0 {
        // RTL_VIRTUAL_UNWIND2_VALIDATE_PAC applies only to ARM64.
        return STATUS_NOT_SUPPORTED;
    }
    if handler_type & !HANDLERS != 0 && handler_type != UNW_FLAG_CHAININFO {
        return STATUS_INVALID_PARAMETER;
    }
    // Work only in local, aligned copies until all reads and output
    // validations succeed. A bad chain cannot partially restore a caller.
    let perform = || -> Checked<()> {
        let outputs = Outputs {
            context,
            machine,
            data,
            frame,
            pointers,
            routine,
        };
        outputs.validate()?;
        let stack = Stack {
            low: limit(low, 0)?,
            high: limit(high, u64::MAX)?,
        };
        let raw = bytes::<{ size_of::<Context>() }>(context as u64)?;
        let mut ctx = raw.as_ptr().cast::<Context>().read_unaligned();
        let result = unwind(handler_type, image_base, control_pc, entry, &mut ctx, stack)?;
        outputs.publish(ctx, result)
    };
    perform().err().unwrap_or(STATUS_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn virtual_unwind2_has_the_win64_signature_and_address() {
        let entry: unsafe extern "win64" fn(
            u32,
            u64,
            u64,
            *const RuntimeFunction,
            *mut Context,
            *mut u8,
            *mut *mut c_void,
            *mut u64,
            *mut NonvolatileContextPointers,
            *const u64,
            *const u64,
            *mut *const c_void,
            u32,
        ) -> NTSTATUS = RtlVirtualUnwind2;
        assert_eq!(
            crate::lookup("ntdll.dll", "RtlVirtualUnwind2"),
            Some(entry as *const ())
        );
    }

    fn function() -> RuntimeFunction {
        RuntimeFunction {
            begin_rva: 0x10,
            end_rva: 0x60,
            unwind_rva: 0x80,
        }
    }

    #[test]
    fn prologue_body_and_epilogue_report_exact_saved_locations() {
        // SAVE_XMM128_FAR xmm7, SAVE_NONVOL_FAR rbx, SET_FPREG rbp,
        // ALLOC_LARGE 64, PUSH_NONVOL rbp. The language handler has an
        // opaque byte of data following its RVA.
        let metadata = [
            9, 31, 10, 0x25, 31, 0x79, 0x50, 0, 0, 0, 22, 0x35, 0x38, 0, 0, 0, 15, 3, 10, 1, 8, 0,
            1, 0x50, 0x70, 0, 0, 0, 0x77,
        ];
        let mut image = [0x90u8; 257];
        let base = image.as_mut_ptr() as u64 + 1;
        image[0x81..0x81 + metadata.len()].copy_from_slice(&metadata);
        image[0x51..0x57].copy_from_slice(&[0x48, 0x8d, 0x65, 0x20, 0x5d, 0xc3]);

        let mut stack = [0u8; 129];
        let sp = stack.as_mut_ptr() as u64 + 1;
        for i in 0..16 {
            let offset = i * 8;
            stack[1 + offset..9 + offset].copy_from_slice(&(offset as u64).to_le_bytes());
        }
        let mut record = [0u8; 14];
        let mut save_storage = [0xa5u8; 258];
        let mut context_storage = [0xa5u8; 0x4d2];
        unsafe {
            let entry = record.as_mut_ptr().add(1).cast::<RuntimeFunction>();
            entry.write_unaligned(function());
            let saved = save_storage
                .as_mut_ptr()
                .add(1)
                .cast::<NonvolatileContextPointers>();
            let context = context_storage.as_mut_ptr().add(1).cast::<Context>();
            for (offset, frame_offset, ret_offset, rbp_offset) in [
                (0x11, 8, 0x10, 8),
                (0x30, 0, 0x48, 0x40),
                (0x50, 0x48, 0x48, 0x40),
            ] {
                let mut original = Context::zeroed();
                original.rip = 0x1234;
                original.gpr[RSP] = sp + 8;
                original.gpr[5] = sp + 0x20;
                context.write_unaligned(original);
                saved.cast::<[u64; 32]>().write_unaligned([0x1111; 32]);
                let mut frame = u64::MAX;
                let mut data = 0x1234usize as *mut c_void;
                let mut handler = 0x5678usize as *const c_void;
                let mut machine = 0u8;
                assert_eq!(
                    RtlVirtualUnwind2(
                        UNW_FLAG_EHANDLER,
                        base,
                        base + offset,
                        entry,
                        context,
                        &mut machine,
                        &mut data,
                        &mut frame,
                        saved,
                        &sp,
                        &(sp + 128),
                        &mut handler,
                        0,
                    ),
                    STATUS_SUCCESS
                );
                let restored = context.read_unaligned();
                let slots = saved.cast::<[u64; 32]>().read_unaligned();
                assert_eq!(machine, 0);
                assert_eq!(frame, sp + frame_offset);
                assert_eq!(restored.rip, ret_offset);
                assert_eq!(restored.gpr[RSP], sp + ret_offset + 8);
                assert_eq!(restored.gpr[5], rbp_offset);
                let mut expected = [0x1111u64; 32];
                expected[16 + 5] = sp + rbp_offset;
                if offset == 0x30 {
                    expected[7] = sp + 0x50;
                    expected[16 + 3] = sp + 0x38;
                    assert_eq!(restored.gpr[3], 0x38);
                    assert_eq!(restored.xmm(7), stack[0x51..0x61]);
                    assert_eq!(handler as u64, base + 0x70);
                    assert_eq!(data as u64, base + 0x9c);
                    assert_eq!(data.cast::<u8>().read(), 0x77);
                } else {
                    assert_eq!(restored.gpr[3], 0);
                    assert_eq!(restored.xmm(7), [0; 16]);
                    assert!(handler.is_null());
                    assert_eq!(data as usize, 0x1234);
                }
                assert_eq!(slots, expected);
            }
        }
        for storage in [&context_storage[..], &save_storage] {
            assert_eq!([storage[0], storage[storage.len() - 1]], [0xa5; 2]);
        }
    }

    #[test]
    fn chained_frame_uses_restored_register_and_primary_unwind_handler() {
        let mut storage = [0xabab_abab_abab_ababu64; 16];
        let sp = storage.as_mut_ptr() as u64;
        storage[0] = sp + 0x40;
        storage[8] = 0x1234_5678;
        let mut image = [0x90u8; 256];
        let base = image.as_mut_ptr() as u64;
        // A secondary fragment pops rbp. The primary fragment must use
        // its restored value to locate XMM6 and undo an unscaled ALLOC_LARGE.
        image[0x80..0x94].copy_from_slice(&[
            0x21, 1, 1, 0x25, 1, 0x50, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0xc0, 0, 0, 0,
        ]);
        image[0xc0..0xd5].copy_from_slice(&[
            0x11, 8, 6, 0x25, 8, 0x68, 3, 0, 6, 3, 2, 0x11, 0x20, 0, 0, 0, 0x70, 0, 0, 0, 0x77,
        ]);
        let mut ctx = Context::zeroed();
        ctx.gpr[RSP] = sp;
        ctx.gpr[5] = sp + 0x60;
        let mut frame = 0;
        let mut saved = [0u64; 32];
        let mut data = null_mut();
        let mut handler = null();
        let status = unsafe {
            RtlVirtualUnwind2(
                UNW_FLAG_UHANDLER,
                base,
                base + 0x30,
                &function(),
                &mut ctx,
                null_mut(),
                &mut data,
                &mut frame,
                saved.as_mut_ptr().cast(),
                &sp,
                &(sp + 128),
                &mut handler,
                0,
            )
        };
        assert_eq!(status, STATUS_SUCCESS);
        assert_eq!((ctx.rip, ctx.gpr[5]), (storage[8], storage[0]));
        assert_eq!((ctx.gpr[RSP], frame), (sp + 0x48, sp + 0x20));
        assert_eq!((saved[16 + 5], saved[6]), (sp, sp + 0x50));
        assert_eq!(ctx.xmm(6), [0xab; 16]);
        assert_eq!((handler as u64, data as u64), (base + 0x70, base + 0xd4));
    }

    #[test]
    fn leaf_and_machine_frame_use_distinct_return_slots_and_bounds() {
        let mut storage = [0u64; 10];
        let sp = storage.as_mut_ptr() as u64;
        storage[0] = 0x1111;
        storage[1] = 0x2222;
        storage[4] = sp + 64;
        let mut image = [0x90u8; 256];
        let base = image.as_mut_ptr() as u64;
        image[0x80..0x86].copy_from_slice(&[1, 0, 1, 0, 0, 0x1a]); // PUSH_MACHFRAME with error
        unsafe {
            let mut ctx = Context::zeroed();
            ctx.gpr[RSP] = sp;
            let mut data = 0x1234usize as *mut c_void;
            let mut handler = 0x5678usize as *const c_void;
            let mut frame = 0;
            let mut machine = 0;
            assert_eq!(
                RtlVirtualUnwind2(
                    UNW_FLAG_UHANDLER,
                    0,
                    0,
                    null(),
                    &mut ctx,
                    &mut machine,
                    &mut data,
                    &mut frame,
                    null_mut(),
                    &sp,
                    &(sp + 8),
                    &mut handler,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                (ctx.rip, ctx.gpr[RSP], frame, machine),
                (0x1111, sp + 8, sp, 0)
            );
            assert!(data.is_null() && handler.is_null());
            ctx.gpr[RSP] = sp;
            for (limit, status) in [(sp + 63, STATUS_BAD_STACK), (sp + 64, STATUS_SUCCESS)] {
                let mut copy = ctx;
                frame = 0;
                assert_eq!(
                    RtlVirtualUnwind2(
                        0,
                        base,
                        base + 0x10,
                        &function(),
                        &mut copy,
                        &mut machine,
                        null_mut(),
                        &mut frame,
                        null_mut(),
                        &sp,
                        &limit,
                        null_mut(),
                        0,
                    ),
                    status
                );
                if status == STATUS_SUCCESS {
                    assert_eq!(
                        (copy.rip, copy.gpr[RSP], frame, machine),
                        (storage[1], storage[4], sp, 1)
                    );
                } else {
                    assert_eq!(
                        (copy.rip, copy.gpr[RSP], frame, machine),
                        (0x1111, sp, 0, 0)
                    );
                }
            }
        }
    }

    #[test]
    fn malformed_inputs_and_overlapping_outputs_preserve_every_buffer() {
        let mut image = [0x90u8; 256];
        let base = image.as_mut_ptr() as u64;
        let stack = [0x1234u64; 8];
        let sp = stack.as_ptr() as u64;
        let mut context = [0x55u8; 0x4d0];
        let ctx = context.as_mut_ptr().cast::<Context>();
        let mut pointers = [0x11u8; 256];
        let saved = pointers.as_mut_ptr().cast::<NonvolatileContextPointers>();
        unsafe {
            std::ptr::addr_of_mut!((*ctx).gpr)
                .cast::<u64>()
                .add(RSP)
                .write_unaligned(sp);
            let before = context;
            let mut data = 0x1234usize as *mut c_void;
            let mut routine = 0x5678usize as *const c_void;
            let mut machine = 0;
            let mut frame = 0x5555u64;
            let frame_ptr = &mut frame as *mut u64;
            let entry = function();
            let mut run = |pc, entry, frame, low, high, flags| {
                RtlVirtualUnwind2(
                    1,
                    base,
                    pc,
                    entry,
                    ctx,
                    &mut machine,
                    &mut data,
                    frame,
                    saved,
                    low,
                    high,
                    &mut routine,
                    flags,
                )
            };
            let pc = base + 0x10;
            image[0x80..0x86].copy_from_slice(&[1, 0, 1, 0, 0, 0x30]);
            assert_eq!(
                run(pc, &entry, frame_ptr, null(), null(), 1),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                run(pc, &entry, ctx.cast(), null(), null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                run(pc, &entry, saved.byte_add(7).cast(), null(), null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                run(pc, &entry, frame_ptr, &(sp + 1), null(), 0),
                STATUS_BAD_STACK
            );
            assert_eq!(
                run(pc, &entry, frame_ptr, &sp, &(sp + 8), 0),
                STATUS_BAD_STACK
            );
            assert_eq!(
                run(pc, &entry, frame_ptr, 1 as _, null(), 0),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                run(pc, 1 as _, frame_ptr, null(), null(), 0),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                run(pc + 0x50, &entry, frame_ptr, null(), null(), 0),
                STATUS_BAD_FUNCTION_TABLE
            );
            // A truncated RET imm16 at the end of this function must not
            // read the next function's instruction stream.
            image[0x5f] = 0xc2;
            assert_eq!(
                run(base + 0x5f, &entry, frame_ptr, null(), null(), 0),
                STATUS_BAD_FUNCTION_TABLE
            );
            for malformed in [
                [3, 0, 0, 0, 0, 0],    // unknown version
                [1, 0, 1, 0, 0, 5],    // missing SAVE_NONVOL_FAR operands
                [1, 0, 1, 0, 0, 7],    // reserved opcode
                [1, 0, 1, 0, 0, 3],    // missing frame register
                [1, 0, 1, 0, 0, 0x2a], // invalid machine-frame selector
            ] {
                image[0x80..0x86].copy_from_slice(&malformed);
                assert_eq!(
                    run(pc, &entry, frame_ptr, null(), null(), 0),
                    STATUS_BAD_FUNCTION_TABLE
                );
            }
            image[0x80..0x84].copy_from_slice(&[0x21, 0, 0, 0]);
            image
                .as_mut_ptr()
                .add(0x84)
                .cast::<RuntimeFunction>()
                .write_unaligned(entry);
            assert_eq!(
                run(pc, &entry, frame_ptr, null(), null(), 0),
                STATUS_BAD_FUNCTION_TABLE
            );
            // Reinterpreting this embedded RUNTIME_FUNCTION's BeginAddress
            // as another header would give a plausible v1 leaf descriptor.
            image[0x84..0x90].copy_from_slice(&[1, 0, 0, 0, 0x10, 0, 0, 0, 0x84, 0, 0, 0]);
            assert_eq!(
                run(pc, &entry, frame_ptr, null(), null(), 0),
                STATUS_BAD_FUNCTION_TABLE
            );
            assert_eq!(context, before);
            assert_eq!(pointers, [0x11; 256]);
            assert_eq!(
                (frame, machine, data as usize, routine as usize),
                (0x5555, 0, 0x1234, 0x5678)
            );
        }
    }
}
