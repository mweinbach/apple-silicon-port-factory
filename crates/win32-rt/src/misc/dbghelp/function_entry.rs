// SPDX-License-Identifier: LGPL-2.1-or-later
//! Local DbgHelp stack metadata fallback. The Win64 callback and aliases
//! follow Wine 12.0-rc2 include/dbghelp.h and dlls/dbghelp/dbghelp.spec.
//! Wine's dlls/dbghelp/stack.c leaves registration unimplemented.
//! Microsoft documents calling the registered provider only when the
//! regular stack walker cannot find a function entry.
//! https://learn.microsoft.com/windows/win32/api/dbghelp/nc-dbghelp-psymbol_funcentry_callback64
//! https://learn.microsoft.com/windows/win32/api/dbghelp/nf-dbghelp-symregisterfunctionentrycallback64

use super::{callbacks::callable, proc_key, sym_table, RuntimeFunction, SymGetModuleBase64};
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::{cell::RefCell, ffi::c_void, sync::Arc};

pub(super) struct Provider {
    callback: usize,
    context: u64,
}

pub unsafe extern "win64" fn SymRegisterFunctionEntryCallback64(
    process: HANDLE,
    callback: *const c_void,
    context: u64,
) -> BOOL {
    let mut table = sym_table().lock().unwrap();
    let Some(state) = table.get_mut(&proc_key(process)) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !callable(callback) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state.function_provider = Some(Arc::new(Provider {
        callback: callback as usize,
        context,
    }));
    TRUE
}

fn current(key: usize) -> Option<Arc<Provider>> {
    sym_table()
        .lock()
        .unwrap()
        .get(&key)?
        .function_provider
        .clone()
}

thread_local! {
    static ACTIVE:RefCell<Vec<usize>>=const {RefCell::new(Vec::new())};
}

