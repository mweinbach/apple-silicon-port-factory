// Ported from Wine 11.23 dlls/msvcirt/ (LGPL-2.1-or-later)
//! `msvcirt.dll` — Legacy MSVC 4.2–6.0 C++ iostream runtime (`streambuf`,
//! `filebuf`, `strstreambuf`, `stdiobuf`, `ios`, `istream`, `ostream`,
//! `iostream`, `ifstream`, `ofstream`, `fstream`, `istrstream`, `ostrstream`,
//! `strstream`, `stdiostream`, `cin`/`cout`/`cerr`/`clog`, `exception`, `logic_error`).

use crate::com::{com_call_slot_raw, register_vtbl_struct};
use crate::sync::{
    CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
    LeaveCriticalSection,
};
use crate::ucrt::stdio::{
    FILE, _close, _lseek, _open, _read, _setmode, _write, fflush, fgetc, fputc, fseek, ftell,
    ungetc,
};
use crate::{Export, Ptr};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

pub static ORDINALS: &[(u16, &str)] = &[];

#[inline]
unsafe fn com_call_slot(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) -> u64 {
    com_call_slot_raw(obj, slot, &[a1, a2, a3, a4, a5, a6, a7]).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 1. Constants & Global Data Exports
// ---------------------------------------------------------------------------

const EOF: i32 = -1;
const RESERVE_SIZE: usize = 512;
const STATEBUF_SIZE: usize = 8;

const IOSTATE_GOODBIT: i32 = 0x0;
const IOSTATE_EOFBIT: i32 = 0x1;
const IOSTATE_FAILBIT: i32 = 0x2;
const IOSTATE_BADBIT: i32 = 0x4;

const OPENMODE_IN: i32 = 0x1;
const OPENMODE_OUT: i32 = 0x2;
const OPENMODE_ATE: i32 = 0x4;
const OPENMODE_APP: i32 = 0x8;
const OPENMODE_TRUNC: i32 = 0x10;
const OPENMODE_NOCREATE: i32 = 0x20;
const OPENMODE_NOREPLACE: i32 = 0x40;
const OPENMODE_BINARY: i32 = 0x80;

const SEEKDIR_BEG: i32 = 0;
const SEEKDIR_CUR: i32 = 1;
const SEEKDIR_END: i32 = 2;

const FLAGS_SKIPWS: i32 = 0x1;
const FLAGS_LEFT: i32 = 0x2;
const FLAGS_RIGHT: i32 = 0x4;
const FLAGS_INTERNAL: i32 = 0x8;
const FLAGS_DEC: i32 = 0x10;
const FLAGS_OCT: i32 = 0x20;
const FLAGS_HEX: i32 = 0x40;
const FLAGS_SHOWBASE: i32 = 0x80;
const FLAGS_UPPERCASE: i32 = 0x200;
const FLAGS_SHOWPOS: i32 = 0x400;
const FLAGS_SCIENTIFIC: i32 = 0x800;
const FLAGS_FIXED: i32 = 0x1000;
const FLAGS_UNITBUF: i32 = 0x2000;
const FLAGS_STDIO: i32 = 0x4000;

static FILEBUF_SH_NONE: i32 = 0x800;
static FILEBUF_SH_READ: i32 = 0xA00;
static FILEBUF_SH_WRITE: i32 = 0xC00;
static FILEBUF_OPENPROT: i32 = 420;
static FILEBUF_BINARY: i32 = 0x8000;
static FILEBUF_TEXT: i32 = 0x4000;

static IOS_ADJUSTFIELD: i32 = FLAGS_LEFT | FLAGS_RIGHT | FLAGS_INTERNAL;
static IOS_BASEFIELD: i32 = FLAGS_DEC | FLAGS_OCT | FLAGS_HEX;
static IOS_FLOATFIELD: i32 = FLAGS_SCIENTIFIC | FLAGS_FIXED;
static IOS_FLOCKC_INIT: AtomicI32 = AtomicI32::new(1);
static IOS_SUNK_WITH_STDIO: AtomicI32 = AtomicI32::new(0);
static IOS_MAXBIT: AtomicI32 = AtomicI32::new(0x8000);
static IOS_CURINDEX: AtomicI32 = AtomicI32::new(-1);
static IOS_STATEBUF: [AtomicUsize; STATEBUF_SIZE] = [const { AtomicUsize::new(0) }; STATEBUF_SIZE];

#[repr(transparent)]
struct SyncCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}

static IOS_STATIC_LOCK: SyncCell<CriticalSection> = SyncCell(UnsafeCell::new(CriticalSection {
    debug_info: 0,
    lock_count: AtomicI32::new(-1),
    recursion_count: AtomicI32::new(0),
    owning_thread: AtomicUsize::new(0),
    lock_semaphore: 0,
    spin_count: 0,
}));

// ---------------------------------------------------------------------------
// 2. MSVC x64 Struct Layouts & Vtables / Vbtables
// ---------------------------------------------------------------------------

#[repr(C)]
struct StreambufVtbl {
    vector_dtor: unsafe extern "win64" fn(*mut Streambuf, u32) -> *mut c_void,
    sync: unsafe extern "win64" fn(*mut Streambuf) -> i32,
    setbuf: unsafe extern "win64" fn(*mut Streambuf, *mut u8, i32) -> *mut Streambuf,
    seekoff: unsafe extern "win64" fn(*mut Streambuf, i32, i32, i32) -> i32,
    seekpos: unsafe extern "win64" fn(*mut Streambuf, i32, i32) -> i32,
    xsputn: unsafe extern "win64" fn(*mut Streambuf, *const u8, i32) -> i32,
    xsgetn: unsafe extern "win64" fn(*mut Streambuf, *mut u8, i32) -> i32,
    overflow: unsafe extern "win64" fn(*mut Streambuf, i32) -> i32,
    underflow: unsafe extern "win64" fn(*mut Streambuf) -> i32,
    pbackfail: unsafe extern "win64" fn(*mut Streambuf, i32) -> i32,
    doallocate: unsafe extern "win64" fn(*mut Streambuf) -> i32,
}

#[repr(C)]
struct SingleDtorVtbl {
    vector_dtor: unsafe extern "win64" fn(*mut c_void, u32) -> *mut c_void,
}

#[repr(C)]
struct ExceptionVtbl {
    vector_dtor: unsafe extern "win64" fn(*mut LegacyException, u32) -> *mut c_void,
    what: unsafe extern "win64" fn(*const LegacyException) -> *const c_char,
}

#[repr(C)]
pub struct Streambuf {
    vtable: *const StreambufVtbl,
    allocated: i32,
    unbuffered: i32,
    stored_char: i32,
    _pad0: u32,
    base: *mut u8,
    ebuf: *mut u8,
    pbase: *mut u8,
    pptr: *mut u8,
    epptr: *mut u8,
    eback: *mut u8,
    gptr: *mut u8,
    egptr: *mut u8,
    do_lock: i32,
    _pad1: u32,
    lock: CriticalSection,
}

#[repr(C)]
pub struct Filebuf {
    base: Streambuf,
    fd: i32,
    close_flag: i32,
}

#[repr(C)]
pub struct Strstreambuf {
    base: Streambuf,
    dynamic: i32,
    increase: i32,
    unknown: i32,
    constant: i32,
    f_alloc: usize,
    f_free: usize,
}

#[repr(C)]
pub struct Stdiobuf {
    base: Streambuf,
    file: *mut FILE,
}

#[repr(C)]
pub struct Ios {
    vtable: *const SingleDtorVtbl,
    sb: *mut Streambuf,
    state: i32,
    special: [i32; 4],
    delbuf: i32,
    tie: *mut Ostream,
    flags: i32,
    precision: i32,
    fill: u8,
    _pad_fill: [u8; 3],
    width: i32,
    do_lock: i32,
    _pad_lock: u32,
    lock: CriticalSection,
}

#[repr(C)]
pub struct Ostream {
    vbtable: *const i32,
    unknown: i32,
    _pad: u32,
}

#[repr(C)]
pub struct Istream {
    vbtable: *const i32,
    extract_delim: i32,
    count: i32,
}

#[repr(C)]
pub struct Iostream {
    base1: Istream,
    base2: Ostream,
}

#[repr(C)]
struct StaticIstreamObj {
    is: Istream,
    vbase: Ios,
}

#[repr(C)]
struct StaticOstreamObj {
    os: Ostream,
    vbase: Ios,
}

#[repr(C)]
pub struct LegacyException {
    vtable: *const ExceptionVtbl,
    what: *mut u8,
    do_free: i32,
    _pad: u32,
}

const _: () = assert!(std::mem::size_of::<Ostream>() == 16);
const _: () = assert!(std::mem::size_of::<Istream>() == 16);
const _: () = assert!(std::mem::size_of::<Iostream>() == 32);

static OSTREAM_VBTABLE: [i32; 2] = [0, 16];
static ISTREAM_VBTABLE: [i32; 2] = [0, 16];
static IOSTREAM_VBTABLE_ISTREAM: [i32; 2] = [0, 32];
static IOSTREAM_VBTABLE_OSTREAM: [i32; 2] = [0, 16];

static STREAMBUF_VTBL: StreambufVtbl = StreambufVtbl {
    vector_dtor: streambuf_vector_dtor,
    sync: streambuf_sync,
    setbuf: streambuf_setbuf,
    seekoff: streambuf_seekoff,
    seekpos: streambuf_seekpos,
    xsputn: streambuf_xsputn,
    xsgetn: streambuf_xsgetn,
    overflow: streambuf_overflow,
    underflow: streambuf_underflow,
    pbackfail: streambuf_pbackfail,
    doallocate: streambuf_doallocate,
};

static FILEBUF_VTBL: StreambufVtbl = StreambufVtbl {
    vector_dtor: filebuf_vector_dtor,
    sync: filebuf_sync,
    setbuf: filebuf_setbuf,
    seekoff: filebuf_seekoff,
    seekpos: streambuf_seekpos,
    xsputn: streambuf_xsputn,
    xsgetn: streambuf_xsgetn,
    overflow: filebuf_overflow,
    underflow: filebuf_underflow,
    pbackfail: streambuf_pbackfail,
    doallocate: streambuf_doallocate,
};

static STRSTREAMBUF_VTBL: StreambufVtbl = StreambufVtbl {
    vector_dtor: strstreambuf_vector_dtor,
    sync: strstreambuf_sync,
    setbuf: strstreambuf_setbuf,
    seekoff: strstreambuf_seekoff,
    seekpos: streambuf_seekpos,
    xsputn: streambuf_xsputn,
    xsgetn: streambuf_xsgetn,
    overflow: strstreambuf_overflow,
    underflow: strstreambuf_underflow,
    pbackfail: streambuf_pbackfail,
    doallocate: strstreambuf_doallocate,
};

static STDIOBUF_VTBL: StreambufVtbl = StreambufVtbl {
    vector_dtor: stdiobuf_vector_dtor,
    sync: stdiobuf_sync,
    setbuf: streambuf_setbuf,
    seekoff: stdiobuf_seekoff,
    seekpos: streambuf_seekpos,
    xsputn: streambuf_xsputn,
    xsgetn: streambuf_xsgetn,
    overflow: stdiobuf_overflow,
    underflow: stdiobuf_underflow,
    pbackfail: stdiobuf_pbackfail,
    doallocate: streambuf_doallocate,
};

static IOS_VTBL: SingleDtorVtbl = SingleDtorVtbl { vector_dtor: ios_vector_dtor };
static OSTREAM_VTBL: SingleDtorVtbl = SingleDtorVtbl { vector_dtor: ostream_vector_dtor };
static ISTREAM_VTBL: SingleDtorVtbl = SingleDtorVtbl { vector_dtor: istream_vector_dtor };
static IOSTREAM_VTBL: SingleDtorVtbl = SingleDtorVtbl { vector_dtor: iostream_vector_dtor };

static EXCEPTION_VTBL: ExceptionVtbl = ExceptionVtbl {
    vector_dtor: exception_vector_dtor,
    what: exception_what,
};
static LOGIC_ERROR_VTBL: ExceptionVtbl = ExceptionVtbl {
    vector_dtor: exception_vector_dtor,
    what: exception_what,
};

const fn zero_cs() -> CriticalSection {
    CriticalSection {
        debug_info: 0,
        lock_count: AtomicI32::new(-1),
        recursion_count: AtomicI32::new(0),
        owning_thread: AtomicUsize::new(0),
        lock_semaphore: 0,
        spin_count: 0,
    }
}

const fn zero_ios() -> Ios {
    Ios {
        vtable: &IOS_VTBL,
        sb: std::ptr::null_mut(),
        state: IOSTATE_GOODBIT,
        special: [0; 4],
        delbuf: 0,
        tie: std::ptr::null_mut(),
        flags: FLAGS_SKIPWS | FLAGS_DEC,
        precision: 6,
        fill: b' ',
        _pad_fill: [0; 3],
        width: 0,
        do_lock: -1,
        _pad_lock: 0,
        lock: zero_cs(),
    }
}

static STATIC_CIN: SyncCell<StaticIstreamObj> = SyncCell(UnsafeCell::new(StaticIstreamObj {
    is: Istream {
        vbtable: ISTREAM_VBTABLE.as_ptr(),
        extract_delim: 0,
        count: 0,
    },
    vbase: zero_ios(),
}));

static STATIC_COUT: SyncCell<StaticOstreamObj> = SyncCell(UnsafeCell::new(StaticOstreamObj {
    os: Ostream {
        vbtable: OSTREAM_VBTABLE.as_ptr(),
        unknown: 0,
        _pad: 0,
    },
    vbase: zero_ios(),
}));

static STATIC_CERR: SyncCell<StaticOstreamObj> = SyncCell(UnsafeCell::new(StaticOstreamObj {
    os: Ostream {
        vbtable: OSTREAM_VBTABLE.as_ptr(),
        unknown: 0,
        _pad: 0,
    },
    vbase: zero_ios(),
}));

static STATIC_CLOG: SyncCell<StaticOstreamObj> = SyncCell(UnsafeCell::new(StaticOstreamObj {
    os: Ostream {
        vbtable: OSTREAM_VBTABLE.as_ptr(),
        unknown: 0,
        _pad: 0,
    },
    vbase: zero_ios(),
}));

fn register_all_vtables() {
    register_vtbl_struct(&STREAMBUF_VTBL);
    register_vtbl_struct(&FILEBUF_VTBL);
    register_vtbl_struct(&STRSTREAMBUF_VTBL);
    register_vtbl_struct(&STDIOBUF_VTBL);
    register_vtbl_struct(&IOS_VTBL);
    register_vtbl_struct(&OSTREAM_VTBL);
    register_vtbl_struct(&ISTREAM_VTBL);
    register_vtbl_struct(&IOSTREAM_VTBL);
    register_vtbl_struct(&EXCEPTION_VTBL);
    register_vtbl_struct(&LOGIC_ERROR_VTBL);
}

#[inline]
unsafe fn ios_of(stream_base: *mut c_void) -> *mut Ios {
    if stream_base.is_null() {
        return std::ptr::null_mut();
    }
    let vbt = std::ptr::read_unaligned(stream_base as *const *const i32);
    if vbt.is_null() {
        return std::ptr::null_mut();
    }
    let off = std::ptr::read_unaligned(vbt.add(1));
    (stream_base as *mut u8).wrapping_offset(off as isize) as *mut Ios
}

// ---------------------------------------------------------------------------
// 3. Unmangled C Exports (`_mtlock`, `_mtunlock`, `__dummy_export`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn _mtlock(cs: *mut CriticalSection) {
    if !cs.is_null() {
        EnterCriticalSection(cs);
    }
}

pub unsafe extern "win64" fn _mtunlock(cs: *mut CriticalSection) {
    if !cs.is_null() {
        LeaveCriticalSection(cs);
    }
}

pub unsafe extern "win64" fn __dummy_export() {}

// ---------------------------------------------------------------------------
// 4. `exception` & `logic_error`
// ---------------------------------------------------------------------------

unsafe fn alloc_cstr_dup(src: *const u8) -> *mut u8 {
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    while std::ptr::read_unaligned(src.add(len)) != 0 {
        len += 1;
    }
    let dst = crate::ucrt::heap::malloc(len + 1) as *mut u8;
    if !dst.is_null() {
        std::ptr::copy_nonoverlapping(src, dst, len + 1);
    }
    dst
}

unsafe extern "win64" fn exception_ctor(
    this: *mut LegacyException,
    name_ptr: *const *const u8,
) -> *mut LegacyException {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let src = if name_ptr.is_null() {
        std::ptr::null()
    } else {
        std::ptr::read_unaligned(name_ptr)
    };
    let dup = alloc_cstr_dup(src);
    std::ptr::write_unaligned(
        this,
        LegacyException {
            vtable: &EXCEPTION_VTBL,
            what: dup,
            do_free: i32::from(!dup.is_null()),
            _pad: 0,
        },
    );
    this
}

unsafe extern "win64" fn exception_default_ctor(
    this: *mut LegacyException,
) -> *mut LegacyException {
    register_all_vtables();
    if !this.is_null() {
        std::ptr::write_unaligned(
            this,
            LegacyException {
                vtable: &EXCEPTION_VTBL,
                what: std::ptr::null_mut(),
                do_free: 0,
                _pad: 0,
            },
        );
    }
    this
}

unsafe extern "win64" fn exception_copy_ctor(
    this: *mut LegacyException,
    rhs: *const LegacyException,
) -> *mut LegacyException {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if rhs.is_null() {
        return exception_default_ctor(this);
    }
    let r = std::ptr::read_unaligned(rhs);
    let dup = if r.do_free != 0 { alloc_cstr_dup(r.what) } else { r.what };
    std::ptr::write_unaligned(
        this,
        LegacyException {
            vtable: &EXCEPTION_VTBL,
            what: dup,
            do_free: r.do_free,
            _pad: 0,
        },
    );
    this
}

unsafe extern "win64" fn exception_dtor(this: *mut LegacyException) {
    if this.is_null() {
        return;
    }
    let e = std::ptr::read_unaligned(this);
    if e.do_free != 0 && !e.what.is_null() {
        crate::ucrt::heap::free(e.what as *mut c_void);
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).what), std::ptr::null_mut());
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).do_free), 0);
}

unsafe extern "win64" fn exception_vector_dtor(
    this: *mut LegacyException,
    flags: u32,
) -> *mut c_void {
    exception_dtor(this);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this as *mut c_void);
    }
    this as *mut c_void
}

unsafe extern "win64" fn exception_assign(
    this: *mut LegacyException,
    rhs: *const LegacyException,
) -> *mut LegacyException {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    exception_dtor(this);
    exception_copy_ctor(this, rhs)
}

unsafe extern "win64" fn exception_what(this: *const LegacyException) -> *const c_char {
    if this.is_null() {
        return c"Unknown exception".as_ptr();
    }
    let w = std::ptr::read_unaligned(std::ptr::addr_of!((*this).what));
    if w.is_null() {
        c"Unknown exception".as_ptr()
    } else {
        w as *const c_char
    }
}

unsafe extern "win64" fn logic_error_ctor(
    this: *mut LegacyException,
    name_ptr: *const *const u8,
) -> *mut LegacyException {
    exception_ctor(this, name_ptr);
    if !this.is_null() {
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).vtable), &LOGIC_ERROR_VTBL);
    }
    this
}

unsafe extern "win64" fn logic_error_copy_ctor(
    this: *mut LegacyException,
    rhs: *const LegacyException,
) -> *mut LegacyException {
    exception_copy_ctor(this, rhs);
    if !this.is_null() {
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).vtable), &LOGIC_ERROR_VTBL);
    }
    this
}

