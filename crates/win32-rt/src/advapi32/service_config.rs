//! The service database belongs to the guest. A shared-process service can
//! start only by calling a ServiceMain registered by this guest dispatcher.
//! Image paths are metadata and are never executed.
//!
//! Adapted validation and ABI from Wine 12.0-rc2 programs/services/{rpc,services}.c,
//! dlls/sechost/service.c and include/winsvc.h.
//! Copyright 2007 Google (Mikolaj Zalewski), 1995 Sven Verdoolaege,
//! 2005 Mike McCormack, 2007 Rolf Kalbermatter.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    guest_io as io, handles, service_notify, service_query, services, ServiceEntry,
    ServiceHandleObj, ERROR_SERVICE_ALREADY_RUNNING, SERVICE_CONFIG_DESCRIPTION, SERVICE_STATUS,
    SERVICE_STOPPED,
};
use crate::types::{err::*, BOOL, HANDLE, LPCSTR, LPCWSTR, TRUE};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Arc, Condvar, LazyLock, Mutex};

const ERROR_DUPLICATE_SERVICE_NAME: u32 = 1078;
const ERROR_CIRCULAR_DEPENDENCY: u32 = 1059;
const ERROR_SERVICE_DISABLED: u32 = 1058;
const ERROR_SERVICE_DEPENDENCY_FAIL: u32 = 1068;
const ERROR_SERVICE_DEPENDENCY_DELETED: u32 = 1075;
const ERROR_SERVICE_NOT_IN_EXE: u32 = 1083;
const SERVICE_NO_CHANGE: u32 = u32::MAX;
const CHANGE: u32 = 0x2;
const START: u32 = 0x10;
const SHARE: u32 = 0x20;

#[derive(Clone, Default)]
pub(super) struct Config {
    pub service_type: u32,
    pub start_type: u32,
    pub error_control: u32,
    pub display_name: String,
    pub binary_path: String,
    pub load_group: String,
    pub tag: u32,
    pub dependencies: Vec<String>,
    pub description: String,
    pub delayed: bool,
}

type Table = HashMap<String, Arc<ServiceEntry>>;

fn resolve(handle: HANDLE, required: u32) -> Result<Arc<ServiceEntry>, u32> {
    let obj = handles::get_as::<ServiceHandleObj>(handle).ok_or(ERROR_INVALID_HANDLE)?;
    let generic = if required == CHANGE {
        0x4000_0000
    } else {
        0x2000_0000
    };
    if obj.access & (required | generic | 0x1000_0000 | 0x0200_0000) == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(Arc::clone(&obj.entry))
}

fn live(entry: &Arc<ServiceEntry>, table: &Table) -> Result<(), u32> {
    if !table
        .get(&entry.name.to_ascii_lowercase())
        .is_some_and(|e| Arc::ptr_eq(e, entry))
    {
        return Err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE);
    }
    Ok(())
}

fn check_graph(table: &Table, entry: &ServiceEntry, cfg: &Config) -> Result<(), u32> {
    let mut seen = HashSet::new();
    let mut pending = cfg.dependencies.clone();
    while let Some(name) = pending.pop() {
        let name = name.to_ascii_lowercase();
        if !seen.insert(name.clone()) {
            continue;
        }
        if name == entry.name.to_ascii_lowercase() {
            return Err(ERROR_CIRCULAR_DEPENDENCY);
        }
        if let Some(group) = name.strip_prefix('+') {
            if group.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if group.eq_ignore_ascii_case(&cfg.load_group)
                && !table.values().any(|e| {
                    e.sequence != entry.sequence
                        && e.config
                            .lock()
                            .unwrap()
                            .load_group
                            .eq_ignore_ascii_case(group)
                })
            {
                return Err(ERROR_CIRCULAR_DEPENDENCY);
            }
        } else if let Some(dep) = table.get(&name) {
            pending.extend(dep.config.lock().unwrap().dependencies.iter().cloned());
        }
    }
    Ok(())
}

