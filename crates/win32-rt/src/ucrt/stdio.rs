// Selected stream, secure read and temporary-name routines adapted from
// Wine 12.0-rc2 dlls/msvcrt/{file,errno,process}.c (LGPL-2.1-or-later).
// Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
// 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Eric Pouech,
// 2004 Juan Lang, 2007 Hans Leidekker.
//! ucrt stdio: low-level I/O (`_open`/`_read`/...) and `FILE` streams.
//!
//! * CRT descriptors use host fds and a side table for modes and ownership.
//!   Explicit console handles retain their Win32 input queue or screen buffer.
//!   Inherited host ttys and pipes remain untranslated.
//! * `FILE` is the 48-byte legacy msvcrt layout (`_ptr,_cnt,_base,_flag,
//!   _file,_charbuf,_bufsiz,_tmpfname`) so `msvcrt!__iob_func()[n]` indexing
//!   by mingw code works; the real state lives in a Rust-side `Stream` keyed
//!   by the FILE pointer. `_cnt` is always 0 so inline fast paths fall back
//!   to function calls.
//! * One process-wide recursive lock serializes all stream operations and
//!   backs `_lock_file`/`_unlock_file` (simple, deadlock-free).

use super::errno::{self, EACCES, EBADF, EILSEQ, EINVAL, ENOENT, EPIPE};
use crate::strings::{from_ansi, from_wide};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Condvar, Mutex};

// ---------------------------------------------------------------------------
// Recursive lock
// ---------------------------------------------------------------------------

pub struct RecLock {
    st: Mutex<(u64, u64)>,
    cv: Condvar,
}

fn host_tid() -> u64 {
    let mut t: u64 = 0;
    unsafe { libc::pthread_threadid_np(0 as libc::pthread_t, &mut t) };
    t
}

impl RecLock {
    pub const fn new() -> Self {
        RecLock { st: Mutex::new((0, 0)), cv: Condvar::new() }
    }
    pub fn acquire(&self) {
        let me = host_tid();
        let mut s = self.st.lock().unwrap();
        while s.1 > 0 && s.0 != me {
            s = self.cv.wait(s).unwrap();
        }
        let Some(depth) = s.1.checked_add(1) else {
            drop(s);
            log::warn!("CRT recursive lock depth exhausted");
            return;
        };
        s.0 = me;
        s.1 = depth;
    }
    pub fn release(&self) {
        let me = host_tid();
        let mut s = self.st.lock().unwrap();
        if s.1 == 0 {
            drop(s);
            log::warn!("CRT unlock without lock");
            return;
        }
        if s.0 != me {
            drop(s);
            log::warn!("CRT unlock attempted by non-owner thread");
            return;
        }
        s.1 -= 1;
        if s.1 == 0 {
            s.0 = 0;
            self.cv.notify_all();
        }
    }
}

static STDIO_LOCK: RecLock = RecLock::new();

pub(super) struct Locked;
impl Locked {
    pub(super) fn new() -> Self {
        STDIO_LOCK.acquire();
        Locked
    }
}
impl Drop for Locked {
    fn drop(&mut self) {
        STDIO_LOCK.release();
    }
}

// ---------------------------------------------------------------------------
// Low-level I/O
// ---------------------------------------------------------------------------

pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_APPEND: i32 = 8;
pub const O_RANDOM: i32 = 0x10;
pub const O_SEQUENTIAL: i32 = 0x20;
pub const O_TEMPORARY: i32 = 0x40;
pub const O_NOINHERIT: i32 = 0x80;
pub const O_CREAT: i32 = 0x100;
pub const O_TRUNC: i32 = 0x200;
pub const O_EXCL: i32 = 0x400;
pub const O_SHORT_LIVED: i32 = 0x1000;
pub const O_TEXT: i32 = 0x4000;
pub const O_BINARY: i32 = 0x8000;
pub const O_WTEXT: i32 = 0x10000;
pub const O_U16TEXT: i32 = 0x20000;
pub const O_U8TEXT: i32 = 0x40000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TextMode {
    Binary,
    AnsiText,
    Utf16Le,
    Utf8,
}

impl TextMode {
    fn is_unicode(self) -> bool {
        matches!(self, TextMode::Utf16Le | TextMode::Utf8)
    }
}

// Wine 12.0-rc2 dlls/msvcrt/file.c, msvcrt_set_fdinfo and _dup2.
// POSIX close-on-exec is also used for internal bookkeeping and cannot
// substitute for the guest's _O_NOINHERIT bit.
const WX_OPEN: u8 = 0x01;
const WX_ATEOF: u8 = 0x02;
const WX_READNL: u8 = 0x04;
const WX_PIPE: u8 = 0x08;
const WX_DONTINHERIT: u8 = 0x10;
const WX_APPEND: u8 = 0x20;
const WX_TTY: u8 = 0x40;
const WX_TEXT: u8 = 0x80;

#[derive(Clone, Copy, Default)]
struct LegacyFd {
    flags: u8,
    // A Ctrl-Z marker, unlike an observation of the physical end, keeps
    // subsequent text reads at logical EOF until successful positioning.
    ctrl_z: bool,
    generation: u64,
    opened_wide: bool,
    // Borrowed only for the initial standard slots. This handle must
    // never be retired by _close or _dup2 on the CRT descriptor.
    standard: Option<usize>,
}

impl LegacyFd {
    fn next_generation() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn new(fd: i32, oflag: i32) -> Self {
        let mut flags = 0;
        if oflag & O_NOINHERIT != 0 {
            flags |= WX_DONTINHERIT;
        }
        if oflag & O_APPEND != 0 {
            flags |= WX_APPEND;
        }
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut st) == 0 {
                flags |= match st.st_mode & libc::S_IFMT {
                    libc::S_IFIFO | libc::S_IFSOCK => WX_PIPE,
                    libc::S_IFCHR => WX_TTY,
                    _ => 0,
                };
            }
        }
        Self {
            flags,
            ctrl_z: false,
            generation: Self::next_generation(),
            opened_wide: oflag & O_WTEXT != 0,
            standard: None,
        }
    }
}

#[derive(Clone, Copy)]
struct FdInfo {
    mode: TextMode,
    /// Original Windows CRT mode constant (`O_BINARY`, `O_TEXT`, `O_WTEXT`, `O_U16TEXT`, `O_U8TEXT`).
    win_mode: i32,
    /// Translation disabled for inherited host ttys and pipes.
    raw: bool,
    legacy: LegacyFd,
    /// Associated Win32 `HANDLE` for this CRT descriptor.
    ///
    /// In both directions the CRT fd and the `FileObj` own distinct close-on-exec POSIX fds
    /// (`F_DUPFD_CLOEXEC`) sharing the same kernel open file description (file offset, status
    /// flags, pipe buffer):
    /// - `_open_osfhandle(h, flags)` duplicates `h`'s fd for the CRT fd and stores `Some(h)`.
    /// - `_get_osfhandle(fd)` lazily duplicates `fd` into an owning `FileObj` handle and caches
    ///   `Some(h)`.
    ///
    /// Retiring `h` via `handles::close(h)` during `_close(fd)` or `_dup2(src, fd)` therefore
    /// never closes the CRT fd, while any surviving `DuplicateHandle` sibling keeps its own
    /// `Arc<FileObj>` and duplicated POSIX fd alive independently of the CRT fd.
    osf_handle: Option<usize>,
}

impl FdInfo {
    fn duplicate(self) -> Self {
        Self {
            osf_handle: None,
            legacy: LegacyFd {
                flags: self.legacy.flags & (WX_PIPE | WX_APPEND | WX_TTY),
                ctrl_z: false,
                generation: LegacyFd::next_generation(),
                opened_wide: self.legacy.opened_wide,
                standard: None,
            },
            ..self
        }
    }
}

#[derive(Default)]
struct U8Pending {
    raw: Vec<u8>,
    low_surrogate: Option<u16>,
}

// Duplicate CRT descriptors and DuplicateHandle siblings keep one share
// reservation alive. A retired descriptor releases it outside FDS.
type ShareLease = std::sync::Arc<crate::kernel32::file::FileShareLease>;

// The CRT remembers an incomplete multibyte character between successive
// console writes. Keep this lock separate from the descriptor table so a
// blocking console operation never holds FDS.
#[derive(Default)]
struct ConsoleOutput {
    cp: u32,
    partial: Vec<u8>,
}
type ConsoleRef = std::sync::Arc<Mutex<ConsoleOutput>>;

struct Descriptor {
    info: FdInfo,
    share: Option<ShareLease>,
    console: Option<ConsoleRef>,
    // Retiring or duplicating a descriptor must not pass text lookahead
    // to the next occupant of its file descriptor number.
    pending: U8Pending,
}

impl Descriptor {
    fn plain(info: FdInfo) -> Self {
        Self { info, share: None, console: None, pending: U8Pending::default() }
    }

    fn duplicate(&self) -> Option<Self> {
        let mut copy = Self::plain(self.info.duplicate());
        copy.share = self.share.clone();
        if self.console.is_some() {
            // A POSIX dup cannot preserve the guest screen and its access
            // rights. Retain the same Win32 object under a new handle.
            let h = self.info.osf_handle? as crate::types::HANDLE;
            copy.info.osf_handle = Some(crate::handles::duplicate(h)? as usize);
            copy.console = Some(ConsoleRef::default());
        }
        Some(copy)
    }

    fn retire(self) {
        if let Some(h) = self.info.osf_handle {
            // CRT and FileObj own distinct POSIX descriptors. Closing this
            // handle cannot close a new descriptor in a reused CRT slot.
            let _ = crate::handles::close(h as crate::types::HANDLE);
        }
    }
}

static FDS: Mutex<Option<HashMap<i32, Descriptor>>> = Mutex::new(None);
static DESCRIPTOR_EXPORTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// These stores run under FDS. The legacy views use only atomic writes to
// static storage and cannot reenter the stream or Win32 handle tables.
fn publish_descriptor(fd: i32, info: FdInfo, opening: bool) {
    if !DESCRIPTOR_EXPORTS.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    publish_descriptor_inner(fd, info, opening);
}

fn publish_descriptor_inner(fd: i32, info: FdInfo, opening: bool) {
    let handle = info.osf_handle.or(info.legacy.standard).map_or(-1, |h| h as isize);
    let mut flags = info.legacy.flags | WX_OPEN;
    if info.mode != TextMode::Binary {
        flags |= WX_TEXT;
    }
    // Opening with _O_WTEXT and later selecting _O_WTEXT via _setmode
    // set different bits. Preserve the distinction across late DLL loads.
    if opening && info.legacy.opened_wide && info.win_mode != O_WTEXT {
        crate::msvcrt::ioinfo::publish(fd, handle, flags, O_WTEXT);
    }
    let mode = if !info.legacy.opened_wide && info.win_mode == O_WTEXT {
        O_U16TEXT
    } else {
        info.win_mode
    };
    crate::msvcrt::ioinfo::publish(fd, handle, flags, mode);
}

fn unpublish_descriptor(fd: i32) {
    if DESCRIPTOR_EXPORTS.load(std::sync::atomic::Ordering::Relaxed) {
        crate::msvcrt::ioinfo::publish(fd, -1, 0, O_BINARY);
    }
}

/// Populate the imported legacy __pioinfo arrays once. Looking up a data
/// export must not duplicate/open any descriptors. An unmaterialized Win32
/// handle remains -1 with WX_OPEN until the guest calls _get_osfhandle.
pub(crate) fn init_descriptor_exports() {
    use std::sync::atomic::Ordering;
    if DESCRIPTOR_EXPORTS.load(Ordering::Acquire) {
        return;
    }
    // Avoid nesting the Win32 standard-handle and CRT descriptor locks.
    // SetStdHandle can redirect the Win32 stream independently of the CRT.
    let standard: [_; 3] = std::array::from_fn(|fd| {
        let h = crate::kernel32::file::std_handle(fd);
        crate::kernel32::file::file_fd_and_kind(h)
            .filter(|&(raw, _)| raw == fd as i32)
            .map(|_| h as usize)
    });
    let mut guard = FDS.lock().unwrap();
    if DESCRIPTOR_EXPORTS.load(Ordering::Relaxed) {
        return;
    }
    let files = guard.get_or_insert_with(HashMap::new);
    for (index, handle) in standard.into_iter().enumerate() {
        let fd = index as i32;
        if fd_valid(fd) {
            let file = files.entry(fd).or_insert_with(|| Descriptor::plain(default_fd_info(fd)));
            file.info.legacy.standard = handle;
        }
    }
    for (&fd, file) in files.iter() {
        if fd_valid(fd) {
            publish_descriptor_inner(fd, file.info, true);
        }
    }
    DESCRIPTOR_EXPORTS.store(true, Ordering::Release);
}

#[derive(Default)]
struct ReadStatus {
    starts_with_lf: Option<bool>,
    ctrl_z: bool,
}

fn record_read_status(fd: i32, original: FdInfo, status: ReadStatus, count: isize) {
    if count < 0 {
        return;
    }
    let mut flags = original.legacy.flags & !WX_ATEOF;
    if status.ctrl_z || count == 0 {
        flags |= WX_ATEOF;
    }
    if let Some(lf) = status.starts_with_lf {
        flags = (flags & !WX_READNL) | if lf { WX_READNL } else { 0 };
    }
    if flags == original.legacy.flags && original.legacy.ctrl_z == status.ctrl_z {
        return;
    }
    let mut guard = FDS.lock().unwrap();
    let Some(file) = guard.as_mut().and_then(|files| files.get_mut(&fd)) else {
        return;
    };
    // A blocking pipe read can finish after _dup2 or descriptor reuse.
    if file.info.legacy.generation != original.legacy.generation {
        return;
    }
    file.info.legacy.flags = flags;
    file.info.legacy.ctrl_z = status.ctrl_z;
    publish_descriptor(fd, file.info, false);
}

fn clear_descriptor_eof(fd: i32) {
    let mut guard = FDS.lock().unwrap();
    if let Some(file) = guard.as_mut().and_then(|files| files.get_mut(&fd)) {
        if file.info.legacy.flags & WX_ATEOF != 0 {
            file.info.legacy.flags &= !WX_ATEOF;
            file.info.legacy.ctrl_z = false;
            publish_descriptor(fd, file.info, false);
        }
    }
}

fn clear_u8_pending(fd: i32) {
    if let Some(file) = FDS.lock().unwrap().as_mut().and_then(|files| files.get_mut(&fd)) {
        file.pending = U8Pending::default();
    }
}

// Never hold FDS across a blocking read. Verify the generation on both
// sides of the operation so a late reader can neither steal nor publish
// bytes belonging to a replacement pipe, console or regular file.
fn exchange_u8_pending(fd: i32, original: FdInfo, pending: U8Pending) -> U8Pending {
    let mut guard = FDS.lock().unwrap();
    let Some(file) = guard.as_mut().and_then(|files| files.get_mut(&fd)) else {
        return U8Pending::default();
    };
    if file.info.legacy.generation != original.legacy.generation {
        return U8Pending::default();
    }
    std::mem::replace(&mut file.pending, pending)
}

fn take_u8_pending(fd: i32, info: FdInfo) -> U8Pending {
    exchange_u8_pending(fd, info, U8Pending::default())
}

fn store_u8_pending(fd: i32, info: FdInfo, pending: U8Pending) {
    if !pending.raw.is_empty() || pending.low_surrogate.is_some() {
        exchange_u8_pending(fd, info, pending);
    }
}

fn has_u8_pending(fd: i32) -> bool {
    FDS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&fd))
        .is_some_and(|file| !file.pending.raw.is_empty() || file.pending.low_surrogate.is_some())
}

fn pending_byte_count(fd: i32) -> i64 {
    FDS.lock().unwrap().as_ref().and_then(|files| files.get(&fd))
        .map_or(0, |file| file.pending.raw.len() as i64)
}
pub(crate) static FMODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(O_TEXT);
pub(crate) static COMMODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

fn default_fd_info(fd: i32) -> FdInfo {
    // Std fds: text mode (CRT default), untranslated if tty/pipe.
    let raw = unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &mut st) == 0 && (st.st_mode & libc::S_IFMT) != libc::S_IFREG
    };
    FdInfo {
        mode: TextMode::AnsiText,
        win_mode: O_TEXT,
        raw,
        legacy: LegacyFd::new(fd, 0),
        osf_handle: None,
    }
}

fn fd_info(fd: i32) -> FdInfo {
    fd_io(fd).0
}

fn fd_io(fd: i32) -> (FdInfo, Option<ConsoleRef>) {
    let mut g = FDS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(file) = m.get(&fd) {
        return (file.info, file.console.clone());
    }
    let i = default_fd_info(fd);
    if (0..=2).contains(&fd) && fd_valid(fd) {
        m.insert(fd, Descriptor::plain(i));
        publish_descriptor(fd, i, true);
    }
    (i, None)
}

fn set_fd_info(fd: i32, i: FdInfo) {
    set_descriptor(fd, i, None, None);
}

fn set_descriptor(
    fd: i32, info: FdInfo,
    share: Option<ShareLease>, console: Option<ConsoleRef>,
) {
    let mut guard = FDS.lock().unwrap();
    let previous = guard.get_or_insert_with(HashMap::new)
        .insert(fd, Descriptor { info, share, console, pending: U8Pending::default() });
    publish_descriptor(fd, info, true);
    drop(guard);
    if let Some(old) = previous {
        old.retire();
    }
}

fn fd_valid(fd: i32) -> bool {
    fd >= 0 && unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1
}

fn bad_fd() -> i32 {
    errno::set(EBADF);
    -1
}

fn win_io_error(error: u32) -> i32 {
    unsafe { errno::_set_doserrno(error) };
    errno::set(match error {
        2 | 3 => ENOENT,
        4 => errno::EMFILE,
        5 | 32 | 33 => EACCES,
        6 => EBADF,
        8 | 14 => errno::ENOMEM,
        87 => EINVAL,
        109 => EPIPE,
        _ => errno::EIO,
    });
    -1
}

/// Write all of `buf` using `write_fn`, retrying `EINTR` and looping on short writes.
/// Returns `Err(host_errno)` on error or zero-byte progress (`EIO`).
fn write_all_with<F>(mut buf: &[u8], mut write_fn: F) -> Result<(), i32>
where
    F: FnMut(&[u8]) -> Result<usize, i32>,
{
    while !buf.is_empty() {
        match write_fn(buf) {
            Ok(0) => return Err(libc::EIO),
            Ok(n) => buf = &buf[n..],
            Err(libc::EINTR) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Detect or emit BOM for Unicode text modes (`_O_WTEXT`, `fopen(..., "..., ccs=...")`).
/// Matches MSVC UCRT BOM precedence: an existing BOM overrides the requested encoding;
/// creating/truncating a new writable file with BOM enabled writes the UTF-16LE or UTF-8 BOM.
/// When `ansi_if_no_bom` is true (low-level `_open(..., _O_WTEXT)`), an existing file without a
/// BOM falls back to `TextMode::AnsiText`; for `fopen(..., "..., ccs=UNICODE")` it stays UTF-16LE.
/// Returns `Err(host_errno)` if writing the BOM fails (truncating any partial BOM back to 0).
unsafe fn apply_unicode_bom(
    fd: i32,
    oflag: i32,
    requested: TextMode,
    write_bom_on_new: bool,
    detect_bom: bool,
    ansi_if_no_bom: bool,
) -> Result<TextMode, i32> {
    let mut st: libc::stat = std::mem::zeroed();
    if libc::fstat(fd, &mut st) != 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Ok(requested);
    }
    let acc = oflag & 3;
    let can_write = acc == O_WRONLY || acc == O_RDWR;
    let can_read = acc == O_RDONLY || acc == O_RDWR;
    if st.st_size == 0 {
        if can_write && write_bom_on_new {
            let bom: &[u8] = match requested {
                TextMode::Utf16Le => &[0xFF, 0xFE],
                TextMode::Utf8 => &[0xEF, 0xBB, 0xBF],
                _ => &[],
            };
            if !bom.is_empty() {
                if let Err(e) = write_all_with(bom, |chunk| {
                    let n = libc::write(fd, chunk.as_ptr() as *const c_void, chunk.len());
                    if n < 0 {
                        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO))
                    } else {
                        Ok(n as usize)
                    }
                }) {
                    let _ = libc::ftruncate(fd, 0);
                    return Err(e);
                }
            }
            return Ok(requested);
        }
        return Ok(if !can_write && ansi_if_no_bom { TextMode::AnsiText } else { requested });
    }
    if detect_bom {
        let mut head = [0u8; 3];
        let n = loop {
            let r = libc::pread(fd, head.as_mut_ptr() as *mut c_void, 3, 0);
            if r < 0 {
                let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
                if e == libc::EINTR {
                    continue;
                }
                return Err(e);
            }
            break r;
        };
        let is_append = (oflag & O_APPEND) != 0;
        if n >= 2 && head[0] == 0xFF && head[1] == 0xFE {
            if !is_append || can_read {
                let _ = libc::lseek(fd, 2, libc::SEEK_SET);
            }
            return Ok(TextMode::Utf16Le);
        }
        if n >= 3 && head[0] == 0xEF && head[1] == 0xBB && head[2] == 0xBF {
            if !is_append || can_read {
                let _ = libc::lseek(fd, 3, libc::SEEK_SET);
            }
            return Ok(TextMode::Utf8);
        }
        if ansi_if_no_bom {
            return Ok(TextMode::AnsiText);
        }
    }
    Ok(requested)
}

pub fn open_host(win_path: &str, oflag: i32, pmode: i32) -> i32 {
    open_shared(win_path, oflag, SH_DENYNO, pmode)
}

// Wine 12.0-rc2 include/msvcrt/share.h and dlls/msvcrt/file.c,
// _wsopen_dispatch. The secure policy allows only concurrent readers.
const SH_DENYRW: i32 = 0x10;
const SH_DENYWR: i32 = 0x20;
const SH_DENYRD: i32 = 0x30;
pub(crate) const SH_DENYNO: i32 = 0x40;
pub(crate) const SH_SECURE: i32 = 0x80;

fn sharing(oflag: i32, sh: i32) -> Option<(u32, u32)> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;
    let mut access = match oflag & 3 {
        O_RDONLY => GENERIC_READ,
        O_WRONLY => GENERIC_WRITE,
        O_RDWR => GENERIC_READ | GENERIC_WRITE,
        _ => return None,
    };
    let mut share = match sh {
        SH_DENYRW => 0,
        SH_DENYWR => FILE_SHARE_READ,
        SH_DENYRD => FILE_SHARE_WRITE,
        SH_DENYNO => FILE_SHARE_READ | FILE_SHARE_WRITE,
        SH_SECURE if access == GENERIC_READ => FILE_SHARE_READ,
        SH_SECURE => 0,
        _ => return None,
    };
    if oflag & O_TEMPORARY != 0 {
        access |= DELETE;
        share |= FILE_SHARE_DELETE;
    }
    Some((access, share))
}

fn open_shared(win_path: &str, oflag: i32, sh: i32, pmode: i32) -> i32 {
    let wtext = (oflag & O_WTEXT) != 0;
    open_host_bom(win_path, oflag, pmode, wtext, wtext, wtext, sh)
}

fn open_host_bom(
    win_path: &str,
    oflag: i32,
    pmode: i32,
    write_bom: bool,
    detect_bom: bool,
    ansi_if_no_bom: bool,
    sh: i32,
) -> i32 {
    let Some(policy) = sharing(oflag, sh) else {
        errno::set(EINVAL);
        return -1;
    };
    // DOS device names take precedence over local directory entries.
    // Never apply creation, append or delete-on-close to a device.
    if let Some(device) = crate::path::device_name(win_path) {
        let mut flags = oflag & !(O_CREAT | O_EXCL | O_TRUNC | O_TEMPORARY | O_APPEND);
        if device == "NUL" {
            return open_host_path(std::path::Path::new("/dev/null"), win_path, flags, pmode, false, false, false, policy);
        }
        if flags & (O_BINARY | O_TEXT | O_WTEXT | O_U16TEXT | O_U8TEXT) == 0 {
            flags |= FMODE.load(std::sync::atomic::Ordering::Relaxed);
        }
        const OPEN_EXISTING: u32 = 3;
        let access = policy.0 & 0xc000_0000;
        let handle = match crate::kernel32::file::create_file(device, access, OPEN_EXISTING, 0) {
            Ok(handle) => handle,
            Err(error) => return win_io_error(error),
        };
        let fd = unsafe { _open_osfhandle(handle as isize, flags) };
        if fd < 0 {
            let _ = crate::handles::close(handle);
        }
        return fd;
    }
    let Some(host) = crate::path::to_host(win_path) else {
        errno::set(ENOENT);
        return -1;
    };
    open_host_path(&host, win_path, oflag, pmode, write_bom, detect_bom, ansi_if_no_bom, policy)
}

fn open_host_path(
    host: &std::path::Path,
    guest_name: &str,
    oflag: i32,
    pmode: i32,
    write_bom: bool,
    detect_bom: bool,
    ansi_if_no_bom: bool,
    (access, share): (u32, u32),
) -> i32 {
    let acc = oflag & 3;
    if acc == O_RDONLY && oflag & O_TRUNC != 0 {
        errno::set(EACCES);
        return -1;
    }
    let mutating = acc != O_RDONLY || (oflag & (O_APPEND | O_CREAT | O_TRUNC | O_TEMPORARY)) != 0;
    if mutating && crate::path::is_protected_host_write(host) {
        errno::set(EACCES);
        return -1;
    }
    if (oflag & O_TEMPORARY) != 0 && crate::path::is_protected_host_remove_or_rename(host) {
        errno::set(EACCES);
        return -1;
    }
    let mut f = match acc {
        O_WRONLY => libc::O_WRONLY,
        O_RDWR => libc::O_RDWR,
        _ => libc::O_RDONLY,
    };
    if oflag & O_APPEND != 0 {
        f |= libc::O_APPEND;
    }
    if oflag & O_CREAT != 0 {
        f |= libc::O_CREAT;
    }
    // O_TRUNC would destroy existing data before a sharing violation
    // could be detected. Truncate only after reserving the opened inode.
    if oflag & O_EXCL != 0 {
        f |= libc::O_EXCL;
    }
    // If BOM detection is requested on a write-only append/existing file, open RDWR internally
    // so `pread` can inspect the BOM at offset 0.
    let mut upgraded_rdwr = false;
    if detect_bom && acc == O_WRONLY && (oflag & O_TRUNC) == 0 {
        f = (f & !libc::O_ACCMODE) | libc::O_RDWR;
        upgraded_rdwr = true;
    }
    f |= libc::O_CLOEXEC;
    let pmode = pmode & !CRT_UMASK.load(std::sync::atomic::Ordering::Acquire);
    let mode = if pmode & 0x80 != 0 { 0o644 } else { 0o444 }; // _S_IWRITE
    let c = std::ffi::CString::new(host.as_os_str().as_encoded_bytes()).unwrap();
    let mut fd = unsafe { libc::open(c.as_ptr(), f, mode as libc::c_uint) };
    let mut bom_readable = true;
    if fd < 0 && upgraded_rdwr {
        // Microsoft Learn `fopen(..., "a, ccs=...")`: if read/write open fails (e.g. a
        // write-only file denying read access), retry with write-only access and keep the
        // requested Unicode encoding without BOM inspection.
        let wronly_f = (f & !libc::O_ACCMODE) | libc::O_WRONLY;
        fd = unsafe { libc::open(c.as_ptr(), wronly_f, mode as libc::c_uint) };
        bom_readable = false;
    }
    if fd < 0 {
        errno::set_from_host();
        return -1;
    }
    let (lease, temporary) = unsafe {
        use std::os::fd::BorrowedFd;
        let mut st: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut st) < 0 {
            errno::set_from_host();
            libc::close(fd);
            return -1;
        }
        if st.st_mode & libc::S_IFMT == libc::S_IFREG {
            if mutating && crate::path::is_protected_fd(fd) {
                libc::close(fd);
                errno::set(EACCES);
                return -1;
            }
            let borrowed = BorrowedFd::borrow_raw(fd);
            let lease = match crate::kernel32::file::reserve_file_share(borrowed, access, share) {
                Ok(lease) => lease,
                Err(error) => {
                    libc::close(fd);
                    return win_io_error(error);
                }
            };
            // Validate and pin the temporary file before a destructive
            // truncate. Arm deletion only after every open step succeeds.
            let prepared = if oflag & O_TEMPORARY != 0 {
                match lease.prepare_delete_on_close(borrowed, host, guest_name) {
                    Ok(file) => Some(file),
                    Err(error) => {
                        libc::close(fd);
                        return win_io_error(error);
                    }
                }
            } else {
                None
            };
            if oflag & O_TRUNC != 0 && libc::ftruncate(fd, 0) < 0 {
                errno::set_from_host();
                libc::close(fd);
                return -1;
            }
            (Some(lease), prepared)
        } else if oflag & O_TEMPORARY != 0 {
            libc::close(fd);
            errno::set(EACCES);
            return -1;
        } else {
            (None, None)
        }
    };
    let (req_mode, win_mode) = if (oflag & O_BINARY) != 0 {
        (TextMode::Binary, O_BINARY)
    } else if (oflag & O_U8TEXT) != 0 {
        (TextMode::Utf8, O_U8TEXT)
    } else if (oflag & O_U16TEXT) != 0 {
        (TextMode::Utf16Le, O_U16TEXT)
    } else if (oflag & O_WTEXT) != 0 {
        (TextMode::Utf16Le, O_WTEXT)
    } else if (oflag & O_TEXT) != 0 {
        (TextMode::AnsiText, O_TEXT)
    } else {
        let fm = FMODE.load(std::sync::atomic::Ordering::Relaxed);
        if (fm & O_BINARY) != 0 {
            (TextMode::Binary, O_BINARY)
        } else if (fm & O_WTEXT) != 0 {
            (TextMode::Utf16Le, O_WTEXT)
        } else {
            (TextMode::AnsiText, O_TEXT)
        }
    };
    let final_mode = if req_mode.is_unicode() {
        match unsafe {
            apply_unicode_bom(
                fd,
                oflag,
                req_mode,
                write_bom,
                detect_bom && bom_readable,
                ansi_if_no_bom,
            )
        } {
            Ok(m) => m,
            Err(e) => {
                unsafe { libc::close(fd) };
                errno::set(errno::from_host(e));
                return -1;
            }
        }
    } else {
        req_mode
    };
    let final_win_mode = match (win_mode, final_mode) {
        (O_WTEXT, TextMode::AnsiText) => O_TEXT,
        (O_WTEXT, TextMode::Utf8) => O_U8TEXT,
        (O_WTEXT, TextMode::Utf16Le) => O_WTEXT,
        (O_U8TEXT, TextMode::Utf16Le) => O_U16TEXT,
        (O_U16TEXT, TextMode::Utf8) => O_U8TEXT,
        (w, _) => w,
    };
    if let (Some(lease), Some(file)) = (&lease, temporary) {
        if let Err(error) = lease.arm_delete_on_close(file) {
            unsafe { libc::close(fd) };
            return win_io_error(error);
        }
    }
    set_descriptor(
        fd,
        FdInfo {
            mode: final_mode,
            win_mode: final_win_mode,
            raw: false,
            legacy: LegacyFd::new(fd, oflag),
            osf_handle: None,
        },
        lease,
        None,
    );
    fd
}

pub unsafe extern "win64" fn _open(path: *const u8, oflag: i32, pmode: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    open_host(&from_ansi(path), oflag, pmode)
}
pub unsafe extern "win64" fn _wopen(path: *const u16, oflag: i32, pmode: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    open_host(&from_wide(path), oflag, pmode)
}
pub unsafe extern "win64" fn _creat(path: *const u8, pmode: i32) -> i32 {
    _open(path, O_CREAT | O_TRUNC | O_RDWR, pmode)
}

pub unsafe extern "win64" fn _wcreat(path: *const u16, pmode: i32) -> i32 {
    _wopen(path, O_CREAT | O_TRUNC | O_RDWR, pmode)
}

// Wine 12.0-rc2 dlls/msvcrt/file.c. The creation mask belongs to the guest
// CRT. Changing the host process umask would also affect unrelated host I/O.
static CRT_UMASK: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub unsafe extern "win64" fn _umask(mask: i32) -> i32 {
    CRT_UMASK.swap(mask, std::sync::atomic::Ordering::AcqRel)
}

// Microsoft Learn, _umask_s. Only the CRT _S_IREAD and _S_IWRITE
// permission bits are accepted. Failed calls must leave both values intact.
pub unsafe extern "win64" fn _umask_s(mask: i32, old: *mut i32) -> i32 {
    if old.is_null() || mask & !(0x100 | 0x80) != 0 {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("_umask_s: invalid mode or output");
        return EINVAL;
    }
    old.write_unaligned(_umask(mask));
    0
}

pub(super) enum DescriptorStat {
    Character,
    Pipe(u32),
    Disk(libc::stat),
}

/// Snapshot one CRT descriptor without duplicating it. Releasing FDS before
/// parameter validation callbacks lets a handler close or open descriptors.
/// A mapped Win32 console can have a host pipe behind it.
pub(super) fn descriptor_stat(fd: i32) -> Result<DescriptorStat, i32> {
    let files = crate::thread::defer_lock(&FDS);
    let entry = files.as_ref().and_then(|files| files.get(&fd));
    if entry.is_none() && !(0..=2).contains(&fd) {
        return Err(EBADF);
    }
    let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(errno::from_host(crate::types::last_errno()));
    }
    if entry.is_some_and(|f| f.console.is_some() || f.info.legacy.flags & WX_TTY != 0) {
        return Ok(DescriptorStat::Character);
    }
    match st.st_mode & libc::S_IFMT {
        libc::S_IFREG | libc::S_IFDIR => Ok(DescriptorStat::Disk(st)),
        libc::S_IFIFO | libc::S_IFSOCK => {
            let mut count = 0i32;
            // PeekNamedPipe reports the unread byte count on a reader.
            // A write-only endpoint can still be statted, with size zero.
            let reading = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if reading < 0 || (reading & libc::O_ACCMODE) == libc::O_WRONLY
                || unsafe { libc::ioctl(fd, libc::FIONREAD, &mut count) } != 0
            {
                count = 0;
            }
            Ok(DescriptorStat::Pipe(count.max(0) as u32))
        }
        _ => Ok(DescriptorStat::Character),
    }
}

// Take a stable reference under the CRT descriptor lock. A concurrent _close
// can retire the guest descriptor without redirecting a delayed write or lock
// attempt to the next file to receive the same host descriptor number.
unsafe fn retain_crt_descriptor(fd: i32) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let files = FDS.lock().unwrap();
    if !files.as_ref().is_some_and(|files| files.contains_key(&fd)) {
        errno::set(EBADF);
        return None;
    }
    let held = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0);
    if held < 0 {
        errno::set_from_host();
        return None;
    }
    Some(std::os::fd::OwnedFd::from_raw_fd(held))
}

unsafe fn futime<T: Copy + Into<i64>>(fd: i32, times: *const T) -> i32 {
    use std::os::fd::AsRawFd;
    let Some(held) = retain_crt_descriptor(fd) else {
        return -1;
    };
    let fd = held.as_raw_fd();
    if crate::path::is_protected_fd(fd)
        || libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE == libc::O_RDONLY
    {
        errno::set(EACCES);
        return -1;
    }
    let secs = if times.is_null() {
        [super::time::_time64(std::ptr::null_mut()); 2]
    } else {
        [
            times.read_unaligned().into(),
            times.add(1).read_unaligned().into(),
        ]
    };
    let values = secs.map(|tv_sec| libc::timespec { tv_sec, tv_nsec: 0 });
    if libc::futimens(fd, values.as_ptr()) == 0 {
        return 0;
    }
    errno::set_from_host();
    -1
}

unsafe fn utime<T: Copy + Into<i64>>(fd: i32, times: *const T) -> i32 {
    if fd < 0 {
        return -1;
    }
    let status = futime(fd, times);
    let saved = errno::get();
    _close(fd);
    errno::set(saved);
    status
}

