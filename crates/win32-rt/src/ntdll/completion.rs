//! Win64 completion ports using the same queues as kernel32. ABI,
//! reserve type checks and Ex result counts adapted from Wine 12.0-rc2
//! dlls/ntdll/unix/{sync,server}.c, server/completion.c and tests/file.c.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999 Alexandre Julliard,
//! 1999-2000 Juergen Schmied, 2003 Eric Pouech and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    checked_wait_timeout,
    registry::{writable, write},
    sync_objects::{find_named, Attributes, OBJ_CASE_INSENSITIVE},
    OBJ_INHERIT, OBJ_OPENIF, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS, STATUS_TIMEOUT,
};
use crate::{
    handles::{self, KObject},
    kernel32::file::{IoCompletionPort, IocpDequeue, IocpPacket},
    thread,
    types::{HANDLE, NTSTATUS},
};
use std::{
    any::Any,
    ffi::c_void,
    sync::{Arc, Mutex},
};

struct Grant {
    port: Arc<dyn KObject>,
    rights: u32,
}
pub(super) fn granted_access(obj: &dyn KObject) -> Option<u32> {
    obj.as_any().downcast_ref::<Grant>().map(|value| value.rights)
}

impl KObject for Grant {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "IoCompletionPort"
    }
    fn on_handle_open(&self) {
        self.port.on_handle_open();
    }
    fn on_handle_close(&self) {
        self.port.on_handle_close();
    }
    fn has_open_handles(&self) -> bool {
        self.port.has_open_handles()
    }
}

pub(super) fn port(obj: &dyn KObject, right: u32) -> Result<&IoCompletionPort, NTSTATUS> {
    let inner = if let Some(grant) = obj.as_any().downcast_ref::<Grant>() {
        if grant.rights & right != right {
            return Err(STATUS_ACCESS_DENIED);
        }
        &*grant.port
    } else {
        obj
    };
    inner
        .as_any()
        .downcast_ref::<IoCompletionPort>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)
}

pub(super) fn name(obj: &dyn KObject) -> Option<String> {
    port(obj, 0)
        .ok()?
        .name
        .as_ref()
        .map(|name| format!(r"\BaseNamedObjects\{name}"))
}

fn object(handle: HANDLE) -> Result<Arc<dyn KObject>, NTSTATUS> {
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    handles::get(handle).ok_or(STATUS_INVALID_HANDLE)
}

fn flags(attrs: &Attributes) -> u32 {
    if attrs.flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

unsafe fn publish(output: *mut HANDLE, handle: HANDLE, status: NTSTATUS) -> NTSTATUS {
    if let Err(e) = write(output.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return e;
    }
    status
}

unsafe fn connect(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    create: bool,
) -> NTSTATUS {
    if let Err(e) = writable(output.cast(), 8) {
        return e;
    }
    if !create && attributes.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if access & 0x1000000 != 0 {
        return STATUS_PRIVILEGE_NOT_HELD;
    }
    let attr = match Attributes::parse_for(attributes, create) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let flags = flags(&attr);
    let mut rights = access & 3;
    if access & 0x1200_0000 != 0 {
        rights = 3;
    }
    if access & 0x8000_0000 != 0 {
        rights |= 1;
    }
    if access & 0x4000_0000 != 0 {
        rights |= 2;
    }
    let install = |port: Arc<dyn KObject>| {
        let object: Arc<dyn KObject> = if rights == 3 {
            port
        } else {
            Arc::new(Grant { port, rights })
        };
        handles::insert_with_flags(object, flags)
    };
    let Some(name) = attr.name else {
        if !create {
            return 0xc000_003bu32 as i32;
        }
        return publish(
            output,
            install(Arc::new(IoCompletionPort::named(None))),
            STATUS_SUCCESS,
        );
    };
    let mut names = thread::defer_lock(handles::named_objects());
    let (handle, status) =
        if let Some(existing) = find_named(&names, &name, attr.flags & OBJ_CASE_INSENSITIVE != 0) {
            if !existing.as_any().is::<IoCompletionPort>() {
                return STATUS_OBJECT_TYPE_MISMATCH;
            }
            if create && attr.flags & OBJ_OPENIF == 0 {
                return STATUS_OBJECT_NAME_COLLISION;
            }
            (
                install(existing.clone()),
                if create {
                    STATUS_OBJECT_NAME_EXISTS
                } else {
                    STATUS_SUCCESS
                },
            )
        } else {
            if !create {
                return STATUS_OBJECT_NAME_NOT_FOUND;
            }
            let port = Arc::new(IoCompletionPort::named(Some(name.clone())));
            let handle = install(port.clone());
            names.insert(name, port);
            (handle, STATUS_SUCCESS)
        };
    drop(names);
    publish(output, handle, status)
}

pub unsafe extern "win64" fn NtCreateIoCompletion(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    _concurrency: u32,
) -> NTSTATUS {
    // Concurrency is a scheduler hint. The existing kernel32 port uses
    // guest wait events and does not constrain host worker scheduling.
    connect(output, access, attributes, true)
}
pub unsafe extern "win64" fn NtOpenIoCompletion(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, false)
}

