// Adapted from Wine 12.0-rc2 dlls/winmm/{driver.c,winemm.h,winmm.spec}
// and include/mmsystem.h. Copyright 1994 Martin Ayotte, 1998 Marcus Meissner,
// 1999 Eric Pouech and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later
//! Installable multimedia drivers. Only the runtime PE loader resolves driver
//! images. The driver procedure runs through the guest ABI, including the
//! initial session open for drivers that take a nonzero parameter.

use crate::kernel32::memory::read_terminated_text;
use crate::kernel32::{module, profile};
use crate::strings::to_wide_z;
use crate::thread::defer_lock;
use crate::types::{HANDLE, HMODULE};
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

const DRV_LOAD: u32 = 1;
const DRV_ENABLE: u32 = 2;
const DRV_OPEN: u32 = 3;
const DRV_CLOSE: u32 = 4;
const DRV_DISABLE: u32 = 5;
const DRV_FREE: u32 = 6;
const GDF_EXIST: u32 = 0x8000_0000;

trait DriverLoader {
    fn load(&self, name: &str) -> Option<usize>;
    fn entry(&self, module: usize) -> Option<usize>;
    fn free(module: usize);
}

struct GuestLoader;

impl DriverLoader for GuestLoader {
    fn load(&self, name: &str) -> Option<usize> {
        crate::try_loader()?;
        let h = unsafe { module::load_library(name, 0) };
        (!h.is_null()).then_some(h as usize)
    }

    fn entry(&self, module: usize) -> Option<usize> {
        let loader = crate::try_loader()?;
        let ptr = loader.get_proc_address(module, crate::ProcName::Name("DriverProc"))?;
        // A PE export may be data. Do not invoke a resource, an arbitrary
        // address, or a native host pointer as an installable driver.
        loader.is_guest_pe_code(ptr).then_some(ptr)
    }

    fn free(module: usize) {
        unsafe {
            module::FreeLibrary(module as HMODULE);
        }
    }
}

// Every successful load owns one reference. Keep it until after the last
// callback and release it outside the table lock, as DllMain can reenter.
struct Library {
    release: fn(usize),
    base: usize,
    entry: usize,
}

impl Library {
    fn load<L: DriverLoader>(loader: &L, name: &str) -> Option<Arc<Self>> {
        let base = loader.load(name)?;
        let mut lib = Self { release: L::free, base, entry: 0 };
        lib.entry = loader.entry(base).filter(|&p| p != 0)?;
        Some(Arc::new(lib))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        (self.release)(self.base);
    }
}

#[derive(Clone)]
struct Instance {
    library: Arc<Library>,
    handle: usize,
    driver_id: usize,
}

impl Instance {
    unsafe fn send(&self, msg: u32, p1: isize, p2: isize) -> isize {
        crate::call_guest8(
            self.library.entry,
            self.driver_id as u64,
            self.handle as u64,
            msg as u64,
            p1 as u64,
            p2 as u64,
            0,
            0,
            0,
        ) as isize
    }

    unsafe fn shutdown(&self) {
        self.send(DRV_DISABLE, 0, 0);
        self.send(DRV_FREE, 0, 0);
    }

