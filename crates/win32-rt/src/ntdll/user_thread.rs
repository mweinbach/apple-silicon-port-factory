//! Native user-thread creation and guest user-stack allocation.
//! Contracts, struct layouts and zero-bits bounds from Wine 12.0-rc2
//! dlls/ntdll/{thread,unix/thread,unix/process,unix/virtual}.c,
//! dlls/ntdll/tests/virtual.c, dlls/ntdll/ntdll.spec and include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 1996, 1997, 2000, 2003, 2018-2020
//! Alexandre Julliard, 2002 Andriy Palamarchuk and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The ARM64 runtime can also enter a local guest PE at a validated
//! integer/control context on a committed guest stack. Host stack ownership
//! remains with the managed thread spawner.

use super::{
    directory::base_root,
    registry::{counted, read, writable, write},
    vm_err_to_ntstatus, RtlActivateActivationContext, RtlGetActiveActivationContext,
    RtlImageNtHeader, RtlReleaseActivationContext, RtlValidSecurityDescriptor, OBJ_INHERIT,
    STATUS_ACCESS_DENIED, STATUS_CONFLICTING_ADDRESSES,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_INVALID_SECURITY_DESCR,
    STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{
    handles,
    kernel32::{guest, memory, process, threadpool},
    teb, thread,
    types::{err, HANDLE, NTSTATUS},
    unwind::{CONTEXT_AMD64, CONTEXT_CONTROL, CONTEXT_SIZE},
};
use std::{
    ffi::c_void,
    mem::size_of,
    ptr::null_mut,
    sync::atomic::Ordering,
};

const GUEST_PAGE: usize = 0x1000;
const ALLOC_GRANULARITY: usize = 0x1_0000;
const MIN_STACK_RESERVE: usize = 0x10_0000;
const MAX_STACK_REQUEST: usize = 0x7fff_fffe_0000;
const INITIAL_TEB_SIZE: usize = 40;
const CLIENT_ID_SIZE: usize = 16;
const OBJECT_ATTRIBUTES_SIZE: usize = 48;

const STATUS_INVALID_PARAMETER_3: NTSTATUS = 0xc000_00f1u32 as i32;
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
const VALID_THREAD_ACCESS_MASK: u32 = 0xf31f_ffff;
const CONTEXT_ARCH_MASK: u32 = 0x007f_0000;
const CONTEXT_OFF_FLAGS: usize = 0x30;
const CONTEXT_OFF_RSP: usize = 0x98;
const CONTEXT_OFF_RIP: usize = 0xf8;
const SE_SECURITY_PRIVILEGE: u32 = 8;

fn round_up(value: usize, align: usize) -> Result<usize, NTSTATUS> {
    value
        .checked_next_multiple_of(align)
        .ok_or(STATUS_INVALID_PARAMETER)
}

fn zero_bits_limit(zero_bits: u32) -> Result<usize, NTSTATUS> {
    if zero_bits == 0 {
        return Ok(0);
    }
    if zero_bits > 21 && zero_bits < 32 {
        return Err(STATUS_INVALID_PARAMETER_3);
    }
    let shift = if zero_bits < 32 {
        zero_bits
    } else {
        zero_bits.leading_zeros()
    };
    let limit = (u32::MAX >> shift) as usize;
    if limit < ALLOC_GRANULARITY {
        return Err(STATUS_INVALID_PARAMETER_3);
    }
    Ok(limit)
}

unsafe fn pe_stack_defaults() -> (usize, usize) {
    let image_base = teb::field::<usize>(teb::peb(), teb::peb_off::IMAGE_BASE);
    if image_base != 0 {
        let nt = RtlImageNtHeader(image_base as *mut c_void).cast::<u8>();
        if !nt.is_null() {
            if let Ok(header) = read::<26>(nt) {
                let opt_size = u16::from_le_bytes([header[20], header[21]]) as usize;
                let magic = u16::from_le_bytes([header[24], header[25]]);
                if magic == 0x20b && opt_size >= 0x58 {
                    if let Ok(sizes) = read::<16>(nt.wrapping_add(0x60)) {
                        let reserve = u64::from_le_bytes(sizes[0..8].try_into().unwrap()) as usize;
                        let commit = u64::from_le_bytes(sizes[8..16].try_into().unwrap()) as usize;
                        return (
                            if reserve != 0 { reserve } else { MIN_STACK_RESERVE },
                            if commit != 0 { commit } else { GUEST_PAGE },
                        );
                    }
                } else if magic == 0x10b && opt_size >= 0x50 {
                    if let Ok(sizes) = read::<8>(nt.wrapping_add(0x60)) {
                        let reserve = u32::from_le_bytes(sizes[0..4].try_into().unwrap()) as usize;
                        let commit = u32::from_le_bytes(sizes[4..8].try_into().unwrap()) as usize;
                        return (
                            if reserve != 0 { reserve } else { MIN_STACK_RESERVE },
                            if commit != 0 { commit } else { GUEST_PAGE },
                        );
                    }
                }
            }
        }
    }
    (MIN_STACK_RESERVE, GUEST_PAGE)
}

fn check_local_process(process_handle: HANDLE) -> Result<(), NTSTATUS> {
    if process::is_self(process_handle) {
        return Ok(());
    }
    if handles::get_as::<process::ChildProcessObj>(process_handle).is_some() {
        return Err(STATUS_ACCESS_DENIED);
    }
    if handles::get(process_handle).is_some() || process_handle == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    Err(STATUS_INVALID_HANDLE)
}

unsafe fn validate_security_descriptor(sd: *const u8) -> Result<(), NTSTATUS> {
    if sd.is_null() {
        return Ok(());
    }
    let header = read::<20>(sd)?;
    let control = u16::from_le_bytes([header[2], header[3]]);
    if control & 0x8000 == 0 {
        let _ = read::<40>(sd)?;
    }
    if RtlValidSecurityDescriptor(sd) == 0 {
        return Err(STATUS_INVALID_SECURITY_DESCR);
    }
    // ThreadObj does not carry a per-object security descriptor store; reject
    // caller-supplied descriptors instead of silently dropping DACL/SACL state.
    Err(STATUS_NOT_SUPPORTED)
}

unsafe fn validate_thread_attributes(attr: *const c_void) -> Result<(), NTSTATUS> {
    if attr.is_null() {
        return Ok(());
    }
    let bytes = read::<OBJECT_ATTRIBUTES_SIZE>(attr.cast())?;
    if u32::from_le_bytes(bytes[0..4].try_into().unwrap()) != OBJECT_ATTRIBUTES_SIZE as u32 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as HANDLE;
    let name_ptr = usize::from_le_bytes(bytes[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let sd = usize::from_le_bytes(bytes[32..40].try_into().unwrap()) as *const u8;
    let sqos = usize::from_le_bytes(bytes[40..48].try_into().unwrap());

    if (flags & !OBJ_CASE_INSENSITIVE) & !OBJ_INHERIT != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !root.is_null() {
        if name_ptr.is_null() {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        base_root(root, true)?;
    }
    let name = if name_ptr.is_null() {
        String::new()
    } else {
        counted(name_ptr, false)?
    };
    if !root.is_null() && name.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if !name.is_empty() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    validate_security_descriptor(sd)?;
    if sqos != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

unsafe fn validate_thread_access(access: u32) -> Result<(), NTSTATUS> {
    if access & ACCESS_SYSTEM_SECURITY != 0 {
        match guest::require_privilege(SE_SECURITY_PRIVILEGE) {
            Ok(()) => {}
            Err(err::ERROR_PRIVILEGE_NOT_HELD) => return Err(STATUS_PRIVILEGE_NOT_HELD),
            Err(_) => return Err(STATUS_ACCESS_DENIED),
        }
    }
    if access & !VALID_THREAD_ACCESS_MASK != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(())
}

struct InitialStack {
    allocation: usize,
    base: usize,
    limit: usize,
}

unsafe fn validate_initial_teb(raw: *const c_void) -> Result<InitialStack, NTSTATUS> {
    let bytes = read::<INITIAL_TEB_SIZE>(raw.cast())?;
    let old_base = usize::from_le_bytes(bytes[0..8].try_into().unwrap());
    let old_limit = usize::from_le_bytes(bytes[8..16].try_into().unwrap());
    let stack_base = usize::from_le_bytes(bytes[16..24].try_into().unwrap());
    let stack_limit = usize::from_le_bytes(bytes[24..32].try_into().unwrap());
    let dealloc = usize::from_le_bytes(bytes[32..40].try_into().unwrap());

    if old_base == 0 && old_limit == 0 {
        if dealloc == 0
            || stack_limit == 0
            || stack_base == 0
            || dealloc > stack_limit
            || stack_limit >= stack_base
            || (dealloc | stack_limit | stack_base) & (GUEST_PAGE - 1) != 0
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(base_info) = memory::query(dealloc) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        let Some(limit_info) = memory::query(stack_limit) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        let Some(top_info) = memory::query(stack_base - 1) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if base_info.allocation_base != dealloc
            || limit_info.allocation_base != dealloc
            || top_info.allocation_base != dealloc
            || !memory::guest_io_accessible(stack_limit, stack_base - stack_limit, true)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        return Ok(InitialStack {
            allocation: dealloc,
            base: stack_base,
            limit: stack_limit,
        });
    }

    if stack_base == 0 && stack_limit == 0 && dealloc == 0 {
        if old_limit == 0
            || old_base == 0
            || old_limit >= old_base
            || (old_limit | old_base) & (GUEST_PAGE - 1) != 0
            || !memory::guest_io_accessible(old_limit, old_base - old_limit, true)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        return Ok(InitialStack {
            allocation: old_limit,
            base: old_base,
            limit: old_limit,
        });
    }

    Err(STATUS_INVALID_PARAMETER)
}

struct ActCtxTransfer(usize);

impl Drop for ActCtxTransfer {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                RtlReleaseActivationContext(self.0 as HANDLE);
            }
        }
    }
}

pub unsafe extern "win64" fn RtlCreateUserStack(
    commit: usize,
    reserve: usize,
    zero_bits: u32,
    commit_align: usize,
    reserve_align: usize,
    stack: *mut c_void,
) -> NTSTATUS {
    if commit_align == 0
        || reserve_align == 0
        || !commit_align.is_power_of_two()
        || !reserve_align.is_power_of_two()
    {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(status) = writable(stack.cast(), INITIAL_TEB_SIZE) {
        return status;
    }
    let limit = match zero_bits_limit(zero_bits) {
        Ok(v) => v,
        Err(status) => return status,
    };

    let (default_reserve, default_commit) = if commit == 0 || reserve == 0 {
        pe_stack_defaults()
    } else {
        (0, 0)
    };
    let mut commit_size = if commit == 0 { default_commit } else { commit };
    let mut reserve_size = if reserve == 0 { default_reserve } else { reserve };

    commit_size = match round_up(commit_size, commit_align.max(GUEST_PAGE)) {
        Ok(v) => v,
        Err(status) => return status,
    };
    reserve_size = match round_up(reserve_size, reserve_align) {
        Ok(v) => v,
        Err(status) => return status,
    };
    if reserve_size < commit_size {
        reserve_size = commit_size;
    }
    if reserve_size < MIN_STACK_RESERVE {
        reserve_size = MIN_STACK_RESERVE;
    }
    reserve_size = match round_up(reserve_size, ALLOC_GRANULARITY) {
        Ok(v) => v,
        Err(status) => return status,
    };
    if reserve_size > MAX_STACK_REQUEST {
        return STATUS_NO_MEMORY;
    }

    let reserved = if limit == 0 {
        memory::nt_virtual_alloc(
            handles::CURRENT_PROCESS,
            0,
            reserve_size,
            memory::MEM_RESERVE,
            memory::PAGE_READWRITE,
            ALLOC_GRANULARITY,
        )
    } else {
        if limit < MIN_STACK_RESERVE - 1 {
            return STATUS_INVALID_PARAMETER_3;
        }
        if (limit + 1).saturating_sub(ALLOC_GRANULARITY) < reserve_size {
            return STATUS_CONFLICTING_ADDRESSES;
        }
        let req = memory::MemAddressRequirements {
            lowest_starting_address: 0,
            highest_ending_address: limit,
            alignment: 0,
        };
        let ext = memory::MemExtendedParameter {
            ty_flags: 1, // MemExtendedParameterAddressRequirements
            value: (&raw const req) as u64,
        };
        memory::nt_virtual_alloc_extended(
            handles::CURRENT_PROCESS,
            0,
            reserve_size,
            memory::MEM_RESERVE,
            memory::PAGE_READWRITE,
            (&raw const ext).cast(),
            1,
        )
    };

    let (base, actual_reserve) = match reserved {
        Ok(v) => v,
        Err(e) => return vm_err_to_ntstatus(e),
    };
    let stack_base = base + actual_reserve;
    let stack_limit = stack_base - commit_size;

    let release_stack = || {
        let _ = memory::nt_virtual_free(
            handles::CURRENT_PROCESS,
            base,
            0,
            memory::MEM_RELEASE,
        );
    };

    if stack_limit > base {
        let guard_base = stack_limit - GUEST_PAGE;
        if let Err(e) = memory::nt_virtual_alloc(
            handles::CURRENT_PROCESS,
            guard_base,
            GUEST_PAGE,
            memory::MEM_COMMIT,
            memory::PAGE_READWRITE | memory::PAGE_GUARD,
            ALLOC_GRANULARITY,
        ) {
            release_stack();
            return vm_err_to_ntstatus(e);
        }
    }

    if let Err(e) = memory::nt_virtual_alloc(
        handles::CURRENT_PROCESS,
        stack_limit,
        commit_size,
        memory::MEM_COMMIT,
        memory::PAGE_READWRITE,
        ALLOC_GRANULARITY,
    ) {
        release_stack();
        return vm_err_to_ntstatus(e);
    }

    let mut initial_teb = [0u8; INITIAL_TEB_SIZE];
    initial_teb[16..24].copy_from_slice(&stack_base.to_le_bytes());
    initial_teb[24..32].copy_from_slice(&stack_limit.to_le_bytes());
    initial_teb[32..40].copy_from_slice(&base.to_le_bytes());
    if let Err(status) = write(stack.cast(), &initial_teb) {
        release_stack();
        return status;
    }

    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFreeUserStack(stack: *mut c_void) {
    if stack.is_null() {
        return;
    }
    let _ = memory::nt_virtual_free(
        handles::CURRENT_PROCESS,
        stack as usize,
        0,
        memory::MEM_RELEASE,
    );
}

pub unsafe extern "win64" fn RtlCreateUserThread(
    process_handle: HANDLE,
    security_descriptor: *const c_void,
    create_suspended: u8,
    zero_bits: u32,
    stack_reserve: usize,
    stack_commit: usize,
    start_address: *const c_void,
    start_parameter: *mut c_void,
    thread_handle: *mut HANDLE,
    client_id: *mut c_void,
) -> NTSTATUS {
    struct PreserveError(u32);
    impl Drop for PreserveError {
        fn drop(&mut self) { teb::set_last_error(self.0); }
    }
    let _error = PreserveError(teb::last_error());
    if let Err(status) = check_local_process(process_handle) {
        return status;
    }
    if let Err(status) = validate_security_descriptor(security_descriptor.cast()) {
        return status;
    }
    if !thread_handle.is_null() {
        if let Err(status) = writable(thread_handle.cast(), size_of::<HANDLE>()) {
            return status;
        }
    }
    if !client_id.is_null() {
        if let Err(status) = writable(client_id.cast(), CLIENT_ID_SIZE) {
            return status;
        }
    }
    let start_addr = start_address as usize;
    if !threadpool::valid_callback(start_addr) {
        return STATUS_INVALID_PARAMETER;
    }

    let limit = match zero_bits_limit(zero_bits) {
        Ok(v) => v,
        Err(status) => return status,
    };

    let requested_stack = stack_reserve.max(stack_commit);
    if requested_stack > MAX_STACK_REQUEST {
        return STATUS_NO_MEMORY;
    }
    if limit != 0 {
        let (default_reserve, _) = pe_stack_defaults();
        let effective_reserve = match round_up(
            requested_stack.max(default_reserve).max(MIN_STACK_RESERVE),
            ALLOC_GRANULARITY,
        ) {
            Ok(v) => v,
            Err(status) => return status,
        };
        if limit < MIN_STACK_RESERVE - 1 {
            return STATUS_INVALID_PARAMETER_3;
        }
        if (limit + 1).saturating_sub(ALLOC_GRANULARITY) < effective_reserve {
            return STATUS_CONFLICTING_ADDRESSES;
        }
        // thread::spawn_with_start_address allocates its pthread stack via
        // unconstrained mmap (above Darwin's 4 GiB __PAGEZERO) and cannot
        // honor a non-zero zero_bits (< 4 GiB) address cap.
        return STATUS_NO_MEMORY;
    }

    let stack_size = if requested_stack == 0 {
        thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed)
    } else {
        requested_stack
    };

    // Inherit the caller's active activation context on the new thread,
    // matching Wine 12 dlls/ntdll/thread.c (RtlCreateUserThread).
    let mut active_ctx: HANDLE = null_mut();
    let _ = RtlGetActiveActivationContext(&mut active_ctx);
    let actctx_transfer = ActCtxTransfer(active_ctx as usize);

    let param_u = start_parameter as usize;
    let body = Box::new(move || unsafe {
        let transfer = actctx_transfer;
        if transfer.0 != 0 {
            let mut cookie = 0usize;
            let _ = RtlActivateActivationContext(0, transfer.0 as HANDLE, &mut cookie);
            drop(transfer);
        }
        crate::call_guest8(start_addr, param_u as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    });

    let obj = match thread::spawn_with_start_address(
        body,
        stack_size,
        create_suspended != 0,
        false,
        start_addr,
    ) {
        Ok(t) => t,
        Err(_) => return STATUS_NO_MEMORY,
    };

    let tid = obj.tid.load(Ordering::Relaxed);
    let pid = std::process::id() as usize;

    if !client_id.is_null() {
        let mut cid = [0u8; CLIENT_ID_SIZE];
        cid[0..8].copy_from_slice(&pid.to_le_bytes());
        cid[8..16].copy_from_slice(&tid.to_le_bytes());
        if let Err(status) = write(client_id.cast(), &cid) {
            return status;
        }
    }

    if !thread_handle.is_null() {
        let h = handles::insert_with_flags(obj, 0);
        if let Err(status) = write(thread_handle.cast(), &(h as usize).to_le_bytes()) {
            handles::close(h);
            return status;
        }
    }

    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtCreateThread(
    thread_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    process_handle: HANDLE,
    client_id: *mut c_void,
    thread_context: *const c_void,
    initial_teb: *const c_void,
    create_suspended: u8,
) -> NTSTATUS {
    if let Err(status) = writable(thread_handle.cast(), size_of::<HANDLE>()) {
        return status;
    }
    if !client_id.is_null() {
        if let Err(status) = writable(client_id.cast(), CLIENT_ID_SIZE) {
            return status;
        }
    }
    if let Err(status) = validate_thread_attributes(object_attributes) {
        return status;
    }
    if let Err(status) = check_local_process(process_handle) {
        return status;
    }
    if let Err(status) = validate_thread_access(desired_access) {
        return status;
    }

    let ctx = match read::<CONTEXT_SIZE>(thread_context.cast()) {
        Ok(bytes) => bytes,
        Err(status) => return status,
    };
    let flags = u32::from_le_bytes(ctx[CONTEXT_OFF_FLAGS..CONTEXT_OFF_FLAGS + 4].try_into().unwrap());
    if flags & CONTEXT_ARCH_MASK != CONTEXT_AMD64 || flags & CONTEXT_CONTROL != CONTEXT_CONTROL {
        return STATUS_INVALID_PARAMETER;
    }
    let rip = u64::from_le_bytes(ctx[CONTEXT_OFF_RIP..CONTEXT_OFF_RIP + 8].try_into().unwrap()) as usize;
    let rsp = u64::from_le_bytes(ctx[CONTEXT_OFF_RSP..CONTEXT_OFF_RSP + 8].try_into().unwrap()) as usize;
    if !threadpool::valid_callback(rip) || rsp == 0 {
        return STATUS_INVALID_PARAMETER;
    }

    let stack = match validate_initial_teb(initial_teb) {
        Ok(s) => s,
        Err(status) => return status,
    };
    if rsp <= stack.limit || rsp > stack.base {
        return STATUS_INVALID_PARAMETER;
    }

    // Only the translated, local PE path supports this entry contract. Do
    // not substitute the host stack or silently ignore an unsupported bank.
    let Some(&run) = crate::GUEST_CONTEXT_RUNNER.get() else {
        return STATUS_NOT_SUPPORTED;
    };
    if flags != (CONTEXT_CONTROL | crate::unwind::CONTEXT_INTEGER)
        || !matches!(desired_access, 0x001f_ffff | 0x1000_0000)
        || !crate::try_loader().is_some_and(|loader| loader.is_guest_pe_code(rip))
        || rsp - stack.limit < 0x11000
        || stack.base - rsp < 8
        || memory::inaccessible(stack.limit, stack.base - stack.limit, true).is_some()
    {
        return STATUS_NOT_SUPPORTED;
    }
    if !object_attributes.is_null() {
        let attr = match read::<OBJECT_ATTRIBUTES_SIZE>(object_attributes.cast()) {
            Ok(bytes) => bytes,
            Err(e) => return e,
        };
        if u32::from_le_bytes(attr[24..28].try_into().unwrap()) & OBJ_INHERIT != 0 {
            return STATUS_NOT_SUPPORTED;
        }
    }
    let mut context = ctx.as_ptr().cast::<crate::unwind::Context>().read_unaligned();
    // Floating-point state was not requested. Do not consume unused bytes.
    context.flt_save.fill(0);
    let body = Box::new(move || unsafe {
        if !crate::try_loader().is_some_and(|loader| loader.is_guest_pe_code(rip))
            || memory::inaccessible(stack.limit, stack.base - stack.limit, true).is_some()
        {
            return super::STATUS_ACCESS_VIOLATION as u32;
        }
        run(&context, stack.allocation as u64, stack.limit as u64, stack.base as u64) as u32
    });
    let obj = match thread::spawn_with_start_address(
        body, thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed), true, false, rip,
    ) {
        Ok(obj) => obj,
        Err(_) => return STATUS_NO_MEMORY,
    };
    let handle = handles::insert(obj.clone());
    let publish = || -> Result<(), NTSTATUS> {
        if !client_id.is_null() {
            let mut id = [0u8; CLIENT_ID_SIZE];
            id[..8].copy_from_slice(&(std::process::id() as usize).to_le_bytes());
            id[8..].copy_from_slice(&obj.tid.load(Ordering::Acquire).to_le_bytes());
            write(client_id.cast(), &id)?;
        }
        write(thread_handle.cast(), &(handle as usize).to_le_bytes())
    };
    if let Err(status) = publish() {
        thread::terminate_thread(&obj, status as u32);
        handles::close(handle);
        return status;
    }
    if create_suspended == 0 {
        obj.resume();
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        handles::{CURRENT_PROCESS, CURRENT_THREAD},
        kernel32::threads::{self, CreateEventW, SetEvent, WaitForSingleObject},
        ntdll::{
            activation::context_from_xml, NtClose, NtResumeThread, NtWaitForSingleObject,
            RtlDeactivateActivationContext, RtlIsActivationContextActive, STATUS_ACCESS_VIOLATION,
        },
        types::INFINITE,
    };
    use std::sync::atomic::{AtomicU32, AtomicUsize};

    struct WorkerArgs {
        signal: HANDLE,
        saw_tid: AtomicU32,
        saw_actctx_active: AtomicU32,
        actctx: AtomicUsize,
    }

    unsafe extern "win64" fn test_worker(param: *mut c_void) -> u32 {
        let args = &*(param as *const WorkerArgs);
        args.saw_tid.store(teb::thread_id(), Ordering::Release);
        let ctx = args.actctx.load(Ordering::Acquire);
        if ctx != 0 {
            args.saw_actctx_active.store(
                RtlIsActivationContextActive(ctx as HANDLE) as u32,
                Ordering::Release,
            );
        }
        if !args.signal.is_null() {
            SetEvent(args.signal);
        }
        0x1357_2468
    }

    #[test]
    fn user_stack_layout_guard_page_alignment_and_free() {
        unsafe {
            let saved_err = teb::last_error();
            teb::set_last_error(0x4321);

            let mut raw = [0xccu8; INITIAL_TEB_SIZE + 2];
            let unaligned = raw.as_mut_ptr().add(1).cast::<c_void>();

            // Invalid alignment parameters leave output untouched.
            assert_eq!(
                RtlCreateUserStack(0x11000, 0x110000, 0, 1, 0, unaligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreateUserStack(0x11000, 0x110000, 0, 0, 1, unaligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreateUserStack(0x11000, 0x110000, 0, 3, 0x1000, unaligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreateUserStack(0x4000, 0x100000, 0, 0x1000, 0x1000, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert!(raw.iter().all(|&b| b == 0xcc));

            // zero_bits validation: 22..31 and < 1 MiB limits fail honestly.
            assert_eq!(
                RtlCreateUserStack(0x2000, 0x100000, 22, 0x1000, 0x1000, unaligned),
                STATUS_INVALID_PARAMETER_3
            );
            assert_eq!(
                RtlCreateUserStack(0x2000, 0x100000, 13, 0x1000, 0x1000, unaligned),
                STATUS_INVALID_PARAMETER_3
            );
            assert_eq!(
                RtlCreateUserStack(0x2000, 0x100000, 12, 0x1000, 0x1000, unaligned),
                STATUS_CONFLICTING_ADDRESSES
            );
            let low_status = RtlCreateUserStack(0x2000, 0x100000, 1, 0x1000, 0x1000, unaligned);
            if low_status == STATUS_SUCCESS {
                let base = usize::from_le_bytes(raw[17..25].try_into().unwrap());
                let dealloc = usize::from_le_bytes(raw[33..41].try_into().unwrap());
                assert!(base - 1 <= 0x7fff_ffff);
                RtlFreeUserStack(dealloc as *mut c_void);
            } else {
                assert_eq!(low_status, STATUS_NO_MEMORY);
            }

            // Standard layout: MEM_RESERVE + PAGE_GUARD + MEM_COMMIT PAGE_READWRITE.
            raw.fill(0xcc);
            assert_eq!(
                RtlCreateUserStack(0x11000, 0x140000, 0, 0x4000, 0x40000, unaligned),
                STATUS_SUCCESS
            );
            assert_eq!((raw[0], raw[INITIAL_TEB_SIZE + 1]), (0xcc, 0xcc));
            let old_base = usize::from_le_bytes(raw[1..9].try_into().unwrap());
            let old_limit = usize::from_le_bytes(raw[9..17].try_into().unwrap());
            let stack_base = usize::from_le_bytes(raw[17..25].try_into().unwrap());
            let stack_limit = usize::from_le_bytes(raw[25..33].try_into().unwrap());
            let dealloc = usize::from_le_bytes(raw[33..41].try_into().unwrap());
            assert_eq!((old_base, old_limit), (0, 0));
            assert_eq!(dealloc & (GUEST_PAGE - 1), 0);
            assert_eq!(stack_base - dealloc, 0x140000);
            assert_eq!(stack_base - stack_limit, 0x14000);

            let res_mbi = memory::query(dealloc).expect("reserved stack base");
            assert_eq!(res_mbi.allocation_base, dealloc);
            assert_eq!(res_mbi.state, memory::MEM_RESERVE);
            assert_eq!(res_mbi.protect, 0);

            let guard_mbi = memory::query(stack_limit - GUEST_PAGE).expect("guard page");
            assert_eq!(guard_mbi.state, memory::MEM_COMMIT);
            assert_eq!(guard_mbi.protect, memory::PAGE_READWRITE | memory::PAGE_GUARD);

            let commit_mbi = memory::query(stack_limit).expect("committed stack");
            assert_eq!(commit_mbi.state, memory::MEM_COMMIT);
            assert_eq!(commit_mbi.protect, memory::PAGE_READWRITE);
            assert_eq!(commit_mbi.region_size, 0x14000);

            RtlFreeUserStack(dealloc as *mut c_void);
            if let Some(after) = memory::query(dealloc) {
                assert_ne!(after.allocation_base, dealloc);
            }

            // commit == reserve - page: DeallocationStack itself is the guard page.
            assert_eq!(
                RtlCreateUserStack(0xff000, 0x100000, 0, 1, 1, unaligned),
                STATUS_SUCCESS
            );
            let dealloc = usize::from_le_bytes(raw[33..41].try_into().unwrap());
            let mbi = memory::query(dealloc).expect("guard at base");
            assert_eq!(mbi.state, memory::MEM_COMMIT);
            assert_eq!(mbi.protect, memory::PAGE_READWRITE | memory::PAGE_GUARD);
            RtlFreeUserStack(dealloc as *mut c_void);

            // commit == reserve: entire stack is committed PAGE_READWRITE.
            assert_eq!(
                RtlCreateUserStack(0x100000, 0x100000, 0, 1, 1, unaligned),
                STATUS_SUCCESS
            );
            let dealloc = usize::from_le_bytes(raw[33..41].try_into().unwrap());
            let mbi = memory::query(dealloc).expect("fully committed stack");
            assert_eq!(mbi.state, memory::MEM_COMMIT);
            assert_eq!(mbi.protect, memory::PAGE_READWRITE);
            RtlFreeUserStack(dealloc as *mut c_void);
            RtlFreeUserStack(null_mut());

            assert_eq!(teb::last_error(), 0x4321);
            teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn create_user_thread_rejects_invalid_and_unsupported_inputs() {
        unsafe {
            let saved_err = teb::last_error();
            teb::set_last_error(0x5678);

            let mut h_buf = [0xccu8; 10];
            let mut cid_buf = [0xddu8; 18];
            let h_out = h_buf.as_mut_ptr().add(1).cast::<HANDLE>();
            let cid_out = cid_buf.as_mut_ptr().add(1).cast::<c_void>();
            let start = test_worker as *const () as *const c_void;

            assert_eq!(
                RtlCreateUserThread(null_mut(), null_mut(), 0, 0, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_THREAD, null_mut(), 0, 0, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 0, 0, 0, null_mut(), null_mut(), h_out, cid_out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, 1usize as *const c_void, 0, 0, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_ACCESS_VIOLATION
            );
            let bad_sd = [0u8; 40];
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, bad_sd.as_ptr().cast(), 0, 0, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_INVALID_SECURITY_DESCR
            );
            let mut valid_sd = [0u8; 40];
            valid_sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, valid_sd.as_ptr().cast(), 0, 0, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 22, 0, 0, start, null_mut(), h_out, cid_out),
                STATUS_INVALID_PARAMETER_3
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 12, 0x100000, 0x4000, start, null_mut(), h_out, cid_out),
                STATUS_CONFLICTING_ADDRESSES
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 1, 0x100000, 0x4000, start, null_mut(), h_out, cid_out),
                STATUS_NO_MEMORY
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 0, 0, 0, start, null_mut(), 1usize as *mut HANDLE, cid_out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                RtlCreateUserThread(CURRENT_PROCESS, null_mut(), 0, 0, 0, 0, start, null_mut(), h_out, 1usize as *mut c_void),
                STATUS_ACCESS_VIOLATION
            );

            assert!(h_buf.iter().all(|&b| b == 0xcc));
            assert!(cid_buf.iter().all(|&b| b == 0xdd));
            assert_eq!(teb::last_error(), 0x5678);
            teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn create_user_thread_suspended_detached_and_actctx_inheritance() {
        unsafe {
            let saved_err = teb::last_error();
            teb::set_last_error(0x7777);

            // Activate a manifest activation context in memory to verify
            // RtlCreateUserThread propagates it to the child thread.
            let xml = br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
                <assemblyIdentity type="win32" name="UserThreadProbe" version="1.0.0.0"/>
            </assembly>"#;
            let actctx = context_from_xml(xml).expect("parse probe manifest") as HANDLE;
            let mut cookie = 0usize;
            assert_eq!(
                RtlActivateActivationContext(0, actctx, &mut cookie),
                STATUS_SUCCESS
            );

            // 1. Suspended creation with unaligned HANDLE and CLIENT_ID outputs.
            let args = WorkerArgs {
                signal: null_mut(),
                saw_tid: AtomicU32::new(0),
                saw_actctx_active: AtomicU32::new(0),
                actctx: AtomicUsize::new(actctx as usize),
            };
            let mut h_buf = [0xccu8; 10];
            let mut cid_buf = [0xddu8; 18];
            let h_out = h_buf.as_mut_ptr().add(1).cast::<HANDLE>();
            let cid_out = cid_buf.as_mut_ptr().add(1).cast::<c_void>();
            teb::set_last_error(0x7777);
            assert_eq!(
                RtlCreateUserThread(
                    CURRENT_PROCESS,
                    null_mut(),
                    1,
                    0,
                    0x100000,
                    0x4000,
                    test_worker as *const () as *const c_void,
                    (&raw const args) as *mut c_void,
                    h_out,
                    cid_out,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x7777);
            assert_eq!((h_buf[0], h_buf[9]), (0xcc, 0xcc));
            assert_eq!((cid_buf[0], cid_buf[17]), (0xdd, 0xdd));
            let h = h_out.read_unaligned();
            let cid_pid = usize::from_le_bytes(cid_buf[1..9].try_into().unwrap());
            let cid_tid = usize::from_le_bytes(cid_buf[9..17].try_into().unwrap());
            assert!(!h.is_null());
            assert_eq!(cid_pid, std::process::id() as usize);
            assert_eq!(cid_tid as u32, threads::GetThreadId(h));
            assert_eq!(args.saw_tid.load(Ordering::Acquire), 0);

            let mut prev_suspend = 99u32;
            assert_eq!(NtResumeThread(h, &mut prev_suspend), STATUS_SUCCESS);
            assert_eq!(prev_suspend, 1);
            assert_eq!(WaitForSingleObject(h, INFINITE), 0);
            let mut exit_code = 0u32;
            assert_ne!(threads::GetExitCodeThread(h, &mut exit_code), 0);
            assert_eq!(exit_code, 0x1357_2468);
            assert_eq!(args.saw_tid.load(Ordering::Acquire), cid_tid as u32);
            assert_eq!(args.saw_actctx_active.load(Ordering::Acquire), 1);
            assert_eq!(NtClose(h), STATUS_SUCCESS);

            RtlDeactivateActivationContext(0, cookie);
            RtlReleaseActivationContext(actctx);

            // 2. Detached creation (handle_ptr == NULL) still runs and reports CLIENT_ID.
            let ev = CreateEventW(null_mut(), 1, 0, null_mut());
            assert!(!ev.is_null());
            let detached = WorkerArgs {
                signal: ev,
                saw_tid: AtomicU32::new(0),
                saw_actctx_active: AtomicU32::new(0),
                actctx: AtomicUsize::new(0),
            };
            let mut cid = [0u8; CLIENT_ID_SIZE];
            assert_eq!(
                RtlCreateUserThread(
                    CURRENT_PROCESS,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    test_worker as *const () as *const c_void,
                    (&raw const detached) as *mut c_void,
                    null_mut(),
                    cid.as_mut_ptr().cast(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(NtWaitForSingleObject(ev, 0, null_mut()), STATUS_SUCCESS);
            let detached_tid = usize::from_le_bytes(cid[8..16].try_into().unwrap()) as u32;
            assert_eq!(detached.saw_tid.load(Ordering::Acquire), detached_tid);
            assert_eq!(NtClose(ev), STATUS_SUCCESS);

            teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn nt_create_thread_validates_contract_and_rejects_caller_context_stack() {
        unsafe {
            let mut h_buf = [0xccu8; 10];
            let mut cid_buf = [0xddu8; 18];
            let h_out = h_buf.as_mut_ptr().add(1).cast::<HANDLE>();
            let cid_out = cid_buf.as_mut_ptr().add(1).cast::<c_void>();

            // Allocate a genuine user stack via RtlCreateUserStack.
            let mut teb_raw = [0u8; INITIAL_TEB_SIZE];
            assert_eq!(
                RtlCreateUserStack(0x4000, 0x100000, 0, 0x1000, 0x1000, teb_raw.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            let stack_base = usize::from_le_bytes(teb_raw[16..24].try_into().unwrap());
            let stack_limit = usize::from_le_bytes(teb_raw[24..32].try_into().unwrap());
            let dealloc = usize::from_le_bytes(teb_raw[32..40].try_into().unwrap());

            let mut ctx = [0u8; CONTEXT_SIZE];
            ctx[CONTEXT_OFF_FLAGS..CONTEXT_OFF_FLAGS + 4]
                .copy_from_slice(&(CONTEXT_AMD64 | CONTEXT_CONTROL).to_le_bytes());
            let rip = test_worker as *const () as usize as u64;
            let rsp = (stack_base - 0x28) as u64;
            ctx[CONTEXT_OFF_RIP..CONTEXT_OFF_RIP + 8].copy_from_slice(&rip.to_le_bytes());
            ctx[CONTEXT_OFF_RSP..CONTEXT_OFF_RSP + 8].copy_from_slice(&rsp.to_le_bytes());

            // Output pointer & handle validation.
            assert_eq!(
                NtCreateThread(null_mut(), 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), null_mut(), cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_THREAD, cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // OBJECT_ATTRIBUTES validation.
            let mut bad_oa = [0u8; OBJECT_ATTRIBUTES_SIZE];
            bad_oa[0..4].copy_from_slice(&44u32.to_le_bytes());
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, bad_oa.as_ptr().cast(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_INVALID_PARAMETER
            );
            bad_oa[0..4].copy_from_slice(&48u32.to_le_bytes());
            bad_oa[24..28].copy_from_slice(&0x80u32.to_le_bytes()); // unsupported OBJ_OPENIF
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, bad_oa.as_ptr().cast(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_INVALID_PARAMETER
            );

            // Context validation (NULL, non-AMD64 arch, missing CONTROL, out-of-range RSP).
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, null_mut(), teb_raw.as_ptr().cast(), 1),
                STATUS_ACCESS_VIOLATION
            );
            let mut bad_ctx = ctx;
            bad_ctx[CONTEXT_OFF_FLAGS..CONTEXT_OFF_FLAGS + 4]
                .copy_from_slice(&0x0001_0001u32.to_le_bytes()); // CONTEXT_I386
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, bad_ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_INVALID_PARAMETER
            );
            let mut bad_rsp = ctx;
            bad_rsp[CONTEXT_OFF_RSP..CONTEXT_OFF_RSP + 8]
                .copy_from_slice(&(stack_limit as u64).to_le_bytes());
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, bad_rsp.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_INVALID_PARAMETER
            );

            // INITIAL_TEB validation (NULL and inverted bounds).
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), null_mut(), 1),
                STATUS_ACCESS_VIOLATION
            );
            let bad_teb = [0u8; INITIAL_TEB_SIZE];
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), bad_teb.as_ptr().cast(), 1),
                STATUS_INVALID_PARAMETER
            );

            // Valid caller-stack + AMD64 CONTEXT launch is rejected honestly
            // without substituting a stack or mutating outputs.
            assert_eq!(
                NtCreateThread(h_out, 0x1fffff, null_mut(), CURRENT_PROCESS, cid_out, ctx.as_ptr().cast(), teb_raw.as_ptr().cast(), 1),
                STATUS_NOT_SUPPORTED
            );
            assert!(h_buf.iter().all(|&b| b == 0xcc));
            assert!(cid_buf.iter().all(|&b| b == 0xdd));

            RtlFreeUserStack(dealloc as *mut c_void);
        }
    }
}