unsafe fn change(
    handle: HANDLE,
    service_type: u32,
    start: u32,
    error: u32,
    path: *const u8,
    group: *const u8,
    tag: *mut u32,
    dependencies: *const u8,
    account: *const u8,
    password: *const u8,
    display: *const u8,
    wide: bool,
) -> Result<(), u32> {
    let entry = resolve(handle, CHANGE)?;
    // The guest SCM supports only its default local service identity.
    // Never inspect a supplied password, even on an invalid request.
    if !password.is_null() {
        return Err(1057); // ERROR_INVALID_SERVICE_ACCOUNT
    }
    if !account.is_null() {
        let value = io::name(account, wide, 257)?;
        if !value.eq_ignore_ascii_case("LocalSystem")
            && !value.eq_ignore_ascii_case(r".\LocalSystem")
        {
            return Err(1057);
        }
    }
    if !tag.is_null() {
        io::output(tag)?;
        if group.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    let optional = |p: *const u8, n| (!p.is_null()).then(|| io::name(p, wide, n)).transpose();
    let path = optional(path, 4096)?;
    let group = optional(group, 257)?;
    let display = optional(display, 257)?;
    let deps = (!dependencies.is_null())
        .then(|| service_query::dependencies(dependencies, wide))
        .transpose()?;
    let table = services().lock().unwrap();
    live(&entry, &table)?;
    let mut cfg = entry.config.lock().unwrap().clone();
    if service_type != SERVICE_NO_CHANGE {
        cfg.service_type = service_type;
    }
    if start != SERVICE_NO_CHANGE {
        cfg.start_type = start;
    }
    if error != SERVICE_NO_CHANGE {
        cfg.error_control = error;
    }
    if let Some(path) = path {
        cfg.binary_path = path;
    }
    if let Some(group) = group {
        if group.is_empty() || !group.eq_ignore_ascii_case(&cfg.load_group) {
            cfg.tag = 0;
        }
        cfg.load_group = group;
    }
    if !tag.is_null() {
        if cfg.load_group.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        cfg.tag = entry.sequence;
    }
    if let Some(deps) = deps {
        cfg.dependencies = deps;
    }
    if let Some(display) = display {
        if display.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let folded = display.to_uppercase();
        if table.values().any(|e| {
            e.sequence != entry.sequence
                && (e.name.to_uppercase() == folded
                    || e.config.lock().unwrap().display_name.to_uppercase() == folded)
        }) {
            return Err(ERROR_DUPLICATE_SERVICE_NAME);
        }
        cfg.display_name = display;
    }
    if !matches!(cfg.service_type, 1 | 2 | 0x10 | 0x20 | 0x110 | 0x120)
        || cfg.start_type > 4
        || cfg.error_control > 3
        || (cfg.service_type & 0x30 != 0 && (cfg.start_type < 2 || cfg.binary_path.is_empty()))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if cfg.start_type != 2 {
        cfg.delayed = false;
    }
    let units = |s: &str| s.encode_utf16().count() + 1;
    let size = units(&cfg.binary_path)
        + units(&cfg.load_group)
        + units(&cfg.display_name)
        + cfg.dependencies.iter().map(|n| units(n)).sum::<usize>()
        + 1;
    if size > (8192 - 64) / 2 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    check_graph(&table, &entry, &cfg)?;
    if !tag.is_null() {
        io::write(tag.cast(), &cfg.tag.to_le_bytes())?;
    }
    {
        let mut current = entry.status.lock().unwrap();
        if current.dwCurrentState == SERVICE_STOPPED {
            current.dwServiceType = cfg.service_type;
        }
    }
    *entry.config.lock().unwrap() = cfg;
    drop(table);
    super::service_notify::notify_property_change(&entry);
    Ok(())
}

pub unsafe extern "win64" fn ChangeServiceConfigW(
    handle: HANDLE,
    kind: u32,
    start: u32,
    error: u32,
    path: LPCWSTR,
    group: LPCWSTR,
    tag: *mut u32,
    deps: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    display: LPCWSTR,
) -> BOOL {
    io::boolean(change(
        handle,
        kind,
        start,
        error,
        path.cast(),
        group.cast(),
        tag,
        deps.cast(),
        account.cast(),
        password.cast(),
        display.cast(),
        true,
    ))
}
pub unsafe extern "win64" fn ChangeServiceConfigA(
    handle: HANDLE,
    kind: u32,
    start: u32,
    error: u32,
    path: LPCSTR,
    group: LPCSTR,
    tag: *mut u32,
    deps: LPCSTR,
    account: LPCSTR,
    password: LPCSTR,
    display: LPCSTR,
) -> BOOL {
    io::boolean(change(
        handle, kind, start, error, path, group, tag, deps, account, password, display, false,
    ))
}

unsafe fn change2(handle: HANDLE, level: u32, info: *const c_void, wide: bool) -> Result<(), u32> {
    let entry = resolve(handle, CHANGE)?;
    let table = services().lock().unwrap();
    live(&entry, &table)?;
    let mut cfg = entry.config.lock().unwrap();
    match level {
        SERVICE_CONFIG_DESCRIPTION => {
            let text = usize::from_le_bytes(io::read(info.cast())?) as *const u8;
            if !text.is_null() {
                cfg.description = io::name(text, wide, 4092)?;
            }
        }
        3 => {
            let delayed = u32::from_le_bytes(io::read(info.cast())?) != 0;
            if delayed && (cfg.start_type != 2 || !cfg.load_group.is_empty()) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            cfg.delayed = delayed;
        }
        // The guest SCM exposes only service descriptions and delayed
        // automatic-start settings. Other level IDs have no local schema.
        _ => return Err(124), // ERROR_INVALID_LEVEL
    }
    drop(cfg);
    drop(table);
    super::service_notify::notify_property_change(&entry);
    Ok(())
}

pub unsafe extern "win64" fn ChangeServiceConfig2A(
    handle: HANDLE,
    level: u32,
    info: *const c_void,
) -> BOOL {
    io::boolean(change2(handle, level, info, false))
}
pub unsafe extern "win64" fn ChangeServiceConfig2W(
    handle: HANDLE,
    level: u32,
    info: *const c_void,
) -> BOOL {
    io::boolean(change2(handle, level, info, true))
}

// The existing dispatcher starts own-process entries upon attachment. For
// services explicitly configured as shared, keep a dispatcher registration
// live until the last ServiceMain returns or the last entry is deleted.
#[derive(Clone, Copy)]
struct Main {
    callback: usize,
    wide: bool,
}
#[derive(Default)]
struct Dispatcher {
    registered: HashMap<u32, Main>,
    running: HashSet<u32>,
    started: bool,
}
static DISPATCH: LazyLock<Mutex<Dispatcher>> = LazyLock::new(Default::default);
static FINISH: Condvar = Condvar::new();

pub(super) fn removed(entry: &ServiceEntry) {
    let mut dispatch = DISPATCH.lock().unwrap();
    if dispatch.registered.remove(&entry.sequence).is_some() {
        FINISH.notify_all();
    }
}

pub(super) fn dispatch_shared(entries: &[(String, usize, bool)]) -> Option<BOOL> {
    let table = services().lock().unwrap();
    let mut registered = HashMap::new();
    for (name, callback, wide) in entries {
        let entry = table.get(&name.to_ascii_lowercase())?;
        if entry.config.lock().unwrap().service_type & SHARE == 0 {
            return None;
        }
        if !crate::kernel32::threadpool::valid_callback(*callback)
            || registered
                .insert(
                    entry.sequence,
                    Main {
                        callback: *callback,
                        wide: *wide,
                    },
                )
                .is_some()
        {
            return Some(io::boolean(Err(ERROR_INVALID_DATA)));
        }
    }
    let mut dispatch = DISPATCH.lock().unwrap();
    *dispatch = Dispatcher {
        registered,
        ..Default::default()
    };
    drop(table);
    FINISH.notify_all();
    while !dispatch.running.is_empty() || (!dispatch.started && !dispatch.registered.is_empty()) {
        dispatch = FINISH.wait(dispatch).unwrap();
    }
    *dispatch = Dispatcher::default();
    Some(TRUE)
}

fn complete(entry: &ServiceEntry, error: u32) {
    let mut status = *entry.status.lock().unwrap();
    if status.dwCurrentState != SERVICE_STOPPED {
        status.dwCurrentState = SERVICE_STOPPED;
        status.dwControlsAccepted = 0;
        status.dwCheckPoint = 0;
        status.dwWaitHint = 0;
        status.dwWin32ExitCode = error;
        service_notify::update(entry, status);
    }
    *entry.handler.lock().unwrap() = None;
    let mut dispatch = DISPATCH.lock().unwrap();
    dispatch.running.remove(&entry.sequence);
    FINISH.notify_all();
}

unsafe fn run(main: Main, mut strings: Vec<Vec<u8>>) -> u32 {
    if !crate::kernel32::threadpool::valid_callback(main.callback) {
        return ERROR_INVALID_ADDRESS;
    }
    let mut argv: Vec<_> = strings.iter_mut().map(|s| s.as_mut_ptr()).collect();
    argv.push(std::ptr::null_mut());
    crate::call_guest8(
        main.callback,
        strings.len() as u64,
        argv.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    ERROR_SUCCESS
}

fn ready(table: &Table, cfg: &Config) -> Result<(), u32> {
    for name in &cfg.dependencies {
        let running = if let Some(group) = name.strip_prefix('+') {
            table.values().any(|e| {
                e.config
                    .lock()
                    .unwrap()
                    .load_group
                    .eq_ignore_ascii_case(group)
                    && matches!(e.status.lock().unwrap().dwCurrentState, 4 | 7)
            })
        } else {
            let other = table
                .get(&name.to_ascii_lowercase())
                .ok_or(ERROR_SERVICE_DEPENDENCY_DELETED)?;
            matches!(other.status.lock().unwrap().dwCurrentState, 4 | 7)
        };
        if !running {
            return Err(ERROR_SERVICE_DEPENDENCY_FAIL);
        }
    }
    Ok(())
}

unsafe fn start(handle: HANDLE, argc: u32, argv: *const *const u8, wide: bool) -> Result<(), u32> {
    let entry = resolve(handle, START)?;
    if argc > 4096 || (argc != 0 && argv.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut args = vec![entry.name.clone()];
    let mut remaining = 32768usize;
    for i in 0..argc as usize {
        let p = usize::from_le_bytes(io::read(argv.wrapping_add(i).cast())?) as *const u8;
        let value = io::name(p, wide, remaining)?;
        remaining = remaining
            .checked_sub(value.encode_utf16().count() + 1)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        args.push(value);
    }
    let table = services().lock().unwrap();
    live(&entry, &table)?;
    let cfg = entry.config.lock().unwrap().clone();
    if cfg.start_type == 4 {
        return Err(ERROR_SERVICE_DISABLED);
    }
    if entry.status.lock().unwrap().dwCurrentState != SERVICE_STOPPED {
        return Err(ERROR_SERVICE_ALREADY_RUNNING);
    }
    check_graph(&table, &entry, &cfg)?;
    ready(&table, &cfg)?;
    let mut dispatch = DISPATCH.lock().unwrap();
    if cfg.service_type & SHARE == 0 || !dispatch.registered.contains_key(&entry.sequence) {
        // No dispatcher in this process can run this image. A missing image
        // and a dispatcher without a matching ServiceMain are distinct.
        if let Ok(path) = io::local_path(&cfg.binary_path, false) {
            if !path.is_file() {
                return Err(ERROR_FILE_NOT_FOUND);
            }
        } else {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        return Err(ERROR_SERVICE_NOT_IN_EXE);
    }
    let main = dispatch.registered[&entry.sequence];
    let mut strings = Vec::with_capacity(args.len());
    for arg in args {
        let units = crate::strings::to_wide_z(&arg);
        strings.push(if main.wide {
            units.into_iter().flat_map(u16::to_le_bytes).collect()
        } else {
            crate::kernel32::string::wide_to_mb(0, 0, &units, None)?.0
        });
    }
    if !dispatch.running.insert(entry.sequence) {
        return Err(ERROR_SERVICE_ALREADY_RUNNING);
    }
    dispatch.started = true;
    drop(dispatch);
    service_notify::update(
        &entry,
        SERVICE_STATUS {
            dwServiceType: cfg.service_type,
            dwCurrentState: 2,
            ..Default::default()
        },
    );
    drop(table);
    let active = Arc::clone(&entry);
    if let Err(error) = crate::thread::spawn(
        Box::new(move || {
            let code = run(main, strings);
            complete(&active, code);
            code
        }),
        0,
        false,
        false,
    ) {
        let code = io::io_error(error);
        complete(&entry, code);
        return Err(code);
    }
    Ok(())
}

pub unsafe extern "win64" fn StartServiceW(
    handle: HANDLE,
    count: u32,
    args: *const LPCWSTR,
) -> BOOL {
    io::boolean(start(handle, count, args.cast(), true))
}
pub unsafe extern "win64" fn StartServiceA(
    handle: HANDLE,
    count: u32,
    args: *const LPCSTR,
) -> BOOL {
    io::boolean(start(handle, count, args, false))
}

// ReactOS advapi32/service/sctrl.c and services/rpcserver.c: the fifth
// argument is reserved. SetServiceBits uses the same live service record.
pub unsafe extern "win64" fn I_ScSetServiceBitsW(
    status: HANDLE,
    bits: u32,
    set: BOOL,
    immediate: BOOL,
    reserved: LPCWSTR,
) -> BOOL {
    if !reserved.is_null() {
        return io::boolean(Err(ERROR_INVALID_PARAMETER));
    }
    super::SetServiceBits(status, bits, set, immediate)
}

pub unsafe extern "win64" fn I_ScSetServiceBitsA(
    status: HANDLE,
    bits: u32,
    set: BOOL,
    immediate: BOOL,
    reserved: LPCSTR,
) -> BOOL {
    I_ScSetServiceBitsW(status, bits, set, immediate, reserved.cast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{self as adv, test_power_service};
    use crate::misc::netapi32::{NetApiBufferFree, NetServerGetInfo};
    use crate::teb::last_error;
    use crate::types::FALSE;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn active_bits_are_scoped_to_live_status_handles_and_visible_to_netapi() {
        unsafe {
            let (service, status, _fixture) = test_power_service(0, 0);
            let server_flags = |level| {
                let mut out = null_mut();
                assert_eq!(NetServerGetInfo(null(), level, &mut out), 0);
                let flags = out.add(24).cast::<u32>().read_unaligned();
                assert_eq!(NetApiBufferFree(out.cast()), 0);
                flags
            };
            let old = server_flags(101);
            assert_eq!(old & 4, 0);
            assert_eq!(I_ScSetServiceBitsA(status, 4, TRUE, TRUE, b"x\0".as_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(server_flags(101), old);
            assert_eq!(I_ScSetServiceBitsW(status, 4, TRUE, TRUE, null()), TRUE);
            assert_eq!(server_flags(101), old | 4);
            assert_eq!(I_ScSetServiceBitsA(status, 4, FALSE, FALSE, null()), TRUE);
            assert_eq!(server_flags(102), old);
            assert_eq!(adv::SetServiceBits(service, 4, TRUE, TRUE), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(adv::SetServiceBits(status, 5, TRUE, TRUE), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(adv::SetServiceBits(status, 4, TRUE, FALSE), TRUE);
            assert_eq!(server_flags(101), old | 4);
            assert_eq!(server_flags(102), old | 4);
            assert_eq!(adv::SetServiceBits(status, 4, FALSE, TRUE), TRUE);
            assert_eq!(server_flags(102), old);
            assert_eq!(adv::SetServiceBits(status, 4, TRUE, TRUE), TRUE);
            assert_eq!(
                adv::SetServiceStatus(
                    status,
                    &SERVICE_STATUS {
                        dwCurrentState: 1,
                        ..Default::default()
                    }
                ),
                TRUE
            );
            assert_eq!(server_flags(101), old);
            assert_eq!(adv::SetServiceBits(status, 4, TRUE, TRUE), FALSE);
            assert_eq!(last_error(), super::super::ERROR_SERVICE_NOT_ACTIVE);
        }
    }

    unsafe fn service(name: LPCSTR) -> HANDLE {
        let manager = adv::OpenSCManagerA(null(), null(), 0xf003f);
        let service = adv::CreateServiceA(
            manager,
            name,
            null(),
            0xf01ff,
            SHARE,
            3,
            1,
            b"C:\\Local\\service.exe\0".as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
        );
        assert_eq!(adv::CloseServiceHandle(manager), TRUE);
        assert!(!service.is_null());
        service
    }

    #[test]
    fn config_is_atomic_with_cycle_detection_and_unaligned_tag_output() {
        unsafe {
            let s = service(b"SvcConfigCase\0".as_ptr());
            let mut sentinel = [0xabu8; 6];
            let tag = sentinel.as_mut_ptr().add(1).cast::<u32>();
            let change = |start, deps| {
                ChangeServiceConfigA(
                    s,
                    SERVICE_NO_CHANGE,
                    start,
                    1,
                    null(),
                    b"LocalGroup\0".as_ptr(),
                    tag,
                    deps,
                    null(),
                    null(),
                    b"Updated\0".as_ptr(),
                )
            };
            assert_eq!(change(4, b"svcconfigcase\0\0".as_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_CIRCULAR_DEPENDENCY);
            assert_eq!(sentinel, [0xab; 6]);
            assert_eq!(change(1, null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(change(4, b"Missing\0\0".as_ptr()), TRUE);
            assert_ne!(tag.read_unaligned(), 0);
            assert_eq!(sentinel[0], 0xab);
            assert_eq!(sentinel[5], 0xab);
            let mut result = [0u8; 256];
            let mut bytes = 0;
            let ptr = result.as_mut_ptr().add(1);
            assert_eq!(adv::QueryServiceConfigW(s, ptr, 255, &mut bytes), TRUE);
            assert_eq!(
                ptr.add(32).cast::<u32>().read_unaligned(),
                tag.read_unaligned()
            );
            assert_eq!(ptr.add(4).cast::<u32>().read_unaligned(), 4);
            assert_eq!(StartServiceW(s, 0, null()), FALSE);
            assert_eq!(last_error(), ERROR_SERVICE_DISABLED);
            assert_eq!(adv::DeleteService(s), TRUE);
            assert_eq!(change(3, null()), FALSE);
            assert_eq!(
                last_error(),
                service_notify::ERROR_SERVICE_MARKED_FOR_DELETE
            );
            assert_eq!(adv::CloseServiceHandle(s), TRUE);
        }
    }

    #[test]
    fn dispatcher_owns_shared_main_and_converts_start_arguments() {
        static OBSERVED: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn run(count: u32, strings: *const LPCWSTR) {
            if count == 2
                && !strings.is_null()
                && io::name(strings.read_unaligned().cast(), true, 32).as_deref()
                    == Ok("SvcSharedCase")
                && io::name(strings.add(1).read_unaligned().cast(), true, 16).as_deref()
                    == Ok("argument")
                && strings.add(2).read_unaligned().is_null()
            {
                OBSERVED.store(true, Ordering::Release);
            }
        }
        unsafe {
            let s = service(b"SvcSharedCase\0".as_ptr());
            let call = run as *const () as usize;
            crate::register_native_va(call as u64, call);
            let worker = std::thread::spawn(move || {
                super::super::dispatch_service_entries(vec![(
                    "SvcSharedCase".to_owned(),
                    call,
                    true,
                )])
            });
            let seq = resolve(s, START).unwrap().sequence;
            let (guard, result) = FINISH
                .wait_timeout_while(
                    DISPATCH.lock().unwrap(),
                    std::time::Duration::from_secs(3),
                    |d| !d.registered.contains_key(&seq),
                )
                .unwrap();
            drop(guard);
            assert!(!result.timed_out());
            assert_eq!(StartServiceA(s, 1, null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let args = [b"argument\0".as_ptr()];
            assert_eq!(StartServiceA(s, 1, args.as_ptr()), TRUE);
            assert_eq!(worker.join().unwrap(), TRUE);
            assert!(OBSERVED.load(Ordering::Acquire));
            assert_eq!(
                resolve(s, START)
                    .unwrap()
                    .status
                    .lock()
                    .unwrap()
                    .dwCurrentState,
                SERVICE_STOPPED
            );
            assert_eq!(adv::DeleteService(s), TRUE);
            assert_eq!(adv::CloseServiceHandle(s), TRUE);
        }
    }
}