// ---------------------------------------------------------------------------
// 5. `streambuf`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn streambuf_reserve_ctor(
    this: *mut Streambuf,
    buffer: *mut u8,
    length: i32,
) -> *mut Streambuf {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_bytes(this as *mut u8, 0, std::mem::size_of::<Streambuf>());
    (*this).vtable = &STREAMBUF_VTBL;
    (*this).stored_char = EOF;
    (*this).do_lock = -1;
    streambuf_setbuf(this, buffer, length);
    streambuf_setg(this, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    streambuf_setp(this, std::ptr::null_mut(), std::ptr::null_mut());
    InitializeCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    this
}

unsafe extern "win64" fn streambuf_ctor(this: *mut Streambuf) -> *mut Streambuf {
    streambuf_reserve_ctor(this, std::ptr::null_mut(), 0);
    if !this.is_null() {
        (*this).unbuffered = 0;
    }
    this
}

unsafe extern "win64" fn streambuf_copy_ctor(
    this: *mut Streambuf,
    copy: *const Streambuf,
) -> *mut Streambuf {
    register_all_vtables();
    if this.is_null() || copy.is_null() {
        return this;
    }
    std::ptr::copy_nonoverlapping(
        copy as *const u8,
        this as *mut u8,
        std::mem::size_of::<Streambuf>(),
    );
    (*this).vtable = &STREAMBUF_VTBL;
    (*this).allocated = 0;
    InitializeCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    this
}

unsafe extern "win64" fn streambuf_dtor(this: *mut Streambuf) {
    if this.is_null() {
        return;
    }
    if (*this).allocated != 0 && !(*this).base.is_null() {
        crate::ucrt::heap::free((*this).base as *mut c_void);
        (*this).base = std::ptr::null_mut();
        (*this).ebuf = std::ptr::null_mut();
        (*this).allocated = 0;
    }
    DeleteCriticalSection(std::ptr::addr_of_mut!((*this).lock));
}

unsafe extern "win64" fn streambuf_vector_dtor(this: *mut Streambuf, flags: u32) -> *mut c_void {
    streambuf_dtor(this);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this as *mut c_void);
    }
    this as *mut c_void
}

unsafe extern "win64" fn streambuf_assign(
    this: *mut Streambuf,
    rhs: *const Streambuf,
) -> *mut Streambuf {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    (*this).unbuffered = (*rhs).unbuffered;
    (*this).stored_char = (*rhs).stored_char;
    (*this).base = (*rhs).base;
    (*this).ebuf = (*rhs).ebuf;
    (*this).pbase = (*rhs).pbase;
    (*this).pptr = (*rhs).pptr;
    (*this).epptr = (*rhs).epptr;
    (*this).eback = (*rhs).eback;
    (*this).gptr = (*rhs).gptr;
    (*this).egptr = (*rhs).egptr;
    (*this).do_lock = (*rhs).do_lock;
    this
}

unsafe extern "win64" fn streambuf_allocate(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if !(*this).base.is_null() || (*this).unbuffered != 0 {
        return 0;
    }
    // doallocate is vtable slot 10
    com_call_slot(this as *mut c_void, 10, 0, 0, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn streambuf_doallocate(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let buf = crate::ucrt::heap::malloc(RESERVE_SIZE) as *mut u8;
    if buf.is_null() {
        return EOF;
    }
    streambuf_setb(this, buf, buf.add(RESERVE_SIZE), 1);
    1
}

unsafe extern "win64" fn streambuf_setb(
    this: *mut Streambuf,
    b: *mut u8,
    eb: *mut u8,
    del: i32,
) {
    if this.is_null() {
        return;
    }
    if (*this).allocated != 0 && !(*this).base.is_null() {
        crate::ucrt::heap::free((*this).base as *mut c_void);
    }
    (*this).base = b;
    (*this).ebuf = if b.is_null() || eb <= b { b } else { eb };
    (*this).allocated = if b.is_null() { 0 } else { del };
}

unsafe extern "win64" fn streambuf_setbuf(
    this: *mut Streambuf,
    buf: *mut u8,
    len: i32,
) -> *mut Streambuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if !(*this).base.is_null() {
        return std::ptr::null_mut();
    }
    if buf.is_null() || len <= 0 {
        (*this).unbuffered = 1;
        return this;
    }
    streambuf_setb(this, buf, buf.add(len as usize), 0);
    (*this).unbuffered = 0;
    this
}

unsafe extern "win64" fn streambuf_setg(
    this: *mut Streambuf,
    eb: *mut u8,
    g: *mut u8,
    eg: *mut u8,
) {
    if !this.is_null() {
        (*this).eback = eb;
        (*this).gptr = g;
        (*this).egptr = eg;
    }
}

unsafe extern "win64" fn streambuf_setp(this: *mut Streambuf, p: *mut u8, ep: *mut u8) {
    if !this.is_null() {
        (*this).pbase = p;
        (*this).pptr = p;
        (*this).epptr = ep;
    }
}

unsafe extern "win64" fn streambuf_base(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).base }
}
unsafe extern "win64" fn streambuf_ebuf(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).ebuf }
}
unsafe extern "win64" fn streambuf_blen(this: *const Streambuf) -> i32 {
    if this.is_null() || (*this).ebuf < (*this).base {
        0
    } else {
        ((*this).ebuf as usize - (*this).base as usize) as i32
    }
}
unsafe extern "win64" fn streambuf_eback(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).eback }
}
unsafe extern "win64" fn streambuf_gptr(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).gptr }
}
unsafe extern "win64" fn streambuf_egptr(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).egptr }
}
unsafe extern "win64" fn streambuf_pbase(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).pbase }
}
unsafe extern "win64" fn streambuf_pptr(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).pptr }
}
unsafe extern "win64" fn streambuf_epptr(this: *const Streambuf) -> *mut u8 {
    if this.is_null() { std::ptr::null_mut() } else { (*this).epptr }
}
unsafe extern "win64" fn streambuf_gbump(this: *mut Streambuf, n: i32) {
    if !this.is_null() && !(*this).gptr.is_null() {
        (*this).gptr = (*this).gptr.wrapping_offset(n as isize);
    }
}
unsafe extern "win64" fn streambuf_pbump(this: *mut Streambuf, n: i32) {
    if !this.is_null() && !(*this).pptr.is_null() {
        (*this).pptr = (*this).pptr.wrapping_offset(n as isize);
    }
}
unsafe extern "win64" fn streambuf_in_avail(this: *const Streambuf) -> i32 {
    if this.is_null() || (*this).egptr <= (*this).gptr {
        0
    } else {
        ((*this).egptr as usize - (*this).gptr as usize) as i32
    }
}
unsafe extern "win64" fn streambuf_out_waiting(this: *const Streambuf) -> i32 {
    if this.is_null() || (*this).pptr <= (*this).pbase {
        0
    } else {
        ((*this).pptr as usize - (*this).pbase as usize) as i32
    }
}
unsafe extern "win64" fn streambuf_unbuffered_get(this: *const Streambuf) -> i32 {
    if this.is_null() { 0 } else { (*this).unbuffered }
}
unsafe extern "win64" fn streambuf_unbuffered_set(this: *mut Streambuf, u: i32) {
    if !this.is_null() {
        (*this).unbuffered = u;
    }
}
unsafe extern "win64" fn streambuf_dbp(_this: *mut Streambuf) {}
unsafe extern "win64" fn streambuf_lockptr(this: *mut Streambuf) -> *mut CriticalSection {
    if this.is_null() { std::ptr::null_mut() } else { std::ptr::addr_of_mut!((*this).lock) }
}
unsafe extern "win64" fn streambuf_setlock(this: *mut Streambuf) {
    if !this.is_null() {
        (*this).do_lock = 1;
    }
}
unsafe extern "win64" fn streambuf_clrlock(this: *mut Streambuf) {
    if !this.is_null() {
        (*this).do_lock = 0;
    }
}
unsafe extern "win64" fn streambuf_lock(this: *mut Streambuf) {
    if !this.is_null() && (*this).do_lock != 0 {
        EnterCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    }
}
unsafe extern "win64" fn streambuf_unlock(this: *mut Streambuf) {
    if !this.is_null() && (*this).do_lock != 0 {
        LeaveCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    }
}

unsafe extern "win64" fn streambuf_sync(_this: *mut Streambuf) -> i32 {
    0
}
unsafe extern "win64" fn streambuf_seekoff(
    _this: *mut Streambuf,
    _off: i32,
    _dir: i32,
    _mode: i32,
) -> i32 {
    EOF
}
unsafe extern "win64" fn streambuf_seekpos(this: *mut Streambuf, pos: i32, mode: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    com_call_slot(
        this as *mut c_void,
        3,
        pos as u32 as u64,
        SEEKDIR_BEG as u64,
        mode as u32 as u64,
        0,
        0,
        0,
        0,
    ) as i32
}
unsafe extern "win64" fn streambuf_overflow(_this: *mut Streambuf, _ch: i32) -> i32 {
    EOF
}
unsafe extern "win64" fn streambuf_underflow(_this: *mut Streambuf) -> i32 {
    EOF
}
unsafe extern "win64" fn streambuf_pbackfail(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if (*this).eback < (*this).gptr {
        (*this).gptr = (*this).gptr.sub(1);
        std::ptr::write_unaligned((*this).gptr, ch as u8);
        return ch & 0xFF;
    }
    EOF
}

unsafe extern "win64" fn streambuf_sputc(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if (*this).pptr < (*this).epptr {
        std::ptr::write_unaligned((*this).pptr, ch as u8);
        (*this).pptr = (*this).pptr.add(1);
        return ch & 0xFF;
    }
    com_call_slot(this as *mut c_void, 7, ch as u32 as u64, 0, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn streambuf_sgetc(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if (*this).gptr < (*this).egptr {
        return std::ptr::read_unaligned((*this).gptr) as i32;
    }
    com_call_slot(this as *mut c_void, 8, 0, 0, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn streambuf_sbumpc(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let ch = streambuf_sgetc(this);
    if ch != EOF && (*this).gptr < (*this).egptr {
        (*this).gptr = (*this).gptr.add(1);
    }
    ch
}

unsafe extern "win64" fn streambuf_stossc(this: *mut Streambuf) {
    let _ = streambuf_sbumpc(this);
}

unsafe extern "win64" fn streambuf_snextc(this: *mut Streambuf) -> i32 {
    if streambuf_sbumpc(this) == EOF {
        EOF
    } else {
        streambuf_sgetc(this)
    }
}

unsafe extern "win64" fn streambuf_sputbackc(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if (*this).eback < (*this).gptr && std::ptr::read_unaligned((*this).gptr.sub(1)) == ch as u8 {
        (*this).gptr = (*this).gptr.sub(1);
        return ch & 0xFF;
    }
    com_call_slot(this as *mut c_void, 9, ch as u32 as u64, 0, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn streambuf_xsputn(
    this: *mut Streambuf,
    s: *const u8,
    n: i32,
) -> i32 {
    if this.is_null() || s.is_null() || n <= 0 {
        return 0;
    }
    let mut put = 0i32;
    while put < n {
        let ch = std::ptr::read_unaligned(s.add(put as usize)) as i32;
        if streambuf_sputc(this, ch) == EOF {
            break;
        }
        put += 1;
    }
    put
}

unsafe extern "win64" fn streambuf_xsgetn(this: *mut Streambuf, s: *mut u8, n: i32) -> i32 {
    if this.is_null() || s.is_null() || n <= 0 {
        return 0;
    }
    let mut got = 0i32;
    while got < n {
        let ch = streambuf_sbumpc(this);
        if ch == EOF {
            break;
        }
        std::ptr::write_unaligned(s.add(got as usize), ch as u8);
        got += 1;
    }
    got
}

unsafe extern "win64" fn streambuf_sputn(this: *mut Streambuf, s: *const u8, n: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    com_call_slot(this as *mut c_void, 5, s as u64, n as u32 as u64, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn streambuf_sgetn(this: *mut Streambuf, s: *mut u8, n: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    com_call_slot(this as *mut c_void, 6, s as u64, n as u32 as u64, 0, 0, 0, 0, 0) as i32
}

// ---------------------------------------------------------------------------
// 6. `filebuf`, `strstreambuf`, `stdiobuf`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn filebuf_ctor(this: *mut Filebuf) -> *mut Filebuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    streambuf_ctor(&mut (*this).base);
    (*this).base.vtable = &FILEBUF_VTBL;
    (*this).fd = -1;
    (*this).close_flag = 0;
    this
}

unsafe extern "win64" fn filebuf_fd_ctor(this: *mut Filebuf, fd: i32) -> *mut Filebuf {
    filebuf_ctor(this);
    if !this.is_null() && fd >= 0 {
        (*this).fd = fd;
    }
    this
}

unsafe extern "win64" fn filebuf_fd_reserve_ctor(
    this: *mut Filebuf,
    fd: i32,
    buf: *mut u8,
    len: i32,
) -> *mut Filebuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    streambuf_reserve_ctor(&mut (*this).base, buf, len);
    (*this).base.vtable = &FILEBUF_VTBL;
    (*this).fd = fd;
    (*this).close_flag = 0;
    this
}

unsafe extern "win64" fn filebuf_copy_ctor(
    this: *mut Filebuf,
    copy: *const Filebuf,
) -> *mut Filebuf {
    if this.is_null() || copy.is_null() {
        return this;
    }
    streambuf_copy_ctor(&mut (*this).base, &(*copy).base);
    (*this).base.vtable = &FILEBUF_VTBL;
    (*this).fd = (*copy).fd;
    (*this).close_flag = (*copy).close_flag;
    this
}

unsafe extern "win64" fn filebuf_assign(this: *mut Filebuf, rhs: *const Filebuf) -> *mut Filebuf {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    streambuf_assign(&mut (*this).base, &(*rhs).base);
    (*this).fd = (*rhs).fd;
    (*this).close_flag = (*rhs).close_flag;
    this
}

unsafe extern "win64" fn filebuf_dtor(this: *mut Filebuf) {
    if this.is_null() {
        return;
    }
    if (*this).close_flag != 0 {
        filebuf_close(this);
    } else {
        filebuf_sync(&mut (*this).base);
    }
    streambuf_dtor(&mut (*this).base);
}

unsafe extern "win64" fn filebuf_vector_dtor(this: *mut Streambuf, flags: u32) -> *mut c_void {
    filebuf_dtor(this as *mut Filebuf);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this as *mut c_void);
    }
    this as *mut c_void
}

unsafe extern "win64" fn filebuf_fd(this: *const Filebuf) -> i32 {
    if this.is_null() { -1 } else { (*this).fd }
}

unsafe extern "win64" fn filebuf_is_open(this: *const Filebuf) -> i32 {
    i32::from(!this.is_null() && (*this).fd >= 0)
}

unsafe extern "win64" fn filebuf_attach(this: *mut Filebuf, fd: i32) -> *mut Filebuf {
    if this.is_null() || (*this).fd >= 0 || fd < 0 {
        return std::ptr::null_mut();
    }
    (*this).fd = fd;
    (*this).close_flag = 0;
    this
}

unsafe extern "win64" fn filebuf_close(this: *mut Filebuf) -> *mut Filebuf {
    if this.is_null() || (*this).fd < 0 {
        return std::ptr::null_mut();
    }
    let _ = filebuf_sync(&mut (*this).base);
    let rc = _close((*this).fd);
    (*this).fd = -1;
    (*this).close_flag = 0;
    if rc == 0 { this } else { std::ptr::null_mut() }
}

unsafe extern "win64" fn filebuf_open(
    this: *mut Filebuf,
    filename: *const u8,
    mode: i32,
    _prot: i32,
) -> *mut Filebuf {
    if this.is_null() || filename.is_null() || (*this).fd >= 0 {
        return std::ptr::null_mut();
    }
    let mut oflag = if (mode & (OPENMODE_IN | OPENMODE_OUT)) == (OPENMODE_IN | OPENMODE_OUT) {
        2 // _O_RDWR
    } else if (mode & OPENMODE_OUT) != 0 {
        1 // _O_WRONLY
    } else {
        0 // _O_RDONLY
    };
    if (mode & OPENMODE_APP) != 0 {
        oflag |= 0x0008; // _O_APPEND
    }
    if (mode & OPENMODE_TRUNC) != 0 {
        oflag |= 0x0200; // _O_TRUNC
    }
    if (mode & OPENMODE_OUT) != 0 && (mode & OPENMODE_NOCREATE) == 0 {
        oflag |= 0x0100; // _O_CREAT
    }
    if (mode & OPENMODE_NOREPLACE) != 0 {
        oflag |= 0x0400; // _O_EXCL
    }
    if (mode & OPENMODE_BINARY) != 0 {
        oflag |= 0x8000; // _O_BINARY
    }
    let fd = _open(filename, oflag, 0o666);
    if fd < 0 {
        return std::ptr::null_mut();
    }
    (*this).fd = fd;
    (*this).close_flag = 1;
    if (mode & OPENMODE_ATE) != 0 {
        let _ = _lseek(fd, 0, SEEKDIR_END);
    }
    this
}

unsafe extern "win64" fn filebuf_setmode(this: *mut Filebuf, mode: i32) -> i32 {
    if this.is_null() || (*this).fd < 0 {
        return -1;
    }
    _setmode((*this).fd, mode)
}

unsafe extern "win64" fn filebuf_setbuf(
    this: *mut Streambuf,
    buf: *mut u8,
    len: i32,
) -> *mut Streambuf {
    streambuf_setbuf(this, buf, len)
}

unsafe extern "win64" fn filebuf_sync(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let fb = this as *mut Filebuf;
    if (*fb).fd < 0 {
        return 0;
    }
    let waiting = streambuf_out_waiting(this);
    if waiting > 0 {
        let written = _write((*fb).fd, (*this).pbase as *const c_void, waiting as u32);
        streambuf_setp(this, (*this).base, (*this).ebuf);
        if written != waiting {
            return EOF;
        }
    }
    let avail = streambuf_in_avail(this);
    if avail > 0 {
        let _ = _lseek((*fb).fd, -avail, SEEKDIR_CUR);
        streambuf_setg(this, (*this).base, (*this).base, (*this).base);
    }
    0
}

unsafe extern "win64" fn filebuf_overflow(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let fb = this as *mut Filebuf;
    if (*fb).fd < 0 {
        return EOF;
    }
    if (*this).unbuffered != 0 {
        if ch == EOF {
            return 0;
        }
        let b = ch as u8;
        let w = _write((*fb).fd, (&b as *const u8) as *const c_void, 1);
        return if w == 1 { ch & 0xFF } else { EOF };
    }
    if (*this).base.is_null() && streambuf_allocate(this) == EOF {
        return EOF;
    }
    let waiting = streambuf_out_waiting(this);
    if waiting > 0 {
        let w = _write((*fb).fd, (*this).pbase as *const c_void, waiting as u32);
        if w != waiting {
            return EOF;
        }
    }
    streambuf_setp(this, (*this).base, (*this).ebuf);
    if ch != EOF {
        if (*this).pptr < (*this).epptr {
            std::ptr::write_unaligned((*this).pptr, ch as u8);
            (*this).pptr = (*this).pptr.add(1);
            return ch & 0xFF;
        }
        let b = ch as u8;
        let w = _write((*fb).fd, (&b as *const u8) as *const c_void, 1);
        return if w == 1 { ch & 0xFF } else { EOF };
    }
    0
}

unsafe extern "win64" fn filebuf_underflow(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let fb = this as *mut Filebuf;
    if (*fb).fd < 0 {
        return EOF;
    }
    if (*this).gptr < (*this).egptr {
        return std::ptr::read_unaligned((*this).gptr) as i32;
    }
    let _ = filebuf_sync(this);
    if (*this).unbuffered != 0 {
        let mut b = 0u8;
        let r = _read((*fb).fd, (&mut b as *mut u8) as *mut c_void, 1);
        if r != 1 {
            return EOF;
        }
        (*this).stored_char = b as i32;
        return b as i32;
    }
    if (*this).base.is_null() && streambuf_allocate(this) == EOF {
        return EOF;
    }
    let cap = streambuf_blen(this);
    let r = _read((*fb).fd, (*this).base as *mut c_void, cap as u32);
    if r <= 0 {
        return EOF;
    }
    streambuf_setg(this, (*this).base, (*this).base, (*this).base.add(r as usize));
    std::ptr::read_unaligned((*this).gptr) as i32
}

unsafe extern "win64" fn filebuf_seekoff(
    this: *mut Streambuf,
    off: i32,
    dir: i32,
    _mode: i32,
) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let fb = this as *mut Filebuf;
    if (*fb).fd < 0 {
        return EOF;
    }
    let _ = filebuf_sync(this);
    _lseek((*fb).fd, off, dir)
}

// `strstreambuf`

unsafe fn strstreambuf_alloc_mem(ssb: *mut Strstreambuf, size: usize) -> *mut u8 {
    if (*ssb).f_alloc != 0 {
        crate::call_guest8((*ssb).f_alloc, size as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
    } else {
        crate::ucrt::heap::malloc(size) as *mut u8
    }
}

unsafe fn strstreambuf_free_mem(ssb: *mut Strstreambuf, ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    if (*ssb).f_free != 0 {
        let _ = crate::call_guest8((*ssb).f_free, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    } else {
        crate::ucrt::heap::free(ptr as *mut c_void);
    }
}

unsafe extern "win64" fn strstreambuf_ctor(this: *mut Strstreambuf) -> *mut Strstreambuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    streambuf_ctor(&mut (*this).base);
    (*this).base.vtable = &STRSTREAMBUF_VTBL;
    (*this).dynamic = 1;
    (*this).increase = 1;
    (*this).unknown = 0;
    (*this).constant = 0;
    (*this).f_alloc = 0;
    (*this).f_free = 0;
    this
}

unsafe extern "win64" fn strstreambuf_dynamic_ctor(
    this: *mut Strstreambuf,
    n: i32,
) -> *mut Strstreambuf {
    strstreambuf_ctor(this);
    if !this.is_null() && n > 0 {
        (*this).increase = n;
    }
    this
}

unsafe extern "win64" fn strstreambuf_funcs_ctor(
    this: *mut Strstreambuf,
    f_alloc: usize,
    f_free: usize,
) -> *mut Strstreambuf {
    strstreambuf_ctor(this);
    if !this.is_null() {
        (*this).f_alloc = f_alloc;
        (*this).f_free = f_free;
    }
    this
}

unsafe extern "win64" fn strstreambuf_buffer_ctor(
    this: *mut Strstreambuf,
    buf: *mut u8,
    size: i32,
    pstart: *mut u8,
) -> *mut Strstreambuf {
    strstreambuf_ctor(this);
    if this.is_null() {
        return std::ptr::null_mut();
    }
    (*this).dynamic = 0;
    if !buf.is_null() {
        let len = if size > 0 {
            size as usize
        } else if size == 0 {
            let mut l = 0usize;
            while std::ptr::read_unaligned(buf.add(l)) != 0 {
                l += 1;
            }
            l
        } else {
            // Matching Wine INT_MAX, clamped so `buf + len` never wraps past `isize::MAX`.
            (i32::MAX as usize).min((isize::MAX as usize).saturating_sub(buf as usize))
        };
        let end = buf.wrapping_add(len);
        streambuf_setb(&mut (*this).base, buf, end, 0);
        if pstart.is_null() {
            streambuf_setg(&mut (*this).base, buf, buf, end);
            streambuf_setp(&mut (*this).base, std::ptr::null_mut(), std::ptr::null_mut());
        } else {
            streambuf_setg(&mut (*this).base, buf, buf, pstart);
            streambuf_setp(&mut (*this).base, pstart, end);
        }
    }
    this
}

unsafe extern "win64" fn strstreambuf_copy_ctor(
    this: *mut Strstreambuf,
    copy: *const Strstreambuf,
) -> *mut Strstreambuf {
    if this.is_null() || copy.is_null() {
        return this;
    }
    streambuf_copy_ctor(&mut (*this).base, &(*copy).base);
    (*this).base.vtable = &STRSTREAMBUF_VTBL;
    (*this).dynamic = (*copy).dynamic;
    (*this).increase = (*copy).increase;
    (*this).unknown = (*copy).unknown;
    (*this).constant = (*copy).constant;
    (*this).f_alloc = (*copy).f_alloc;
    (*this).f_free = (*copy).f_free;
    this
}

unsafe extern "win64" fn strstreambuf_assign(
    this: *mut Strstreambuf,
    rhs: *const Strstreambuf,
) -> *mut Strstreambuf {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    streambuf_assign(&mut (*this).base, &(*rhs).base);
    (*this).dynamic = (*rhs).dynamic;
    (*this).increase = (*rhs).increase;
    (*this).unknown = (*rhs).unknown;
    (*this).constant = (*rhs).constant;
    (*this).f_alloc = (*rhs).f_alloc;
    (*this).f_free = (*rhs).f_free;
    this
}

unsafe extern "win64" fn strstreambuf_dtor(this: *mut Strstreambuf) {
    if this.is_null() {
        return;
    }
    if (*this).dynamic != 0 && (*this).constant == 0 && !(*this).base.base.is_null() {
        strstreambuf_free_mem(this, (*this).base.base);
        (*this).base.base = std::ptr::null_mut();
    }
    // Strstreambuf owns its own allocation lifecycle (respecting `constant`/freeze and
    // custom `f_free`); clear `base.allocated` so `streambuf_dtor` never frees it.
    (*this).base.allocated = 0;
    streambuf_dtor(&mut (*this).base);
}

unsafe extern "win64" fn strstreambuf_vector_dtor(this: *mut Streambuf, flags: u32) -> *mut c_void {
    strstreambuf_dtor(this as *mut Strstreambuf);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this as *mut c_void);
    }
    this as *mut c_void
}

unsafe extern "win64" fn strstreambuf_freeze(this: *mut Strstreambuf, freeze: i32) {
    if !this.is_null() && (*this).dynamic != 0 {
        (*this).constant = i32::from(freeze != 0);
    }
}

unsafe extern "win64" fn strstreambuf_str(this: *mut Strstreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    strstreambuf_freeze(this, 1);
    (*this).base.base
}

unsafe extern "win64" fn strstreambuf_doallocate(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let ssb = this as *mut Strstreambuf;
    if (*ssb).dynamic == 0 || (*ssb).constant != 0 {
        return EOF;
    }
    let size = ((*ssb).increase.max(1) as usize).max(64);
    let buf = strstreambuf_alloc_mem(ssb, size);
    if buf.is_null() {
        return EOF;
    }
    streambuf_setb(this, buf, buf.add(size), 0);
    streambuf_setp(this, buf, buf.add(size));
    streambuf_setg(this, buf, buf, buf);
    1
}

unsafe extern "win64" fn strstreambuf_overflow(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let ssb = this as *mut Strstreambuf;
    if (*ssb).dynamic == 0 || (*ssb).constant != 0 {
        return EOF;
    }
    if (*this).base.is_null() {
        if strstreambuf_doallocate(this) == EOF {
            return EOF;
        }
    } else if (*this).pptr >= (*this).epptr {
        let old_len = streambuf_blen(this) as usize;
        let new_len = old_len + ((*ssb).increase.max(64) as usize).max(old_len);
        let new_buf = strstreambuf_alloc_mem(ssb, new_len);
        if new_buf.is_null() {
            return EOF;
        }
        std::ptr::copy_nonoverlapping((*this).base, new_buf, old_len);
        let p_off = if (*this).pptr >= (*this).base {
            (*this).pptr as usize - (*this).base as usize
        } else {
            0
        };
        let g_off = if (*this).gptr >= (*this).base {
            (*this).gptr as usize - (*this).base as usize
        } else {
            0
        };
        let eg_off = if (*this).egptr >= (*this).base {
            (*this).egptr as usize - (*this).base as usize
        } else {
            0
        };
        strstreambuf_free_mem(ssb, (*this).base);
        (*this).base = new_buf;
        (*this).ebuf = new_buf.add(new_len);
        (*this).pbase = new_buf;
        (*this).pptr = new_buf.add(p_off);
        (*this).epptr = new_buf.add(new_len);
        (*this).eback = new_buf;
        (*this).gptr = new_buf.add(g_off);
        (*this).egptr = new_buf.add(eg_off);
    }
    if ch != EOF {
        std::ptr::write_unaligned((*this).pptr, ch as u8);
        (*this).pptr = (*this).pptr.add(1);
        if (*this).pptr > (*this).egptr {
            (*this).egptr = (*this).pptr;
        }
        return ch & 0xFF;
    }
    0
}

unsafe extern "win64" fn strstreambuf_underflow(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if (*this).gptr < (*this).egptr {
        return std::ptr::read_unaligned((*this).gptr) as i32;
    }
    if !(*this).pptr.is_null() && (*this).pptr > (*this).egptr {
        (*this).egptr = (*this).pptr;
        if (*this).gptr < (*this).egptr {
            return std::ptr::read_unaligned((*this).gptr) as i32;
        }
    }
    EOF
}

unsafe extern "win64" fn strstreambuf_sync(_this: *mut Streambuf) -> i32 {
    0
}

unsafe extern "win64" fn strstreambuf_setbuf(
    this: *mut Streambuf,
    _buf: *mut u8,
    len: i32,
) -> *mut Streambuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ssb = this as *mut Strstreambuf;
    if len > 0 {
        (*ssb).increase = len;
    }
    this
}

unsafe extern "win64" fn strstreambuf_seekoff(
    this: *mut Streambuf,
    off: i32,
    dir: i32,
    mode: i32,
) -> i32 {
    if this.is_null() || (*this).base.is_null() {
        return EOF;
    }
    let base = (*this).base as usize;
    let end = (*this).ebuf as usize;
    let mut new_pos = EOF;
    if (mode & OPENMODE_IN) != 0 {
        let origin = match dir {
            SEEKDIR_BEG => base,
            SEEKDIR_CUR => (*this).gptr as usize,
            SEEKDIR_END => (*this).egptr as usize,
            _ => return EOF,
        };
        let Some(target) = origin.checked_add_signed(off as isize) else {
            return EOF;
        };
        if target < base || target > end {
            return EOF;
        }
        (*this).gptr = target as *mut u8;
        new_pos = (target - base) as i32;
    }
    if (mode & OPENMODE_OUT) != 0 {
        let origin = match dir {
            SEEKDIR_BEG => base,
            SEEKDIR_CUR => (*this).pptr as usize,
            SEEKDIR_END => end,
            _ => return EOF,
        };
        let Some(target) = origin.checked_add_signed(off as isize) else {
            return EOF;
        };
        if target < base || target > end {
            return EOF;
        }
        (*this).pptr = target as *mut u8;
        new_pos = (target - base) as i32;
    }
    new_pos
}

// `stdiobuf`

unsafe extern "win64" fn stdiobuf_file_ctor(
    this: *mut Stdiobuf,
    file: *mut FILE,
) -> *mut Stdiobuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    streambuf_ctor(&mut (*this).base);
    (*this).base.vtable = &STDIOBUF_VTBL;
    (*this).base.unbuffered = 1;
    (*this).file = file;
    this
}

