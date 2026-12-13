//! Win64 legacy CRT thread data. Layout and initialization follow Wine
//! 12.0-rc2 dlls/msvcrt/{msvcrt.h,thread.c}, Copyright 2000-2001 Jon
//! Griffiths, 2004 Dimitrie O. Paun (LGPL-2.1-or-later). Private cache
//! widths and the FLS accessors follow the VC8–VC12 x64 release CRTs.
//!
//! The runtime already shares errno, tokenizers, signal handlers and
//! exception state across legacy CRTs and UCRT. Keep those *same* cells
//! in the common Win64 prefix. Each legacy DLL has its own FLS index.
//! Mixed-version loads share the prefix, with the most recently requested
//! layout for the locale views and the private cache area.

use crate::misc::vcruntime140::VcrtPtd;
use crate::ucrt::locale::{self, legacy_layout::LegacyLayout};
use crate::{teb, thread};
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{LazyLock, Mutex, OnceLock};

#[repr(C)]
pub(crate) struct ThreadData {
    tid: Cell<u32>,
    reserved: Cell<u32>,
    handle: Cell<usize>,
    pub errno: Cell<i32>,
    pub doserrno: Cell<u32>,
    reserved1: Cell<i32>,
    pub seed: Cell<u32>,
    pub strtok_next: Cell<*mut u8>,
    pub wcstok_next: Cell<*mut u16>,
    pub mbstok_next: Cell<*mut u8>,
    pub strerror: Cell<*mut u8>,
    pub wcserror: Cell<*mut u16>,
    pub tmpnam: Cell<*mut u8>,
    pub wtmpnam: Cell<*mut u16>,
    reserved2: Cell<[usize; 2]>,
    pub asctime: Cell<*mut u8>,
    pub wasctime: Cell<*mut u16>,
    pub tm: Cell<*mut crate::ucrt::time::Tm>,
    pub cvt: Cell<*mut u8>,
    reserved3: Cell<[usize; 3]>,
    action_table: Cell<usize>,
    pub xcptinfo: Cell<*mut c_void>,
    pub fpecode: Cell<i32>,
    reserved4: Cell<i32>,
    mbcinfo: Cell<usize>,
    locinfo: Cell<usize>,
    locale_flags: Cell<i32>,
    reserved5: Cell<i32>,
    pub eh: UnsafeCell<VcrtPtd>,
    // The private tail grew in VC11. Preserve enough storage for both
    // cache formats, without exposing ownership metadata in guest memory.
    tail: UnsafeCell<[u8; 0x478 - 0x150]>,
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(ThreadData, errno) == 0x10);
    assert!(offset_of!(ThreadData, seed) == 0x1c);
    assert!(offset_of!(ThreadData, cvt) == 0x80);
    assert!(offset_of!(ThreadData, action_table) == 0xa0);
    assert!(offset_of!(ThreadData, xcptinfo) == 0xa8);
    assert!(offset_of!(ThreadData, locale_flags) == 0xc8);
    assert!(offset_of!(ThreadData, eh) == 0xd0);
    assert!(offset_of!(ThreadData, tail) == 0x150);
};

impl ThreadData {
    const fn new() -> Self {
        // Every field contains only integers, byte arrays or raw pointers.
        let mut data: Self = unsafe { std::mem::zeroed() };
        data.handle = Cell::new(usize::MAX);
        data.seed = Cell::new(1);
        data.locale_flags = Cell::new(1);
        data
    }

    fn address(&self) -> *mut u8 {
        ptr::from_ref(self).cast_mut().cast()
    }
}

// The handler table is a guest-visible sequence of {DWORD, int, uintptr_t}.
// Keep process signals outside this per-thread fault table. Even when a
// caller edits a row, never use its signal number as an unchecked index.
#[repr(C)]
#[derive(Clone, Copy)]
struct Fault {
    status: u32,
    signal: i32,
    handler: usize,
}

const fn fault(status: u32, signal: i32) -> Fault {
    Fault {
        status,
        signal,
        handler: 0,
    }
}

