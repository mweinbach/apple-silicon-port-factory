// Adapted from Wine 12.0-rc2 dlls/msvcp90/exception.c.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Owning exception_ptr records. A guest may move an exception across
//! threads or rethrow it after the originating catch frame has gone away.
//! Each rethrow of a C++ object gets its own, separately destructible copy.

use super::{legacy, ExceptionPtr};
use crate::misc::vcruntime140;
use crate::ucrt::cxx;
use crate::unwind::{
    self, ExceptionRecord, CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, EXCEPTION_UNWINDING,
};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

// The public ABI remains two pointers. Keep both targets in a single
// allocation. Only the runtime creates these naturally aligned counters.
#[repr(C)]
struct Owner {
    references: AtomicU32,
    record: ExceptionRecord,
}

unsafe fn publish(dst: *mut ExceptionPtr, record: ExceptionRecord) {
    let control = Box::into_raw(Box::new(Owner {
        references: AtomicU32::new(1),
        record,
    }));
    dst.write_unaligned(ExceptionPtr {
        ctrl: ptr::addr_of_mut!((*control).references),
        ptr: ptr::addr_of_mut!((*control).record).cast(),
    });
}

pub(super) unsafe fn release(ctrl: *mut AtomicU32) {
    if ctrl.is_null() || (*ctrl).fetch_sub(1, Ordering::AcqRel) != 1 {
        return;
    }
    let mut owner = Box::from_raw(ctrl.cast::<Owner>());
    if owner.record.code == CXX_EXCEPTION {
        vcruntime140::destruct_exception_object(&mut owner.record);
    }
}

unsafe fn duplicate(record: &mut ExceptionRecord) -> Result<(), cxx::InvalidException> {
    if record.code == CXX_EXCEPTION {
        record.information[1] = cxx::copy_exception_object(record)? as u64;
    }
    Ok(())
}

// The inactive tail of ExceptionInformation can contain uninitialized
// stack bytes. Do not read that tail or retain links to stack records.
unsafe fn capture(
    record: *const ExceptionRecord,
) -> Result<ExceptionRecord, cxx::InvalidException> {
    // Guest records may be shorter than the full structure. Compute field
    // addresses as checked integers before considering any pointer valid.
    let start = record as usize;
    start
        .checked_add(std::mem::size_of::<ExceptionRecord>() - 1)
        .ok_or(cxx::InvalidException)?;
    let code = cxx::read_record::<u32>(start + std::mem::offset_of!(ExceptionRecord, code))?;
    let flags = cxx::read_record::<u32>(start + std::mem::offset_of!(ExceptionRecord, flags))?;
    let address = cxx::read_record::<u64>(start + std::mem::offset_of!(ExceptionRecord, address))?;
    let n =
        cxx::read_record::<u32>(start + std::mem::offset_of!(ExceptionRecord, number_parameters))?;
    if n > 15 {
        return Err(cxx::InvalidException);
    }
    let mut result = unwind::guest_exception_record(code, address, &[]);
    result.flags = flags;
    result.number_parameters = n;
    let first = start + std::mem::offset_of!(ExceptionRecord, information);
    for i in 0..n as usize {
        result.information[i] = cxx::read_record::<u64>(first + i * std::mem::size_of::<u64>())?;
    }
    duplicate(&mut result)?;
    Ok(result)
}

pub(super) unsafe fn current(dst: *mut ExceptionPtr) {
    if dst.is_null() {
        return;
    }
    let source = vcruntime140::__current_exception()
        .read_unaligned()
        .cast::<ExceptionRecord>();
    if !source.is_null() {
        if let Ok(record) = capture(source) {
            publish(dst, record);
            return;
        }
        log::warn!("__ExceptionPtrCurrentException: invalid exception metadata");
    }
    super::exception_ptr_create(dst);
}