// The allocation belongs to the reserve until the final close. Reserve
// users share one staging cell. Queue growth still uses its ordinary
// allocator, as with the reference server's add_completion path.
struct Reserve {
    kind: u32,
    packet: Mutex<[usize; 4]>,
}
impl KObject for Reserve {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn type_name(&self) -> &'static str {
        if self.kind == 0 {
            "UserApcReserve"
        } else {
            "IoCompletionReserve"
        }
    }
}

pub unsafe extern "win64" fn NtAllocateReserveObject(
    output: *mut HANDLE,
    attributes: *const c_void,
    kind: u32,
) -> NTSTATUS {
    if let Err(e) = writable(output.cast(), 8) {
        return e;
    }
    if kind > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    let attr = match Attributes::parse(attributes) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if attr.name.is_some() {
        return STATUS_NOT_SUPPORTED;
    }
    let handle = handles::insert_with_flags(
        Arc::new(Reserve {
            kind,
            packet: Mutex::new([0; 4]),
        }),
        flags(&attr),
    );
    publish(output, handle, STATUS_SUCCESS)
}

pub(super) fn stage(handle: HANDLE, kind: u32, packet: [usize; 4]) -> Result<[usize; 4], NTSTATUS> {
    let object = object(handle)?;
    let reserve = object
        .as_any()
        .downcast_ref::<Reserve>()
        .filter(|r| r.kind == kind)
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    let mut slot = thread::defer_lock(&reserve.packet);
    *slot = packet;
    Ok(*slot)
}