unsafe extern "win64" fn stdiobuf_copy_ctor(
    this: *mut Stdiobuf,
    copy: *const Stdiobuf,
) -> *mut Stdiobuf {
    if this.is_null() || copy.is_null() {
        return this;
    }
    streambuf_copy_ctor(&mut (*this).base, &(*copy).base);
    (*this).base.vtable = &STDIOBUF_VTBL;
    (*this).file = (*copy).file;
    this
}

unsafe extern "win64" fn stdiobuf_assign(
    this: *mut Stdiobuf,
    rhs: *const Stdiobuf,
) -> *mut Stdiobuf {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    streambuf_assign(&mut (*this).base, &(*rhs).base);
    (*this).file = (*rhs).file;
    this
}

unsafe extern "win64" fn stdiobuf_dtor(this: *mut Stdiobuf) {
    if !this.is_null() {
        stdiobuf_sync(&mut (*this).base);
        streambuf_dtor(&mut (*this).base);
    }
}

unsafe extern "win64" fn stdiobuf_vector_dtor(this: *mut Streambuf, flags: u32) -> *mut c_void {
    stdiobuf_dtor(this as *mut Stdiobuf);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this as *mut c_void);
    }
    this as *mut c_void
}

unsafe extern "win64" fn stdiobuf_stdiofile(this: *const Stdiobuf) -> *mut FILE {
    if this.is_null() { std::ptr::null_mut() } else { (*this).file }
}

unsafe extern "win64" fn stdiobuf_setrwbuf(this: *mut Stdiobuf, r: i32, w: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    (*this).base.unbuffered = i32::from(r == 0 && w == 0);
    1
}

unsafe extern "win64" fn stdiobuf_sync(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let sb = this as *mut Stdiobuf;
    if (*sb).file.is_null() {
        return 0;
    }
    fflush((*sb).file)
}

unsafe extern "win64" fn stdiobuf_overflow(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let sb = this as *mut Stdiobuf;
    if (*sb).file.is_null() {
        return EOF;
    }
    if ch == EOF {
        return fflush((*sb).file);
    }
    fputc(ch, (*sb).file)
}

unsafe extern "win64" fn stdiobuf_underflow(this: *mut Streambuf) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let sb = this as *mut Stdiobuf;
    if (*sb).file.is_null() {
        return EOF;
    }
    let c = fgetc((*sb).file);
    if c != EOF {
        ungetc(c, (*sb).file);
    }
    c
}

unsafe extern "win64" fn stdiobuf_pbackfail(this: *mut Streambuf, ch: i32) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let sb = this as *mut Stdiobuf;
    if (*sb).file.is_null() {
        return EOF;
    }
    ungetc(ch, (*sb).file)
}

unsafe extern "win64" fn stdiobuf_seekoff(
    this: *mut Streambuf,
    off: i32,
    dir: i32,
    _mode: i32,
) -> i32 {
    if this.is_null() {
        return EOF;
    }
    let sb = this as *mut Stdiobuf;
    if (*sb).file.is_null() {
        return EOF;
    }
    if fseek((*sb).file, off, dir) != 0 {
        return EOF;
    }
    ftell((*sb).file)
}

// ---------------------------------------------------------------------------
// 7. `ios`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ios_ctor(this: *mut Ios) -> *mut Ios {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(this, zero_ios());
    InitializeCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    this
}

unsafe extern "win64" fn ios_sb_ctor(this: *mut Ios, sb: *mut Streambuf) -> *mut Ios {
    ios_ctor(this);
    ios_init(this, sb);
    this
}

unsafe extern "win64" fn ios_copy_ctor(this: *mut Ios, copy: *const Ios) -> *mut Ios {
    ios_ctor(this);
    ios_assign(this, copy)
}

unsafe extern "win64" fn ios_init(this: *mut Ios, sb: *mut Streambuf) {
    if this.is_null() {
        return;
    }
    (*this).sb = sb;
    (*this).state = if sb.is_null() { IOSTATE_BADBIT } else { IOSTATE_GOODBIT };
    (*this).delbuf = 0;
    (*this).tie = std::ptr::null_mut();
    (*this).flags = FLAGS_SKIPWS | FLAGS_DEC;
    (*this).precision = 6;
    (*this).fill = b' ';
    (*this).width = 0;
}

unsafe extern "win64" fn ios_dtor(this: *mut Ios) {
    if this.is_null() {
        return;
    }
    if (*this).delbuf != 0 && !(*this).sb.is_null() {
        // Call virtual scalar deleting dtor (slot 0, flags=1)
        let _ = com_call_slot((*this).sb as *mut c_void, 0, 1, 0, 0, 0, 0, 0, 0);
        (*this).sb = std::ptr::null_mut();
    }
    DeleteCriticalSection(std::ptr::addr_of_mut!((*this).lock));
}

unsafe extern "win64" fn ios_vector_dtor(this: *mut c_void, flags: u32) -> *mut c_void {
    ios_dtor(this as *mut Ios);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this);
    }
    this
}

unsafe extern "win64" fn ios_assign(this: *mut Ios, rhs: *const Ios) -> *mut Ios {
    if this.is_null() || rhs.is_null() || this as *const _ == rhs {
        return this;
    }
    (*this).sb = (*rhs).sb;
    (*this).state = (*rhs).state;
    (*this).special = (*rhs).special;
    (*this).delbuf = 0;
    (*this).tie = (*rhs).tie;
    (*this).flags = (*rhs).flags;
    (*this).precision = (*rhs).precision;
    (*this).fill = (*rhs).fill;
    (*this).width = (*rhs).width;
    this
}

unsafe extern "win64" fn ios_rdstate(this: *const Ios) -> i32 {
    if this.is_null() { IOSTATE_BADBIT } else { (*this).state }
}
unsafe extern "win64" fn ios_clear(this: *mut Ios, state: i32) {
    if !this.is_null() {
        (*this).state = if (*this).sb.is_null() { state | IOSTATE_BADBIT } else { state };
    }
}
unsafe extern "win64" fn ios_good(this: *const Ios) -> i32 {
    i32::from(ios_rdstate(this) == IOSTATE_GOODBIT)
}
unsafe extern "win64" fn ios_eof(this: *const Ios) -> i32 {
    i32::from((ios_rdstate(this) & IOSTATE_EOFBIT) != 0)
}
unsafe extern "win64" fn ios_fail(this: *const Ios) -> i32 {
    i32::from((ios_rdstate(this) & (IOSTATE_FAILBIT | IOSTATE_BADBIT)) != 0)
}
unsafe extern "win64" fn ios_bad(this: *const Ios) -> i32 {
    i32::from((ios_rdstate(this) & IOSTATE_BADBIT) != 0)
}
unsafe extern "win64" fn ios_op_not(this: *const Ios) -> i32 {
    ios_fail(this)
}
unsafe extern "win64" fn ios_op_void(this: *const Ios) -> *mut c_void {
    if ios_fail(this) != 0 {
        std::ptr::null_mut()
    } else {
        this as *mut c_void
    }
}
unsafe extern "win64" fn ios_rdbuf(this: *const Ios) -> *mut Streambuf {
    if this.is_null() { std::ptr::null_mut() } else { (*this).sb }
}
unsafe extern "win64" fn ios_delbuf_get(this: *const Ios) -> i32 {
    if this.is_null() { 0 } else { (*this).delbuf }
}
unsafe extern "win64" fn ios_delbuf_set(this: *mut Ios, d: i32) {
    if !this.is_null() {
        (*this).delbuf = d;
    }
}
unsafe extern "win64" fn ios_fill_get(this: *const Ios) -> i8 {
    if this.is_null() { b' ' as i8 } else { (*this).fill as i8 }
}
unsafe extern "win64" fn ios_fill_set(this: *mut Ios, f: i8) -> i8 {
    if this.is_null() {
        return b' ' as i8;
    }
    let old = (*this).fill as i8;
    (*this).fill = f as u8;
    old
}
unsafe extern "win64" fn ios_flags_get(this: *const Ios) -> i32 {
    if this.is_null() { 0 } else { (*this).flags }
}
unsafe extern "win64" fn ios_flags_set(this: *mut Ios, f: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = (*this).flags;
    (*this).flags = f;
    old
}
unsafe extern "win64" fn ios_setf(this: *mut Ios, f: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = (*this).flags;
    (*this).flags |= f;
    old
}
unsafe extern "win64" fn ios_setf_mask(this: *mut Ios, f: i32, mask: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = (*this).flags;
    (*this).flags = (old & !mask) | (f & mask);
    old
}
unsafe extern "win64" fn ios_unsetf(this: *mut Ios, mask: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = (*this).flags;
    (*this).flags &= !mask;
    old
}
unsafe extern "win64" fn ios_precision_get(this: *const Ios) -> i32 {
    if this.is_null() { 6 } else { (*this).precision }
}
unsafe extern "win64" fn ios_precision_set(this: *mut Ios, p: i32) -> i32 {
    if this.is_null() {
        return 6;
    }
    let old = (*this).precision;
    (*this).precision = p;
    old
}
unsafe extern "win64" fn ios_width_get(this: *const Ios) -> i32 {
    if this.is_null() { 0 } else { (*this).width }
}
unsafe extern "win64" fn ios_width_set(this: *mut Ios, w: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = (*this).width;
    (*this).width = w;
    old
}
unsafe extern "win64" fn ios_tie_get(this: *const Ios) -> *mut Ostream {
    if this.is_null() { std::ptr::null_mut() } else { (*this).tie }
}
unsafe extern "win64" fn ios_tie_set(this: *mut Ios, t: *mut Ostream) -> *mut Ostream {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let old = (*this).tie;
    (*this).tie = t;
    old
}
unsafe extern "win64" fn ios_bitalloc() -> i32 {
    let mut cur = IOS_MAXBIT.load(Ordering::Acquire);
    loop {
        let next = cur.wrapping_shl(1);
        if next == 0 {
            return 0;
        }
        match IOS_MAXBIT.compare_exchange(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(v) => cur = v,
        }
    }
}
unsafe extern "win64" fn ios_xalloc() -> i32 {
    let idx = IOS_CURINDEX.fetch_add(1, Ordering::AcqRel) + 1;
    if (idx as usize) < STATEBUF_SIZE { idx } else { -1 }
}
unsafe extern "win64" fn ios_iword(this: *mut Ios, idx: i32) -> *mut i32 {
    let _ = this;
    let slot = if idx >= 0 && (idx as usize) < STATEBUF_SIZE { idx as usize } else { 0 };
    &IOS_STATEBUF[slot] as *const AtomicUsize as *mut i32
}
unsafe extern "win64" fn ios_pword(this: *mut Ios, idx: i32) -> *mut *mut c_void {
    let _ = this;
    let slot = if idx >= 0 && (idx as usize) < STATEBUF_SIZE { idx as usize } else { 0 };
    &IOS_STATEBUF[slot] as *const AtomicUsize as *mut *mut c_void
}
unsafe extern "win64" fn ios_lockptr(this: *mut Ios) -> *mut CriticalSection {
    if this.is_null() { std::ptr::null_mut() } else { std::ptr::addr_of_mut!((*this).lock) }
}
unsafe extern "win64" fn ios_setlock(this: *mut Ios) {
    if !this.is_null() {
        (*this).do_lock = 1;
        if !(*this).sb.is_null() {
            streambuf_setlock((*this).sb);
        }
    }
}
unsafe extern "win64" fn ios_clrlock(this: *mut Ios) {
    if !this.is_null() {
        (*this).do_lock = 0;
        if !(*this).sb.is_null() {
            streambuf_clrlock((*this).sb);
        }
    }
}
unsafe extern "win64" fn ios_lock(this: *mut Ios) {
    if !this.is_null() && (*this).do_lock != 0 {
        EnterCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    }
}
unsafe extern "win64" fn ios_unlock(this: *mut Ios) {
    if !this.is_null() && (*this).do_lock != 0 {
        LeaveCriticalSection(std::ptr::addr_of_mut!((*this).lock));
    }
}
unsafe extern "win64" fn ios_lockbuf(this: *mut Ios) {
    if !this.is_null() && !(*this).sb.is_null() {
        streambuf_lock((*this).sb);
    }
}
unsafe extern "win64" fn ios_unlockbuf(this: *mut Ios) {
    if !this.is_null() && !(*this).sb.is_null() {
        streambuf_unlock((*this).sb);
    }
}
unsafe extern "win64" fn ios_lockc() {
    EnterCriticalSection(IOS_STATIC_LOCK.0.get());
}
unsafe extern "win64" fn ios_unlockc() {
    LeaveCriticalSection(IOS_STATIC_LOCK.0.get());
}
unsafe extern "win64" fn ios_sync_with_stdio() {
    IOS_SUNK_WITH_STDIO.store(1, Ordering::Release);
}
unsafe extern "win64" fn ios_dec(ios: *mut Ios) -> *mut Ios {
    ios_setf_mask(ios, FLAGS_DEC, IOS_BASEFIELD);
    ios
}
unsafe extern "win64" fn ios_hex(ios: *mut Ios) -> *mut Ios {
    ios_setf_mask(ios, FLAGS_HEX, IOS_BASEFIELD);
    ios
}
unsafe extern "win64" fn ios_oct(ios: *mut Ios) -> *mut Ios {
    ios_setf_mask(ios, FLAGS_OCT, IOS_BASEFIELD);
    ios
}