    fn retire(&self) {
        let removed = defer_lock(&DRIVERS).entries.remove(&self.handle);
        if let Some(after) = removed.and_then(|slot| slot.on_release) {
            // The context can outlive its owner while an in-flight call is
            // draining. Only release that owner's state after DRV_CLOSE.
            after();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Open,
    Session,
    Closing,
}

struct Slot {
    instance: Instance,
    phase: Phase,
    messages: usize,
    on_release: Option<Box<dyn FnOnce() + Send>>,
}

struct Drivers {
    next: usize,
    entries: BTreeMap<usize, Slot>,
}

static DRIVERS: Mutex<Drivers> = Mutex::new(Drivers { next: 0x4452_5652_0001, entries: BTreeMap::new() });

impl Drivers {
    fn insert(&mut self, library: Arc<Library>) -> Option<Instance> {
        let handle = self.next;
        self.next = self.next.checked_add(4)?;
        let instance = Instance { library, handle, driver_id: 0 };
        self.entries
            .insert(handle, Slot { instance: instance.clone(), phase: Phase::Opening, messages: 0, on_release: None });
        Some(instance)
    }

    fn publish(&mut self, instance: &Instance, phase: Phase) {
        // Opening slots cannot be removed via the public close operation.
        if let Some(slot) = self.entries.get_mut(&instance.handle) {
            slot.instance.driver_id = instance.driver_id;
            slot.phase = phase;
        }
    }

    fn for_module(&self, base: usize) -> impl Iterator<Item = &Slot> {
        self.entries.values().filter(move |s| s.instance.library.base == base)
    }

    fn transitioning(&self, base: usize) -> bool {
        self.for_module(base).any(|s| matches!(s.phase, Phase::Opening | Phase::Closing))
    }
}

fn command_parts(command: &str) -> Option<(&str, Option<&str>)> {
    let command = command.trim();
    let (file, args) = if let Some(rest) = command.strip_prefix('"') {
        let (file, args) = rest.split_once('"')?;
        if !args.is_empty() && !args.starts_with(char::is_whitespace) {
            return None;
        }
        (file, args.trim_start())
    } else {
        command.split_once(char::is_whitespace).map_or((command, ""), |(name, args)| (name, args.trim_start()))
    };
    (!file.is_empty()).then_some((file, (!args.is_empty()).then_some(args)))
}

unsafe fn try_open(loader: &impl DriverLoader, command: &str, data: isize) -> Option<usize> {
    let (file, args) = command_parts(command)?;
    let mut args = args.map(to_wide_z);
    let arg_ptr = args.as_mut().map_or(0, |s| s.as_mut_ptr() as isize);
    let library = Library::load(loader, file)?;
    let base = library.base;
    let result = open_instances(loader, library, file, arg_ptr, data);
    drain_releases(base);
    result
}

unsafe fn open_instances(
    loader: &impl DriverLoader,
    library: Arc<Library>,
    file: &str,
    arg_ptr: isize,
    data: isize,
) -> Option<usize> {
    let (first, mut instance) = {
        let mut table = defer_lock(&DRIVERS);
        // Do not race LOAD/ENABLE or DISABLE/FREE with another lifetime
        // transition for this module, including calls from DriverProc itself.
        if table.transitioning(library.base) {
            return None;
        }
        let first = table.for_module(library.base).next().is_none();
        (first, table.insert(library.clone())?)
    };
    if first {
        if instance.send(DRV_LOAD, 0, 0) != 1 {
            instance.retire();
            return None;
        }
        instance.send(DRV_ENABLE, 0, 0);
    }
    let session = first && data != 0;
    instance.driver_id = instance.send(DRV_OPEN, arg_ptr, if session { 0 } else { data }) as usize;
    if instance.driver_id == 0 {
        if first {
            instance.shutdown();
        }
        instance.retire();
        return None;
    }
    if !session {
        defer_lock(&DRIVERS).publish(&instance, Phase::Open);
        return Some(instance.handle);
    }

    // With a nonzero first open, keep the zero-parameter session hidden and
    // return a second instance. Any failure unwinds both loader references.
    let second = Library::load(loader, file)
        .filter(|l| l.base == library.base)
        .and_then(|l| defer_lock(&DRIVERS).insert(l.clone()));
    if let Some(mut second) = second {
        second.driver_id = second.send(DRV_OPEN, 0, data) as usize;
        if second.driver_id != 0 {
            let mut table = defer_lock(&DRIVERS);
            table.publish(&instance, Phase::Session);
            table.publish(&second, Phase::Open);
            return Some(second.handle);
        }
        second.retire();
    }
    instance.send(DRV_CLOSE, 0, 0);
    instance.shutdown();
    instance.retire();
    None
}

const HKLM: usize = 0x8000_0002;

fn registry_section(section: &str) -> Vec<u16> {
    to_wide_z(&format!(r"Software\Microsoft\Windows NT\CurrentVersion\{section}"))
}

pub(super) fn registry_value(name: &str, section: &str) -> Option<String> {
    let mut buf = [0u16; 261];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            HKLM as HANDLE,
            registry_section(section).as_ptr(),
            to_wide_z(name).as_ptr(),
            2, // RRF_RT_REG_SZ
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 || size & 1 != 0 {
        return None;
    }
    let value = buf.get(..size as usize / 2)?;
    let n = value.iter().position(|&v| v == 0).unwrap_or(value.len());
    // Preserve explicit empty values so they can suppress a legacy alias.
    Some(String::from_utf16_lossy(&value[..n]))
}

pub(super) fn configured_driver(name: &str, section: &str) -> Option<String> {
    // HKLM values take precedence over the legacy SYSTEM.INI sections.
    if let Some(value) = registry_value(name, section) {
        return (!value.is_empty()).then_some(value);
    }
    let mut buf = [0u16; 261];
    let n = unsafe {
        profile::GetPrivateProfileStringW(
            to_wide_z(section).as_ptr(),
            to_wide_z(name).as_ptr(),
            [0u16].as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            to_wide_z("SYSTEM.INI").as_ptr(),
        ) as usize
    };
    (n > 0 && n < buf.len() - 1).then(|| String::from_utf16_lossy(&buf[..n]))
}

// Enumerate names in the virtual registry and SYSTEM.INI. Inventory must
// never load a module, instantiate a driver or initialize an endpoint.
pub(super) fn configured_names(section: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut key = null_mut();
    let mut buf = vec![0u16; 32768];
    unsafe {
        if crate::advapi32::RegOpenKeyExW(
            HKLM as HANDLE,
            registry_section(section).as_ptr(),
            0,
            1, // KEY_QUERY_VALUE
            &mut key,
        ) == 0
        {
            for i in 0..u32::MAX {
                let mut n = buf.len() as u32;
                let mut ty = 0;
                let mut bytes = 0;
                if crate::advapi32::RegEnumValueW(
                    key,
                    i,
                    buf.as_mut_ptr(),
                    &mut n,
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    &mut bytes,
                ) != 0
                {
                    break;
                }
                if n != 0 && (n as usize) < buf.len() && matches!(ty, 1 | 2) && bytes > 2 {
                    names.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
            }
            crate::advapi32::RegCloseKey(key);
        }
        let n = profile::GetPrivateProfileStringW(
            to_wide_z(section).as_ptr(),
            std::ptr::null(),
            [0u16].as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            to_wide_z("SYSTEM.INI").as_ptr(),
        ) as usize;
        // A truncated result can end in a partial alias. Only include complete
        // NUL-delimited names from the profile's multi-string.
        let mut list = &buf[..n.min(buf.len())];
        while let Some(i) = list.iter().position(|&v| v == 0) {
            if i == 0 {
                break;
            }
            names.push(String::from_utf16_lossy(&list[..i]));
            list = &list[i + 1..];
        }
    }
    names
}

unsafe fn open(loader: &impl DriverLoader, name: &str, section: Option<&str>, data: isize) -> HANDLE {
    if name.is_empty() {
        return null_mut();
    }
    if section.is_none() {
        if let Some(handle) = try_open(loader, name, data) {
            return handle as HANDLE;
        }
    }
    configured_driver(name, section.unwrap_or("Drivers32"))
        .and_then(|command| try_open(loader, &command, data))
        .map_or(null_mut(), |handle| handle as HANDLE)
}

unsafe fn open_encoded(loader: &impl DriverLoader, name: usize, section: usize, data: isize, wide: bool) -> HANDLE {
    if name <= u16::MAX as usize || (section != 0 && section <= u16::MAX as usize) {
        return null_mut();
    }
    let read = |p| read_terminated_text(p, wide, 32768);
    let Ok(name) = read(name) else { return null_mut() };
    let Ok(section) = (section != 0).then(|| read(section)).transpose() else { return null_mut() };
    open(loader, &name, section.as_deref(), data)
}

pub unsafe extern "win64" fn OpenDriver(name: *const u16, section: *const u16, data: isize) -> HANDLE {
    open_encoded(&GuestLoader, name as usize, section as usize, data, true)
}

pub unsafe extern "win64" fn OpenDriverA(name: *const u8, section: *const u8, data: isize) -> HANDLE {
    open_encoded(&GuestLoader, name as usize, section as usize, data, false)
}

// Both DriverProc and the low-level MIDI/AUX exports may reenter WinMM.
// Pin the context across the entire call, never the driver table lock.
struct DriverCall(Instance);

impl DriverCall {
    fn begin(handle: HANDLE) -> Option<Self> {
        let mut table = defer_lock(&DRIVERS);
        let slot = table.entries.get_mut(&(handle as usize))?;
        if slot.phase != Phase::Open || slot.on_release.is_some() {
            return None;
        }
        slot.messages += 1;
        Some(Self(slot.instance.clone()))
    }
}

impl Drop for DriverCall {
    fn drop(&mut self) {
        let release = {
            let mut table = defer_lock(&DRIVERS);
            let Some(slot) = table.entries.get_mut(&self.0.handle) else { return };
            slot.messages -= 1;
            slot.messages == 0 && slot.on_release.is_some()
        };
        if release {
            drain_releases(self.0.library.base);
        }
    }
}

pub(super) fn with_driver_module<T>(handle: HANDLE, f: impl FnOnce(usize) -> T) -> Option<T> {
    let call = DriverCall::begin(handle)?;
    Some(f(call.0.library.base))
}

// Keep invalid-handle failure distinct from the successful zero of MCI
// driver commands. One call pin covers lookup and the entire dispatch.
pub(super) unsafe fn send_checked(handle: HANDLE, msg: u32, p1: isize, p2: isize) -> Option<isize> {
    DriverCall::begin(handle).map(|call| call.0.send(msg, p1, p2))
}

pub unsafe extern "win64" fn SendDriverMessage(handle: HANDLE, msg: u32, p1: isize, p2: isize) -> isize {
    send_checked(handle, msg, p1, p2).unwrap_or(0)
}

struct Closing {
    instance: Instance,
    session: Option<Instance>,
    last: bool,
}

impl Drivers {
    fn begin_close(&mut self, handle: usize) -> Option<Closing> {
        let slot = self.entries.get(&handle)?;
        let base = slot.instance.library.base;
        // Never invalidate a driver context in use by a message dispatch.
        if slot.phase != Phase::Open || slot.messages != 0 || self.transitioning(base) {
            return None;
        }
        let instance = slot.instance.clone();
        let last = self.for_module(base).filter(|s| s.phase == Phase::Open).count() == 1;
        let session = if last {
            self.for_module(base).find(|s| s.phase == Phase::Session).map(|s| s.instance.clone())
        } else {
            None
        };
        self.publish(&instance, Phase::Closing);
        if let Some(session) = &session {
            self.publish(session, Phase::Closing);
        }
        Some(Closing { instance, session, last })
    }
}

impl Closing {
    unsafe fn finish(self, p1: isize, p2: isize) {
        self.instance.send(DRV_CLOSE, p1, p2);
        if let Some(session) = &self.session {
            session.send(DRV_CLOSE, 0, 0);
        }
        if self.last {
            self.session.as_ref().unwrap_or(&self.instance).shutdown();
        }
        if let Some(session) = self.session {
            session.retire();
        }
        self.instance.retire();
    }
}

// An internal owner (such as a rejected MCI_OPEN_DRIVER) cannot give its
// caller an HDRVR for a retry. Fence new dispatches and complete its close
// when the last pin or an overlapping module transition has unwound.
pub(super) fn release_driver(handle: HANDLE, after: impl FnOnce() + Send + 'static) {
    let base = {
        let mut table = defer_lock(&DRIVERS);
        let Some(slot) =
            table.entries.get_mut(&(handle as usize)).filter(|slot| matches!(slot.phase, Phase::Open | Phase::Closing))
        else {
            drop(table);
            return after();
        };
        let previous = slot.on_release.take();
        slot.on_release = Some(Box::new(move || {
            if let Some(previous) = previous {
                previous();
            }
            after();
        }));
        slot.instance.library.base
    };
    drain_releases(base);
}

fn drain_releases(base: usize) {
    loop {
        let closing = {
            let mut table = defer_lock(&DRIVERS);
            let pending = table
                .for_module(base)
                .find(|s| s.phase == Phase::Open && s.messages == 0 && s.on_release.is_some())
                .map(|s| s.instance.handle);
            pending.and_then(|h| table.begin_close(h))
        };
        let Some(closing) = closing else { return };
        // begin_close claimed the driver and any hidden session exclusively.
        unsafe { closing.finish(0, 0) };
    }
}

pub unsafe extern "win64" fn CloseDriver(handle: HANDLE, p1: isize, p2: isize) -> isize {
    let closing = defer_lock(&DRIVERS).begin_close(handle as usize);
    let Some(closing) = closing else { return 0 };
    let base = closing.instance.library.base;
    closing.finish(p1, p2);
    drain_releases(base);
    1
}

pub unsafe extern "win64" fn GetDriverFlags(handle: HANDLE) -> u32 {
    if defer_lock(&DRIVERS).entries.contains_key(&(handle as usize)) {
        GDF_EXIST
    } else {
        0
    }
}

pub unsafe extern "win64" fn GetDriverModuleHandle(handle: HANDLE) -> HMODULE {
    defer_lock(&DRIVERS).entries.get(&(handle as usize)).map_or(null_mut(), |s| s.instance.library.base as HMODULE)
}

// Wine winmm.spec explicitly forwards these five Drv* names locally.
pub use self::{
    CloseDriver as DrvClose, GetDriverModuleHandle as DrvGetModuleHandle, OpenDriver as DrvOpen,
    OpenDriverA as DrvOpenA, SendDriverMessage as DrvSendMessage,
};

#[cfg(test)]
pub(super) unsafe fn open_test_driver(module: usize, entry: usize, parameter: isize) -> HANDLE {
    // Borrow an in-memory test callback through the ordinary driver lifecycle.
    // There is no PE loader reference to release for this fixture.
    struct Fixture {
        module: usize,
        entry: usize,
    }
    impl DriverLoader for Fixture {
        fn load(&self, _: &str) -> Option<usize> {
            (self.module != 0).then_some(self.module)
        }
        fn entry(&self, _: usize) -> Option<usize> {
            Some(self.entry)
        }
        fn free(_: usize) {}
    }
    try_open(&Fixture { module, entry }, "fixture.drv", parameter).map_or(null_mut(), |h| h as HANDLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use std::cell::RefCell;
    use std::ptr::null;

    const BASE: usize = 0x2_0010_0000;
    const ID: usize = 0xa_b000_0000;
    const USER: u32 = 0x4000;
    const RESULT: isize = 0x1_abcd_ef98;
    static SERIAL: Mutex<()> = Mutex::new(());

    #[derive(Debug)]
    struct Event {
        id: usize,
        handle: usize,
        flags: u32,
        module: usize,
        msg: u32,
        p1: isize,
        p2: isize,
        text: Option<String>,
    }

    #[derive(Default)]
    struct Trace {
        loads: usize,
        frees: usize,
        opens: usize,
        events: Vec<Event>,
        fail_load: bool,
        fail_open: usize,
        missing_proc: bool,
        close_in_callback: Option<isize>,
        release_on_open: Option<usize>,
        release_on_close: Option<usize>,
        released: Vec<usize>,
    }

    thread_local! { static TRACE: RefCell<Trace> = RefCell::default(); }

    struct Fixture;

    impl DriverLoader for Fixture {
        fn load(&self, file: &str) -> Option<usize> {
            if !matches!(file, "fixture.drv" | "test driver.drv") {
                return None;
            }
            TRACE.with_borrow_mut(|t| t.loads += 1);
            Some(BASE)
        }

        fn entry(&self, _module: usize) -> Option<usize> {
            TRACE.with_borrow(|t| (!t.missing_proc).then_some(driver as *const () as usize))
        }

        fn free(_module: usize) {
            // Re-enter from unload just as DLL_PROCESS_DETACH may.
            unsafe {
                GetDriverFlags(null_mut());
            }
            TRACE.with_borrow_mut(|t| t.frees += 1);
        }
    }

    unsafe extern "win64" fn driver(id: usize, handle: HANDLE, msg: u32, p1: isize, p2: isize) -> isize {
        let event = Event {
            id,
            handle: handle as usize,
            flags: GetDriverFlags(handle),
            module: DrvGetModuleHandle(handle) as usize,
            msg,
            p1,
            p2,
            text: (msg == DRV_OPEN && p1 != 0).then(|| read_wide_z(p1 as *const u16, 128)),
        };
        TRACE.with_borrow_mut(|t| t.events.push(event));
        let release = TRACE.with_borrow_mut(|t| match msg {
            DRV_OPEN => t.release_on_open.take(),
            DRV_CLOSE => t.release_on_close.take(),
            _ => None,
        });
        if let Some(h) = release {
            release_driver(h as HANDLE, move || {
                // Reentrant lookups must see a retired handle, outside DRIVERS.
                let status = GetDriverFlags(h as HANDLE);
                TRACE.with_borrow_mut(|t| t.released.push(if status == 0 { h } else { 0 }));
            });
        }
        match msg {
            DRV_LOAD => TRACE.with_borrow(|t| (!t.fail_load) as isize),
            DRV_OPEN => TRACE.with_borrow_mut(|t| {
                t.opens += 1;
                if t.opens == t.fail_open {
                    0
                } else {
                    (ID + t.opens) as isize
                }
            }),
            USER => {
                let closed = DrvClose(handle, 0, 0);
                TRACE.with_borrow_mut(|t| t.close_in_callback = Some(closed));
                DrvSendMessage(handle, USER + 1, p2, p1)
            }
            _ if msg == USER + 1 => RESULT,
            _ => 1,
        }
    }

    fn finish(expected: &[u32]) -> Trace {
        let t = TRACE.take();
        assert_eq!(t.loads, t.frees, "{:?}", t.events);
        assert_eq!(t.events.iter().map(|e| e.msg).collect::<Vec<_>>(), expected);
        assert!(t.events.iter().all(|e| e.flags == GDF_EXIST && e.module == BASE));
        assert!(defer_lock(&DRIVERS).for_module(BASE).next().is_none());
        t
    }

    #[test]
    fn session_opens_once_and_last_close_releases_hidden_driver() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let a = open(&Fixture, "\"test driver.drv\"   設定 one", None, 0x8_0000_0034);
            let b = open(&Fixture, "fixture.drv", None, 17);
            assert!(!a.is_null() && !b.is_null() && a != b);
            assert_eq!(GetDriverModuleHandle(a) as usize, BASE);
            assert_eq!(GetDriverFlags(b), GDF_EXIST);
            assert_eq!(with_driver_module(a, |base| (base, CloseDriver(a, 0, 0))), Some((BASE, 0)));
            assert_eq!(SendDriverMessage(a, USER, -18, 0x1_0000_00fe), RESULT);
            assert_eq!(CloseDriver(a, 19, -77), 1);
            assert_eq!(CloseDriver(a, 0, 0), 0);
            assert!(DrvGetModuleHandle(a).is_null());
            assert_eq!(with_driver_module(a, |_| 42), None);
            assert_eq!(DrvSendMessage(a, USER, 0, 0), 0);
            assert_eq!(GetDriverFlags(a), 0);
            assert_eq!(DrvClose(b, -1, 3), 1);
            let t = finish(&[
                DRV_LOAD,
                DRV_ENABLE,
                DRV_OPEN,
                DRV_OPEN,
                DRV_OPEN,
                USER,
                USER + 1,
                DRV_CLOSE,
                DRV_CLOSE,
                DRV_CLOSE,
                DRV_DISABLE,
                DRV_FREE,
            ]);
            assert_eq!(t.loads, 3);
            assert_eq!(t.close_in_callback, Some(0));
            let e = &t.events;
            assert_eq!(e[0].id, 0);
            assert_eq!(e[2].text.as_deref(), Some("設定 one"));
            assert_eq!(e[2].p2, 0);
            assert_eq!((e[3].handle, e[3].p1, e[3].p2), (a as usize, 0, 0x8_0000_0034));
            assert_eq!((e[4].handle, e[4].p2), (b as usize, 17));
            assert_eq!((e[5].id, e[5].p1, e[5].p2), (ID + 2, -18, 0x1_0000_00fe));
            assert_eq!((e[6].id, e[6].p1, e[6].p2), (ID + 2, 0x1_0000_00fe, -18));
            assert_eq!((e[7].id, e[7].p1, e[7].p2), (ID + 2, 19, -77));
            assert_eq!(e[8].id, ID + 3);
            assert!(e[9..].iter().all(|ev| ev.id == ID + 1 && ev.handle == e[0].handle));
        }
    }

    #[test]
    fn internal_release_waits_for_overlapping_module_transitions() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            TRACE.take();
            let first = try_open(&Fixture, "fixture.drv", 0).unwrap();
            TRACE.with_borrow_mut(|t| t.release_on_open = Some(first));
            let second = try_open(&Fixture, "fixture.drv", 0).unwrap();
            assert_eq!(GetDriverFlags(first as HANDLE), 0);
            let third = try_open(&Fixture, "fixture.drv", 0).unwrap();
            TRACE.with_borrow_mut(|t| t.release_on_close = Some(second));
            assert_eq!(CloseDriver(third as HANDLE, -7, 13), 1);
            let t = finish(&[
                DRV_LOAD,
                DRV_ENABLE,
                DRV_OPEN,
                DRV_OPEN,
                DRV_CLOSE,
                DRV_OPEN,
                DRV_CLOSE,
                DRV_CLOSE,
                DRV_DISABLE,
                DRV_FREE,
            ]);
            assert_eq!(t.released, [first, second]);
            assert_eq!(t.events[4].handle, first);
            assert_eq!((t.events[6].handle, t.events[6].p1, t.events[6].p2), (third, -7, 13));
            assert_eq!(t.events[7].handle, second);
        }
    }

