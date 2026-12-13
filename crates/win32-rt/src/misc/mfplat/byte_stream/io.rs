//! Queued IMFByteStream transfers and MFBeginCreateFile. Adapted from Wine
//! 12.0-rc2 dlls/mfplat/main.c (Copyright 2014 Austin English,
//! LGPL-2.1-or-later). Operation state belongs to the originating async
//! result, so abandoning a result also releases any unopened file handle.

use super::super::{
    async_work::{async_extension, create_async_result, invoke_callback, put_work_item},
    IID_IMFAsyncCallback, MFASYNC_CALLBACK_QUEUE_IO, MF_E_INVALIDREQUEST,
};
use super::{check, file, ByteStream, MF_E_OPERATION_CANCELLED};
use crate::com::{
    com_add_ref, com_call_slot, com_release, qi_helper, register_vtable, ComObj, ComPtr, Guid,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const MF_E_UNEXPECTED: HRESULT = 0xc00d_36bbu32 as HRESULT;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Open,
    Transfer { stream: usize, write: bool },
}

enum Payload {
    File(ComPtr),
    Count(u32),
}

enum Phase {
    Queued,
    Running,
    Ready(Result<Payload, HRESULT>),
    Cancelled,
    Consumed,
}

struct Operation {
    kind: Kind,
    phase: Mutex<Phase>,
}

unsafe fn operation<'a>(result: *mut c_void) -> Option<&'a Operation> {
    async_extension(result)?.get()?.downcast_ref()
}

enum Request {
    Open {
        access: u32,
        mode: u32,
        flags: u32,
        name: String,
    },
    Transfer {
        data: usize,
        size: u32,
        epoch: u64,
    },
}

struct Task {
    result: ComPtr,
    request: Request,
}

impl Task {
    unsafe fn run(&self, kind: Kind) -> Result<Payload, HRESULT> {
        match (&self.request, kind) {
            (
                Request::Open {
                    access,
                    mode,
                    flags,
                    name,
                },
                Kind::Open,
            ) => {
                let mut out = null_mut();
                check(file::open(*access, *mode, *flags, name, false, &mut out))?;
                ComPtr::from_raw(out).map(Payload::File).ok_or(E_FAIL)
            }
            (Request::Transfer { data, size, epoch }, Kind::Transfer { stream, write }) => {
                // The result owns an AddRef on stream. The caller keeps data
                // valid until its completion callback, as required by BeginRead/Write.
                ByteStream::from_stream(stream as *mut c_void)?
                    .transfer(Some(*epoch), write, *data as *mut u8, *size)
                    .map(Payload::Count)
            }
            _ => Err(E_INVALIDARG),
        }
    }
}

unsafe extern "win64" fn task_qi(
    this: *mut ComObj<Task>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn task_parameters(
    _this: *mut ComObj<Task>,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    // The caller specifies the I/O queue explicitly.
    E_NOTIMPL
}

unsafe extern "win64" fn task_invoke(this: *mut ComObj<Task>, _work: *mut c_void) -> HRESULT {
    let task = &(*this).inner;
    let result = task.result.as_ptr();
    let Some(op) = operation(result) else {
        return E_INVALIDARG;
    };
    let cancelled = {
        let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
        match *phase {
            Phase::Queued => {
                *phase = Phase::Running;
                false
            }
            Phase::Cancelled => true,
            _ => return MF_E_INVALIDREQUEST,
        }
    };
    let output = if cancelled {
        Err(MF_E_OPERATION_CANCELLED)
    } else {
        task.run(op.kind)
    };
    let status = output.as_ref().err().copied().unwrap_or(S_OK);
    // Publish status before making the result available to End*. No lock
    // spans file I/O, IStream methods or a guest callback.
    let hr = com_call_slot(result, 5, status as u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    *op.phase.lock().unwrap_or_else(|e| e.into_inner()) = Phase::Ready(output);
    invoke_callback(result)
}

fn task_vtable() -> &'static [usize; 5] {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    TABLE.get_or_init(|| {
        register_vtable([
            task_qi as *const () as usize,
            com_add_ref::<Task> as *const () as usize,
            com_release::<Task> as *const () as usize,
            task_parameters as *const () as usize,
            task_invoke as *const () as usize,
        ])
    })
}