// ---------------------------------------------------------------------------
// 8. `ostream` & `ostream_withassign`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ostream_ctor(this: *mut Ostream, virt: i32) -> *mut Ostream {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if virt != 0 {
        (*this).vbtable = OSTREAM_VBTABLE.as_ptr();
        ios_ctor(ios_of(this as *mut c_void));
    }
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() {
        (*ios).vtable = &OSTREAM_VTBL;
    }
    (*this).unknown = 0;
    this
}

unsafe extern "win64" fn ostream_sb_ctor(
    this: *mut Ostream,
    sb: *mut Streambuf,
    virt: i32,
) -> *mut Ostream {
    ostream_ctor(this, virt);
    ios_init(ios_of(this as *mut c_void), sb);
    this
}

unsafe extern "win64" fn ostream_copy_ctor(
    this: *mut Ostream,
    copy: *const Ostream,
    virt: i32,
) -> *mut Ostream {
    ostream_ctor(this, virt);
    if !copy.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(copy as *mut c_void));
    }
    this
}

unsafe extern "win64" fn ostream_dtor(_this: *mut Ostream) {}

unsafe extern "win64" fn ostream_vbase_dtor(this: *mut Ostream) {
    if !this.is_null() {
        ostream_dtor(this);
        ios_dtor(ios_of(this as *mut c_void));
    }
}

unsafe extern "win64" fn ostream_vector_dtor(this: *mut c_void, flags: u32) -> *mut c_void {
    let base = (this as *mut u8).sub(16) as *mut Ostream;
    ostream_vbase_dtor(base);
    if (flags & 1) != 0 {
        crate::ucrt::heap::free(base as *mut c_void);
    }
    base as *mut c_void
}

unsafe extern "win64" fn ostream_assign(
    this: *mut Ostream,
    rhs: *const Ostream,
) -> *mut Ostream {
    if !this.is_null() && !rhs.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(rhs as *mut c_void));
    }
    this
}

unsafe extern "win64" fn ostream_assign_sb(
    this: *mut Ostream,
    sb: *mut Streambuf,
) -> *mut Ostream {
    if !this.is_null() {
        ios_init(ios_of(this as *mut c_void), sb);
    }
    this
}

unsafe extern "win64" fn ostream_opfx(this: *mut Ostream) -> i32 {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).state != IOSTATE_GOODBIT {
        return 0;
    }
    if !(*ios).tie.is_null() {
        let _ = ostream_flush((*ios).tie);
    }
    1
}

unsafe extern "win64" fn ostream_osfx(this: *mut Ostream) {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() {
        return;
    }
    (*ios).width = 0;
    if ((*ios).flags & (FLAGS_UNITBUF | FLAGS_STDIO)) != 0 {
        let _ = ostream_flush(this);
    }
}

unsafe extern "win64" fn ostream_flush(this: *mut Ostream) -> *mut Ostream {
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() && !(*ios).sb.is_null() {
        let rc = com_call_slot((*ios).sb as *mut c_void, 1, 0, 0, 0, 0, 0, 0, 0) as i32;
        if rc == EOF {
            (*ios).state |= IOSTATE_BADBIT;
        }
    }
    this
}

unsafe extern "win64" fn ostream_put(this: *mut Ostream, ch: i32) -> *mut Ostream {
    if ostream_opfx(this) != 0 {
        let ios = ios_of(this as *mut c_void);
        if (*ios).sb.is_null() || streambuf_sputc((*ios).sb, ch & 0xFF) == EOF {
            (*ios).state |= IOSTATE_BADBIT;
        }
        ostream_osfx(this);
    }
    this
}

unsafe extern "win64" fn ostream_write(
    this: *mut Ostream,
    s: *const u8,
    n: i32,
) -> *mut Ostream {
    if ostream_opfx(this) != 0 {
        let ios = ios_of(this as *mut c_void);
        if !s.is_null() && n > 0 {
            if (*ios).sb.is_null() || streambuf_sputn((*ios).sb, s, n) != n {
                (*ios).state |= IOSTATE_BADBIT;
            }
        }
        ostream_osfx(this);
    }
    this
}

unsafe fn ostream_write_formatted(this: *mut Ostream, prefix: &[u8], body: &[u8]) -> *mut Ostream {
    if ostream_opfx(this) == 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let sb = (*ios).sb;
    if sb.is_null() {
        (*ios).state |= IOSTATE_BADBIT;
        return this;
    }
    let total = prefix.len() + body.len();
    let width = (*ios).width.max(0) as usize;
    let pad = width.saturating_sub(total);
    let fill = (*ios).fill;
    let flags = (*ios).flags;

    let write_pad = |count: usize| -> bool {
        for _ in 0..count {
            if streambuf_sputc(sb, fill as i32) == EOF {
                return false;
            }
        }
        true
    };
    let mut ok = true;
    if (flags & FLAGS_LEFT) != 0 {
        ok &= streambuf_sputn(sb, prefix.as_ptr(), prefix.len() as i32) == prefix.len() as i32;
        ok &= streambuf_sputn(sb, body.as_ptr(), body.len() as i32) == body.len() as i32;
        ok &= write_pad(pad);
    } else if (flags & FLAGS_INTERNAL) != 0 {
        ok &= streambuf_sputn(sb, prefix.as_ptr(), prefix.len() as i32) == prefix.len() as i32;
        ok &= write_pad(pad);
        ok &= streambuf_sputn(sb, body.as_ptr(), body.len() as i32) == body.len() as i32;
    } else {
        ok &= write_pad(pad);
        ok &= streambuf_sputn(sb, prefix.as_ptr(), prefix.len() as i32) == prefix.len() as i32;
        ok &= streambuf_sputn(sb, body.as_ptr(), body.len() as i32) == body.len() as i32;
    }
    if !ok {
        (*ios).state |= IOSTATE_BADBIT;
    }
    ostream_osfx(this);
    this
}

unsafe extern "win64" fn ostream_writepad(
    this: *mut Ostream,
    prefix: *const u8,
    body: *const u8,
) -> *mut Ostream {
    let mut p = Vec::new();
    if !prefix.is_null() {
        let mut i = 0usize;
        loop {
            let b = std::ptr::read_unaligned(prefix.add(i));
            if b == 0 {
                break;
            }
            p.push(b);
            i += 1;
        }
    }
    let mut b_vec = Vec::new();
    if !body.is_null() {
        let mut i = 0usize;
        loop {
            let b = std::ptr::read_unaligned(body.add(i));
            if b == 0 {
                break;
            }
            b_vec.push(b);
            i += 1;
        }
    }
    ostream_write_formatted(this, &p, &b_vec)
}

unsafe extern "win64" fn ostream_print_char(this: *mut Ostream, ch: i32) -> *mut Ostream {
    let b = [ch as u8];
    ostream_write_formatted(this, &[], &b)
}

unsafe extern "win64" fn ostream_print_str(this: *mut Ostream, s: *const u8) -> *mut Ostream {
    if s.is_null() {
        return ostream_write_formatted(this, &[], b"(null)");
    }
    let mut bytes = Vec::new();
    let mut i = 0usize;
    loop {
        let b = std::ptr::read_unaligned(s.add(i));
        if b == 0 {
            break;
        }
        bytes.push(b);
        i += 1;
    }
    ostream_write_formatted(this, &[], &bytes)
}

unsafe extern "win64" fn ostream_print_int(this: *mut Ostream, v: i32) -> *mut Ostream {
    let ios = ios_of(this as *mut c_void);
    let flags = if ios.is_null() { FLAGS_DEC } else { (*ios).flags };
    let (prefix, body) = if (flags & FLAGS_HEX) != 0 {
        let p = if (flags & FLAGS_SHOWBASE) != 0 {
            if (flags & FLAGS_UPPERCASE) != 0 { "0X" } else { "0x" }
        } else {
            ""
        };
        let b = if (flags & FLAGS_UPPERCASE) != 0 {
            format!("{:X}", v as u32)
        } else {
            format!("{:x}", v as u32)
        };
        (p.to_string(), b)
    } else if (flags & FLAGS_OCT) != 0 {
        let p = if (flags & FLAGS_SHOWBASE) != 0 && v != 0 { "0" } else { "" };
        (p.to_string(), format!("{:o}", v as u32))
    } else if v < 0 {
        ("-".to_string(), (v as i64).unsigned_abs().to_string())
    } else if (flags & FLAGS_SHOWPOS) != 0 {
        ("+".to_string(), v.to_string())
    } else {
        (String::new(), v.to_string())
    };
    ostream_write_formatted(this, prefix.as_bytes(), body.as_bytes())
}

unsafe extern "win64" fn ostream_print_unsigned_int(this: *mut Ostream, v: u32) -> *mut Ostream {
    let ios = ios_of(this as *mut c_void);
    let flags = if ios.is_null() { FLAGS_DEC } else { (*ios).flags };
    let (prefix, body) = if (flags & FLAGS_HEX) != 0 {
        let p = if (flags & FLAGS_SHOWBASE) != 0 {
            if (flags & FLAGS_UPPERCASE) != 0 { "0X" } else { "0x" }
        } else {
            ""
        };
        let b = if (flags & FLAGS_UPPERCASE) != 0 {
            format!("{v:X}")
        } else {
            format!("{v:x}")
        };
        (p, b)
    } else if (flags & FLAGS_OCT) != 0 {
        (if (flags & FLAGS_SHOWBASE) != 0 && v != 0 { "0" } else { "" }, format!("{v:o}"))
    } else {
        ("", v.to_string())
    };
    ostream_write_formatted(this, prefix.as_bytes(), body.as_bytes())
}

unsafe extern "win64" fn ostream_print_short(this: *mut Ostream, v: i16) -> *mut Ostream {
    ostream_print_int(this, v as i32)
}

unsafe extern "win64" fn ostream_print_unsigned_short(this: *mut Ostream, v: u16) -> *mut Ostream {
    ostream_print_unsigned_int(this, v as u32)
}

unsafe extern "win64" fn ostream_print_ptr(this: *mut Ostream, p: *const c_void) -> *mut Ostream {
    let s = format!("{:016X}", p as usize);
    ostream_write_formatted(this, &[], s.as_bytes())
}

unsafe extern "win64" fn ostream_print_double_impl(this: *mut Ostream, v: f64) -> *mut Ostream {
    let ios = ios_of(this as *mut c_void);
    let prec = if ios.is_null() { 6 } else { (*ios).precision.max(0) as usize };
    let flags = if ios.is_null() { 0 } else { (*ios).flags };
    let s = if (flags & FLAGS_FIXED) != 0 {
        format!("{v:.prec$}")
    } else if (flags & FLAGS_SCIENTIFIC) != 0 {
        if (flags & FLAGS_UPPERCASE) != 0 {
            format!("{v:.prec$E}")
        } else {
            format!("{v:.prec$e}")
        }
    } else {
        format!("{v}")
    };
    ostream_write_formatted(this, &[], s.as_bytes())
}
crate::win64_bridge!(fn ostream_print_double_impl(*mut Ostream, f64) -> *mut Ostream);

unsafe extern "win64" fn ostream_print_float_impl(this: *mut Ostream, v: f32) -> *mut Ostream {
    ostream_print_double_impl(this, v as f64)
}
crate::win64_bridge!(fn ostream_print_float_impl(*mut Ostream, f32) -> *mut Ostream);

unsafe extern "win64" fn ostream_print_streambuf(
    this: *mut Ostream,
    sb: *mut Streambuf,
) -> *mut Ostream {
    if ostream_opfx(this) != 0 && !sb.is_null() {
        let ios = ios_of(this as *mut c_void);
        if !(*ios).sb.is_null() {
            loop {
                let c = streambuf_sbumpc(sb);
                if c == EOF {
                    break;
                }
                if streambuf_sputc((*ios).sb, c) == EOF {
                    (*ios).state |= IOSTATE_BADBIT;
                    break;
                }
            }
        }
        ostream_osfx(this);
    }
    this
}

unsafe extern "win64" fn ostream_print_manip(this: *mut Ostream, func: usize) -> *mut Ostream {
    if func != 0 {
        crate::call_guest8(func, this as u64, 0, 0, 0, 0, 0, 0, 0) as *mut Ostream
    } else {
        this
    }
}

unsafe extern "win64" fn ostream_print_ios_manip(this: *mut Ostream, func: usize) -> *mut Ostream {
    if func != 0 {
        let _ = crate::call_guest8(func, ios_of(this as *mut c_void) as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    this
}

unsafe extern "win64" fn ostream_seekp(this: *mut Ostream, pos: i32) -> *mut Ostream {
    ostream_seekp_offset(this, pos, SEEKDIR_BEG)
}

unsafe extern "win64" fn ostream_seekp_offset(
    this: *mut Ostream,
    off: i32,
    dir: i32,
) -> *mut Ostream {
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() && !(*ios).sb.is_null() {
        let rc = com_call_slot(
            (*ios).sb as *mut c_void,
            3,
            off as u32 as u64,
            dir as u64,
            OPENMODE_OUT as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if rc == EOF {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
    this
}

unsafe extern "win64" fn ostream_tellp(this: *mut Ostream) -> i32 {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).sb.is_null() {
        return EOF;
    }
    com_call_slot(
        (*ios).sb as *mut c_void,
        3,
        0,
        SEEKDIR_CUR as u64,
        OPENMODE_OUT as u64,
        0,
        0,
        0,
        0,
    ) as i32
}

unsafe extern "win64" fn ostream_endl(os: *mut Ostream) -> *mut Ostream {
    ostream_put(os, b'\n' as i32);
    ostream_flush(os)
}

unsafe extern "win64" fn ostream_ends(os: *mut Ostream) -> *mut Ostream {
    ostream_put(os, 0)
}

// ---------------------------------------------------------------------------
// 9. `istream` & `istream_withassign`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn istream_ctor(this: *mut Istream, virt: i32) -> *mut Istream {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if virt != 0 {
        (*this).vbtable = ISTREAM_VBTABLE.as_ptr();
        ios_ctor(ios_of(this as *mut c_void));
    }
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() {
        (*ios).vtable = &ISTREAM_VTBL;
    }
    (*this).extract_delim = 0;
    (*this).count = 0;
    this
}

unsafe extern "win64" fn istream_sb_ctor(
    this: *mut Istream,
    sb: *mut Streambuf,
    virt: i32,
) -> *mut Istream {
    istream_ctor(this, virt);
    ios_init(ios_of(this as *mut c_void), sb);
    this
}

unsafe extern "win64" fn istream_copy_ctor(
    this: *mut Istream,
    copy: *const Istream,
    virt: i32,
) -> *mut Istream {
    istream_ctor(this, virt);
    if !copy.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(copy as *mut c_void));
    }
    this
}

unsafe extern "win64" fn istream_dtor(_this: *mut Istream) {}

unsafe extern "win64" fn istream_vbase_dtor(this: *mut Istream) {
    if !this.is_null() {
        istream_dtor(this);
        ios_dtor(ios_of(this as *mut c_void));
    }
}

unsafe extern "win64" fn istream_vector_dtor(this: *mut c_void, flags: u32) -> *mut c_void {
    let base = (this as *mut u8).sub(16) as *mut Istream;
    istream_vbase_dtor(base);
    if (flags & 1) != 0 {
        crate::ucrt::heap::free(base as *mut c_void);
    }
    base as *mut c_void
}

unsafe extern "win64" fn istream_assign(this: *mut Istream, rhs: *const Istream) -> *mut Istream {
    if !this.is_null() && !rhs.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(rhs as *mut c_void));
    }
    this
}

unsafe extern "win64" fn istream_assign_sb(
    this: *mut Istream,
    sb: *mut Streambuf,
) -> *mut Istream {
    if !this.is_null() {
        ios_init(ios_of(this as *mut c_void), sb);
    }
    this
}

unsafe extern "win64" fn istream_gcount(this: *const Istream) -> i32 {
    if this.is_null() { 0 } else { (*this).count }
}

unsafe extern "win64" fn istream_eatwhite(this: *mut Istream) {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).sb.is_null() {
        return;
    }
    loop {
        let c = streambuf_sgetc((*ios).sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        if !(c as u8).is_ascii_whitespace() {
            break;
        }
        let _ = streambuf_sbumpc((*ios).sb);
    }
}

unsafe extern "win64" fn istream_ipfx(this: *mut Istream, need: i32) -> i32 {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).state != IOSTATE_GOODBIT {
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
        return 0;
    }
    if !(*ios).tie.is_null() && (need == 0 || need > streambuf_in_avail((*ios).sb)) {
        let _ = ostream_flush((*ios).tie);
    }
    if need == 0 && ((*ios).flags & FLAGS_SKIPWS) != 0 {
        istream_eatwhite(this);
    }
    i32::from((*ios).state == IOSTATE_GOODBIT)
}

unsafe extern "win64" fn istream_isfx(_this: *mut Istream) {}

unsafe extern "win64" fn istream_peek(this: *mut Istream) -> i32 {
    if istream_ipfx(this, 1) == 0 {
        return EOF;
    }
    let ios = ios_of(this as *mut c_void);
    let c = if (*ios).sb.is_null() { EOF } else { streambuf_sgetc((*ios).sb) };
    if c == EOF {
        (*ios).state |= IOSTATE_EOFBIT;
    }
    c
}

unsafe extern "win64" fn istream_get(this: *mut Istream) -> i32 {
    if this.is_null() {
        return EOF;
    }
    (*this).count = 0;
    if istream_ipfx(this, 1) == 0 {
        return EOF;
    }
    let ios = ios_of(this as *mut c_void);
    let c = if (*ios).sb.is_null() { EOF } else { streambuf_sbumpc((*ios).sb) };
    if c == EOF {
        (*ios).state |= IOSTATE_EOFBIT | IOSTATE_FAILBIT;
    } else {
        (*this).count = 1;
    }
    c
}

unsafe extern "win64" fn istream_get_char(this: *mut Istream, out: *mut u8) -> *mut Istream {
    let c = istream_get(this);
    if c != EOF && !out.is_null() {
        std::ptr::write_unaligned(out, c as u8);
    }
    this
}

