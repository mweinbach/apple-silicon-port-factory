//! Guest WMI event-only classes and legacy trace callbacks.
//! Win64 ABI per Wine 12.0-rc2 include/{wmium,wmistr}.h and
//! dlls/advapi32/wmi.c (Copyright 2016 Austin English), and evntrace.h.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{state, Guid, Record, State, MAX_PROVIDERS, NO_RESOURCES};
use crate::advapi32::{guest_io as io, trustee};
use crate::kernel32::threadpool::{submit, valid_callback};
use crate::types::{err::*, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const GUID_MISSING: u32 = 4200;
const INSTANCE_MISSING: u32 = 4201;
const GUID_DISCONNECTED: u32 = 4207;
const WMI_READ_ONLY: u32 = 4213;
const WMI_QUERY: u32 = 1;
const WMI_SET: u32 = 2;
const WMI_READ_DESCRIPTION: u32 = 8;
const WMI_EXECUTE: u32 = 16;
const NOTIFICATION_CALLBACK_DIRECT: u32 = 4;
const NOTIFICATION_CHECK_ACCESS: u32 = 8;
const NOTIFICATION_TRACE_FLAG: u32 = 0x10000;

#[derive(Default)]
pub(super) struct Events {
    sequence: u32,
    class_callbacks: BTreeMap<Guid, usize>,
    blocks: BTreeMap<u64, (Guid, u32)>,
    direct: BTreeMap<(Guid, usize, usize), u64>,
}

impl Events {
    pub(super) fn class_callback(&self, id: Guid) -> Option<usize> {
        self.class_callbacks.get(&id).copied()
    }

    pub(super) fn close_readers(&mut self) {
        self.class_callbacks.clear();
    }
}

impl State {
    fn event_guids(&self) -> BTreeSet<Guid> {
        let mut ids = self.registered(false);
        for provider in self.classic.values() {
            ids.extend(provider.classes.values().copied());
        }
        ids
    }

    fn event_class_registered(&self, id: Guid) -> bool {
        self.providers.values().any(|p| p.id == id)
            || self
                .classic
                .values()
                .any(|p| p.id == id || p.classes.values().any(|class| *class == id))
    }
}

pub unsafe extern "win64" fn CreateTraceInstanceId(registration: HANDLE, info: *mut u8) -> u32 {
    io::status((|| {
        io::check(info as usize, 12, true)?;
        let key = registration as u64;
        let mut t = state();
        if !t.classic.values().any(|p| p.classes.contains_key(&key)) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut bytes = [0u8; 12];
        let sequence = t.wmi.sequence.wrapping_add(1).max(1);
        bytes[..8].copy_from_slice(&key.to_le_bytes());
        bytes[8..].copy_from_slice(&sequence.to_le_bytes());
        io::write(info, &bytes)?;
        t.wmi.sequence = sequence;
        Ok(())
    })())
}

pub unsafe extern "win64" fn SetTraceCallback(guid: *const u8, callback: usize) -> u32 {
    io::status((|| {
        let id = io::read::<16>(guid)?;
        if !valid_callback(callback) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut t = state();
        if t.wmi.class_callbacks.len() >= MAX_PROVIDERS && !t.wmi.class_callbacks.contains_key(&id)
        {
            return Err(NO_RESOURCES);
        }
        t.wmi.class_callbacks.insert(id, callback);
        Ok(())
    })())
}

pub unsafe extern "win64" fn RemoveTraceCallback(guid: *const u8) -> u32 {
    io::status(io::read::<16>(guid).and_then(|id| {
        state()
            .wmi
            .class_callbacks
            .remove(&id)
            .map(drop)
            .ok_or(GUID_MISSING)
    }))
}

pub unsafe extern "win64" fn WmiEnumerateGuids(list: *mut u8, count: *mut u32) -> u32 {
    io::status((|| {
        let capacity = u32::from_le_bytes(io::read(count.cast())?) as usize;
        let ids = state().event_guids();
        let needed = ids.len();
        io::output(count)?;
        if capacity < needed || (needed != 0 && list.is_null()) {
            io::write(count.cast(), &(needed as u32).to_le_bytes())?;
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        if needed != 0 {
            if !trustee::valid_outputs(&[(list as usize, needed * 16), (count as usize, 4)]) {
                return Err(ERROR_NOACCESS);
            }
            let bytes = ids.into_iter().flatten().collect::<Vec<_>>();
            io::write(list, &bytes)?;
        }
        io::write(count.cast(), &(needed as u32).to_le_bytes())
    })())
}

pub unsafe extern "win64" fn WmiOpenBlock(guid: *const u8, access: u32, out: *mut HANDLE) -> u32 {
    io::status((|| {
        io::output(out)?;
        let id = io::read::<16>(guid)?;
        let mut t = state();
        if !t.event_class_registered(id) {
            return Err(GUID_MISSING);
        }
        if access & !(0x20000 | 0x1f) != 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if t.wmi.blocks.len() >= 4096 {
            return Err(NO_RESOURCES);
        }
        let handle = t.handle();
        io::write(out.cast(), &handle.to_le_bytes())?;
        t.wmi.blocks.insert(handle, (id, access));
        Ok(())
    })())
}

pub unsafe extern "win64" fn WmiCloseBlock(handle: HANDLE) -> u32 {
    io::status(
        state()
            .wmi
            .blocks
            .remove(&(handle as u64))
            .map(drop)
            .ok_or(ERROR_INVALID_HANDLE),
    )
}

fn event_block(handle: HANDLE, access: u32) -> Result<(), u32> {
    let t = state();
    let &(id, grant) = t
        .wmi
        .blocks
        .get(&(handle as u64))
        .ok_or(ERROR_INVALID_HANDLE)?;
    if access != 0 && grant & access == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    if !t.event_class_registered(id) {
        return Err(GUID_DISCONNECTED);
    }
    Ok(())
}

pub unsafe extern "win64" fn WmiQueryGuidInformation(handle: HANDLE, info: *mut u8) -> u32 {
    io::status((|| {
        event_block(handle, WMI_QUERY | WMI_READ_DESCRIPTION)?;
        // WMIGUIDINFORMATION.Size, IsExpensive, IsEventOnly. Preserve padding.
        io::write(info, &[8, 0, 0, 0, 0, 1])
    })())
}

unsafe fn mof(handle: HANDLE, count: *mut u32, info: *mut *mut u8) -> u32 {
    if !handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if count.is_null() || info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !trustee::valid_outputs(&[(count as usize, 4), (info as usize, 8)]) {
        return ERROR_NOACCESS;
    }
    // RegisterTraceGuids rejects MOF installation, so the local catalog
    // has no MOF resources or buffers to publish.
    count.write_unaligned(0);
    info.write_unaligned(std::ptr::null_mut());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WmiMofEnumerateResourcesA(
    handle: HANDLE,
    count: *mut u32,
    info: *mut *mut u8,
) -> u32 {
    mof(handle, count, info)
}
pub unsafe extern "win64" fn WmiMofEnumerateResourcesW(
    handle: HANDLE,
    count: *mut u32,
    info: *mut *mut u8,
) -> u32 {
    mof(handle, count, info)
}
pub unsafe extern "win64" fn WmiFreeBuffer(buffer: *mut u8) {
    if !buffer.is_null() {
        // WmiMofEnumerateResources is the only producer and returns no
        // memory. Never pass foreign guest addresses to the host allocator.
        log::warn!("WmiFreeBuffer: pointer was not returned by the guest WMI allocator");
    }
}

unsafe fn registration(
    guid: *const u8,
    enable: u8,
    callback: usize,
    context: usize,
    flags: u32,
) -> Result<(), u32> {
    let id = io::read::<16>(guid)?;
    if flags & !(NOTIFICATION_CALLBACK_DIRECT | NOTIFICATION_CHECK_ACCESS | NOTIFICATION_TRACE_FLAG)
        != 0
    {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & NOTIFICATION_CHECK_ACCESS != 0 {
        if flags & NOTIFICATION_CALLBACK_DIRECT != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        return if state().event_class_registered(id) {
            Ok(())
        } else {
            Err(GUID_MISSING)
        };
    }
    if flags & NOTIFICATION_CALLBACK_DIRECT == 0 {
        log::warn!(
            "WmiNotificationRegistration: missing delivery or access-check mode in flags {flags:#x}"
        );
        return Err(ERROR_INVALID_FLAGS);
    }
    if callback == 0 || (enable != 0 && !valid_callback(callback)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut t = state();
    let key = (id, callback, context);
    if enable == 0 {
        return t.wmi.direct.remove(&key).map(drop).ok_or(4212); // ERROR_WMI_ALREADY_DISABLED
    }
    if !t.event_class_registered(id) {
        return Err(GUID_MISSING);
    }
    if t.wmi.direct.contains_key(&key) {
        return Err(4206);
    } // ERROR_WMI_ALREADY_ENABLED
    if t.wmi.direct.len() >= MAX_PROVIDERS {
        return Err(NO_RESOURCES);
    }
    let generation = t.handle();
    t.wmi.direct.insert(key, generation);
    Ok(())
}

pub unsafe extern "win64" fn WmiNotificationRegistrationA(
    guid: *const u8,
    enable: u8,
    callback: usize,
    context: usize,
    flags: u32,
) -> u32 {
    io::status(registration(guid, enable, callback, context, flags))
}
pub unsafe extern "win64" fn WmiNotificationRegistrationW(
    guid: *const u8,
    enable: u8,
    callback: usize,
    context: usize,
    flags: u32,
) -> u32 {
    io::status(registration(guid, enable, callback, context, flags))
}

impl Events {
    pub(super) fn event(&self, record: &Arc<Record>) {
        if self.direct.is_empty() {
            return;
        }
        let id = record.id;
        let targets: Vec<_> = self
            .direct
            .range((id, 0, 0)..=(id, usize::MAX, usize::MAX))
            .map(|(&key, &generation)| (key, generation))
            .collect();
        if targets.is_empty() {
            return;
        }
        let record = Arc::clone(record);
        submit(Box::new(move || {
            for (key, generation) in targets {
                let (_, callback, context) = key;
                if state().wmi.direct.get(&key) != Some(&generation) || !valid_callback(callback) {
                    continue;
                }
                // WNODE_HEADER with event data for a successfully queued
                // guest trace. Dispatch with a fresh copy outside ETW locks.
                let size = 48 + record.data.len();
                let mut bytes = vec![0u8; size];
                bytes[..4].copy_from_slice(&(size as u32).to_le_bytes());
                bytes[16..24].copy_from_slice(&record.time.to_le_bytes());
                bytes[24..40].copy_from_slice(&id);
                bytes[44..48].copy_from_slice(&0x20008u32.to_le_bytes());
                bytes[48..].copy_from_slice(&record.data);
                unsafe {
                    crate::call_guest8(
                        callback,
                        bytes.as_mut_ptr() as u64,
                        context as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                }
            }
        }));
    }
}

unsafe fn device_name(
    out: *mut u8,
    chars: u32,
    devinst: *const u8,
    index: u32,
    wide: bool,
) -> Result<u32, u32> {
    let id = io::name(devinst, wide, 32768)?;
    if id.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // A static PDO instance uses its device instance path and the
    // zero-based instance suffix. Expose the required character capacity.
    let text = format!("{id}_{index}");
    let units = crate::strings::to_wide_z(&text);
    let (bytes, needed) = if wide {
        let bytes = units
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect::<Vec<_>>();
        (bytes, units.len() as u32)
    } else {
        let (bytes, _) = crate::kernel32::string::wide_to_mb(0, 0, &units, None)?;
        let needed = bytes.len() as u32;
        (bytes, needed)
    };
    if !out.is_null() && chars >= needed {
        io::write(out, &bytes)?;
    }
    Ok(needed)
}

unsafe fn file_instance(handle: HANDLE, file: HANDLE, count: *mut u32) -> Result<(), u32> {
    event_block(handle, WMI_QUERY)?;
    if crate::handles::get(file).is_none() {
        return Err(ERROR_INVALID_HANDLE);
    }
    io::output(count)?;
    // Event-only classes are not bound to a device object.
    Err(INSTANCE_MISSING)
}

unsafe fn query(
    handle: HANDLE,
    name: Option<(*const u8, bool)>,
    size: *mut u32,
    buf: *mut u8,
) -> Result<(), u32> {
    event_block(handle, WMI_QUERY)?;
    if let Some((s, wide)) = name {
        if io::name(s, wide, 32768)?.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    io::output(size)?;
    let cap = u32::from_le_bytes(io::read(size.cast())?);
    if cap != 0 && buf.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // No driver data is synthesized for an event-only registration.
    Err(INSTANCE_MISSING)
}

unsafe fn mutation(
    handle: HANDLE,
    name: *const u8,
    wide: bool,
    reserved: u32,
    size: u32,
    buffer: *const u8,
    method: Option<(*mut u32, *mut u8)>,
) -> Result<(), u32> {
    event_block(
        handle,
        if method.is_some() {
            WMI_EXECUTE
        } else {
            WMI_SET
        },
    )?;
    if reserved != 0 || io::name(name, wide, 32768)?.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if size != 0 {
        io::check(buffer as usize, size as usize, false)?;
    }
    if let Some((capacity, out)) = method {
        io::output(capacity)?;
        if u32::from_le_bytes(io::read(capacity.cast())?) != 0 && out.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Err(INSTANCE_MISSING)
    } else {
        Err(WMI_READ_ONLY)
    }
}

pub unsafe extern "win64" fn WmiDevInstToInstanceNameA(
    out: LPSTR,
    chars: u32,
    devinst: LPCSTR,
    index: u32,
) -> u32 {
    device_name(out.cast(), chars, devinst.cast(), index, false)
        .unwrap_or_else(|e| super::super::err(e, 0))
}
pub unsafe extern "win64" fn WmiFileHandleToInstanceNameA(
    handle: HANDLE,
    file: HANDLE,
    count: *mut u32,
    _out: LPSTR,
) -> u32 {
    io::status(file_instance(handle, file, count))
}
pub unsafe extern "win64" fn WmiQueryAllDataA(handle: HANDLE, size: *mut u32, buf: *mut u8) -> u32 {
    io::status(query(handle, None, size, buf))
}
pub unsafe extern "win64" fn WmiQuerySingleInstanceA(
    handle: HANDLE,
    name: LPCSTR,
    size: *mut u32,
    buf: *mut u8,
) -> u32 {
    io::status(query(handle, Some((name.cast(), false)), size, buf))
}
pub unsafe extern "win64" fn WmiSetSingleInstanceA(
    handle: HANDLE,
    name: LPCSTR,
    reserved: u32,
    size: u32,
    buf: *const u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        false,
        reserved,
        size,
        buf,
        None,
    ))
}
pub unsafe extern "win64" fn WmiSetSingleItemA(
    handle: HANDLE,
    name: LPCSTR,
    _id: u32,
    reserved: u32,
    size: u32,
    buf: *const u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        false,
        reserved,
        size,
        buf,
        None,
    ))
}
pub unsafe extern "win64" fn WmiExecuteMethodA(
    handle: HANDLE,
    name: LPCSTR,
    _method: u32,
    size: u32,
    buf: *const u8,
    capacity: *mut u32,
    out: *mut u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        false,
        0,
        size,
        buf,
        Some((capacity, out)),
    ))
}

pub unsafe extern "win64" fn WmiDevInstToInstanceNameW(
    out: LPWSTR,
    chars: u32,
    devinst: LPCWSTR,
    index: u32,
) -> u32 {
    device_name(out.cast(), chars, devinst.cast(), index, true)
        .unwrap_or_else(|e| super::super::err(e, 0))
}
pub unsafe extern "win64" fn WmiFileHandleToInstanceNameW(
    handle: HANDLE,
    file: HANDLE,
    count: *mut u32,
    _out: LPWSTR,
) -> u32 {
    io::status(file_instance(handle, file, count))
}
pub unsafe extern "win64" fn WmiQueryAllDataW(handle: HANDLE, size: *mut u32, buf: *mut u8) -> u32 {
    io::status(query(handle, None, size, buf))
}
pub unsafe extern "win64" fn WmiQuerySingleInstanceW(
    handle: HANDLE,
    name: LPCWSTR,
    size: *mut u32,
    buf: *mut u8,
) -> u32 {
    io::status(query(handle, Some((name.cast(), true)), size, buf))
}
pub unsafe extern "win64" fn WmiSetSingleInstanceW(
    handle: HANDLE,
    name: LPCWSTR,
    reserved: u32,
    size: u32,
    buf: *const u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        true,
        reserved,
        size,
        buf,
        None,
    ))
}
pub unsafe extern "win64" fn WmiSetSingleItemW(
    handle: HANDLE,
    name: LPCWSTR,
    _id: u32,
    reserved: u32,
    size: u32,
    buf: *const u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        true,
        reserved,
        size,
        buf,
        None,
    ))
}
pub unsafe extern "win64" fn WmiExecuteMethodW(
    handle: HANDLE,
    name: LPCWSTR,
    _method: u32,
    size: u32,
    buf: *const u8,
    capacity: *mut u32,
    out: *mut u8,
) -> u32 {
    io::status(mutation(
        handle,
        name.cast(),
        true,
        0,
        size,
        buf,
        Some((capacity, out)),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::{classic, deliver, Delivery};
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    static OBSERVED: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn observe(event: *const u8) {
        if !event.is_null() {
            OBSERVED.store(event.add(24).read() as u32, Ordering::Relaxed);
        }
    }

    unsafe extern "win64" fn fallback(_event: *const u8) {
        OBSERVED.store(0xff, Ordering::Relaxed);
    }

    #[test]
    fn legacy_class_instances_and_callback_retirement() {
        unsafe {
            let control = [0x83u8; 16];
            let class = [0x82u8; 16];
            let mut rows = [0u8; 16];
            rows.as_mut_ptr()
                .cast::<*const u8>()
                .write_unaligned(class.as_ptr());
            let mut provider = 0;
            assert_eq!(
                classic::RegisterTraceGuidsA(
                    observe as *const _,
                    null_mut(),
                    control.as_ptr(),
                    1,
                    rows.as_mut_ptr(),
                    null(),
                    null(),
                    &mut provider
                ),
                0
            );
            let reg = rows.as_ptr().add(8).cast::<HANDLE>().read_unaligned();
            let mut data = [0xccu8; 18];
            let instance = data.as_mut_ptr().add(1);
            assert_eq!(
                CreateTraceInstanceId(provider as HANDLE, instance),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(data, [0xcc; 18]);
            assert_eq!(CreateTraceInstanceId(reg, instance), 0);
            assert_eq!(instance.cast::<HANDLE>().read_unaligned(), reg);
            let first = instance.add(8).cast::<u32>().read_unaligned();
            assert_ne!(first, 0);
            assert_eq!(CreateTraceInstanceId(reg, instance), 0);
            assert_ne!(instance.add(8).cast::<u32>().read_unaligned(), first);
            assert_eq!((data[0], data[13]), (0xcc, 0xcc));
            assert_eq!(SetTraceCallback(class.as_ptr(), 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetTraceCallback(class.as_ptr(), fallback as *const () as usize),
                0
            );
            assert_eq!(
                SetTraceCallback(class.as_ptr(), observe as *const () as usize),
                0
            );
            let event = Record {
                id: class,
                desc: [0; 16],
                tid: 1,
                cpu: 0,
                time: 0,
                qpc: 0,
                activity: [0; 16],
                text: false,
                classic_version: Some(1),
                wpp_flags: None,
                data: vec![],
                extensions: vec![],
            };
            let replay = || {
                deliver(
                    Delivery {
                        logger: 1,
                        mode: 0,
                        time: 0,
                        callback: fallback as *const () as usize,
                        buffer_callback: 0,
                        context: 0,
                        logfile: [0; 448],
                        name: vec![0],
                    },
                    &event,
                )
            };
            assert!(replay());
            assert_eq!(OBSERVED.load(Ordering::Relaxed), 0x82);
            assert_eq!(RemoveTraceCallback(class.as_ptr()), 0);
            assert_eq!(RemoveTraceCallback(class.as_ptr()), GUID_MISSING);
            assert!(replay());
            assert_eq!(OBSERVED.load(Ordering::Relaxed), 0xff);
            assert_eq!(classic::classic_unregister(provider), 0);
            assert_eq!(
                CreateTraceInstanceId(reg, instance),
                ERROR_INVALID_PARAMETER
            );
        }
    }
}

#[cfg(test)]
mod block_tests {
    use super::super::{EventRegister, EventUnregister};
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe extern "win64" fn observe(_event: *const u8, _ctx: usize) {}

    #[test]
    fn event_class_enumeration_size_access_and_disconnect() {
        unsafe {
            let guid = [0x79u8; 16];
            let mut handle = null_mut();
            assert_eq!(WmiOpenBlock(guid.as_ptr(), 1, &mut handle), GUID_MISSING);
            let mut provider = 0;
            assert_eq!(
                EventRegister(guid.as_ptr(), null(), null_mut(), &mut provider),
                0
            );
            assert_eq!(WmiOpenBlock(guid.as_ptr(), 1, &mut handle), 0);
            assert!(!handle.is_null());
            let mut count = 0;
            assert_eq!(
                WmiEnumerateGuids(null_mut(), &mut count),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert!(count > 0);
            let mut guids = vec![0xccu8; count as usize * 16 + 2];
            assert_eq!(WmiEnumerateGuids(guids.as_mut_ptr().add(1), &mut count), 0);
            assert!(guids[1..].chunks_exact(16).any(|g| g == guid));
            assert_eq!((guids[0], guids[guids.len() - 1]), (0xcc, 0xcc));
            let mut info = [0xccu8; 10];
            assert_eq!(WmiQueryGuidInformation(handle, info.as_mut_ptr().add(1)), 0);
            assert_eq!(info, [0xcc, 8, 0, 0, 0, 0, 1, 0xcc, 0xcc, 0xcc]);
            let mut bytes = 0;
            assert_eq!(
                WmiQueryAllDataW(handle, &mut bytes, null_mut()),
                INSTANCE_MISSING
            );
            assert_eq!(
                WmiSetSingleInstanceA(handle, b"x\0".as_ptr(), 0, 0, null()),
                ERROR_ACCESS_DENIED
            );
            let cb = observe as *const () as usize;
            assert_eq!(WmiNotificationRegistrationA(guid.as_ptr(), 1, cb, 0, 4), 0);
            assert_eq!(
                WmiNotificationRegistrationW(guid.as_ptr(), 1, cb, 0, 4),
                4206
            );
            assert_eq!(WmiNotificationRegistrationA(guid.as_ptr(), 0, cb, 0, 4), 0);
            assert_eq!(
                WmiNotificationRegistrationW(guid.as_ptr(), 0, cb, 0, 4),
                4212
            );
            assert_eq!(
                WmiNotificationRegistrationW(guid.as_ptr(), 1, 0, 0, NOTIFICATION_CHECK_ACCESS),
                0
            );
            assert_eq!(
                WmiNotificationRegistrationA(
                    guid.as_ptr(),
                    1,
                    0,
                    0,
                    NOTIFICATION_CHECK_ACCESS | NOTIFICATION_TRACE_FLAG
                ),
                0
            );
            assert_eq!(
                WmiNotificationRegistrationW(
                    guid.as_ptr(),
                    1,
                    cb,
                    0,
                    NOTIFICATION_CHECK_ACCESS | NOTIFICATION_CALLBACK_DIRECT
                ),
                ERROR_INVALID_FLAGS
            );
            assert_eq!(
                WmiNotificationRegistrationA(guid.as_ptr(), 1, cb, 0, 0),
                ERROR_INVALID_FLAGS
            );
            assert_eq!(
                WmiNotificationRegistrationW(guid.as_ptr(), 1, cb, 0, NOTIFICATION_TRACE_FLAG),
                ERROR_INVALID_FLAGS
            );
            assert_eq!(EventUnregister(provider), 0);
            assert_eq!(
                WmiNotificationRegistrationA(guid.as_ptr(), 1, 0, 0, NOTIFICATION_CHECK_ACCESS),
                GUID_MISSING
            );
            assert_eq!(
                WmiQueryGuidInformation(handle, info.as_mut_ptr()),
                GUID_DISCONNECTED
            );
            assert_eq!(WmiCloseBlock(handle), 0);
            assert_eq!(WmiCloseBlock(handle), ERROR_INVALID_HANDLE);
            assert_eq!(
                WmiQueryAllDataA(handle, &mut bytes, null_mut()),
                ERROR_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn device_instance_capacity_includes_suffix_and_nul() {
        unsafe {
            let id = b"ROOT\\DEVICE\\0001\0";
            let need = WmiDevInstToInstanceNameA(null_mut(), 0, id.as_ptr(), 12);
            assert_eq!(need as usize, id.len() + 3);
            let mut out = [0xccu8; 64];
            assert_eq!(
                WmiDevInstToInstanceNameA(out.as_mut_ptr(), need - 1, id.as_ptr(), 12),
                need
            );
            assert_eq!(out, [0xcc; 64]);
            assert_eq!(
                WmiDevInstToInstanceNameA(out.as_mut_ptr(), need, id.as_ptr(), 12),
                need
            );
            assert_eq!(&out[..need as usize], b"ROOT\\DEVICE\\0001_12\0");
            assert_eq!(out[need as usize], 0xcc);
        }
    }
}