unsafe fn queue(
    queue_id: u32,
    kind: Kind,
    request: Request,
    callback: *mut c_void,
    state: *mut c_void,
    cookie: *mut *mut c_void,
) -> HRESULT {
    if callback.is_null() {
        return E_INVALIDARG;
    }
    let owner = match kind {
        Kind::Open => null_mut(),
        Kind::Transfer { stream, .. } => stream as *mut c_void,
    };
    let mut result = null_mut();
    let hr = create_async_result(owner, callback, state, &mut result);
    if hr < 0 {
        return hr;
    }
    let Some(result) = ComPtr::from_raw(result) else {
        return E_FAIL;
    };
    let Some(extension) = async_extension(result.as_ptr()) else {
        return E_FAIL;
    };
    if extension
        .set(Box::new(Operation {
            kind,
            phase: Mutex::new(Phase::Queued),
        }))
        .is_err()
    {
        return E_FAIL;
    }
    // A work queue may invoke the completion callback before put_work_item
    // returns. Publish the independent cancellation reference beforehand.
    let published = (!cookie.is_null()).then(|| result.clone().into_raw());
    if let Some(cancel) = published {
        cookie.write_unaligned(cancel);
    }
    let task = ComObj::new(task_vtable().as_ptr(), Task { result, request });
    let hr = put_work_item(queue_id, task.cast(), null_mut());
    ComObj::release(task);
    if hr < 0 {
        if let Some(cancel) = published {
            cookie.write_unaligned(null_mut());
            drop(ComPtr::from_raw(cancel));
        }
    }
    hr
}

unsafe fn take(result: *mut c_void, expected: Kind, invalid: HRESULT) -> Result<Payload, HRESULT> {
    let op = operation(result)
        .filter(|op| op.kind == expected)
        .ok_or(invalid)?;
    let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*phase, Phase::Ready(_)) {
        return Err(invalid);
    }
    match std::mem::replace(&mut *phase, Phase::Consumed) {
        Phase::Ready(output) => output,
        _ => Err(invalid),
    }
}

pub unsafe extern "win64" fn MFBeginCreateFile(
    access: u32,
    mode: u32,
    flags: u32,
    path: *const u16,
    callback: *mut c_void,
    state: *mut c_void,
    cookie: *mut *mut c_void,
) -> HRESULT {
    if !cookie.is_null() {
        cookie.write_unaligned(null_mut());
    }
    let name = match super::file::snapshot_name(path) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    queue(
        MFASYNC_CALLBACK_QUEUE_IO,
        Kind::Open,
        Request::Open {
            access,
            mode,
            flags,
            name,
        },
        callback,
        state,
        cookie,
    )
}

pub unsafe extern "win64" fn MFEndCreateFile(
    result: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    match take(result, Kind::Open, MF_E_UNEXPECTED) {
        Ok(Payload::File(stream)) => {
            out.write_unaligned(stream.into_raw());
            S_OK
        }
        Ok(_) => MF_E_UNEXPECTED,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MFCancelCreateFile(cookie: *mut c_void) -> HRESULT {
    let Some(op) = operation(cookie).filter(|op| op.kind == Kind::Open) else {
        return MF_E_UNEXPECTED;
    };
    let discarded = {
        let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
        match *phase {
            Phase::Queued => {
                *phase = Phase::Cancelled;
                return S_OK;
            }
            // A running file open may already have changed the target. Never
            // report that the operation was cancelled once it is underway.
            Phase::Running | Phase::Cancelled | Phase::Consumed => return MF_E_UNEXPECTED,
            Phase::Ready(_) => std::mem::replace(&mut *phase, Phase::Consumed),
        }
    };
    match discarded {
        Phase::Ready(Ok(_)) => S_OK,
        Phase::Ready(Err(hr)) => hr,
        _ => MF_E_UNEXPECTED,
    }
}

unsafe fn begin(
    this: *mut c_void,
    data: *mut u8,
    size: u32,
    write: bool,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    if callback.is_null() || (data.is_null() && size != 0) {
        return E_INVALIDARG;
    }
    let Ok(obj) = ByteStream::from_stream(this) else {
        return E_INVALIDARG;
    };
    let epoch = {
        let cursor = obj.cursor();
        if cursor.source.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        cursor.epoch
    };
    let queue_id = match obj.io_queue.id() {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    queue(
        queue_id,
        Kind::Transfer {
            stream: this as usize,
            write,
        },
        Request::Transfer {
            data: data as usize,
            size,
            epoch,
        },
        callback,
        state,
        null_mut(),
    )
}

unsafe fn end(this: *mut c_void, result: *mut c_void, write: bool, count: *mut u32) -> HRESULT {
    if count.is_null() {
        return E_INVALIDARG;
    }
    match take(
        result,
        Kind::Transfer {
            stream: this as usize,
            write,
        },
        E_INVALIDARG,
    ) {
        Ok(Payload::Count(done)) => {
            count.write_unaligned(done);
            S_OK
        }
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn begin_read(
    this: *mut c_void,
    data: *mut u8,
    size: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    begin(this, data, size, false, callback, state)
}

pub(super) unsafe extern "win64" fn end_read(
    this: *mut c_void,
    result: *mut c_void,
    count: *mut u32,
) -> HRESULT {
    end(this, result, false, count)
}

pub(super) unsafe extern "win64" fn begin_write(
    this: *mut c_void,
    data: *const u8,
    size: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    begin(this, data.cast_mut(), size, true, callback, state)
}

pub(super) unsafe extern "win64" fn end_write(
    this: *mut c_void,
    result: *mut c_void,
    count: *mut u32,
) -> HRESULT {
    end(this, result, true, count)
}
