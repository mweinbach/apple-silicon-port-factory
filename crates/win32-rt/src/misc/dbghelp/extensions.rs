//! Extended stack frames and per-process symbol options. Adapted from Wine
//! 12.0-rc2 dlls/dbghelp/{stack.c,dbghelp.c,module.c,dbghelp_private.h}
//! and include/{dbghelp.h,wdbgexts.h}. Copyright 1995 Alexandre Julliard,
//! 1993, 1996 Eric Youngdale, 1999 Ove Kåven, 2000-2007 Eric Pouech.
//! LGPL-2.1-or-later.

use super::{
    inline_sites::{inline_depth, DEPTH_MASK, INLINE, REGULAR},
    source_lines::with_session,
    sw_available, Context, StackFrame64, StackWalk64, IMAGE_FILE_MACHINE_AMD64,
};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::Mutex;

// DbgHelp's options are process-wide, independent of the symbol session and
// the ordinary SymSetOptions mask. The Wine extension keys are *not* bits.
const WINE_EXTENSION_API: u32 = 1001;
static OPTIONS: [AtomicI32; 5] = [const { AtomicI32::new(FALSE) }; 5];
static PARENT: AtomicUsize = AtomicUsize::new(0);

fn option_slot(key: u32) -> Option<&'static AtomicI32> {
    match key {
        // SYMOPT_EX_DISABLEACCESSTIMEUPDATE. No explicit access-time touches
        // are made by the local symbol reader (normal filesystem reads apply).
        0 => Some(&OPTIONS[0]),
        1000..=1003 => Some(&OPTIONS[(key - 999) as usize]),
        _ => None,
    }
}

pub unsafe extern "win64" fn SymSetExtendedOption(option: DWORD, value: BOOL) -> BOOL {
    option_slot(option).map_or(FALSE, |slot| slot.swap(value, Ordering::Relaxed))
}

pub unsafe extern "win64" fn SymGetExtendedOption(option: DWORD) -> BOOL {
    option_slot(option).map_or(FALSE, |slot| slot.load(Ordering::Relaxed))
}

// The deprecated four-argument API still passes PSYMBOL_INFO, not the
// string callback used by SymEnumerateSymbols64 (WinSDK DbgHelp.h).
pub unsafe extern "win64" fn SymEnumSym(
    process: HANDLE,
    base: u64,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    super::SymEnumSymbols(process, base, std::ptr::null(), callback, context)
}

fn fail(error: DWORD) -> BOOL {
    crate::teb::set_last_error(error);
    FALSE
}