pub(super) unsafe fn copy_exception(
    dst: *mut ExceptionPtr,
    object: *const c_void,
    info: *const c_void,
) {
    if dst.is_null() {
        return;
    }
    if object.is_null() || info.is_null() {
        super::exception_ptr_destroy(dst);
        return;
    }
    let base = cxx::native_throw_base(info.cast()).unwrap_or_else(|| {
        let mut image = ptr::null_mut();
        unwind::RtlPcToFileHeader(info, &mut image);
        image as usize
    });
    let mut record = unwind::guest_exception_record(
        CXX_EXCEPTION,
        0,
        &[0x1993_0520, object as u64, info as u64, base as u64],
    );
    record.flags = EXCEPTION_NONCONTINUABLE;
    // Copy before releasing dst: the source may itself be owned by dst.
    let copied = base != 0 && duplicate(&mut record).is_ok();
    super::exception_ptr_destroy(dst);
    if copied {
        publish(dst, record);
    } else {
        log::warn!("__ExceptionPtrCopyException: invalid C++ throw metadata");
    }
}

pub(in crate::misc) unsafe extern "win64" fn rethrow<const V: u32>(ep: *const ExceptionPtr) {
    if ep.is_null() {
        legacy::exceptions::throw_empty::<V>();
    }
    let source = ep.read_unaligned().ptr.cast::<ExceptionRecord>();
    if source.is_null() {
        legacy::exceptions::throw_empty::<V>();
    }
    let Ok(record) = capture(source) else {
        log::warn!("__ExceptionPtrRethrow: invalid exception metadata");
        legacy::exceptions::throw_empty::<V>();
    };
    if record.code == CXX_EXCEPTION {
        let [_, object, info, base, ..] = record.information;
        vcruntime140::throw_cxx_exception_with_base(
            object as *mut c_void,
            info as *const u8,
            base as usize,
        );
    } else {
        unwind::raise_exception_raw(
            record.code as u64,
            (record.flags & !EXCEPTION_UNWINDING) as u64,
            record.number_parameters as u64,
            record.information.as_ptr() as u64,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::{
        exception_ptr_assign, exception_ptr_copy, exception_ptr_destroy, exception_ptr_to_bool,
    };

    #[test]
    fn capture_detaches_active_information_and_shares_only_the_owned_record() {
        let mut source = unwind::guest_exception_record(0xe005_0123, 0x1234, &[0x57, u64::MAX]);
        source.record = &raw mut source;
        source.flags = EXCEPTION_NONCONTINUABLE | EXCEPTION_UNWINDING;
        source.information[2..].fill(0xdead_beef);
        let mut record_bytes = [0x6eu8; std::mem::size_of::<ExceptionRecord>() + 2];
        let mut handles = [0xa3u8; 34];
        unsafe {
            let input = record_bytes.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            input.write_unaligned(source);
            let detached = capture(input).unwrap();
            assert_eq!(detached.address as usize, 0x1234);
            assert!(detached.record.is_null());
            assert_eq!(detached.code, 0xe005_0123);
            assert_eq!(detached.number_parameters, 2);
            assert_eq!(
                detached.flags,
                EXCEPTION_NONCONTINUABLE | EXCEPTION_UNWINDING
            );
            assert_eq!(detached.information[..2], [0x57, u64::MAX]);
            assert_eq!(detached.information[2..], [0u64; 13]);
            let first = handles.as_mut_ptr().add(1).cast::<ExceptionPtr>();
            let second = first.add(1);
            publish(first, detached);
            record_bytes.fill(0);
            exception_ptr_copy(second, first);
            exception_ptr_assign(first, first);
            exception_ptr_assign(second, first);
            let control = second.read_unaligned().ctrl;
            assert_eq!((*control).load(Ordering::Relaxed), 2);
            exception_ptr_destroy(first);
            assert_eq!((*control).load(Ordering::Relaxed), 1);
            assert_eq!(exception_ptr_to_bool(first), 0);
            let stored = second.read_unaligned().ptr.cast::<ExceptionRecord>();
            assert_eq!((*stored).information[1], u64::MAX);
            exception_ptr_destroy(second);
            assert_eq!(exception_ptr_to_bool(second), 0);
            assert_eq!([handles[0], handles[33]], [0xa3; 2]);
        }
    }

    #[test]
    fn malformed_records_fail_before_publication() {
        let mut record = unwind::guest_exception_record(0xe004_0110, 0, &[]);
        record.number_parameters = 16;
        unsafe {
            assert!(capture(&record).is_err());
            assert!(capture(ptr::null()).is_err());
            assert!(capture((usize::MAX - 4) as *const ExceptionRecord).is_err());
            record.code = CXX_EXCEPTION;
            record.number_parameters = 0;
            assert!(capture(&record).is_err());
        }
    }
}