const DEFAULT_FAULTS: [Fault; 12] = [
    fault(0xc0000005, 11),
    fault(0xc000001d, 4),
    fault(0xc0000096, 4),
    fault(0xc000008d, 8),
    fault(0xc000008e, 8),
    fault(0xc000008f, 8),
    fault(0xc0000090, 8),
    fault(0xc0000091, 8),
    fault(0xc0000092, 8),
    fault(0xc0000093, 8),
    fault(0xc00002b4, 8),
    fault(0xc00002b5, 8),
];

thread_local! {
    pub(crate) static PTD: ThreadData = const { ThreadData::new() };
    static FAULTS: Cell<[Fault; 12]> = const { Cell::new(DEFAULT_FAULTS) };
    static LOCALE: RefCell<Option<(u16, LegacyLayout)>> = const { RefCell::new(None) };
}

pub(crate) fn update_fault(sig: i32, update: impl FnOnce(usize) -> usize) -> usize {
    FAULTS.with(|table| {
        let range = match sig {
            11 => 0..1,
            4 => 1..3,
            8 => 3..12,
            _ => unreachable!(),
        };
        let mut rows = table.get();
        let old = rows[range.start].handler;
        let new = update(old);
        for row in &mut rows[range] {
            row.handler = new;
        }
        table.set(rows);
        old
    })
}

pub(crate) fn set_store_thread(value: usize) {
    PTD.with(|ptd| unsafe {
        ptd.address()
            .add(0x468)
            .cast::<usize>()
            .write_unaligned(value);
    });
}

pub(crate) fn set_private_locale(enabled: bool) {
    PTD.with(|ptd| ptd.locale_flags.set(if enabled { 3 } else { 1 }));
}

fn publish_locale(version: u16, view: LegacyLayout) {
    let (locinfo, mbcinfo) = view.pointers();
    PTD.with(|ptd| {
        ptd.locinfo.set(locinfo as usize);
        ptd.mbcinfo.set(mbcinfo as usize);
    });
    LOCALE.replace(Some((version, view)));
}

pub(crate) fn refresh_locale() {
    // Called after the CRT locale locks/RefCell borrows have been released.
    let active = LOCALE.with(|slot| slot.borrow().as_ref().map(|(v, _)| *v));
    if let Some(version) = active {
        if let Some(view) = locale::ptd_layout(version, ptr::null_mut()) {
            publish_locale(version, view);
        }
    }
}

static INDICES: [OnceLock<u32>; 5] = [const { OnceLock::new() }; 5];

pub(crate) unsafe extern "win64" fn index<const VERSION: u16>() -> u32 {
    *INDICES[(VERSION / 10 - 8) as usize].get_or_init(|| thread::fls_alloc(None))
}

// On x64 FlsGetValue is already bound directly. VC8–10 never install
// a separate per-thread trampoline and return a null dynamic function
// address. Prepare the same slot used by both exported FLS index names.
pub(crate) unsafe extern "win64" fn bind_fls<const VERSION: u16>() -> *const () {
    let _ = index::<VERSION>();
    ptr::null()
}

// _initptd sets the first code unit of the two locale caches. The second
// unit comes from the caller's zero-filled allocation. No blanket memset.
unsafe fn init_cache(base: *mut u8, version: u16) {
    if version < 110 {
        base.add(0x174).write_unaligned(b'C');
        base.add(0x1f7).write_unaligned(b'C');
    } else {
        base.add(0x164).cast::<u16>().write_unaligned(b'C' as u16);
        base.add(0x26a).cast::<u16>().write_unaligned(b'C' as u16);
        base.add(0x470).cast::<usize>().write_unaligned(0);
    }
}