unsafe extern "win64" fn istream_get_str(
    this: *mut Istream,
    buf: *mut u8,
    lim: i32,
    delim: i32,
) -> *mut Istream {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    (*this).count = 0;
    if istream_ipfx(this, 1) == 0 || buf.is_null() || lim <= 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let sb = (*ios).sb;
    if sb.is_null() {
        (*ios).state |= IOSTATE_BADBIT;
        return this;
    }
    let mut written = 0i32;
    let mut extracted = 0i32;
    while written + 1 < lim {
        let c = streambuf_sgetc(sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        if c == (delim & 0xFF) {
            if (*this).extract_delim != 0 {
                let _ = streambuf_sbumpc(sb);
                extracted += 1;
            }
            break;
        }
        let _ = streambuf_sbumpc(sb);
        std::ptr::write_unaligned(buf.add(written as usize), c as u8);
        written += 1;
        extracted += 1;
    }
    std::ptr::write_unaligned(buf.add(written as usize), 0);
    (*this).count = extracted;
    if extracted == 0 {
        (*ios).state |= IOSTATE_FAILBIT;
    }
    this
}

unsafe extern "win64" fn istream_getline(
    this: *mut Istream,
    buf: *mut u8,
    lim: i32,
    delim: i32,
) -> *mut Istream {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    (*this).extract_delim = 1;
    let r = istream_get_str(this, buf, lim, delim);
    (*this).extract_delim = 0;
    r
}

unsafe extern "win64" fn istream_get_sb(
    this: *mut Istream,
    dst: *mut Streambuf,
    delim: i32,
) -> *mut Istream {
    if this.is_null() || dst.is_null() {
        return this;
    }
    (*this).count = 0;
    if istream_ipfx(this, 1) == 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let sb = (*ios).sb;
    if sb.is_null() {
        return this;
    }
    loop {
        let c = streambuf_sgetc(sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        if c == (delim & 0xFF) {
            break;
        }
        if streambuf_sputc(dst, c) == EOF {
            break;
        }
        let _ = streambuf_sbumpc(sb);
        (*this).count += 1;
    }
    this
}

unsafe extern "win64" fn istream_ignore(
    this: *mut Istream,
    n: i32,
    delim: i32,
) -> *mut Istream {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    (*this).count = 0;
    if istream_ipfx(this, 1) == 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let sb = (*ios).sb;
    if sb.is_null() {
        return this;
    }
    while (*this).count < n {
        let c = streambuf_sbumpc(sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        (*this).count += 1;
        if c == delim {
            break;
        }
    }
    this
}

unsafe extern "win64" fn istream_putback(this: *mut Istream, ch: i32) -> *mut Istream {
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() && (*ios).state == IOSTATE_GOODBIT && !(*ios).sb.is_null() {
        if streambuf_sputbackc((*ios).sb, ch) == EOF {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
    this
}

unsafe extern "win64" fn istream_read(this: *mut Istream, buf: *mut u8, n: i32) -> *mut Istream {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    (*this).count = 0;
    if istream_ipfx(this, 1) == 0 || buf.is_null() || n <= 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    if (*ios).sb.is_null() {
        (*ios).state |= IOSTATE_BADBIT;
        return this;
    }
    let got = streambuf_sgetn((*ios).sb, buf, n);
    (*this).count = got;
    if got < n {
        (*ios).state |= IOSTATE_EOFBIT | IOSTATE_FAILBIT;
    }
    this
}

unsafe extern "win64" fn istream_read_char(this: *mut Istream, out: *mut u8) -> *mut Istream {
    if istream_ipfx(this, 0) == 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let c = if (*ios).sb.is_null() { EOF } else { streambuf_sbumpc((*ios).sb) };
    if c == EOF {
        (*ios).state |= IOSTATE_EOFBIT | IOSTATE_FAILBIT;
    } else if !out.is_null() {
        std::ptr::write_unaligned(out, c as u8);
    }
    this
}

unsafe extern "win64" fn istream_read_str(this: *mut Istream, buf: *mut u8) -> *mut Istream {
    if istream_ipfx(this, 0) == 0 || buf.is_null() {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let sb = (*ios).sb;
    if sb.is_null() {
        (*ios).state |= IOSTATE_BADBIT;
        return this;
    }
    let limit = if (*ios).width > 0 { (*ios).width as usize } else { usize::MAX };
    (*ios).width = 0;
    let mut n = 0usize;
    while n + 1 < limit {
        let c = streambuf_sgetc(sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        if (c as u8).is_ascii_whitespace() {
            break;
        }
        let _ = streambuf_sbumpc(sb);
        std::ptr::write_unaligned(buf.add(n), c as u8);
        n += 1;
    }
    std::ptr::write_unaligned(buf.add(n), 0);
    if n == 0 {
        (*ios).state |= IOSTATE_FAILBIT;
    }
    this
}

unsafe fn istream_read_token(this: *mut Istream, max_len: usize) -> String {
    let mut out = String::new();
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).sb.is_null() {
        return out;
    }
    let sb = (*ios).sb;
    while out.len() < max_len {
        let c = streambuf_sgetc(sb);
        if c == EOF {
            (*ios).state |= IOSTATE_EOFBIT;
            break;
        }
        if (c as u8).is_ascii_whitespace() {
            break;
        }
        let _ = streambuf_sbumpc(sb);
        out.push(c as u8 as char);
    }
    out
}

unsafe extern "win64" fn istream_getint(this: *mut Istream, buf: *mut u8) -> i32 {
    if istream_ipfx(this, 0) == 0 || buf.is_null() {
        return 0;
    }
    let tok = istream_read_token(this, 63);
    std::ptr::copy_nonoverlapping(tok.as_ptr(), buf, tok.len());
    std::ptr::write_unaligned(buf.add(tok.len()), 0);
    tok.len() as i32
}

unsafe extern "win64" fn istream_getdouble(this: *mut Istream, buf: *mut u8, max: i32) -> i32 {
    if istream_ipfx(this, 0) == 0 || buf.is_null() || max <= 0 {
        return 0;
    }
    let tok = istream_read_token(this, (max - 1) as usize);
    std::ptr::copy_nonoverlapping(tok.as_ptr(), buf, tok.len());
    std::ptr::write_unaligned(buf.add(tok.len()), 0);
    tok.len() as i32
}

unsafe fn istream_parse_i64(this: *mut Istream) -> Option<i64> {
    if istream_ipfx(this, 0) == 0 {
        return None;
    }
    let ios = ios_of(this as *mut c_void);
    let tok = istream_read_token(this, 64);
    let flags = (*ios).flags;
    let radix = if (flags & FLAGS_HEX) != 0 {
        16
    } else if (flags & FLAGS_OCT) != 0 {
        8
    } else {
        10
    };
    let clean = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(&tok);
    match i64::from_str_radix(clean, radix) {
        Ok(v) => Some(v),
        Err(_) => {
            (*ios).state |= IOSTATE_FAILBIT;
            None
        }
    }
}

unsafe extern "win64" fn istream_read_short(this: *mut Istream, out: *mut i16) -> *mut Istream {
    if let Some(v) = istream_parse_i64(this) {
        if !out.is_null() {
            std::ptr::write_unaligned(out, v as i16);
        }
    }
    this
}
unsafe extern "win64" fn istream_read_unsigned_short(
    this: *mut Istream,
    out: *mut u16,
) -> *mut Istream {
    if let Some(v) = istream_parse_i64(this) {
        if !out.is_null() {
            std::ptr::write_unaligned(out, v as u16);
        }
    }
    this
}
unsafe extern "win64" fn istream_read_int(this: *mut Istream, out: *mut i32) -> *mut Istream {
    if let Some(v) = istream_parse_i64(this) {
        if !out.is_null() {
            std::ptr::write_unaligned(out, v as i32);
        }
    }
    this
}
unsafe extern "win64" fn istream_read_unsigned_int(
    this: *mut Istream,
    out: *mut u32,
) -> *mut Istream {
    if let Some(v) = istream_parse_i64(this) {
        if !out.is_null() {
            std::ptr::write_unaligned(out, v as u32);
        }
    }
    this
}

unsafe extern "win64" fn istream_read_double(this: *mut Istream, out: *mut f64) -> *mut Istream {
    if istream_ipfx(this, 0) == 0 {
        return this;
    }
    let ios = ios_of(this as *mut c_void);
    let tok = istream_read_token(this, 64);
    match tok.parse::<f64>() {
        Ok(v) => {
            if !out.is_null() {
                std::ptr::write_unaligned(out, v);
            }
        }
        Err(_) => {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
    this
}

unsafe extern "win64" fn istream_read_float(this: *mut Istream, out: *mut f32) -> *mut Istream {
    let mut d = 0.0f64;
    let r = istream_read_double(this, &mut d);
    if !out.is_null() && ios_fail(ios_of(this as *mut c_void)) == 0 {
        std::ptr::write_unaligned(out, d as f32);
    }
    r
}

unsafe extern "win64" fn istream_read_streambuf(
    this: *mut Istream,
    dst: *mut Streambuf,
) -> *mut Istream {
    if istream_ipfx(this, 0) != 0 && !dst.is_null() {
        let ios = ios_of(this as *mut c_void);
        if !(*ios).sb.is_null() {
            loop {
                let c = streambuf_sbumpc((*ios).sb);
                if c == EOF {
                    (*ios).state |= IOSTATE_EOFBIT;
                    break;
                }
                if streambuf_sputc(dst, c) == EOF {
                    break;
                }
            }
        }
    }
    this
}

unsafe extern "win64" fn istream_read_manip(this: *mut Istream, func: usize) -> *mut Istream {
    if func != 0 {
        crate::call_guest8(func, this as u64, 0, 0, 0, 0, 0, 0, 0) as *mut Istream
    } else {
        this
    }
}

unsafe extern "win64" fn istream_read_ios_manip(this: *mut Istream, func: usize) -> *mut Istream {
    if func != 0 {
        let _ = crate::call_guest8(func, ios_of(this as *mut c_void) as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    this
}

unsafe extern "win64" fn istream_seekg(this: *mut Istream, pos: i32) -> *mut Istream {
    istream_seekg_offset(this, pos, SEEKDIR_BEG)
}

unsafe extern "win64" fn istream_seekg_offset(
    this: *mut Istream,
    off: i32,
    dir: i32,
) -> *mut Istream {
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() && !(*ios).sb.is_null() {
        let rc = com_call_slot(
            (*ios).sb as *mut c_void,
            3,
            off as u32 as u64,
            dir as u64,
            OPENMODE_IN as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if rc == EOF {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
    this
}

unsafe extern "win64" fn istream_tellg(this: *mut Istream) -> i32 {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).sb.is_null() {
        return EOF;
    }
    com_call_slot(
        (*ios).sb as *mut c_void,
        3,
        0,
        SEEKDIR_CUR as u64,
        OPENMODE_IN as u64,
        0,
        0,
        0,
        0,
    ) as i32
}

unsafe extern "win64" fn istream_sync(this: *mut Istream) -> i32 {
    let ios = ios_of(this as *mut c_void);
    if ios.is_null() || (*ios).sb.is_null() {
        return EOF;
    }
    com_call_slot((*ios).sb as *mut c_void, 1, 0, 0, 0, 0, 0, 0, 0) as i32
}

unsafe extern "win64" fn istream_ws(is: *mut Istream) -> *mut Istream {
    istream_eatwhite(is);
    is
}

// ---------------------------------------------------------------------------
// 10. `iostream`, `ifstream`, `ofstream`, `fstream`, `strstream*`, `stdiostream`, `Iostream_init`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn iostream_ctor(this: *mut Iostream, virt: i32) -> *mut Iostream {
    register_all_vtables();
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if virt != 0 {
        (*this).base1.vbtable = IOSTREAM_VBTABLE_ISTREAM.as_ptr();
        (*this).base2.vbtable = IOSTREAM_VBTABLE_OSTREAM.as_ptr();
        ios_ctor(ios_of(this as *mut c_void));
    }
    istream_ctor(&mut (*this).base1, 0);
    ostream_ctor(&mut (*this).base2, 0);
    let ios = ios_of(this as *mut c_void);
    if !ios.is_null() {
        (*ios).vtable = &IOSTREAM_VTBL;
    }
    this
}

unsafe extern "win64" fn iostream_sb_ctor(
    this: *mut Iostream,
    sb: *mut Streambuf,
    virt: i32,
) -> *mut Iostream {
    iostream_ctor(this, virt);
    ios_init(ios_of(this as *mut c_void), sb);
    this
}

unsafe extern "win64" fn iostream_copy_ctor(
    this: *mut Iostream,
    copy: *const Iostream,
    virt: i32,
) -> *mut Iostream {
    iostream_ctor(this, virt);
    if !copy.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(copy as *mut c_void));
    }
    this
}

unsafe extern "win64" fn iostream_dtor(_this: *mut Iostream) {}

unsafe extern "win64" fn iostream_vbase_dtor(this: *mut Iostream) {
    if !this.is_null() {
        iostream_dtor(this);
        ios_dtor(ios_of(this as *mut c_void));
    }
}

unsafe extern "win64" fn iostream_vector_dtor(this: *mut c_void, flags: u32) -> *mut c_void {
    let base = (this as *mut u8).sub(32) as *mut Iostream;
    iostream_vbase_dtor(base);
    if (flags & 1) != 0 {
        crate::ucrt::heap::free(base as *mut c_void);
    }
    base as *mut c_void
}

unsafe extern "win64" fn iostream_assign(
    this: *mut Iostream,
    rhs: *const Iostream,
) -> *mut Iostream {
    if !this.is_null() && !rhs.is_null() {
        ios_assign(ios_of(this as *mut c_void), ios_of(rhs as *mut c_void));
    }
    this
}

unsafe extern "win64" fn iostream_assign_sb(
    this: *mut Iostream,
    sb: *mut Streambuf,
) -> *mut Iostream {
    if !this.is_null() {
        ios_init(ios_of(this as *mut c_void), sb);
    }
    this
}

unsafe fn alloc_filebuf() -> *mut Filebuf {
    let fb = crate::ucrt::heap::malloc(std::mem::size_of::<Filebuf>()) as *mut Filebuf;
    if !fb.is_null() {
        filebuf_ctor(fb);
    }
    fb
}

unsafe fn init_stream_with_filebuf(stream: *mut c_void, fb: *mut Filebuf) {
    let ios = ios_of(stream);
    ios_init(ios, fb as *mut Streambuf);
    if !ios.is_null() {
        (*ios).delbuf = 1;
    }
}

// ifstream / ofstream / fstream shared filebuf helpers
unsafe extern "win64" fn fstream_common_rdbuf(this: *const c_void) -> *mut Filebuf {
    ios_rdbuf(ios_of(this as *mut c_void)) as *mut Filebuf
}
unsafe extern "win64" fn fstream_common_fd(this: *const c_void) -> i32 {
    filebuf_fd(fstream_common_rdbuf(this))
}
unsafe extern "win64" fn fstream_common_is_open(this: *const c_void) -> i32 {
    filebuf_is_open(fstream_common_rdbuf(this))
}
unsafe extern "win64" fn fstream_common_attach(this: *mut c_void, fd: i32) {
    let fb = fstream_common_rdbuf(this);
    if filebuf_attach(fb, fd).is_null() {
        let ios = ios_of(this);
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
}
unsafe extern "win64" fn fstream_common_close(this: *mut c_void) {
    let fb = fstream_common_rdbuf(this);
    if filebuf_close(fb).is_null() {
        let ios = ios_of(this);
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
}
unsafe extern "win64" fn fstream_common_setbuf(
    this: *mut c_void,
    buf: *mut u8,
    len: i32,
) -> *mut Streambuf {
    let fb = fstream_common_rdbuf(this);
    filebuf_setbuf(fb as *mut Streambuf, buf, len)
}
unsafe extern "win64" fn fstream_common_setmode(this: *mut c_void, mode: i32) -> i32 {
    filebuf_setmode(fstream_common_rdbuf(this), mode)
}
unsafe extern "win64" fn ifstream_open(this: *mut Istream, name: *const u8, mode: i32, prot: i32) {
    let fb = fstream_common_rdbuf(this as *const c_void);
    if filebuf_open(fb, name, mode | OPENMODE_IN, prot).is_null() {
        let ios = ios_of(this as *mut c_void);
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
}
unsafe extern "win64" fn ofstream_open(this: *mut Ostream, name: *const u8, mode: i32, prot: i32) {
    let fb = fstream_common_rdbuf(this as *const c_void);
    if filebuf_open(fb, name, mode | OPENMODE_OUT, prot).is_null() {
        let ios = ios_of(this as *mut c_void);
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
}
unsafe extern "win64" fn fstream_open(this: *mut Iostream, name: *const u8, mode: i32, prot: i32) {
    let fb = fstream_common_rdbuf(this as *const c_void);
    if filebuf_open(fb, name, mode, prot).is_null() {
        let ios = ios_of(this as *mut c_void);
        if !ios.is_null() {
            (*ios).state |= IOSTATE_FAILBIT;
        }
    }
}

unsafe extern "win64" fn ifstream_ctor(this: *mut Istream, virt: i32) -> *mut Istream {
    istream_ctor(this, virt);
    init_stream_with_filebuf(this as *mut c_void, alloc_filebuf());
    this
}
unsafe extern "win64" fn ifstream_fd_ctor(this: *mut Istream, fd: i32, virt: i32) -> *mut Istream {
    istream_ctor(this, virt);
    let fb = alloc_filebuf();
    if !fb.is_null() {
        (*fb).fd = fd;
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn ifstream_buffer_ctor(
    this: *mut Istream,
    fd: i32,
    buf: *mut u8,
    len: i32,
    virt: i32,
) -> *mut Istream {
    istream_ctor(this, virt);
    let fb = crate::ucrt::heap::malloc(std::mem::size_of::<Filebuf>()) as *mut Filebuf;
    if !fb.is_null() {
        filebuf_fd_reserve_ctor(fb, fd, buf, len);
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn ifstream_open_ctor(
    this: *mut Istream,
    name: *const u8,
    mode: i32,
    prot: i32,
    virt: i32,
) -> *mut Istream {
    ifstream_ctor(this, virt);
    ifstream_open(this, name, mode, prot);
    this
}

unsafe extern "win64" fn ofstream_ctor(this: *mut Ostream, virt: i32) -> *mut Ostream {
    ostream_ctor(this, virt);
    init_stream_with_filebuf(this as *mut c_void, alloc_filebuf());
    this
}
unsafe extern "win64" fn ofstream_fd_ctor(this: *mut Ostream, fd: i32, virt: i32) -> *mut Ostream {
    ostream_ctor(this, virt);
    let fb = alloc_filebuf();
    if !fb.is_null() {
        (*fb).fd = fd;
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn ofstream_buffer_ctor(
    this: *mut Ostream,
    fd: i32,
    buf: *mut u8,
    len: i32,
    virt: i32,
) -> *mut Ostream {
    ostream_ctor(this, virt);
    let fb = crate::ucrt::heap::malloc(std::mem::size_of::<Filebuf>()) as *mut Filebuf;
    if !fb.is_null() {
        filebuf_fd_reserve_ctor(fb, fd, buf, len);
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn ofstream_open_ctor(
    this: *mut Ostream,
    name: *const u8,
    mode: i32,
    prot: i32,
    virt: i32,
) -> *mut Ostream {
    ofstream_ctor(this, virt);
    ofstream_open(this, name, mode, prot);
    this
}

unsafe extern "win64" fn fstream_ctor(this: *mut Iostream, virt: i32) -> *mut Iostream {
    iostream_ctor(this, virt);
    init_stream_with_filebuf(this as *mut c_void, alloc_filebuf());
    this
}
unsafe extern "win64" fn fstream_fd_ctor(this: *mut Iostream, fd: i32, virt: i32) -> *mut Iostream {
    iostream_ctor(this, virt);
    let fb = alloc_filebuf();
    if !fb.is_null() {
        (*fb).fd = fd;
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn fstream_buffer_ctor(
    this: *mut Iostream,
    fd: i32,
    buf: *mut u8,
    len: i32,
    virt: i32,
) -> *mut Iostream {
    iostream_ctor(this, virt);
    let fb = crate::ucrt::heap::malloc(std::mem::size_of::<Filebuf>()) as *mut Filebuf;
    if !fb.is_null() {
        filebuf_fd_reserve_ctor(fb, fd, buf, len);
    }
    init_stream_with_filebuf(this as *mut c_void, fb);
    this
}
unsafe extern "win64" fn fstream_open_ctor(
    this: *mut Iostream,
    name: *const u8,
    mode: i32,
    prot: i32,
    virt: i32,
) -> *mut Iostream {
    fstream_ctor(this, virt);
    fstream_open(this, name, mode, prot);
    this
}

// istrstream / ostrstream / strstream / stdiostream

unsafe fn init_stream_with_strstreambuf(stream: *mut c_void, ssb: *mut Strstreambuf) {
    let ios = ios_of(stream);
    ios_init(ios, ssb as *mut Streambuf);
    if !ios.is_null() {
        (*ios).delbuf = 1;
    }
}

unsafe extern "win64" fn istrstream_str_ctor(
    this: *mut Istream,
    buf: *mut u8,
    virt: i32,
) -> *mut Istream {
    istream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        strstreambuf_buffer_ctor(ssb, buf, 0, std::ptr::null_mut());
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn istrstream_buffer_ctor(
    this: *mut Istream,
    buf: *mut u8,
    len: i32,
    virt: i32,
) -> *mut Istream {
    istream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        strstreambuf_buffer_ctor(ssb, buf, len, std::ptr::null_mut());
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn ostrstream_ctor(this: *mut Ostream, virt: i32) -> *mut Ostream {
    ostream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        strstreambuf_ctor(ssb);
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn ostrstream_buffer_ctor(
    this: *mut Ostream,
    buf: *mut u8,
    len: i32,
    mode: i32,
    virt: i32,
) -> *mut Ostream {
    ostream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        let pstart = if !buf.is_null() && (mode & (OPENMODE_APP | OPENMODE_ATE)) != 0 {
            let mut l = 0usize;
            while std::ptr::read_unaligned(buf.add(l)) != 0 {
                l += 1;
            }
            buf.add(l)
        } else {
            buf
        };
        strstreambuf_buffer_ctor(ssb, buf, len, pstart);
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn strstream_ctor(this: *mut Iostream, virt: i32) -> *mut Iostream {
    iostream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        strstreambuf_ctor(ssb);
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn strstream_buffer_ctor(
    this: *mut Iostream,
    buf: *mut u8,
    len: i32,
    mode: i32,
    virt: i32,
) -> *mut Iostream {
    iostream_ctor(this, virt);
    let ssb = crate::ucrt::heap::malloc(std::mem::size_of::<Strstreambuf>()) as *mut Strstreambuf;
    if !ssb.is_null() {
        let pstart = if !buf.is_null() && (mode & (OPENMODE_APP | OPENMODE_ATE)) != 0 {
            let mut l = 0usize;
            while std::ptr::read_unaligned(buf.add(l)) != 0 {
                l += 1;
            }
            buf.add(l)
        } else {
            buf
        };
        strstreambuf_buffer_ctor(ssb, buf, len, pstart);
    }
    init_stream_with_strstreambuf(this as *mut c_void, ssb);
    this
}

unsafe extern "win64" fn strstream_common_rdbuf(this: *const c_void) -> *mut Strstreambuf {
    ios_rdbuf(ios_of(this as *mut c_void)) as *mut Strstreambuf
}
unsafe extern "win64" fn strstream_common_str(this: *mut c_void) -> *mut u8 {
    strstreambuf_str(strstream_common_rdbuf(this))
}
unsafe extern "win64" fn strstream_common_pcount(this: *const c_void) -> i32 {
    streambuf_out_waiting(strstream_common_rdbuf(this) as *const Streambuf)
}

unsafe extern "win64" fn stdiostream_file_ctor(
    this: *mut Iostream,
    file: *mut FILE,
    virt: i32,
) -> *mut Iostream {
    iostream_ctor(this, virt);
    let sb = crate::ucrt::heap::malloc(std::mem::size_of::<Stdiobuf>()) as *mut Stdiobuf;
    if !sb.is_null() {
        stdiobuf_file_ctor(sb, file);
    }
    let ios = ios_of(this as *mut c_void);
    ios_init(ios, sb as *mut Streambuf);
    if !ios.is_null() {
        (*ios).delbuf = 1;
    }
    this
}
unsafe extern "win64" fn stdiostream_rdbuf(this: *const c_void) -> *mut Stdiobuf {
    ios_rdbuf(ios_of(this as *mut c_void)) as *mut Stdiobuf
}

// Iostream_init
unsafe extern "win64" fn iostream_init_ctor(this: *mut c_void) -> *mut c_void {
    this
}
unsafe extern "win64" fn iostream_init_ios_ctor(
    this: *mut c_void,
    _ios: *mut Ios,
    _n: i32,
) -> *mut c_void {
    this
}
unsafe extern "win64" fn iostream_init_dtor(_this: *mut c_void) {}
unsafe extern "win64" fn iostream_init_assign(this: *mut c_void, _rhs: *const c_void) -> *mut c_void {
    this
}

// ---------------------------------------------------------------------------
// 11. Export Table (`EXTRA_EXPORTS` — complete Win64 Wine 11.23 `msvcirt.spec`)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // Iostream_init
    Export { name: "??0Iostream_init@@QEAA@AEAVios@@H@Z", ptr: Ptr(iostream_init_ios_ctor as *const ()) },
    Export { name: "??0Iostream_init@@QEAA@XZ", ptr: Ptr(iostream_init_ctor as *const ()) },
    Export { name: "??1Iostream_init@@QEAA@XZ", ptr: Ptr(iostream_init_dtor as *const ()) },
    Export { name: "??4Iostream_init@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(iostream_init_assign as *const ()) },

    // exception & logic_error
    Export { name: "??0exception@@QEAA@AEBQEBD@Z", ptr: Ptr(exception_ctor as *const ()) },
    Export { name: "??0exception@@QEAA@AEBV0@@Z", ptr: Ptr(exception_copy_ctor as *const ()) },
    Export { name: "??0exception@@QEAA@XZ", ptr: Ptr(exception_default_ctor as *const ()) },
    Export { name: "??1exception@@UEAA@XZ", ptr: Ptr(exception_dtor as *const ()) },
    Export { name: "??4exception@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(exception_assign as *const ()) },
    Export { name: "?what@exception@@UEBAPEBDXZ", ptr: Ptr(exception_what as *const ()) },
    Export { name: "??0logic_error@@QEAA@AEBQEBD@Z", ptr: Ptr(logic_error_ctor as *const ()) },
    Export { name: "??0logic_error@@QEAA@AEBV0@@Z", ptr: Ptr(logic_error_copy_ctor as *const ()) },
    Export { name: "??1logic_error@@UEAA@XZ", ptr: Ptr(exception_dtor as *const ()) },
    Export { name: "??4logic_error@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(exception_assign as *const ()) },

    // streambuf
    Export { name: "??0streambuf@@IEAA@PEADH@Z", ptr: Ptr(streambuf_reserve_ctor as *const ()) },
    Export { name: "??0streambuf@@IEAA@XZ", ptr: Ptr(streambuf_ctor as *const ()) },
    Export { name: "??0streambuf@@QEAA@AEBV0@@Z", ptr: Ptr(streambuf_copy_ctor as *const ()) },
    Export { name: "??1streambuf@@UEAA@XZ", ptr: Ptr(streambuf_dtor as *const ()) },
    Export { name: "??4streambuf@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(streambuf_assign as *const ()) },
    Export { name: "?allocate@streambuf@@IEAAHXZ", ptr: Ptr(streambuf_allocate as *const ()) },
    Export { name: "?base@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_base as *const ()) },
    Export { name: "?blen@streambuf@@IEBAHXZ", ptr: Ptr(streambuf_blen as *const ()) },
    Export { name: "?clrlock@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_clrlock as *const ()) },
    Export { name: "?dbp@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_dbp as *const ()) },
    Export { name: "?doallocate@streambuf@@MEAAHXZ", ptr: Ptr(streambuf_doallocate as *const ()) },
    Export { name: "?eback@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_eback as *const ()) },
    Export { name: "?ebuf@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_ebuf as *const ()) },
    Export { name: "?egptr@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_egptr as *const ()) },
    Export { name: "?epptr@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_epptr as *const ()) },
    Export { name: "?gbump@streambuf@@IEAAXH@Z", ptr: Ptr(streambuf_gbump as *const ()) },
    Export { name: "?gptr@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_gptr as *const ()) },
    Export { name: "?in_avail@streambuf@@QEBAHXZ", ptr: Ptr(streambuf_in_avail as *const ()) },
    Export { name: "?lock@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_lock as *const ()) },
    Export { name: "?lockptr@streambuf@@IEAAPEAU_CRT_CRITICAL_SECTION@@XZ", ptr: Ptr(streambuf_lockptr as *const ()) },
    Export { name: "?out_waiting@streambuf@@QEBAHXZ", ptr: Ptr(streambuf_out_waiting as *const ()) },
    Export { name: "?pbackfail@streambuf@@UEAAHH@Z", ptr: Ptr(streambuf_pbackfail as *const ()) },
    Export { name: "?pbase@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_pbase as *const ()) },
    Export { name: "?pbump@streambuf@@IEAAXH@Z", ptr: Ptr(streambuf_pbump as *const ()) },
    Export { name: "?pptr@streambuf@@IEBAPEADXZ", ptr: Ptr(streambuf_pptr as *const ()) },
    Export { name: "?sbumpc@streambuf@@QEAAHXZ", ptr: Ptr(streambuf_sbumpc as *const ()) },
    Export { name: "?seekoff@streambuf@@UEAAJJW4seek_dir@ios@@H@Z", ptr: Ptr(streambuf_seekoff as *const ()) },
    Export { name: "?seekpos@streambuf@@UEAAJJH@Z", ptr: Ptr(streambuf_seekpos as *const ()) },
    Export { name: "?setb@streambuf@@IEAAXPEAD0H@Z", ptr: Ptr(streambuf_setb as *const ()) },
    Export { name: "?setbuf@streambuf@@UEAAPEAV1@PEADH@Z", ptr: Ptr(streambuf_setbuf as *const ()) },
    Export { name: "?setg@streambuf@@IEAAXPEAD00@Z", ptr: Ptr(streambuf_setg as *const ()) },
    Export { name: "?setlock@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_setlock as *const ()) },
    Export { name: "?setp@streambuf@@IEAAXPEAD0@Z", ptr: Ptr(streambuf_setp as *const ()) },
    Export { name: "?sgetc@streambuf@@QEAAHXZ", ptr: Ptr(streambuf_sgetc as *const ()) },
    Export { name: "?sgetn@streambuf@@QEAAHPEADH@Z", ptr: Ptr(streambuf_sgetn as *const ()) },
    Export { name: "?snextc@streambuf@@QEAAHXZ", ptr: Ptr(streambuf_snextc as *const ()) },
    Export { name: "?sputbackc@streambuf@@QEAAHD@Z", ptr: Ptr(streambuf_sputbackc as *const ()) },
    Export { name: "?sputc@streambuf@@QEAAHH@Z", ptr: Ptr(streambuf_sputc as *const ()) },
    Export { name: "?sputn@streambuf@@QEAAHPEBDH@Z", ptr: Ptr(streambuf_sputn as *const ()) },
    Export { name: "?stossc@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_stossc as *const ()) },
    Export { name: "?sync@streambuf@@UEAAHXZ", ptr: Ptr(streambuf_sync as *const ()) },
    Export { name: "?unbuffered@streambuf@@IEAAXH@Z", ptr: Ptr(streambuf_unbuffered_set as *const ()) },
    Export { name: "?unbuffered@streambuf@@IEBAHXZ", ptr: Ptr(streambuf_unbuffered_get as *const ()) },
    Export { name: "?unlock@streambuf@@QEAAXXZ", ptr: Ptr(streambuf_unlock as *const ()) },
    Export { name: "?xsgetn@streambuf@@UEAAHPEADH@Z", ptr: Ptr(streambuf_xsgetn as *const ()) },
    Export { name: "?xsputn@streambuf@@UEAAHPEBDH@Z", ptr: Ptr(streambuf_xsputn as *const ()) },

    // filebuf
    Export { name: "??0filebuf@@QEAA@AEBV0@@Z", ptr: Ptr(filebuf_copy_ctor as *const ()) },
    Export { name: "??0filebuf@@QEAA@H@Z", ptr: Ptr(filebuf_fd_ctor as *const ()) },
    Export { name: "??0filebuf@@QEAA@HPEADH@Z", ptr: Ptr(filebuf_fd_reserve_ctor as *const ()) },
    Export { name: "??0filebuf@@QEAA@XZ", ptr: Ptr(filebuf_ctor as *const ()) },
    Export { name: "??1filebuf@@UEAA@XZ", ptr: Ptr(filebuf_dtor as *const ()) },
    Export { name: "??4filebuf@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(filebuf_assign as *const ()) },
    Export { name: "?attach@filebuf@@QEAAPEAV1@H@Z", ptr: Ptr(filebuf_attach as *const ()) },
    Export { name: "?close@filebuf@@QEAAPEAV1@XZ", ptr: Ptr(filebuf_close as *const ()) },
    Export { name: "?fd@filebuf@@QEBAHXZ", ptr: Ptr(filebuf_fd as *const ()) },
    Export { name: "?is_open@filebuf@@QEBAHXZ", ptr: Ptr(filebuf_is_open as *const ()) },
    Export { name: "?open@filebuf@@QEAAPEAV1@PEBDHH@Z", ptr: Ptr(filebuf_open as *const ()) },
    Export { name: "?overflow@filebuf@@UEAAHH@Z", ptr: Ptr(filebuf_overflow as *const ()) },
    Export { name: "?seekoff@filebuf@@UEAAJJW4seek_dir@ios@@H@Z", ptr: Ptr(filebuf_seekoff as *const ()) },
    Export { name: "?setbuf@filebuf@@UEAAPEAVstreambuf@@PEADH@Z", ptr: Ptr(filebuf_setbuf as *const ()) },
    Export { name: "?setmode@filebuf@@QEAAHH@Z", ptr: Ptr(filebuf_setmode as *const ()) },
    Export { name: "?sync@filebuf@@UEAAHXZ", ptr: Ptr(filebuf_sync as *const ()) },
    Export { name: "?underflow@filebuf@@UEAAHXZ", ptr: Ptr(filebuf_underflow as *const ()) },

    // strstreambuf
    Export { name: "??0strstreambuf@@QEAA@AEBV0@@Z", ptr: Ptr(strstreambuf_copy_ctor as *const ()) },
    Export { name: "??0strstreambuf@@QEAA@H@Z", ptr: Ptr(strstreambuf_dynamic_ctor as *const ()) },
    Export { name: "??0strstreambuf@@QEAA@P6APEAXJ@ZP6AXPEAX@Z@Z", ptr: Ptr(strstreambuf_funcs_ctor as *const ()) },
    Export { name: "??0strstreambuf@@QEAA@PEADH0@Z", ptr: Ptr(strstreambuf_buffer_ctor as *const ()) },
    Export { name: "??0strstreambuf@@QEAA@PEAEH0@Z", ptr: Ptr(strstreambuf_buffer_ctor as *const ()) },
    Export { name: "??0strstreambuf@@QEAA@XZ", ptr: Ptr(strstreambuf_ctor as *const ()) },
    Export { name: "??1strstreambuf@@UEAA@XZ", ptr: Ptr(strstreambuf_dtor as *const ()) },
    Export { name: "??4strstreambuf@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(strstreambuf_assign as *const ()) },
    Export { name: "?doallocate@strstreambuf@@MEAAHXZ", ptr: Ptr(strstreambuf_doallocate as *const ()) },
    Export { name: "?freeze@strstreambuf@@QEAAXH@Z", ptr: Ptr(strstreambuf_freeze as *const ()) },
    Export { name: "?overflow@strstreambuf@@UEAAHH@Z", ptr: Ptr(strstreambuf_overflow as *const ()) },
    Export { name: "?seekoff@strstreambuf@@UEAAJJW4seek_dir@ios@@H@Z", ptr: Ptr(strstreambuf_seekoff as *const ()) },
    Export { name: "?setbuf@strstreambuf@@UEAAPEAVstreambuf@@PEADH@Z", ptr: Ptr(strstreambuf_setbuf as *const ()) },
    Export { name: "?str@strstreambuf@@QEAAPEADXZ", ptr: Ptr(strstreambuf_str as *const ()) },
    Export { name: "?sync@strstreambuf@@UEAAHXZ", ptr: Ptr(strstreambuf_sync as *const ()) },
    Export { name: "?underflow@strstreambuf@@UEAAHXZ", ptr: Ptr(strstreambuf_underflow as *const ()) },

    // stdiobuf
    Export { name: "??0stdiobuf@@QEAA@AEBV0@@Z", ptr: Ptr(stdiobuf_copy_ctor as *const ()) },
    Export { name: "??0stdiobuf@@QEAA@PEAU_iobuf@@@Z", ptr: Ptr(stdiobuf_file_ctor as *const ()) },
    Export { name: "??1stdiobuf@@UEAA@XZ", ptr: Ptr(stdiobuf_dtor as *const ()) },
    Export { name: "??4stdiobuf@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(stdiobuf_assign as *const ()) },
    Export { name: "?overflow@stdiobuf@@UEAAHH@Z", ptr: Ptr(stdiobuf_overflow as *const ()) },
    Export { name: "?pbackfail@stdiobuf@@UEAAHH@Z", ptr: Ptr(stdiobuf_pbackfail as *const ()) },
    Export { name: "?seekoff@stdiobuf@@UEAAJJW4seek_dir@ios@@H@Z", ptr: Ptr(stdiobuf_seekoff as *const ()) },
    Export { name: "?setrwbuf@stdiobuf@@QEAAHHH@Z", ptr: Ptr(stdiobuf_setrwbuf as *const ()) },
    Export { name: "?stdiofile@stdiobuf@@QEAAPEAU_iobuf@@XZ", ptr: Ptr(stdiobuf_stdiofile as *const ()) },
    Export { name: "?sync@stdiobuf@@UEAAHXZ", ptr: Ptr(stdiobuf_sync as *const ()) },
    Export { name: "?underflow@stdiobuf@@UEAAHXZ", ptr: Ptr(stdiobuf_underflow as *const ()) },

    // ios
    Export { name: "??0ios@@IEAA@AEBV0@@Z", ptr: Ptr(ios_copy_ctor as *const ()) },
    Export { name: "??0ios@@IEAA@XZ", ptr: Ptr(ios_ctor as *const ()) },
    Export { name: "??0ios@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(ios_sb_ctor as *const ()) },
    Export { name: "??1ios@@UEAA@XZ", ptr: Ptr(ios_dtor as *const ()) },
    Export { name: "??4ios@@IEAAAEAV0@AEBV0@@Z", ptr: Ptr(ios_assign as *const ()) },
    Export { name: "??7ios@@QEBAHXZ", ptr: Ptr(ios_op_not as *const ()) },
    Export { name: "??Bios@@QEBAPEAXXZ", ptr: Ptr(ios_op_void as *const ()) },
    Export { name: "?bad@ios@@QEBAHXZ", ptr: Ptr(ios_bad as *const ()) },
    Export { name: "?bitalloc@ios@@SAJXZ", ptr: Ptr(ios_bitalloc as *const ()) },
    Export { name: "?clear@ios@@QEAAXH@Z", ptr: Ptr(ios_clear as *const ()) },
    Export { name: "?clrlock@ios@@QEAAXXZ", ptr: Ptr(ios_clrlock as *const ()) },
    Export { name: "?delbuf@ios@@QEAAXH@Z", ptr: Ptr(ios_delbuf_set as *const ()) },
    Export { name: "?delbuf@ios@@QEBAHXZ", ptr: Ptr(ios_delbuf_get as *const ()) },
    Export { name: "?eof@ios@@QEBAHXZ", ptr: Ptr(ios_eof as *const ()) },
    Export { name: "?fail@ios@@QEBAHXZ", ptr: Ptr(ios_fail as *const ()) },
    Export { name: "?fill@ios@@QEAADD@Z", ptr: Ptr(ios_fill_set as *const ()) },
    Export { name: "?fill@ios@@QEBADXZ", ptr: Ptr(ios_fill_get as *const ()) },
    Export { name: "?flags@ios@@QEAAJJ@Z", ptr: Ptr(ios_flags_set as *const ()) },
    Export { name: "?flags@ios@@QEBAJXZ", ptr: Ptr(ios_flags_get as *const ()) },
    Export { name: "?good@ios@@QEBAHXZ", ptr: Ptr(ios_good as *const ()) },
    Export { name: "?init@ios@@IEAAXPEAVstreambuf@@@Z", ptr: Ptr(ios_init as *const ()) },
    Export { name: "?iword@ios@@QEBAAEAJH@Z", ptr: Ptr(ios_iword as *const ()) },
    Export { name: "?lock@ios@@QEAAXXZ", ptr: Ptr(ios_lock as *const ()) },
    Export { name: "?lockbuf@ios@@QEAAXXZ", ptr: Ptr(ios_lockbuf as *const ()) },
    Export { name: "?lockc@ios@@KAXXZ", ptr: Ptr(ios_lockc as *const ()) },
    Export { name: "?lockc@ios@@SAXXZ", ptr: Ptr(ios_lockc as *const ()) },
    Export { name: "?lockptr@ios@@IEAAPEAU_CRT_CRITICAL_SECTION@@XZ", ptr: Ptr(ios_lockptr as *const ()) },
    Export { name: "?precision@ios@@QEAAHH@Z", ptr: Ptr(ios_precision_set as *const ()) },
    Export { name: "?precision@ios@@QEBAHXZ", ptr: Ptr(ios_precision_get as *const ()) },
    Export { name: "?pword@ios@@QEBAAEAPEAXH@Z", ptr: Ptr(ios_pword as *const ()) },
    Export { name: "?rdbuf@ios@@QEBAPEAVstreambuf@@XZ", ptr: Ptr(ios_rdbuf as *const ()) },
    Export { name: "?rdstate@ios@@QEBAHXZ", ptr: Ptr(ios_rdstate as *const ()) },
    Export { name: "?setf@ios@@QEAAJJ@Z", ptr: Ptr(ios_setf as *const ()) },
    Export { name: "?setf@ios@@QEAAJJJ@Z", ptr: Ptr(ios_setf_mask as *const ()) },
    Export { name: "?setlock@ios@@QEAAXXZ", ptr: Ptr(ios_setlock as *const ()) },
    Export { name: "?sync_with_stdio@ios@@SAXXZ", ptr: Ptr(ios_sync_with_stdio as *const ()) },
    Export { name: "?tie@ios@@QEAAPEAVostream@@PEAV2@@Z", ptr: Ptr(ios_tie_set as *const ()) },
    Export { name: "?tie@ios@@QEBAPEAVostream@@XZ", ptr: Ptr(ios_tie_get as *const ()) },
    Export { name: "?unlock@ios@@QEAAXXZ", ptr: Ptr(ios_unlock as *const ()) },
    Export { name: "?unlockbuf@ios@@QEAAXXZ", ptr: Ptr(ios_unlockbuf as *const ()) },
    Export { name: "?unlockc@ios@@KAXXZ", ptr: Ptr(ios_unlockc as *const ()) },
    Export { name: "?unlockc@ios@@SAXXZ", ptr: Ptr(ios_unlockc as *const ()) },
    Export { name: "?unsetf@ios@@QEAAJJ@Z", ptr: Ptr(ios_unsetf as *const ()) },
    Export { name: "?width@ios@@QEAAHH@Z", ptr: Ptr(ios_width_set as *const ()) },
    Export { name: "?width@ios@@QEBAHXZ", ptr: Ptr(ios_width_get as *const ()) },
    Export { name: "?xalloc@ios@@SAHXZ", ptr: Ptr(ios_xalloc as *const ()) },

    // ostream & ostream_withassign
    Export { name: "??0ostream@@IEAA@AEBV0@@Z", ptr: Ptr(ostream_copy_ctor as *const ()) },
    Export { name: "??0ostream@@IEAA@XZ", ptr: Ptr(ostream_ctor as *const ()) },
    Export { name: "??0ostream@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(ostream_sb_ctor as *const ()) },
    Export { name: "??0ostream_withassign@@QEAA@AEBV0@@Z", ptr: Ptr(ostream_copy_ctor as *const ()) },
    Export { name: "??0ostream_withassign@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(ostream_sb_ctor as *const ()) },
    Export { name: "??0ostream_withassign@@QEAA@XZ", ptr: Ptr(ostream_ctor as *const ()) },
    Export { name: "??1ostream@@UEAA@XZ", ptr: Ptr(ostream_dtor as *const ()) },
    Export { name: "??1ostream_withassign@@UEAA@XZ", ptr: Ptr(ostream_dtor as *const ()) },
    Export { name: "??_Dostream@@QEAAXXZ", ptr: Ptr(ostream_vbase_dtor as *const ()) },
    Export { name: "??_Dostream_withassign@@QEAAXXZ", ptr: Ptr(ostream_vbase_dtor as *const ()) },
    Export { name: "??4ostream@@IEAAAEAV0@AEBV0@@Z", ptr: Ptr(ostream_assign as *const ()) },
    Export { name: "??4ostream@@IEAAAEAV0@PEAVstreambuf@@@Z", ptr: Ptr(ostream_assign_sb as *const ()) },
    Export { name: "??4ostream_withassign@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(ostream_assign as *const ()) },
    Export { name: "??4ostream_withassign@@QEAAAEAVostream@@AEBV1@@Z", ptr: Ptr(ostream_assign as *const ()) },
    Export { name: "??4ostream_withassign@@QEAAAEAVostream@@PEAVstreambuf@@@Z", ptr: Ptr(ostream_assign_sb as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@C@Z", ptr: Ptr(ostream_print_char as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@D@Z", ptr: Ptr(ostream_print_char as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@E@Z", ptr: Ptr(ostream_print_char as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@F@Z", ptr: Ptr(ostream_print_short as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@G@Z", ptr: Ptr(ostream_print_unsigned_short as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@H@Z", ptr: Ptr(ostream_print_int as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@I@Z", ptr: Ptr(ostream_print_unsigned_int as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@J@Z", ptr: Ptr(ostream_print_int as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@K@Z", ptr: Ptr(ostream_print_unsigned_int as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@M@Z", ptr: Ptr(crate::bridge_entry!(ostream_print_float_impl)) },
    Export { name: "??6ostream@@QEAAAEAV0@N@Z", ptr: Ptr(crate::bridge_entry!(ostream_print_double_impl)) },
    Export { name: "??6ostream@@QEAAAEAV0@O@Z", ptr: Ptr(crate::bridge_entry!(ostream_print_double_impl)) },
    Export { name: "??6ostream@@QEAAAEAV0@P6AAEAV0@AEAV0@@Z@Z", ptr: Ptr(ostream_print_manip as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@P6AAEAVios@@AEAV1@@Z@Z", ptr: Ptr(ostream_print_ios_manip as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@PEAVstreambuf@@@Z", ptr: Ptr(ostream_print_streambuf as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@PEBC@Z", ptr: Ptr(ostream_print_str as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@PEBD@Z", ptr: Ptr(ostream_print_str as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@PEBE@Z", ptr: Ptr(ostream_print_str as *const ()) },
    Export { name: "??6ostream@@QEAAAEAV0@PEBX@Z", ptr: Ptr(ostream_print_ptr as *const ()) },
    Export { name: "?flush@ostream@@QEAAAEAV1@XZ", ptr: Ptr(ostream_flush as *const ()) },
    Export { name: "?opfx@ostream@@QEAAHXZ", ptr: Ptr(ostream_opfx as *const ()) },
    Export { name: "?osfx@ostream@@QEAAXXZ", ptr: Ptr(ostream_osfx as *const ()) },
    Export { name: "?put@ostream@@QEAAAEAV1@C@Z", ptr: Ptr(ostream_put as *const ()) },
    Export { name: "?put@ostream@@QEAAAEAV1@D@Z", ptr: Ptr(ostream_put as *const ()) },
    Export { name: "?put@ostream@@QEAAAEAV1@E@Z", ptr: Ptr(ostream_put as *const ()) },
    Export { name: "?seekp@ostream@@QEAAAEAV1@J@Z", ptr: Ptr(ostream_seekp as *const ()) },
    Export { name: "?seekp@ostream@@QEAAAEAV1@JW4seek_dir@ios@@@Z", ptr: Ptr(ostream_seekp_offset as *const ()) },
    Export { name: "?tellp@ostream@@QEAAJXZ", ptr: Ptr(ostream_tellp as *const ()) },
    Export { name: "?write@ostream@@QEAAAEAV1@PEBCH@Z", ptr: Ptr(ostream_write as *const ()) },
    Export { name: "?write@ostream@@QEAAAEAV1@PEBDH@Z", ptr: Ptr(ostream_write as *const ()) },
    Export { name: "?write@ostream@@QEAAAEAV1@PEBEH@Z", ptr: Ptr(ostream_write as *const ()) },
    Export { name: "?writepad@ostream@@AEAAAEAV1@PEBD0@Z", ptr: Ptr(ostream_writepad as *const ()) },

    // istream & istream_withassign
    Export { name: "??0istream@@IEAA@AEBV0@@Z", ptr: Ptr(istream_copy_ctor as *const ()) },
    Export { name: "??0istream@@IEAA@XZ", ptr: Ptr(istream_ctor as *const ()) },
    Export { name: "??0istream@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(istream_sb_ctor as *const ()) },
    Export { name: "??0istream_withassign@@QEAA@AEBV0@@Z", ptr: Ptr(istream_copy_ctor as *const ()) },
    Export { name: "??0istream_withassign@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(istream_sb_ctor as *const ()) },
    Export { name: "??0istream_withassign@@QEAA@XZ", ptr: Ptr(istream_ctor as *const ()) },
    Export { name: "??1istream@@UEAA@XZ", ptr: Ptr(istream_dtor as *const ()) },
    Export { name: "??1istream_withassign@@UEAA@XZ", ptr: Ptr(istream_dtor as *const ()) },
    Export { name: "??_Distream@@QEAAXXZ", ptr: Ptr(istream_vbase_dtor as *const ()) },
    Export { name: "??_Distream_withassign@@QEAAXXZ", ptr: Ptr(istream_vbase_dtor as *const ()) },
    Export { name: "??4istream@@IEAAAEAV0@AEBV0@@Z", ptr: Ptr(istream_assign as *const ()) },
    Export { name: "??4istream@@IEAAAEAV0@PEAVstreambuf@@@Z", ptr: Ptr(istream_assign_sb as *const ()) },
    Export { name: "??4istream_withassign@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(istream_assign as *const ()) },
    Export { name: "??4istream_withassign@@QEAAAEAVistream@@AEBV1@@Z", ptr: Ptr(istream_assign as *const ()) },
    Export { name: "??4istream_withassign@@QEAAAEAVistream@@PEAVstreambuf@@@Z", ptr: Ptr(istream_assign_sb as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAC@Z", ptr: Ptr(istream_read_char as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAD@Z", ptr: Ptr(istream_read_char as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAE@Z", ptr: Ptr(istream_read_char as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAF@Z", ptr: Ptr(istream_read_short as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAG@Z", ptr: Ptr(istream_read_unsigned_short as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAH@Z", ptr: Ptr(istream_read_int as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAI@Z", ptr: Ptr(istream_read_unsigned_int as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAJ@Z", ptr: Ptr(istream_read_int as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAK@Z", ptr: Ptr(istream_read_unsigned_int as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAM@Z", ptr: Ptr(istream_read_float as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAN@Z", ptr: Ptr(istream_read_double as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@AEAO@Z", ptr: Ptr(istream_read_double as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@P6AAEAV0@AEAV0@@Z@Z", ptr: Ptr(istream_read_manip as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@P6AAEAVios@@AEAV1@@Z@Z", ptr: Ptr(istream_read_ios_manip as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@PEAC@Z", ptr: Ptr(istream_read_str as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@PEAD@Z", ptr: Ptr(istream_read_str as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@PEAE@Z", ptr: Ptr(istream_read_str as *const ()) },
    Export { name: "??5istream@@QEAAAEAV0@PEAVstreambuf@@@Z", ptr: Ptr(istream_read_streambuf as *const ()) },
    Export { name: "?eatwhite@istream@@QEAAXXZ", ptr: Ptr(istream_eatwhite as *const ()) },
    Export { name: "?gcount@istream@@QEBAHXZ", ptr: Ptr(istream_gcount as *const ()) },
    Export { name: "?get@istream@@IEAAAEAV1@PEADHH@Z", ptr: Ptr(istream_get_str as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@AEAC@Z", ptr: Ptr(istream_get_char as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@AEAD@Z", ptr: Ptr(istream_get_char as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@AEAE@Z", ptr: Ptr(istream_get_char as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@AEAVstreambuf@@D@Z", ptr: Ptr(istream_get_sb as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@PEACHD@Z", ptr: Ptr(istream_get_str as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@PEADHD@Z", ptr: Ptr(istream_get_str as *const ()) },
    Export { name: "?get@istream@@QEAAAEAV1@PEAEHD@Z", ptr: Ptr(istream_get_str as *const ()) },
    Export { name: "?get@istream@@QEAAHXZ", ptr: Ptr(istream_get as *const ()) },
    Export { name: "?getdouble@istream@@AEAAHPEADH@Z", ptr: Ptr(istream_getdouble as *const ()) },
    Export { name: "?getint@istream@@AEAAHPEAD@Z", ptr: Ptr(istream_getint as *const ()) },
    Export { name: "?getline@istream@@QEAAAEAV1@PEACHD@Z", ptr: Ptr(istream_getline as *const ()) },
    Export { name: "?getline@istream@@QEAAAEAV1@PEADHD@Z", ptr: Ptr(istream_getline as *const ()) },
    Export { name: "?getline@istream@@QEAAAEAV1@PEAEHD@Z", ptr: Ptr(istream_getline as *const ()) },
    Export { name: "?ignore@istream@@QEAAAEAV1@HH@Z", ptr: Ptr(istream_ignore as *const ()) },
    Export { name: "?ipfx@istream@@QEAAHH@Z", ptr: Ptr(istream_ipfx as *const ()) },
    Export { name: "?isfx@istream@@QEAAXXZ", ptr: Ptr(istream_isfx as *const ()) },
    Export { name: "?peek@istream@@QEAAHXZ", ptr: Ptr(istream_peek as *const ()) },
    Export { name: "?putback@istream@@QEAAAEAV1@D@Z", ptr: Ptr(istream_putback as *const ()) },
    Export { name: "?read@istream@@QEAAAEAV1@PEACH@Z", ptr: Ptr(istream_read as *const ()) },
    Export { name: "?read@istream@@QEAAAEAV1@PEADH@Z", ptr: Ptr(istream_read as *const ()) },
    Export { name: "?read@istream@@QEAAAEAV1@PEAEH@Z", ptr: Ptr(istream_read as *const ()) },
    Export { name: "?seekg@istream@@QEAAAEAV1@J@Z", ptr: Ptr(istream_seekg as *const ()) },
    Export { name: "?seekg@istream@@QEAAAEAV1@JW4seek_dir@ios@@@Z", ptr: Ptr(istream_seekg_offset as *const ()) },
    Export { name: "?sync@istream@@QEAAHXZ", ptr: Ptr(istream_sync as *const ()) },
    Export { name: "?tellg@istream@@QEAAJXZ", ptr: Ptr(istream_tellg as *const ()) },

    // iostream
    Export { name: "??0iostream@@IEAA@AEBV0@@Z", ptr: Ptr(iostream_copy_ctor as *const ()) },
    Export { name: "??0iostream@@IEAA@XZ", ptr: Ptr(iostream_ctor as *const ()) },
    Export { name: "??0iostream@@QEAA@PEAVstreambuf@@@Z", ptr: Ptr(iostream_sb_ctor as *const ()) },
    Export { name: "??1iostream@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??_Diostream@@QEAAXXZ", ptr: Ptr(iostream_vbase_dtor as *const ()) },
    Export { name: "??4iostream@@IEAAAEAV0@AEAV0@@Z", ptr: Ptr(iostream_assign as *const ()) },
    Export { name: "??4iostream@@IEAAAEAV0@PEAVstreambuf@@@Z", ptr: Ptr(iostream_assign_sb as *const ()) },

    // ifstream / ofstream / fstream
    Export { name: "??0ifstream@@QEAA@AEBV0@@Z", ptr: Ptr(istream_copy_ctor as *const ()) },
    Export { name: "??0ifstream@@QEAA@H@Z", ptr: Ptr(ifstream_fd_ctor as *const ()) },
    Export { name: "??0ifstream@@QEAA@HPEADH@Z", ptr: Ptr(ifstream_buffer_ctor as *const ()) },
    Export { name: "??0ifstream@@QEAA@PEBDHH@Z", ptr: Ptr(ifstream_open_ctor as *const ()) },
    Export { name: "??0ifstream@@QEAA@XZ", ptr: Ptr(ifstream_ctor as *const ()) },
    Export { name: "??1ifstream@@UEAA@XZ", ptr: Ptr(istream_dtor as *const ()) },
    Export { name: "??_Difstream@@QEAAXXZ", ptr: Ptr(istream_vbase_dtor as *const ()) },
    Export { name: "??4ifstream@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(istream_assign as *const ()) },
    Export { name: "?attach@ifstream@@QEAAXH@Z", ptr: Ptr(fstream_common_attach as *const ()) },
    Export { name: "?close@ifstream@@QEAAXXZ", ptr: Ptr(fstream_common_close as *const ()) },
    Export { name: "?fd@ifstream@@QEBAHXZ", ptr: Ptr(fstream_common_fd as *const ()) },
    Export { name: "?is_open@ifstream@@QEBAHXZ", ptr: Ptr(fstream_common_is_open as *const ()) },
    Export { name: "?open@ifstream@@QEAAXPEBDHH@Z", ptr: Ptr(ifstream_open as *const ()) },
    Export { name: "?rdbuf@ifstream@@QEBAPEAVfilebuf@@XZ", ptr: Ptr(fstream_common_rdbuf as *const ()) },
    Export { name: "?setbuf@ifstream@@QEAAPEAVstreambuf@@PEADH@Z", ptr: Ptr(fstream_common_setbuf as *const ()) },
    Export { name: "?setmode@ifstream@@QEAAHH@Z", ptr: Ptr(fstream_common_setmode as *const ()) },

    Export { name: "??0ofstream@@QEAA@AEBV0@@Z", ptr: Ptr(ostream_copy_ctor as *const ()) },
    Export { name: "??0ofstream@@QEAA@H@Z", ptr: Ptr(ofstream_fd_ctor as *const ()) },
    Export { name: "??0ofstream@@QEAA@HPEADH@Z", ptr: Ptr(ofstream_buffer_ctor as *const ()) },
    Export { name: "??0ofstream@@QEAA@PEBDHH@Z", ptr: Ptr(ofstream_open_ctor as *const ()) },
    Export { name: "??0ofstream@@QEAA@XZ", ptr: Ptr(ofstream_ctor as *const ()) },
    Export { name: "??1ofstream@@UEAA@XZ", ptr: Ptr(ostream_dtor as *const ()) },
    Export { name: "??_Dofstream@@QEAAXXZ", ptr: Ptr(ostream_vbase_dtor as *const ()) },
    Export { name: "??4ofstream@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(ostream_assign as *const ()) },
    Export { name: "?attach@ofstream@@QEAAXH@Z", ptr: Ptr(fstream_common_attach as *const ()) },
    Export { name: "?close@ofstream@@QEAAXXZ", ptr: Ptr(fstream_common_close as *const ()) },
    Export { name: "?fd@ofstream@@QEBAHXZ", ptr: Ptr(fstream_common_fd as *const ()) },
    Export { name: "?is_open@ofstream@@QEBAHXZ", ptr: Ptr(fstream_common_is_open as *const ()) },
    Export { name: "?open@ofstream@@QEAAXPEBDHH@Z", ptr: Ptr(ofstream_open as *const ()) },
    Export { name: "?rdbuf@ofstream@@QEBAPEAVfilebuf@@XZ", ptr: Ptr(fstream_common_rdbuf as *const ()) },
    Export { name: "?setbuf@ofstream@@QEAAPEAVstreambuf@@PEADH@Z", ptr: Ptr(fstream_common_setbuf as *const ()) },
    Export { name: "?setmode@ofstream@@QEAAHH@Z", ptr: Ptr(fstream_common_setmode as *const ()) },

    Export { name: "??0fstream@@QEAA@AEBV0@@Z", ptr: Ptr(iostream_copy_ctor as *const ()) },
    Export { name: "??0fstream@@QEAA@H@Z", ptr: Ptr(fstream_fd_ctor as *const ()) },
    Export { name: "??0fstream@@QEAA@HPEADH@Z", ptr: Ptr(fstream_buffer_ctor as *const ()) },
    Export { name: "??0fstream@@QEAA@PEBDHH@Z", ptr: Ptr(fstream_open_ctor as *const ()) },
    Export { name: "??0fstream@@QEAA@XZ", ptr: Ptr(fstream_ctor as *const ()) },
    Export { name: "??1fstream@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??_Dfstream@@QEAAXXZ", ptr: Ptr(iostream_vbase_dtor as *const ()) },
    Export { name: "??4fstream@@QEAAAEAV0@AEAV0@@Z", ptr: Ptr(iostream_assign as *const ()) },
    Export { name: "?attach@fstream@@QEAAXH@Z", ptr: Ptr(fstream_common_attach as *const ()) },
    Export { name: "?close@fstream@@QEAAXXZ", ptr: Ptr(fstream_common_close as *const ()) },
    Export { name: "?fd@fstream@@QEBAHXZ", ptr: Ptr(fstream_common_fd as *const ()) },
    Export { name: "?is_open@fstream@@QEBAHXZ", ptr: Ptr(fstream_common_is_open as *const ()) },
    Export { name: "?open@fstream@@QEAAXPEBDHH@Z", ptr: Ptr(fstream_open as *const ()) },
    Export { name: "?rdbuf@fstream@@QEBAPEAVfilebuf@@XZ", ptr: Ptr(fstream_common_rdbuf as *const ()) },
    Export { name: "?setbuf@fstream@@QEAAPEAVstreambuf@@PEADH@Z", ptr: Ptr(fstream_common_setbuf as *const ()) },
    Export { name: "?setmode@fstream@@QEAAHH@Z", ptr: Ptr(fstream_common_setmode as *const ()) },

    // istrstream / ostrstream / strstream / stdiostream
    Export { name: "??0istrstream@@QEAA@AEBV0@@Z", ptr: Ptr(istream_copy_ctor as *const ()) },
    Export { name: "??0istrstream@@QEAA@PEAD@Z", ptr: Ptr(istrstream_str_ctor as *const ()) },
    Export { name: "??0istrstream@@QEAA@PEADH@Z", ptr: Ptr(istrstream_buffer_ctor as *const ()) },
    Export { name: "??1istrstream@@UEAA@XZ", ptr: Ptr(istream_dtor as *const ()) },
    Export { name: "??_Distrstream@@QEAAXXZ", ptr: Ptr(istream_vbase_dtor as *const ()) },
    Export { name: "??4istrstream@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(istream_assign as *const ()) },
    Export { name: "?rdbuf@istrstream@@QEBAPEAVstrstreambuf@@XZ", ptr: Ptr(strstream_common_rdbuf as *const ()) },
    Export { name: "?str@istrstream@@QEAAPEADXZ", ptr: Ptr(strstream_common_str as *const ()) },

    Export { name: "??0ostrstream@@QEAA@AEBV0@@Z", ptr: Ptr(ostream_copy_ctor as *const ()) },
    Export { name: "??0ostrstream@@QEAA@PEADHH@Z", ptr: Ptr(ostrstream_buffer_ctor as *const ()) },
    Export { name: "??0ostrstream@@QEAA@XZ", ptr: Ptr(ostrstream_ctor as *const ()) },
    Export { name: "??1ostrstream@@UEAA@XZ", ptr: Ptr(ostream_dtor as *const ()) },
    Export { name: "??_Dostrstream@@QEAAXXZ", ptr: Ptr(ostream_vbase_dtor as *const ()) },
    Export { name: "??4ostrstream@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(ostream_assign as *const ()) },
    Export { name: "?pcount@ostrstream@@QEBAHXZ", ptr: Ptr(strstream_common_pcount as *const ()) },
    Export { name: "?rdbuf@ostrstream@@QEBAPEAVstrstreambuf@@XZ", ptr: Ptr(strstream_common_rdbuf as *const ()) },
    Export { name: "?str@ostrstream@@QEAAPEADXZ", ptr: Ptr(strstream_common_str as *const ()) },

    Export { name: "??0strstream@@QEAA@AEBV0@@Z", ptr: Ptr(iostream_copy_ctor as *const ()) },
    Export { name: "??0strstream@@QEAA@PEADHH@Z", ptr: Ptr(strstream_buffer_ctor as *const ()) },
    Export { name: "??0strstream@@QEAA@XZ", ptr: Ptr(strstream_ctor as *const ()) },
    Export { name: "??1strstream@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??_Dstrstream@@QEAAXXZ", ptr: Ptr(iostream_vbase_dtor as *const ()) },
    Export { name: "??4strstream@@QEAAAEAV0@AEAV0@@Z", ptr: Ptr(iostream_assign as *const ()) },
    Export { name: "?pcount@strstream@@QEBAHXZ", ptr: Ptr(strstream_common_pcount as *const ()) },
    Export { name: "?rdbuf@strstream@@QEBAPEAVstrstreambuf@@XZ", ptr: Ptr(strstream_common_rdbuf as *const ()) },
    Export { name: "?str@strstream@@QEAAPEADXZ", ptr: Ptr(strstream_common_str as *const ()) },

    Export { name: "??0stdiostream@@QEAA@AEBV0@@Z", ptr: Ptr(iostream_copy_ctor as *const ()) },
    Export { name: "??0stdiostream@@QEAA@PEAU_iobuf@@@Z", ptr: Ptr(stdiostream_file_ctor as *const ()) },
    Export { name: "??1stdiostream@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??_Dstdiostream@@QEAAXXZ", ptr: Ptr(iostream_vbase_dtor as *const ()) },
    Export { name: "??4stdiostream@@QEAAAEAV0@AEAV0@@Z", ptr: Ptr(iostream_assign as *const ()) },
    Export { name: "?rdbuf@stdiostream@@QEBAPEAVstdiobuf@@XZ", ptr: Ptr(stdiostream_rdbuf as *const ()) },

    // Manipulators
    Export { name: "?dec@@YAAEAVios@@AEAV1@@Z", ptr: Ptr(ios_dec as *const ()) },
    Export { name: "?hex@@YAAEAVios@@AEAV1@@Z", ptr: Ptr(ios_hex as *const ()) },
    Export { name: "?oct@@YAAEAVios@@AEAV1@@Z", ptr: Ptr(ios_oct as *const ()) },
    Export { name: "?endl@@YAAEAVostream@@AEAV1@@Z", ptr: Ptr(ostream_endl as *const ()) },
    Export { name: "?ends@@YAAEAVostream@@AEAV1@@Z", ptr: Ptr(ostream_ends as *const ()) },
    Export { name: "?flush@@YAAEAVostream@@AEAV1@@Z", ptr: Ptr(ostream_flush as *const ()) },
    Export { name: "?ws@@YAAEAVistream@@AEAV1@@Z", ptr: Ptr(istream_ws as *const ()) },

    // Vtables & vbtables (data exports)
    Export { name: "??_7exception@@6B@", ptr: Ptr(&EXCEPTION_VTBL as *const ExceptionVtbl as *const ()) },
    Export { name: "??_7logic_error@@6B@", ptr: Ptr(&LOGIC_ERROR_VTBL as *const ExceptionVtbl as *const ()) },
    Export { name: "??_7streambuf@@6B@", ptr: Ptr(&STREAMBUF_VTBL as *const StreambufVtbl as *const ()) },
    Export { name: "??_7filebuf@@6B@", ptr: Ptr(&FILEBUF_VTBL as *const StreambufVtbl as *const ()) },
    Export { name: "??_7strstreambuf@@6B@", ptr: Ptr(&STRSTREAMBUF_VTBL as *const StreambufVtbl as *const ()) },
    Export { name: "??_7stdiobuf@@6B@", ptr: Ptr(&STDIOBUF_VTBL as *const StreambufVtbl as *const ()) },
    Export { name: "??_7ios@@6B@", ptr: Ptr(&IOS_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7ostream@@6B@", ptr: Ptr(&OSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7ostream_withassign@@6B@", ptr: Ptr(&OSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7ostrstream@@6B@", ptr: Ptr(&OSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7ofstream@@6B@", ptr: Ptr(&OSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7istream@@6B@", ptr: Ptr(&ISTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7istream_withassign@@6B@", ptr: Ptr(&ISTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7istrstream@@6B@", ptr: Ptr(&ISTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7ifstream@@6B@", ptr: Ptr(&ISTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7iostream@@6B@", ptr: Ptr(&IOSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7strstream@@6B@", ptr: Ptr(&IOSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7stdiostream@@6B@", ptr: Ptr(&IOSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },
    Export { name: "??_7fstream@@6B@", ptr: Ptr(&IOSTREAM_VTBL as *const SingleDtorVtbl as *const ()) },

    Export { name: "??_8ostream@@7B@", ptr: Ptr(OSTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8ostream_withassign@@7B@", ptr: Ptr(OSTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8ostrstream@@7B@", ptr: Ptr(OSTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8ofstream@@7B@", ptr: Ptr(OSTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8istream@@7B@", ptr: Ptr(ISTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8istream_withassign@@7B@", ptr: Ptr(ISTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8istrstream@@7B@", ptr: Ptr(ISTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8ifstream@@7B@", ptr: Ptr(ISTREAM_VBTABLE.as_ptr() as *const ()) },
    Export { name: "??_8iostream@@7Bistream@@@", ptr: Ptr(IOSTREAM_VBTABLE_ISTREAM.as_ptr() as *const ()) },
    Export { name: "??_8iostream@@7Bostream@@@", ptr: Ptr(IOSTREAM_VBTABLE_OSTREAM.as_ptr() as *const ()) },
    Export { name: "??_8fstream@@7Bistream@@@", ptr: Ptr(IOSTREAM_VBTABLE_ISTREAM.as_ptr() as *const ()) },
    Export { name: "??_8fstream@@7Bostream@@@", ptr: Ptr(IOSTREAM_VBTABLE_OSTREAM.as_ptr() as *const ()) },
    Export { name: "??_8stdiostream@@7Bistream@@@", ptr: Ptr(IOSTREAM_VBTABLE_ISTREAM.as_ptr() as *const ()) },
    Export { name: "??_8stdiostream@@7Bostream@@@", ptr: Ptr(IOSTREAM_VBTABLE_OSTREAM.as_ptr() as *const ()) },
    Export { name: "??_8strstream@@7Bistream@@@", ptr: Ptr(IOSTREAM_VBTABLE_ISTREAM.as_ptr() as *const ()) },
    Export { name: "??_8strstream@@7Bostream@@@", ptr: Ptr(IOSTREAM_VBTABLE_OSTREAM.as_ptr() as *const ()) },

    // Static global data exports
    Export { name: "?adjustfield@ios@@2JB", ptr: Ptr(&IOS_ADJUSTFIELD as *const i32 as *const ()) },
    Export { name: "?basefield@ios@@2JB", ptr: Ptr(&IOS_BASEFIELD as *const i32 as *const ()) },
    Export { name: "?floatfield@ios@@2JB", ptr: Ptr(&IOS_FLOATFIELD as *const i32 as *const ()) },
    Export { name: "?fLockcInit@ios@@0HA", ptr: Ptr(&IOS_FLOCKC_INIT as *const AtomicI32 as *const ()) },
    Export { name: "?sunk_with_stdio@ios@@0HA", ptr: Ptr(&IOS_SUNK_WITH_STDIO as *const AtomicI32 as *const ()) },
    Export { name: "?x_lockc@ios@@0U_CRT_CRITICAL_SECTION@@A", ptr: Ptr(&IOS_STATIC_LOCK as *const SyncCell<CriticalSection> as *const ()) },
    Export { name: "?x_maxbit@ios@@0JA", ptr: Ptr(&IOS_MAXBIT as *const AtomicI32 as *const ()) },
    Export { name: "?x_curindex@ios@@0HA", ptr: Ptr(&IOS_CURINDEX as *const AtomicI32 as *const ()) },
    Export { name: "?x_statebuf@ios@@0PAJA", ptr: Ptr(IOS_STATEBUF.as_ptr() as *const ()) },
    Export { name: "?sh_none@filebuf@@2HB", ptr: Ptr(&FILEBUF_SH_NONE as *const i32 as *const ()) },
    Export { name: "?sh_read@filebuf@@2HB", ptr: Ptr(&FILEBUF_SH_READ as *const i32 as *const ()) },
    Export { name: "?sh_write@filebuf@@2HB", ptr: Ptr(&FILEBUF_SH_WRITE as *const i32 as *const ()) },
    Export { name: "?openprot@filebuf@@2HB", ptr: Ptr(&FILEBUF_OPENPROT as *const i32 as *const ()) },
    Export { name: "?binary@filebuf@@2HB", ptr: Ptr(&FILEBUF_BINARY as *const i32 as *const ()) },
    Export { name: "?text@filebuf@@2HB", ptr: Ptr(&FILEBUF_TEXT as *const i32 as *const ()) },
    Export { name: "?cin@@3Vistream_withassign@@A", ptr: Ptr(&STATIC_CIN as *const SyncCell<StaticIstreamObj> as *const ()) },
    Export { name: "?cout@@3Vostream_withassign@@A", ptr: Ptr(&STATIC_COUT as *const SyncCell<StaticOstreamObj> as *const ()) },
    Export { name: "?cerr@@3Vostream_withassign@@A", ptr: Ptr(&STATIC_CERR as *const SyncCell<StaticOstreamObj> as *const ()) },
    Export { name: "?clog@@3Vostream_withassign@@A", ptr: Ptr(&STATIC_CLOG as *const SyncCell<StaticOstreamObj> as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    // Wine 12.0-rc2 dlls/msvcirt/msvcirt.spec and msvcirt.c (Alexandre Julliard,
    // Iván Matellanes, LGPL-2.1-or-later). Both access spellings use the static lock.
    #[test]
    fn protected_ios_class_lock_is_recursive_and_shared() {
        let find = |name: &str| EXTRA_EXPORTS.iter().find(|e| e.name == name).unwrap().ptr.0;
        unsafe {
            let lock: unsafe extern "win64" fn() = std::mem::transmute(find("?lockc@ios@@KAXXZ"));
            let unlock: unsafe extern "win64" fn() = std::mem::transmute(find("?unlockc@ios@@KAXXZ"));
            assert_eq!(find("?lockc@ios@@KAXXZ"), find("?lockc@ios@@SAXXZ"));
            assert_eq!(find("?unlockc@ios@@KAXXZ"), find("?unlockc@ios@@SAXXZ"));
            let cs = IOS_STATIC_LOCK.0.get();
            lock();
            ios_lockc();
            let depth = (*cs).recursion_count.load(Ordering::Relaxed);
            unlock();
            ios_unlockc();
            assert_eq!(depth, 2);
            assert_eq!((*cs).recursion_count.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn msvcirt_strstream_format_and_parse_roundtrip() {
        unsafe {
            #[repr(C)]
            struct FullStrstream {
                io: Iostream,
                ios: Ios,
            }
            let mut ss: FullStrstream = std::mem::zeroed();
            strstream_ctor(&mut ss.io, 1);

            let os = &mut ss.io.base2 as *mut Ostream;
            ostream_print_str(os, b"val=\0".as_ptr());
            ostream_print_int(os, 42);
            ostream_put(os, b' ' as i32);
            ostream_print_double_impl(os, 3.25);
            ostream_ends(os);

            let raw = strstream_common_str(&mut ss.io as *mut Iostream as *mut c_void);
            assert!(!raw.is_null());
            let s = std::ffi::CStr::from_ptr(raw as *const c_char).to_str().unwrap();
            assert_eq!(s, "val=42 3.25");

            // Unfreeze so destructor cleans up cleanly
            strstreambuf_freeze(strstream_common_rdbuf(&ss.io as *const Iostream as *const c_void), 0);

            // Parse via istrstream
            #[repr(C)]
            struct FullIstrstream {
                is: Istream,
                ios: Ios,
            }
            let mut buf = *b"  123 4.5 hello\0";
            let mut iss: FullIstrstream = std::mem::zeroed();
            istrstream_str_ctor(&mut iss.is, buf.as_mut_ptr(), 1);
            let mut n = 0i32;
            let mut f = 0.0f64;
            let mut word = [0u8; 32];
            istream_read_int(&mut iss.is, &mut n);
            istream_read_double(&mut iss.is, &mut f);
            istream_read_str(&mut iss.is, word.as_mut_ptr());
            assert_eq!(n, 123);
            assert!((f - 4.5).abs() < 1e-9);
            assert_eq!(std::ffi::CStr::from_ptr(word.as_ptr() as *const c_char), c"hello");

            istream_vbase_dtor(&mut iss.is);
            iostream_vbase_dtor(&mut ss.io);
        }
    }

    #[test]
    fn msvcirt_exception_and_ios_flags() {
        unsafe {
            let msg = b"legacy fail\0".as_ptr();
            let mut ex: LegacyException = std::mem::zeroed();
            exception_ctor(&mut ex, &msg);
            assert_eq!(std::ffi::CStr::from_ptr(exception_what(&ex)), c"legacy fail");
            exception_dtor(&mut ex);

            let mut io: Ios = std::mem::zeroed();
            ios_ctor(&mut io);
            ios_hex(&mut io);
            assert_ne!(ios_flags_get(&io) & FLAGS_HEX, 0);
            ios_dec(&mut io);
            assert_ne!(ios_flags_get(&io) & FLAGS_DEC, 0);
            ios_dtor(&mut io);
        }
    }

    #[test]
    fn msvcirt_pword_getline_eof_and_negative_strstreambuf_seek() {
        unsafe {
            // 1. ios_pword slots 6 and 7 are distinct 8-byte slots (no clobber / OOB write)
            let mut io: Ios = std::mem::zeroed();
            ios_ctor(&mut io);
            let p6 = ios_pword(&mut io, 6);
            let p7 = ios_pword(&mut io, 7);
            assert_eq!((p7 as usize) - (p6 as usize), std::mem::size_of::<usize>());
            let v6 = 0x1122_3344_5566_7788usize as *mut c_void;
            let v7 = 0x8877_6655_4433_2211usize as *mut c_void;
            std::ptr::write_unaligned(p6, v6);
            std::ptr::write_unaligned(p7, v7);
            assert_eq!(std::ptr::read_unaligned(p6), v6);
            assert_eq!(std::ptr::read_unaligned(p7), v7);
            ios_dtor(&mut io);

            // 2. istream_getline at EOF and at lim-1 does not truncate last character
            #[repr(C)]
            struct FullIstrstream {
                is: Istream,
                ios: Ios,
            }
            let mut src = *b"hello\0";
            let mut iss: FullIstrstream = std::mem::zeroed();
            istrstream_str_ctor(&mut iss.is, src.as_mut_ptr(), 1);
            let mut out = [b'X'; 16];
            istream_getline(&mut iss.is, out.as_mut_ptr(), 16, b'\n' as i32);
            assert_eq!(std::ffi::CStr::from_ptr(out.as_ptr() as *const c_char), c"hello");
            assert_eq!(iss.is.count, 5);
            istream_vbase_dtor(&mut iss.is);

            let mut src2 = *b"abcdef\0";
            let mut iss2: FullIstrstream = std::mem::zeroed();
            istrstream_str_ctor(&mut iss2.is, src2.as_mut_ptr(), 1);
            let mut out2 = [b'X'; 8];
            istream_getline(&mut iss2.is, out2.as_mut_ptr(), 5, b'\n' as i32);
            assert_eq!(std::ffi::CStr::from_ptr(out2.as_ptr() as *const c_char), c"abcd");
            assert_eq!(iss2.is.count, 4);
            istream_vbase_dtor(&mut iss2.is);

            // 3. strstreambuf initialized with size < 0 seeks cleanly without pointer wraparound
            let mut raw_buf = *b"0123456789\0";
            let mut ssb: Strstreambuf = std::mem::zeroed();
            strstreambuf_buffer_ctor(&mut ssb, raw_buf.as_mut_ptr(), -1, std::ptr::null_mut());
            assert_eq!(strstreambuf_seekoff(&mut ssb.base, 4, SEEKDIR_BEG, OPENMODE_IN), 4);
            assert_eq!(streambuf_sgetc(&mut ssb.base), b'4' as i32);
            strstreambuf_dtor(&mut ssb);

            // 4. strstreambuf::str() freezes ownership; dtor must NOT free frozen caller-owned buffer
            let mut dyn_ssb: Strstreambuf = std::mem::zeroed();
            strstreambuf_ctor(&mut dyn_ssb);
            assert_eq!(streambuf_sputn(&mut dyn_ssb.base, b"frozen!".as_ptr(), 7), 7);
            let frozen_ptr = strstreambuf_str(&mut dyn_ssb);
            assert!(!frozen_ptr.is_null());
            assert_eq!(dyn_ssb.constant, 1);
            assert_eq!(dyn_ssb.base.allocated, 0);
            strstreambuf_dtor(&mut dyn_ssb);
            // Frozen buffer must still be readable and owned by caller until caller frees it
            assert_eq!(std::slice::from_raw_parts(frozen_ptr, 7), b"frozen!");
            crate::ucrt::heap::free(frozen_ptr.cast());
        }
    }
}