// A caller can use DbgHelp while handling its own lookup. Fall through to
// the existing leaf convention on recursion through the same session.
// Unrelated sessions on this thread and independent threads still work.
struct Active;
impl Active {
    fn enter(key: usize) -> Option<Self> {
        ACTIVE.with(|stack| {
            let mut stack = stack.borrow_mut();
            if stack.len() >= 16 || stack.contains(&key) {
                return None;
            }
            stack.push(key);
            Some(Self)
        })
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

pub(super) unsafe fn fallback(
    process: HANDLE,
    pc: u64,
    custom_base: Option<usize>,
) -> Option<(u64, RuntimeFunction, u64)> {
    let key = proc_key(process);
    let provider = current(key)?;
    let _active = Active::enter(key)?;
    if !callable(provider.callback as *const c_void) {
        return None;
    }
    // Neither the session table nor a thread-local borrow is held during
    // either guest call. Cleanup or replacement can invalidate the result.
    let at = crate::call_guest8(
        provider.callback,
        process as u64,
        pc,
        provider.context,
        0,
        0,
        0,
        0,
        0,
    );
    if at < 0x1000 || !Arc::ptr_eq(&current(key)?, &provider) {
        return None;
    }
    let base = if let Some(entry) = custom_base {
        if !callable(entry as *const c_void) {
            return None;
        }
        let result = crate::call_guest8(entry, process as u64, pc, 0, 0, 0, 0, 0, 0);
        if !Arc::ptr_eq(&current(key)?, &provider) {
            return None;
        }
        result
    } else {
        SymGetModuleBase64(process, pc)
    };
    if base == 0 {
        return None;
    }
    let rva = u32::try_from(pc.checked_sub(base)?).ok()?;
    let mut raw = [0u8; 12];
    if at.checked_add(raw.len() as u64).is_none() || !crate::crash::safe_read(at, &mut raw) {
        return None;
    }
    let function = raw.as_ptr().cast::<RuntimeFunction>().read_unaligned();
    if !(function.begin_rva..function.end_rva).contains(&rva) {
        return None;
    }
    base.checked_add(function.end_rva as u64)?;
    base.checked_add(function.unwind_rva as u64)?
        .checked_add(4)?;
    Some((base, function, at))
}

#[cfg(test)]
mod tests {
    use super::super::{sw_lookup_rf, SymCleanup, SymInitialize, SymModule};
    use super::*;
    use std::ptr::{null, null_mut};

    const PROCESS: usize = 0x8fc0_1201;
    const BASE: u64 = 0x45d1_1000_0000;
    const PC: u64 = BASE + 0x37;

    #[derive(Default)]
    struct Results {
        calls: usize,
        errors: bool,
        cleanup: bool,
        result: u64,
        location: u64,
    }

    unsafe extern "win64" fn provider(process: HANDLE, pc: u64, context: u64) -> *mut c_void {
        // A nested lookup for the same process cannot recursively enter
        // this provider. Look up the module while the callback runs too.
        let nested = fallback(process, pc, None);
        let base = SymGetModuleBase64(process, pc);
        let seen = &mut *(context as *mut Results);
        seen.calls += 1;
        seen.errors |= process as usize != PROCESS || pc != PC || base != BASE || nested.is_some();
        seen.location = pc;
        if seen.cleanup {
            seen.errors |= SymCleanup(process) == FALSE;
        }
        seen.result as *mut c_void
    }

    unsafe fn start(process: HANDLE) {
        assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
        sym_table()
            .lock()
            .unwrap()
            .get_mut(&proc_key(process))
            .unwrap()
            .modules
            .push(SymModule {
                base: BASE,
                size: 0x500,
                module_name: "local".into(),
                image_name: "local.dll".into(),
            });
    }

    #[test]
    fn stackwalk_rejects_unmapped_or_partial_frames_before_callbacks() {
        use super::super::{StackFrame64, StackWalk64, IMAGE_FILE_MACHINE_AMD64};
        let mut frame = [0x5au8; std::mem::size_of::<StackFrame64>() + 2];
        unsafe {
            for (address, context) in [
                (1usize as *mut u8, null_mut()),
                ((usize::MAX - 7) as *mut u8, null_mut()),
                (frame.as_mut_ptr().add(1), 1usize as *mut u8),
            ] {
                assert_eq!(
                    StackWalk64(
                        IMAGE_FILE_MACHINE_AMD64,
                        PROCESS as HANDLE,
                        null_mut(),
                        address,
                        context,
                        null(),
                        null(),
                        null(),
                        null()
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
        }
        assert!(frame.iter().all(|&v| v == 0x5a));
    }

    #[test]
    fn stackwalk_uses_local_callback_metadata_only_after_a_table_miss() {
        use super::super::{StackFrame64, StackWalk64, IMAGE_FILE_MACHINE_AMD64};
        unsafe extern "win64" fn entry(_: HANDLE, _pc: u64, ctx: u64) -> *mut c_void {
            ctx as *mut c_void
        }
        unsafe {
            let process = (PROCESS + 2) as HANDLE;
            let mut module = [0u8; 0x500];
            let base = module.as_ptr() as u64;
            // UNWIND_INFO version 1, one UWOP_ALLOC_SMALL for 16 bytes.
            module[0x300..0x308].copy_from_slice(&[1, 4, 1, 0, 4, 0x12, 0, 0]);
            let rf = RuntimeFunction {
                begin_rva: 0x20,
                end_rva: 0x90,
                unwind_rva: 0x300,
            };
            let address = std::ptr::from_ref(&rf) as u64;
            let stack = [base + 0x115, 0, base + 0x222, 0, 0, 0, 0];
            start(process);
            sym_table()
                .lock()
                .unwrap()
                .get_mut(&proc_key(process))
                .unwrap()
                .modules[0]
                .base = base;
            for active in [false, true] {
                if active {
                    assert_eq!(
                        SymRegisterFunctionEntryCallback64(
                            process,
                            entry as *const c_void,
                            address
                        ),
                        TRUE
                    );
                }
                let mut frame = StackFrame64::default();
                frame.addr_pc.offset = base + 0x34;
                frame.addr_stack.offset = stack.as_ptr() as u64;
                assert_eq!(
                    StackWalk64(
                        IMAGE_FILE_MACHINE_AMD64,
                        process,
                        null_mut(),
                        std::ptr::from_mut(&mut frame).cast(),
                        null_mut(),
                        null(),
                        null(),
                        null(),
                        null()
                    ),
                    TRUE
                );
                assert_eq!(frame.func_table_entry, if active { address } else { 0 });
                assert_eq!(
                    frame.addr_return.offset,
                    if active { stack[2] } else { stack[0] }
                );
            }
            assert_eq!(SymCleanup(process), TRUE);
        }
    }

    #[test]
    fn typed_function_registration_aliases_share_a_session() {
        type Reg = unsafe extern "win64" fn(HANDLE, *const c_void, u64) -> BOOL;
        unsafe {
            let process = (PROCESS + 1) as HANDLE;
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            for dll in ["dbghelp.dll", "imagehlp.dll"] {
                let p = crate::lookup(dll, "SymRegisterFunctionEntryCallback64").unwrap();
                assert_eq!(
                    crate::lookup(dll, "SymRegisterFunctionEntryCallback"),
                    Some(p)
                );
                let register: Reg = std::mem::transmute(p);
                assert_eq!(register(process, provider as *const c_void, u64::MAX), TRUE);
                assert_eq!(current(proc_key(process)).unwrap().context, u64::MAX);
            }
            assert_eq!(SymCleanup(process), TRUE);
            assert!(current(proc_key(process)).is_none());
        }
    }

    #[test]
    fn provider_only_fills_missing_entries_and_rechecks_session_after_callback() {
        unsafe {
            let process = PROCESS as HANDLE;
            let mut raw = [0u8; 14];
            let at = raw.as_mut_ptr().add(1);
            let mut seen = Results {
                result: at as u64,
                ..Results::default()
            };
            let ctx = std::ptr::from_mut(&mut seen) as u64;
            let callback = provider as *const c_void;
            let entry = RuntimeFunction {
                begin_rva: 0x30,
                end_rva: 0x80,
                unwind_rva: 0x210,
            };
            at.cast::<RuntimeFunction>().write_unaligned(entry);
            assert_eq!(
                SymRegisterFunctionEntryCallback64(process, callback, ctx),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            start(process);
            assert_eq!(
                SymRegisterFunctionEntryCallback64(process, callback, ctx),
                TRUE
            );
            assert_eq!(
                SymRegisterFunctionEntryCallback64(process, 1usize as *const c_void, ctx),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(fallback(null_mut(), PC, None).is_none());
            let (base, info, p) = sw_lookup_rf(process, PC, null(), null()).unwrap();
            assert_eq!((base, info.unwind_rva, p), (BASE, 0x210, at as u64));
            assert_eq!((seen.calls, seen.errors, seen.location), (1, false, PC));
            for address in [0, 1, u64::MAX, 0x1000] {
                seen.result = address;
                assert!(fallback(process, PC, None).is_none());
            }
            seen.result = at as u64;
            at.cast::<u32>().write_unaligned(0x38);
            assert!(fallback(process, PC, None).is_none());
            at.cast::<RuntimeFunction>().write_unaligned(entry);
            seen.cleanup = true;
            assert!(fallback(process, PC, None).is_none());
            assert_eq!((seen.calls, seen.errors), (7, false));
            start(process);
            assert!(fallback(process, PC, None).is_none());
            assert_eq!(SymCleanup(process), TRUE);
        }
    }
}