pub(crate) unsafe extern "win64" fn get<const VERSION: u16>() -> *mut u8 {
    let saved = teb::last_error();
    let slot = index::<VERSION>();
    if !thread::fls_valid(slot) {
        super::startup::msvcr120_amsg_exit(16); // _RT_THREAD
    }
    let stored = thread::fls_get(slot) as *mut u8;
    let local = PTD.with(ThreadData::address);
    if !stored.is_null() && stored != local {
        // FlsSetValue may have installed an explicit record. Return the
        // pointer without interpreting any foreign data as Rust state.
        teb::set_last_error(saved);
        return stored;
    }
    let active = LOCALE.with(|entry| entry.borrow().as_ref().map(|(v, _)| *v));
    if active != Some(VERSION) {
        let Some(view) = locale::ptd_layout(VERSION, ptr::null_mut()) else {
            super::startup::msvcr120_amsg_exit(16);
        };
        publish_locale(VERSION, view);
        init_cache(local, VERSION);
    }
    if stored.is_null() {
        PTD.with(|ptd| {
            ptd.tid.set(teb::thread_id());
            ptd.action_table
                .set(FAULTS.with(|rows| rows.as_ptr() as usize));
        });
        set_private_locale(locale::per_thread_locale());
        thread::fls_set(slot, local as usize);
    }
    teb::set_last_error(saved);
    local
}

// Explicit _initptd/_freefls pairs can cross threads. Keep the backing
// locale and exception table alive independently of the creating thread.
struct External {
    _view: LegacyLayout,
    _faults: Box<[Fault; 12]>,
}

static EXTERNAL: LazyLock<Mutex<HashMap<usize, External>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) unsafe extern "win64" fn init<const VERSION: u16>(base: *mut u8, locinfo: *mut c_void) {
    let required = if VERSION < 110 { 0x1f8 } else { 0x478 };
    if crate::kernel32::memory::inaccessible(base as usize, required, true).is_some()
        || crate::heap::size(base.cast()).is_some_and(|size| size < required)
    {
        crate::ucrt::errno::set(crate::ucrt::errno::EINVAL);
        return;
    }
    let Some(view) = locale::ptd_layout(VERSION, locinfo) else {
        crate::ucrt::errno::set(crate::ucrt::errno::EINVAL);
        return;
    };
    let (loc, mb) = view.pointers();
    let mut faults = Box::new(DEFAULT_FAULTS);
    let action_table = faults.as_mut_ptr();
    thread::defer_lock(&EXTERNAL).insert(
        base as usize,
        External {
            _view: view,
            _faults: faults,
        },
    );
    if VERSION >= 100 {
        base.add(0x10).cast::<i32>().write_unaligned(0);
    }
    base.add(0x1c).cast::<u32>().write_unaligned(1);
    base.add(0xa0)
        .cast::<*mut Fault>()
        .write_unaligned(action_table);
    base.add(0xb8).cast::<*mut c_void>().write_unaligned(mb);
    base.add(0xc0).cast::<*mut c_void>().write_unaligned(loc);
    base.add(0xc8).cast::<i32>().write_unaligned(1);
    init_cache(base, VERSION);
}

