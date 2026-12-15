//! Window station and desktop object operations. Adapted from Wine 12.0-rc2
//! dlls/user32/winstation.c, dlls/win32u/winstation.c, server/winstation.c
//! and include/winuser.h. Copyright 2002, 2005 Alexandre Julliard.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! The runtime has one interactive station and one desktop hosting windows.
//! Other named objects exist in this process and can be opened and enumerated.
//! They cannot receive windows or input without a separate compositor.

use super::{UOI_FLAGS, UOI_HEAPSIZE, UOI_IO, UOI_NAME, UOI_TYPE, UOI_USER_SID, WSF_VISIBLE};
use crate::handles::{self, KObject, HANDLE_FLAG_INHERIT, HANDLE_FLAG_PROTECT_FROM_CLOSE};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, TRUE};
use crate::user32::{guest, message, window, LPARAM};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

mod security;
pub use security::{GetUserObjectSecurity, SetUserObjectSecurity};

const ERROR_BUSY: u32 = 170;
const ERROR_BAD_PATHNAME: u32 = 161;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const STATION_ALL: u32 = 0x000f_037f;
const DESKTOP_ALL: u32 = 0x000f_01ff;
const WINSTA_ENUMDESKTOPS: u32 = 1;
const WINSTA_CREATEDESKTOP: u32 = 8;
const DESKTOP_READOBJECTS: u32 = 1;
const DESKTOP_WRITEOBJECTS: u32 = 0x80;
const DESKTOP_SWITCHDESKTOP: u32 = 0x100;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    Open,
    Create,
    OpenIf,
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Station,
    Desktop(usize),
}

/// Desktop objects retain their station even after its last direct handle
/// closes. The namespace itself only holds weak references.
struct Object {
    name: String,
    station: Option<Arc<Object>>,
    interactive: bool,
    locked: AtomicBool,
    security: security::Descriptor,
}

impl Object {
    fn kind(&self) -> &'static str {
        if self.station.is_some() {
            "Desktop"
        } else {
            "WindowStation"
        }
    }

    fn flags(&self) -> u32 {
        if self.station.is_none() && self.interactive {
            WSF_VISIBLE
        } else {
            0
        }
    }

    fn child_of(&self, station: Option<&Arc<Object>>) -> bool {
        match (&self.station, station) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// DuplicateHandle shares the OpenObject but does not copy a selection. More
/// than one duplicate can be assigned, including on different threads.
/// Writers are serialized by the namespace mutex. KObject::can_close runs
/// under the kernel handle table lock and must never wait for that mutex.
#[derive(Default)]
struct Pins {
    handles: [AtomicUsize; 4],
    next: OnceLock<Box<Pins>>,
}

impl Pins {
    fn contains(&self, h: usize) -> bool {
        let mut block = self;
        loop {
            if block.handles.iter().any(|v| v.load(Ordering::Acquire) == h) {
                return true;
            }
            let Some(next) = block.next.get() else {
                return false;
            };
            block = next;
        }
    }

    fn add(&self, h: usize) {
        let mut block = self;
        loop {
            if let Some(v) = block
                .handles
                .iter()
                .find(|v| v.load(Ordering::Relaxed) == 0)
            {
                v.store(h, Ordering::Release);
                return;
            }
            block = block.next.get_or_init(Box::default);
        }
    }

    fn remove(&self, h: usize) {
        let mut block = self;
        loop {
            if let Some(v) = block
                .handles
                .iter()
                .find(|v| v.load(Ordering::Relaxed) == h)
            {
                v.store(0, Ordering::Release);
                return;
            }
            let Some(next) = block.next.get() else {
                return;
            };
            block = next;
        }
    }
}

struct OpenObject {
    object: Arc<Object>,
    access: u32,
    pins: Pins,
}

pub(super) fn is_station(handle: usize) -> bool {
    lookup(handle, false).is_ok()
}

pub(crate) fn is_station_or_desktop(handle: usize) -> bool {
    handles::get_as::<OpenObject>(handle as HANDLE).is_some()
}

impl KObject for OpenObject {
    fn type_name(&self) -> &'static str {
        self.object.kind()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn can_close(&self, handle: HANDLE) -> bool {
        !self.pins.contains(handle as usize)
    }
}

fn insert(object: Arc<Object>, access: u32, flags: u32) -> usize {
    handles::insert_with_flags(
        Arc::new(OpenObject {
            object,
            access,
            pins: Pins::default(),
        }),
        flags,
    ) as usize
}

fn initial(object: Arc<Object>, access: u32) -> (usize, Arc<OpenObject>) {
    let entry = Arc::new(OpenObject {
        object,
        access,
        pins: Pins::default(),
    });
    let h = handles::insert_with_flags(entry.clone(), HANDLE_FLAG_PROTECT_FROM_CLOSE) as usize;
    entry.pins.add(h);
    handles::set_flags(h as HANDLE, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0);
    (h, entry)
}

fn lookup(h: usize, desktop: bool) -> Result<Arc<OpenObject>, u32> {
    handles::get_as::<OpenObject>(h as HANDLE)
        .filter(|o| o.object.station.is_some() == desktop)
        .ok_or(err::ERROR_INVALID_HANDLE)
}

struct Namespace {
    objects: Vec<Weak<Object>>,
    process_station: usize,
    default_desktop: usize,
    default_desktop_id: u64,
    threads: HashMap<u32, usize>,
    pinned: HashMap<usize, Arc<OpenObject>>,
}

impl Namespace {
    fn new() -> Self {
        let station = Arc::new(Object {
            name: "WinSta0".to_owned(),
            locked: AtomicBool::new(false),
            station: None,
            interactive: true,
            security: Default::default(),
        });
        let desktop = Arc::new(Object {
            name: "Default".to_owned(),
            locked: AtomicBool::new(false),
            station: Some(station.clone()),
            interactive: true,
            security: Default::default(),
        });
        let objects = vec![Arc::downgrade(&station), Arc::downgrade(&desktop)];
        let (process_station, station) = initial(station, STATION_ALL);
        let (default_desktop, desktop) = initial(desktop, DESKTOP_ALL);
        // xxxCreateDesktopEx2 (19041, 115fd2..116031): opaque high word
        // and desktop creation serial. Default is the first and only input
        // desktop. Use a keyed guest identity, never a host pointer.
        use std::hash::BuildHasher;
        let cookie = std::collections::hash_map::RandomState::new().hash_one(default_desktop);
        Self {
            objects,
            process_station,
            default_desktop,
            default_desktop_id: (cookie << 32) | 1,
            threads: HashMap::new(),
            pinned: HashMap::from([(process_station, station), (default_desktop, desktop)]),
        }
    }

    fn active(&self, h: usize) -> bool {
        self.process_station == h
            || self.default_desktop == h
            || self.threads.values().any(|&v| v == h)
    }

    fn protect(&mut self, h: usize, obj: Arc<OpenObject>) -> Result<(), u32> {
        if !self.pinned.contains_key(&h) {
            obj.pins.add(h);
            // A close might already have checked can_close before this pin
            // was published. Synchronize under the table writer lock without
            // changing flags. If that close won the race, roll the pin back.
            if !handles::set_flags(h as HANDLE, 0, 0) {
                obj.pins.remove(h);
                return Err(err::ERROR_INVALID_HANDLE);
            }
            self.pinned.insert(h, obj);
        }
        Ok(())
    }

    fn release(&mut self, h: usize) {
        if !self.active(h) {
            if let Some(o) = self.pinned.remove(&h) {
                o.pins.remove(h);
            }
        }
    }

    fn detach(&mut self, tid: u32) {
        if let Some(previous) = self.threads.remove(&tid) {
            self.release(previous);
        }
    }

    fn live_objects(&mut self) -> impl Iterator<Item = Arc<Object>> + '_ {
        self.objects.retain(|entry| entry.strong_count() != 0);
        self.objects.iter().filter_map(Weak::upgrade)
    }

    fn station(&self, root: usize) -> Result<Arc<OpenObject>, u32> {
        lookup(
            if root == 0 {
                self.process_station
            } else {
                root
            },
            false,
        )
    }
}

