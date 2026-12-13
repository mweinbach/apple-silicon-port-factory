//! Native Win64 FH3 metadata and catch selection. Adapted from Wine 12.0-rc2
//! dlls/msvcrt/{except.c,except_x86_64.c,cppexcept.h}.
//! Copyright 2000 Jon Griffiths, 2005 Juan Lang and 2002, 2011 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{dec_uncaught_exceptions, inc_uncaught_exceptions, ResolvedThrow, UNWIND_MASK};
use crate::kernel32::memory::inaccessible;
use crate::misc::vcruntime140_1::{invoke_catch, take_catch_state, unwind_to_catch};
use crate::ucrt::cxx::{displacement, read_record, HandlerType, InvalidException};
use crate::unwind::{
    is_validated_guest_callback_target, Context, DispatcherContext, ExceptionRecord, CXX_EXCEPTION,
    EXCEPTION_NONCONTINUABLE, EXCEPTION_TARGET_UNWIND, STATUS_LONGJMP, STATUS_UNWIND_CONSOLIDATE,
};
use std::mem::size_of;
use std::ptr::{self, addr_of};

const VC6: u32 = 0x1993_0520;
const VC8: u32 = 0x1993_0522;
const SYNCHRONOUS: u32 = 1;
const NOEXCEPT: u32 = 4;
const UNKNOWN_STATE: i32 = -2;

// Common prefix. VC7 adds an exception specification, VC8 also appends flags.
#[repr(C)]
#[derive(Clone, Copy)]
struct Function {
    magic: u32,
    max_state: u32,
    unwind: i32,
    try_count: u32,
    tries: i32,
    ip_count: u32,
    states: i32,
    unwind_help: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TryBlock {
    low: i32,
    high: i32,
    catch_high: i32,
    count: u32,
    handlers: i32,
}

const _: () = assert!(size_of::<Function>() == 32 && size_of::<TryBlock>() == 20);

/// No allocation or references to unaligned table entries. All records
/// described here contain only integers, including image-relative offsets.
unsafe fn table<T: Copy>(
    image: usize,
    rva: i32,
    count: u32,
) -> Result<impl DoubleEndedIterator<Item = T>, InvalidException> {
    let address = displacement(image, rva)?;
    let count = count as usize;
    let bytes = count.checked_mul(size_of::<T>()).ok_or(InvalidException)?;
    if count != 0 && (rva == 0 || inaccessible(address, bytes, false).is_some()) {
        return Err(InvalidException);
    }
    Ok((0..count).map(move |index| (address as *const T).add(index).read_unaligned()))
}

fn callback(image: usize, rva: i32) -> Result<usize, InvalidException> {
    let address = displacement(image, rva)?;
    if rva == 0 || !is_validated_guest_callback_target(address) {
        return Err(InvalidException);
    }
    Ok(address)
}

impl Function {
    unsafe fn state_at(&self, image: usize, pc: u64) -> Result<i32, InvalidException> {
        let offset = (pc as usize).checked_sub(image).ok_or(InvalidException)?;
        let mut state = -1;
        for [ip, next] in table::<[u32; 2]>(image, self.states, self.ip_count)? {
            if ip as usize > offset {
                break;
            }
            state = next as i32;
        }
        if state < -1 || (state >= 0 && state as u32 >= self.max_state) {
            return Err(InvalidException);
        }
        Ok(state)
    }

    unsafe fn parent_frame(
        &self,
        dc: &DispatcherContext,
        frame: usize,
        state: i32,
    ) -> Result<(usize, Option<TryBlock>), InvalidException> {
        let image = dc.image_base as usize;
        for block in table::<TryBlock>(image, self.tries, self.try_count)?.rev() {
            if state <= block.high || state > block.catch_high {
                continue;
            }
            // A catch funclet has its own stack frame. Its RUNTIME_FUNCTION
            // BeginAddress identifies which saved parent-frame offset to use.
            let start = read_record::<u32>(dc.function_entry as usize)?;
            for entry in table::<HandlerType>(image, block.handlers, block.count)? {
                if entry.handler as u32 == start {
                    let parent = read_record::<usize>(displacement(frame, entry.frame)?)?;
                    if parent == 0 {
                        return Err(InvalidException);
                    }
                    return Ok((parent, Some(block)));
                }
            }
        }
        Ok((frame, None))
    }