pub(crate) unsafe extern "win64" fn free<const VERSION: u16>(base: *mut u8) {
    if base.is_null() {
        return;
    }
    let slot = index::<VERSION>();
    if thread::fls_valid(slot) && thread::fls_get(slot) == base as usize {
        thread::fls_set(slot, 0);
    }
    if base == PTD.with(ThreadData::address) {
        // Implicit records and their buffers belong to Rust TLS. The thread
        // may still be using the shared prefix through another legacy DLL.
        return;
    }
    let owned = thread::defer_lock(&EXTERNAL).remove(&(base as usize));
    if owned.is_none() {
        log::warn!("_freefls rejected a record not owned by _initptd");
        return;
    }
    if crate::heap::is_ours(base.cast()) {
        // _freefls owns the CRT buffers. Ignore foreign or repeated pointers
        // including caller-provided data and the Rust-owned exception table.
        for offset in [0x38, 0x48, 0x58, 0x68, 0x70, 0x78, 0x80, 0xa0] {
            let p = base.add(offset).cast::<*mut c_void>().read_unaligned();
            if !p.is_null() && p != base.cast() && crate::heap::is_ours(p) {
                crate::heap::free(p);
            }
        }
        crate::heap::free(base.cast());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::vcruntime140;
    use crate::ucrt::{convert, errno, runtime, string, time};

    unsafe fn read<T>(base: *const u8, offset: usize) -> T {
        base.add(offset).cast::<T>().read_unaligned()
    }

    // Behavioral checks based on Wine 12.0-rc2
    // dlls/msvcr90/tests/msvcr90.c, Copyright 2010 Detlef Riekenberg.
    #[test]
    fn shared_accessors_use_the_live_ptd_fields() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0x7531);
            let base = get::<90>();
            assert_eq!(get::<90>(), base);
            assert_eq!(teb::last_error(), 0x7531);
            assert_eq!(read::<u32>(base, 0), teb::thread_id());
            assert_eq!(read::<usize>(base, 8), usize::MAX);
            assert_eq!(base.add(0x10), errno::_errno().cast());
            assert_eq!(base.add(0x14), errno::__doserrno().cast());
            assert_eq!(base.add(0xa8), runtime::__pxcptinfoptrs().cast());
            assert_eq!(base.add(0xb0), runtime::__fpecode().cast());
            assert_eq!(base.add(0xf0), vcruntime140::__current_exception().cast());
            assert_eq!(
                base.add(0xf8),
                vcruntime140::__current_exception_context().cast()
            );
            assert_eq!(base.add(0x100), vcruntime140::__processing_throw().cast());
            assert_eq!(read::<u8>(base, 0x174), b'C');
            assert_eq!(read::<u8>(base, 0x1f7), b'C');
            let old_seed = read::<u32>(base, 0x1c);
            convert::srand(31415);
            assert_eq!(read::<u32>(base, 0x1c), 31415);
            base.add(0x1c).cast::<u32>().write_unaligned(1);
            assert_eq!(convert::rand(), 41);
            convert::srand(old_seed);
            let mut text = *b"a,b\0";
            assert_eq!(
                string::strtok(text.as_mut_ptr(), b",\0".as_ptr()),
                text.as_mut_ptr()
            );
            assert_eq!(read::<*mut u8>(base, 0x20), text.as_mut_ptr().add(2));
            let mut wide = [97u16, 44, 98, 0];
            assert_eq!(
                string::_wcstok(wide.as_mut_ptr(), [44u16, 0].as_ptr()),
                wide.as_mut_ptr()
            );
            assert_eq!(read::<*mut u16>(base, 0x28), wide.as_mut_ptr().add(2));
            let mut mb = *b"a,b\0";
            assert_eq!(
                string::_mbstok(mb.as_mut_ptr(), b",\0".as_ptr()),
                mb.as_mut_ptr()
            );
            assert_eq!(read::<*mut u8>(base, 0x30), mb.as_mut_ptr().add(2));
            let err = errno::strerror(errno::EINVAL);
            let wide_err = errno::_wcserror(errno::ENOENT);
            assert_eq!(read::<*const u8>(base, 0x38), err);
            assert_eq!(read::<*const u16>(base, 0x40), wide_err);
            let tm = time::_gmtime64(&0);
            assert!(!tm.is_null());
            assert_eq!(read::<*mut time::Tm>(base, 0x78), tm);
            let date = time::asctime(tm);
            let wide_date = time::_wasctime(tm);
            assert_eq!(read::<*mut u8>(base, 0x68), date);
            assert_eq!(read::<*mut u16>(base, 0x70), wide_date);
            let pair = read::<[usize; 2]>(base, 0xb8);
            assert!(pair.iter().all(|&x| x != 0));
            let mode = locale::_configthreadlocale(1);
            assert_eq!(read::<[usize; 2]>(base, 0xb8), pair);
            assert_eq!(read::<u32>(base, 0xc8), 3);
            locale::_configthreadlocale(mode);
            assert_eq!(read::<u32>(base, 0xc8), if mode == 1 { 3 } else { 1 });
            let prev = runtime::set_terminate(0x2345);
            assert_eq!(read::<usize>(base, 0xd0), 0x2345);
            runtime::set_terminate(prev);
            let prev = vcruntime140::set_unexpected(0x1234);
            assert_eq!(read::<usize>(base, 0xd8), 0x1234);
            vcruntime140::set_unexpected(prev);
            let actions = read::<*mut u8>(base, 0xa0);
            let prev = runtime::signal(runtime::SIGILL, 1);
            assert_eq!(read::<usize>(actions, 0x18), 1);
            assert_eq!(read::<usize>(actions, 0x28), 1);
            runtime::signal(runtime::SIGILL, prev);
            teb::set_last_error(old);
        }
    }

    #[test]
    fn indices_are_per_dll_and_records_are_per_thread() {
        unsafe {
            let mut slots = std::collections::HashSet::new();
            for version in [80, 90, 100, 110, 120] {
                let dll = format!("msvcr{version}.dll");
                let resolve = |name| crate::lookup(&dll, name).unwrap();
                let get_ptd: unsafe extern "win64" fn() -> *mut u8 =
                    std::mem::transmute(resolve("_getptd"));
                let index: unsafe extern "win64" fn() -> u32 =
                    std::mem::transmute(resolve("__get_flsindex"));
                assert_eq!(resolve("__get_flsindex"), resolve("__get_tlsindex"));
                let ptd = get_ptd();
                let i = index();
                assert!(i != 0 && slots.insert(i));
                assert_eq!(thread::fls_get(i), ptd as usize);
                if version >= 110 {
                    assert_eq!(read::<u16>(ptd, 0x164), b'C' as u16);
                    assert_eq!(read::<u16>(ptd, 0x26a), b'C' as u16);
                }
            }
            let parent = get::<120>() as usize;
            let old = errno::get();
            errno::set(31);
            let child = std::thread::spawn(|| {
                let ptd = get::<120>();
                assert_eq!(read::<u32>(ptd, 0), teb::thread_id());
                assert_ne!(errno::get(), 31);
                errno::set(47);
                assert_eq!(read::<i32>(ptd, 0x10), 47);
                ptd as usize
            })
            .join()
            .unwrap();
            assert_ne!(parent, child);
            assert_eq!(errno::get(), 31);
            errno::set(old);
        }
    }

    #[test]
    fn explicit_fls_records_keep_callers_fields_and_reject_short_storage() {
        unsafe {
            let mut bytes = [0xa7u8; 0x47a];
            let base = bytes.as_mut_ptr().add(1);
            init::<120>(base, ptr::null_mut());
            assert_eq!(read::<u32>(base, 0), 0xa7a7a7a7);
            assert_eq!(read::<u32>(base, 0x10), 0);
            assert_eq!(read::<u32>(base, 0x14), 0xa7a7a7a7);
            assert_eq!(read::<u32>(base, 0x1c), 1);
            assert_eq!(read::<u16>(base, 0x164), b'C' as u16);
            assert_eq!(read::<u16>(base, 0x26a), b'C' as u16);
            assert_eq!(read::<usize>(base, 0x470), 0);
            assert_eq!((bytes[0], bytes[0x479]), (0xa7, 0xa7));
            let slot = index::<120>();
            thread::fls_set(slot, base as usize);
            assert_eq!(get::<120>(), base);
            free::<120>(base);
            assert_eq!(thread::fls_get(slot), 0);
            let small = crate::heap::alloc(32, true).cast::<u8>();
            assert!(!small.is_null());
            let old = errno::get();
            init::<120>(small, ptr::null_mut());
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(read::<u32>(small, 0x1c), 0);
            assert!(crate::heap::free(small.cast()));
            let allocated = crate::heap::alloc(0x2c8, true).cast::<u8>();
            assert!(!allocated.is_null());
            let token =
                crate::ucrt::locale::legacy_layout::msvcr90::_create_locale(0, b"C\0".as_ptr());
            assert!(!token.is_null());
            let locinfo = token.cast::<*mut c_void>().read_unaligned();
            init::<90>(allocated, locinfo);
            assert_eq!(read::<*mut c_void>(allocated, 0xc0), locinfo);
            assert_eq!(read::<u8>(allocated, 0x174), b'C');
            locale::_free_locale(token);
            assert!(locinfo.cast::<i32>().read_unaligned() > 0);
            free::<90>(allocated);
            assert!(!crate::heap::is_ours(allocated.cast()));
            free::<90>(ptr::null_mut());
            errno::set(old);
        }
    }
}