pub unsafe extern "win64" fn _futime32(fd: i32, times: *const i32) -> i32 {
    futime(fd, times)
}
pub unsafe extern "win64" fn _futime64(fd: i32, times: *const i64) -> i32 {
    futime(fd, times)
}
pub unsafe extern "win64" fn _utime32(path: *const u8, times: *const i32) -> i32 {
    utime(_open(path, O_WRONLY | O_BINARY, 0), times)
}
pub unsafe extern "win64" fn _utime64(path: *const u8, times: *const i64) -> i32 {
    utime(_open(path, O_WRONLY | O_BINARY, 0), times)
}
pub unsafe extern "win64" fn _wutime32(path: *const u16, times: *const i32) -> i32 {
    utime(_wopen(path, O_WRONLY | O_BINARY, 0), times)
}
pub unsafe extern "win64" fn _wutime64(path: *const u16, times: *const i64) -> i32 {
    utime(_wopen(path, O_WRONLY | O_BINARY, 0), times)
}

// Darwin open-file-description locks conflict between separately opened
// descriptors even within this process. A dup shares the original lock owner.
pub unsafe extern "win64" fn _locking(fd: i32, mode: i32, bytes: i32) -> i32 {
    use std::os::fd::AsRawFd;
    let Some(held) = retain_crt_descriptor(fd) else {
        return -1;
    };
    let fd = held.as_raw_fd();
    // A zero POSIX length would lock the rest of the file.
    if !(0..=4).contains(&mode) || bytes <= 0 {
        errno::set(EINVAL);
        return -1;
    }
    let pos = libc::lseek(fd, 0, libc::SEEK_CUR);
    if pos < 0 {
        errno::set(EINVAL);
        return -1;
    }
    let request = libc::flock {
        l_start: pos,
        l_len: i64::from(bytes),
        l_pid: 0,
        l_type: if mode == 0 {
            libc::F_UNLCK
        } else {
            libc::F_WRLCK
        } as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
    };
    let attempts = if matches!(mode, 1 | 3) { 10 } else { 1 };
    for attempt in 0..attempts {
        if libc::fcntl(fd, libc::F_OFD_SETLK, &request) == 0 {
            return 0;
        }
        let err = *libc::__error();
        if err != libc::EAGAIN && err != libc::EACCES {
            errno::set(errno::from_host(err));
            return -1;
        }
        if attempt + 1 < attempts {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    errno::set(if attempts == 1 {
        EACCES
    } else {
        errno::EDEADLK
    });
    -1
}

pub unsafe extern "win64" fn _sopen(path: *const u8, oflag: i32, sh: i32, pmode: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    open_shared(&from_ansi(path), oflag, sh, pmode)
}
pub unsafe extern "win64" fn _wsopen(path: *const u16, oflag: i32, sh: i32, pmode: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    open_shared(&from_wide(path), oflag, sh, pmode)
}
pub unsafe extern "win64" fn _sopen_s(pfh: *mut i32, path: *const u8, oflag: i32, sh: i32, pmode: i32) -> i32 {
    sopen_s_impl(pfh, path, oflag, sh, pmode, super::runtime::invalid_parameter)
}
pub unsafe extern "win64" fn _wsopen_s(pfh: *mut i32, path: *const u16, oflag: i32, sh: i32, pmode: i32) -> i32 {
    wsopen_s_impl(pfh, path, oflag, sh, pmode, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn sopen_s_impl(
    pfh: *mut i32, path: *const u8, oflag: i32, sh: i32, pmode: i32, invalid: fn(&str),
) -> i32 {
    sopen_result(pfh, !path.is_null(), oflag, sh, pmode, 1, invalid, || _sopen(path, oflag, sh, pmode))
}

pub(crate) unsafe fn wsopen_s_impl(
    pfh: *mut i32, path: *const u16, oflag: i32, sh: i32, pmode: i32, invalid: fn(&str),
) -> i32 {
    sopen_result(pfh, !path.is_null(), oflag, sh, pmode, 1, invalid, || _wsopen(path, oflag, sh, pmode))
}

unsafe fn sopen_result(
    pfh: *mut i32,
    valid_path: bool,
    oflag: i32,
    sh: i32,
    pmode: i32,
    secure: i32,
    invalid: fn(&str),
    open: impl FnOnce() -> i32,
) -> i32 {
    if !pfh.is_null() {
        pfh.write_unaligned(-1);
    }
    if pfh.is_null() || !valid_path || (secure != 0
        && (sharing(oflag, sh).is_none() || (oflag & O_CREAT != 0 && pmode & !0x180 != 0)))
    {
        errno::set(EINVAL);
        invalid("_sopen_dispatch: invalid descriptor, path, mode or sharing");
        return EINVAL;
    }
    let fd = open();
    pfh.write_unaligned(fd);
    if fd < 0 { errno::get() } else { 0 }
}

pub unsafe extern "win64" fn _wsopen_dispatch(
    path: *const u16, oflag: i32, sh: i32, pmode: i32, pfh: *mut i32, secure: i32,
) -> i32 {
    sopen_result(pfh, !path.is_null(), oflag, sh, pmode, secure, super::runtime::invalid_parameter,
        || _wsopen(path, oflag, sh, pmode))
}
pub unsafe extern "win64" fn _sopen_dispatch(
    path: *const u8, oflag: i32, sh: i32, pmode: i32, pfh: *mut i32, secure: i32,
) -> i32 {
    sopen_result(pfh, !path.is_null(), oflag, sh, pmode, secure, super::runtime::invalid_parameter,
        || _sopen(path, oflag, sh, pmode))
}

pub unsafe extern "win64" fn _close(fd: i32) -> i32 {
    let (previous, error) = {
        let mut guard = FDS.lock().unwrap();
        if !fd_valid(fd) {
            return bad_fd();
        }
        let previous = guard.get_or_insert_with(HashMap::new).remove(&fd);
        unpublish_descriptor(fd);
        let error = if libc::close(fd) < 0 { Some(crate::types::last_errno()) } else { None };
        (previous, error)
    };
    if let Some(old) = previous {
        old.retire();
    }
    if let Some(error) = error {
        errno::set(errno::from_host(error));
        -1
    } else {
        0
    }
}

/// Associate a CRT file descriptor with an existing Win32 file/pipe HANDLE,
/// transferring ownership of `osfhandle` to the returned CRT fd.
///
/// Allocates an independent POSIX fd (`F_DUPFD_CLOEXEC`) sharing the same kernel open
/// file description (offset, flags, pipe buffer) as `osfhandle`'s `FileObj`. Keeping the
/// CRT fd distinct from `FileObj`'s internal fd guarantees that `_close(fd)` and
/// `_dup2(src, fd)` retire `osfhandle` cleanly without ever double-closing or late-closing
/// a reused descriptor, even when duplicate Win32 handles share the same `Arc<FileObj>`.
pub unsafe extern "win64" fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32 {
    use crate::kernel32::file::{file_fd_and_kind, FileKind};
    use crate::types::{HANDLE, INVALID_HANDLE_VALUE};
    let h = osfhandle as HANDLE;
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        errno::set(EBADF);
        return -1;
    }
    let Some((raw_fd, kind)) = file_fd_and_kind(h) else {
        errno::set(EBADF);
        return -1;
    };
    if !fd_valid(raw_fd) {
        errno::set(EBADF);
        return -1;
    }
    let crt_fd = libc::fcntl(raw_fd, libc::F_DUPFD_CLOEXEC, 0);
    if crt_fd < 0 {
        errno::set_from_host();
        return -1;
    }
    if kind == FileKind::Disk && (flags & O_APPEND) != 0 {
        let cur = libc::fcntl(crt_fd, libc::F_GETFL);
        if cur >= 0 {
            let _ = libc::fcntl(crt_fd, libc::F_SETFL, cur | libc::O_APPEND);
        }
    }
    let (mode, win_mode) = if (flags & O_BINARY) != 0 {
        (TextMode::Binary, O_BINARY)
    } else if (flags & O_U8TEXT) != 0 {
        (TextMode::Utf8, O_U8TEXT)
    } else if (flags & O_U16TEXT) != 0 {
        (TextMode::Utf16Le, O_U16TEXT)
    } else if (flags & O_WTEXT) != 0 {
        (TextMode::Utf16Le, O_WTEXT)
    } else if (flags & O_TEXT) != 0 {
        (TextMode::AnsiText, O_TEXT)
    } else {
        (TextMode::Binary, O_BINARY)
    };
    let raw = !matches!(kind, FileKind::Disk | FileKind::Pipe | FileKind::Console);
    let mut legacy = LegacyFd::new(crt_fd, flags);
    // A guest console object can be backed by a redirected host pipe.
    if matches!(kind, FileKind::Console | FileKind::Null) {
        legacy.flags = (legacy.flags & !WX_PIPE) | WX_TTY;
    }
    set_descriptor(
        crt_fd,
        FdInfo {
            mode,
            win_mode,
            raw,
            legacy,
            osf_handle: Some(osfhandle as usize),
        },
        crate::kernel32::file::file_share_lease(h),
        (kind == FileKind::Console).then(ConsoleRef::default),
    );
    crt_fd
}

/// Return the Win32 HANDLE backing a CRT file descriptor without transferring ownership.
///
/// Lazily exported handles own an independent close-on-exec POSIX duplicate (`F_DUPFD_CLOEXEC`)
/// of `fd` sharing the same kernel open file description so `DuplicateHandle` siblings stay
/// valid after `_close(fd)` or `_dup2(other, fd)`.
pub unsafe extern "win64" fn _get_osfhandle(fd: i32) -> isize {
    use std::os::fd::{FromRawFd, OwnedFd};
    use crate::kernel32::file::{classify_host_fd, wrap_owned_fd_with_share, FileKind};
    let mut g = FDS.lock().unwrap();
    if !fd_valid(fd) {
        errno::set(EBADF);
        return -1;
    }
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(h) = m.get(&fd).and_then(|file| file.info.osf_handle) {
        if crate::handles::get(h as crate::types::HANDLE).is_some() {
            return h as isize;
        }
        if m.get(&fd).is_some_and(|file| file.console.is_some()) {
            // Never turn a retired console object into a raw host endpoint.
            return bad_fd() as isize;
        }
    }
    let dup_fd = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3);
    if dup_fd < 0 {
        errno::set_from_host();
        return -1;
    }
    let owned_fd = OwnedFd::from_raw_fd(dup_fd);
    let kind = classify_host_fd(dup_fd);
    let share = m.get(&fd).and_then(|file| file.share.clone());
    let h = wrap_owned_fd_with_share(owned_fd, kind, format!("crt://fd/{fd}"), 0xC000_0000, share);
    if let Some(file) = m.get_mut(&fd) {
        file.info.osf_handle = Some(h as usize);
        publish_descriptor(fd, file.info, false);
    } else {
        let info = FdInfo {
            mode: TextMode::AnsiText,
            win_mode: O_TEXT,
            raw: kind != FileKind::Disk,
            legacy: LegacyFd::new(fd, 0),
            osf_handle: Some(h as usize),
        };
        m.insert(fd, Descriptor::plain(info));
        publish_descriptor(fd, info, true);
    }
    h as isize
}

/// Wait for a pipe fd to become ready for `events` (`POLLIN` or `POLLOUT`) when its shared
/// kernel open file description has `O_NONBLOCK` set (e.g. after an overlapped Win32 pipe
/// write on a handle sharing the same open file description). Scoped strictly to `FileKind::Pipe`
/// without toggling `O_NONBLOCK`. Restores `orig_errno` if `fd` is not a pipe.
unsafe fn wait_pipe_fd_ready(fd: i32, events: libc::c_short, orig_errno: i32) -> bool {
    use crate::kernel32::file::{classify_host_fd, FileKind};
    if classify_host_fd(fd) != FileKind::Pipe {
        *libc::__error() = orig_errno;
        return false;
    }
    loop {
        let mut pfd = libc::pollfd { fd, events, revents: 0 };
        let pr = libc::poll(&mut pfd, 1, -1);
        if pr >= 0 {
            return true;
        }
        if *libc::__error() == libc::EINTR {
            continue;
        }
        return false;
    }
}

unsafe fn raw_read_retry(fd: i32, buf: *mut u8, n: usize) -> isize {
    loop {
        let k = libc::read(fd, buf as *mut c_void, n);
        if k >= 0 {
            return k;
        }
        let e = *libc::__error();
        if e == libc::EINTR {
            continue;
        }
        if (e == libc::EAGAIN || e == libc::EWOULDBLOCK) && wait_pipe_fd_ready(fd, libc::POLLIN, e) {
            continue;
        }
        errno::set_from_host();
        return -1;
    }
}

unsafe fn raw_write_all(fd: i32, out: &[u8]) -> bool {
    let mut off = 0;
    while off < out.len() {
        let r = libc::write(fd, out[off..].as_ptr() as *const c_void, out.len() - off);
        if r < 0 {
            let e = *libc::__error();
            if e == libc::EINTR {
                continue;
            }
            if (e == libc::EAGAIN || e == libc::EWOULDBLOCK) && wait_pipe_fd_ready(fd, libc::POLLOUT, e) {
                continue;
            }
            errno::set_from_host();
            return false;
        }
        if r == 0 {
            errno::set(EPIPE);
            return false;
        }
        off += r as usize;
    }
    true
}

/// Raw read with CRLF->LF and Unicode (`_O_WTEXT`/`_O_U16TEXT`/`_O_U8TEXT`) translation.
pub unsafe fn read_fd(fd: i32, buf: *mut u8, n: usize) -> isize {
    read_fd_tracked(fd, buf, n, false).0
}

/// Like [`read_fd`], and when `track_pos` is true on a seekable translated descriptor,
/// also returns a `len + 1` table mapping each translated buffer index to the physical
/// file byte offset where its source character starts (with the final entry equal to the
/// physical offset after the last translated byte).
unsafe fn read_fd_tracked(fd: i32, buf: *mut u8, n: usize, track_pos: bool) -> (isize, Vec<i64>) {
    let (info, console) = fd_io(fd);
    if n % 2 != 0 && matches!(info.mode, TextMode::Utf16Le | TextMode::Utf8) {
        errno::set(EINVAL);
        return (-1, Vec::new());
    }
    let stage_len = if crate::kernel32::memory::needs_io_write_staging(buf as usize, n) {
        n.min(1024 * 1024)
    } else {
        0
    };
    if stage_len > 0 {
        let mut staging = vec![0u8; stage_len];
        let (r, pos) = read_fd_tracked_inner(fd, info, staging.as_mut_ptr(), stage_len, track_pos, console.is_some());
        if r > 0 {
            if let Err(e) = crate::kernel32::memory::write_guest_io_bytes(buf, &staging[..r as usize]) {
                *libc::__error() = e;
                errno::set_from_host();
                return (-1, Vec::new());
            }
        }
        return (r, pos);
    }
    read_fd_tracked_inner(fd, info, buf, n, track_pos, console.is_some())
}

fn console_error() -> isize {
    let error = crate::teb::last_error();
    win_io_error(error);
    if error == 5 {
        // A write through a read-only handle (or the inverse) is EBADF.
        errno::set(EBADF);
    }
    -1
}

unsafe fn read_fd_tracked_inner(
    fd: i32, mut info: FdInfo, buf: *mut u8, n: usize, track_pos: bool, console: bool,
) -> (isize, Vec<i64>) {
    if console {
        let Some(h) = info.osf_handle else { return (bad_fd() as isize, Vec::new()) };
        let handle = h as crate::types::HANDLE;
        // The console presents UTF-16 to every Unicode CRT mode, including
        // _O_U8TEXT. Reuse the normal CRLF and Ctrl-Z translation above it.
        let wide = info.mode.is_unicode();
        if wide {
            info.mode = TextMode::Utf16Le;
        }
        return read_fd_tracked_inner_with(fd, info, buf, n, false, |_, dst, len| {
            use crate::kernel32::file::{ReadConsoleA, ReadConsoleW};
            let width = if wide { 2 } else { 1 };
            if len % width != 0 || len / width > i32::MAX as usize {
                errno::set(EINVAL);
                return -1;
            }
            let mut read = 0;
            let count = (len / width) as u32;
            let ok = if wide {
                ReadConsoleW(handle, dst.cast(), count, &mut read, std::ptr::null_mut())
            } else {
                ReadConsoleA(handle, dst, count, &mut read, std::ptr::null_mut())
            };
            if ok == 0 { console_error() } else { (read as usize * width) as isize }
        });
    }
    read_fd_tracked_inner_with(fd, info, buf, n, track_pos, |f, b, l| unsafe { raw_read_retry(f, b, l) })
}

unsafe fn read_fd_tracked_inner_with(
    fd: i32,
    info: FdInfo,
    buf: *mut u8,
    n: usize,
    track_pos: bool,
    read_raw: impl FnMut(i32, *mut u8, usize) -> isize,
) -> (isize, Vec<i64>) {
    if n == 0 || info.legacy.ctrl_z {
        return (0, Vec::new());
    }
    let mut status = ReadStatus::default();
    let result = read_translated(fd, info, buf, n, track_pos, read_raw, &mut status);
    record_read_status(fd, info, status, result.0);
    result
}

// Wine 12.0-rc2 dlls/msvcrt/file.c, _read. Check Ctrl-Z before any
// lookahead for a trailing CR. A pipe may still have an open writer.
unsafe fn read_translated(
    fd: i32,
    info: FdInfo,
    buf: *mut u8,
    n: usize,
    track_pos: bool,
    mut read_raw: impl FnMut(i32, *mut u8, usize) -> isize,
    status: &mut ReadStatus,
) -> (isize, Vec<i64>) {
    match info.mode {
        TextMode::Binary => {
            let mut pend = take_u8_pending(fd, info);
            if pend.raw.is_empty() {
                return (read_raw(fd, buf, n), Vec::new());
            }
            let take = pend.raw.len().min(n);
            std::ptr::copy_nonoverlapping(pend.raw.as_ptr(), buf, take);
            pend.raw.drain(..take);
            store_u8_pending(fd, info, pend);
            (take as isize, Vec::new())
        }
        TextMode::AnsiText => {
            let mut pend = take_u8_pending(fd, info);
            if info.raw {
                if pend.raw.is_empty() {
                    return (read_raw(fd, buf, n), Vec::new());
                }
                let take = pend.raw.len().min(n);
                std::ptr::copy_nonoverlapping(pend.raw.as_ptr(), buf, take);
                pend.raw.drain(..take);
                store_u8_pending(fd, info, pend);
                return (take as isize, Vec::new());
            }
            let raw_fd_pos = if track_pos { libc::lseek(fd, 0, libc::SEEK_CUR) } else { -1 };
            let start_pos = if raw_fd_pos >= 0 { (raw_fd_pos - pend.raw.len() as i64).max(0) } else { -1 };
            let total = if !pend.raw.is_empty() {
                let take = pend.raw.len().min(n);
                std::ptr::copy_nonoverlapping(pend.raw.as_ptr(), buf, take);
                pend.raw.drain(..take);
                take
            } else {
                let r = read_raw(fd, buf, n);
                if r <= 0 {
                    store_u8_pending(fd, info, pend);
                    return (r, Vec::new());
                }
                r as usize
            };
            let mut src_pos = if start_pos >= 0 { Vec::with_capacity(total + 1) } else { Vec::new() };
            let mut extra_fd = 0usize;
            let s = std::slice::from_raw_parts_mut(buf, total);
            status.starts_with_lf = Some(s.first() == Some(&b'\n'));
            let mut w = 0;
            let mut i = 0;
            while i < s.len() {
                if s[i] == 0x1a {
                    status.ctrl_z = true;
                    break;
                }
                if s[i] == b'\r' {
                    if i + 1 < s.len() {
                        if s[i + 1] == b'\n' {
                            if start_pos >= 0 {
                                src_pos.push(start_pos + i as i64);
                            }
                            s[w] = b'\n';
                            w += 1;
                            i += 2;
                            continue;
                        }
                    } else if !pend.raw.is_empty() {
                        if pend.raw[0] == b'\n' {
                            pend.raw.remove(0);
                            if start_pos >= 0 {
                                src_pos.push(start_pos + i as i64);
                            }
                            s[w] = b'\n';
                            w += 1;
                            i += 1;
                            extra_fd = 1;
                            continue;
                        }
                    } else {
                        let mut nb = 0u8;
                        let k = read_raw(fd, &mut nb, 1);
                        if k == 1 {
                            if nb == b'\n' {
                                if start_pos >= 0 {
                                    src_pos.push(start_pos + i as i64);
                                }
                                s[w] = b'\n';
                                w += 1;
                                i += 1;
                                extra_fd = 1;
                                continue;
                            }
                            if libc::lseek(fd, -1, libc::SEEK_CUR) < 0 {
                                pend.raw.push(nb);
                            }
                        }
                    }
                }
                if start_pos >= 0 {
                    src_pos.push(start_pos + i as i64);
                }
                s[w] = s[i];
                w += 1;
                i += 1;
            }
            store_u8_pending(fd, info, pend);
            if start_pos >= 0 {
                src_pos.push(start_pos + (total + extra_fd) as i64);
            }
            (w as isize, src_pos)
        }
        TextMode::Utf16Le => {
            // MSVC UCRT requires even byte count for UTF-16 Unicode modes.
            if n % 2 != 0 {
                errno::set(EINVAL);
                return (-1, Vec::new());
            }
            if n == 0 {
                return (0, Vec::new());
            }
            let mut pend = take_u8_pending(fd, info);
            let raw_fd_pos = if track_pos && !info.raw { libc::lseek(fd, 0, libc::SEEK_CUR) } else { -1 };
            let start_pos = if raw_fd_pos >= 0 { (raw_fd_pos - pend.raw.len() as i64).max(0) } else { -1 };
            let mut total = 0usize;
            if !pend.raw.is_empty() {
                let take = pend.raw.len().min(n);
                std::ptr::copy_nonoverlapping(pend.raw.as_ptr(), buf, take);
                pend.raw.drain(..take);
                total = take;
            }
            if total == 0 || (total < n && total % 2 == 1) {
                let r = read_raw(fd, buf.add(total), n - total);
                if r < 0 {
                    let saved_err = errno::get();
                    if total > 0 {
                        let mut restored = Vec::with_capacity(total + pend.raw.len());
                        restored.extend_from_slice(std::slice::from_raw_parts(buf, total));
                        restored.extend_from_slice(&pend.raw);
                        pend.raw = restored;
                    }
                    store_u8_pending(fd, info, pend);
                    errno::set(saved_err);
                    return (-1, Vec::new());
                }
                total += r as usize;
            }
            if total == 0 {
                store_u8_pending(fd, info, pend);
                return (0, Vec::new());
            }
            // If an odd byte arrived, read 1 more byte to complete the UTF-16LE code unit;
            // on error with no complete code units yet, preserve the partial byte and propagate -1
            // so callers see an error rather than false EOF.
            // Do not wait for a trailing byte once a complete Ctrl-Z has
            // ended a text read. A pipe writer may still be open.
            let marker_before_stray = total % 2 == 1 && !info.raw
                && std::slice::from_raw_parts(buf, total).chunks_exact(2).any(|pair| pair == [0x1a, 0]);
            if total % 2 == 1 && !marker_before_stray {
                let mut extra = 0u8;
                let k = if total < n { read_raw(fd, &mut extra, 1) } else { 0 };
                if k == 1 {
                    *buf.add(total) = extra;
                    total += 1;
                } else {
                    let saved_err = errno::get();
                    let stray = *buf.add(total - 1);
                    pend.raw.insert(0, stray);
                    total -= 1;
                    if k < 0 && total == 0 {
                        store_u8_pending(fd, info, pend);
                        errno::set(saved_err);
                        return (-1, Vec::new());
                    }
                    if k < 0 {
                        errno::set(saved_err);
                    }
                }
            }
            if info.raw {
                store_u8_pending(fd, info, pend);
                return (total as isize, Vec::new());
            }
            let units = total / 2;
            if units != 0 {
                status.starts_with_lf = Some(*buf == b'\n' && *buf.add(1) == 0);
            }
            let mut src_pos = if start_pos >= 0 { Vec::with_capacity(total + 1) } else { Vec::new() };
            let mut extra_fd = 0usize;
            let mut w = 0usize;
            let mut i = 0usize;
            while i < units {
                let unit_phys = start_pos + (i * 2) as i64;
                let u = u16::from_le_bytes([*buf.add(i * 2), *buf.add(i * 2 + 1)]);
                if u == 0x001a {
                    status.ctrl_z = true;
                    break;
                }
                if u == 0x000D {
                    if i + 1 < units {
                        let next_u = u16::from_le_bytes([*buf.add((i + 1) * 2), *buf.add((i + 1) * 2 + 1)]);
                        if next_u == 0x000A {
                            let lf = 0x000Au16.to_le_bytes();
                            *buf.add(w * 2) = lf[0];
                            *buf.add(w * 2 + 1) = lf[1];
                            if start_pos >= 0 {
                                src_pos.push(unit_phys);
                                src_pos.push(unit_phys);
                            }
                            w += 1;
                            i += 2;
                            continue;
                        }
                    } else if pend.raw.len() >= 2 {
                        if u16::from_le_bytes([pend.raw[0], pend.raw[1]]) == 0x000A {
                            pend.raw.drain(..2);
                            let lf = 0x000Au16.to_le_bytes();
                            *buf.add(w * 2) = lf[0];
                            *buf.add(w * 2 + 1) = lf[1];
                            if start_pos >= 0 {
                                src_pos.push(unit_phys);
                                src_pos.push(unit_phys);
                            }
                            w += 1;
                            i += 1;
                            extra_fd += 2;
                            continue;
                        }
                    } else {
                        let mut peek = [0u8; 2];
                        let pre = pend.raw.len();
                        if pre == 1 {
                            peek[0] = pend.raw[0];
                        }
                        let mut have = pre;
                        let mut pk_total = 0usize;
                        while have < 2 {
                            let pk = read_raw(fd, peek.as_mut_ptr().add(have), 2 - have);
                            if pk <= 0 {
                                break;
                            }
                            have += pk as usize;
                            pk_total += pk as usize;
                        }
                        if have == 2 && u16::from_le_bytes(peek) == 0x000A {
                            pend.raw.clear();
                            let lf = 0x000Au16.to_le_bytes();
                            *buf.add(w * 2) = lf[0];
                            *buf.add(w * 2 + 1) = lf[1];
                            if start_pos >= 0 {
                                src_pos.push(unit_phys);
                                src_pos.push(unit_phys);
                            }
                            w += 1;
                            i += 1;
                            extra_fd += 2;
                            continue;
                        }
                        // Non-LF lookahead (or partial 1-byte read): rewind seekable fd, or retain
                        // in per-fd pending input when seeking is unavailable (e.g. pipes/FIFOs).
                        if pk_total > 0 {
                            let from_fd = &peek[pre..have];
                            if pre > 0 || libc::lseek(fd, -(pk_total as i64), libc::SEEK_CUR) < 0 {
                                pend.raw.extend_from_slice(from_fd);
                            }
                        }
                    }
                }
                let bytes = u.to_le_bytes();
                *buf.add(w * 2) = bytes[0];
                *buf.add(w * 2 + 1) = bytes[1];
                if start_pos >= 0 {
                    src_pos.push(unit_phys);
                    src_pos.push(unit_phys);
                }
                w += 1;
                i += 1;
            }
            store_u8_pending(fd, info, pend);
            if start_pos >= 0 {
                src_pos.push(start_pos + (total + extra_fd) as i64);
            }
            ((w * 2) as isize, src_pos)
        }
        TextMode::Utf8 => {
            if n % 2 != 0 {
                errno::set(EINVAL);
                return (-1, Vec::new());
            }
            if n == 0 {
                return (0, Vec::new());
            }
            let max_u16 = n / 2;
            let mut pend = take_u8_pending(fd, info);
            let raw_fd_pos = if track_pos { libc::lseek(fd, 0, libc::SEEK_CUR) } else { -1 };
            let start_pos = if raw_fd_pos >= 0 { (raw_fd_pos - pend.raw.len() as i64).max(0) } else { -1 };
            let mut src_pos = if start_pos >= 0 { Vec::with_capacity(n + 1) } else { Vec::new() };
            let mut extra_fd = 0usize;
            let mut out_u16: Vec<u16> = Vec::with_capacity(max_u16);
            if let Some(lo) = pend.low_surrogate.take() {
                out_u16.push(lo);
                if start_pos >= 0 {
                    src_pos.push(start_pos);
                    src_pos.push(start_pos);
                }
            }
            let mut raw_buf = std::mem::take(&mut pend.raw);
            if out_u16.len() < max_u16 && raw_buf.is_empty() {
                let mut tmp = vec![0u8; max_u16.max(4)];
                let r = read_raw(fd, tmp.as_mut_ptr(), tmp.len());
                if r < 0 {
                    store_u8_pending(fd, info, U8Pending { raw: raw_buf, low_surrogate: None });
                    return if out_u16.is_empty() {
                        (-1, Vec::new())
                    } else {
                        for (idx, u) in out_u16.iter().enumerate() {
                            let bytes = u.to_le_bytes();
                            *buf.add(idx * 2) = bytes[0];
                            *buf.add(idx * 2 + 1) = bytes[1];
                        }
                        if start_pos >= 0 {
                            src_pos.push(start_pos);
                        }
                        ((out_u16.len() * 2) as isize, src_pos)
                    };
                }
                raw_buf.extend_from_slice(&tmp[..r as usize]);
            }
            let mut consumed = 0usize;
            if !info.raw && out_u16.is_empty() {
                status.starts_with_lf = raw_buf.first().map(|&b| b == b'\n');
            }
            while consumed < raw_buf.len() && out_u16.len() < max_u16 {
                let char_phys = start_pos + (consumed + extra_fd) as i64;
                let rem = &raw_buf[consumed..];
                if !info.raw && rem[0] == 0x1a {
                    status.ctrl_z = true;
                    consumed = raw_buf.len();
                    break;
                }
                if !info.raw && rem[0] == b'\r' {
                    if rem.len() >= 2 {
                        if rem[1] == b'\n' {
                            out_u16.push(b'\n' as u16);
                            if start_pos >= 0 {
                                src_pos.push(char_phys);
                                src_pos.push(char_phys);
                            }
                            consumed += 2;
                            continue;
                        }
                    } else {
                        let mut nb = 0u8;
                        let pk = read_raw(fd, &mut nb, 1);
                        if pk == 1 {
                            if nb == b'\n' {
                                out_u16.push(b'\n' as u16);
                                if start_pos >= 0 {
                                    src_pos.push(char_phys);
                                    src_pos.push(char_phys);
                                }
                                consumed += 1;
                                extra_fd += 1;
                                continue;
                            }
                            raw_buf.push(nb);
                            out_u16.push(b'\r' as u16);
                            if start_pos >= 0 {
                                src_pos.push(char_phys);
                                src_pos.push(char_phys);
                            }
                            consumed += 1;
                            continue;
                        }
                    }
                }
                let (ch, step) = if rem[0] < 0x80 {
                    (rem[0] as char, 1)
                } else {
                    // Validate at most 4 bytes per iteration (O(1) per character) so decoding
                    // stays linear on large `_read`/`fread` buffers.
                    let win = &rem[..rem.len().min(4)];
                    match std::str::from_utf8(win) {
                        Ok(s) => {
                            let c = s.chars().next().unwrap();
                            (c, c.len_utf8())
                        }
                        Err(e) if e.valid_up_to() > 0 => {
                            let s = std::str::from_utf8(&win[..e.valid_up_to()]).unwrap();
                            let c = s.chars().next().unwrap();
                            (c, c.len_utf8())
                        }
                        Err(e) => match e.error_len() {
                            Some(bad_len) => ('\u{FFFD}', bad_len),
                            None => {
                                if out_u16.is_empty() {
                                    // Incomplete UTF-8 sequence at end of buffer: fetch up to
                                    // 4 - rem.len() more bytes so a valid sequence spanning reads
                                    // decodes cleanly.
                                    let want = 4usize.saturating_sub(rem.len()).max(1);
                                    let mut more = [0u8; 4];
                                    let k = read_raw(fd, more.as_mut_ptr(), want);
                                    if k > 0 {
                                        raw_buf.extend_from_slice(&more[..k as usize]);
                                        continue;
                                    }
                                    if k < 0 {
                                        // Propagate read error (preserving the unread incomplete
                                        // UTF-8 prefix so retries can complete it cleanly).
                                        let saved_err = errno::get();
                                        let left = raw_buf.len() - consumed;
                                        if pend.low_surrogate.is_some()
                                            || libc::lseek(fd, -(left as i64), libc::SEEK_CUR) < 0
                                        {
                                            pend.raw = raw_buf[consumed..].to_vec();
                                        }
                                        store_u8_pending(fd, info, pend);
                                        errno::set(saved_err);
                                        return (-1, Vec::new());
                                    }
                                    // True EOF mid-sequence: emit replacement char and consume truncated bytes.
                                    out_u16.push(0xFFFD);
                                    if start_pos >= 0 {
                                        src_pos.push(char_phys);
                                        src_pos.push(char_phys);
                                    }
                                    consumed = raw_buf.len();
                                }
                                break;
                            }
                        },
                    }
                };
                let mut tmp = [0u16; 2];
                let enc = ch.encode_utf16(&mut tmp);
                if out_u16.len() + enc.len() > max_u16 {
                    // Only happens when a surrogate pair (2 units) lands on the last 1-unit slot.
                    // Emit the high surrogate now and retain the low surrogate for the next read
                    // so small (2-byte) or unbuffered reads never stall with 0 bytes (false EOF).
                    out_u16.push(enc[0]);
                    if start_pos >= 0 {
                        src_pos.push(char_phys);
                        src_pos.push(char_phys);
                    }
                    pend.low_surrogate = Some(enc[1]);
                    consumed += step;
                    break;
                }
                out_u16.extend_from_slice(enc);
                if start_pos >= 0 {
                    for _ in 0..(enc.len() * 2) {
                        src_pos.push(char_phys);
                    }
                }
                consumed += step;
            }
            if consumed < raw_buf.len() {
                let left = raw_buf.len() - consumed;
                // Rewind seekable regular files so `_tell`/`ftell` stay accurate; on pipes/ttys
                // where `lseek` fails with ESPIPE, retain the unread bytes in per-fd state.
                if pend.low_surrogate.is_some() || libc::lseek(fd, -(left as i64), libc::SEEK_CUR) < 0 {
                    pend.raw = raw_buf[consumed..].to_vec();
                }
            }
            store_u8_pending(fd, info, pend);
            for (idx, u) in out_u16.iter().enumerate() {
                let bytes = u.to_le_bytes();
                *buf.add(idx * 2) = bytes[0];
                *buf.add(idx * 2 + 1) = bytes[1];
            }
            if start_pos >= 0 {
                src_pos.push(start_pos + (consumed + extra_fd) as i64);
            }
            ((out_u16.len() * 2) as isize, src_pos)
        }
    }
}

// Wine dlls/msvcrt/file.c, _write. Text output uses the CRT code page,
// converts LF to CRLF and writes Unicode to the selected screen buffer.
// Binary output instead presents the original bytes to the console.
impl ConsoleOutput {
    fn decode(&mut self, cp: u32, chunk: &[u8], out: &mut Vec<u16>) -> Result<(), ()> {
        if self.cp != cp {
            self.partial.clear();
            self.cp = cp;
        }
        let mut joined = std::mem::take(&mut self.partial);
        let mut bytes = if joined.is_empty() {
            chunk
        } else {
            joined.extend_from_slice(chunk);
            &joined
        };
        while let Some(&b) = bytes.first() {
            if b.is_ascii() || cp == 0 {
                if b == b'\n' {
                    out.push(b'\r' as u16);
                }
                out.push(b as u16);
                bytes = &bytes[1..];
            } else if let Some((units, count)) = super::convert::mb_decode_cp(cp, bytes)? {
                out.extend_from_slice(&units);
                bytes = &bytes[count..];
            } else {
                self.partial.extend_from_slice(bytes);
                break;
            }
        }
        Ok(())
    }

    unsafe fn write(&mut self, info: FdInfo, data: &[u8]) -> isize {
        use crate::kernel32::file::{WriteConsoleA, WriteConsoleW};
        let Some(h) = info.osf_handle else { return bad_fd() as isize };
        let handle = h as crate::types::HANDLE;
        if info.mode.is_unicode() && data.len() % 2 != 0 {
            errno::set(EINVAL);
            return -1;
        }
        let mut out = Vec::new();
        for chunk in data.chunks(2048) {
            out.clear();
            let mut written = 0;
            let (ok, expected) = if info.mode == TextMode::Binary {
                let n = chunk.len() as u32;
                (WriteConsoleA(handle, chunk.as_ptr(), n, &mut written, std::ptr::null_mut()), n)
            } else {
                if info.mode == TextMode::AnsiText {
                    if self.decode(super::locale::mb_cp(), chunk, &mut out).is_err() {
                        errno::set(EILSEQ);
                        return -1;
                    }
                } else {
                    for pair in chunk.chunks_exact(2) {
                        let unit = u16::from_le_bytes([pair[0], pair[1]]);
                        if unit == b'\n' as u16 {
                            out.push(b'\r' as u16);
                        }
                        out.push(unit);
                    }
                }
                let n = out.len() as u32;
                (WriteConsoleW(handle, out.as_ptr(), n, &mut written, std::ptr::null_mut()), n)
            };
            if ok == 0 {
                return console_error();
            }
            if written != expected {
                errno::set(errno::EIO);
                return -1;
            }
        }
        data.len() as isize
    }
}

/// Raw write with LF->CRLF and Unicode (`_O_WTEXT`/`_O_U16TEXT`/`_O_U8TEXT`) translation.
/// Returns source byte count on success, or `-1` on error.
pub unsafe fn write_fd(fd: i32, data: &[u8]) -> isize {
    let (info, console) = fd_io(fd);
    if let Some(output) = console {
        return output.lock().unwrap().write(info, data);
    }
    match info.mode {
        TextMode::Binary => {
            if raw_write_all(fd, data) { data.len() as isize } else { -1 }
        }
        TextMode::AnsiText => {
            let tmp;
            let out: &[u8] = if !info.raw && data.contains(&b'\n') {
                let mut v = Vec::with_capacity(data.len() + 16);
                for &b in data {
                    if b == b'\n' {
                        v.push(b'\r');
                    }
                    v.push(b);
                }
                tmp = v;
                &tmp
            } else {
                data
            };
            if raw_write_all(fd, out) { data.len() as isize } else { -1 }
        }
        TextMode::Utf16Le => {
            if data.len() % 2 != 0 {
                errno::set(EINVAL);
                return -1;
            }
            let tmp;
            let out: &[u8] = if !info.raw {
                let mut v = Vec::with_capacity(data.len() + 16);
                for chunk in data.chunks_exact(2) {
                    let u = u16::from_le_bytes([chunk[0], chunk[1]]);
                    if u == 0x000A {
                        v.extend_from_slice(&0x000Du16.to_le_bytes());
                    }
                    v.extend_from_slice(chunk);
                }
                tmp = v;
                &tmp
            } else {
                data
            };
            if raw_write_all(fd, out) { data.len() as isize } else { -1 }
        }
        TextMode::Utf8 => {
            if data.len() % 2 != 0 {
                errno::set(EINVAL);
                return -1;
            }
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let s = String::from_utf16_lossy(&units);
            let mut out = Vec::with_capacity(s.len() + 16);
            for b in s.as_bytes() {
                if !info.raw && *b == b'\n' {
                    out.push(b'\r');
                }
                out.push(*b);
            }
            if raw_write_all(fd, &out) { data.len() as isize } else { -1 }
        }
    }
}

pub unsafe extern "win64" fn _read(fd: i32, buf: *mut c_void, n: u32) -> i32 {
    if !fd_valid(fd) {
        return bad_fd();
    }
    if n == 0 {
        return 0;
    }
    if buf.is_null() || n > i32::MAX as u32 {
        errno::set(EINVAL);
        return -1;
    }
    read_fd(fd, buf as *mut u8, n as usize) as i32
}

pub unsafe extern "win64" fn _write(fd: i32, buf: *const c_void, n: u32) -> i32 {
    if !fd_valid(fd) {
        return bad_fd();
    }
    if n == 0 {
        return 0;
    }
    if buf.is_null() || n > i32::MAX as u32 {
        errno::set(EINVAL);
        return -1;
    }
    let len = n as usize;
    if crate::kernel32::memory::needs_io_read_staging(buf as usize, len) {
        let mut staging = vec![0u8; len];
        if let Err(e) = crate::kernel32::memory::read_guest_io_bytes(buf as *const u8, &mut staging) {
            *libc::__error() = e;
            errno::set_from_host();
            return -1;
        }
        return write_fd(fd, &staging) as i32;
    }
    write_fd(fd, std::slice::from_raw_parts(buf as *const u8, len)) as i32
}

pub unsafe extern "win64" fn _lseeki64(fd: i32, off: i64, whence: i32) -> i64 {
    if !fd_valid(fd) {
        bad_fd();
        return -1;
    }
    let is_tell = whence == libc::SEEK_CUR && off == 0;
    let r = libc::lseek(fd, off, whence);
    if r < 0 {
        errno::set_from_host();
        return -1;
    }
    if is_tell {
        clear_descriptor_eof(fd);
        return (r - pending_byte_count(fd)).max(0);
    }
    clear_u8_pending(fd);
    clear_descriptor_eof(fd);
    r
}
pub unsafe extern "win64" fn _lseek(fd: i32, off: i32, whence: i32) -> i32 {
    let r = _lseeki64(fd, off as i64, whence);
    if r > i32::MAX as i64 {
        errno::set(EINVAL);
        return -1;
    }
    r as i32
}
pub unsafe extern "win64" fn _telli64(fd: i32) -> i64 {
    _lseeki64(fd, 0, libc::SEEK_CUR)
}
pub unsafe extern "win64" fn _tell(fd: i32) -> i32 {
    _lseek(fd, 0, libc::SEEK_CUR)
}

pub unsafe extern "win64" fn _filelengthi64(fd: i32) -> i64 {
    let mut st: libc::stat = std::mem::zeroed();
    if libc::fstat(fd, &mut st) != 0 {
        bad_fd();
        return -1;
    }
    st.st_size
}
pub unsafe extern "win64" fn _filelength(fd: i32) -> i32 {
    _filelengthi64(fd) as i32
}

pub unsafe extern "win64" fn _eof(fd: i32) -> i32 {
    if !fd_valid(fd) {
        return bad_fd();
    }
    if fd_info(fd).legacy.flags & WX_ATEOF != 0 {
        return 1;
    }
    let cur = libc::lseek(fd, 0, libc::SEEK_CUR);
    let end = _filelengthi64(fd);
    if cur < 0 || end < 0 {
        return -1;
    }
    if has_u8_pending(fd) {
        return 0;
    }
    (cur >= end) as i32
}

// Hold the descriptor map throughout the POSIX operation and registration.
// On failure, keep the previous target, its share and its HANDLE intact.
unsafe fn duplicate_descriptor(fd: i32, target: Option<i32>) -> i32 {
    let (new_fd, previous) = {
        let mut guard = FDS.lock().unwrap();
        if !fd_valid(fd) || target.is_some_and(|n| n < 0) {
            return bad_fd();
        }
        if target == Some(fd) {
            return 0;
        }
        let files = guard.get_or_insert_with(HashMap::new);
        let copy = match files.get(&fd) {
            Some(file) => {
                let Some(copy) = file.duplicate() else { return bad_fd() };
                copy
            }
            None => Descriptor::plain(default_fd_info(fd)),
        };
        let new_fd = match target {
            Some(other) => libc::dup2(fd, other),
            None => libc::dup(fd),
        };
        if new_fd < 0 {
            errno::set_from_host();
            drop(guard);
            copy.retire();
            return -1;
        }
        unpublish_descriptor(new_fd);
        publish_descriptor(new_fd, copy.info, true);
        (new_fd, files.insert(new_fd, copy))
    };
    if let Some(old) = previous {
        old.retire();
    }
    if target.is_some() { 0 } else { new_fd }
}

pub unsafe extern "win64" fn _dup(fd: i32) -> i32 {
    duplicate_descriptor(fd, None)
}

pub unsafe extern "win64" fn _dup2(fd: i32, fd2: i32) -> i32 {
    duplicate_descriptor(fd, Some(fd2))
}

// Wine 12.0-rc2 dlls/msvcrt/file.c, MSVCRT__isatty. NUL and consoles
// are character devices even if the host's isatty would return false.
pub(crate) fn try_isatty(fd: i32) -> Option<i32> {
    fd_valid(fd).then(|| i32::from(fd_info(fd).legacy.flags & WX_TTY))
}

pub unsafe extern "win64" fn _isatty(fd: i32) -> i32 {
    try_isatty(fd).unwrap_or_else(|| {
        errno::set(EBADF);
        super::runtime::invalid_parameter("_isatty: invalid file descriptor");
        0
    })
}

pub unsafe extern "win64" fn _setmode(fd: i32, mode: i32) -> i32 {
    setmode_impl(fd, mode, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn setmode_impl(fd: i32, mode: i32, invalid: fn(&str)) -> i32 {
    // Wine dlls/msvcrt/tests/file.c, test_setmode. A bad mode takes
    // precedence even if the descriptor is also invalid.
    let new_mode = match mode {
        O_BINARY => TextMode::Binary,
        O_TEXT => TextMode::AnsiText,
        O_WTEXT | O_U16TEXT => TextMode::Utf16Le,
        O_U8TEXT => TextMode::Utf8,
        _ => {
            errno::set(EINVAL);
            invalid("_setmode: invalid mode");
            return -1;
        }
    };
    let mut guard = FDS.lock().unwrap();
    if !fd_valid(fd) {
        drop(guard);
        errno::set(EBADF);
        invalid("_setmode: invalid file descriptor");
        return -1;
    }
    let file = guard.get_or_insert_with(HashMap::new)
        .entry(fd).or_insert_with(|| Descriptor::plain(default_fd_info(fd)));
    let info = &mut file.info;
    let old = info.win_mode;
    if file.console.is_some() && info.mode != new_mode {
        file.console = Some(ConsoleRef::default());
    }
    info.mode = new_mode;
    info.win_mode = mode;
    publish_descriptor(fd, *info, false);
    old
}

pub unsafe extern "win64" fn _set_fmode(mode: i32) -> i32 {
    if mode != O_TEXT && mode != O_BINARY && mode != O_WTEXT {
        errno::set(EINVAL);
        return EINVAL;
    }
    FMODE.store(mode, std::sync::atomic::Ordering::Relaxed);
    0
}
pub unsafe extern "win64" fn _get_fmode(p: *mut i32) -> i32 {
    if p.is_null() {
        return EINVAL;
    }
    p.write_unaligned(FMODE.load(std::sync::atomic::Ordering::Relaxed));
    0
}
pub unsafe extern "win64" fn __p__fmode() -> *mut i32 {
    FMODE.as_ptr()
}
pub unsafe extern "win64" fn __p__commode() -> *mut i32 {
    COMMODE.as_ptr()
}

pub unsafe extern "win64" fn _commit(fd: i32) -> i32 {
    commit_impl(fd, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn commit_impl(fd: i32, invalid: fn(&str)) -> i32 {
    if !fd_valid(fd) {
        errno::set(EBADF);
        invalid("_commit: invalid file descriptor");
        return -1;
    }
    commit_fd(fd)
}

// The direct _commit entry point validates parameters. fflush may run
// under a stream lock and must report I/O errors without guest callbacks.
unsafe fn commit_fd(fd: i32) -> i32 {
    if fd_info(fd).legacy.flags & WX_TTY != 0 {
        // Wine _commit ignores ERROR_INVALID_HANDLE from FlushFileBuffers
        // on console handles. Character devices have no disk cache.
        return 0;
    }
    if libc::fsync(fd) != 0 {
        errno::set_from_host();
        return -1;
    }
    0
}

pub unsafe extern "win64" fn _chsize_s(fd: i32, size: i64) -> i32 {
    if libc::ftruncate(fd, size) != 0 {
        return errno::set_from_host();
    }
    0
}
pub unsafe extern "win64" fn _chsize(fd: i32, size: i32) -> i32 {
    if _chsize_s(fd, size as i64) != 0 {
        -1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// FILE streams
// ---------------------------------------------------------------------------

/// Legacy msvcrt FILE layout (48 bytes).
#[repr(C)]
pub struct FILE {
    _ptr: *mut u8,
    _cnt: i32,
    _base: *mut u8,
    _flag: i32,
    _file: i32,
    _charbuf: i32,
    _bufsiz: i32,
    _tmpfname: *mut u8,
}
const _: () = assert!(std::mem::size_of::<FILE>() == 48);

// Wine 12.0-rc2 include/msvcrt/stdio.h and dlls/msvcrt/file.c.
// Update streams have neither direction set until the first I/O.
const IOREAD: i32 = 0x01;
const IOWRT: i32 = 0x02;
const IORW: i32 = 0x80;
const IOCOMMIT: i32 = 0x4000;

fn legacy_access(mf: &ModeFlags) -> i32 {
    let access = match (mf.readable, mf.writable) {
        (true, true) => IORW,
        (true, false) => IOREAD,
        (false, true) => IOWRT,
        (false, false) => 0,
    };
    access | if mf.commit { IOCOMMIT } else { 0 }
}

#[derive(PartialEq, Clone, Copy)]
enum BufMode {
    Full,
    Line,
    None,
}

// Wine 12.0-rc2 dlls/msvcrt/file.c, msvcrt_alloc_fp and _setmaxstdio.
// Microsoft Learn _iob and _setmaxstdio use three permanent UCRT slots
// (stdin, stdout and stderr) and a default table size of 512.
const IOB_ENTRIES: usize = 3;
const MAX_STREAMS: usize = 8192;

struct StreamLimits {
    limit: usize,
    used: [bool; MAX_STREAMS],
}

static STREAM_LIMITS: Mutex<StreamLimits> = Mutex::new(StreamLimits {
    limit: 512,
    used: [false; MAX_STREAMS],
});

// Reserve before opening/truncating a file or creating a process. Never
// hold the admission lock across those operations or a guest callback.
// A failed open drops its reservation just like fclose drops a live slot.
struct StreamSlot(usize);

impl StreamSlot {
    fn reserve() -> Option<Self> {
        let mut slots = STREAM_LIMITS.lock().unwrap();
        let Some(offset) = slots.used[IOB_ENTRIES..slots.limit].iter().position(|used| !used) else {
            errno::set(errno::EMFILE);
            return None;
        };
        let index = IOB_ENTRIES + offset;
        slots.used[index] = true;
        Some(Self(index))
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        STREAM_LIMITS.lock().unwrap().used[self.0] = false;
    }
}

// Keep the process handle with its stream. Closing or reopening a pipe as
// an ordinary FILE must not leave a child assigned to a reused FILE address.
struct PopenChild(usize);

impl Drop for PopenChild {
    fn drop(&mut self) {
        let _ = crate::handles::close(self.0 as crate::types::HANDLE);
    }
}

struct Stream {
    _slot: Option<StreamSlot>,
    child: Option<PopenChild>,
    fd: i32,
    readable: bool,
    writable: bool,
    eof: bool,
    err: bool,
    /// Pending write data (not yet passed to `write_fd`).
    wbuf: Vec<u8>,
    /// Read-ahead data (already translated); `rpos` = next byte.
    rbuf: Vec<u8>,
    /// Physical file byte offset for each index in `rbuf` (length `rbuf.len() + 1`
    /// when populated for seekable translated modes, empty otherwise).
    rbuf_src_pos: Vec<i64>,
    rpos: usize,
    /// Pushed-back bytes (ungetc), LIFO.
    unget: Vec<u8>,
    /// UTF-8 can decode into two wint_t units. Track the pushed-back byte
    /// depth where each low surrogate belongs, including scanner lookahead.
    pending_lows: Vec<(usize, u16)>,
    mode: BufMode,
    bufsize: usize,
    is_static: bool,
    /// Only streams created by tmpfile/tmpfile_s participate in _rmtmp.
    /// The separate low-level O_TEMPORARY flag describes delete-on-close.
    from_tmpfile: bool,
}

struct StreamTable {
    map: HashMap<usize, Stream>,
}

static STREAMS: Mutex<Option<StreamTable>> = Mutex::new(None);

/// `__acrt_iob_func` / `__iob_func` array: stdin, stdout, stderr.
struct Iob(std::cell::UnsafeCell<[FILE; 3]>);
unsafe impl Sync for Iob {}

// Legacy CRT code can inspect the _iob data import before its first CRT call.
// Give all three FILEs their initial Win64 descriptor and access flags now.
const fn standard_file(fd: i32) -> FILE {
    FILE {
        _ptr: std::ptr::null_mut(),
        _cnt: 0,
        _base: std::ptr::null_mut(),
        _flag: if fd == 0 { 1 } else { 2 },
        _file: fd,
        _charbuf: 0,
        _bufsiz: 0,
        _tmpfname: std::ptr::null_mut(),
    }
}

static IOB: Iob = Iob(std::cell::UnsafeCell::new([
    standard_file(0),
    standard_file(1),
    standard_file(2),
]));
pub(crate) const DATA_IOB: crate::Ptr = crate::Ptr(IOB.0.get().cast());

fn with_table<R>(f: impl FnOnce(&mut StreamTable) -> R) -> R {
    let mut g = STREAMS.lock().unwrap();
    let t = g.get_or_insert_with(|| {
        let mut map = HashMap::new();
        let base = IOB.0.get() as *mut FILE;
        for fd in 0..3 {
            let tty = unsafe { libc::isatty(fd) } != 0;
            map.insert(
                unsafe { base.add(fd as usize) } as usize,
                Stream {
                    _slot: None,
                    child: None,
                    fd,
                    readable: fd == 0,
                    writable: fd != 0,
                    eof: false,
                    err: false,
                    wbuf: Vec::new(),
                    rbuf: Vec::new(),
                    rbuf_src_pos: Vec::new(),
                    rpos: 0,
                    unget: Vec::new(),
                    pending_lows: Vec::new(),
                    // stderr unbuffered; stdout line-buffered on a tty.
                    mode: if fd == 2 { BufMode::None } else if tty { BufMode::Line } else { BufMode::Full },
                    bufsize: 4096,
                    is_static: true,
                    from_tmpfile: false,
                },
            );
        }
        StreamTable { map }
    });
    f(t)
}

fn with_stream<R>(fp: *mut c_void, f: impl FnOnce(&mut Stream) -> R) -> Option<R> {
    with_table(|t| {
        let stream = t.map.get_mut(&(fp as usize))?;
        let before = (stream.eof, stream.err);
        let result = f(stream);
        if before != (stream.eof, stream.err) {
            // Legacy feof/ferror macros may read the FILE directly even
            // after a normal fread, fgets or wide-character operation.
            unsafe {
                let flags = std::ptr::addr_of_mut!((*fp.cast::<FILE>())._flag);
                flags.write_unaligned(legacy_status_bits(flags.read_unaligned(), stream));
            }
        }
        Some(result)
    })
}

pub unsafe extern "win64" fn __acrt_iob_func(i: u32) -> *mut FILE {
    with_table(|_| ());
    (IOB.0.get() as *mut FILE).add(i.min(2) as usize)
}

/// msvcrt `__iob_func()`: pointer to the FILE array (stride 48).
pub unsafe fn iob_base() -> *mut FILE {
    __acrt_iob_func(0)
}

impl Stream {
    fn next_low(&self) -> Option<u16> {
        let &(depth, unit) = self.pending_lows.last()?;
        (depth == self.unget.len()).then_some(unit)
    }

    unsafe fn flush(&mut self) -> bool {
        if self.wbuf.is_empty() {
            return true;
        }
        let data = std::mem::take(&mut self.wbuf);
        if write_fd(self.fd, &data) < 0 {
            self.err = true;
            return false;
        }
        true
    }

    /// Logical physical-file offset corresponding to the current read position,
    /// using the per-byte source-offset table when `rbuf` holds translated input.
    fn logical_read_pos(&self) -> Option<i64> {
        if !self.rbuf_src_pos.is_empty() && self.rpos < self.rbuf_src_pos.len() {
            if self.unget.is_empty() {
                return Some(self.rbuf_src_pos[self.rpos]);
            }
            if self.unget.len() <= self.rpos {
                return Some(self.rbuf_src_pos[self.rpos - self.unget.len()]);
            }
            let extra = (self.unget.len() - self.rpos) as i64;
            return Some((self.rbuf_src_pos[0] - extra).max(0));
        }
        None
    }

    /// Drop read-ahead, seeking the fd back so its position is logical.
    unsafe fn discard_read(&mut self) {
        if let Some(target) = self.logical_read_pos() {
            if self.rpos < self.rbuf.len() || !self.unget.is_empty() || has_u8_pending(self.fd) {
                libc::lseek(self.fd, target, libc::SEEK_SET);
                clear_u8_pending(self.fd);
            }
        } else {
            let pending = (self.rbuf.len() - self.rpos) + self.unget.len();
            if pending > 0 {
                libc::lseek(self.fd, -(pending as i64), libc::SEEK_CUR);
                clear_u8_pending(self.fd);
            }
        }
        self.rbuf.clear();
        self.rbuf_src_pos.clear();
        self.rpos = 0;
        self.unget.clear();
        self.pending_lows.clear();
    }

    unsafe fn write(&mut self, data: &[u8]) -> usize {
        if !self.writable {
            self.err = true;
            errno::set(EBADF);
            return 0;
        }
        if !self.rbuf.is_empty() || !self.unget.is_empty() || !self.pending_lows.is_empty() {
            self.discard_read();
        }
        match self.mode {
            BufMode::None => {
                if !self.flush() {
                    return 0;
                }
                if write_fd(self.fd, data) < 0 {
                    self.err = true;
                    return 0;
                }
            }
            _ => {
                self.wbuf.extend_from_slice(data);
                let line_flush = self.mode == BufMode::Line && data.contains(&b'\n');
                if (line_flush || self.wbuf.len() >= self.bufsize) && !self.flush() {
                    return 0;
                }
            }
        }
        data.len()
    }

    unsafe fn fill(&mut self) -> bool {
        if self.eof {
            return false;
        }
        if !self.wbuf.is_empty() {
            self.flush();
        }
        // Reading stdin flushes stdout (interactive convenience; Windows does too).
        let cap = if self.mode == BufMode::None {
            if fd_info(self.fd).mode.is_unicode() { 4 } else { 1 }
        } else {
            (self.bufsize.max(512)) & !1
        };
        self.rbuf.resize(cap, 0);
        self.rbuf_src_pos.clear();
        self.rpos = 0;
        let (n, src_pos) = read_fd_tracked(self.fd, self.rbuf.as_mut_ptr(), cap, true);
        if n <= 0 {
            self.rbuf.clear();
            self.rbuf_src_pos.clear();
            if n == 0 {
                self.eof = true;
            } else {
                self.err = true;
            }
            return false;
        }
        self.rbuf.truncate(n as usize);
        self.rbuf_src_pos = src_pos;
        true
    }

    unsafe fn getc(&mut self) -> Option<u8> {
        if !self.readable {
            self.err = true;
            errno::set(EBADF);
            return None;
        }
        // Byte I/O advances past a scalar already consumed by wide I/O.
        while self.next_low().is_some() {
            self.pending_lows.pop();
        }
        if let Some(b) = self.unget.pop() {
            return Some(b);
        }
        if self.rpos >= self.rbuf.len() && !self.fill() {
            return None;
        }
        let b = self.rbuf[self.rpos];
        self.rpos += 1;
        Some(b)
    }

    unsafe fn read(&mut self, out: &mut [u8]) -> usize {
        self.pending_lows.clear();
        let mut n = 0;
        while n < out.len() {
            if let Some(b) = self.unget.pop() {
                out[n] = b;
                n += 1;
                continue;
            }
            if self.rpos < self.rbuf.len() {
                let k = (self.rbuf.len() - self.rpos).min(out.len() - n);
                out[n..n + k].copy_from_slice(&self.rbuf[self.rpos..self.rpos + k]);
                self.rpos += k;
                n += k;
                continue;
            }
            if !self.readable {
                self.err = true;
                break;
            }
            // Large reads bypass the buffer.
            if out.len() - n >= self.bufsize {
                if !self.wbuf.is_empty() {
                    self.flush();
                }
                self.rbuf.clear();
                self.rbuf_src_pos.clear();
                self.rpos = 0;
                let r = read_fd(self.fd, out[n..].as_mut_ptr(), out.len() - n);
                if r <= 0 {
                    if r == 0 {
                        self.eof = true;
                    } else {
                        self.err = true;
                    }
                    break;
                }
                n += r as usize;
                continue;
            }
            if !self.fill() {
                break;
            }
        }
        n
    }

    unsafe fn tell(&mut self) -> i64 {
        if !self.wbuf.is_empty() && !self.flush() {
            return -1;
        }
        if let Some(p) = self.logical_read_pos() {
            return p;
        }
        let pos = libc::lseek(self.fd, 0, libc::SEEK_CUR);
        if pos < 0 {
            errno::set_from_host();
            return -1;
        }
        let pend_u8 = pending_byte_count(self.fd);
        pos - pend_u8 - (self.rbuf.len() - self.rpos) as i64 - self.unget.len() as i64
    }

    unsafe fn seek(&mut self, off: i64, whence: i32) -> i32 {
        if !self.flush() {
            return -1;
        }
        let (off, whence) = if whence == libc::SEEK_CUR {
            let cur = self.tell();
            if cur < 0 {
                return -1;
            }
            let Some(target) = cur.checked_add(off) else {
                errno::set(EINVAL);
                return -1;
            };
            (target, libc::SEEK_SET)
        } else {
            (off, whence)
        };
        if libc::lseek(self.fd, off, whence) < 0 {
            errno::set_from_host();
            return -1;
        }
        self.rbuf.clear();
        self.rbuf_src_pos.clear();
        self.rpos = 0;
        self.unget.clear();
        self.pending_lows.clear();
        clear_u8_pending(self.fd);
        clear_descriptor_eof(self.fd);
        self.eof = false;
        0
    }
}

/// Validate the stream and write under one lock. Invalid FILE pointers
/// return None so each CRT can dispatch its own invalid-parameter handler.
pub(crate) unsafe fn try_write_stream_bytes(fp: *mut c_void, data: &[u8]) -> Option<i32> {
    let _l = Locked::new();
    with_stream(fp, |s| {
        let n = s.write(data);
        if n == data.len() {
            n as i32
        } else {
            -1
        }
    })
}

/// Write bytes to a stream (used by the printf family). Returns the byte
/// count or -1.
pub unsafe fn write_stream_bytes(fp: *mut c_void, data: &[u8]) -> i32 {
    match try_write_stream_bytes(fp, data) {
        Some(r) => r,
        None => {
            errno::set(EINVAL);
            super::runtime::invalid_parameter("stream is not a FILE*");
            -1
        }
    }
}

/// Flush every stream (exit path).
pub fn flush_all() {
    let _l = Locked::new();
    with_table(|t| {
        for s in t.map.values_mut() {
            unsafe { s.flush() };
        }
    });
}

struct ModeFlags {
    oflag: i32,
    readable: bool,
    writable: bool,
    commit: bool,
    write_bom: bool,
    detect_bom: bool,
}

fn parse_mode(m: &str) -> Option<ModeFlags> {
    let mut chars = m.trim_start().chars();
    let first = chars.next()?;
    let (mut oflag, mut r, mut w) = match first {
        'r' => (O_RDONLY, true, false),
        'w' => (O_WRONLY | O_CREAT | O_TRUNC, false, true),
        'a' => (O_WRONLY | O_CREAT | O_APPEND, false, true),
        _ => return None,
    };
    let rest: String = chars.collect();
    let (flags, ccs) = match rest.split_once(',') {
        Some((a, b)) => (a.to_string(), Some(b.trim().to_string())),
        None => (rest, None),
    };
    let mut binary = None;
    let mut commit = COMMODE.load(std::sync::atomic::Ordering::Relaxed) & IOCOMMIT != 0;
    for c in flags.chars() {
        match c {
            '+' => {
                oflag = (oflag & !3) | O_RDWR;
                r = true;
                w = true;
            }
            'b' => binary = Some(true),
            't' => binary = Some(false),
            'c' => commit = true,
            'n' => commit = false,
            'N' => oflag |= O_NOINHERIT,
            'D' => oflag |= O_TEMPORARY,
            'x' if first == 'w' => oflag |= O_EXCL,
            'S' | 'R' | 'T' | 'e' | ' ' => {}
            _ => return None,
        }
    }
    match binary {
        Some(true) => oflag |= O_BINARY,
        Some(false) => oflag |= O_TEXT,
        None => {}
    }
    let mut write_bom = false;
    let mut detect_bom = false;
    if let Some(c) = ccs {
        let norm = c.to_ascii_uppercase().replace(' ', "");
        let enc = norm.strip_prefix("CCS=")?;
        let unicode_flag = match enc {
            "UTF-8" => O_U8TEXT,
            "UTF-16LE" => O_U16TEXT,
            "UNICODE" => O_WTEXT,
            _ => return None,
        };
        // MSVC UCRT `fopen(..., "..., ccs=...")`: BOM takes precedence on existing files;
        // newly created/truncated writable files receive the corresponding BOM.
        oflag = (oflag & !(O_TEXT | O_BINARY | O_WTEXT | O_U16TEXT | O_U8TEXT)) | unicode_flag;
        write_bom = w;
        detect_bom = true;
    }
    Some(ModeFlags { oflag, readable: r, writable: w, commit, write_bom, detect_bom })
}

fn new_stream(slot: StreamSlot, fd: i32, mf: &ModeFlags, from_tmpfile: bool) -> *mut FILE {
    let f: *mut FILE = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<FILE>() }));
    unsafe {
        std::ptr::addr_of_mut!((*f)._file).write_unaligned(fd);
        std::ptr::addr_of_mut!((*f)._flag).write_unaligned(legacy_access(mf));
    }
    with_table(|t| {
        t.map.insert(
            f as usize,
            Stream {
                _slot: Some(slot),
                child: None,
                fd,
                readable: mf.readable,
                writable: mf.writable,
                eof: false,
                err: false,
                wbuf: Vec::new(),
                rbuf: Vec::new(),
                rbuf_src_pos: Vec::new(),
                rpos: 0,
                unget: Vec::new(),
                pending_lows: Vec::new(),
                mode: BufMode::Full,
                bufsize: 4096,
                is_static: false,
                from_tmpfile,
            },
        )
    });
    f
}

unsafe fn fopen_str(path: &str, mode: &str, sh: i32, invalid: fn(&str)) -> *mut FILE {
    let Some(mf) = parse_mode(mode) else {
        errno::set(EINVAL);
        invalid("fopen: bad mode");
        return std::ptr::null_mut();
    };
    let Some(slot) = StreamSlot::reserve() else {
        return std::ptr::null_mut();
    };
    let fd = open_host_bom(path, mf.oflag, 0x180, mf.write_bom, mf.detect_bom, false, sh);
    if fd < 0 {
        log::debug!("fopen({path:?}, {mode:?}) failed: errno {}", errno::get());
        return std::ptr::null_mut();
    }
    let _l = Locked::new();
    new_stream(slot, fd, &mf, false)
}

pub unsafe extern "win64" fn fopen(path: *const u8, mode: *const u8) -> *mut FILE {
    _fsopen(path, mode, SH_DENYNO)
}
pub unsafe extern "win64" fn _wfopen(path: *const u16, mode: *const u16) -> *mut FILE {
    _wfsopen(path, mode, SH_DENYNO)
}
pub unsafe extern "win64" fn _fsopen(path: *const u8, mode: *const u8, sh: i32) -> *mut FILE {
    fsopen_impl(path, mode, sh, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn fsopen_impl(
    path: *const u8, mode: *const u8, sh: i32, invalid: fn(&str),
) -> *mut FILE {
    if path.is_null() || mode.is_null() || path.read() == 0 || mode.read() == 0 {
        errno::set(EINVAL);
        invalid("_fsopen: missing filename or mode");
        return std::ptr::null_mut();
    }
    fopen_str(&from_ansi(path), &from_ansi(mode), sh, invalid)
}
pub unsafe extern "win64" fn _wfsopen(path: *const u16, mode: *const u16, sh: i32) -> *mut FILE {
    wfsopen_impl(path, mode, sh, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn wfsopen_impl(
    path: *const u16, mode: *const u16, sh: i32, invalid: fn(&str),
) -> *mut FILE {
    if path.is_null() || mode.is_null() || path.read_unaligned() == 0 || mode.read_unaligned() == 0 {
        errno::set(EINVAL);
        invalid("_wfsopen: missing filename or mode");
        return std::ptr::null_mut();
    }
    fopen_str(&from_wide(path), &from_wide(mode), sh, invalid)
}
// The secure open family validates before touching the caller's output slot.
// A real open failure stores NULL and returns the CRT errno from the failed call.
unsafe fn open_stream_result(pf: *mut *mut FILE, valid: bool, open: impl FnOnce() -> *mut FILE) -> i32 {
    if pf.is_null() || !valid {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("secure stream open: null argument");
        return EINVAL;
    }
    let stream = open();
    pf.write_unaligned(stream);
    if stream.is_null() { errno::get() } else { 0 }
}

pub unsafe extern "win64" fn fopen_s(pf: *mut *mut FILE, path: *const u8, mode: *const u8) -> i32 {
    open_stream_result(pf, !path.is_null() && !mode.is_null(), || _fsopen(path, mode, SH_SECURE))
}
pub unsafe extern "win64" fn _wfopen_s(pf: *mut *mut FILE, path: *const u16, mode: *const u16) -> i32 {
    open_stream_result(pf, !path.is_null() && !mode.is_null(), || _wfsopen(path, mode, SH_SECURE))
}

pub unsafe extern "win64" fn _fdopen(fd: i32, mode: *const u8) -> *mut FILE {
    fdopen_str(fd, &from_ansi(mode))
}

unsafe fn fdopen_str(fd: i32, mode: &str) -> *mut FILE {
    let Some(mf) = parse_mode(mode) else {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    };
    if !fd_valid(fd) {
        bad_fd();
        return std::ptr::null_mut();
    }
    let Some(slot) = StreamSlot::reserve() else {
        return std::ptr::null_mut();
    };
    let _l = Locked::new();
    new_stream(slot, fd, &mf, false)
}
pub unsafe extern "win64" fn _wfdopen(fd: i32, mode: *const u16) -> *mut FILE {
    fdopen_str(fd, &from_wide(mode))
}

unsafe fn freopen_str(path: &str, mode: &str, fp: *mut FILE, invalid: fn(&str)) -> *mut FILE {
    let Some(mf) = parse_mode(mode) else {
        errno::set(EINVAL);
        invalid("freopen: bad mode");
        return std::ptr::null_mut();
    };
    let _l = Locked::new();
    let Some((old_fd, is_static)) = with_table(|t| {
        t.map.get_mut(&(fp as usize)).map(|s| {
            let _ = s.flush();
            (s.fd, s.is_static)
        })
    }) else {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    };
    // Wine dlls/msvcrt/file.c, _wfreopen. Retire the previous open
    // before acquiring another share on the same file. The FILE address
    // and stream admission slot are retained through a successful reopen.
    // Standard descriptors must remain valid until dup2 redirects them.
    if !is_static && old_fd >= 0 {
        let _ = _close(old_fd);
    }
    let new_fd = open_host_bom(path, mf.oflag, 0x180, mf.write_bom, mf.detect_bom, false, SH_DENYNO);
    if new_fd < 0 {
        let open_error = errno::get();
        if !is_static && with_table(|t| t.map.remove(&(fp as usize))).is_some() {
            drop(Box::from_raw(fp));
        }
        errno::set(open_error);
        return std::ptr::null_mut();
    }
    let final_fd = if is_static && (0..=2).contains(&old_fd) {
        if _dup2(new_fd, old_fd) == 0 {
            if old_fd != new_fd {
                let _ = _close(new_fd);
            }
            old_fd
        } else {
            new_fd
        }
    } else {
        new_fd
    };
    std::ptr::addr_of_mut!((*fp)._file).write_unaligned(final_fd);
    std::ptr::addr_of_mut!((*fp)._flag).write_unaligned(legacy_access(&mf));
    with_table(|t| {
        if let Some(s) = t.map.get_mut(&(fp as usize)) {
            s.fd = final_fd;
            s.from_tmpfile = false;
            s.child = None;
            s.readable = mf.readable;
            s.writable = mf.writable;
            s.eof = false;
            s.err = false;
            s.wbuf.clear();
            s.rbuf.clear();
            s.rbuf_src_pos.clear();
            s.rpos = 0;
            s.unget.clear();
            s.pending_lows.clear();
            legacy_byte_header(fp, s);
        }
    });
    fp
}

pub unsafe extern "win64" fn freopen(path: *const u8, mode: *const u8, fp: *mut FILE) -> *mut FILE {
    freopen_impl(path, mode, fp, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn freopen_impl(
    path: *const u8, mode: *const u8, fp: *mut FILE, invalid: fn(&str),
) -> *mut FILE {
    if path.is_null() || mode.is_null() || fp.is_null() {
        errno::set(EINVAL);
        invalid("freopen: null argument");
        return std::ptr::null_mut();
    }
    freopen_str(&from_ansi(path), &from_ansi(mode), fp, invalid)
}

pub unsafe extern "win64" fn _wfreopen(path: *const u16, mode: *const u16, fp: *mut FILE) -> *mut FILE {
    wfreopen_impl(path, mode, fp, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn wfreopen_impl(
    path: *const u16, mode: *const u16, fp: *mut FILE, invalid: fn(&str),
) -> *mut FILE {
    if path.is_null() || mode.is_null() || fp.is_null() {
        errno::set(EINVAL);
        invalid("_wfreopen: null argument");
        return std::ptr::null_mut();
    }
    freopen_str(&from_wide(path), &from_wide(mode), fp, invalid)
}

pub unsafe extern "win64" fn freopen_s(
    pf: *mut *mut FILE, path: *const u8, mode: *const u8, fp: *mut FILE,
) -> i32 {
    open_stream_result(pf, !path.is_null() && !mode.is_null() && !fp.is_null(), || freopen(path, mode, fp))
}

pub unsafe extern "win64" fn _wfreopen_s(
    pf: *mut *mut FILE, path: *const u16, mode: *const u16, fp: *mut FILE,
) -> i32 {
    open_stream_result(pf, !path.is_null() && !mode.is_null() && !fp.is_null(), || _wfreopen(path, mode, fp))
}

pub unsafe extern "win64" fn _pipe(pfds: *mut i32, _psize: u32, textmode: i32) -> i32 {
    if pfds.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let mut fds = [-1i32; 2];
    if libc::pipe(fds.as_mut_ptr()) != 0 {
        errno::set_from_host();
        return -1;
    }
    if (textmode & O_NOINHERIT) != 0 {
        for &fd in &fds {
            let fl = libc::fcntl(fd, libc::F_GETFD);
            if fl >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, fl | libc::FD_CLOEXEC);
            }
        }
    }
    let eff_mode = if (textmode & O_BINARY) != 0 {
        (TextMode::Binary, O_BINARY)
    } else if (textmode & O_TEXT) != 0 {
        (TextMode::AnsiText, O_TEXT)
    } else if FMODE.load(std::sync::atomic::Ordering::Relaxed) == O_BINARY {
        (TextMode::Binary, O_BINARY)
    } else {
        (TextMode::AnsiText, O_TEXT)
    };
    for &fd in &fds {
        set_fd_info(
            fd,
            FdInfo {
                mode: eff_mode.0,
                win_mode: eff_mode.1,
                raw: false,
                legacy: LegacyFd::new(fd, textmode),
                osf_handle: None,
            },
        );
    }
    std::ptr::write_unaligned(pfds, fds[0]);
    std::ptr::write_unaligned(pfds.add(1), fds[1]);
    0
}

/// Wrap the parent end of a `_popen` pipe handle into a CRT `FILE*`, honoring explicit
/// `"t"`/`"b"`/`ccs=` modes and defaulting unspecified modes (`"r"`, `"w"`) to `_fmode`
/// with CRLF <-> LF text translation enabled for text-mode pipe streams.
#[cfg(any(not(target_os = "ios"), test))]
unsafe fn popen_open_pipe_stream(slot: StreamSlot, parent_h: crate::types::HANDLE, mf: &ModeFlags) -> *mut FILE {
    const MODE_MASK: i32 = O_BINARY | O_TEXT | O_WTEXT | O_U16TEXT | O_U8TEXT;
    let mut open_flags = mf.oflag;
    if (open_flags & MODE_MASK) == 0 {
        open_flags |= match FMODE.load(std::sync::atomic::Ordering::Relaxed) {
            O_BINARY => O_BINARY,
            O_WTEXT => O_WTEXT,
            _ => O_TEXT,
        };
    }
    let fd = _open_osfhandle(parent_h as isize, open_flags);
    if fd < 0 {
        return std::ptr::null_mut();
    }
    let _l = Locked::new();
    new_stream(slot, fd, mf, false)
}

pub unsafe extern "win64" fn _popen(command: *const u8, mode: *const u8) -> *mut FILE {
    if command.is_null() || mode.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    popen_str(&from_ansi(command), &from_ansi(mode))
}

pub unsafe extern "win64" fn _wpopen(command: *const u16, mode: *const u16) -> *mut FILE {
    if command.is_null() || mode.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    popen_str(&from_wide(command), &from_wide(mode))
}

unsafe fn popen_str(cmd_str: &str, mode_str: &str) -> *mut FILE {
    if cmd_str.encode_utf16().count() > 32767 {
        errno::set(errno::E2BIG);
        return std::ptr::null_mut();
    }
    let Some(mf) = parse_mode(mode_str) else {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    };
    if mf.readable == mf.writable {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }

    flush_all();

    // Never escape to the host POSIX `/bin/sh`: only invoke a real guest `%COMSPEC%` / `cmd.exe`
    // executable through `CreateProcessW` (which enforces PE validation, pinned-runner CDHash
    // verification, and the child environment allowlist).
    let Some(interp) = super::runtime::resolve_comspec() else {
        log::debug!("_popen({cmd_str:?}): COMSPEC/cmd.exe not present in virtual drive -> ENOENT");
        errno::set(errno::ENOENT);
        return std::ptr::null_mut();
    };

    #[cfg(not(target_os = "ios"))]
    {
        use crate::types::{FALSE, HANDLE, TRUE};

        let Some(slot) = StreamSlot::reserve() else {
            return std::ptr::null_mut();
        };
        let mut rd_h: HANDLE = std::ptr::null_mut();
        let mut wr_h: HANDLE = std::ptr::null_mut();
        // SECURITY_ATTRIBUTES (x64, 24 bytes): nLength@0 = 24, lpSecurityDescriptor@8 = null, bInheritHandle@16 = TRUE.
        let mut sa = [0u8; 24];
        (sa.as_mut_ptr() as *mut u32).write_unaligned(24);
        (sa.as_mut_ptr().add(16) as *mut i32).write_unaligned(TRUE);
        if crate::kernel32::file::CreatePipe(&mut rd_h, &mut wr_h, sa.as_mut_ptr().cast(), 0) == FALSE {
            errno::set(errno::EACCES);
            return std::ptr::null_mut();
        }
        let (parent_h, child_h) = if mf.readable { (rd_h, wr_h) } else { (wr_h, rd_h) };
        let _ = crate::kernel32::threads::SetHandleInformation(parent_h, 1 /* HANDLE_FLAG_INHERIT */, 0);

        const STARTF_USESTDHANDLES: u32 = 0x0100;
        const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
        const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
        const STD_ERROR_HANDLE: u32 = (-12i32) as u32;

        let mut si = [0u8; 104];
        (si.as_mut_ptr() as *mut u32).write_unaligned(104);
        (si.as_mut_ptr().add(60) as *mut u32).write_unaligned(STARTF_USESTDHANDLES);
        let h_in = if mf.readable {
            crate::kernel32::file::GetStdHandle(STD_INPUT_HANDLE)
        } else {
            child_h
        };
        let h_out = if mf.readable {
            child_h
        } else {
            crate::kernel32::file::GetStdHandle(STD_OUTPUT_HANDLE)
        };
        let h_err = crate::kernel32::file::GetStdHandle(STD_ERROR_HANDLE);
        (si.as_mut_ptr().add(80) as *mut HANDLE).write_unaligned(h_in);
        (si.as_mut_ptr().add(88) as *mut HANDLE).write_unaligned(h_out);
        (si.as_mut_ptr().add(96) as *mut HANDLE).write_unaligned(h_err);

        let app_w = crate::strings::to_wide_z(&interp);
        let mut cmdline_w = crate::strings::to_wide_z(&format!("\"{interp}\" /c {cmd_str}"));
        let mut pi = [0u8; 24];
        let ok = crate::kernel32::process::CreateProcessW(
            app_w.as_ptr(),
            cmdline_w.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            TRUE,
            0,
            std::ptr::null_mut(),
            std::ptr::null(),
            si.as_mut_ptr().cast(),
            pi.as_mut_ptr().cast(),
        );
        let _ = crate::kernel32::threads::CloseHandle(child_h);
        if ok == FALSE {
            let last_err = crate::teb::last_error();
            let _ = crate::kernel32::threads::CloseHandle(parent_h);
            let mapped = match last_err {
                crate::types::err::ERROR_ACCESS_DENIED | crate::types::err::ERROR_NOT_SUPPORTED => errno::EACCES,
                193 /* ERROR_BAD_EXE_FORMAT */ => errno::ENOEXEC,
                _ => errno::ENOENT,
            };
            errno::set(mapped);
            return std::ptr::null_mut();
        }

        let h_proc = (pi.as_ptr() as *const HANDLE).read_unaligned();
        let h_thr = (pi.as_ptr().add(8) as *const HANDLE).read_unaligned();
        let _ = crate::kernel32::threads::CloseHandle(h_thr);

        let _lock = Locked::new();
        let fp = popen_open_pipe_stream(slot, parent_h, &mf);
        if fp.is_null() {
            let _ = crate::kernel32::threads::CloseHandle(parent_h);
            let _ = crate::kernel32::threads::CloseHandle(h_proc);
            return std::ptr::null_mut();
        }
        let child = PopenChild(h_proc as usize);
        let _ = with_stream(fp.cast(), |s| s.child = Some(child));
        fp
    }
    #[cfg(target_os = "ios")]
    {
        let _ = interp;
        log::debug!("_popen: subprocess spawning unsupported on iOS sandbox -> EACCES");
        errno::set(EACCES);
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn _pclose(fp: *mut FILE) -> i32 {
    pclose_impl(fp, super::runtime::invalid_parameter)
}

// Wine dlls/msvcrt/process.c, _pclose. A non-pipe stream is not consumed.
pub(crate) unsafe fn pclose_impl(fp: *mut FILE, invalid: fn(&str)) -> i32 {
    if fp.is_null() {
        errno::set(EINVAL);
        invalid("_pclose: null stream");
        return -1;
    }
    let child = {
        let _lock = Locked::new();
        let Some(child) = with_stream(fp.cast(), |s| s.child.take()).flatten() else {
            return bad_fd();
        };
        let _ = close_stream_locked(fp);
        child
    };
    let handle = child.0 as crate::types::HANDLE;
    let mut code = 0u32;
    if crate::kernel32::threads::WaitForSingleObject(handle, crate::types::INFINITE) == crate::types::WAIT_FAILED
        || crate::kernel32::process::GetExitCodeProcess(handle, &mut code) == 0
    {
        return win_io_error(crate::teb::last_error());
    }
    code as i32
}

pub unsafe extern "win64" fn fclose(fp: *mut FILE) -> i32 {
    fclose_impl(fp, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn fclose_impl(fp: *mut FILE, invalid: fn(&str)) -> i32 {
    let result = {
        let _lock = Locked::new();
        close_stream_locked(fp)
    };
    result.unwrap_or_else(|| {
        errno::set(EINVAL);
        invalid("fclose: not a FILE*");
        -1
    })
}

unsafe fn close_stream_locked(fp: *mut FILE) -> Option<i32> {
    let s = with_table(|t| {
        let st = t.map.get(&(fp as usize)).map(|s| s.is_static);
        match st {
            Some(true) => t.map.get_mut(&(fp as usize)).map(|s| {
                let ok = unsafe { s.flush() };
                (ok, -1)
            }),
            Some(false) => t.map.remove(&(fp as usize)).map(|mut s| {
                let ok = unsafe { s.flush() };
                (ok, s.fd)
            }),
            None => None,
        }
    });
    let (ok, fd) = s?;
    let mut result = if ok { 0 } else { -1 };
    if fd >= 0 {
        if _close(fd) != 0 {
            result = -1;
        }
        drop(Box::from_raw(fp));
    }
    Some(result)
}

pub unsafe extern "win64" fn _fcloseall() -> i32 {
    close_owned_streams(false)
}

pub(super) unsafe fn close_owned_streams(temporary_only: bool) -> i32 {
    // Keep the recursive stream lock across enumeration and fclose so another
    // thread cannot close, reuse or redirect a selected FILE in between.
    let _l = Locked::new();
    let fps: Vec<usize> = with_table(|t| {
        t.map.iter()
            .filter(|(_, s)| !s.is_static && (!temporary_only || s.from_tmpfile))
            .map(|(k, _)| *k)
            .collect()
    });
    for f in &fps {
        fclose(*f as *mut FILE);
    }
    fps.len() as i32
}

// Explicit fflush and _flushall honor the stream's creation-time commit
// flag. Filling a read buffer or writing a full block never implies fsync.
unsafe fn flush_requested(fp: *mut FILE, stream: &mut Stream, discard_input: bool) -> bool {
    if discard_input {
        stream.rbuf.clear();
        stream.rbuf_src_pos.clear();
        stream.rpos = 0;
        stream.unget.clear();
        stream.pending_lows.clear();
    }
    let mut ok = stream.flush();
    let flags = std::ptr::addr_of!((*fp)._flag).read_unaligned();
    if ok && stream.writable && flags & IOCOMMIT != 0 && commit_fd(stream.fd) != 0 {
        stream.err = true;
        ok = false;
    }
    // A flush resets the public cursor without installing a new buffer
    // or changing the caller's buffering flags.
    let base = std::ptr::addr_of!((*fp)._base).read_unaligned();
    std::ptr::addr_of_mut!((*fp)._ptr).write_unaligned(base);
    std::ptr::addr_of_mut!((*fp)._cnt).write_unaligned(0);
    std::ptr::addr_of_mut!((*fp)._flag).write_unaligned(legacy_status_bits(flags, stream));
    ok
}

unsafe fn flush_group(include_input: bool) -> (i32, bool) {
    let _lock = Locked::new();
    with_table(|table| {
        let mut ok = true;
        for (&addr, stream) in &mut table.map {
            if include_input || stream.writable {
                ok &= flush_requested(addr as *mut FILE, stream, include_input);
            }
        }
        (table.map.len() as i32, ok)
    })
}

unsafe fn fflush_impl(fp: *mut FILE, discard_input: bool) -> i32 {
    if fp.is_null() {
        return if flush_group(false).1 { 0 } else { -1 };
    }
    let _l = Locked::new();
    match with_stream(fp.cast(), |s| {
        // Modern UCRT preserves read-ahead but invalidates pushback.
        if !s.unget.is_empty() {
            s.unget.clear();
            s.pending_lows.clear();
        }
        flush_requested(fp, s, discard_input)
    }) {
        Some(true) => 0,
        _ => -1,
    }
}

pub unsafe extern "win64" fn fflush(fp: *mut FILE) -> i32 {
    fflush_impl(fp, false)
}

// Wine dlls/msvcrt/tests/file.c checks that legacy fflush(file) discards
// the input buffer without repositioning the underlying descriptor.
pub(crate) unsafe fn legacy_fflush(fp: *mut FILE) -> i32 {
    fflush_impl(fp, true)
}

pub unsafe extern "win64" fn _fflush_nolock(fp: *mut FILE) -> i32 {
    fflush(fp)
}
pub unsafe extern "win64" fn _flushall() -> i32 {
    flush_group(true).0
}

pub unsafe extern "win64" fn fwrite(buf: *const c_void, size: usize, count: usize, fp: *mut FILE) -> usize {
    if size == 0 || count == 0 {
        return 0;
    }
    let Some(total) = size.checked_mul(count).filter(|&n| n <= isize::MAX as usize) else {
        errno::set(EINVAL);
        return 0;
    };
    if buf.is_null() || fp.is_null() {
        errno::set(EINVAL);
        return 0;
    }
    let data = std::slice::from_raw_parts(buf as *const u8, total);
    let _l = Locked::new();
    match with_stream(fp as *mut c_void, |s| s.write(data)) {
        Some(n) => n / size,
        None => {
            errno::set(EINVAL);
            0
        }
    }
}
pub unsafe extern "win64" fn _fwrite_nolock(buf: *const c_void, size: usize, count: usize, fp: *mut FILE) -> usize {
    fwrite(buf, size, count, fp)
}

pub unsafe extern "win64" fn fread(buf: *mut c_void, size: usize, count: usize, fp: *mut FILE) -> usize {
    if size == 0 || count == 0 {
        return 0;
    }
    let Some(total) = size.checked_mul(count).filter(|&n| n <= isize::MAX as usize) else {
        errno::set(EINVAL);
        return 0;
    };
    if buf.is_null() || fp.is_null() {
        errno::set(EINVAL);
        return 0;
    }
    let out = std::slice::from_raw_parts_mut(buf as *mut u8, total);
    let _l = Locked::new();
    match with_stream(fp as *mut c_void, |s| s.read(out)) {
        Some(n) => n / size,
        None => {
            errno::set(EINVAL);
            0
        }
    }
}
pub unsafe extern "win64" fn _fread_nolock(buf: *mut c_void, size: usize, count: usize, fp: *mut FILE) -> usize {
    fread(buf, size, count, fp)
}
pub unsafe extern "win64" fn fread_s(
    buf: *mut c_void, capacity: usize, size: usize, count: usize, fp: *mut FILE,
) -> usize {
    _fread_nolock_s(buf, capacity, size, count, fp)
}

pub unsafe extern "win64" fn _fread_nolock_s(
    buf: *mut c_void, capacity: usize, size: usize, count: usize, fp: *mut FILE,
) -> usize {
    fread_s_impl(buf, capacity, size, count, fp, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn fread_s_impl(
    buf: *mut c_void, capacity: usize, size: usize, count: usize, fp: *mut FILE,
    invalid: fn(&str),
) -> usize {
    if fp.is_null() {
        errno::set(EINVAL);
        invalid("fread_s: null stream");
        if !buf.is_null() && capacity <= isize::MAX as usize {
            buf.cast::<u8>().write_bytes(0, capacity);
        }
        return 0;
    }
    if size == 0 || count == 0 {
        return 0;
    }
    let Some(total) = size.checked_mul(count).filter(|_| !buf.is_null()) else {
        errno::set(EINVAL);
        invalid("fread_s: null buffer or size overflow");
        return 0;
    };
    // A short file may fit even if the requested read would overflow. The CRT
    // checks each buffered block before consuming it and probes EOF at refill.
    // Do not construct a guest slice spanning the untrusted request.
    let result = {
        let _lock = Locked::new();
        with_stream(fp.cast(), |stream| {
            stream.pending_lows.clear();
            let mut pos = 0;
            while pos < total {
                let available = stream.rbuf.len().saturating_sub(stream.rpos);
                let chunk = available.min(total - pos);
                if stream.unget.is_empty() && chunk != 0 {
                    if chunk > capacity - pos || chunk > isize::MAX as usize - pos {
                        return Err(super::errno::ERANGE);
                    }
                    std::ptr::copy_nonoverlapping(
                        stream.rbuf.as_ptr().add(stream.rpos), buf.cast::<u8>().add(pos), chunk,
                    );
                    stream.rpos += chunk;
                    pos += chunk;
                } else {
                    let Some(byte) = stream.getc() else { break };
                    if pos == capacity || pos == isize::MAX as usize {
                        return Err(super::errno::ERANGE);
                    }
                    buf.cast::<u8>().add(pos).write(byte);
                    pos += 1;
                }
            }
            Ok(pos / size)
        })
    };
    match result {
        Some(Ok(elements)) => elements,
        Some(Err(error)) => {
            // Handler code may open, close or rewind files. Both the stream
            // table mutex and the recursive stream lock have been dropped.
            errno::set(error);
            invalid("fread_s: buffer too small");
            if capacity <= isize::MAX as usize {
                buf.cast::<u8>().write_bytes(0, capacity);
            }
            0
        }
        None => {
            errno::set(EINVAL);
            0
        }
    }
}

pub unsafe extern "win64" fn _getw(fp: *mut FILE) -> i32 {
    let mut bytes = [0u8; 4];
    if fread(bytes.as_mut_ptr().cast(), 4, 1, fp) == 1 {
        i32::from_le_bytes(bytes)
    } else {
        -1
    }
}

pub unsafe extern "win64" fn _putw(value: i32, fp: *mut FILE) -> i32 {
    if fwrite(value.to_le_bytes().as_ptr().cast(), 4, 1, fp) == 1 { value } else { -1 }
}

// Legacy FILE byte fallbacks adapted from Wine 12.0-rc2 dlls/msvcrt/file.c.
fn legacy_status_bits(flags: i32, s: &Stream) -> i32 {
    const IOEOF: i32 = 0x10;
    const IOERR: i32 = 0x20;
    let mut bits = flags & !(IOEOF | IOERR);
    if s.eof {
        bits |= IOEOF;
    }
    if s.err {
        bits |= IOERR;
    }
    bits
}

// Called only on a registered stream under the stream-table lock. Legacy
// inline getc/putc can decrement _cnt before calling the fallback. Leave
// it at zero so the guest cannot bypass the authoritative Rust buffers.
// Never expose an address into a Vec that may move on the next fill.
unsafe fn legacy_byte_header(fp: *mut FILE, s: &Stream) {
    const IONBF: i32 = 0x04;
    let flags = std::ptr::addr_of_mut!((*fp)._flag);
    let mut bits = legacy_status_bits(flags.read_unaligned(), s) & !IONBF;
    let base = std::ptr::addr_of_mut!((*fp)._base);
    let ptr = std::ptr::addr_of_mut!((*fp)._ptr);
    let local = std::ptr::addr_of_mut!((*fp)._charbuf).cast::<u8>();
    if s.mode == BufMode::None {
        bits |= IONBF;
        base.write_unaligned(local);
        ptr.write_unaligned(local);
        std::ptr::addr_of_mut!((*fp)._bufsiz).write_unaligned(2);
    } else if base.read_unaligned() == local {
        base.write_unaligned(std::ptr::null_mut());
        ptr.write_unaligned(std::ptr::null_mut());
        std::ptr::addr_of_mut!((*fp)._bufsiz).write_unaligned(0);
    }
    flags.write_unaligned(bits);
    std::ptr::addr_of_mut!((*fp)._cnt).write_unaligned(0);
}

pub(crate) unsafe fn legacy_filbuf(fp: *mut FILE) -> i32 {
    const IOSTRG: i32 = 0x40;
    let _lock = Locked::new();
    with_stream(fp.cast(), |s| {
        let flags = std::ptr::addr_of_mut!((*fp)._flag);
        let bits = flags.read_unaligned();
        if !s.readable || bits & IOSTRG != 0 {
            return -1;
        }
        flags.write_unaligned(bits | IOREAD);
        // getc advances the existing translated read-ahead before refilling.
        let next = s.getc();
        legacy_byte_header(fp, s);
        if let Some(byte) = next {
            if s.mode == BufMode::None {
                let local = std::ptr::addr_of_mut!((*fp)._charbuf).cast::<u8>();
                local.write_unaligned(byte);
                std::ptr::addr_of_mut!((*fp)._ptr).write_unaligned(local.add(1));
            }
            i32::from(byte)
        } else {
            -1
        }
    })
    .unwrap_or_else(|| {
        errno::set(EINVAL);
        -1
    })
}

pub(crate) unsafe fn legacy_flsbuf(ch: i32, fp: *mut FILE) -> i32 {
    let _lock = Locked::new();
    with_stream(fp.cast(), |s| {
        let flags = std::ptr::addr_of_mut!((*fp)._flag);
        let bits = flags.read_unaligned();
        let byte = ch as u8;
        let value = if !s.writable {
            errno::set(EBADF);
            s.err = true;
            -1
        } else if !s.eof
            && (bits & IOREAD != 0
                || !s.rbuf.is_empty()
                || !s.unget.is_empty()
                || !s.pending_lows.is_empty())
        {
            // An update stream needs EOF or positioning before a write.
            s.err = true;
            -1
        } else {
            flags.write_unaligned((bits & !IOREAD) | IOWRT);
            s.eof = false;
            if s.mode != BufMode::None && s.wbuf.is_empty() {
                // In append mode the descriptor moves to EOF even before
                // the first buffered byte is flushed to the OS.
                let flags = libc::fcntl(s.fd, libc::F_GETFL);
                if flags >= 0 && flags & libc::O_APPEND != 0 {
                    libc::lseek(s.fd, 0, libc::SEEK_END);
                }
            }
            if s.write(&[byte]) == 1 {
                i32::from(byte)
            } else {
                -1
            }
        };
        legacy_byte_header(fp, s);
        value
    })
    .unwrap_or_else(|| {
        errno::set(EINVAL);
        -1
    })
}

pub unsafe extern "win64" fn fgetc(fp: *mut FILE) -> i32 {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| s.getc()).flatten().map(|b| b as i32).unwrap_or(-1)
}
pub unsafe extern "win64" fn getc(fp: *mut FILE) -> i32 {
    fgetc(fp)
}
pub unsafe extern "win64" fn _fgetc_nolock(fp: *mut FILE) -> i32 {
    fgetc(fp)
}
pub unsafe extern "win64" fn _getc_nolock(fp: *mut FILE) -> i32 {
    fgetc(fp)
}
pub unsafe extern "win64" fn getchar() -> i32 {
    fgetc(__acrt_iob_func(0))
}

pub unsafe extern "win64" fn fputc(c: i32, fp: *mut FILE) -> i32 {
    let b = [c as u8];
    if write_stream_bytes(fp as *mut c_void, &b) == 1 {
        c & 0xFF
    } else {
        -1
    }
}
pub unsafe extern "win64" fn putc(c: i32, fp: *mut FILE) -> i32 {
    fputc(c, fp)
}
pub unsafe extern "win64" fn _fputc_nolock(c: i32, fp: *mut FILE) -> i32 {
    fputc(c, fp)
}
pub unsafe extern "win64" fn _putc_nolock(c: i32, fp: *mut FILE) -> i32 {
    fputc(c, fp)
}
pub unsafe extern "win64" fn putchar(c: i32) -> i32 {
    fputc(c, __acrt_iob_func(1))
}

pub unsafe extern "win64" fn fputs(s: *const u8, fp: *mut FILE) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let d = crate::strings::cstr_slice(s);
    if write_stream_bytes(fp as *mut c_void, d) < 0 {
        -1
    } else {
        0
    }
}
pub unsafe extern "win64" fn puts(s: *const u8) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let mut d = crate::strings::cstr_slice(s).to_vec();
    d.push(b'\n');
    if write_stream_bytes(__acrt_iob_func(1) as *mut c_void, &d) < 0 {
        -1
    } else {
        0
    }
}

// Wine 12.0-rc2 dlls/msvcrt/file.c (gets_s, gets, _getws). The secure
// narrow and wide calls count destination elements, including the terminator.
// Follow Microsoft Learn (gets_s, _getws_s) for ERANGE and initial EOF.
// Drain an overlong line before reporting the range error to the caller.
unsafe fn gets_line<T: Copy + From<u8> + PartialEq>(
    buf: *mut T,
    capacity: usize,
    invalid: fn(&str),
    mut next: impl FnMut() -> Option<T>,
) -> *mut T {
    if buf.is_null() || capacity == 0 {
        errno::set(errno::ERANGE);
        invalid("gets_s: invalid buffer");
        return std::ptr::null_mut();
    }
    let mut used = 0;
    {
        let _lock = Locked::new();
        loop {
            let Some(ch) = next() else {
                if used == 0 {
                    buf.write_unaligned(T::from(0));
                    return std::ptr::null_mut();
                }
                break;
            };
            if ch == T::from(b'\n') {
                break;
            }
            if ch != T::from(b'\r') && used < capacity {
                buf.add(used).write_unaligned(ch);
                used += 1;
            }
        }
    }
    // A guest invalid-parameter handler may itself read from stdin.
    if used == capacity {
        buf.write_unaligned(T::from(0));
        errno::set(errno::ERANGE);
        invalid("gets_s: buffer too small");
        return std::ptr::null_mut();
    }
    buf.add(used).write_unaligned(T::from(0));
    buf
}

pub unsafe extern "win64" fn gets_s(buf: *mut u8, capacity: usize) -> *mut u8 {
    gets_s_impl(buf, capacity, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn gets_s_impl(buf: *mut u8, capacity: usize, invalid: fn(&str)) -> *mut u8 {
    let stdin = __acrt_iob_func(0);
    gets_line(buf, capacity, invalid, || {
        let ch = fgetc(stdin);
        (ch >= 0).then_some(ch as u8)
    })
}

pub unsafe extern "win64" fn gets(buf: *mut u8) -> *mut u8 {
    gets_s(buf, usize::MAX)
}

pub unsafe extern "win64" fn _getws_s(buf: *mut u16, capacity: usize) -> *mut u16 {
    getws_s_impl(buf, capacity, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn getws_s_impl(buf: *mut u16, capacity: usize, invalid: fn(&str)) -> *mut u16 {
    let stdin = __acrt_iob_func(0);
    let cp = super::locale::mb_cp();
    gets_line(buf, capacity, invalid, || {
        let ch = read_stream_wide_cp(stdin, cp);
        (ch != WEOF).then_some(ch as u16)
    })
}

pub unsafe extern "win64" fn _getws(buf: *mut u16) -> *mut u16 {
    _getws_s(buf, usize::MAX)
}

pub unsafe extern "win64" fn fgets(buf: *mut u8, n: i32, fp: *mut FILE) -> *mut u8 {
    if buf.is_null() || n <= 0 {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    let _l = Locked::new();
    let r = with_stream(fp as *mut c_void, |s| {
        let mut i = 0usize;
        while (i as i32) < n - 1 {
            match s.getc() {
                Some(b) => {
                    *buf.add(i) = b;
                    i += 1;
                    if b == b'\n' {
                        break;
                    }
                }
                None => break,
            }
        }
        *buf.add(i) = 0;
        i
    });
    match r {
        Some(0) | None => std::ptr::null_mut(),
        Some(_) => buf,
    }
}

pub unsafe extern "win64" fn ungetc(c: i32, fp: *mut FILE) -> i32 {
    if c == -1 {
        return -1;
    }
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| {
        if !s.readable {
            return -1;
        }
        s.unget.push(c as u8);
        s.err = false;
        s.eof = false;
        legacy_byte_header(fp, s);
        c & 0xFF
    })
    .unwrap_or(-1)
}
pub unsafe extern "win64" fn _ungetc_nolock(c: i32, fp: *mut FILE) -> i32 {
    ungetc(c, fp)
}

pub(crate) const WEOF: u32 = 0xFFFF;

// Wine 12.0-rc2 dlls/msvcrt/file.c, _fgetwc_nolock, _fputwc_nolock
// and _ungetwc_nolock. Only ANSI text streams translate through LC_CTYPE.
// Binary streams store raw UTF-16LE, and Unicode text streams translate
// from UTF-16LE to the file encoding in write_fd.
fn encode_wide(fd: i32, units: &[u16], cp: u32) -> Result<Vec<u8>, ()> {
    if fd_info(fd).mode == TextMode::AnsiText {
        return super::convert::wc_encode_slice_cp(cp, units);
    }
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for &unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

pub(super) unsafe fn read_stream_wide_cp(fp: *mut FILE, cp: u32) -> u32 {
    let _l = Locked::new();
    let r = with_stream(fp as *mut c_void, |s| {
        if fd_info(s.fd).mode != TextMode::AnsiText {
            let lo = s.getc()?;
            let hi = s.getc()?;
            return Some(u16::from_le_bytes([lo, hi]) as u32);
        }
        if cp == 65001 {
            if let Some(low) = s.next_low() {
                s.pending_lows.pop();
                return Some(low as u32);
            }
        }
        let b0 = s.getc()?;
        if b0 < 0x80 || cp == 0 {
            return Some(b0 as u32);
        }
        if cp == 65001 {
            let need = match b0 {
                0xC2..=0xDF => 1,
                0xE0..=0xEF => 2,
                0xF0..=0xF4 => 3,
                _ => {
                    s.err = true;
                    errno::set(EILSEQ);
                    return None;
                }
            };
            let mut v = [b0; 4];
            for slot in &mut v[1..=need] {
                match s.getc() {
                    Some(b) => *slot = b,
                    None => {
                        s.err = true;
                        errno::set(EILSEQ);
                        return None;
                    }
                }
            }
            match std::str::from_utf8(&v[..=need]) {
                Ok(st) => {
                    let mut units = st.encode_utf16();
                    let first = units.next()?;
                    if let Some(low) = units.next() {
                        s.pending_lows.push((s.unget.len(), low));
                    }
                    Some(first as u32)
                }
                Err(_) => {
                    s.err = true;
                    errno::set(EILSEQ);
                    None
                }
            }
        } else {
            let is_lead = crate::kernel32::string::IsDBCSLeadByteEx(cp, b0) != 0;
            let bytes = if is_lead {
                match s.getc() {
                    Some(b1) => vec![b0, b1],
                    None => {
                        s.err = true;
                        errno::set(EILSEQ);
                        return None;
                    }
                }
            } else {
                vec![b0]
            };
            match crate::kernel32::string::decode_cp_to_utf16_strict(cp, &bytes, true) {
                Ok(w) if !w.is_empty() && !w.contains(&0xFFFD) => Some(w[0] as u32),
                _ => {
                    s.err = true;
                    errno::set(EILSEQ);
                    None
                }
            }
        }
    });
    r.flatten().unwrap_or(WEOF)
}

pub unsafe extern "win64" fn fgetwc(fp: *mut FILE) -> u32 {
    read_stream_wide_cp(fp, super::locale::mb_cp())
}
pub unsafe extern "win64" fn getwc(fp: *mut FILE) -> u32 {
    fgetwc(fp)
}
pub unsafe extern "win64" fn _fgetwc_nolock(fp: *mut FILE) -> u32 {
    fgetwc(fp)
}

/// Write wide code units to a `FILE*` stream using an explicit `LC_CTYPE` code page
/// (used by `_fwprintf_l` / `__stdio_common_vfwprintf*`).
/// Unicode text streams and binary streams receive UTF-16LE bytes.
pub unsafe fn write_stream_wide_cp(fp: *mut c_void, units: &[u16], cp: u32) -> i32 {
    try_write_stream_wide_cp(fp, units, cp).unwrap_or_else(|| {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("stream is not a FILE*");
        -1
    })
}

pub(crate) unsafe fn try_write_stream_wide_cp(fp: *mut c_void, units: &[u16], cp: u32) -> Option<i32> {
    let _l = Locked::new();
    with_stream(fp, |st| {
        let bytes = match encode_wide(st.fd, units, cp) {
            Ok(bytes) => bytes,
            Err(()) => {
                st.err = true;
                errno::set(EILSEQ);
                return -1;
            }
        };
        if st.write(&bytes) == bytes.len() {
            units.len() as i32
        } else {
            -1
        }
    })
}

/// Direct wide output uses LC_CTYPE only on ANSI text streams.
pub unsafe fn write_stream_wide(fp: *mut c_void, units: &[u16]) -> i32 {
    write_stream_wide_cp(fp, units, super::locale::mb_cp())
}

pub unsafe extern "win64" fn fputwc(c: u16, fp: *mut FILE) -> u32 {
    if write_stream_wide(fp.cast(), &[c]) == 1 { c as u32 } else { WEOF }
}
pub unsafe extern "win64" fn putwc(c: u16, fp: *mut FILE) -> u32 {
    fputwc(c, fp)
}
pub unsafe extern "win64" fn _fputwc_nolock(c: u16, fp: *mut FILE) -> u32 {
    fputwc(c, fp)
}

pub unsafe extern "win64" fn fputws(s: *const u16, fp: *mut FILE) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let units = crate::strings::read_wide_units_z(s, crate::strings::DEFAULT_MAX_STR_LEN);
    if write_stream_wide(fp as *mut c_void, &units) < 0 { -1 } else { 0 }
}

pub unsafe extern "win64" fn _putws(s: *const u16) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("_putws: null string");
        return WEOF as i32;
    }
    let mut units = crate::strings::read_wide_units_z(s, usize::MAX);
    units.push(b'\n' as u16);
    if write_stream_wide(__acrt_iob_func(1).cast(), &units) < 0 {
        WEOF as i32
    } else {
        0
    }
}

/// Restore scanner lookahead in forward UTF-16 order. A lookahead that
/// ends after the high surrogate must restore the entire UTF-8 character.
pub(super) unsafe fn unget_scan_wide_cp(units: &[u32], fp: *mut FILE, cp: u32) -> bool {
    let Ok(mut wide) = units.iter().map(|&u| u16::try_from(u)).collect::<Result<Vec<_>, _>>() else {
        return false;
    };
    if wide.is_empty() {
        return true;
    }
    let _lock = Locked::new();
    with_stream(fp.cast(), |s| {
        let utf8 = cp == 65001 && fd_info(s.fd).mode == TextMode::AnsiText;
        let tail = s.next_low().filter(|_| utf8 && matches!(wide.last(), Some(0xd800..=0xdbff)));
        if let Some(low) = tail {
            wide.push(low);
        }
        // If the scanner consumed just a high surrogate, its first
        // unconsumed unit is already the second half of a UTF-8 scalar.
        let head = wide.first().copied().filter(|u| utf8 && (0xdc00..=0xdfff).contains(u));
        let Ok(bytes) = encode_wide(s.fd, &wide[usize::from(head.is_some())..], cp) else {
            return false;
        };
        if tail.is_some() {
            s.pending_lows.pop();
        }
        s.unget.extend(bytes.into_iter().rev());
        if let Some(low) = head {
            s.pending_lows.push((s.unget.len(), low));
        }
        s.eof = false;
        legacy_byte_header(fp, s);
        true
    })
    .unwrap_or(false)
}

unsafe fn unget_wide_unit(c: u32, fp: *mut FILE, cp: u32) -> u32 {
    if c == WEOF {
        return WEOF;
    }
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| {
        if !s.readable {
            return WEOF;
        }
        let Ok(bytes) = encode_wide(s.fd, &[c as u16], cp) else {
            return WEOF;
        };
        for b in bytes.iter().rev() {
            s.unget.push(*b);
        }
        s.err = false;
        s.eof = false;
        legacy_byte_header(fp, s);
        c
    })
    .unwrap_or(WEOF)
}

pub unsafe extern "win64" fn ungetwc(c: u32, fp: *mut FILE) -> u32 {
    // Windows wint_t occupies only the low 16 bits, including the WEOF sentinel.
    unget_wide_unit(u32::from(c as u16), fp, super::locale::mb_cp())
}

pub unsafe extern "win64" fn fgetws(buf: *mut u16, n: i32, fp: *mut FILE) -> *mut u16 {
    if buf.is_null() || n <= 0 {
        return std::ptr::null_mut();
    }
    let mut i = 0usize;
    while (i as i32) < n - 1 {
        let c = fgetwc(fp);
        if c == WEOF {
            break;
        }
        buf.add(i).write_unaligned(c as u16);
        i += 1;
        if c == '\n' as u32 {
            break;
        }
    }
    buf.add(i).write_unaligned(0);
    if i == 0 {
        std::ptr::null_mut()
    } else {
        buf
    }
}

pub unsafe extern "win64" fn feof(fp: *mut FILE) -> i32 {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| (s.eof && s.unget.is_empty() && s.rpos >= s.rbuf.len()) as i32).unwrap_or(0)
}
pub unsafe extern "win64" fn ferror(fp: *mut FILE) -> i32 {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| s.err as i32).unwrap_or(0)
}
pub unsafe extern "win64" fn clearerr(fp: *mut FILE) {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| {
        s.err = false;
        s.eof = false;
        legacy_byte_header(fp, s);
    });
}
pub unsafe extern "win64" fn clearerr_s(fp: *mut FILE) -> i32 {
    clearerr(fp);
    0
}

pub unsafe extern "win64" fn _fileno(fp: *mut FILE) -> i32 {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| s.fd).unwrap_or_else(|| {
        errno::set(EINVAL);
        -1
    })
}

pub unsafe extern "win64" fn _fseeki64(fp: *mut FILE, off: i64, whence: i32) -> i32 {
    if !(0..=2).contains(&whence) {
        errno::set(EINVAL);
        return -1;
    }
    let _l = Locked::new();
    with_stream(fp.cast(), |s| {
        let result = s.seek(off, whence);
        if result == 0 {
            let flags = std::ptr::addr_of_mut!((*fp)._flag);
            let bits = flags.read_unaligned();
            if bits & IORW != 0 {
                flags.write_unaligned(bits & !(IOREAD | IOWRT));
            }
        }
        legacy_byte_header(fp, s);
        result
    })
    .unwrap_or(-1)
}
pub unsafe extern "win64" fn fseek(fp: *mut FILE, off: i32, whence: i32) -> i32 {
    _fseeki64(fp, off as i64, whence)
}
pub unsafe extern "win64" fn _fseek_nolock(fp: *mut FILE, off: i32, whence: i32) -> i32 {
    fseek(fp, off, whence)
}
pub unsafe extern "win64" fn _fseeki64_nolock(fp: *mut FILE, off: i64, whence: i32) -> i32 {
    _fseeki64(fp, off, whence)
}
pub unsafe extern "win64" fn _ftelli64(fp: *mut FILE) -> i64 {
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| s.tell()).unwrap_or(-1)
}
pub unsafe extern "win64" fn ftell(fp: *mut FILE) -> i32 {
    let r = _ftelli64(fp);
    if r > i32::MAX as i64 {
        errno::set(EINVAL);
        return -1;
    }
    r as i32
}
pub unsafe extern "win64" fn _ftell_nolock(fp: *mut FILE) -> i32 {
    ftell(fp)
}
pub unsafe extern "win64" fn _ftelli64_nolock(fp: *mut FILE) -> i64 {
    _ftelli64(fp)
}
pub unsafe extern "win64" fn rewind(fp: *mut FILE) {
    _fseeki64(fp, 0, 0);
    clearerr(fp);
}
pub unsafe extern "win64" fn fgetpos(fp: *mut FILE, pos: *mut i64) -> i32 {
    if pos.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let p = _ftelli64(fp);
    if p < 0 {
        return -1;
    }
    pos.write_unaligned(p);
    0
}
pub unsafe extern "win64" fn fsetpos(fp: *mut FILE, pos: *const i64) -> i32 {
    if pos.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    _fseeki64(fp, pos.read_unaligned(), 0)
}

pub unsafe extern "win64" fn setvbuf(fp: *mut FILE, buf: *mut u8, mode: i32, size: usize) -> i32 {
    setvbuf_impl(fp, buf, mode, size, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn setvbuf_impl(
    fp: *mut FILE, _buf: *mut u8, mode: i32, size: usize, invalid: fn(&str),
) -> i32 {
    // _IOFBF 0, _IOLBF 0x40, _IONBF 4. The CRT treats _IOLBF as _IOFBF.
    if fp.is_null() || (mode != 4 && !(2..=i32::MAX as usize).contains(&size)) {
        errno::set(EINVAL);
        invalid("setvbuf: stream or size");
        return -1;
    }
    let m = match mode {
        0 | 0x40 => BufMode::Full,
        4 => BufMode::None,
        _ => {
            errno::set(EINVAL);
            invalid("setvbuf: mode");
            return -1;
        }
    };
    let _l = Locked::new();
    with_stream(fp as *mut c_void, |s| {
        s.flush();
        s.mode = m;
        if size >= 2 {
            s.bufsize = size.min(1 << 20);
        }
        legacy_byte_header(fp, s);
        0
    })
    .unwrap_or(-1)
}
pub unsafe extern "win64" fn setbuf(fp: *mut FILE, buf: *mut u8) {
    if buf.is_null() {
        setvbuf(fp, buf, 4, 0);
    } else {
        setvbuf(fp, buf, 0, 512);
    }
}

pub unsafe extern "win64" fn _lock_file(_fp: *mut FILE) {
    STDIO_LOCK.acquire();
}
pub unsafe extern "win64" fn _unlock_file(_fp: *mut FILE) {
    STDIO_LOCK.release();
}

/// `_get_stream_buffer_pointers(FILE*, char*** base, char*** ptr, int** cnt)`
pub unsafe extern "win64" fn _get_stream_buffer_pointers(
    fp: *mut FILE,
    base: *mut *mut *mut u8,
    ptr: *mut *mut *mut u8,
    cnt: *mut *mut i32,
) -> i32 {
    if fp.is_null() {
        errno::set(EINVAL);
        return EINVAL;
    }
    if !base.is_null() {
        base.write_unaligned(std::ptr::addr_of_mut!((*fp)._base));
    }
    if !ptr.is_null() {
        ptr.write_unaligned(std::ptr::addr_of_mut!((*fp)._ptr));
    }
    if !cnt.is_null() {
        cnt.write_unaligned(std::ptr::addr_of_mut!((*fp)._cnt));
    }
    0
}

pub unsafe extern "win64" fn _getmaxstdio() -> i32 {
    STREAM_LIMITS.lock().unwrap().limit as i32
}
pub unsafe extern "win64" fn _setmaxstdio(n: i32) -> i32 {
    if !(IOB_ENTRIES as i32..=MAX_STREAMS as i32).contains(&n) {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("_setmaxstdio: limit outside UCRT range");
        return -1;
    }
    let mut slots = STREAM_LIMITS.lock().unwrap();
    let new_limit = n as usize;
    if new_limit < slots.limit && slots.used[new_limit..slots.limit].iter().any(|&used| used) {
        return -1;
    }
    slots.limit = new_limit;
    n
}

pub unsafe extern "win64" fn tmpfile() -> *mut FILE {
    let Some(slot) = StreamSlot::reserve() else {
        return std::ptr::null_mut();
    };
    let file = std::env::temp_dir().join(format!("ucrt-{}-{}", std::process::id(), libc::arc4random()));
    let c = std::ffi::CString::new(file.as_os_str().as_encoded_bytes()).unwrap();
    let fd = libc::open(c.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC, 0o600);
    if fd < 0 {
        errno::set_from_host();
        return std::ptr::null_mut();
    }
    // Publish only an anonymous file. Its last descriptor owns its lifetime,
    // including when fclose is called through _rmtmp or _fcloseall.
    if libc::unlink(c.as_ptr()) < 0 {
        errno::set_from_host();
        libc::close(fd);
        return std::ptr::null_mut();
    }
    set_fd_info(fd, FdInfo {
        mode: TextMode::Binary, win_mode: O_BINARY, raw: false,
        legacy: LegacyFd::new(fd, 0), osf_handle: None,
    });
    let _l = Locked::new();
    let mode = ModeFlags {
        oflag: O_RDWR | O_BINARY, readable: true, writable: true,
        commit: false, write_bom: false, detect_bom: false,
    };
    new_stream(slot, fd, &mode, true)
}

pub unsafe extern "win64" fn tmpfile_s(out: *mut *mut FILE) -> i32 {
    open_stream_result(out, true, || tmpfile())
}

// Wine UCRT forwards these spellings to the same stream operations.
// @exports _fgetchar _fputchar _getwc_nolock _putwc_nolock _fgetwchar _fputwchar
pub use self::{
    _fgetwc_nolock as _getwc_nolock, _fputwc_nolock as _putwc_nolock,
    getchar as _fgetchar, getwchar as _fgetwchar, putchar as _fputchar, putwchar as _fputwchar,
};

pub unsafe extern "win64" fn getwchar() -> u32 {
    fgetwc(__acrt_iob_func(0))
}

pub unsafe extern "win64" fn putwchar(c: u16) -> u32 {
    fputwc(c, __acrt_iob_func(1))
}

// Wine 12.0-rc2 dlls/msvcrt/errno.c. Preserve the caller's code page
// bytes through stderr, including non-UTF-8 prefixes.
unsafe fn write_errno_line(prefix: Vec<u8>) {
    write_stream_bytes(__acrt_iob_func(2).cast(), &errno::error_line(prefix));
}

pub unsafe extern "win64" fn perror(s: *const u8) {
    write_errno_line(crate::strings::cstr_slice(s).to_vec());
}

pub unsafe extern "win64" fn _wperror(s: *const u16) {
    let units = crate::strings::read_wide_units_z(s, usize::MAX);
    match super::convert::wc_encode_slice_cp(super::locale::mb_cp(), &units) {
        Ok(bytes) => write_errno_line(bytes),
        Err(()) => errno::set(EILSEQ),
    }
}

// The CRT uses the same stream state for the explicit _nolock entry points.
// @exports _fclose_nolock _ungetwc_nolock
pub use self::{fclose as _fclose_nolock, ungetwc as _ungetwc_nolock};

#[cfg(test)]
mod tests {
    use super::*;

    // Redirect only the CRT stream table. Never replace a test runner's host
    // descriptors or consume terminal input. Restore the old stream on unwind.
    struct TestStream {
        standard: *mut FILE,
        temporary: *mut FILE,
    }

    impl TestStream {
        unsafe fn redirect(number: u32) -> Self {
            let pair = Self { standard: __acrt_iob_func(number), temporary: tmpfile() };
            assert!(!pair.temporary.is_null());
            pair.swap();
            pair
        }

        fn swap(&self) {
            let _lock = Locked::new();
            with_table(|table| {
                let [Some(a), Some(b)] = table.map.get_disjoint_mut([
                    &(self.standard as usize),
                    &(self.temporary as usize),
                ]) else {
                    unreachable!();
                };
                std::mem::swap(a, b);
                // A normal fread or ungetc also updates the legacy FILE
                // header. Restore that guest-visible state with the stream.
                unsafe {
                    std::ptr::swap_nonoverlapping(
                        self.standard.cast::<std::mem::MaybeUninit<u8>>(),
                        self.temporary.cast::<std::mem::MaybeUninit<u8>>(),
                        std::mem::size_of::<FILE>(),
                    );
                }
            });
        }
    }

    impl Drop for TestStream {
        fn drop(&mut self) {
            self.swap();
            unsafe { fclose(self.temporary) };
        }
    }

    unsafe extern "win64" fn ignore_line_error(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}

    #[test]
    fn recursive_lock_rejects_non_owner_release_and_keeps_full_depth() {
        let lock = RecLock::new();
        lock.acquire();
        lock.acquire();
        std::thread::scope(|scope| {
            scope.spawn(|| lock.release());
        });
        assert_eq!(*lock.st.lock().unwrap(), (host_tid(), 2));
        lock.release();
        lock.release();
        assert_eq!(*lock.st.lock().unwrap(), (0, 0));
        // Exercise the old 32-bit wrap boundary without billions of calls.
        *lock.st.lock().unwrap() = (host_tid(), u32::MAX as u64);
        lock.acquire();
        assert_eq!(lock.st.lock().unwrap().1, 1u64 << 32);
        lock.release();
        assert_eq!(lock.st.lock().unwrap().1, u32::MAX as u64);
    }

    #[test]
    fn maxstdio_reserves_slots_before_open_and_never_evicts_a_stream() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        struct Restore(i32, usize);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    _setmaxstdio(self.0);
                    set_handler(self.1);
                }
            }
        }
        unsafe {
            let get: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_getmaxstdio").unwrap());
            let set: unsafe extern "win64" fn(i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_setmaxstdio").unwrap());
            let _restore = Restore(get(), set_handler(ignore_line_error as *const () as usize));
            assert_eq!(set(8192), 8192);
            for bad in [i32::MIN, 2, 8193] {
                errno::set(0);
                assert_eq!((set(bad), errno::get(), get()), (-1, EINVAL, 8192));
            }
            // Include any existing streams in the baseline. Leave their
            // slots undisturbed even if there are holes below the last one.
            let base = STREAM_LIMITS.lock().unwrap().used.iter()
                .rposition(|&used| used).map_or(IOB_ENTRIES, |index| index + 1) as i32;
            assert_eq!(set(base), base);
            let mut holes = Vec::new();
            while let Some(slot) = StreamSlot::reserve() {
                holes.push(slot);
            }
            let mut out = std::ptr::dangling_mut::<FILE>();
            assert_eq!(tmpfile_s(&mut out), errno::EMFILE);
            assert!(out.is_null());
            assert_eq!(set(base + 2), base + 2);
            let a = tmpfile();
            let b = tmpfile();
            assert!(!a.is_null() && !b.is_null());
            let fd = libc::dup(_fileno(b));
            assert!(fd >= 0);
            assert!(fdopen_str(fd, "rb").is_null());
            assert_eq!(errno::get(), errno::EMFILE);
            assert!(fd_valid(fd));
            assert_eq!(fclose(a), 0);
            assert_eq!((set(base + 1), get()), (-1, base + 2));
            assert_eq!(fwrite(b"x".as_ptr().cast(), 1, 1, b), 1);
            let wrapped = fdopen_str(fd, "rb");
            assert!(!wrapped.is_null());
            assert_eq!(fclose(b), 0);
            assert_eq!(set(base + 1), base + 1);
            rewind(wrapped);
            assert_eq!(fgetc(wrapped), b'x' as i32);
            assert_eq!(fclose(wrapped), 0);

            // Every contender attempts to reserve the same single free
            // slot before the winner releases it.
            let barrier = std::sync::Barrier::new(4);
            let successes = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        let slot = StreamSlot::reserve();
                        if slot.is_some() {
                            successes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        barrier.wait();
                        drop(slot);
                    });
                }
            });
            assert_eq!(successes.into_inner(), 1);
            assert_eq!(set(base), base);
        }
    }

    #[test]
    fn temporary_descriptor_and_handle_copies_retain_the_original_file() {
        let dir = std::env::temp_dir().join(format!("crt-delete-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\", &dir);
        let guest = b"R:\\held.dat\0".as_ptr();
        let host = dir.join("held.dat");
        unsafe {
            let saved = errno::get();
            let saved_dos = errno::__doserrno().read_unaligned();
            let fd = _open(guest, O_RDWR | O_BINARY | O_CREAT | O_EXCL | O_TEMPORARY, 0x180);
            assert!(fd >= 0);
            assert_eq!(write_fd(fd, b"data"), 4);
            let copy = _dup(fd);
            assert!(copy >= 0);
            assert_eq!(_close(fd), 0);
            assert_eq!(std::fs::read(&host).unwrap(), b"data");
            let alias = _get_osfhandle(copy) as crate::types::HANDLE;
            let sibling = crate::handles::duplicate(alias).unwrap();
            let target = tmpfile();
            assert!(!target.is_null());
            assert_eq!(_dup2(copy, _fileno(target)), 0);
            assert_eq!(_close(copy), 0);
            assert_eq!(fclose(target), 0);
            assert_eq!(std::fs::read(&host).unwrap(), b"data");
            assert!(crate::handles::close(sibling));
            assert!(!host.exists());

            // A close must never unlink a replacement at the old pathname.
            let file = fopen(guest, b"wbD\0".as_ptr());
            assert!(!file.is_null());
            assert_eq!(fwrite(b"held".as_ptr().cast(), 1, 4, file), 4);
            let moved = dir.join("moved.dat");
            std::fs::rename(&host, &moved).unwrap();
            std::fs::write(&host, b"replacement").unwrap();
            assert_eq!(fclose(file), 0);
            assert_eq!(std::fs::read(&host).unwrap(), b"replacement");
            assert_eq!(std::fs::read(&moved).unwrap(), b"held");
            std::fs::remove_file(&host).unwrap();
            // A caller asking for both temporary ownership and truncation
            // must fail before touching the target of a final symlink.
            std::os::unix::fs::symlink(&moved, &host).unwrap();
            assert!(fopen(guest, b"wbD\0".as_ptr()).is_null());
            assert_eq!(errno::get(), EACCES);
            assert!(host.is_symlink());
            assert_eq!(std::fs::read(&moved).unwrap(), b"held");
            std::fs::remove_file(&host).unwrap();
            std::fs::remove_file(moved).unwrap();
            errno::_set_doserrno(saved_dos);
            errno::set(saved);
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shared_opens_respect_both_access_masks_and_never_truncate_on_denial() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;

        let dir = std::env::temp_dir().join(format!("share-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\", &dir);
        let original = dir.join("source.dat");
        let alias = dir.join("alias.dat");
        std::fs::write(&original, b"intact").unwrap();
        std::fs::hard_link(&original, &alias).unwrap();
        let source = b"R:\\source.dat\0".as_ptr();
        let link = b"R:\\alias.dat\0".as_ptr();
        let wide = crate::strings::to_wide_z(r"R:\alias.dat");
        let read = crate::strings::to_wide_z("rb");
        unsafe {
            let previous = errno::get();
            let saved_dos = errno::__doserrno().read_unaligned();
            init_descriptor_exports();
            let exclusive = fopen(source, b"wbx\0".as_ptr());
            assert!(exclusive.is_null());
            assert_eq!(errno::get(), errno::EEXIST);
            assert_eq!(std::fs::read(&original).unwrap(), b"intact");
            let private = fopen(source, b"rbN\0".as_ptr());
            assert!(!private.is_null());
            let private_fd = _fileno(private);
            assert_eq!(legacy_fd_snapshot(private_fd).1 & WX_DONTINHERIT, WX_DONTINHERIT);
            assert_eq!(fclose(private), 0);
            for (first, sh, allow_read, allow_write) in [
                (O_RDONLY, SH_DENYRW, false, false),
                (O_RDONLY, SH_DENYWR, true, false),
                (O_WRONLY, SH_DENYRD, false, true),
                (O_RDWR, SH_DENYNO, true, true),
                (O_RDONLY, SH_SECURE, true, false),
                (O_WRONLY, SH_SECURE, false, false),
            ] {
                let fd = _sopen(source, first | O_BINARY, sh, 0);
                assert!(fd >= 0);
                let rp = _wfsopen(wide.as_ptr(), read.as_ptr(), SH_DENYNO);
                assert_eq!(!rp.is_null(), allow_read);
                if !rp.is_null() {
                    assert_eq!(fclose(rp), 0);
                }
                let wp = _fsopen(link, b"ab\0".as_ptr(), SH_DENYNO);
                assert_eq!(!wp.is_null(), allow_write);
                if !wp.is_null() {
                    assert_eq!(fclose(wp), 0);
                }
                assert_eq!(_close(fd), 0);
            }

            // The second opener's denial must also respect prior access.
            let reader = _open(source, O_RDONLY | O_BINARY, 0);
            assert!(reader >= 0);
            assert_eq!(_wsopen(wide.as_ptr(), O_WRONLY, SH_DENYRD, 0), -1);
            assert_eq!(errno::get(), EACCES);
            assert_eq!(_close(reader), 0);

            let held = _sopen(source, O_RDWR | O_BINARY, SH_DENYRW, 0);
            assert!(held >= 0);
            let copy = _dup(held);
            assert!(copy >= 0);
            assert_eq!(_close(held), 0);
            let mut bytes = [0xccu8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                _wsopen_s(out, wide.as_ptr(), O_WRONLY | O_TRUNC | O_WTEXT, SH_DENYNO, 0),
                EACCES
            );
            assert_eq!(errno::__doserrno().read_unaligned(), 32); // ERROR_SHARING_VIOLATION
            assert_eq!(bytes, [0xcc, 0xff, 0xff, 0xff, 0xff, 0xcc]);
            let target = tmpfile();
            assert!(!target.is_null());
            let target_fd = _fileno(target);
            assert_eq!(_dup2(copy, target_fd), 0);
            assert_eq!(_close(copy), 0);
            assert!(fopen(link, b"wb\0".as_ptr()).is_null());
            let h = _get_osfhandle(target_fd) as crate::types::HANDLE;
            let sibling = crate::handles::duplicate(h).unwrap();
            assert_eq!(fclose(target), 0);
            assert_eq!(_open(link, O_RDWR | O_TRUNC, 0), -1);
            assert_eq!(std::fs::read(&original).unwrap(), b"intact");
            assert!(crate::handles::close(sibling));

            let mut output = std::ptr::null_mut();
            assert_eq!(fopen_s(&mut output, source, b"wb\0".as_ptr()), 0);
            assert_eq!(_open(link, O_RDONLY, 0), -1);
            assert_eq!(fwrite(b"new".as_ptr().cast(), 1, 3, output), 3);
            assert_eq!(fclose(output), 0);
            assert_eq!(std::fs::read(&alias).unwrap(), b"new");
            // Reopening the same inode releases this stream's deny mode.
            // A live duplicate still denies truncation until it too closes.
            let first = _fsopen(source, b"rb\0".as_ptr(), SH_DENYWR);
            assert!(!first.is_null());
            let wb = crate::strings::to_wide_z("wb");
            assert_eq!(_wfreopen(wide.as_ptr(), wb.as_ptr(), first), first);
            assert_eq!(fwrite(b"kept".as_ptr().cast(), 1, 4, first), 4);
            assert_eq!(fclose(first), 0);
            let second = _fsopen(source, b"rb\0".as_ptr(), SH_DENYWR);
            assert!(!second.is_null());
            let other = _dup(_fileno(second));
            assert!(other >= 0);
            let mut reopened = second;
            assert_eq!(freopen_s(&mut reopened, link, b"wb\0".as_ptr(), second), EACCES);
            assert!(reopened.is_null());
            assert_eq!(std::fs::read(&original).unwrap(), b"kept");
            assert_eq!(_close(other), 0);
            let old = set_handler(ignore_line_error as *const () as usize);
            assert_eq!(_sopen_s(out, source, O_RDONLY, 0x99, 0), EINVAL);
            set_handler(old);
            assert_eq!(out.read_unaligned(), -1);
            assert_eq!(_sopen(source, O_RDONLY, 0, 0), -1);
            assert_eq!(errno::get(), EINVAL);
            errno::_set_doserrno(saved_dos);
            errno::set(previous);
        }
        std::fs::remove_file(alias).unwrap();
        std::fs::remove_file(original).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    // Read exactly the offsets used by a Win64 CRT caller through its
    // imported __pioinfo block table, without relying on Rust field access.
    unsafe fn legacy_fd_snapshot(fd: i32) -> (isize, u8, u8) {
        let slot = |blocks: *const (), stride: usize| {
            let base = blocks.cast::<*const u8>().add(fd as usize / 32).read_unaligned();
            assert!(!base.is_null());
            base.add((fd as usize % 32) * stride)
        };
        let old = slot(crate::msvcrt::ioinfo::__pioinfo, 56);
        let vc = slot(crate::msvcrt::ioinfo::VC_PIOINFO, 88);
        let handle = old.cast::<isize>().read_unaligned();
        let flags = old.add(8).read();
        assert_eq!(vc.cast::<isize>().read_unaligned(), handle);
        assert_eq!(vc.add(8).read(), flags);
        (handle, flags, vc.add(56).read())
    }

    #[test]
    fn isatty_reports_guest_character_devices_only() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        let dir = std::env::temp_dir().join(format!("crt-device-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\", &dir);
        unsafe {
            init_descriptor_exports();
            let saved = errno::get();
            let old = set_handler(ignore_line_error as *const () as usize);
            assert_eq!(_isatty(-1), 0);
            assert_eq!(errno::get(), EBADF);
            set_handler(old);
            let null = _open(b"R:\\NUL\0".as_ptr(), O_CREAT | O_RDWR | O_BINARY, 0x180);
            assert!(null >= 0);
            assert_eq!(_isatty(null), 0x40);
            assert_eq!(legacy_fd_snapshot(null).1 & WX_TTY, WX_TTY);
            assert_eq!(write_fd(null, b"discard"), 7);
            assert_eq!(_close(null), 0);
            assert!(!dir.join("NUL").exists());
            let file = tmpfile();
            assert!(!file.is_null());
            assert_eq!(_isatty(_fileno(file)), 0);
            assert_eq!(fclose(file), 0);
            let mut pipe = [-1; 2];
            assert_eq!(_pipe(pipe.as_mut_ptr(), 0, O_BINARY), 0);
            for fd in pipe {
                assert_eq!(_isatty(fd), 0);
                assert_eq!(_close(fd), 0);
            }
            errno::set(saved);
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn translated_reads_track_text_eof_and_first_raw_lf_until_repositioned() {
        unsafe {
            init_descriptor_exports();
            for mode in [O_TEXT, O_U16TEXT, O_U8TEXT] {
                let fp = tmpfile();
                assert!(!fp.is_null());
                let fd = _fileno(fp);
                let units = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
                let text = "\nA\u{1a}\r\nZ";
                let input = if mode == O_U16TEXT { units(text) } else { text.as_bytes().to_vec() };
                assert_eq!(fwrite(input.as_ptr().cast(), 1, input.len(), fp), input.len());
                rewind(fp);
                assert_eq!(_setmode(fd, mode), O_BINARY);
                let mut bytes = [0xccu8; 34];
                let out = bytes.as_mut_ptr().add(1);
                let prefix = if mode == O_TEXT { b"\nA".to_vec() } else { units("\nA") };
                assert_eq!(read_fd(fd, out, 32), prefix.len() as isize);
                assert_eq!(&bytes[1..=prefix.len()], &prefix);
                assert_eq!((bytes[0], bytes[33]), (0xcc, 0xcc));
                assert_eq!(legacy_fd_snapshot(fd).1 & (WX_ATEOF | WX_READNL), WX_ATEOF | WX_READNL);
                assert_eq!(_eof(fd), 1);
                assert_eq!(read_fd(fd, out, 32), 0);
                let offset = if mode == O_U16TEXT { 6 } else { 3 };
                assert_eq!(_lseeki64(fd, offset, libc::SEEK_SET), offset);
                assert_eq!(_eof(fd), 0);
                let suffix = if mode == O_TEXT { b"\nZ".to_vec() } else { units("\nZ") };
                assert_eq!(read_fd(fd, out, 32), suffix.len() as isize);
                assert_eq!(&bytes[1..=suffix.len()], &suffix);
                // CRLF translates to LF but the raw read started with CR.
                assert_eq!(legacy_fd_snapshot(fd).1 & (WX_ATEOF | WX_READNL), 0);
                assert_eq!(read_fd(fd, out, 32), 0);
                assert_ne!(legacy_fd_snapshot(fd).1 & WX_ATEOF, 0);
                rewind(fp);
                assert_ne!(_setmode(fd, O_BINARY), -1);
                assert_eq!(read_fd(fd, out, 32), input.len() as isize);
                assert_eq!(&bytes[1..=input.len()], &input);
                assert_eq!(fclose(fp), 0);
            }
        }
    }

    #[test]
    fn stream_ctrl_z_eof_survives_pushback_and_clearerr_until_seek() {
        unsafe {
            // Wine dlls/msvcrt/tests/file.c, test_ctrlz and the multiple-
            // block fread case. ftell reports the consumed physical bytes.
            let fp = tmpfile();
            assert!(!fp.is_null());
            let data = b"foo\x1a\r\nx";
            assert_eq!(fwrite(data.as_ptr().cast(), 1, data.len(), fp), data.len());
            rewind(fp);
            assert_eq!(_setmode(_fileno(fp), O_TEXT), O_BINARY);
            let mut line = [0xcc; 16];
            assert_eq!(fgets(line.as_mut_ptr(), 16, fp), line.as_mut_ptr());
            assert_eq!(&line[..4], b"foo\0");
            assert_eq!(ftell(fp), data.len() as i32);
            assert_ne!(feof(fp), 0);
            let flags = std::ptr::addr_of!((*fp)._flag);
            assert_ne!(flags.read_unaligned() & 0x10, 0);
            clearerr(fp);
            assert_eq!(feof(fp), 0);
            assert_eq!(fgetc(fp), -1);
            assert_eq!(ungetc(b'!' as i32, fp), 33);
            assert_eq!(feof(fp), 0);
            assert_eq!(fgetc(fp), 33);
            assert_eq!(fgetc(fp), -1);
            assert_eq!(fseek(fp, 4, 0), 0);
            assert_eq!(fgetc(fp), b'\n' as i32);
            assert_eq!(fgetc(fp), b'x' as i32);
            assert_eq!(fseek(fp, 65536, 0), 0);
            assert_eq!(fwrite(b"bar".as_ptr().cast(), 1, 3, fp), 3);
            rewind(fp);
            assert_eq!(fread(line.as_mut_ptr().cast(), 1, line.len(), fp), 3);
            assert_eq!(&line[..3], b"foo");
            assert_eq!(fread(line.as_mut_ptr().cast(), 1, line.len(), fp), 0);
            assert_eq!(fseek(fp, 65536, 0), 0);
            assert_eq!(fread(line.as_mut_ptr().cast(), 1, line.len(), fp), 3);
            assert_eq!(&line[..3], b"bar");
            assert_eq!(fclose(fp), 0);
        }
    }

    #[test]
    fn translated_pipe_read_cannot_exchange_lookahead_after_descriptor_replacement() {
        unsafe {
            let saved = errno::get();
            let mut first = [-1; 2];
            let mut second = [-1; 2];
            for pipe in [&mut first, &mut second] {
                assert_eq!(_pipe(pipe.as_mut_ptr(), 0, O_BINARY), 0);
                assert_eq!(_setmode(pipe[0], O_U8TEXT), O_BINARY);
            }
            assert_eq!(_close(first[1]), 0);
            assert_eq!(write_fd(second[1], b"New!"), 4);
            assert_eq!(_close(second[1]), 0);

            let fd = first[0];
            let old = fd_info(fd);
            let mut raw = [0xccu8; 4];
            let dst = raw.as_mut_ptr().add(1);
            // Model a completed pipe read whose descriptor number has
            // been reassigned while the read was blocked. Only one UTF-16
            // unit fits, leaving three unread bytes from the old pipe.
            let (n, _) = read_fd_tracked_inner_with(fd, old, dst, 2, false, |_, data, len| {
                assert_eq!(len, 4);
                data.cast::<[u8; 4]>().write_unaligned(*b"Old!");
                assert_eq!(_dup2(second[0], fd), 0);
                4
            });
            assert_eq!(n, 2);
            assert_eq!(raw, [0xcc, b'O', 0, 0xcc]);
            assert!(!has_u8_pending(fd));
            assert_eq!(read_fd(fd, dst, 2), 2);
            assert_eq!(raw, [0xcc, b'N', 0, 0xcc]);
            assert!(has_u8_pending(fd));

            // A second stale reader must not take the new pipe's bytes.
            let (n, _) = read_fd_tracked_inner_with(fd, old, dst, 2, false, |_, data, _| {
                data.write(b'x');
                1
            });
            assert_eq!(n, 2);
            assert_eq!(raw, [0xcc, b'x', 0, 0xcc]);
            for &expected in b"ew!" {
                assert_eq!(read_fd(fd, dst, 2), 2);
                assert_eq!(raw, [0xcc, expected, 0, 0xcc]);
            }
            assert_eq!(read_fd(fd, dst, 2), 0);
            assert_eq!(_close(fd), 0);
            assert_eq!(_close(second[0]), 0);
            errno::set(saved);
        }
    }

    #[test]
    fn utf16_eof_does_not_wait_for_an_odd_trailing_byte() {
        unsafe {
            let fp = tmpfile();
            assert!(!fp.is_null());
            let fd = _fileno(fp);
            assert_eq!(_setmode(fd, O_U16TEXT), O_BINARY);
            let mut calls = 0;
            let mut out = [0xccu8; 10];
            let (count, pos) = read_fd_tracked_inner_with(
                fd, fd_info(fd), out.as_mut_ptr().add(1), 8, true, |_, dst, len| {
                    calls += 1;
                    assert_eq!(len, 8, "no single-byte lookahead after Ctrl-Z");
                    dst.cast::<[u8; 5]>().write_unaligned([65, 0, 0x1a, 0, 66]);
                    5
                },
            );
            assert_eq!(calls, 1);
            assert_eq!(count, 2);
            assert_eq!(&out[1..3], &[65, 0]);
            assert_eq!((out[0], out[9]), (0xcc, 0xcc));
            assert_eq!(pos, [0, 0, 5]);
            assert_eq!(_eof(fd), 1);
            assert_eq!(fclose(fp), 0);
        }
    }

    #[test]
    fn pipe_eof_survives_failed_seek_without_affecting_raw_console_or_reused_fd() {
        unsafe {
            let previous = errno::get();
            let mut pipe = [-1i32; 2];
            assert_eq!(_pipe(pipe.as_mut_ptr(), 0, O_TEXT), 0);
            let [read, write] = pipe;
            assert_eq!(write_fd(write, b"A\x1aB"), 3);
            assert_eq!(_close(write), 0);
            let mut out = [0u8; 4];
            assert_eq!(read_fd(read, out.as_mut_ptr(), 2), 1);
            assert_eq!(out[0], b'A');
            assert_eq!(_lseeki64(read, 0, libc::SEEK_SET), -1);
            assert_eq!(read_fd(read, out.as_mut_ptr(), 2), 0);
            let old = fd_info(read);
            let copy = _dup(read);
            assert!(copy >= 0);
            assert_eq!(_dup2(copy, read), 0);
            record_read_status(read, old, ReadStatus::default(), 0);
            assert_eq!(fd_info(read).legacy.flags & WX_ATEOF, 0);
            assert_eq!(read_fd(read, out.as_mut_ptr(), 2), 1);
            assert_eq!(out[0], b'B');
            assert_eq!(_close(copy), 0);
            assert_eq!(_close(read), 0);

            // Raw console input bypasses the CRT file translation.
            let raw = FdInfo { raw: true, ..old.duplicate() };
            let (count, _) = read_fd_tracked_inner_with(-1, raw, out.as_mut_ptr(), 2, false,
                |_, buf, _| {
                    buf.write(0x1a);
                    buf.add(1).write(b'B');
                    2
                });
            assert_eq!(count, 2);
            assert_eq!(&out[..2], b"\x1aB");
            errno::set(previous);
        }
    }

    #[test]
    fn legacy_descriptor_views_track_handles_modes_duplication_and_close() {
        unsafe {
            let previous = errno::get();
            let fp = tmpfile();
            assert!(!fp.is_null());
            let fd = _fileno(fp);
            init_descriptor_exports();
            for n in 0..3 {
                if fd_valid(n) {
                    assert_ne!(legacy_fd_snapshot(n).1 & WX_OPEN, 0);
                }
            }
            assert_eq!(legacy_fd_snapshot(fd), (-1, WX_OPEN, 0));
            let h = _get_osfhandle(fd);
            assert_ne!(h, -1);
            assert_eq!(legacy_fd_snapshot(fd), (h, WX_OPEN, 0));
            assert_eq!(_setmode(fd, O_WTEXT), O_BINARY);
            // Switching to _O_WTEXT after open changes the encoding only.
            assert_eq!(legacy_fd_snapshot(fd), (h, WX_OPEN | WX_TEXT, 2));
            init_descriptor_exports();
            assert_eq!(legacy_fd_snapshot(fd), (h, WX_OPEN | WX_TEXT, 2));
            assert_eq!(_setmode(fd, O_U8TEXT), O_WTEXT);
            assert_eq!(legacy_fd_snapshot(fd), (h, WX_OPEN | WX_TEXT, 1));
            let copy = _dup(fd);
            assert!(copy >= 0);
            assert_eq!(legacy_fd_snapshot(copy), (-1, WX_OPEN | WX_TEXT, 1));
            let copy_handle = _get_osfhandle(copy);
            assert_ne!(copy_handle, h);
            assert_ne!(copy_handle, -1);
            assert_eq!(_dup2(copy, copy), 0);
            assert_eq!(legacy_fd_snapshot(copy).0, copy_handle);

            let mut pipe = [-1i32; 2];
            assert_eq!(_pipe(pipe.as_mut_ptr(), 0, O_NOINHERIT | O_BINARY), 0);
            for n in pipe {
                assert_eq!(legacy_fd_snapshot(n), (-1, WX_OPEN | WX_PIPE | WX_DONTINHERIT, 0));
            }
            assert_eq!(_dup2(pipe[1], copy), 0);
            assert_eq!(legacy_fd_snapshot(copy), (-1, WX_OPEN | WX_PIPE, 0));
            assert_eq!(_close(pipe[1]), 0);
            assert_eq!(write_fd(copy, b"x"), 1);
            let mut byte = 0;
            assert_eq!(read_fd(pipe[0], &mut byte, 1), 1);
            assert_eq!(byte, b'x');
            assert_eq!(_close(copy), 0);
            assert_eq!(_close(pipe[0]), 0);
            assert_eq!(fclose(fp), 0);
            for n in [fd, copy, pipe[0], pipe[1]] {
                let (handle, flags, _) = legacy_fd_snapshot(n);
                assert_eq!((handle, flags), (-1, 0));
            }
            errno::set(previous);
        }
    }

    #[test]
    fn legacy_byte_fallbacks_reset_inline_count_and_preserve_stream_state() {
        unsafe {
            let previous = errno::get();
            let fp = tmpfile();
            assert!(!fp.is_null());
            setbuf(fp, std::ptr::null_mut());
            let count = std::ptr::addr_of_mut!((*fp)._cnt);
            let flags = std::ptr::addr_of!((*fp)._flag);
            assert_eq!(flags.read_unaligned() & (IORW | IOREAD | IOWRT), IORW);
            // Wine dlls/msvcrt/tests/file.c test_flsbuf. On an unbuffered
            // stream the fallback must ignore any previous inline count.
            count.write_unaligned(1234);
            assert_eq!(legacy_flsbuf(-1, fp), 255);
            assert_eq!(flags.read_unaligned() & (IORW | IOREAD | IOWRT), IORW | IOWRT);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(std::ptr::addr_of!((*fp)._bufsiz).read_unaligned(), 2);
            assert_eq!(
                std::ptr::addr_of!((*fp)._base).read_unaligned(),
                std::ptr::addr_of_mut!((*fp)._charbuf).cast::<u8>()
            );
            count.write_unaligned(-1);
            assert_eq!(legacy_flsbuf(0x151, fp), 0x51);
            assert_eq!(count.read_unaligned(), 0);

            rewind(fp);
            assert_eq!(flags.read_unaligned() & (IOREAD | IOWRT), 0);
            assert_eq!(legacy_filbuf(fp), 255);
            assert_eq!(flags.read_unaligned() & (IORW | IOREAD | IOWRT), IORW | IOREAD);
            assert_eq!(legacy_flsbuf(b'!' as i32, fp), -1);
            assert_ne!(ferror(fp), 0);
            assert_ne!(flags.read_unaligned() & 0x20, 0);
            clearerr(fp);
            assert_eq!(legacy_filbuf(fp), 0x51);
            assert_eq!(flags.read_unaligned() & 0x20, 0);
            assert_eq!(legacy_filbuf(fp), -1);
            assert_ne!(feof(fp), 0);
            assert_ne!(flags.read_unaligned() & 0x10, 0);
            assert_eq!(ungetc(13, fp), 13);
            assert_eq!(flags.read_unaligned() & 0x10, 0);
            assert_eq!(legacy_filbuf(fp), 13);
            assert_eq!(legacy_filbuf(fp), -1);
            assert_eq!(legacy_flsbuf(b'!' as i32, fp), 33);
            assert_eq!(flags.read_unaligned() & 0x10, 0);
            rewind(fp);
            let mut buf = [0u8; 3];
            assert_eq!(fread(buf.as_mut_ptr().cast(), 1, 3, fp), 3);
            assert_eq!(buf, [255, 0x51, 33]);
            assert_eq!(fclose(fp), 0);
            errno::set(previous);
        }
    }

    #[test]
    fn legacy_byte_fallbacks_validate_before_touching_odd_file_memory() {
        unsafe {
            let previous = errno::get();
            let mut words = [0u64; 7];
            let odd = words.as_mut_ptr().cast::<u8>().add(1).cast::<FILE>();
            assert_eq!(legacy_filbuf(odd), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(legacy_flsbuf(0, odd), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(words, [0; 7]);

            // Isolate the metadata writer against deliberately odd test
            // storage, with guard bytes outside the Win64 FILE.
            let fp = tmpfile();
            assert!(!fp.is_null());
            setbuf(fp, std::ptr::null_mut());
            let raw = odd.cast::<u8>();
            raw.sub(1).write(0xcc);
            raw.add(48).write(0xdd);
            raw.add(8).cast::<i32>().write_unaligned(-1);
            {
                let _lock = Locked::new();
                with_stream(fp.cast(), |s| legacy_byte_header(odd, s)).unwrap();
            }
            assert_eq!(raw.add(8).cast::<i32>().read_unaligned(), 0);
            assert_eq!(raw.add(16).cast::<*mut u8>().read_unaligned(), raw.add(32));
            assert_eq!(raw.add(36).cast::<i32>().read_unaligned(), 2);
            assert_eq!((raw.sub(1).read(), raw.add(48).read()), (0xcc, 0xdd));
            assert_eq!(fclose(fp), 0);
            errno::set(previous);
        }
    }

    #[test]
    fn legacy_buffered_append_positions_before_flush() {
        unsafe {
            let fp = tmpfile();
            assert!(!fp.is_null());
            assert_eq!(fwrite(b"ab".as_ptr().cast(), 1, 2, fp), 2);
            rewind(fp);
            let fd = _fileno(fp);
            let initial = libc::fcntl(fd, libc::F_GETFL);
            assert!(initial >= 0);
            assert_eq!(libc::fcntl(fd, libc::F_SETFL, initial | libc::O_APPEND), 0);
            assert_eq!(legacy_flsbuf(0x163, fp), 0x63);
            assert_eq!(_lseeki64(fd, 0, libc::SEEK_CUR), 2);
            rewind(fp);
            assert_eq!(legacy_filbuf(fp), b'a' as i32);
            assert_eq!(fgetc(fp), b'b' as i32);
            assert_eq!(legacy_filbuf(fp), b'c' as i32);
            assert_eq!(legacy_filbuf(fp), -1);
            assert_eq!(fclose(fp), 0);
        }
    }

    #[test]
    fn legacy_read_only_and_string_fallbacks_reject_wrong_access() {
        unsafe {
            let previous = errno::get();
            let scratch = tmpfile();
            assert!(!scratch.is_null());
            assert_eq!(fwrite(b"a".as_ptr().cast(), 1, 1, scratch), 1);
            rewind(scratch);
            let copy = libc::dup(_fileno(scratch));
            assert!(copy >= 0);
            let fp = fdopen_str(copy, "rb");
            assert!(!fp.is_null());
            assert_eq!(legacy_flsbuf(3, fp), -1);
            assert_eq!(errno::get(), EBADF);
            assert_ne!(ferror(fp), 0);
            clearerr(fp);
            let flags = std::ptr::addr_of_mut!((*fp)._flag);
            flags.write_unaligned(flags.read_unaligned() | 0x40);
            assert_eq!(legacy_filbuf(fp), -1);
            flags.write_unaligned(flags.read_unaligned() & !0x40);
            assert_eq!(legacy_filbuf(fp), b'a' as i32);
            assert_eq!(fclose(fp), 0);
            assert_eq!(fclose(scratch), 0);
            errno::set(previous);
        }
    }

    #[test]
    fn setvbuf_rejects_bad_stream_and_size_without_changing_buffering() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;

        unsafe {
            let previous = errno::get();
            let fp = tmpfile();
            assert!(!fp.is_null());
            let null = std::ptr::null_mut();
            let flags = std::ptr::addr_of!((*fp)._flag);
            assert_eq!(setvbuf(fp, null, 4, 0), 0);
            assert_ne!(flags.read_unaligned() & 4, 0);
            let old = set_handler(ignore_line_error as *const () as usize);
            for size in [0, 1, i32::MAX as usize + 1, usize::MAX] {
                errno::set(0);
                assert_eq!(setvbuf(fp, null, 0, size), -1);
                assert_eq!(errno::get(), EINVAL);
                assert_ne!(flags.read_unaligned() & 4, 0);
            }
            assert_eq!(setvbuf(std::ptr::null_mut(), null, 4, 0), -1);
            set_handler(old);
            assert_eq!(setvbuf(fp, null, 0x40, 512), 0);
            assert_eq!(flags.read_unaligned() & 4, 0);
            assert!(std::ptr::addr_of!((*fp)._base).read_unaligned().is_null());
            assert_eq!(fclose(fp), 0);
            errno::set(previous);
        }
    }

    #[test]
    fn legacy_stream_writer_validates_without_ucrt_callbacks() {
        unsafe {
            let fp = tmpfile();
            assert!(!fp.is_null());
            assert_eq!(_setmode(_fileno(fp), O_TEXT), O_BINARY);
            assert_eq!(try_write_stream_bytes(fp.cast(), b"a\0b"), Some(3));
            assert_eq!(try_write_stream_wide_cp(fp.cast(), &[0x03c0], 65001), Some(1));
            rewind(fp);
            let mut bytes = [0u8; 5];
            assert_eq!(fread(bytes.as_mut_ptr().cast(), 1, bytes.len(), fp), 5);
            assert_eq!(&bytes, "a\0bπ".as_bytes());
            assert_eq!(fclose(fp), 0);
            assert_eq!(try_write_stream_bytes(fp.cast(), b"closed"), None);
            assert_eq!(try_write_stream_bytes(std::ptr::null_mut(), b"null"), None);
            assert_eq!(try_write_stream_wide_cp(fp.cast(), &[42], 0), None);
        }
    }

    #[test]
    fn legacy_iob_uses_the_standard_stream_objects() {
        unsafe {
            for i in 0..3 {
                let file = DATA_IOB.0.cast::<u8>().add(i * 48);
                assert_eq!(file.add(24).cast::<i32>().read_unaligned(), if i == 0 { 1 } else { 2 });
                assert_eq!(file.add(28).cast::<i32>().read_unaligned(), i as i32);
                assert_eq!(file, __acrt_iob_func(i as u32).cast::<u8>().cast_const());
            }
        }
    }

    #[test]
    fn stdin_lines_strip_crlf_and_drain_overlong_input() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        unsafe {
            let read: unsafe extern "win64" fn(*mut u8, usize) -> *mut u8 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "gets_s").unwrap());
            let input = TestStream::redirect(0);
            let bytes = b"AB\r\n\noversize\nx\0y\nlast";
            assert_eq!(fwrite(bytes.as_ptr().cast(), 1, bytes.len(), input.standard), bytes.len());
            rewind(input.standard);
            let mut out = [0xccu8; 7];
            let buf = out.as_mut_ptr().add(1);
            assert_eq!(read(buf, 3), buf);
            assert_eq!(&out[..5], b"\xccAB\0\xcc");
            assert_eq!(read(buf, 1), buf);
            assert_eq!(out[1], 0);
            let old = set_handler(ignore_line_error as *const () as usize);
            errno::set(0);
            let overflow = read(buf, 3);
            let error = errno::get();
            let zero = read(buf, 0);
            let null = read(std::ptr::null_mut(), 1);
            set_handler(old);
            assert!(overflow.is_null() && zero.is_null() && null.is_null());
            assert_eq!(error, errno::ERANGE);
            assert_eq!((out[0], out[1], out[4]), (0xcc, 0, 0xcc));
            assert_eq!(gets(buf), buf);
            assert_eq!(&out[1..5], b"x\0y\0");
            assert_eq!(read(buf, 5), buf);
            assert_eq!(&out[1..6], b"last\0");
            assert!(read(buf, 5).is_null());
            assert_eq!(out[1], 0);
            assert_ne!(feof(input.standard), 0);
            assert_eq!(ferror(input.standard), 0);
        }
    }

    #[test]
    fn wide_standard_lines_use_utf16_units_and_unaligned_buffers() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        unsafe {
            let read: unsafe extern "win64" fn(*mut u16, usize) -> *mut u16 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_getws_s").unwrap());
            let put: unsafe extern "win64" fn(*const u16) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_putws").unwrap());
            let input = TestStream::redirect(0);
            let output = TestStream::redirect(1);
            for stream in [input.standard, output.standard] {
                assert_eq!(_setmode(_fileno(stream), O_U16TEXT), O_BINARY);
            }
            let source = crate::strings::to_wide_z("π😀\nextra\nend\n");
            assert_eq!(fputws(source.as_ptr(), input.standard), 0);
            rewind(input.standard);
            let mut bytes = [0xccu8; 12];
            let buf = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(read(buf, 4), buf);
            assert_eq!(crate::strings::from_wide(buf), "π😀");
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            assert_eq!(put(buf), 0);
            rewind(output.standard);
            assert_eq!(fgetws(buf, 5, output.standard), buf);
            assert_eq!(crate::strings::from_wide(buf), "π😀\n");
            assert_eq!((bytes[0], bytes[11]), (0xcc, 0xcc));
            let old = set_handler(ignore_line_error as *const () as usize);
            let overflow = read(buf, 2);
            let overflow_error = errno::get();
            let null_result = put(std::ptr::null());
            let put_error = errno::get();
            set_handler(old);
            assert!(overflow.is_null());
            assert_eq!((buf.read_unaligned(), overflow_error), (0, errno::ERANGE));
            assert_eq!((null_result, put_error), (WEOF as i32, EINVAL));
            assert_eq!(_getws(buf), buf);
            assert_eq!(crate::strings::from_wide(buf), "end");
            assert!(read(buf, 4).is_null());
            assert_eq!(buf.read_unaligned(), 0);
        }
    }

    #[test]
    fn binary_standard_streams_transfer_wide_units_verbatim() {
        unsafe {
            let input = TestStream::redirect(0);
            let output = TestStream::redirect(1);
            let source = [0x03c0u16, 0xd800, 0];
            assert_eq!(_putws(source.as_ptr()), 0);
            rewind(output.standard);
            let mut bytes = [0u8; 6];
            assert_eq!(fread(bytes.as_mut_ptr().cast(), 1, bytes.len(), output.standard), 6);
            assert_eq!(bytes, [0xc0, 0x03, 0x00, 0xd8, 10, 0]);
            assert_eq!(fwrite(bytes.as_ptr().cast(), 1, bytes.len(), input.standard), 6);
            rewind(input.standard);
            assert_eq!(ungetwc(0x20ac, input.standard), 0x20ac);
            let mut buf = [0u16; 4];
            assert_eq!(_getws_s(buf.as_mut_ptr(), buf.len()), buf.as_mut_ptr());
            assert_eq!(buf, [0x20ac, 0x03c0, 0xd800, 0]);
        }
    }

    #[test]
    fn utf8_lookahead_restores_the_position_of_each_surrogate() {
        unsafe {
            let file = tmpfile();
            assert!(!file.is_null());
            assert_eq!(_setmode(_fileno(file), O_TEXT), O_BINARY);
            let text = [0xd83d, 0xde00, 65, 66];
            for restored in [text.as_slice(), &text[1..]] {
                assert!(unget_scan_wide_cp(restored, file, 65001));
                for &expected in restored {
                    assert_eq!(read_stream_wide_cp(file, 65001), expected);
                }
            }
            assert_eq!(fclose(file), 0);
        }
    }

    #[test]
    fn utf8_text_uses_both_utf16_units_and_discards_pending_data_on_seek() {
        unsafe {
            let file = tmpfile();
            assert!(!file.is_null());
            assert_eq!(_setmode(_fileno(file), O_TEXT), O_BINARY);
            let bytes = "😀X".as_bytes();
            assert_eq!(fwrite(bytes.as_ptr().cast(), 1, bytes.len(), file), bytes.len());
            rewind(file);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            assert!(unget_scan_wide_cp(&[0xd83d], file, 65001));
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xde00);
            assert!(unget_scan_wide_cp(&[0xd83d, 0xde00], file, 65001));
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xde00);
            assert_eq!(read_stream_wide_cp(file, 65001), b'X' as u32);
            rewind(file);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            assert_eq!(unget_wide_unit(b'!' as u32, file, 65001), b'!' as u32);
            assert_eq!(read_stream_wide_cp(file, 65001), b'!' as u32);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xde00);
            assert_eq!(read_stream_wide_cp(file, 65001), b'X' as u32);
            rewind(file);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            rewind(file);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xd83d);
            assert_eq!(read_stream_wide_cp(file, 65001), 0xde00);
            assert_eq!(fclose(file), 0);
        }
    }

    #[test]
    fn stderr_prefixes_use_the_crt_code_page_and_errno() {
        unsafe {
            let report: unsafe extern "win64" fn(*const u16) =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_wperror").unwrap());
            let target = TestStream::redirect(2);
            let odd = [0xffu8, b'A', 0, 0, 0];
            errno::set(ENOENT);
            report(odd.as_ptr().add(1).cast());
            report(std::ptr::null());
            perror(b"\xff\0".as_ptr());
            assert_eq!(errno::get(), ENOENT);
            rewind(target.standard);
            let mut data = [0u8; 128];
            let len = fread(data.as_mut_ptr().cast(), 1, data.len(), target.standard);
            assert_eq!(
                &data[..len],
                b"A: No such file or directory\nNo such file or directory\n\xff: No such file or directory\n"
            );
        }
    }

    #[test]
    fn secure_umask_changes_only_guest_mask_on_success() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        unsafe {
            let set: unsafe extern "win64" fn(i32, *mut i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_umask_s").unwrap());
            let original = _umask(0x100);
            let mut bytes = [0xccu8; 6];
            let old = bytes.as_mut_ptr().add(1).cast::<i32>();
            let handler = set_handler(ignore_line_error as *const () as usize);
            let ok = set(0x80, old);
            let bad_mode = set(0x81, old);
            let bad_mode_error = errno::get();
            let null = set(0x180, std::ptr::null_mut());
            let final_mask = _umask(original);
            set_handler(handler);
            assert_eq!((ok, old.read_unaligned(), final_mask), (0, 0x100, 0x80));
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            assert_eq!((bad_mode, bad_mode_error, null), (EINVAL, EINVAL, EINVAL));
        }
    }

    #[test]
    fn ungetwc_ignores_upper_bits_before_testing_weof() {
        unsafe {
            let fp = tmpfile();
            assert!(!fp.is_null());
            assert_ne!(_setmode(_fileno(fp), O_U16TEXT), -1);
            assert_eq!(ungetwc(0xdead_0041, fp), 0x41);
            assert_eq!(_ungetwc_nolock(0xabc0_ffff, fp), WEOF);
            assert_eq!(fgetwc(fp), 0x41);
            assert_eq!(fgetwc(fp), WEOF);
            assert_eq!(fclose(fp), 0);
        }
    }

    #[test]
    fn commit_and_exclusive_open_flags_apply_at_the_stream_boundary() {
        use std::sync::atomic::Ordering;
        unsafe {
            let saved = errno::get();
            assert!(parse_mode("rx").is_none());
            assert!(parse_mode("a+x").is_none());
            assert_ne!(parse_mode("w+bx").unwrap().oflag & O_EXCL, 0);
            let flags = COMMODE.swap(IOCOMMIT, Ordering::Relaxed);
            let enabled = parse_mode("r+b");
            let disabled = parse_mode("r+bn");
            COMMODE.store(flags, Ordering::Relaxed);
            assert!(enabled.unwrap().commit);
            assert!(!disabled.unwrap().commit);
            assert!(parse_mode("wbnc").unwrap().commit);
            assert!(!parse_mode("wbcn").unwrap().commit);

            let fp = fopen(b"NUL\0".as_ptr(), b"wc\0".as_ptr());
            assert!(!fp.is_null());
            assert_ne!(std::ptr::addr_of!((*fp)._flag).read_unaligned() & IOCOMMIT, 0);
            assert_eq!(fwrite(b"x".as_ptr().cast(), 1, 1, fp), 1);
            assert_eq!(fflush(fp), 0);
            assert_eq!(fclose(fp), 0);

            let fp = tmpfile();
            assert!(!fp.is_null());
            let fd = _fileno(fp);
            assert_eq!(_commit(fd), 0);
            // Invalidating the internal fd for this call alone distinguishes
            // a real commit from simply emptying the private write buffer.
            with_stream(fp.cast(), |s| s.fd = -1).unwrap();
            let header = std::ptr::addr_of_mut!((*fp)._flag);
            let original = header.read_unaligned();
            header.write_unaligned(original & !IOCOMMIT);
            let no_commit = fflush(fp);
            header.write_unaligned(original | IOCOMMIT);
            let commit = fflush(fp);
            let error = errno::get();
            with_stream(fp.cast(), |s| s.fd = fd).unwrap();
            header.write_unaligned(original);
            assert_eq!((no_commit, commit, error), (0, -1, EBADF));
            assert_ne!(ferror(fp), 0);
            assert_eq!(fclose(fp), 0);
            errno::set(saved);
        }
    }

    #[test]
    fn flushall_counts_streams_and_invalidates_input_without_rewinding() {
        unsafe {
            let fp = tmpfile();
            assert!(!fp.is_null());
            let fd = _fileno(fp);
            assert_eq!(fwrite(b"abcdef".as_ptr().cast(), 1, 6, fp), 6);
            rewind(fp);
            assert_eq!(fgetc(fp), b'a' as i32);
            assert_eq!(ungetc(33, fp), 33);
            assert_eq!(_lseeki64(fd, 0, 0), 0);
            assert_eq!(fflush(fp), 0);
            assert_eq!(fgetc(fp), b'b' as i32);
            assert_eq!(legacy_fflush(std::ptr::null_mut()), 0);
            assert_eq!(fgetc(fp), b'c' as i32);
            assert_eq!(legacy_fflush(fp), 0);
            assert_eq!(fgetc(fp), b'a' as i32);
            assert_eq!(_lseeki64(fd, 0, 0), 0);
            let expected = with_table(|t| t.map.len() as i32);
            assert_eq!(_flushall(), expected);
            assert_eq!(fgetc(fp), b'a' as i32);
            assert_eq!(fclose(fp), 0);
            assert_eq!(_flushall(), expected - 1);
        }
    }

    #[test]
    fn console_decoder_carries_only_complete_utf8_across_writes() {
        let mut output = ConsoleOutput::default();
        let mut units = Vec::new();
        output.decode(65001, b"A\xf0\x9f", &mut units).unwrap();
        assert_eq!(&units, &[65]);
        output.decode(65001, b"\x98", &mut units).unwrap();
        output.decode(65001, b"\x80\n\0", &mut units).unwrap();
        assert_eq!(&units, &[65, 0xd83d, 0xde00, 13, 10, 0]);
        assert!(output.decode(65001, b"\xff", &mut units).is_err());
        output.decode(65001, b"\xc2", &mut units).unwrap();
        output.decode(0, b"\xa0", &mut units).unwrap();
        assert_eq!(units.last(), Some(&0xa0));
        assert!(output.partial.is_empty());
    }

    #[test]
    fn pclose_rejects_ordinary_streams_without_closing_or_consuming_them() {
        unsafe {
            let saved = errno::get();
            let fp = tmpfile();
            assert!(!fp.is_null());
            assert_eq!(fwrite(b"a".as_ptr().cast(), 1, 1, fp), 1);
            rewind(fp);
            assert_eq!(_pclose(fp), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(fgetc(fp), b'a' as i32);
            assert_eq!(fclose(fp), 0);
            errno::set(saved);
        }
    }

    #[test]
    fn validation_dispatch_releases_owned_locks_before_calling_the_exporting_crt() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn report(_: &str) {
            assert!(matches!(errno::get(), EINVAL | EBADF | errno::ERANGE));
            assert_eq!(STDIO_LOCK.st.try_lock().unwrap().1, 0);
            assert!(STREAMS.try_lock().is_ok());
            assert!(FDS.try_lock().is_ok());
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            let saved = errno::get();
            CALLS.store(0, Ordering::Relaxed);
            assert_eq!(setmode_impl(-2, 0, report), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(setmode_impl(-2, O_TEXT, report), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(fclose_impl(std::ptr::null_mut(), report), -1);
            assert_eq!(pclose_impl(std::ptr::null_mut(), report), -1);
            assert_eq!(commit_impl(-1, report), -1);
            assert_eq!(errno::get(), EBADF);
            assert!(gets_s_impl(std::ptr::null_mut(), 1, report).is_null());
            assert!(getws_s_impl(std::ptr::null_mut(), 1, report).is_null());
            let file = tmpfile();
            assert!(!file.is_null());
            assert_eq!(fwrite(b"xy".as_ptr().cast(), 1, 2, file), 2);
            rewind(file);
            let mut buf = [0xacu8; 3];
            assert_eq!(fread_s_impl(buf.as_mut_ptr().add(1).cast(), 1, 1, 2, file, report), 0);
            assert_eq!(errno::get(), errno::ERANGE);
            assert_eq!(buf, [0xac, 0, 0xac]);
            assert_eq!(fclose_impl(file, report), 0);
            assert_eq!(CALLS.load(Ordering::Relaxed), 8);
            errno::set(saved);
        }
    }

    #[test]
    fn secure_stream_reads_validate_actual_bytes_and_reset_only_the_buffer() {
        unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
        unsafe {
            let mut out = [0x55u8; 10];
            let ptr = out.as_mut_ptr().add(1).cast::<*mut FILE>();
            assert_eq!(tmpfile_s(ptr), 0);
            let fp = ptr.read_unaligned();
            assert!(!fp.is_null());
            assert_eq!((out[0], out[9]), (0x55, 0x55));
            assert_eq!(_putw(0x04030201, fp), 0x04030201);
            rewind(fp);
            assert_eq!(_getw(fp), 0x04030201);
            assert_eq!(_getw(fp), -1);
            assert_ne!(feof(fp), 0);
            rewind(fp);
            let mut bytes = [0xccu8; 6];
            let dst = bytes.as_mut_ptr().add(1).cast();
            // The request exceeds capacity. EOF after four bytes is legal.
            assert_eq!(fread_s(dst, 4, 2, 99, fp), 2);
            assert_eq!(bytes, [0xcc, 1, 2, 3, 4, 0xcc]);
            rewind(fp);
            let old = crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(
                ignore as *const () as usize,
            );
            errno::set(0);
            let rc = _fread_nolock_s(dst, 3, 2, 2, fp);
            let error = errno::get();
            crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(old);
            assert_eq!((rc, error), (0, super::super::errno::ERANGE));
            assert_eq!(bytes, [0xcc, 0, 0, 0, 4, 0xcc]);
            assert_eq!(fread(dst, usize::MAX, 2, fp), 0);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(fwrite(dst, 2, usize::MAX, fp), 0);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(fclose(fp), 0);
        }
    }

    #[test]
    fn dos_console_devices_open_as_handles_and_never_create_disk_files() {
        use crate::kernel32::console;
        let _session = console::tests::Session::new();
        let dir = std::env::temp_dir().join(format!("crt-console-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\", &dir);
        unsafe {
            for (name, flags) in [
                (r"R:\Con.txt", O_RDONLY),
                (r"R:\CONIN$", O_RDONLY),
                (r"R:\conOUT$", O_WRONLY | O_CREAT | O_TRUNC | O_APPEND),
            ] {
                // Classification and lifetime only. No I/O on process stdio.
                let path = crate::strings::to_wide_z(name);
                let fd = _wopen(path.as_ptr(), flags | O_BINARY, 0x180);
                assert!(fd >= 0, "{name} errno {}", errno::get());
                assert_eq!(_isatty(fd), WX_TTY as i32);
                let handle = _get_osfhandle(fd) as crate::types::HANDLE;
                assert_eq!(console::VerifyConsoleIoHandle(handle), 1);
                assert_eq!(_close(fd), 0);
                assert!(crate::handles::get(handle).is_none());
            }
            let ambiguous = crate::strings::to_wide_z("CON");
            assert_eq!(_wopen(ambiguous.as_ptr(), O_RDWR, 0), -1);
            assert_eq!(errno::get(), ENOENT);
        }
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn explicit_console_io_retains_inactive_screen_and_reads_private_queue() {
        use crate::kernel32::console;
        use crate::types::{HANDLE, INVALID_HANDLE_VALUE};
        let _session = console::tests::Session::new();
        unsafe {
            // An inactive screen updates only its guest cell buffer.
            let output = console::CreateConsoleScreenBuffer(
                0xc000_0000, 0, std::ptr::null(), 1, std::ptr::null_mut(),
            );
            assert_ne!(output, INVALID_HANDLE_VALUE);
            let fd = _open_osfhandle(output as isize, O_U8TEXT);
            assert!(fd >= 0);
            let copy = _dup(fd);
            assert!(copy >= 0);
            let target = _dup(copy);
            assert!(target >= 0);
            let previous = _get_osfhandle(target) as HANDLE;
            assert_eq!(_dup2(fd, target), 0);
            assert!(crate::handles::get(previous).is_none());
            assert_eq!(_close(fd), 0);
            assert_eq!(_close(copy), 0);
            let screen = _get_osfhandle(target) as HANDLE;
            assert_ne!(screen, output);
            assert_eq!(console::VerifyConsoleIoHandle(screen), 1);
            assert_eq!(write_fd(target, &[0xa9, 3, 10, 0]), 4);
            assert_eq!(write_fd(target, &[0]), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_setmode(target, O_TEXT), O_U8TEXT);
            assert_eq!(write_fd(target, b"Z"), 1);
            let mut actual = [0u16; 1];
            for (position, expected) in [(0, 0x03a9), (1 << 16, 90)] {
                let mut read = 0;
                assert_eq!(console::ReadConsoleOutputCharacterW(
                    screen, actual.as_mut_ptr(), 1, position, &mut read,
                ), 1);
                assert_eq!((read, actual[0]), (1, expected));
            }
            assert_eq!(_close(target), 0);
            assert!(crate::handles::get(screen).is_none());

            // Queued keyboard input, backed by /dev/null. Neither read
            // touches a host keyboard or changes console modes.
            let input = console::tests::private_console(true, 0xc000_0000);
            let fd = _open_osfhandle(input as isize, O_TEXT);
            assert!(fd >= 0);
            let line = [81u16, 13, 0x03a9, 13].map(|unit| {
                [1u16, 0, 1, 0, 1, if unit < 128 { unit } else { 0 }, 0, unit, 0, 0]
            });
            let mut written = 0;
            assert_eq!(console::WriteConsoleInputW(input, line.as_ptr().cast(), 4, &mut written), 1);
            assert_eq!(written, 4);
            let mut bytes = [0xccu8; 10];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(read_fd(fd, out, 8), 2);
            assert_eq!(&bytes[1..3], b"Q\n");
            assert_eq!(_setmode(fd, O_U16TEXT), O_TEXT);
            assert_eq!(read_fd(fd, out, 8), 4);
            assert_eq!(&bytes[1..5], &[0xa9, 3, 10, 0]);
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            assert_eq!(_close(fd), 0);
        }
    }

    #[test]
    fn file_roundtrip_text_mode() {
        let dir = std::env::temp_dir().join("aw2_stdio_test");
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("T:\\", &dir);
        unsafe {
            let f = fopen(b"T:\\a.txt\0".as_ptr(), b"w\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fwrite(b"one\ntwo\n".as_ptr() as *const c_void, 1, 8, f), 8);
            assert_eq!(fclose(f), 0);
            assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"one\r\ntwo\r\n");
            let f = fopen(b"T:\\a.txt\0".as_ptr(), b"r\0".as_ptr());
            let mut buf = [0u8; 32];
            assert!(!fgets(buf.as_mut_ptr(), 32, f).is_null());
            assert_eq!(&buf[..5], b"one\n\0");
            assert_eq!(fgetc(f), b't' as i32);
            assert_eq!(ungetc(b'T' as i32, f), b'T' as i32);
            assert_eq!(fread(buf.as_mut_ptr() as *mut c_void, 1, 32, f), 4);
            assert_eq!(&buf[..4], b"Two\n");
            assert_ne!(feof(f), 0);
            fclose(f);
            let f = fopen(b"T:\\b.bin\0".as_ptr(), b"w+b\0".as_ptr());
            fwrite(b"abc\n".as_ptr() as *const c_void, 1, 4, f);
            assert_eq!(ftell(f), 4);
            assert_eq!(fseek(f, 1, 0), 0);
            assert_eq!(fgetc(f), b'b' as i32);
            fclose(f);
            assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), b"abc\n");
            assert!(fopen(b"T:\\missing\\x\0".as_ptr(), b"r\0".as_ptr()).is_null());
            assert_eq!(errno::get(), ENOENT);
        }
    }

    #[test]
    fn crt_and_createfile_share_one_reservation_for_handle_and_descriptor_copies() {
        use crate::kernel32::file::CreateFileW;
        use crate::types::{err, INVALID_HANDLE_VALUE};

        let dir = std::env::temp_dir().join(format!("crt-win32-share-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\", &dir);
        let file = dir.join("shared.bin");
        std::fs::write(&file, b"before").unwrap();
        let wide = crate::strings::to_wide_z(r"R:\shared.bin");
        let name = b"R:\\shared.bin\0".as_ptr();
        unsafe {
            let old_errno = errno::get();
            let old_dos = errno::__doserrno().read_unaligned();
            let old_last_error = crate::teb::last_error();
            let win_open = |share, disposition| {
                CreateFileW(wide.as_ptr(), 0xc000_0000, share, std::ptr::null_mut(),
                    disposition, 0x80, std::ptr::null_mut())
            };
            let crt = _sopen(name, O_RDONLY, SH_DENYWR, 0);
            assert!(crt >= 0);
            assert_eq!(win_open(3, 2), INVALID_HANDLE_VALUE); // CREATE_ALWAYS
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(&file).unwrap(), b"before");
            assert_eq!(_close(crt), 0);

            let handle = win_open(0, 3); // exclusive OPEN_EXISTING
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let imported = _open_osfhandle(handle as isize, O_BINARY | O_RDWR);
            assert!(imported >= 0);
            let duplicate = _dup(imported);
            assert!(duplicate >= 0);
            assert_eq!(_close(imported), 0);
            assert_eq!(_open(name, O_WRONLY | O_TRUNC, 0), -1);
            assert_eq!(errno::get(), EACCES);
            assert_eq!(errno::__doserrno().read_unaligned(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(&file).unwrap(), b"before");
            assert_eq!(_close(duplicate), 0);
            let now = _open(name, O_WRONLY | O_TRUNC, 0);
            assert!(now >= 0);
            assert_eq!(_close(now), 0);
            assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
            errno::_set_doserrno(old_dos);
            errno::set(old_errno);
            crate::teb::set_last_error(old_last_error);
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn osfhandle_open_get_and_ownership() {
        use crate::kernel32::file::{CreateFileW, ReadFile, WriteFile};
        use crate::types::{HANDLE, INVALID_HANDLE_VALUE, TRUE};

        let dir = std::env::temp_dir().join(format!("aw2_osf_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("O:\\", &dir);
        unsafe {
            // Invalid handles / fds fail with EBADF and -1.
            assert_eq!(_open_osfhandle(-1, O_BINARY), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_get_osfhandle(-1), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_get_osfhandle(9999), -1);
            assert_eq!(errno::get(), EBADF);

            // Create a Win32 file handle, transfer ownership to CRT via _open_osfhandle.
            let p = crate::strings::to_wide_z("O:\\osf.bin");
            let h = CreateFileW(
                p.as_ptr(),
                0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                3,
                std::ptr::null_mut(),
                2, // CREATE_ALWAYS
                0x80,
                std::ptr::null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let fd = _open_osfhandle(h as isize, O_BINARY);
            assert!(fd >= 0);
            // _get_osfhandle returns the exact underlying Win32 handle.
            assert_eq!(_get_osfhandle(fd), h as isize);

            // Write via CRT _write, read back via Win32 ReadFile after lseek!
            assert_eq!(_write(fd, b"hello-osf".as_ptr() as *const c_void, 9), 9);
            assert_eq!(_lseeki64(fd, 0, 0), 0);
            let mut rbuf = [0u8; 16];
            let mut got = 0u32;
            assert_eq!(ReadFile(h, rbuf.as_mut_ptr() as *mut c_void, 9, &mut got, std::ptr::null_mut()), TRUE);
            assert_eq!(got, 9);
            assert_eq!(&rbuf[..9], b"hello-osf");

            // Closing the CRT fd closes the owned Win32 HANDLE cleanly once.
            assert_eq!(_close(fd), 0);
            assert!(crate::handles::get(h).is_none());
            assert_eq!(_get_osfhandle(fd), -1);

            // Reverse direction: open via CRT _open, wrap lazily via _get_osfhandle, write via WriteFile, close via _close.
            let fd2 = _open(b"O:\\crt.bin\0".as_ptr(), O_RDWR | O_CREAT | O_TRUNC | O_BINARY, 0x180);
            assert!(fd2 >= 0);
            let h2 = _get_osfhandle(fd2) as HANDLE;
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            assert_eq!(_get_osfhandle(fd2), h2 as isize); // cached
            let mut written = 0u32;
            assert_eq!(WriteFile(h2, b"from-win32".as_ptr() as *const c_void, 10, &mut written, std::ptr::null_mut()), TRUE);
            assert_eq!(written, 10);
            assert_eq!(_close(fd2), 0);
            assert!(crate::handles::get(h2).is_none());
            assert_eq!(std::fs::read(dir.join("crt.bin")).unwrap(), b"from-win32");

            // Standard descriptors return valid std handles.
            assert_ne!(_get_osfhandle(1), -1);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn dup2_and_close_preserve_osfhandle_ownership_and_duplicate_handles() {
        use crate::kernel32::file::{CreateFileW, ReadFile, SetFilePointerEx, WriteFile};
        use crate::kernel32::threads::{CloseHandle, DuplicateHandle};
        use crate::types::{HANDLE, INVALID_HANDLE_VALUE, TRUE};

        let dir = std::env::temp_dir().join(format!("aw2_dup2_osf_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("D:\\", &dir);
        std::fs::write(dir.join("old1.bin"), b"OLD-ONE").unwrap();
        std::fs::write(dir.join("old2.bin"), b"OLD-TWO").unwrap();
        std::fs::write(dir.join("old3.bin"), b"OLD-THREE").unwrap();
        std::fs::write(dir.join("new.bin"), b"NEW-DATA").unwrap();
        std::fs::write(dir.join("crt_close.bin"), b"CRT-ORIG").unwrap();
        std::fs::write(dir.join("crt_dup2.bin"), b"CRT-DUP2").unwrap();
        std::fs::write(dir.join("crt_other.bin"), b"OTHER-FD").unwrap();

        unsafe {
            let open_win = |win_path: &str| -> HANDLE {
                let p = crate::strings::to_wide_z(win_path);
                let h = CreateFileW(
                    p.as_ptr(),
                    0xC000_0000,
                    3,
                    std::ptr::null_mut(),
                    3, // OPEN_EXISTING
                    0x80,
                    std::ptr::null_mut(),
                );
                assert_ne!(h, INVALID_HANDLE_VALUE);
                h
            };

            let read_all_crt = |fd: i32| -> Vec<u8> {
                assert_eq!(_lseeki64(fd, 0, 0), 0);
                let mut buf = [0u8; 32];
                let n = _read(fd, buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
                assert!(n >= 0, "_read({fd}) failed with errno {}", errno::get());
                buf[..n as usize].to_vec()
            };

            let read_win_from_start = |h: HANDLE| -> Vec<u8> {
                assert_eq!(SetFilePointerEx(h, 0, std::ptr::null_mut(), 0), TRUE);
                let mut buf = [0u8; 32];
                let mut got = 0u32;
                assert_eq!(
                    ReadFile(h, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got, std::ptr::null_mut()),
                    TRUE
                );
                buf[..got as usize].to_vec()
            };

            let dup_win = |src: HANDLE| -> HANDLE {
                let mut dst: HANDLE = std::ptr::null_mut();
                assert_eq!(
                    DuplicateHandle(
                        crate::handles::CURRENT_PROCESS,
                        src,
                        crate::handles::CURRENT_PROCESS,
                        &mut dst,
                        0,
                        0,
                        2, // DUPLICATE_SAME_ACCESS
                    ),
                    TRUE
                );
                assert!(!dst.is_null() && dst != src);
                dst
            };

            // 1. Self-dup on invalid fd fails with EBADF; self-dup on _open_osfhandle fd is a
            //    validated no-op preserving both the descriptor and its Win32 handle association.
            assert_eq!(_dup2(-1, -1), -1);
            assert_eq!(errno::get(), EBADF);

            let h1 = open_win("D:\\old1.bin");
            let fd1 = _open_osfhandle(h1 as isize, O_BINARY);
            assert!(fd1 >= 0);
            assert_eq!(_dup2(fd1, fd1), 0);
            assert_eq!(_get_osfhandle(fd1), h1 as isize);
            assert!(crate::handles::get(h1).is_some());
            assert_eq!(read_all_crt(fd1), b"OLD-ONE");

            // 2. Failed _dup2 (invalid source or invalid dest) preserves valid target & handle.
            assert_eq!(_dup2(-1, fd1), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_dup2(9999, fd1), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_dup2(fd1, -1), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_get_osfhandle(fd1), h1 as isize);
            assert!(crate::handles::get(h1).is_some());
            assert_eq!(read_all_crt(fd1), b"OLD-ONE");

            // 3. Replacing an _open_osfhandle target retires old Win32 handle without closing
            //    the newly duplicated descriptor, and closing later does not double-close.
            let fd_src = _open(b"D:\\new.bin\0".as_ptr(), O_RDWR | O_BINARY, 0x180);
            assert!(fd_src >= 0);
            assert_eq!(_dup2(fd_src, fd1), 0);
            assert!(crate::handles::get(h1).is_none(), "old owning handle must be retired");
            assert_eq!(read_all_crt(fd1), b"NEW-DATA");
            let h1_new = _get_osfhandle(fd1);
            assert_ne!(h1_new, -1);
            assert_ne!(h1_new, h1 as isize);
            assert_eq!(_close(fd1), 0);
            assert_eq!(_close(fd1), -1);
            assert_eq!(errno::get(), EBADF);

            // 4. Replacing an _open_osfhandle target when DuplicateHandle retains another handle
            //    to the same FileObj: old CRT handle retires, retained duplicate handle stays live
            //    on the original file, and closing the retained duplicate handle later does NOT
            //    close the newly duplicated CRT descriptor!
            let h2 = open_win("D:\\old2.bin");
            let h2_dup = dup_win(h2);
            let fd2 = _open_osfhandle(h2 as isize, O_BINARY);
            assert!(fd2 >= 0);
            assert_eq!(_dup2(fd_src, fd2), 0);
            assert!(crate::handles::get(h2).is_none());
            assert!(crate::handles::get(h2_dup).is_some());
            assert_eq!(read_win_from_start(h2_dup), b"OLD-TWO");
            assert_eq!(read_all_crt(fd2), b"NEW-DATA");

            // Dropping the last Arc<FileObj> via CloseHandle(h2_dup) must NOT affect fd2!
            assert_eq!(CloseHandle(h2_dup), TRUE);
            assert!(crate::handles::get(h2_dup).is_none());
            assert_eq!(read_all_crt(fd2), b"NEW-DATA");
            assert_eq!(_close(fd2), 0);
            assert_eq!(_close(fd_src), 0);

            // 5. _close on an _open_osfhandle fd with a retained DuplicateHandle closes the CRT
            //    fd immediately while leaving the retained Win32 duplicate handle usable.
            let h3 = open_win("D:\\old3.bin");
            let h3_dup = dup_win(h3);
            let fd3 = _open_osfhandle(h3 as isize, O_BINARY);
            assert!(fd3 >= 0);
            assert_eq!(_close(fd3), 0);
            assert!(crate::handles::get(h3).is_none());
            assert_eq!(_get_osfhandle(fd3), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(_close(fd3), -1);
            assert_eq!(errno::get(), EBADF);
            // Retained duplicate handle still reads the original file cleanly!
            assert_eq!(read_win_from_start(h3_dup), b"OLD-THREE");
            assert_eq!(CloseHandle(h3_dup), TRUE);

            // 6. Genuinely CRT-opened ordinary file (`_open`) -> `_get_osfhandle` ->
            //    `DuplicateHandle` -> `_close(fd)`:
            //    - Exported handle owns a distinct CLOEXEC POSIX duplicate sharing the open file
            //      description (shared file position before `_close`).
            //    - After `_close(fd)`, the cached handle retires and the CRT fd is closed, while
            //      the surviving sibling handle still reads and writes the original file.
            let fd4 = _open(b"D:\\crt_close.bin\0".as_ptr(), O_RDWR | O_BINARY, 0x180);
            assert!(fd4 >= 0);
            let h4 = _get_osfhandle(fd4) as HANDLE;
            assert_ne!(h4, INVALID_HANDLE_VALUE);
            assert_eq!(_get_osfhandle(fd4), h4 as isize); // cached
            let h4_obj = crate::kernel32::file::get_file(h4).expect("cached FileObj");
            assert_ne!(h4_obj.fd(), fd4, "_get_osfhandle must own a distinct duplicated POSIX fd");
            assert_ne!(libc::fcntl(h4_obj.fd(), libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            drop(h4_obj);

            let h4_dup = dup_win(h4);
            // Shared open file description: seeking/reading via CRT fd moves h4_dup's position
            // and vice versa.
            let mut prefix = [0u8; 4];
            assert_eq!(_read(fd4, prefix.as_mut_ptr() as *mut c_void, 4), 4);
            assert_eq!(&prefix, b"CRT-");
            let mut pos = -1i64;
            assert_eq!(SetFilePointerEx(h4_dup, 0, &mut pos, 1), TRUE); // FILE_CURRENT
            assert_eq!(pos, 4);
            let mut rest = [0u8; 4];
            let mut got = 0u32;
            assert_eq!(
                ReadFile(h4_dup, rest.as_mut_ptr() as *mut c_void, 4, &mut got, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(got, 4);
            assert_eq!(&rest, b"ORIG");
            assert_eq!(_telli64(fd4), 8);

            // Closing the CRT fd retires h4 and closes fd4, while h4_dup still reads and writes!
            assert_eq!(_close(fd4), 0);
            assert!(crate::handles::get(h4).is_none());
            assert_eq!(_get_osfhandle(fd4), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(read_win_from_start(h4_dup), b"CRT-ORIG");
            let mut written = 0u32;
            assert_eq!(
                WriteFile(h4_dup, b"+ALIVE".as_ptr() as *const c_void, 6, &mut written, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(written, 6);
            assert_eq!(read_win_from_start(h4_dup), b"CRT-ORIG+ALIVE");
            assert_eq!(CloseHandle(h4_dup), TRUE);
            assert!(crate::handles::get(h4_dup).is_none());
            assert_eq!(std::fs::read(dir.join("crt_close.bin")).unwrap(), b"CRT-ORIG+ALIVE");

            // 7. Genuinely CRT-opened ordinary file (`_open`) -> `_get_osfhandle` ->
            //    `DuplicateHandle` -> `_dup2(other_fd, fd)`:
            //    - Shared file position before `_dup2`.
            //    - After `_dup2`, the surviving sibling handle still reads and writes the original
            //      file while `fd` points to `other_fd`.
            //    - After `CloseHandle(sibling)` drops the last `Arc<FileObj>`, destination `fd`
            //      and its new `_get_osfhandle(fd)` still read and write cleanly!
            let fd5 = _open(b"D:\\crt_dup2.bin\0".as_ptr(), O_RDWR | O_BINARY, 0x180);
            let fd_other = _open(b"D:\\crt_other.bin\0".as_ptr(), O_RDWR | O_BINARY, 0x180);
            assert!(fd5 >= 0 && fd_other >= 0);
            let h5 = _get_osfhandle(fd5) as HANDLE;
            assert_ne!(h5, INVALID_HANDLE_VALUE);
            let h5_dup = dup_win(h5);

            // Verify shared file position before `_dup2`.
            assert_eq!(_lseeki64(fd5, 4, 0), 4);
            let mut pos5 = -1i64;
            assert_eq!(SetFilePointerEx(h5_dup, 0, &mut pos5, 1), TRUE);
            assert_eq!(pos5, 4);

            assert_eq!(_dup2(fd_other, fd5), 0);
            assert!(crate::handles::get(h5).is_none(), "cached _get_osfhandle must retire on _dup2");
            assert!(crate::handles::get(h5_dup).is_some());

            // Sibling still reads and writes the original file after `_dup2`.
            assert_eq!(read_win_from_start(h5_dup), b"CRT-DUP2");
            let mut w5 = 0u32;
            assert_eq!(
                WriteFile(h5_dup, b"!OK".as_ptr() as *const c_void, 3, &mut w5, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(w5, 3);
            assert_eq!(read_win_from_start(h5_dup), b"CRT-DUP2!OK");

            // Destination fd now refers to `crt_other.bin`.
            assert_eq!(read_all_crt(fd5), b"OTHER-FD");

            // Closing the surviving sibling must NOT disturb destination `fd5` or its new handle!
            assert_eq!(CloseHandle(h5_dup), TRUE);
            assert!(crate::handles::get(h5_dup).is_none());
            assert_eq!(read_all_crt(fd5), b"OTHER-FD");

            let h5_new = _get_osfhandle(fd5) as HANDLE;
            assert_ne!(h5_new, INVALID_HANDLE_VALUE);
            assert_ne!(h5_new, h5);
            assert_eq!(_get_osfhandle(fd5), h5_new as isize);
            assert_eq!(read_win_from_start(h5_new), b"OTHER-FD");
            let mut w_other = 0u32;
            assert_eq!(
                WriteFile(h5_new, b"+NEW".as_ptr() as *const c_void, 4, &mut w_other, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(w_other, 4);
            assert_eq!(read_all_crt(fd5), b"OTHER-FD+NEW");

            assert_eq!(_close(fd5), 0);
            assert_eq!(_close(fd_other), 0);
            assert_eq!(std::fs::read(dir.join("crt_dup2.bin")).unwrap(), b"CRT-DUP2!OK");
            assert_eq!(std::fs::read(dir.join("crt_other.bin")).unwrap(), b"OTHER-FD+NEW");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crt_read_write_block_on_nonblocking_duplex_named_pipe_after_overlapped_write() {
        use crate::kernel32::file::{
            CreateFileW, CreateNamedPipeW, DisconnectNamedPipe, GetOverlappedResult, ReadFile,
            WriteFile, OVERLAPPED,
        };
        use crate::kernel32::threads::CloseHandle;
        use crate::types::{err, INVALID_HANDLE_VALUE, TRUE};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        unsafe {
            let pname = crate::strings::to_wide_z(&format!(
                "\\\\.\\pipe\\aw2_crt_nb_pipe_test_{}",
                std::process::id()
            ));
            let srv = CreateNamedPipeW(
                pname.as_ptr(),
                0x4000_0003, // PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED
                0,
                1,
                4096,
                4096,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(srv, INVALID_HANDLE_VALUE);

            let cli = CreateFileW(
                pname.as_ptr(),
                0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                0,
                std::ptr::null_mut(),
                3,           // OPEN_EXISTING
                0x4000_0000, // FILE_FLAG_OVERLAPPED
                std::ptr::null_mut(),
            );
            assert_ne!(cli, INVALID_HANDLE_VALUE);

            let cli_fd = _open_osfhandle(cli as isize, O_BINARY);
            assert!(cli_fd >= 0);

            // A 1-byte overlapped WriteFile permanently enables O_NONBLOCK on the shared
            // open file description (visible through cli_fd via F_DUPFD_CLOEXEC).
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut nw = 0u32;
            let ok = WriteFile(cli, b"X".as_ptr() as *const c_void, 1, &mut nw, &mut ov);
            if ok == 0 {
                assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
                assert_eq!(GetOverlappedResult(cli, &mut ov, &mut nw, TRUE), TRUE);
            }
            assert_eq!(nw, 1);

            let mut one = [0u8; 1];
            let mut nr = 0u32;
            assert_eq!(ReadFile(srv, one.as_mut_ptr() as *mut c_void, 1, &mut nr, std::ptr::null_mut()), TRUE);
            assert_eq!(nr, 1);
            assert_eq!(&one, b"X");
            assert_ne!(
                libc::fcntl(cli_fd, libc::F_GETFL) & libc::O_NONBLOCK,
                0,
                "expected shared O_NONBLOCK after overlapped pipe write"
            );

            // 1. CRT _read on an empty nonblocking pipe must wait for data (not fail with EAGAIN)
            //    and preserve ordinary short read counts.
            let (r_tx, r_rx) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut buf = [0u8; 32];
                let n = _read(cli_fd, buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
                let e = errno::get();
                let _ = r_tx.send((n, e, buf));
            });
            std::thread::sleep(Duration::from_millis(25));
            assert!(
                matches!(r_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "_read on empty pipe returned prematurely instead of waiting"
            );
            let msg = b"hello-pipe";
            assert_eq!(
                WriteFile(srv, msg.as_ptr() as *const c_void, msg.len() as u32, &mut nw, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(nw as usize, msg.len());
            let (n, e, buf) = r_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("_read on pipe hung after data arrived");
            reader.join().unwrap();
            assert_eq!(n as usize, msg.len(), "_read failed with errno={e}");
            assert_eq!(&buf[..n as usize], msg);

            // 2. Backpressured CRT _write must wait and resume after partial writes, delivering
            //    all 256 KiB intact and in exact order while keeping shared O_NONBLOCK intact.
            //    Shrink SO_SNDBUF on the socketpair client fd to guarantee backpressure
            //    independent of host socket defaults.
            let small_sndbuf: libc::c_int = 4096;
            assert_eq!(
                libc::setsockopt(
                    cli_fd,
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    &small_sndbuf as *const libc::c_int as *const c_void,
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                ),
                0
            );
            let (srv_fd, _) = crate::kernel32::file::file_fd_and_kind(srv)
                .expect("connected named pipe server must have a live POSIX fd");

            let payload: Vec<u8> = (0..256 * 1024usize)
                .map(|i| ((i.wrapping_mul(31).wrapping_add(7)) & 0xFF) as u8)
                .collect();
            let payload_send = payload.clone();
            let (w_tx, w_rx) = mpsc::channel();
            let writer = std::thread::spawn(move || {
                let n = _write(
                    cli_fd,
                    payload_send.as_ptr() as *const c_void,
                    payload_send.len() as u32,
                );
                let e = errno::get();
                let _ = w_tx.send((n, e));
            });
            std::thread::sleep(Duration::from_millis(25));
            assert!(
                matches!(w_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "backpressured _write returned prematurely instead of waiting"
            );

            let mut received = Vec::with_capacity(payload.len());
            let mut chunk = [0u8; 8192];
            let deadline = Instant::now() + Duration::from_secs(5);
            while received.len() < payload.len() {
                let mut pfd = libc::pollfd {
                    fd: srv_fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let pr = loop {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    assert!(
                        !rem.is_zero(),
                        "timed out draining backpressured _write ({}/{} bytes received; writer={:?})",
                        received.len(),
                        payload.len(),
                        w_rx.try_recv()
                    );
                    let timeout_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
                    let rc = libc::poll(&mut pfd, 1, timeout_ms);
                    if rc < 0 && *libc::__error() == libc::EINTR {
                        continue;
                    }
                    break rc;
                };
                assert!(
                    pr > 0,
                    "poll(srv_fd) failed or timed out (rc={pr}, errno={}, {}/{} bytes, writer={:?})",
                    *libc::__error(),
                    received.len(),
                    payload.len(),
                    w_rx.try_recv()
                );
                assert!(
                    (pfd.revents & libc::POLLIN) != 0,
                    "pipe peer closed/errored before full payload (revents={:#x}, {}/{} bytes, writer={:?})",
                    pfd.revents,
                    received.len(),
                    payload.len(),
                    w_rx.try_recv()
                );
                let want = (payload.len() - received.len()).min(chunk.len()) as u32;
                let mut got = 0u32;
                let rok = ReadFile(
                    srv,
                    chunk.as_mut_ptr() as *mut c_void,
                    want,
                    &mut got,
                    std::ptr::null_mut(),
                );
                assert_eq!(
                    rok,
                    TRUE,
                    "ReadFile(srv) failed with {} ({}/{} bytes, writer={:?})",
                    crate::teb::last_error(),
                    received.len(),
                    payload.len(),
                    w_rx.try_recv()
                );
                assert!(got > 0, "unexpected 0-byte ReadFile before full payload");
                received.extend_from_slice(&chunk[..got as usize]);
            }
            let (wn, we) = w_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("backpressured _write hung while peer drained");
            writer.join().unwrap();
            assert_eq!(wn as usize, payload.len(), "_write failed with errno={we}");
            assert_eq!(received, payload);
            assert_ne!(
                libc::fcntl(cli_fd, libc::F_GETFL) & libc::O_NONBLOCK,
                0,
                "CRT retry path must not toggle shared O_NONBLOCK off"
            );

            // 3. Peer disconnect/close terminates waiting CRT _read with 0 (EOF) and causes
            //    subsequent CRT _write to fail cleanly with EPIPE.
            let (eof_tx, eof_rx) = mpsc::channel();
            let eof_reader = std::thread::spawn(move || {
                let mut buf = [0u8; 16];
                let n = _read(cli_fd, buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
                let e = errno::get();
                let _ = eof_tx.send((n, e));
            });
            std::thread::sleep(Duration::from_millis(25));
            assert!(matches!(eof_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            assert_eq!(DisconnectNamedPipe(srv), TRUE);
            assert_eq!(CloseHandle(srv), TRUE);

            let (eof_n, eof_e) = eof_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("_read on pipe hung after peer closed");
            eof_reader.join().unwrap();
            assert_eq!(eof_n, 0, "expected EOF (0), got {eof_n} errno={eof_e}");

            assert_eq!(_write(cli_fd, b"after-eof".as_ptr() as *const c_void, 9), -1);
            assert_eq!(errno::get(), EPIPE);

            assert_eq!(_close(cli_fd), 0);
            assert!(crate::handles::get(cli).is_none());
        }
    }

    #[test]
    fn std_fd_get_osfhandle_tracks_fd_independently_of_set_std_handle_and_dup2() {
        use crate::kernel32::file::{CreateFileW, GetStdHandle, SetStdHandle, WriteFile};
        use crate::kernel32::threads::{CloseHandle, DuplicateHandle};
        use crate::types::{HANDLE, INVALID_HANDLE_VALUE, TRUE};

        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

        struct StdFd1Guard {
            saved_posix_1: i32,
            saved_std_out: HANDLE,
        }
        impl Drop for StdFd1Guard {
            fn drop(&mut self) {
                unsafe {
                    SetStdHandle(STD_OUTPUT_HANDLE, self.saved_std_out);
                    let _ = libc::dup2(self.saved_posix_1, 1);
                    let prev = FDS.lock().unwrap().get_or_insert_with(HashMap::new).remove(&1);
                    if let Some(old) = prev {
                        if let Some(old_h) = old.info.osf_handle {
                            let _ = crate::handles::close(old_h as HANDLE);
                        }
                    }
                    let _ = libc::close(self.saved_posix_1);
                }
            }
        }

        let dir = std::env::temp_dir().join(format!("aw2_std_osf_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("M:\\", &dir);

        unsafe {
            let create_win = |win_path: &str| -> HANDLE {
                let p = crate::strings::to_wide_z(win_path);
                let h = CreateFileW(
                    p.as_ptr(),
                    0xC000_0000,
                    3,
                    std::ptr::null_mut(),
                    2, // CREATE_ALWAYS
                    0x80,
                    std::ptr::null_mut(),
                );
                assert_ne!(h, INVALID_HANDLE_VALUE);
                h
            };

            let write_win = |h: HANDLE, data: &[u8]| {
                let mut written = 0u32;
                assert_eq!(
                    WriteFile(h, data.as_ptr() as *const c_void, data.len() as u32, &mut written, std::ptr::null_mut()),
                    TRUE
                );
                assert_eq!(written as usize, data.len());
            };

            let saved_posix_1 = libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3);
            assert!(saved_posix_1 >= 3);
            let saved_std_out = GetStdHandle(STD_OUTPUT_HANDLE);
            let _guard = StdFd1Guard { saved_posix_1, saved_std_out };

            // Open helper files before closing slot 1 so `CreateFileW` / `_open` cannot claim slot 1.
            let fd_extra = _open(b"M:\\extra.bin\0".as_ptr(), O_RDWR | O_CREAT | O_TRUNC | O_BINARY, 0x180);
            let h_alias = create_win("M:\\alias.bin");
            let fd_a = _open(b"M:\\fd1_a.bin\0".as_ptr(), O_RDWR | O_CREAT | O_TRUNC | O_BINARY, 0x180);
            let fd_b = _open(b"M:\\fd1_b.bin\0".as_ptr(), O_RDWR | O_CREAT | O_TRUNC | O_BINARY, 0x180);
            let h_win = create_win("M:\\std_win.bin");
            assert!(fd_extra >= 3 && fd_a >= 3 && fd_b >= 3);

            // 1. With standard slot 1 closed, exporting another fd via _get_osfhandle must use
            //    min fd 3 and leave closed slot 1 unpopulated; _open_osfhandle aliasing into a
            //    standard slot preserves the exact transferred Win32 handle.
            assert_eq!(_close(1), 0);
            assert!(!fd_valid(1));
            assert_eq!(_get_osfhandle(1), -1);
            assert_eq!(errno::get(), EBADF);

            let h_extra = _get_osfhandle(fd_extra) as HANDLE;
            assert_ne!(h_extra, INVALID_HANDLE_VALUE);
            let extra_obj = crate::kernel32::file::get_file(h_extra).expect("exported FileObj");
            assert!(extra_obj.fd() >= 3, "internal duplicate must not occupy closed std slot");
            assert_ne!(libc::fcntl(extra_obj.fd(), libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            drop(extra_obj);
            assert!(!fd_valid(1), "exporting another fd must not populate closed slot 1");
            assert_eq!(_close(fd_extra), 0);

            let fd_alias = _open_osfhandle(h_alias as isize, O_BINARY);
            assert!((0..=2).contains(&fd_alias), "expected _open_osfhandle to reuse closed std slot, got {fd_alias}");
            assert_eq!(_get_osfhandle(fd_alias), h_alias as isize);
            write_win(h_alias, b"ALIAS");
            assert_eq!(_close(fd_alias), 0);
            assert!(crate::handles::get(h_alias).is_none());

            // 2. Bind POSIX fd 1 to file A and redirect Win32 STD_OUTPUT_HANDLE to a distinct file.
            //    _get_osfhandle(1) must track fd 1 (not STD_OUTPUT_HANDLE), stay cached/stable
            //    before and after SetStdHandle, support DuplicateHandle lifetime across _dup2,
            //    and track file B after _dup2(fd_b, 1).
            assert_eq!(_dup2(fd_a, 1), 0);

            assert_eq!(SetStdHandle(STD_OUTPUT_HANDLE, h_win), TRUE);
            assert_eq!(GetStdHandle(STD_OUTPUT_HANDLE), h_win);

            let h1_a = _get_osfhandle(1) as HANDLE;
            assert_ne!(h1_a, INVALID_HANDLE_VALUE);
            assert_ne!(h1_a, h_win);
            assert_ne!(h1_a, saved_std_out);
            assert_eq!(_get_osfhandle(1), h1_a as isize); // cached identity stable
            let h1_a_obj = crate::kernel32::file::get_file(h1_a).expect("fd 1 FileObj");
            assert!(h1_a_obj.fd() >= 3);
            assert_ne!(libc::fcntl(h1_a_obj.fd(), libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            drop(h1_a_obj);

            let mut h1_a_dup: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DuplicateHandle(
                    crate::handles::CURRENT_PROCESS,
                    h1_a,
                    crate::handles::CURRENT_PROCESS,
                    &mut h1_a_dup,
                    0,
                    0,
                    2, // DUPLICATE_SAME_ACCESS
                ),
                TRUE
            );
            assert!(!h1_a_dup.is_null() && h1_a_dup != h1_a);

            write_win(GetStdHandle(STD_OUTPUT_HANDLE), b"WIN-A");
            write_win(h1_a, b"FD1-A");

            // Redirect POSIX fd 1 to file B; old cached handle retires, DuplicateHandle sibling survives.
            assert_eq!(_dup2(fd_b, 1), 0);
            assert!(crate::handles::get(h1_a).is_none());
            assert!(crate::handles::get(h1_a_dup).is_some());
            write_win(h1_a_dup, b"+DUP");
            assert_eq!(CloseHandle(h1_a_dup), TRUE);

            assert_eq!(GetStdHandle(STD_OUTPUT_HANDLE), h_win);
            let h1_b = _get_osfhandle(1) as HANDLE;
            assert_ne!(h1_b, INVALID_HANDLE_VALUE);
            assert_ne!(h1_b, h1_a);
            assert_ne!(h1_b, h_win);
            assert_eq!(_get_osfhandle(1), h1_b as isize); // cached identity stable after _dup2
            let h1_b_obj = crate::kernel32::file::get_file(h1_b).expect("redirected fd 1 FileObj");
            assert!(h1_b_obj.fd() >= 3);
            drop(h1_b_obj);

            write_win(h1_b, b"FD1-B");
            write_win(GetStdHandle(STD_OUTPUT_HANDLE), b"+WIN-B");

            assert_eq!(_close(fd_a), 0);
            assert_eq!(_close(fd_b), 0);
            drop(_guard);
            assert_eq!(CloseHandle(h_win), TRUE);

            assert_eq!(std::fs::read(dir.join("alias.bin")).unwrap(), b"ALIAS");
            assert_eq!(std::fs::read(dir.join("std_win.bin")).unwrap(), b"WIN-A+WIN-B");
            assert_eq!(std::fs::read(dir.join("fd1_a.bin")).unwrap(), b"FD1-A+DUP");
            assert_eq!(std::fs::read(dir.join("fd1_b.bin")).unwrap(), b"FD1-B");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unicode_text_modes_and_fopen_ccs_utf16le_utf8() {
        let dir = std::env::temp_dir().join(format!("aw2_stdio_u16_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("U:\\", &dir);

        unsafe {
            // 1. fopen with ccs=UTF-16LE writes UTF-16LE BOM + CRLF-translated UTF-16LE.
            let f = fopen(b"U:\\u16.txt\0".as_ptr(), b"w, ccs=UTF-16LE\0".as_ptr());
            assert!(!f.is_null());
            let wtext = crate::strings::to_wide_z("Hi\n世界");
            assert_eq!(fputws(wtext.as_ptr(), f), 0);
            assert_eq!(fclose(f), 0);

            let raw = std::fs::read(dir.join("u16.txt")).unwrap();
            let mut expected = vec![0xFFu8, 0xFE]; // UTF-16LE BOM
            for u in "Hi\r\n世界".encode_utf16() {
                expected.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(raw, expected);

            // 2. BOM precedence: opening UTF-16LE BOM file with ccs=UTF-8 decodes as UTF-16LE!
            let f = fopen(b"U:\\u16.txt\0".as_ptr(), b"r, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            let mut line = [0u16; 32];
            assert!(!fgetws(line.as_mut_ptr(), 32, f).is_null());
            assert_eq!(from_wide(line.as_ptr()), "Hi\n");
            let c0 = fgetwc(f);
            assert_eq!(c0, '世' as u32);
            assert_eq!(_ungetwc_nolock(c0, f), c0);
            assert!(!fgetws(line.as_mut_ptr(), 32, f).is_null());
            assert_eq!(from_wide(line.as_ptr()), "世界");
            assert_eq!(_fclose_nolock(f), 0);

            // 3. fopen with ccs=UTF-8 writes UTF-8 BOM + CRLF UTF-8 and reads wide chars back.
            let f = fopen(b"U:\\u8.txt\0".as_ptr(), b"w, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            let w8 = crate::strings::to_wide_z("L1\nαβ");
            assert_eq!(fputws(w8.as_ptr(), f), 0);
            assert_eq!(fclose(f), 0);
            assert_eq!(std::fs::read(dir.join("u8.txt")).unwrap(), "\u{FEFF}L1\r\nαβ".as_bytes());

            let f = fopen(b"U:\\u8.txt\0".as_ptr(), b"r, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            assert!(!fgetws(line.as_mut_ptr(), 32, f).is_null());
            assert_eq!(from_wide(line.as_ptr()), "L1\n");
            assert!(!fgetws(line.as_mut_ptr(), 32, f).is_null());
            assert_eq!(from_wide(line.as_ptr()), "αβ");
            assert_eq!(fclose(f), 0);

            // 4. Low-level _open(_O_U16TEXT) without BOM, CRLF translation, odd-count EINVAL, _setmode.
            let fd = _open(b"U:\\low16.txt\0".as_ptr(), O_RDWR | O_CREAT | O_TRUNC | O_U16TEXT, 0x180);
            assert!(fd >= 0);
            let payload: Vec<u8> = "A\nB".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(_write(fd, payload.as_ptr() as *const c_void, payload.len() as u32), payload.len() as i32);
            // Odd byte count fails with EINVAL in Unicode text mode.
            assert_eq!(_write(fd, payload.as_ptr() as *const c_void, 3), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_lseek(fd, 0, 0), 0);
            let mut rbuf = [0u8; 16];
            let got = _read(fd, rbuf.as_mut_ptr() as *mut c_void, 16);
            assert_eq!(got, payload.len() as i32);
            assert_eq!(&rbuf[..got as usize], payload.as_slice());
            assert_eq!(_setmode(fd, O_BINARY), O_U16TEXT);
            assert_eq!(_setmode(fd, O_U8TEXT), O_BINARY);
            assert_eq!(_close(fd), 0);

            // 5. Invalid ccs value invokes invalid-parameter handler and fails with EINVAL.
            unsafe extern "win64" fn noop_iph(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
            let prev_iph = crate::ucrt::runtime::_set_invalid_parameter_handler(noop_iph as *const () as usize);
            assert!(fopen(b"U:\\bad.txt\0".as_ptr(), b"w, ccs=BOGUS\0".as_ptr()).is_null());
            assert_eq!(errno::get(), EINVAL);
            crate::ucrt::runtime::_set_invalid_parameter_handler(prev_iph);

            // 6. Unbuffered ccs=UTF-8 stream decodes supplementary UTF-16 surrogate pairs cleanly.
            let f = fopen(b"U:\\surr.txt\0".as_ptr(), b"w, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            let w_surr = crate::strings::to_wide_z("A😀B");
            assert_eq!(fputws(w_surr.as_ptr(), f), 0);
            assert_eq!(fclose(f), 0);
            let f = fopen(b"U:\\surr.txt\0".as_ptr(), b"r, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(setvbuf(f, std::ptr::null_mut(), 4, 0), 0); // _IONBF
            let mut got_units = Vec::new();
            loop {
                let ch = fgetwc(f);
                if ch == WEOF {
                    break;
                }
                got_units.push(ch as u16);
            }
            assert_eq!(String::from_utf16_lossy(&got_units), "A😀B");
            assert_eq!(fclose(f), 0);

            // 7. Non-seekable pipe with _O_U8TEXT preserves unread bytes across small 2-byte reads
            //    and splits/resumes surrogate pairs cleanly.
            let mut pfds = [0i32; 2];
            assert_eq!(libc::pipe(pfds.as_mut_ptr()), 0);
            assert_eq!(libc::write(pfds[1], "ABCD😀".as_ptr() as *const c_void, 8), 8);
            libc::close(pfds[1]);
            assert_eq!(_setmode(pfds[0], O_U8TEXT), O_TEXT);
            let mut pipe_units = Vec::new();
            loop {
                let mut one = [0u8; 2];
                let n = _read(pfds[0], one.as_mut_ptr() as *mut c_void, 2);
                if n <= 0 {
                    break;
                }
                assert_eq!(n, 2);
                pipe_units.push(u16::from_le_bytes(one));
            }
            assert_eq!(String::from_utf16_lossy(&pipe_units), "ABCD😀");
            assert_eq!(_close(pfds[0]), 0);

            // 8. Querying position via _telli64 and _eof mid-surrogate preserves pending low surrogate!
            std::fs::write(dir.join("tell_surr.txt"), "😀B".as_bytes()).unwrap();
            let fd_s = _open(b"U:\\tell_surr.txt\0".as_ptr(), O_RDONLY | O_U8TEXT, 0);
            assert!(fd_s >= 0);
            let mut u = [0u8; 2];
            assert_eq!(_read(fd_s, u.as_mut_ptr() as *mut c_void, 2), 2);
            let hi = u16::from_le_bytes(u);
            assert!(_telli64(fd_s) >= 0);
            assert_eq!(_eof(fd_s), 0);
            assert_eq!(_read(fd_s, u.as_mut_ptr() as *mut c_void, 2), 2);
            let lo = u16::from_le_bytes(u);
            assert_eq!(_read(fd_s, u.as_mut_ptr() as *mut c_void, 2), 2);
            let b_ch = u16::from_le_bytes(u);
            assert_eq!(String::from_utf16_lossy(&[hi, lo, b_ch]), "😀B");
            assert_eq!(_eof(fd_s), 1);
            assert_eq!(_close(fd_s), 0);

            // File ending with a single supplementary char: _eof must stay 0 while low surrogate is pending.
            std::fs::write(dir.join("eof_surr.txt"), "😀".as_bytes()).unwrap();
            let fd_e = _open(b"U:\\eof_surr.txt\0".as_ptr(), O_RDONLY | O_U8TEXT, 0);
            assert!(fd_e >= 0);
            let mut eof_units = Vec::new();
            while _eof(fd_e) == 0 {
                let mut one = [0u8; 2];
                let n = _read(fd_e, one.as_mut_ptr() as *mut c_void, 2);
                assert_eq!(n, 2);
                eof_units.push(u16::from_le_bytes(one));
            }
            assert_eq!(String::from_utf16_lossy(&eof_units), "😀");
            assert_eq!(_eof(fd_e), 1);
            assert_eq!(_close(fd_e), 0);

            // 9. Buffered ccs=UTF-8 ftell/fgetpos/fseek/fsetpos and read->write discard_read
            //    track physical UTF-8 byte offsets accurately across BOM, multibyte, and CRLF.
            std::fs::write(dir.join("bom_pos.txt"), "\u{FEFF}ABCDαβ\r\n😀Z".as_bytes()).unwrap();
            let f = fopen(b"U:\\bom_pos.txt\0".as_ptr(), b"r+, ccs=UTF-8\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fgetwc(f), 'A' as u32);
            let pos_b = ftell(f);
            assert_eq!(pos_b, 4); // 3-byte BOM + 1-byte 'A'
            let mut gpos_b = 0i64;
            assert_eq!(fgetpos(f, &mut gpos_b), 0);
            assert_eq!(gpos_b, 4);
            assert_eq!(fgetwc(f), 'B' as u32);
            assert_eq!(fgetwc(f), 'C' as u32);
            assert_eq!(fgetwc(f), 'D' as u32);
            assert_eq!(fgetwc(f), 'α' as u32);
            let pos_beta = ftell(f);
            assert_eq!(pos_beta, 9); // 3 + 4 + 2('α')
            assert_eq!(fgetwc(f), 'β' as u32);
            assert_eq!(fgetwc(f), '\n' as u32);
            let pos_emoji = ftell(f);
            assert_eq!(pos_emoji, 13); // 9 + 2('β') + 2("\r\n")
            // Restore saved position before 'B' via fsetpos -> reads 'B' without BOM corruption.
            assert_eq!(fsetpos(f, &gpos_b), 0);
            assert_eq!(fgetwc(f), 'B' as u32);
            // Restore saved position before '😀' via fseek -> reads surrogate pair + 'Z'.
            assert_eq!(fseek(f, pos_emoji, 0), 0);
            let em_hi = fgetwc(f) as u16;
            let em_lo = fgetwc(f) as u16;
            let z_ch = fgetwc(f) as u16;
            assert_eq!(String::from_utf16_lossy(&[em_hi, em_lo, z_ch]), "😀Z");
            // Read-then-write (discard_read) on r+ ccs=UTF-8 repositions at exact physical offset.
            assert_eq!(fseek(f, pos_b, 0), 0);
            assert_eq!(fgetwc(f), 'B' as u32); // consumes 'B' (offset 5), buffers rest
            assert_eq!(fputwc('X' as u16, f), 'X' as u32); // overwrites 'C' at physical offset 5
            assert_eq!(fclose(f), 0);
            assert_eq!(std::fs::read(dir.join("bom_pos.txt")).unwrap(), "\u{FEFF}ABXDαβ\r\n😀Z".as_bytes());

            // 10. Non-Unicode wide text stdio honors the active LC_CTYPE code page (CP1252 / CP932).
            assert!(!crate::ucrt::locale::setlocale(0, b"de-DE\0".as_ptr()).is_null());
            let f = fopen(b"U:\\cp1252.txt\0".as_ptr(), b"w\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fputwc('€' as u16, f), '€' as u32);
            assert_eq!(fputwc('A' as u16, f), 'A' as u32);
            let w_euro = crate::strings::to_wide_z("€B");
            assert_eq!(fputws(w_euro.as_ptr(), f), 0);
            assert_eq!(fclose(f), 0);
            // CP1252 encodes '€' as single byte 0x80 (not UTF-8 E2 82 AC).
            assert_eq!(std::fs::read(dir.join("cp1252.txt")).unwrap(), vec![0x80, b'A', 0x80, b'B']);

            let f = fopen(b"U:\\cp1252.txt\0".as_ptr(), b"r\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fgetwc(f), '€' as u32);
            assert_eq!(fgetwc(f), 'A' as u32);
            assert_eq!(ungetwc('€' as u32, f), '€' as u32);
            assert_eq!(fgetwc(f), '€' as u32);
            assert_eq!(fgetwc(f), '€' as u32);
            assert_eq!(fgetwc(f), 'B' as u32);
            assert_eq!(fgetwc(f), WEOF);
            assert_eq!(fclose(f), 0);

            // DBCS locale (ja-JP -> CP932) roundtrip via fputwc/fgetwc, and unmappable char -> EILSEQ.
            assert!(!crate::ucrt::locale::setlocale(0, b"ja-JP\0".as_ptr()).is_null());
            let f = fopen(b"U:\\cp932.txt\0".as_ptr(), b"w\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fputwc('あ' as u16, f), 'あ' as u32);
            assert_eq!(fputwc('€' as u16, f), WEOF); // unmappable in CP932 -> must reject, not emit FC FC
            assert_eq!(errno::get(), EILSEQ);
            clearerr(f);
            assert_eq!(fputwc('Z' as u16, f), 'Z' as u32);
            assert_eq!(fclose(f), 0);
            assert_eq!(std::fs::read(dir.join("cp932.txt")).unwrap(), vec![0x82, 0xA0, b'Z']);
            let f = fopen(b"U:\\cp932.txt\0".as_ptr(), b"r\0".as_ptr());
            assert!(!f.is_null());
            assert_eq!(fgetwc(f), 'あ' as u32);
            assert_eq!(fgetwc(f), 'Z' as u32);
            assert_eq!(fclose(f), 0);

            assert!(!crate::ucrt::locale::setlocale(0, b"C\0".as_ptr()).is_null());

            // 11. Non-seekable FIFO with _O_U16TEXT preserves CR lookahead (full and partial units)
            //     and translates CRLF across 2-byte reads without losing data.
            let fifo_path = dir.join("u16_lookahead.fifo");
            let fifo_c = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(libc::mkfifo(fifo_c.as_ptr(), 0o600), 0);
            // Open O_RDWR on the FIFO via _open with O_U16TEXT (non-seekable, raw=false).
            let fd_fifo = _open(b"U:\\u16_lookahead.fifo\0".as_ptr(), O_RDWR | O_U16TEXT, 0);
            assert!(fd_fifo >= 0);
            let w_fifo = libc::open(fifo_c.as_ptr(), libc::O_WRONLY);
            assert!(w_fifo >= 0);

            // Case A: UTF-16LE "\rAB" read 2 bytes at a time -> retains 'A' lookahead on ESPIPE.
            let payload_rab: Vec<u8> = "\rAB".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(
                libc::write(w_fifo, payload_rab.as_ptr() as *const c_void, payload_rab.len()),
                payload_rab.len() as isize
            );
            let mut got_rab = Vec::new();
            for _ in 0..3 {
                let mut u = [0u8; 2];
                assert_eq!(_read(fd_fifo, u.as_mut_ptr() as *mut c_void, 2), 2);
                got_rab.push(u16::from_le_bytes(u));
            }
            assert_eq!(String::from_utf16_lossy(&got_rab), "\rAB");

            // Case B: UTF-16LE "\r\n\r\r\nC" read 2 bytes at a time -> "\n\r\nC".
            let payload_crlf: Vec<u8> = "\r\n\r\r\nC".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(
                libc::write(w_fifo, payload_crlf.as_ptr() as *const c_void, payload_crlf.len()),
                payload_crlf.len() as isize
            );
            let mut got_crlf = Vec::new();
            for _ in 0..4 {
                let mut u = [0u8; 2];
                assert_eq!(_read(fd_fifo, u.as_mut_ptr() as *mut c_void, 2), 2);
                got_crlf.push(u16::from_le_bytes(u));
            }
            assert_eq!(String::from_utf16_lossy(&got_crlf), "\n\r\nC");

            // Case C: Partial UTF-16LE lookahead on closed pipe: "\r" + single byte 0x44, then EOF;
            // and split partial delivery on a live pipe ("\r" + 0x44, then 0x00 -> "\rD").
            let mut pfds16 = [0i32; 2];
            assert_eq!(libc::pipe(pfds16.as_mut_ptr()), 0);
            // Force raw=false on the pipe fd (matching open_host_path on a non-seekable descriptor).
            set_fd_info(
                pfds16[0],
                FdInfo { mode: TextMode::Utf16Le, win_mode: O_U16TEXT, raw: false, legacy: LegacyFd::default(), osf_handle: None },
            );
            let writer_fd = pfds16[1];
            let writer = std::thread::spawn(move || {
                // Send "\r" (2 bytes) + low byte of 'D' (0x44), pause, then send high byte (0x00) + close.
                let part1 = [0x0Du8, 0x00, b'D'];
                assert_eq!(libc::write(writer_fd, part1.as_ptr() as *const c_void, part1.len()), 3);
                std::thread::sleep(std::time::Duration::from_millis(15));
                let part2 = [0x00u8];
                assert_eq!(libc::write(writer_fd, part2.as_ptr() as *const c_void, 1), 1);
                libc::close(writer_fd);
            });
            let mut u1 = [0u8; 2];
            let mut u2 = [0u8; 2];
            assert_eq!(_read(pfds16[0], u1.as_mut_ptr() as *mut c_void, 2), 2);
            assert_eq!(_read(pfds16[0], u2.as_mut_ptr() as *mut c_void, 2), 2);
            assert_eq!(_read(pfds16[0], u2.as_mut_ptr() as *mut c_void, 2), 0);
            writer.join().unwrap();
            assert_eq!(String::from_utf16_lossy(&[u16::from_le_bytes(u1), u16::from_le_bytes(u2)]), "\rD");
            assert_eq!(_close(pfds16[0]), 0);

            libc::close(w_fifo);
            assert_eq!(_close(fd_fifo), 0);

            // Case D: Non-seekable ANSI text descriptor preserves CR lookahead ("\rXY").
            let mut pfds_a = [0i32; 2];
            assert_eq!(libc::pipe(pfds_a.as_mut_ptr()), 0);
            set_fd_info(
                pfds_a[0],
                FdInfo { mode: TextMode::AnsiText, win_mode: O_TEXT, raw: false, legacy: LegacyFd::default(), osf_handle: None },
            );
            assert_eq!(libc::write(pfds_a[1], b"\rXY".as_ptr() as *const c_void, 3), 3);
            libc::close(pfds_a[1]);
            let mut got_a = Vec::new();
            loop {
                let mut b = 0u8;
                let k = _read(pfds_a[0], &mut b as *mut u8 as *mut c_void, 1);
                if k <= 0 {
                    break;
                }
                got_a.push(b);
            }
            assert_eq!(got_a, b"\rXY");
            assert_eq!(_close(pfds_a[0]), 0);

            // 12. BOM-less existing file: _open(_O_WTEXT) falls back to ANSI, whereas
            //     fopen("r, ccs=UNICODE") stays UTF-16LE per Microsoft Learn; readable append
            //     streams ("a+, ccs=UTF-8" / "a+, ccs=UTF-16LE") skip the BOM on read and append on write.
            std::fs::write(dir.join("nobom_ansi.txt"), b"A\r\nB").unwrap();
            let fd_w = _open(b"U:\\nobom_ansi.txt\0".as_ptr(), O_RDONLY | O_WTEXT, 0);
            assert!(fd_w >= 0);
            let mut ansi_buf = [0u8; 8];
            let nr = _read(fd_w, ansi_buf.as_mut_ptr() as *mut c_void, 8);
            assert_eq!(nr, 3);
            assert_eq!(&ansi_buf[..3], b"A\nB");
            assert_eq!(_close(fd_w), 0);

            let nobom_u16: Vec<u8> = "AB".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            std::fs::write(dir.join("nobom_u16.txt"), &nobom_u16).unwrap();
            let f_u = fopen(b"U:\\nobom_u16.txt\0".as_ptr(), b"r, ccs=UNICODE\0".as_ptr());
            assert!(!f_u.is_null());
            assert_eq!(fgetwc(f_u), 'A' as u32);
            assert_eq!(fgetwc(f_u), 'B' as u32);
            assert_eq!(fgetwc(f_u), WEOF);
            assert_eq!(fclose(f_u), 0);

            std::fs::write(dir.join("aplus_u8.txt"), "\u{FEFF}Hi".as_bytes()).unwrap();
            let f_ap = fopen(b"U:\\aplus_u8.txt\0".as_ptr(), b"a+, ccs=UTF-8\0".as_ptr());
            assert!(!f_ap.is_null());
            assert_eq!(fgetwc(f_ap), 'H' as u32); // BOM skipped on readable append stream
            assert_eq!(fgetwc(f_ap), 'i' as u32);
            assert_eq!(fputwc('!' as u16, f_ap), '!' as u32);
            assert_eq!(fclose(f_ap), 0);
            assert_eq!(std::fs::read(dir.join("aplus_u8.txt")).unwrap(), "\u{FEFF}Hi!".as_bytes());

            // 13. Write-only host file (mode 0200): fopen("a, ccs=UTF-8") retries O_WRONLY when
            //     opportunistic O_RDWR BOM inspection gets EACCES and appends in requested UTF-8.
            let wo_path = dir.join("writeonly_u8.txt");
            std::fs::write(&wo_path, b"pre:").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&wo_path, std::fs::Permissions::from_mode(0o200)).unwrap();
            }
            let f_wo = fopen(b"U:\\writeonly_u8.txt\0".as_ptr(), b"a, ccs=UTF-8\0".as_ptr());
            assert!(!f_wo.is_null(), "write-only append with ccs=UTF-8 must fall back to O_WRONLY");
            let w_app: Vec<u16> = "ok\0".encode_utf16().collect();
            assert!(fputws(w_app.as_ptr(), f_wo) >= 0);
            assert_eq!(fclose(f_wo), 0);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&wo_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            assert_eq!(std::fs::read(&wo_path).unwrap(), b"pre:ok");

            // 14. BOM write failure propagation + EINTR / short-write handling.
            let mut written = Vec::new();
            let mut calls = 0;
            write_all_with(&[0xEF, 0xBB, 0xBF], |chunk| {
                calls += 1;
                if calls == 1 {
                    return Err(libc::EINTR);
                }
                written.push(chunk[0]);
                Ok(1)
            })
            .unwrap();
            assert_eq!(written, vec![0xEF, 0xBB, 0xBF]);
            assert_eq!(
                write_all_with(&[0xEF, 0xBB, 0xBF], |_| Err(libc::ENOSPC)),
                Err(libc::ENOSPC)
            );
            // Real libc::write failure (EBADF on O_RDONLY host fd) propagates Err instead of Ok.
            let ro_empty = dir.join("bom_fail_empty.txt");
            std::fs::write(&ro_empty, b"").unwrap();
            let c_ro = std::ffi::CString::new(ro_empty.as_os_str().as_encoded_bytes()).unwrap();
            let ro_fd = libc::open(c_ro.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
            assert!(ro_fd >= 0);
            assert_eq!(
                apply_unicode_bom(ro_fd, O_WRONLY | O_U8TEXT, TextMode::Utf8, true, false, false),
                Err(libc::EBADF)
            );
            libc::close(ro_fd);
            assert_eq!(std::fs::metadata(&ro_empty).unwrap().len(), 0);

            // 15. BOM inspection pread failure (EBADF on O_WRONLY fd) propagates Err instead of
            //     silently treating the file as BOM-less.
            let wo_nonempty = dir.join("bom_pread_fail.txt");
            std::fs::write(&wo_nonempty, b"\xFF\xFEA\x00").unwrap();
            let c_wo_ne = std::ffi::CString::new(wo_nonempty.as_os_str().as_encoded_bytes()).unwrap();
            let wo_fd = libc::open(c_wo_ne.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            assert!(wo_fd >= 0);
            assert_eq!(
                apply_unicode_bom(wo_fd, O_WRONLY | O_APPEND | O_U8TEXT, TextMode::Utf8, false, true, false),
                Err(libc::EBADF)
            );
            libc::close(wo_fd);

            // 16. Malformed UTF-8 lead in _O_U8TEXT replaces only the invalid prefix (never
            //     swallowing valid following ASCII bytes like "ABC").
            let bad_u8 = dir.join("malformed_u8.txt");
            std::fs::write(&bad_u8, b"\xE2ABC\xE2\x82D").unwrap();
            let fd_bad = _open(b"U:\\malformed_u8.txt\0".as_ptr(), O_RDONLY | O_U8TEXT, 0);
            assert!(fd_bad >= 0);
            let mut u16_out = [0u16; 16];
            let got = _read(fd_bad, u16_out.as_mut_ptr() as *mut c_void, 32);
            assert_eq!(got, 12);
            assert_eq!(&u16_out[..6], &[0xFFFD, b'A' as u16, b'B' as u16, b'C' as u16, 0xFFFD, b'D' as u16]);
            assert_eq!(_close(fd_bad), 0);

            // 17. Incomplete UTF-8 refill error (EBADF on O_WRONLY fd with a pending leading byte)
            //     propagates -1 + EBADF and retains the leading byte instead of emitting U+FFFD.
            let err_u8 = dir.join("incomplete_err_u8.txt");
            std::fs::write(&err_u8, b"").unwrap();
            let c_err_u8 = std::ffi::CString::new(err_u8.as_os_str().as_encoded_bytes()).unwrap();
            let wo_u8_fd = libc::open(c_err_u8.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            assert!(wo_u8_fd >= 0);
            assert_eq!(_setmode(wo_u8_fd, O_U8TEXT), O_TEXT);
            let wo_info = fd_info(wo_u8_fd);
            store_u8_pending(wo_u8_fd, wo_info, U8Pending { raw: vec![0xE2], low_surrogate: None });
            errno::set(0);
            let mut u16_p = [0u16; 4];
            assert_eq!(_read(wo_u8_fd, u16_p.as_mut_ptr() as *mut c_void, 8), -1);
            assert_eq!(errno::get(), EBADF);
            assert_eq!(take_u8_pending(wo_u8_fd, wo_info).raw, vec![0xE2]);
            assert_eq!(_close(wo_u8_fd), 0);

            // 18. Large 64 KiB ASCII read in _O_U8TEXT stays O(n) and decodes accurately.
            let big_u8 = dir.join("big_ascii_u8.txt");
            let big_data = vec![b'Z'; 65536];
            std::fs::write(&big_u8, &big_data).unwrap();
            let fd_big = _open(b"U:\\big_ascii_u8.txt\0".as_ptr(), O_RDONLY | O_U8TEXT, 0);
            assert!(fd_big >= 0);
            let mut big_out = vec![0u16; 65536];
            let got_big = _read(fd_big, big_out.as_mut_ptr() as *mut c_void, 131072);
            assert_eq!(got_big, 131072);
            assert!(big_out.iter().all(|&u| u == b'Z' as u16));
            assert_eq!(_close(fd_big), 0);

            // 19. UTF-16LE odd-byte completion read error propagates -1 + errno and preserves
            //     the partial byte instead of reporting 0 (false EOF).
            let mut synth_pipe = [-1; 2];
            assert_eq!(_pipe(synth_pipe.as_mut_ptr(), 0, O_BINARY), 0);
            let synth_fd = synth_pipe[0];
            assert_eq!(_close(synth_pipe[1]), 0);
            assert_eq!(_setmode(synth_fd, O_U16TEXT), O_BINARY);
            let u16_info = fd_info(synth_fd);
            let mut out16 = [0u8; 8];
            let mut step = 0usize;
            errno::set(0);
            let (rc_err, _) = read_fd_tracked_inner_with(
                synth_fd,
                u16_info,
                out16.as_mut_ptr(),
                out16.len(),
                false,
                |_fd, dst, _len| {
                    step += 1;
                    if step == 1 {
                        *dst = b'A';
                        1
                    } else {
                        errno::set(errno::EIO);
                        -1
                    }
                },
            );
            assert_eq!(rc_err, -1);
            assert_eq!(errno::get(), errno::EIO);
            assert_eq!(take_u8_pending(synth_fd, u16_info).raw, vec![b'A']);

            // Recovery after transient error: re-seed the preserved byte and supply high byte 0x00.
            store_u8_pending(synth_fd, u16_info, U8Pending { raw: vec![b'A'], low_surrogate: None });
            let (rc_ok, _) = read_fd_tracked_inner_with(
                synth_fd,
                u16_info,
                out16.as_mut_ptr(),
                out16.len(),
                false,
                |_fd, dst, _len| {
                    *dst = 0x00;
                    1
                },
            );
            assert_eq!(rc_ok, 2);
            assert_eq!(&out16[..2], &[b'A', 0x00]);
            assert!(take_u8_pending(synth_fd, u16_info).raw.is_empty());

            // Partial complete unit + stray byte followed by EIO returns the complete unit first,
            // preserves the stray byte, and surfaces EIO on the next read.
            let mut step2 = 0usize;
            let (rc_part, _) = read_fd_tracked_inner_with(
                synth_fd,
                u16_info,
                out16.as_mut_ptr(),
                out16.len(),
                false,
                |_fd, dst, _len| {
                    step2 += 1;
                    if step2 == 1 {
                        *dst.add(0) = b'B';
                        *dst.add(1) = 0x00;
                        *dst.add(2) = b'C';
                        3
                    } else {
                        errno::set(errno::EIO);
                        -1
                    }
                },
            );
            assert_eq!(rc_part, 2);
            assert_eq!(&out16[..2], &[b'B', 0x00]);
            errno::set(0);
            let (rc_next_err, _) = read_fd_tracked_inner_with(
                synth_fd,
                u16_info,
                out16.as_mut_ptr(),
                out16.len(),
                false,
                |_fd, _dst, _len| {
                    errno::set(errno::EIO);
                    -1
                },
            );
            assert_eq!(rc_next_err, -1);
            assert_eq!(errno::get(), errno::EIO);
            assert_eq!(take_u8_pending(synth_fd, u16_info).raw, vec![b'C']);
            assert_eq!(_close(synth_fd), 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn freopen_pipe_and_popen_roundtrip() {
        let dir = std::env::temp_dir().join(format!("win32_rt_stdio_sm2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::path::add_mount("U:\\", &dir);

        unsafe {
            // freopen + _wfreopen redirect an open FILE* cleanly.
            let p1 = b"U:\\one.txt\0";
            let p2 = b"U:\\two.txt\0";
            let created = _creat(p1.as_ptr(), 0x180);
            assert!(created >= 0);
            assert_eq!(_write(created, b"replace".as_ptr().cast(), 7), 7);
            assert_eq!(_close(created), 0);
            let w1: Vec<u16> = "U:\\one.txt\0".encode_utf16().collect();
            let fd = _wcreat(w1.as_ptr(), 0x180);
            assert!(fd >= 0);
            assert_eq!(_close(fd), 0);
            assert!(std::fs::read(dir.join("one.txt")).unwrap().is_empty());
            let fp = fopen(p1.as_ptr(), b"wb\0".as_ptr());
            assert!(!fp.is_null());
            assert_eq!(fwrite(b"first".as_ptr().cast(), 1, 5, fp), 5);
            let mut out = [0xccu8; 10];
            let slot = out.as_mut_ptr().add(1).cast::<*mut FILE>();
            assert_eq!(freopen_s(slot, p2.as_ptr(), b"wb\0".as_ptr(), fp), 0);
            let fp2 = slot.read_unaligned();
            assert_eq!(fp2, fp);
            assert_eq!(fwrite(b"second".as_ptr().cast(), 1, 6, fp2), 6);
            let wp2: Vec<u16> = "U:\\two.txt\0".encode_utf16().collect();
            let wrm: Vec<u16> = "rb\0".encode_utf16().collect();
            assert_eq!(_wfreopen_s(slot, wp2.as_ptr(), wrm.as_ptr(), fp2), 0);
            let fp3 = slot.read_unaligned();
            assert_eq!(fp3, fp);
            assert_eq!((out[0], out[9]), (0xcc, 0xcc));
            let mut rbuf = [0u8; 16];
            let n = fread(rbuf.as_mut_ptr().cast(), 1, 16, fp3);
            assert_eq!(&rbuf[..n], b"second");
            assert_eq!(fclose(fp3), 0);
            assert_eq!(std::fs::read(dir.join("one.txt")).unwrap(), b"first");

            // _pipe creates a working CRT fd pair in both binary and text modes.
            let mut fds = [-1i32; 2];
            assert_eq!(_pipe(fds.as_mut_ptr(), 4096, O_BINARY | O_NOINHERIT), 0);
            assert_eq!(_write(fds[1], b"a\r\nb\n".as_ptr().cast(), 5), 5);
            let mut pbuf = [0u8; 16];
            assert_eq!(_read(fds[0], pbuf.as_mut_ptr().cast(), 16), 5);
            assert_eq!(&pbuf[..5], b"a\r\nb\n");
            assert_eq!(_close(fds[0]), 0);
            assert_eq!(_close(fds[1]), 0);

            // Text-mode _pipe (both explicit O_TEXT and default _fmode == O_TEXT) expands
            // LF -> CRLF on write and translates CRLF -> LF on read (including split reads).
            for pipe_flags in [O_TEXT | O_NOINHERIT, O_NOINHERIT] {
                let mut tfds = [-1i32; 2];
                assert_eq!(_pipe(tfds.as_mut_ptr(), 4096, pipe_flags), 0);
                // 1. Write expands '\n' -> "\r\n" on the wire (verify via raw POSIX read).
                assert_eq!(_write(tfds[1], b"hi\nby\n".as_ptr().cast(), 6), 6);
                let mut wire = [0u8; 16];
                let wn = libc::read(tfds[0], wire.as_mut_ptr().cast(), wire.len());
                assert_eq!(wn, 8);
                assert_eq!(&wire[..8], b"hi\r\nby\r\n");
                // 2. Read translates "\r\n" -> '\n' (including across a chunk boundary ending in '\r').
                assert_eq!(_write(tfds[1], b"x\ny\n".as_ptr().cast(), 4), 4);
                let mut tbuf = [0u8; 16];
                let r1 = _read(tfds[0], tbuf.as_mut_ptr().cast(), 2); // reads "x\r", peeks '\n' -> "x\n"
                assert_eq!(r1, 2);
                assert_eq!(&tbuf[..2], b"x\n");
                let r2 = _read(tfds[0], tbuf.as_mut_ptr().cast(), 16);
                assert_eq!(r2, 2);
                assert_eq!(&tbuf[..2], b"y\n");
                assert_eq!(_close(tfds[0]), 0);
                assert_eq!(_close(tfds[1]), 0);
            }

            // _popen pipe streams (via popen_open_pipe_stream / _open_osfhandle on CreatePipe)
            // must translate CRLF <-> LF in text modes ("rt", "r", "wt", "w") and preserve
            // raw bytes in binary modes ("rb", "wb").
            for (mode_str, expect_translated) in [
                ("rt", true),
                ("r", true),
                ("rb", false),
            ] {
                let mut rd_h: crate::types::HANDLE = std::ptr::null_mut();
                let mut wr_h: crate::types::HANDLE = std::ptr::null_mut();
                assert_eq!(
                    crate::kernel32::file::CreatePipe(&mut rd_h, &mut wr_h, std::ptr::null_mut(), 0),
                    crate::types::TRUE
                );
                let mut written = 0u32;
                assert_eq!(
                    crate::kernel32::file::WriteFile(
                        wr_h,
                        b"L1\r\nL2\r\n".as_ptr().cast(),
                        8,
                        &mut written,
                        std::ptr::null_mut(),
                    ),
                    crate::types::TRUE
                );
                assert_eq!(crate::kernel32::threads::CloseHandle(wr_h), crate::types::TRUE);
                let mf = parse_mode(mode_str).unwrap();
                let fp = popen_open_pipe_stream(StreamSlot::reserve().unwrap(), rd_h, &mf);
                assert!(!fp.is_null());
                let mut out = [0u8; 16];
                let got = fread(out.as_mut_ptr().cast(), 1, out.len(), fp);
                if expect_translated {
                    assert_eq!(&out[..got], b"L1\nL2\n", "mode {mode_str} must translate CRLF -> LF");
                } else {
                    assert_eq!(&out[..got], b"L1\r\nL2\r\n", "mode {mode_str} must keep CRLF verbatim");
                }
                assert_eq!(fclose(fp), 0);
            }

            for (mode_str, expect_translated) in [
                ("wt", true),
                ("w", true),
                ("wb", false),
            ] {
                let mut rd_h: crate::types::HANDLE = std::ptr::null_mut();
                let mut wr_h: crate::types::HANDLE = std::ptr::null_mut();
                assert_eq!(
                    crate::kernel32::file::CreatePipe(&mut rd_h, &mut wr_h, std::ptr::null_mut(), 0),
                    crate::types::TRUE
                );
                let mf = parse_mode(mode_str).unwrap();
                let fp = popen_open_pipe_stream(StreamSlot::reserve().unwrap(), wr_h, &mf);
                assert!(!fp.is_null());
                assert_eq!(fwrite(b"A\nB\n".as_ptr().cast(), 1, 4, fp), 4);
                assert_eq!(fclose(fp), 0);
                let mut wire = [0u8; 16];
                let mut got = 0u32;
                assert_eq!(
                    crate::kernel32::file::ReadFile(
                        rd_h,
                        wire.as_mut_ptr().cast(),
                        wire.len() as u32,
                        &mut got,
                        std::ptr::null_mut(),
                    ),
                    crate::types::TRUE
                );
                if expect_translated {
                    assert_eq!(&wire[..got as usize], b"A\r\nB\r\n", "mode {mode_str} must expand LF -> CRLF");
                } else {
                    assert_eq!(&wire[..got as usize], b"A\nB\n", "mode {mode_str} must keep LF verbatim");
                }
                assert_eq!(crate::kernel32::threads::CloseHandle(rd_h), crate::types::TRUE);
            }

            // _popen must NEVER escape to the host `/bin/sh`:
            // 1. Invalid modes / null args fail with EINVAL.
            assert!(_popen(std::ptr::null(), b"rb\0".as_ptr()).is_null());
            assert_eq!(*errno::_errno(), EINVAL);
            assert!(_popen(b"echo hi\0".as_ptr(), b"rw\0".as_ptr()).is_null());
            assert_eq!(*errno::_errno(), EINVAL);
            let old_handler = crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(
                ignore_line_error as *const () as usize,
            );
            let closed = _pclose(std::ptr::null_mut());
            crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(old_handler);
            assert_eq!(closed, -1);
            assert_eq!(*errno::_errno(), EINVAL);

            // 2. Without a guest COMSPEC/cmd.exe in the virtual drive, _popen fails with ENOENT
            //    and never executes host shell commands.
            let prev_comspec = crate::process::get_env("COMSPEC");
            crate::process::set_env("COMSPEC", Some("U:\\missing_cmd.exe"));
            let canary = dir.join("host_shell_escaped.txt");
            let shell_cmd = format!("touch '{}'\0", canary.display());
            assert!(_popen(shell_cmd.as_ptr(), b"rb\0".as_ptr()).is_null());
            assert_eq!(*errno::_errno(), errno::ENOENT);
            assert!(!canary.exists(), "_popen must never invoke host /bin/sh");

            // 3. Even when COMSPEC points to a valid PE header in the virtual drive, _popen
            //    routes strictly through CreateProcessW and fails closed when no verified runner
            //    is pinned (EACCES) or when the file is not a PE (ENOEXEC).
            let fake_cmd_host = dir.join("cmd.exe");
            let mut fake_pe = vec![0u8; 0x100];
            fake_pe[0..2].copy_from_slice(b"MZ");
            fake_pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            fake_pe[0x80..0x84].copy_from_slice(b"PE\0\0");
            std::fs::write(&fake_cmd_host, &fake_pe).unwrap();
            crate::process::set_env("COMSPEC", Some("U:\\cmd.exe"));
            assert!(_popen(b"echo hi\0".as_ptr(), b"rb\0".as_ptr()).is_null());
            assert_eq!(*errno::_errno(), EACCES);

            crate::process::set_env("COMSPEC", prev_comspec.as_deref());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