    #[test]
    fn load_and_open_failures_unwind_without_leaking_handles_or_references() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            TRACE.with_borrow_mut(|t| t.missing_proc = true);
            assert!(try_open(&Fixture, "fixture.drv", 0).is_none());
            assert_eq!(finish(&[]).loads, 1);

            TRACE.with_borrow_mut(|t| t.fail_load = true);
            assert!(try_open(&Fixture, "fixture.drv", 0).is_none());
            assert_eq!(finish(&[DRV_LOAD]).loads, 1);

            TRACE.with_borrow_mut(|t| t.fail_open = 1);
            assert!(try_open(&Fixture, "fixture.drv", 0).is_none());
            finish(&[DRV_LOAD, DRV_ENABLE, DRV_OPEN, DRV_DISABLE, DRV_FREE]);

            TRACE.with_borrow_mut(|t| t.fail_open = 2);
            assert!(try_open(&Fixture, "fixture.drv", 1).is_none());
            let failed = finish(&[DRV_LOAD, DRV_ENABLE, DRV_OPEN, DRV_OPEN, DRV_CLOSE, DRV_DISABLE, DRV_FREE]);
            assert_eq!(failed.loads, 2);
            assert_eq!(failed.events[4].id, ID + 1);
            assert_eq!(GetDriverFlags(failed.events[3].handle as HANDLE), 0);