static NAMESPACE: OnceLock<Mutex<Namespace>> = OnceLock::new();

fn namespace() -> MutexGuard<'static, Namespace> {
    NAMESPACE
        .get_or_init(|| Mutex::new(Namespace::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct AssignedDesktop(u32);

impl Drop for AssignedDesktop {
    fn drop(&mut self) {
        namespace().detach(self.0);
    }
}

thread_local! {
    static ASSIGNED: AssignedDesktop = AssignedDesktop(crate::teb::thread_id());
}

fn fail(code: u32) -> usize {
    crate::teb::set_last_error(code);
    0
}

fn as_bool(r: Result<(), u32>) -> BOOL {
    match r {
        Ok(()) => TRUE,
        Err(code) => fail(code) as BOOL,
    }
}

fn generic_mapping(desktop: bool) -> [u32; 4] {
    // Wine server/winstation.c generic mappings.
    if desktop {
        [0x0002_0041, 0x0002_00be, 0x0002_0100, DESKTOP_ALL]
    } else {
        [0x0002_0303, 0x0002_001c, 0x0002_0060, STATION_ALL]
    }
}

fn requested_access(access: u32, desktop: bool) -> Result<u32, u32> {
    let [read, write, execute, all] = generic_mapping(desktop);
    if access
        & !(all | GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED)
        != 0
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut result = access & (all | MAXIMUM_ALLOWED);
    for (mask, mapped) in [
        (GENERIC_READ, read),
        (GENERIC_WRITE, write),
        (GENERIC_EXECUTE, execute),
        (GENERIC_ALL, all),
    ] {
        if access & mask != 0 {
            result |= mapped;
        }
    }
    Ok(result)
}

fn resolve(
    name: &str,
    target: Target,
    request: Request,
    insensitive: bool,
    access: u32,
) -> Result<(Arc<Object>, u32), u32> {
    if name.is_empty() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if name.contains(['\\', '\0']) {
        return Err(ERROR_BAD_PATHNAME);
    }
    if name.encode_utf16().count() >= 260 {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let desktop = matches!(target, Target::Desktop(_));
    let mut granted = requested_access(access, desktop)?;
    let mut ns = namespace();
    let parent = match target {
        Target::Station => None,
        Target::Desktop(root) => {
            let station = ns.station(root)?;
            if request != Request::Open && station.access & WINSTA_CREATEDESKTOP == 0 {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            if request == Request::Open {
                granted |= DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS;
            }
            Some(station.object.clone())
        }
    };
    let key = insensitive.then(|| name.to_lowercase());
    let found = ns.live_objects().find(|o| {
        o.child_of(parent.as_ref())
            && (o.name == name || key.as_ref().is_some_and(|k| o.name.to_lowercase() == *k))
    });
    match (found, request) {
        (Some(_), Request::Create) => Err(err::ERROR_ALREADY_EXISTS),
        (Some(obj), _) => {
            drop(ns);
            let rights = obj.security.allowed(granted, desktop)?;
            Ok((obj, rights))
        }
        (None, Request::Open) => Err(err::ERROR_FILE_NOT_FOUND),
        (None, _) => {
            let obj = Arc::new(Object {
                name: name.to_owned(),
                station: parent,
                interactive: false,
                locked: AtomicBool::new(false),
                security: Default::default(),
            });
            if granted & MAXIMUM_ALLOWED != 0 {
                granted = generic_mapping(desktop)[3];
            }
            ns.objects.push(Arc::downgrade(&obj));
            Ok((obj, granted))
        }
    }
}

pub(crate) fn open(
    name: &str,
    target: Target,
    request: Request,
    insensitive: bool,
    inherit: bool,
    access: u32,
) -> usize {
    match resolve(name, target, request, insensitive, access) {
        Ok((object, granted)) => insert(
            object,
            granted,
            if inherit { HANDLE_FLAG_INHERIT } else { 0 },
        ),
        Err(code) => fail(code),
    }
}

pub(crate) fn on_interactive_station() -> bool {
    namespace().station(0).is_ok_and(|s| s.object.interactive)
}

/// Only the interactive desktop has a composited root and a shell.
pub(crate) fn input_desktop_id() -> Option<u64> {
    let tid = crate::teb::thread_id();
    let ns = namespace();
    let current = ns.threads.get(&tid).copied().unwrap_or(ns.default_desktop);
    (ns.pinned.get(&current)?.object.interactive
        && ns.pinned.get(&ns.process_station)?.object.interactive)
        .then_some(ns.default_desktop_id)
}

pub(crate) fn on_input_desktop() -> bool {
    input_desktop_id().is_some()
}

pub(crate) fn names(station: usize) -> Result<Vec<String>, u32> {
    let mut ns = namespace();
    let parent = if station != 0 {
        let o = ns.station(station)?;
        if o.access & WINSTA_ENUMDESKTOPS == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Some(o.object.clone())
    } else {
        None
    };
    let result = ns
        .live_objects()
        .filter(|o| o.child_of(parent.as_ref()))
        .map(|o| o.name.clone())
        .collect();
    Ok(result)
}

/// An inactive desktop is valid but has no windows in this runtime.
pub(crate) fn desktop_has_windows(h: usize) -> Result<bool, u32> {
    let obj = lookup(h, true)?;
    if obj.access & DESKTOP_READOBJECTS == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(obj.object.interactive)
}

unsafe fn input_name(name: *const u8, ansi: bool) -> Result<String, u32> {
    if name.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    guest::text(name, ansi, if ansi { 4 * 260 } else { 261 }).ok_or(ERROR_FILENAME_EXCED_RANGE)
}

/// Empty Win32 station names use the process token's logon session, never
/// the thread impersonation token. This expands names before the NT lookup.
unsafe fn station_name(name: *const u8, ansi: bool) -> Result<String, u32> {
    if !name.is_null() {
        let name = input_name(name, ansi)?;
        if !name.is_empty() {
            return Ok(name);
        }
    }
    const TOKEN_STATISTICS: u32 = 10;
    let mut stats = [0u64; 7];
    let mut size = 0;
    if crate::advapi32::GetTokenInformation(
        (-4isize) as HANDLE,
        TOKEN_STATISTICS,
        stats.as_mut_ptr().cast(),
        56,
        &mut size,
    ) == FALSE
    {
        return Err(crate::teb::last_error());
    }
    if size < 16 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let auth = stats[1];
    Ok(format!("Service-0x{:x}-{:x}$", auth >> 32, auth as u32))
}

/// Resolve just the Win64 SECURITY_ATTRIBUTES inheritance option. Reject
/// caller-supplied security descriptors before touching the namespace.
unsafe fn inheritance(sa: *const u8) -> Result<bool, u32> {
    if sa.is_null() {
        return Ok(false);
    }
    if !guest::valid(sa as usize, 24, false) || sa.cast::<u32>().read_unaligned() != 24 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if sa.add(8).cast::<usize>().read_unaligned() != 0 {
        log::warn!(
            "CreateDesktop/CreateWindowStation: custom security descriptors are unavailable"
        );
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(sa.add(16).cast::<BOOL>().read_unaligned() != FALSE)
}

unsafe fn create_station(
    name: *const u8,
    ansi: bool,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    const CWF_CREATE_ONLY: u32 = 1;
    let request = match flags {
        0 => Request::OpenIf,
        CWF_CREATE_ONLY => Request::Create,
        _ => return fail(err::ERROR_INVALID_PARAMETER),
    };
    match (station_name(name, ansi), inheritance(sa)) {
        (Ok(name), Ok(inherit)) => open(&name, Target::Station, request, true, inherit, access),
        (Err(e), _) | (_, Err(e)) => fail(e),
    }
}

pub unsafe extern "win64" fn CreateWindowStationW(
    name: LPCWSTR,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    create_station(name.cast(), false, flags, access, sa)
}

pub unsafe extern "win64" fn CreateWindowStationA(
    name: LPCSTR,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    create_station(name.cast(), true, flags, access, sa)
}

unsafe fn open_named(
    name: *const u8,
    ansi: bool,
    target: Target,
    inherit: BOOL,
    access: u32,
) -> usize {
    let name = match target {
        Target::Station => station_name(name, ansi),
        Target::Desktop(_) => input_name(name, ansi),
    };
    match name {
        Ok(name) => open(&name, target, Request::Open, true, inherit != FALSE, access),
        Err(e) => fail(e),
    }
}

pub unsafe extern "win64" fn OpenWindowStationW(
    name: LPCWSTR,
    inherit: BOOL,
    access: u32,
) -> usize {
    open_named(name.cast(), false, Target::Station, inherit, access)
}

pub unsafe extern "win64" fn OpenWindowStationA(name: LPCSTR, inherit: BOOL, access: u32) -> usize {
    open_named(name.cast(), true, Target::Station, inherit, access)
}

fn desktop_flags(api: &str, flags: u32) -> Result<(), u32> {
    const DF_ALLOWOTHERACCOUNTHOOK: u32 = 1;
    match flags {
        0 => Ok(()),
        DF_ALLOWOTHERACCOUNTHOOK => {
            log::warn!("{api}: cross-account desktop hooks are unavailable");
            Err(err::ERROR_NOT_SUPPORTED)
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

unsafe fn create_desktop(
    name: *const u8,
    ansi: bool,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    if let Err(e) = desktop_flags("CreateDesktop", flags) {
        return fail(e);
    }
    match (input_name(name, ansi), inheritance(sa)) {
        (Ok(name), Ok(inherit)) => open(
            &name,
            Target::Desktop(0),
            Request::OpenIf,
            true,
            inherit,
            access,
        ),
        (Err(e), _) | (_, Err(e)) => fail(e),
    }
}

pub unsafe extern "win64" fn CreateDesktopW(
    name: LPCWSTR,
    device: LPCWSTR,
    mode: *const u8,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    if !device.is_null() || !mode.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    create_desktop(name.cast(), false, flags, access, sa)
}

pub unsafe extern "win64" fn CreateDesktopA(
    name: LPCSTR,
    device: LPCSTR,
    mode: *const u8,
    flags: u32,
    access: u32,
    sa: *const u8,
) -> usize {
    if !device.is_null() || !mode.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    create_desktop(name.cast(), true, flags, access, sa)
}

pub unsafe extern "win64" fn OpenDesktopW(
    name: LPCWSTR,
    flags: u32,
    inherit: BOOL,
    access: u32,
) -> usize {
    if let Err(e) = desktop_flags("OpenDesktopW", flags) {
        return fail(e);
    }
    open_named(name.cast(), false, Target::Desktop(0), inherit, access)
}

pub unsafe extern "win64" fn OpenDesktopA(
    name: LPCSTR,
    flags: u32,
    inherit: BOOL,
    access: u32,
) -> usize {
    if let Err(e) = desktop_flags("OpenDesktopA", flags) {
        return fail(e);
    }
    open_named(name.cast(), true, Target::Desktop(0), inherit, access)
}

pub unsafe extern "win64" fn OpenInputDesktop(flags: u32, inherit: BOOL, access: u32) -> usize {
    if let Err(e) = desktop_flags("OpenInputDesktop", flags) {
        return fail(e);
    }
    let ns = namespace();
    let Ok(station) = ns.station(0) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    if !station.object.interactive {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let Ok(desktop) = lookup(ns.default_desktop, true) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    drop(ns);
    let rights = requested_access(access, true).and_then(|mask| {
        desktop.object.security.allowed(mask | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS, true)
    });
    match rights {
        Ok(granted) => insert(
            desktop.object.clone(),
            granted,
            if inherit != FALSE {
                HANDLE_FLAG_INHERIT
            } else {
                0
            },
        ),
        Err(code) => fail(code),
    }
}

fn close(h: usize, desktop: bool) -> Result<(), u32> {
    let ns = namespace();
    lookup(h, desktop)?;
    if ns.active(h) {
        return Err(if desktop {
            ERROR_BUSY
        } else {
            err::ERROR_ACCESS_DENIED
        });
    }
    if !handles::close(h as HANDLE) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

pub unsafe extern "win64" fn CloseWindowStation(h: usize) -> BOOL {
    as_bool(close(h, false))
}

pub unsafe extern "win64" fn CloseDesktop(h: usize) -> BOOL {
    as_bool(close(h, true))
}

pub unsafe extern "win64" fn GetProcessWindowStation() -> usize {
    namespace().process_station
}

fn select_station(h: usize) -> Result<(), u32> {
    let mut ns = namespace();
    let station = lookup(h, false)?;
    ns.protect(h, station)?;
    let previous = std::mem::replace(&mut ns.process_station, h);
    ns.release(previous);
    Ok(())
}

pub unsafe extern "win64" fn SetProcessWindowStation(h: usize) -> BOOL {
    as_bool(select_station(h))
}

fn known_thread(tid: u32) -> bool {
    crate::thread::find_by_tid(tid).is_some()
        || message::queue_of(tid).is_some()
        || !window::windows_of_thread(tid).is_empty()
}

/// Compare objects rather than handle values. Two independent opens, or
/// selected duplicates, can refer to a single desktop. Never hold the
/// namespace lock while asking the thread, window or queue registries.
pub(crate) fn same_desktop(a: u32, b: u32) -> bool {
    if a == 0 || b == 0 {
        return false;
    }
    let current = crate::teb::thread_id();
    let known_a = a == current || known_thread(a);
    let known_b = b == current || known_thread(b);
    compare_desktops(a, known_a, b, known_b)
}

/// Caller holds the window table and has already established that the
/// recipient owns a live window. Avoid recursively reading the table when
/// the thread and message queue have already detached.
pub(in crate::user32) fn on_callers_desktop(owner: u32) -> bool {
    let current = crate::teb::thread_id();
    current != 0 && owner != 0 && compare_desktops(current, true, owner, true)
}

fn compare_desktops(a: u32, known_a: bool, b: u32, known_b: bool) -> bool {
    let ns = namespace();
    let object = |tid, known: bool| {
        let h = ns
            .threads
            .get(&tid)
            .copied()
            .or_else(|| known.then_some(ns.default_desktop))?;
        ns.pinned.get(&h).map(|entry| &entry.object)
    };
    match (object(a, known_a), object(b, known_b)) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

pub unsafe extern "win64" fn GetThreadDesktop(thread: u32) -> usize {
    let current = crate::teb::thread_id();
    let tid = if thread == 0 { current } else { thread };
    {
        let ns = namespace();
        if let Some(&h) = ns.threads.get(&tid) {
            return h;
        }
        if tid == current {
            return ns.default_desktop;
        }
    }
    if known_thread(tid) {
        return namespace().default_desktop;
    }
    fail(err::ERROR_INVALID_PARAMETER)
}

fn select_desktop(h: usize) -> Result<(), u32> {
    let tid = crate::teb::thread_id();
    let mut ns = namespace();
    let desktop = lookup(h, true)?;
    let station = ns.station(0)?;
    if !desktop.object.child_of(Some(&station.object)) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !desktop.object.interactive {
        drop(ns);
        if !window::windows_of_thread(tid).is_empty() {
            return Err(ERROR_BUSY);
        }
        log::warn!("SetThreadDesktop: inactive desktops cannot host windows");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    ns.protect(h, desktop)?;
    let previous = ns.threads.insert(tid, h);
    if let Some(previous) = previous {
        ns.release(previous);
    }
    Ok(())
}

pub unsafe extern "win64" fn SetThreadDesktop(h: usize) -> BOOL {
    ASSIGNED.with(|_| as_bool(select_desktop(h)))
}

pub(in crate::user32) fn set_station_lock(h: usize, lock: bool) -> BOOL {
    as_bool(lookup(h, false).and_then(|entry| {
        const WINSTA_WRITEATTRIBUTES: u32 = 0x10;
        if entry.access & WINSTA_WRITEATTRIBUTES == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        entry.object.locked.store(lock, Ordering::Release);
        Ok(())
    }))
}

fn switch_input(h: usize) -> Result<(), u32> {
    let desktop = lookup(h, true)?;
    let station = namespace().station(0)?;
    if station.object.locked.load(Ordering::Acquire)
        || !desktop.object.child_of(Some(&station.object))
        || desktop.access & DESKTOP_SWITCHDESKTOP == 0
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    // The only supported input target is already active. A different one
    // must not report success while application windows keep receiving input.
    if !desktop.object.interactive {
        log::warn!("SwitchDesktop: inactive desktops cannot receive input");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

pub unsafe extern "win64" fn SwitchDesktop(h: usize) -> BOOL {
    as_bool(switch_input(h))
}

unsafe fn get_info(
    h: usize,
    index: i32,
    out: *mut u8,
    len: u32,
    needed: *mut u32,
    ansi: bool,
) -> Result<(), u32> {
    let Some(entry) = handles::get_as::<OpenObject>(h as HANDLE) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    if !needed.is_null() && !guest::valid(needed as usize, 4, true) {
        return Err(err::ERROR_NOACCESS);
    }
    let object = &entry.object;
    let mut wide_size = None;
    let bytes = match index {
        UOI_FLAGS => {
            let flags = handles::get_flags(h as HANDLE).ok_or(err::ERROR_INVALID_HANDLE)?;
            [flags & HANDLE_FLAG_INHERIT, 0, object.flags()]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        }
        UOI_TYPE | UOI_NAME => {
            let name = if index == UOI_TYPE {
                object.kind()
            } else {
                object.name.as_str()
            };
            if ansi {
                // On short ANSI buffers Windows reports the Unicode size.
                wide_size = Some(2 * (name.encode_utf16().count() + 1));
                name.bytes().chain([0]).collect()
            } else {
                name.encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect()
            }
        }
        UOI_USER_SID => Vec::new(), // No SID is associated with local virtual objects.
        UOI_HEAPSIZE => {
            // Retain the runtime's configured interactive desktop heap size in KiB.
            let kb = if object.station.is_some() && object.interactive {
                20_480u32
            } else {
                0
            };
            kb.to_le_bytes().to_vec()
        }
        UOI_IO => (object.interactive as BOOL).to_le_bytes().to_vec(),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    let short = (len as usize) < bytes.len();
    if !needed.is_null() {
        let size = if short {
            wide_size.unwrap_or(bytes.len())
        } else {
            bytes.len()
        };
        needed.write_unaligned(size as u32);
    }
    if short {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !bytes.is_empty() {
        if !guest::valid(out as usize, bytes.len(), true) {
            return Err(err::ERROR_NOACCESS);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    }
    Ok(())
}

pub unsafe extern "win64" fn GetUserObjectInformationW(
    h: usize,
    index: i32,
    out: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    as_bool(get_info(h, index, out, len, needed, false))
}

pub unsafe extern "win64" fn GetUserObjectInformationA(
    h: usize,
    index: i32,
    out: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    as_bool(get_info(h, index, out, len, needed, true))
}

unsafe fn set_info(h: usize, index: i32, src: *const u8, len: u32) -> Result<(), u32> {
    if index != UOI_FLAGS || len < 12 || src.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(src as usize, 12, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let [inherit, reserved, flags] = src.cast::<[u32; 3]>().read_unaligned();
    if reserved != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let Some(entry) = handles::get_as::<OpenObject>(h as HANDLE) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    // Visibility belongs to the interactive station. Reject cross-account
    // hook changes or attempts to turn another station into the input host.
    if flags != entry.object.flags() {
        log::warn!(
            "SetUserObjectInformation: cannot change {} flags to {flags:#x}",
            entry.object.kind()
        );
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let inherit = if inherit == 0 { 0 } else { HANDLE_FLAG_INHERIT };
    if !handles::set_flags(h as HANDLE, HANDLE_FLAG_INHERIT, inherit) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    Ok(())
}

pub unsafe extern "win64" fn SetUserObjectInformationW(
    h: usize,
    index: i32,
    src: *const u8,
    len: u32,
) -> BOOL {
    as_bool(set_info(h, index, src, len))
}

// The only supported input is USEROBJECTFLAGS, with no encoded strings.
pub use SetUserObjectInformationW as SetUserObjectInformationA;

unsafe fn enumerate(station: usize, callback: usize, param: LPARAM, ansi: bool) -> BOOL {
    if callback <= u16::MAX as usize {
        return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
    }
    // Snapshot names so a callback can open, close or enumerate recursively.
    let names = match names(station) {
        Ok(names) => names,
        Err(code) => return fail(code) as BOOL,
    };
    let mut result = TRUE;
    for name in names {
        let mut bytes = if ansi {
            name.bytes().chain([0]).collect::<Vec<u8>>()
        } else {
            name.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        };
        result = crate::call_guest8(
            callback,
            bytes.as_mut_ptr() as u64,
            param as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if result == FALSE {
            break;
        }
    }
    result
}

pub unsafe extern "win64" fn EnumWindowStationsW(callback: usize, param: LPARAM) -> BOOL {
    enumerate(0, callback, param, false)
}
pub unsafe extern "win64" fn EnumWindowStationsA(callback: usize, param: LPARAM) -> BOOL {
    enumerate(0, callback, param, true)
}
pub unsafe extern "win64" fn EnumDesktopsW(station: usize, callback: usize, param: LPARAM) -> BOOL {
    let station = if station == 0 {
        GetProcessWindowStation()
    } else {
        station
    };
    enumerate(station, callback, param, false)
}
pub unsafe extern "win64" fn EnumDesktopsA(station: usize, callback: usize, param: LPARAM) -> BOOL {
    let station = if station == 0 {
        GetProcessWindowStation()
    } else {
        station
    };
    enumerate(station, callback, param, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    macro_rules! bound {
        ($name:ident($($arg:ty),* $(,)?) -> $ret:ty) => {{
            let api: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
            assert_eq!(
                crate::lookup("user32.dll", stringify!($name)),
                Some(api as *const ()),
                "wrong registration for {}",
                stringify!($name)
            );
        }};
    }

    #[test]
    fn station_entry_points_have_the_win64_signatures() {
        bound!(GetProcessWindowStation() -> usize);
        bound!(SetProcessWindowStation(usize) -> BOOL);
        bound!(OpenWindowStationW(LPCWSTR, BOOL, u32) -> usize);
        bound!(OpenWindowStationA(LPCSTR, BOOL, u32) -> usize);
        bound!(CreateWindowStationW(LPCWSTR, u32, u32, *const u8) -> usize);
        bound!(CreateWindowStationA(LPCSTR, u32, u32, *const u8) -> usize);
        bound!(CloseWindowStation(usize) -> BOOL);
        bound!(EnumWindowStationsA(usize, LPARAM) -> BOOL);
        bound!(EnumWindowStationsW(usize, LPARAM) -> BOOL);
        bound!(GetThreadDesktop(u32) -> usize);
        bound!(SetThreadDesktop(usize) -> BOOL);
        bound!(OpenDesktopW(LPCWSTR, u32, BOOL, u32) -> usize);
        bound!(OpenDesktopA(LPCSTR, u32, BOOL, u32) -> usize);
        bound!(CreateDesktopW(LPCWSTR, LPCWSTR, *const u8, u32, u32, *const u8) -> usize);
        bound!(CreateDesktopA(LPCSTR, LPCSTR, *const u8, u32, u32, *const u8) -> usize);
        bound!(CloseDesktop(usize) -> BOOL);
        bound!(SwitchDesktop(usize) -> BOOL);
        bound!(OpenInputDesktop(u32, BOOL, u32) -> usize);
        bound!(EnumDesktopsA(usize, usize, LPARAM) -> BOOL);
        bound!(EnumDesktopsW(usize, usize, LPARAM) -> BOOL);
        bound!(GetUserObjectInformationA(usize, i32, *mut u8, u32, *mut u32) -> BOOL);
        bound!(GetUserObjectInformationW(usize, i32, *mut u8, u32, *mut u32) -> BOOL);
        bound!(SetUserObjectInformationA(usize, i32, *const u8, u32) -> BOOL);
        bound!(SetUserObjectInformationW(usize, i32, *const u8, u32) -> BOOL);
    }

    #[test]
    fn unnamed_station_tracks_the_process_logon_session() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = CreateWindowStationA(null(), 0, GENERIC_ALL, null());
            assert_ne!(h, 0);
            let other = OpenWindowStationW([0].as_ptr(), FALSE, GENERIC_READ);
            assert_ne!(other, 0);
            let mut name = [0u8; 30];
            assert_eq!(
                GetUserObjectInformationA(other, UOI_NAME, name.as_mut_ptr(), 30, null_mut()),
                TRUE
            );
            let mut stats = [0u32; 14];
            let mut size = 0;
            assert_eq!(
                crate::advapi32::GetTokenInformation(
                    (-4isize) as HANDLE,
                    10,
                    stats.as_mut_ptr().cast(),
                    56,
                    &mut size
                ),
                TRUE
            );
            let expected = format!("Service-0x{:x}-{:x}$\0", stats[3], stats[2]);
            assert_eq!(&name[..expected.len()], expected.as_bytes());
            assert_eq!(
                CreateWindowStationA(name.as_ptr(), 1, GENERIC_ALL, null()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(CloseWindowStation(h), TRUE);
            assert_eq!(CloseWindowStation(other), TRUE);
        }
    }

    #[test]
    fn named_objects_close_independently_and_keep_their_station_alive() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let original = GetProcessWindowStation();
            assert_eq!(CloseWindowStation(original), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(!handles::close(original as HANDLE));
            let name = b"station-object-test\0";
            let mut attributes = [0u8; 26];
            let sa = attributes.as_mut_ptr().add(1);
            sa.cast::<u32>().write_unaligned(24);
            sa.add(16).cast::<u32>().write_unaligned(1);
            let h = CreateWindowStationA(name.as_ptr(), 1, GENERIC_ALL, sa);
            assert_ne!(h, 0);
            assert_eq!(handles::get_flags(h as HANDLE), Some(HANDLE_FLAG_INHERIT));
            assert_eq!(
                CreateWindowStationA(name.as_ptr(), 1, GENERIC_ALL, null()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(CloseDesktop(h), FALSE);
            let uppercase = crate::strings::to_wide_z("STATION-OBJECT-TEST");
            let read = OpenWindowStationW(uppercase.as_ptr(), FALSE, WINSTA_ENUMDESKTOPS);
            assert_ne!(read, 0);
            assert_ne!(h, read);
            assert!(names(read).unwrap().is_empty());
            assert_eq!(SetProcessWindowStation(h), TRUE);
            let selected = GetProcessWindowStation();
            let close_selected = CloseWindowStation(h);
            let close_generic = handles::close(h as HANDLE);
            let no_input = OpenInputDesktop(0, FALSE, DESKTOP_ALL);
            let desktop = CreateDesktopA(
                b"private\0".as_ptr(),
                null(),
                null(),
                0,
                DESKTOP_ALL,
                null(),
            );
            assert_eq!(SetProcessWindowStation(original), TRUE);
            assert_eq!(selected, h);
            assert_eq!((close_selected, close_generic, no_input), (FALSE, false, 0));
            assert_ne!(desktop, 0);
            assert_eq!(names(read).unwrap(), ["private"]);
            assert_eq!(CloseWindowStation(h), TRUE);
            assert_eq!(CloseWindowStation(read), TRUE);
            let reopen = OpenWindowStationW(uppercase.as_ptr(), FALSE, GENERIC_READ);
            assert_ne!(reopen, 0);
            assert_eq!(names(reopen).unwrap(), ["private"]);
            assert_eq!(CloseWindowStation(reopen), TRUE);
            assert_eq!(SetThreadDesktop(desktop), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(CloseDesktop(desktop), TRUE);
            assert_eq!(OpenWindowStationA(name.as_ptr(), FALSE, GENERIC_ALL), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            sa.add(8).cast::<usize>().write_unaligned(1);
            assert_eq!(
                CreateWindowStationW(uppercase.as_ptr(), 0, GENERIC_READ, sa),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn desktop_access_name_encoding_and_inherit_flags_are_per_handle() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let name = crate::strings::to_wide_z("Büro");
            let h = CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null());
            assert_ne!(h, 0);
            let other = OpenDesktopA("büro\0".as_ptr(), 0, TRUE, GENERIC_READ);
            assert_ne!(other, 0);
            assert_ne!(other, h);
            let mut buf = [0x55u8; 14];
            let out = buf.as_mut_ptr().add(1);
            let mut need = 0;
            assert_eq!(
                GetUserObjectInformationA(h, UOI_NAME, null_mut(), 0, &mut need),
                FALSE
            );
            assert_eq!(need, 10);
            assert_eq!(
                GetUserObjectInformationA(h, UOI_NAME, out, 6, &mut need),
                TRUE
            );
            assert_eq!(need, 6);
            assert_eq!(&buf[1..7], "Büro\0".as_bytes());
            assert_eq!(
                GetUserObjectInformationW(other, UOI_FLAGS, out, 12, &mut need),
                TRUE
            );
            assert_eq!(out.cast::<[u32; 3]>().read_unaligned(), [1, 0, 0]);
            assert_eq!(need, 12);
            assert_eq!(SetUserObjectInformationA(h, UOI_FLAGS, out, 12), TRUE);
            out.cast::<u32>().write_unaligned(0);
            assert_eq!(SetUserObjectInformationW(other, UOI_FLAGS, out, 12), TRUE);
            assert_eq!(handles::get_flags(h as HANDLE), Some(HANDLE_FLAG_INHERIT));
            assert_eq!(handles::get_flags(other as HANDLE), Some(0));
            out.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(SetUserObjectInformationW(h, UOI_FLAGS, out, 12), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(handles::get_flags(h as HANDLE), Some(HANDLE_FLAG_INHERIT));
            assert_eq!(OpenDesktopW(name.as_ptr(), 1, TRUE, GENERIC_READ), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(OpenInputDesktop(2, FALSE, GENERIC_READ), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            out.add(8).cast::<u32>().write_unaligned(0);
            out.add(4).cast::<u32>().write_unaligned(1);
            assert_eq!(SetUserObjectInformationW(h, UOI_FLAGS, out, 12), FALSE);
            assert_eq!(handles::get_flags(h as HANDLE), Some(HANDLE_FLAG_INHERIT));
            assert_eq!(
                GetUserObjectInformationW(h, UOI_IO, out, 4, &mut need),
                TRUE
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 0);
            assert_eq!(SwitchDesktop(h), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(SwitchDesktop(other), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(CloseDesktop(h), TRUE);
            assert_eq!(
                GetUserObjectInformationW(h, UOI_IO, out, 4, &mut need),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(CloseDesktop(other), TRUE);
            assert_eq!(OpenDesktopW(name.as_ptr(), 0, FALSE, GENERIC_READ), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!((buf[0], buf[13]), (0x55, 0x55));
        }
    }

    #[test]
    fn only_selected_duplicate_handles_are_protected_from_generic_close() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let original = GetThreadDesktop(0);
            assert_ne!(original, 0);
            assert_eq!(handles::get_flags(original as HANDLE), Some(0));
            assert_eq!(CloseDesktop(original), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_BUSY);
            assert!(!handles::close(original as HANDLE));
            let input = OpenInputDesktop(0, TRUE, GENERIC_EXECUTE);
            assert_ne!(input, 0);
            assert_ne!(input, original);
            assert_eq!(SwitchDesktop(input), TRUE);
            assert_eq!(SetThreadDesktop(input), TRUE);
            assert_eq!(GetThreadDesktop(0), input);
            assert_eq!(
                handles::get_flags(input as HANDLE),
                Some(HANDLE_FLAG_INHERIT)
            );
            let duplicate = handles::duplicate(input as HANDLE).unwrap();
            assert!(handles::close(duplicate));
            assert!(!handles::close(input as HANDLE));
            assert_eq!(SetThreadDesktop(original), TRUE);
            assert!(handles::close(input as HANDLE));

            // Exercise the second atomic block and cleanup after thread exit.
            let mut workers = Vec::new();
            let (tx, rx) = std::sync::mpsc::channel();
            for _ in 0..6 {
                let h = handles::duplicate(original as HANDLE).unwrap() as usize;
                let tx = tx.clone();
                let (done, wait) = std::sync::mpsc::channel::<()>();
                let child = std::thread::spawn(move || {
                    let ok = SetThreadDesktop(h);
                    tx.send((h, crate::teb::thread_id(), ok)).unwrap();
                    drop(tx);
                    let _ = wait.recv();
                });
                workers.push((h, done, child));
            }
            drop(tx);
            let attached: Vec<_> = rx.into_iter().collect();
            assert_eq!(attached.len(), 6);
            for (h, tid, ok) in attached {
                assert_eq!(ok, TRUE);
                assert_eq!(GetThreadDesktop(tid), h);
                assert_ne!(original, h);
                assert!(same_desktop(crate::teb::thread_id(), tid));
                assert!(!same_desktop(0, tid));
                assert!(!same_desktop(u32::MAX, tid));
                assert!(!handles::close(h as HANDLE));
            }
            for (h, done, child) in workers {
                done.send(()).unwrap();
                child.join().unwrap();
                assert!(handles::close(h as HANDLE));
            }
            assert!(!handles::close(original as HANDLE));
        }
    }

    #[test]
    fn close_and_thread_assignment_have_only_one_winner() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let original = GetThreadDesktop(0);
            for _ in 0..16 {
                let h = handles::duplicate(original as HANDLE).unwrap() as usize;
                let start = Arc::new(std::sync::Barrier::new(2));
                let ready = start.clone();
                let closer = std::thread::spawn(move || {
                    ready.wait();
                    handles::close(h as HANDLE)
                });
                start.wait();
                let assigned = SetThreadDesktop(h) != FALSE;
                let closed = closer.join().unwrap();
                assert_ne!(assigned, closed);
                assert_eq!(GetThreadDesktop(0), if assigned { h } else { original });
                if assigned {
                    assert_eq!(SetThreadDesktop(original), TRUE);
                    assert!(handles::close(h as HANDLE));
                }
            }
        }
    }
}