    fn help(&self, parent: usize) -> Result<*mut [i32; 2], InvalidException> {
        // The compiler initializes this pair to {-2, -1}. The first state
        // tracks cleanup progress, the second tracks nested catch searches.
        let address = displacement(parent, self.unwind_help)?;
        if self.unwind_help == 0 || inaccessible(address, size_of::<[i32; 2]>(), true).is_some() {
            return Err(InvalidException);
        }
        Ok(address as *mut [i32; 2])
    }

    unsafe fn cleanup(
        &self,
        image: usize,
        parent: usize,
        mut state: i32,
        stop: i32,
    ) -> Result<(), InvalidException> {
        if self.max_state == 0 || state <= stop {
            return Ok(());
        }
        let help = self.help(parent)?;
        let entries = displacement(image, self.unwind)?;
        while state > stop {
            if self.unwind == 0 || state < 0 || state as u32 >= self.max_state {
                return Err(InvalidException);
            }
            let addr = entries
                .checked_add(state as usize * 8)
                .ok_or(InvalidException)?;
            let [previous, handler] = read_record::<[i32; 2]>(addr)?;
            if previous < -1 || previous >= state {
                return Err(InvalidException);
            }
            state = previous;
            help.cast::<i32>().write_unaligned(state);
            if handler != 0 {
                let function = callback(image, handler)?;
                inc_uncaught_exceptions();
                crate::call_guest8(
                    function,
                    function as u64,
                    parent as u64,
                    0x100,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
                dec_uncaught_exceptions();
            }
        }
        Ok(())
    }
}

// A catch funclet and the enclosing function share UnwindHelp. Only an
// actual IP state can advance both slots. The catch-search override keeps
// a rethrow out of its own handler, but it need not identify the cleanup
// currently active inside the catch.
unsafe fn search_state(help: *mut [i32; 2], ip_state: i32, skip_to: Option<i32>) -> i32 {
    let [_, high] = help.read_unaligned();
    if ip_state > high {
        help.write_unaligned([ip_state, ip_state]);
    }
    ip_state.max(high).max(skip_to.unwrap_or(-1))
}

/// Win64 FH3 catch funclets return the continuation PC directly. Keep the
/// original record, frame and context alive through the consolidate callback.
unsafe extern "win64" fn call_catch_block3(record: *mut ExceptionRecord) -> u64 {
    let args = addr_of!((*record).information).read_unaligned();
    let parent = args[1];
    let help = args[2] as *mut [i32; 2];
    let result = invoke_catch(
        args[6] as *mut ExceptionRecord,
        args[7] as *mut Context,
        args[5] as usize,
        parent,
        args[3] as i32,
        args[9] as i32,
    );
    help.write_unaligned([UNKNOWN_STATE, -1]);
    result
}

pub(super) unsafe fn dispatch(
    record: *mut ExceptionRecord,
    frame: u64,
    context: *mut Context,
    dispatcher: *mut DispatcherContext,
) -> Result<(), InvalidException> {
    let override_state = take_catch_state();
    if inaccessible(dispatcher as usize, size_of::<DispatcherContext>(), false).is_some() {
        return Err(InvalidException);
    }
    let dc = dispatcher.read_unaligned();
    super::set_handler_bases(dc.image_base, record);
    if dc.handler_data.is_null() {
        return Ok(());
    }
    let image = dc.image_base as usize;
    let address = displacement(image, read_record(dc.handler_data as usize)?)?;
    let function = read_record::<Function>(address)?;
    let magic = function.magic & 0x1FFF_FFFF;
    if !(VC6..=VC8).contains(&magic) {
        return Err(InvalidException);
    }
    let options = if magic == VC8 {
        read_record::<u32>(displacement(address, 36)?)?
    } else {
        0
    };
    let [code, flags] = read_record::<[u32; 2]>(record as usize)?;
    if options & SYNCHRONOUS != 0
        && !matches!(
            code,
            CXX_EXCEPTION | STATUS_UNWIND_CONSOLIDATE | STATUS_LONGJMP
        )
    {
        return Ok(());
    }
    let ip_state = function.state_at(image, dc.control_pc)?;
    let (parent, nested) = function.parent_frame(&dc, frame as usize, ip_state)?;
    if flags & UNWIND_MASK != 0 {
        if function.max_state == 0 {
            return Ok(());
        }
        let saved = function.help(parent)?.cast::<i32>().read_unaligned();
        let state = override_state.unwrap_or(if saved == UNKNOWN_STATE {
            ip_state
        } else {
            saved
        });
        let stop = if flags & EXCEPTION_TARGET_UNWIND == 0 {
            nested.map_or(-1, |block| block.high)
        } else if code == STATUS_UNWIND_CONSOLIDATE {
            let count = read_record::<u32>(addr_of!((*record).number_parameters) as usize)?;
            if count < 4 {
                return Err(InvalidException);
            }
            let args = read_record::<[u64; 4]>(addr_of!((*record).information) as usize)?;
            if args[0] != call_catch_block3 as *const () as u64 {
                return Ok(());
            }
            args[3] as i32
        } else if code == STATUS_LONGJMP {
            function.state_at(image, dc.target_ip)?
        } else {
            ip_state
        };
        return function.cleanup(image, parent, state, stop);
    }
    if function.try_count != 0 {
        let help = function.help(parent)?;
        let state = search_state(help, ip_state, override_state);
        let thrown = ResolvedThrow::resolve(record);
        for block in table::<TryBlock>(image, function.tries, function.try_count)? {
            if state < block.low || state > block.high {
                continue;
            }
            if nested.is_some_and(|outer| block.low <= outer.high || block.high > outer.catch_high)
            {
                continue;
            }
            for entry in table::<HandlerType>(image, block.handlers, block.count)? {
                let handler = callback(image, entry.handler)?;
                let active = if let Some(thrown) = thrown {
                    if !thrown.prepare_catch(entry, image, parent)? {
                        continue;
                    }
                    thrown.record
                } else if code != CXX_EXCEPTION && entry.descriptor == 0 {
                    record.cast_const()
                } else {
                    continue;
                };
                let mut consolidate: ExceptionRecord = std::mem::zeroed();
                consolidate.code = STATUS_UNWIND_CONSOLIDATE;
                consolidate.flags = EXCEPTION_NONCONTINUABLE;
                consolidate.number_parameters = 11;
                consolidate.information[..11].copy_from_slice(&[
                    call_catch_block3 as *const () as u64,
                    parent as u64,
                    help as u64,
                    block.low as u64,
                    0,
                    handler as u64,
                    active as u64,
                    context as u64,
                    0,
                    block.catch_high as u64,
                    u64::MAX,
                ]);
                let mut scratch = Context::zeroed();
                unwind_to_catch(
                    frame,
                    dc.control_pc,
                    &mut consolidate,
                    &mut scratch,
                    ptr::null_mut(),
                );
            }
        }
    }
    if options & NOEXCEPT != 0 && nested.is_none() && code == CXX_EXCEPTION {
        super::__std_terminate();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::addr_of_mut;

    #[repr(align(16))]
    struct Image([u8; 192]);

    #[test]
    fn catch_search_override_preserves_the_active_funclet_cleanup() {
        unsafe {
            // A guard constructed in catch state 5 must be cleaned even
            // though the parent's search skips all catch states up to 8.
            let mut image = Image([0; 192]);
            let help = image.0.as_mut_ptr().add(1).cast::<[i32; 2]>();
            help.write_unaligned([UNKNOWN_STATE, -1]);
            assert_eq!(search_state(help, 5, None), 5);
            assert_eq!(search_state(help, 2, Some(8)), 8);
            assert_eq!(help.read_unaligned(), [5, 5]);
            help.cast::<i32>().write_unaligned(3);
            assert_eq!(search_state(help, 2, None), 5);
            assert_eq!(help.read_unaligned(), [3, 5]);
        }
    }

    fn function() -> Function {
        Function {
            magic: VC8,
            max_state: 3,
            unwind: 5,
            try_count: 1,
            tries: 29,
            ip_count: 3,
            states: 69,
            unwind_help: 9,
        }
    }

    #[test]
    fn maps_ip_ranges_and_recovers_the_matching_catch_parent_only() {
        unsafe {
            let mut bytes = Image([0u8; 192]);
            let image = bytes.0.as_mut_ptr() as usize;
            let function = function();
            let block = TryBlock {
                low: 0,
                high: 1,
                catch_high: 2,
                count: 1,
                handlers: 49,
            };
            ((image + 29) as *mut TryBlock).write_unaligned(block);
            let handler = HandlerType {
                flags: 8,
                descriptor: 0,
                offset: 0,
                handler: 112,
                frame: 17,
            };
            ((image + 49) as *mut HandlerType).write_unaligned(handler);
            ((image + 69) as *mut [[i32; 2]; 3]).write_unaligned([[80, -1], [95, 1], [112, 2]]);
            for (offset, state) in [(79, -1), (94, -1), (95, 1), (111, 1), (112, 2)] {
                assert_eq!(
                    function.state_at(image, (image + offset) as u64).ok(),
                    Some(state)
                );
            }
            let mut dc: DispatcherContext = std::mem::zeroed();
            dc.image_base = image as u64;
            dc.function_entry = (image + 97) as *const _;
            ((image + 97) as *mut u32).write_unaligned(112);
            let frame = image + 112;
            let parent = image + 144;
            ((frame + 17) as *mut usize).write_unaligned(parent);
            let recovered = function.parent_frame(&dc, frame, 2).ok().unwrap();
            assert_eq!(recovered.0, parent);
            assert_eq!(recovered.1.unwrap().high, 1);
            assert_eq!(function.parent_frame(&dc, frame, 1).ok().unwrap().0, frame);
            ((image + 97) as *mut u32).write_unaligned(111);
            assert_eq!(function.parent_frame(&dc, frame, 2).ok().unwrap().0, frame);
            ((image + 89) as *mut i32).write_unaligned(3);
            assert!(function.state_at(image, (image + 112) as u64).is_err());
        }
    }

    #[test]
    fn cleanup_follows_lower_states_and_rejects_cycles_before_dispatch() {
        unsafe {
            let mut bytes = Image([0xCD; 192]);
            let image = bytes.0.as_mut_ptr() as usize;
            let function = function();
            let frame = image + 112;
            let help = function.help(frame).ok().unwrap();
            help.write_unaligned([2, 7]);
            ((image + 5) as *mut [[i32; 2]; 3]).write_unaligned([[-1, 0], [0, 0], [1, 0]]);
            assert!(function.cleanup(image, frame, 2, 0).is_ok());
            assert_eq!(help.read_unaligned(), [0, 7]);
            assert!(function.cleanup(image, frame, 0, -1).is_ok());
            assert_eq!(help.read_unaligned(), [-1, 7]);
            ((image + 13) as *mut i32).write_unaligned(1);
            assert!(function.cleanup(image, frame, 1, -1).is_err());
            assert!(function.cleanup(image, frame, 3, -1).is_err());
            assert_eq!(help.read_unaligned(), [-1, 7]);
            assert_eq!((bytes.0[120], bytes.0[129]), (0xCD, 0xCD));
        }
    }

    unsafe extern "win64" fn catch_funclet(
        code: u64,
        parent: u64,
        reason: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let record = super::super::__current_exception().read_unaligned();
        let context = super::super::__current_exception_context().read_unaligned();
        if code == catch_funclet as *const () as u64
            && !record.is_null()
            && !context.is_null()
            && reason == 0x100
        {
            parent + 64
        } else {
            0
        }
    }

    #[test]
    fn catch_returns_an_absolute_pc_and_resets_both_unwind_help_slots() {
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(None);
            let mut bytes = Image([0xAA; 192]);
            let parent = bytes.0.as_mut_ptr() as usize;
            let help = function().help(parent).ok().unwrap();
            help.write_unaligned([0, 1]);
            let callback = catch_funclet as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let saved = super::super::__current_exception().read_unaligned();
            let saved_context = super::super::__current_exception_context().read_unaligned();
            let mut record: ExceptionRecord = std::mem::zeroed();
            record.code = CXX_EXCEPTION;
            record.number_parameters = 4;
            record.information[0] = VC6 as u64;
            let mut context = Context::zeroed();
            let mut consolidate: ExceptionRecord = std::mem::zeroed();
            consolidate.code = STATUS_UNWIND_CONSOLIDATE;
            consolidate.number_parameters = 11;
            consolidate.information[1] = parent as u64;
            consolidate.information[2] = help as u64;
            consolidate.information[5] = callback as u64;
            consolidate.information[6] = addr_of_mut!(record) as u64;
            consolidate.information[7] = addr_of_mut!(context) as u64;
            assert_eq!(call_catch_block3(&mut consolidate), (parent + 64) as u64);
            assert_eq!(help.read_unaligned(), [UNKNOWN_STATE, -1]);
            assert_eq!(super::super::__current_exception().read_unaligned(), saved);
            assert_eq!(
                super::super::__current_exception_context().read_unaligned(),
                saved_context
            );
        }
    }
}