            let a = try_open(&Fixture, "fixture.drv", 0).unwrap() as HANDLE;
            TRACE.with_borrow_mut(|t| t.fail_open = 2);
            assert!(try_open(&Fixture, "fixture.drv", 0).is_none());
            assert_eq!(GetDriverFlags(a), GDF_EXIST);
            assert_eq!(CloseDriver(a, 0, 0), 1);
            finish(&[DRV_LOAD, DRV_ENABLE, DRV_OPEN, DRV_OPEN, DRV_CLOSE, DRV_DISABLE, DRV_FREE]);
        }
    }

    #[test]
    fn unaligned_configuration_and_cross_thread_driver_pins() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let command = "fixture.drv réglage 設定";
            for wide in [false, true] {
                let mut raw = vec![0xcd];
                if wide {
                    raw.extend(to_wide_z(command).into_iter().flat_map(u16::to_le_bytes));
                } else {
                    raw.extend_from_slice(command.as_bytes());
                    raw.push(0);
                }
                let h = open_encoded(&Fixture, raw.as_ptr().add(1) as usize, 0, 0, wide);
                assert!(!h.is_null());
                let numeric = h as usize;
                let pinned = with_driver_module(h, |base| {
                    let closed = std::thread::spawn(move || CloseDriver(numeric as HANDLE, 0, 0)).join().unwrap();
                    (base, closed)
                });
                assert_eq!(pinned, Some((BASE, 0)));
                assert_eq!(CloseDriver(h, 0, 0), 1);
                let trace = finish(&[DRV_LOAD, DRV_ENABLE, DRV_OPEN, DRV_CLOSE, DRV_DISABLE, DRV_FREE]);
                assert_eq!(trace.events[2].text.as_deref(), Some("réglage 設定"));
            }
        }
    }

    #[test]
    fn bogus_handles_and_malformed_names_do_not_dispatch() {
        unsafe {
            assert!(OpenDriver(null(), null(), 0).is_null());
            assert!(OpenDriver(usize::MAX as *const u16, null(), 0).is_null());
            assert!(OpenDriverA(b"fixture.drv\0".as_ptr(), usize::MAX as *const u8, 0).is_null());
            assert!(OpenDriverA(vec![b'x'; 32768].as_ptr(), null(), 0).is_null());
            assert!(OpenDriverA(b"\0".as_ptr(), null(), 0).is_null());
            assert!(command_parts("\"bad").is_none());
            assert!(command_parts("\"bad\"extra").is_none());
            assert!(command_parts("\t").is_none());
            assert!(open_test_driver(0x4_0010_0000, 0, 0).is_null());
            let bogus = usize::MAX as HANDLE;
            assert_eq!(DrvClose(bogus, 0, 0), 0);
            assert_eq!(GetDriverFlags(bogus), 0);
            assert!(GetDriverModuleHandle(bogus).is_null());
            assert_eq!(DrvSendMessage(bogus, 0, 0, 0), 0);
            assert_eq!(send_checked(bogus, 0, 0, 0), None);
        }
    }

    #[test]
    fn driver_exports_and_local_aliases_resolve_to_typed_functions() {
        macro_rules! check {
            ($f:ident, $ty:ty $(, $alias:ident)?) => {{
                let func: $ty = $f;
                let address = Some(func as *const ());
                assert_eq!(crate::lookup("winmm.dll", stringify!($f)), address);
                $(
                    let alias: $ty = $alias;
                    assert_eq!(Some(alias as *const ()), address);
                    assert_eq!(crate::lookup("winmm.dll", stringify!($alias)), address);
                )?
            }};
        }
        check!(OpenDriver, unsafe extern "win64" fn(*const u16, *const u16, isize) -> HANDLE, DrvOpen);
        check!(OpenDriverA, unsafe extern "win64" fn(*const u8, *const u8, isize) -> HANDLE, DrvOpenA);
        check!(CloseDriver, unsafe extern "win64" fn(HANDLE, isize, isize) -> isize, DrvClose);
        check!(SendDriverMessage, unsafe extern "win64" fn(HANDLE, u32, isize, isize) -> isize, DrvSendMessage);
        check!(GetDriverFlags, unsafe extern "win64" fn(HANDLE) -> u32);
        check!(GetDriverModuleHandle, unsafe extern "win64" fn(HANDLE) -> HMODULE, DrvGetModuleHandle);
    }
}