fn post(
    handle: HANDLE,
    reserve: Option<HANDLE>,
    key: usize,
    value: usize,
    status: NTSTATUS,
    bytes: usize,
) -> NTSTATUS {
    let obj = match object(handle) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let port = match port(&*obj, 2) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let data = [key, value, status as u32 as usize, bytes];
    let [key, overlapped, internal_status, bytes] = if let Some(reserve) = reserve {
        match stage(reserve, 1, data) {
            Ok(v) => v,
            Err(e) => return e,
        }
    } else {
        data
    };
    port.post_native(IocpPacket {
        bytes,
        key,
        overlapped,
        internal_status,
    });
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtSetIoCompletion(
    handle: HANDLE,
    key: usize,
    value: usize,
    status: NTSTATUS,
    bytes: usize,
) -> NTSTATUS {
    post(handle, None, key, value, status, bytes)
}
pub unsafe extern "win64" fn NtSetIoCompletionEx(
    handle: HANDLE,
    reserve: HANDLE,
    key: usize,
    value: usize,
    status: NTSTATUS,
    bytes: usize,
) -> NTSTATUS {
    if reserve.is_null() {
        return STATUS_INVALID_HANDLE;
    }
    post(handle, Some(reserve), key, value, status, bytes)
}

pub unsafe extern "win64" fn NtRemoveIoCompletionEx(
    handle: HANDLE,
    info: *mut c_void,
    count: u32,
    written: *mut u32,
    timeout: *const i64,
    alertable: u8,
) -> NTSTATUS {
    if count == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let delay = match checked_wait_timeout(timeout) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let out = info.cast::<u8>();
    if writable(written.cast(), 4).is_err() || writable(out, count as usize * 32).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Wine 12.0-rc2 and Windows report one in the count on an empty
    // dequeue (including timeout). The output record remains untouched.
    let mut completed = 1u32;
    let status = match object(handle).and_then(|obj| {
        let port = port(&*obj, 2)?;
        Ok(port.dequeue_up_to_duration(count as usize, delay, alertable != 0))
    }) {
        Err(e) => e,
        Ok(IocpDequeue::Timeout) => STATUS_TIMEOUT,
        Ok(IocpDequeue::IoCompletion) => super::alerts::interruption(),
        Ok(IocpDequeue::Packets(packets)) => {
            completed = packets.len() as u32;
            for (index, pkt) in packets.iter().enumerate() {
                let mut entry = [0u8; 32];
                entry[..8].copy_from_slice(&pkt.key.to_le_bytes());
                entry[8..16].copy_from_slice(&pkt.overlapped.to_le_bytes());
                entry[16..24].copy_from_slice(&pkt.internal_status.to_le_bytes());
                entry[24..].copy_from_slice(&pkt.bytes.to_le_bytes());
                if let Err(e) = write(out.add(index * 32), &entry) {
                    return e;
                }
            }
            STATUS_SUCCESS
        }
    };
    write(written.cast(), &completed.to_le_bytes()).map_or_else(|e| e, |_| status)
}

#[cfg(test)]
mod tests {
    use super::super::{NtQueryIoCompletion, NtRemoveIoCompletion, UNICODE_STRING};
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn completion_packets_preserve_native_widths_and_order() {
        unsafe {
            let (mut port, mut reserve, mut apc) = (null_mut(), null_mut(), null_mut());
            assert_eq!(NtCreateIoCompletion(&mut port, 0x1f0003, null(), 0), 0);
            assert_eq!(
                NtAllocateReserveObject(&mut reserve, null(), 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(NtAllocateReserveObject(&mut reserve, null(), 1), 0);
            assert_eq!(NtAllocateReserveObject(&mut apc, null(), 0), 0);
            let count = 0x1234_5678_9876_5432usize;
            assert_eq!(
                NtSetIoCompletionEx(port, apc, 2, 3, 0, count),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtSetIoCompletionEx(port, reserve, 2, 3, STATUS_ACCESS_DENIED, count),
                0
            );
            assert_eq!(NtSetIoCompletion(port, count, 5, 1, 6), 0);
            let mut data = [0xaau8; 66];
            let out = data.as_mut_ptr().add(1);
            let mut written = 37u32;
            assert_eq!(
                NtRemoveIoCompletionEx(port, out.cast(), 0, &mut written, &0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(written, 37);
            assert_eq!(
                NtRemoveIoCompletionEx(port, out.cast(), 2, &mut written, &0, 0),
                0
            );
            assert_eq!(written, 2);
            assert_eq!(
                out.cast::<[usize; 8]>().read_unaligned(),
                [
                    2,
                    3,
                    STATUS_ACCESS_DENIED as u32 as usize,
                    count,
                    count,
                    5,
                    1,
                    6
                ]
            );
            assert_eq!((data[0], data[65]), (0xaa, 0xaa));
            let before = data;
            assert_eq!(
                NtRemoveIoCompletionEx(port, out.cast(), 2, &mut written, &0, 0),
                STATUS_TIMEOUT
            );
            assert_eq!(written, 1);
            assert_eq!(data, before);
            assert_eq!(NtSetIoCompletion(port, 1, 4, 1, count), 0);
            assert_eq!(
                NtRemoveIoCompletion(port, null_mut(), null_mut(), out, &0),
                0
            );
            assert_eq!(out.add(8).cast::<usize>().read_unaligned(), count);
            for h in [apc, reserve, port] {
                assert!(handles::close(h));
            }
        }
    }

    #[test]
    fn named_completion_access_and_final_close() {
        unsafe {
            let mut name: Vec<_> = r"\BaseNamedObjects\NT-CompletionFixture"
                .encode_utf16()
                .collect();
            let len = (name.len() * 2) as u16;
            let text = UNICODE_STRING {
                len,
                max: len,
                buf: name.as_mut_ptr(),
            };
            let raw = [48usize, 0, &text as *const _ as usize, 0, 0, 0];
            let attrs = raw.as_ptr().cast();
            let (mut port, mut query) = (null_mut(), null_mut());
            assert_eq!(NtCreateIoCompletion(&mut port, 3, attrs, 1), 0);
            assert_eq!(NtOpenIoCompletion(&mut query, 1, attrs), 0);
            assert_eq!(NtSetIoCompletion(query, 1, 1, 0, 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtSetIoCompletion(port, 1, 1, 0, 1), 0);
            assert!(handles::close(port));
            let mut depth = 0;
            assert_eq!(NtQueryIoCompletion(query, 0, &mut depth, 4, null_mut()), 0);
            assert_eq!(depth, 1);
            assert!(handles::close(query));
            assert_eq!(
                NtOpenIoCompletion(&mut query, 1, attrs),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
        }
    }
}