pub unsafe extern "win64" fn SymSetParentWindow(hwnd: HWND) -> BOOL {
    // Disassociating the parent is allowed. Do not retain a USER32 object
    // or extend a guest window's lifetime.
    if !hwnd.is_null() && crate::user32::window::IsWindow(hwnd) == FALSE {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    PARENT.store(hwnd as usize, Ordering::Relaxed);
    TRUE
}

// Preserve the debugger's initialization data by value. WINDBG_EXTENSION_APIS
// has a DWORD size, Win64 padding and 11 function pointers. These are guest
// addresses, never native calls. There are no extension commands in this DLL.
const API_BYTES: usize = 8 + 11 * size_of::<usize>();
static DEBUGGER: Mutex<Option<(u16, u16, [u8; API_BYTES])>> = Mutex::new(None);

pub unsafe extern "win64" fn WinDbgExtensionDllInit(apis: LPCVOID, major: u16, minor: u16) {
    let mut bytes = [0; API_BYTES];
    if !apis.is_null() {
        if !crate::crash::safe_read(apis as u64, &mut bytes[..4]) {
            return;
        }
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        if size < 4 || !crate::crash::safe_read(apis as u64, &mut bytes[..size.min(API_BYTES)]) {
            return;
        }
    }
    *DEBUGGER.lock().unwrap() = (!apis.is_null()).then_some((major, minor, bytes));
}

/// Wine-private dhext_module_information: type, packed flags, debug formats.
/// Wine's module_new sets has_file_image for each PE (even SLMFLAG_VIRTUAL).
/// Our PE and CodeView reader supplies no Wine builtins or DWARF/STABS bits.
pub unsafe extern "win64" fn wine_get_module_information(
    process: HANDLE,
    address: u64,
    out: *mut u8,
    len: u32,
) -> BOOL {
    if SymGetExtendedOption(WINE_EXTENSION_API) == FALSE {
        return fail(err::ERROR_CALL_NOT_IMPLEMENTED);
    }
    let len = len as usize;
    let result = with_session(process, |state| {
        if len > size_of::<[u32; 3]>() {
            // Wine leaves last error alone for a too-large version.
            return Ok(None);
        }
        let module = state
            .modules
            .iter()
            .find(|m| m.contains(address))
            .ok_or(err::ERROR_MOD_NOT_FOUND)?;
        let virtual_image = state
            .records
            .get(&module.base)
            .is_some_and(|store| store.is_virtual());
        Ok(Some([3u32, 4 | (u32::from(virtual_image) << 1), 0]))
    });
    let info = match result {
        Err(error) => return fail(error),
        Ok(None) => return FALSE,
        Ok(Some(info)) => info,
    };
    if len != 0 {
        if out.is_null() || inaccessible(out as usize, len, true).is_some() {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(info.as_ptr().cast::<u8>(), out, len);
    }
    TRUE
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StackFrameEx {
    frame: StackFrame64,
    size: u32,
    inline: u32,
}
const _: () = {
    assert!(offset_of!(StackFrameEx, size) == 264);
    assert!(size_of::<StackFrameEx>() == 272);
};

// Wine stack.c sw_xlat_addr / addr_to_linear. Flat addresses never invoke
// a user translator. Work on a copy so a failed translation cannot leave a
// partially converted stack frame, even when user code changes its argument.
unsafe fn linear(
    process: HANDLE,
    thread: HANDLE,
    mut address: super::Address64,
    callback: LPCVOID,
) -> Result<super::Address64, DWORD> {
    if address.mode == super::ADDR_MODE_FLAT || (address.offset == 0 && address.segment == 0) {
        return Ok(address);
    }
    let value = if !callback.is_null() {
        if !super::callbacks::callable(callback) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let result = crate::call_guest8(
            callback as usize,
            process as u64,
            thread as u64,
            std::ptr::addr_of_mut!(address) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if result == 0 {
            return Err(err::ERROR_INVALID_ADDRESS);
        }
        result
    } else {
        match address.mode {
            0 | 1 => {
                let mut descriptor = [0u8; 8];
                if crate::kernel32::threads::GetThreadSelectorEntry(
                    thread,
                    u32::from(address.segment),
                    descriptor.as_mut_ptr(),
                ) == FALSE
                {
                    return Err(crate::teb::last_error());
                }
                let base = u32::from_le_bytes([
                    descriptor[2],
                    descriptor[3],
                    descriptor[4],
                    descriptor[7],
                ]);
                let offset = if address.mode == 0 {
                    address.offset & 0xffff
                } else {
                    address.offset
                };
                u64::from(base)
                    .checked_add(offset)
                    .ok_or(err::ERROR_INVALID_ADDRESS)?
            }
            2 => (u64::from(address.segment) << 4)
                .checked_add(address.offset)
                .ok_or(err::ERROR_INVALID_ADDRESS)?,
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        }
    };
    Ok(super::flat_addr(value))
}

pub unsafe extern "win64" fn StackWalkEx(
    machine: DWORD,
    process: HANDLE,
    thread: HANDLE,
    frame: *mut u8,
    context: *mut u8,
    read_memory: LPCVOID,
    function_table: LPCVOID,
    module_base: LPCVOID,
    translate_address: LPCVOID,
    flags: DWORD,
) -> BOOL {
    // Wine's extended walker supports only SYM_STKWALK_DEFAULT. The
    // runtime's physical walker requires flat AMD64 addresses.
    if machine != IMAGE_FILE_MACHINE_AMD64
        || flags != 0
        || !sw_available::<StackFrameEx>(frame)
        || (!context.is_null() && !sw_available::<Context>(context))
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut current = frame.cast::<StackFrameEx>().read_unaligned();
    if current.size as usize != size_of::<StackFrameEx>() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    // Copy both guest inputs before dispatching any address callbacks.
    let mut cpu = (!context.is_null()).then(|| context.cast::<Context>().read_unaligned());
    let pc = match linear(process, thread, current.frame.addr_pc, translate_address) {
        Ok(pc) => pc,
        Err(error) => return fail(error),
    };
    let inlined = current.inline & !DEPTH_MASK == INLINE;
    if inlined {
        // Nested inline frames all describe the same physical frame. Walk
        // from the innermost site outwards without consuming a return PC.
        let depth = inline_depth(process, pc.offset).unwrap_or(0);
        current.inline = if (current.inline & DEPTH_MASK) + 1 < depth {
            current.inline + 1
        } else {
            REGULAR
        };
    } else {
        // Callbacks can unmap either guest buffer. Stage both outputs until
        // the callback-driven physical walk and its lookahead are finished.
        current.frame.addr_pc = pc;
        for slot in [&mut current.frame.addr_stack, &mut current.frame.addr_frame] {
            *slot = match linear(process, thread, *slot, translate_address) {
                Ok(addr) => addr,
                Err(error) => return fail(error),
            };
        }
        if StackWalk64(
            machine,
            process,
            thread,
            std::ptr::addr_of_mut!(current.frame).cast(),
            cpu.as_mut()
                .map_or(std::ptr::null_mut(), |c| std::ptr::from_mut(c).cast()),
            read_memory,
            function_table,
            module_base,
            translate_address,
        ) == FALSE
        {
            return FALSE;
        }
        if current.inline != u32::MAX {
            current.inline =
                if inline_depth(process, current.frame.addr_pc.offset).unwrap_or(0) == 0 {
                    REGULAR
                } else {
                    INLINE
                };
        }
    }
    if !sw_available::<StackFrameEx>(frame)
        || (!context.is_null() && !sw_available::<Context>(context))
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !inlined {
        if let Some(cpu) = cpu {
            context.cast::<Context>().write_unaligned(cpu);
        }
    }
    frame.cast::<StackFrameEx>().write_unaligned(current);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dbghelp::{
        flat_addr, SymCleanup, SymInitialize, SymLoadModule64, SymLoadModuleEx, SymUnloadModule64,
    };
    use crate::teb;
    use std::ptr::{null, null_mut};

    #[test]
    fn extended_option_round_trip_module_gating_and_variable_prefix() {
        unsafe {
            let token = 0x04_6029 as HANDLE;
            let base = 0x1_0000_7000u64;
            let mut out = [0x5a; 14];
            let dst = out.as_mut_ptr().add(1);
            let previous = SymSetExtendedOption(WINE_EXTENSION_API, FALSE);
            assert_eq!(wine_get_module_information(token, base, dst, 12), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(SymSetExtendedOption(WINE_EXTENSION_API, TRUE), FALSE);
            assert_eq!(SymGetExtendedOption(WINE_EXTENSION_API), TRUE);
            assert_eq!(SymSetExtendedOption(1004, TRUE), FALSE);
            assert_eq!(SymGetExtendedOption(1004), FALSE);
            assert_eq!(wine_get_module_information(token, base, dst, 12), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SymInitialize(token, null(), FALSE), TRUE);
            assert_eq!(wine_get_module_information(token, base, dst, 12), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            assert_eq!(
                SymLoadModuleEx(
                    token,
                    null_mut(),
                    null(),
                    null(),
                    base,
                    0x400,
                    null_mut(),
                    1
                ),
                base
            );
            teb::set_last_error(77);
            assert_eq!(wine_get_module_information(token, base, dst, 13), FALSE);
            assert_eq!(teb::last_error(), 77);
            assert_eq!(
                wine_get_module_information(token, base, null_mut(), 0),
                TRUE
            );
            assert_eq!(
                wine_get_module_information(token, base, null_mut(), 4),
                FALSE
            );
            assert_eq!(out, [0x5a; 14]);
            assert_eq!(
                wine_get_module_information(token, base + 0x3ff, dst, 5),
                TRUE
            );
            assert_eq!(&out[1..6], &[3, 0, 0, 0, 6]);
            assert_eq!(&out[6..], &[0x5a; 8]);
            assert_eq!(
                wine_get_module_information(token, base + 0x400, dst, 12),
                FALSE
            );
            assert_eq!(SymUnloadModule64(token, base), TRUE);
            assert_eq!(
                SymLoadModule64(token, null_mut(), null(), null(), base, 0x400),
                base
            );
            assert_eq!(wine_get_module_information(token, base, dst, 12), TRUE);
            assert_eq!(dst.cast::<[u32; 3]>().read_unaligned(), [3, 4, 0]);
            assert_eq!((out[0], out[13]), (0x5a, 0x5a));
            assert_eq!(SymCleanup(token), TRUE);
            assert_eq!(SymSetExtendedOption(WINE_EXTENSION_API, previous), TRUE);
        }
    }

    #[test]
    fn extended_walker_rejects_size_machine_and_flags_before_writing() {
        unsafe {
            let stack = [0x2000u64, 0, 0, 0, 0, 0];
            let mut storage = [0xac; 274];
            let p = storage.as_mut_ptr().add(1);
            let step = |machine, flags| {
                StackWalkEx(
                    machine,
                    null_mut(),
                    null_mut(),
                    p,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    null(),
                    flags,
                )
            };
            let mut sf = StackFrameEx::default();
            sf.frame.addr_pc = flat_addr(0x1000);
            sf.frame.addr_stack = flat_addr(stack.as_ptr() as u64);
            sf.inline = u32::MAX;
            for (machine, flags, size) in [(0x8664, 0, 264), (0x8664, 1, 272), (0x14c, 0, 272)] {
                sf.size = size;
                p.cast::<StackFrameEx>().write_unaligned(sf);
                let snapshot = storage;
                assert_eq!(step(machine, flags), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(storage, snapshot);
            }
            assert_eq!(step(0x8664, 0), TRUE);
            let start = p.cast::<StackFrameEx>().read_unaligned();
            assert_eq!(start.frame.addr_return.offset, 0x2000);
            assert_eq!(start.inline, u32::MAX);
            assert_eq!(step(0x8664, 0), TRUE);
            let next = p.cast::<StackFrameEx>().read_unaligned();
            assert_eq!(next.frame.addr_pc.offset, 0x2000);
            assert_eq!(next.frame.addr_stack.offset, stack.as_ptr().add(1) as u64);
            assert_eq!(next.inline, u32::MAX);
            assert_eq!(step(0x8664, 0), FALSE);
            assert_eq!((storage[0], storage[273]), (0xac, 0xac));
        }
    }

    #[test]
    fn translated_and_real_mode_addresses_become_flat_and_failed_translation_is_atomic() {
        unsafe extern "win64" fn translate(
            process: HANDLE,
            thread: HANDLE,
            addr: *mut super::super::Address64,
        ) -> u64 {
            let a = addr.read_unaligned();
            addr.write_unaligned(flat_addr(0xdead));
            if process as usize == 9 && thread as usize == 7 && a.mode == 1 && a.segment == 12 {
                a.offset + 0x11000
            } else {
                0
            }
        }

        unsafe {
            let stack = [0x19000u64, 0, 0, 0, 0, 0];
            let mut state = StackFrameEx::default();
            state.size = 272;
            state.inline = u32::MAX;
            state.frame.addr_pc = flat_addr(0x700);
            state.frame.addr_pc.segment = 12;
            state.frame.addr_pc.mode = 1;
            state.frame.addr_stack = flat_addr(stack.as_ptr() as u64);
            let mut storage = [0xabu8; 274];
            let frame = storage.as_mut_ptr().add(1);
            frame.cast::<StackFrameEx>().write_unaligned(state);
            let initial = storage;
            let cb = translate as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            let step = |thread, translator| {
                StackWalkEx(
                    IMAGE_FILE_MACHINE_AMD64,
                    9usize as HANDLE,
                    thread,
                    frame,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    translator,
                    0,
                )
            };
            assert_eq!(step(null_mut(), cb), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(storage, initial);
            assert_eq!(step(7usize as HANDLE, cb), TRUE);
            let f = frame.cast::<StackFrameEx>().read_unaligned();
            assert_eq!(f.frame.addr_pc.offset, 0x11700);
            assert_eq!(f.frame.addr_pc.mode, super::super::ADDR_MODE_FLAT);
            assert_eq!(f.frame.addr_return.offset, 0x19000);
            state.frame.addr_pc.mode = 2;
            state.frame.addr_pc.segment = 0x200;
            frame.cast::<StackFrameEx>().write_unaligned(state);
            assert_eq!(step(null_mut(), null()), TRUE);
            assert_eq!(
                frame
                    .cast::<StackFrameEx>()
                    .read_unaligned()
                    .frame
                    .addr_pc
                    .offset,
                0x2700
            );
            assert_eq!((storage[0], storage[273]), (0xab, 0xab));
        }
    }

    #[test]
    fn debugger_init_copies_bounded_api_prefix_and_parent_rejects_stale_handles() {
        unsafe {
            let mut input = [0xfau8; 10];
            let apis = input.as_mut_ptr().add(1);
            apis.cast::<u32>().write_unaligned(8);
            WinDbgExtensionDllInit(apis.cast(), 7, 12);
            input.fill(0);
            let (major, minor, data) = DEBUGGER.lock().unwrap().unwrap();
            assert_eq!((major, minor), (7, 12));
            assert_eq!(&data[..9], &[8, 0, 0, 0, 0xfa, 0xfa, 0xfa, 0xfa, 0]);
            WinDbgExtensionDllInit(null(), 0, 0);
            assert!(DEBUGGER.lock().unwrap().is_none());
            assert_eq!(SymSetParentWindow(null_mut()), TRUE);
            assert_eq!(SymSetParentWindow(0x4e00_0000 as HWND), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(PARENT.load(Ordering::Relaxed), 0);
        }
    }
}
