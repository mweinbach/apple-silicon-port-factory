//! CRT console I/O on the runtime's active handles. Console calls share the
//! Win32 input queue and screen buffers, with independent input/output code
//! pages. Redirected handles retain byte-stream and UTF-8 conversion semantics.
//!
//! Console locks, pushback and character I/O adapted from Wine 12.0-rc2,
//! dlls/msvcrt/{console.c,mtdll.h} and dlls/ucrtbase/ucrtbase.spec.
//! Copyright 2000 Jon Griffiths and 2002 TransGaming Technologies Inc.
//! LGPL-2.1-or-later (see LICENSE-LGPL-2.1).
//! Line buffer contracts follow Microsoft Learn, "_cgets, _cgetws" and
//! "_cgets_s, _cgetws_s", including routines stubbed in that Wine revision.

use super::{errno, runtime};
use crate::kernel32::{console, file};
use crate::strings::{cstr_slice, wide_vec_unaligned};
use crate::types::{err, HANDLE};
use std::collections::VecDeque;
use std::ptr;
use std::sync::{Arc, Mutex, Weak};

const EOF: i32 = -1;
const WEOF: u16 = 0xffff;
const CONIO_LOCK: i32 = 8;

// The legacy CRT exports _lock/_unlock. Use the same recursive lock so a
// caller can serialize a group of nolock calls against ordinary conio calls.
pub(super) struct ConsoleLock(std::marker::PhantomData<*mut ()>);

impl ConsoleLock {
    pub(super) fn acquire() -> Self {
        unsafe { crate::msvcrt::_lock(CONIO_LOCK) };
        Self(std::marker::PhantomData)
    }
}

impl Drop for ConsoleLock {
    fn drop(&mut self) {
        unsafe { crate::msvcrt::_unlock(CONIO_LOCK) };
    }
}

// Public pushback permits just one character per width. The CRT scanner may
// need to restore a longer tentative prefix. These guards only protect the
// queues, never a blocking read or echo. The nolock APIs skip CONIO_LOCK.
static NARROW: Mutex<VecDeque<i32>> = Mutex::new(VecDeque::new());
static WIDE: Mutex<VecDeque<u16>> = Mutex::new(VecDeque::new());

pub(super) fn restore_scan_lookahead(wide: bool, chars: &[u32]) {
    if wide {
        let mut queue = WIDE.lock().unwrap();
        for &ch in chars.iter().rev() {
            queue.push_front(ch as u16);
        }
    } else {
        let mut queue = NARROW.lock().unwrap();
        for &ch in chars.iter().rev() {
            queue.push_front(ch as i32);
        }
    }
}

// Microsoft Learn "_cscanf, _cscanf_l, _cwscanf, _cwscanf_l" specifies
// echo for newly read characters only. The caller holds the console lock.
pub(super) unsafe fn scan_key(wide: bool) -> Option<u32> {
    if wide {
        let queued = WIDE.lock().unwrap().pop_front();
        let c = queued.unwrap_or_else(|| _getwche_nolock());
        (c != WEOF).then_some(c as u32)
    } else {
        let queued = NARROW.lock().unwrap().pop_front();
        let c = queued.unwrap_or_else(|| _getche_nolock());
        (c != EOF).then_some(c as u32)
    }
}

pub unsafe extern "win64" fn _ungetch_nolock(c: i32) -> i32 {
    let mut queue = NARROW.lock().unwrap();
    if c == EOF || !queue.is_empty() {
        EOF
    } else {
        queue.push_back(c);
        c
    }
}

pub unsafe extern "win64" fn _ungetch(c: i32) -> i32 {
    let _lock = ConsoleLock::acquire();
    _ungetch_nolock(c)
}

pub unsafe extern "win64" fn _ungetwch_nolock(c: u16) -> u16 {
    let mut queue = WIDE.lock().unwrap();
    if c == WEOF || !queue.is_empty() {
        WEOF
    } else {
        queue.push_back(c);
        c
    }
}

pub unsafe extern "win64" fn _ungetwch(c: u16) -> u16 {
    let _lock = ConsoleLock::acquire();
    _ungetwch_nolock(c)
}

fn output_handle() -> Option<(HANDLE, file::FileKind)> {
    let out = file::std_handle(1);
    // GENERIC_WRITE, GENERIC_ALL, FILE_WRITE_DATA or FILE_APPEND_DATA.
    match file::get_file(out) {
        Some(f) if f.access & 0x5000_0006 != 0 => Some((out, f.kind)),
        _ => {
            errno::set(errno::EBADF);
            None
        }
    }
}

unsafe fn write_bytes(out: HANDLE, bytes: &[u8]) -> bool {
    let Ok(len) = u32::try_from(bytes.len()) else {
        errno::set(errno::ERANGE);
        return false;
    };
    let mut written = 0;
    // WriteFile retains the console encoding path and also accepts redirected
    // standard handles, for which WriteConsoleA must fail.
    file::WriteFile(
        out,
        bytes.as_ptr().cast(),
        len,
        &mut written,
        ptr::null_mut(),
    ) != 0
        && written == len
}

unsafe fn write_bytes_nolock(bytes: &[u8]) -> bool {
    output_handle().is_some_and(|(out, _)| write_bytes(out, bytes))
}

unsafe fn write_wide_nolock(units: &[u16]) -> bool {
    let Some((out, kind)) = output_handle() else {
        return false;
    };
    if kind != file::FileKind::Console {
        return write_bytes(out, String::from_utf16_lossy(units).as_bytes());
    }
    // Wide console writes bypass the output code page. WriteConsoleW also
    // validates the screen binding, so a detached console cannot fall through
    // to the host fd. The returned count is in UTF-16 units.
    let Ok(len) = u32::try_from(units.len()) else {
        errno::set(errno::ERANGE);
        return false;
    };
    let mut written = 0;
    file::WriteConsoleW(out, units.as_ptr(), len, &mut written, ptr::null_mut()) != 0
        && written == len
}

pub(crate) unsafe fn write_console_bytes(bytes: &[u8]) -> bool {
    let _lock = ConsoleLock::acquire();
    write_bytes_nolock(bytes)
}

pub(crate) unsafe fn write_console_wide(units: &[u16]) -> bool {
    let _lock = ConsoleLock::acquire();
    write_wide_nolock(units)
}

pub unsafe extern "win64" fn _putch_nolock(c: i32) -> i32 {
    if write_bytes_nolock(&[c as u8]) {
        c
    } else {
        EOF
    }
}

pub unsafe extern "win64" fn _putch(c: i32) -> i32 {
    let _lock = ConsoleLock::acquire();
    _putch_nolock(c)
}

pub unsafe extern "win64" fn _putwch_nolock(c: u16) -> u16 {
    if write_wide_nolock(&[c]) {
        c
    } else {
        WEOF
    }
}

pub unsafe extern "win64" fn _putwch(c: u16) -> u16 {
    let _lock = ConsoleLock::acquire();
    _putwch_nolock(c)
}

fn invalid(what: &str) -> i32 {
    // The invalid parameter handler may reenter the CRT.
    runtime::invalid_parameter(what);
    errno::set(errno::EINVAL);
    errno::EINVAL
}

pub(super) unsafe fn cputs(s: *const u8) -> i32 {
    if s.is_null() {
        invalid("_cputs: null string");
        return EOF;
    }
    if write_console_bytes(cstr_slice(s)) {
        0
    } else {
        EOF
    }
}

pub unsafe extern "win64" fn _cputws(s: *const u16) -> i32 {
    if s.is_null() {
        invalid("_cputws: null string");
        return EOF;
    }
    if write_console_wide(&wide_vec_unaligned(s)) {
        0
    } else {
        EOF
    }
}

enum Mode {
    Poll,
    Character,
    Line,
}

enum Key {
    Text(u16),
    Scan(u8, u8),
}

// Transport lookahead is separate from caller pushback. Never deliver the tail
// of a multibyte sequence, escape key or CRLF to a replacement input handle.
#[derive(Default)]
struct Pending {
    bytes: VecDeque<u8>,
    skip_lf: bool,
    low_surrogate: Option<u16>,
    echoed_pair: bool,
}

static PENDING: Mutex<Option<(Weak<file::FileObj>, Pending)>> = Mutex::new(None);

struct Input {
    source: Arc<file::FileObj>,
    fd: i32,
    saved: Option<libc::termios>,
    pending: Pending,
}

fn console_error(code: u32) -> i32 {
    super::process::dosmaperr(code);
    if code == err::ERROR_NO_UNICODE_TRANSLATION {
        errno::EILSEQ
    } else {
        errno::get()
    }
}

// Wine's enh_map takes modifier priority in Alt, Ctrl, Shift order. Shift
// alone uses the normal code. Both left and right modifier keys count.
fn enhanced_scan(scan: u16, flags: u16) -> Option<(u8, u8)> {
    let (alt, ctrl) = match scan {
        0x47 => (0x97, 0x77),
        0x48 => (0x98, 0x8d),
        0x49 => (0x99, 0x86),
        0x4b => (0x9b, 0x73),
        0x4d => (0x9d, 0x74),
        0x4f => (0x9f, 0x75),
        0x50 => (0xa0, 0x91),
        0x51 => (0xa1, 0x76),
        0x52 => (0xa2, 0x92),
        0x53 => (0xa3, 0x93),
        0x3b..=0x44 if flags & 0x1f == 0 => return Some((0, scan as u8)), // F1-F10
        _ => return None,
    };
    if flags & 3 != 0 {
        Some((0, alt))
    } else if flags & 12 != 0 {
        Some((0xe0, ctrl))
    } else {
        Some((0xe0, scan as u8))
    }
}

// Called only for key-down INPUT_RECORDs. The queue lock is held during
// filtering, so do all code-page conversion after taking the record.
fn console_key(record: &[u16; 10]) -> Option<Key> {
    if record[7] != 0 {
        Some(Key::Text(record[7]))
    } else {
        let (prefix, code) = enhanced_scan(record[6], record[8])?;
        Some(Key::Scan(prefix, code))
    }
}

// Microsoft Learn "Console Virtual Terminal Sequences" (input), xterm
// function-key modifier parameters, keyboard scan set 1 and Wine's enh_map.
// Keep unrecognized escape sequences intact.
fn scan_code(sequence: &[u8]) -> Option<(u8, u8)> {
    let (key, modifier) = match sequence {
        b"OP" => return Some((0, 0x3b)),
        b"OQ" => return Some((0, 0x3c)),
        b"OR" => return Some((0, 0x3d)),
        b"OS" => return Some((0, 0x3e)),
        b"[15~" => return Some((0, 0x3f)),
        b"[17~" => return Some((0, 0x40)),
        b"[18~" => return Some((0, 0x41)),
        b"[19~" => return Some((0, 0x42)),
        b"[20~" => return Some((0, 0x43)),
        b"[21~" => return Some((0, 0x44)),
        [b'[' | b'O', key] if key.is_ascii_uppercase() => (*key, b'1'),
        [b'[', key, b'~'] if key.is_ascii_digit() => (*key, b'1'),
        [b'[', b'1', b';', m, key] if key.is_ascii_uppercase() => (*key, *m),
        [b'[', key, b';', m, b'~'] if key.is_ascii_digit() => (*key, *m),
        _ => return None,
    };
    let scan = match key {
        b'H' => 0x47,
        b'A' => 0x48,
        b'5' => 0x49,
        b'D' => 0x4b,
        b'C' => 0x4d,
        b'F' => 0x4f,
        b'B' => 0x50,
        b'6' => 0x51,
        b'2' => 0x52,
        b'3' => 0x53,
        _ => return None,
    };
    let flags = match modifier {
        b'1' | b'2' => 0,
        b'3' | b'4' | b'7' | b'8' => 1,
        b'5' | b'6' => 4,
        _ => return None,
    };
    enhanced_scan(scan, flags)
}

unsafe fn set_termios(fd: i32, settings: &libc::termios) -> Result<(), i32> {
    while libc::tcsetattr(fd, libc::TCSANOW, settings) != 0 {
        let e = crate::types::last_errno();
        if e != libc::EINTR {
            return Err(errno::from_host(e));
        }
    }
    Ok(())
}

impl Input {
    unsafe fn open(mode: Mode) -> Result<Self, i32> {
        // Keep the FileObj alive for the entire read, including terminal
        // restoration. Do not fall back to host stdin on a bad guest handle.
        let handle = file::std_handle(0);
        let source = file::get_file(handle).ok_or(errno::EBADF)?;
        let fd = file::console_input_fd();
        // GENERIC_READ, GENERIC_ALL or FILE_READ_DATA.
        if source.access & 0x9000_0001 == 0
            || source.fd() != fd
            || fd < 0
            || (source.kind == file::FileKind::Console
                && console::VerifyConsoleIoHandle(handle) == 0)
        {
            return Err(errno::EBADF);
        }
        let saved = if libc::isatty(fd) != 0 {
            let mut saved = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut saved) != 0 {
                return Err(errno::set_from_host());
            }
            let mut settings = saved;
            match mode {
                Mode::Character | Mode::Poll => {
                    settings.c_lflag &= !libc::ICANON;
                    settings.c_cc[libc::VMIN] = 1;
                    settings.c_cc[libc::VTIME] = 0;
                    if matches!(mode, Mode::Character) {
                        settings.c_iflag &=
                            !(libc::ICRNL | libc::INLCR | libc::IGNCR | libc::IXON | libc::ISTRIP);
                        settings.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::IEXTEN);
                    }
                }
                Mode::Line => {
                    settings.c_iflag =
                        (settings.c_iflag & !(libc::IGNCR | libc::INLCR)) | libc::ICRNL;
                    settings.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG;
                }
            }
            set_termios(fd, &settings)?;
            Some(saved)
        } else {
            None
        };
        let pending = PENDING
            .lock()
            .unwrap()
            .take()
            .filter(|(owner, _)| owner.as_ptr() == Arc::as_ptr(&source))
            .map(|(_, pending)| pending)
            .unwrap_or_default();
        Ok(Self {
            source,
            fd,
            saved,
            pending,
        })
    }

    fn is_console(&self) -> bool {
        self.source.kind == file::FileKind::Console
    }

    fn queued_key(&self) -> Result<Option<Key>, i32> {
        let record = console::conio_key(&self.source, false, true, |r| console_key(r).is_some())
            .map_err(console_error)?;
        Ok(record.as_ref().and_then(console_key))
    }

    unsafe fn available(&self) -> bool {
        if !self.pending.bytes.is_empty() {
            return true;
        }
        if self.is_console() {
            return matches!(
                console::conio_key(&self.source, true, false, |r| console_key(r).is_some()),
                Ok(Some(_))
            );
        }
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let n = libc::poll(&mut pfd, 1, 0);
            if n < 0 && crate::types::last_errno() == libc::EINTR {
                continue;
            }
            if n <= 0 || pfd.revents & libc::POLLIN == 0 {
                return false;
            }
            // Darwin marks a closed pipe readable even at EOF. A pipe with
            // its writer closed can also still have real, unread bytes.
            let mut bytes = 0i32;
            if self.saved.is_none() && libc::ioctl(self.fd, libc::FIONREAD, &mut bytes) == 0 {
                return bytes > 0;
            }
            return pfd.revents & libc::POLLHUP == 0;
        }
    }

    unsafe fn raw_byte(&mut self) -> Result<Option<u8>, i32> {
        if let Some(b) = self.pending.bytes.pop_front() {
            return Ok(Some(b));
        }
        if self.is_console() {
            let unit = match self.queued_key()? {
                None => return Ok(None),
                Some(Key::Scan(prefix, code)) => {
                    NARROW.lock().unwrap().push_front(code.into());
                    return Ok(Some(prefix));
                }
                Some(Key::Text(unit)) => unit,
            };
            // Complete a buffered UTF-16 pair without waiting for another
            // event. Preserve the encoded tail if the code page later changes.
            let mut units = [unit, 0];
            let mut len = 1;
            if (0xd800..=0xdbff).contains(&unit) {
                if let Some(low) = console::conio_take_low(&self.source).map_err(console_error)? {
                    units[1] = low;
                    len = 2;
                }
            }
            let (bytes, _) =
                crate::kernel32::string::wide_to_mb(file::GetConsoleCP(), 0, &units[..len], None)
                    .map_err(console_error)?;
            let (&first, tail) = bytes.split_first().ok_or(errno::EILSEQ)?;
            self.pending.bytes.extend(tail);
            return Ok(Some(first));
        }
        let mut byte = 0u8;
        loop {
            match libc::read(self.fd, (&mut byte as *mut u8).cast(), 1) {
                1 => return Ok(Some(byte)),
                0 => return Ok(None),
                _ => {
                    let e = crate::types::last_errno();
                    if e != libc::EINTR {
                        return Err(errno::from_host(e));
                    }
                }
            }
        }
    }

    unsafe fn byte(&mut self) -> Result<Option<u8>, i32> {
        let b = self.raw_byte()?;
        if std::mem::take(&mut self.pending.skip_lf) && b == Some(b'\n') {
            return self.raw_byte();
        }
        Ok(b)
    }

    unsafe fn finish_cr(&mut self) {
        // A CR and its LF may arrive in separate writes. Suppress only that
        // one LF without blocking on a bare CR or losing a following key.
        if self.pending.skip_lf && self.available() {
            if let Ok(Some(b)) = self.raw_byte() {
                self.pending.skip_lf = false;
                if b != b'\n' {
                    self.pending.bytes.push_front(b);
                }
            }
        }
    }

    unsafe fn ready(&mut self) -> bool {
        self.finish_cr();
        self.available()
    }

    unsafe fn escape_key(&mut self) -> Option<(u8, u8)> {
        // Translate only complete terminal events already available after
        // ESC. A lone Escape must return immediately. Pipes are byte streams.
        if self.saved.is_none() {
            return None;
        }
        if self.is_console() {
            // Match and consume under one queue lock. Unknown prefixes must
            // remain available to ReadConsole and to the CRT line editor.
            return console::conio_escape(&self.source, scan_code)
                .ok()
                .flatten();
        }
        let mut seq = [0; 5];
        let mut len = 0;
        while len < seq.len() && self.ready() {
            let Ok(Some(b)) = self.byte() else { break };
            seq[len] = b;
            len += 1;
            if len == 1 && !matches!(b, b'[' | b'O') {
                break;
            }
            if len >= 2 && (0x40..=0x7e).contains(&b) {
                if let Some(pair) = scan_code(&seq[..len]) {
                    return Some(pair);
                }
                break;
            }
        }
        for &b in seq[..len].iter().rev() {
            self.pending.bytes.push_front(b);
        }
        None
    }

    unsafe fn narrow_key(&mut self) -> Result<Option<u8>, i32> {
        let c = self.byte()?;
        if c == Some(0x1b) {
            if let Some((prefix, key)) = self.escape_key() {
                NARROW.lock().unwrap().push_front(key as i32);
                return Ok(Some(prefix));
            }
        }
        Ok(c)
    }

    unsafe fn wide(&mut self) -> Result<Option<u16>, i32> {
        if let Some(low) = self.pending.low_surrogate.take() {
            self.pending.echoed_pair = false;
            return Ok(Some(low));
        }
        if self.is_console() {
            return Ok(match self.queued_key()? {
                None => None,
                Some(Key::Text(unit)) => Some(unit),
                Some(Key::Scan(prefix, code)) => {
                    WIDE.lock().unwrap().push_front(code.into());
                    Some(prefix.into())
                }
            });
        }
        let Some(first) = self.byte()? else {
            return Ok(None);
        };
        let n = match first {
            0..=0x7f => return Ok(Some(first as u16)),
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return Err(errno::EILSEQ),
        };
        let mut bytes = [first; 4];
        for slot in &mut bytes[1..n] {
            let b = self.byte()?.ok_or(errno::EILSEQ)?;
            if b & 0xc0 != 0x80 {
                self.pending.bytes.push_front(b);
                return Err(errno::EILSEQ);
            }
            *slot = b;
        }
        let text = std::str::from_utf8(&bytes[..n]).map_err(|_| errno::EILSEQ)?;
        let mut units = text.encode_utf16();
        let high = units.next();
        self.pending.low_surrogate = units.next();
        Ok(high)
    }

    unsafe fn wide_key(&mut self, echo: bool) -> Result<Option<u16>, i32> {
        let echoed = self.pending.echoed_pair;
        let Some(mut c) = self.wide()? else {
            return Ok(None);
        };
        if c == 0x1b {
            if let Some((prefix, key)) = self.escape_key() {
                WIDE.lock().unwrap().push_front(key as u16);
                c = prefix.into();
            }
        }
        if echo && !echoed && c != WEOF {
            // Write both halves of a supplementary character together. The
            // second call still returns the low surrogate, without re-echo.
            if self.is_console() && (0xd800..=0xdbff).contains(&c) {
                self.pending.low_surrogate =
                    console::conio_take_low(&self.source).map_err(console_error)?;
            }
            if let Some(low) = self.pending.low_surrogate {
                if !write_wide_nolock(&[c, low]) {
                    return Err(errno::EIO);
                }
                self.pending.echoed_pair = true;
            } else if _putwch_nolock(c) == WEOF {
                return Err(errno::EIO);
            }
        }
        Ok(Some(c))
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            if let Err(e) = unsafe { set_termios(self.fd, saved) } {
                log::warn!("conio: failed to restore terminal settings (errno {e})");
            }
        }
        if self.pending.skip_lf
            || self.pending.low_surrogate.is_some()
            || !self.pending.bytes.is_empty()
        {
            *PENDING.lock().unwrap() = Some((
                Arc::downgrade(&self.source),
                std::mem::take(&mut self.pending),
            ));
        }
    }
}

pub(super) unsafe fn kbhit() -> i32 {
    let _lock = ConsoleLock::acquire();
    if !NARROW.lock().unwrap().is_empty() {
        return 1;
    }
    Input::open(Mode::Poll).is_ok_and(|mut input| input.ready()) as i32
}

pub unsafe extern "win64" fn _getch_nolock() -> i32 {
    let queued = NARROW.lock().unwrap().pop_front();
    if let Some(c) = queued {
        return c;
    }
    match Input::open(Mode::Character).and_then(|mut input| input.narrow_key()) {
        Ok(Some(b)) => b as i32,
        Ok(None) => EOF,
        Err(e) => {
            errno::set(e);
            EOF
        }
    }
}

pub(super) unsafe fn getch() -> i32 {
    let _lock = ConsoleLock::acquire();
    _getch_nolock()
}

unsafe fn read_wide_key(echo: bool) -> u16 {
    let queued = WIDE.lock().unwrap().pop_front();
    if let Some(c) = queued {
        return if echo { _putwch_nolock(c) } else { c };
    }
    match Input::open(Mode::Character).and_then(|mut input| input.wide_key(echo)) {
        Ok(Some(w)) => w,
        Ok(None) => WEOF,
        Err(e) => {
            errno::set(e);
            WEOF
        }
    }
}

pub unsafe extern "win64" fn _getwch_nolock() -> u16 {
    read_wide_key(false)
}

pub unsafe extern "win64" fn _getwch() -> u16 {
    let _lock = ConsoleLock::acquire();
    _getwch_nolock()
}

pub unsafe extern "win64" fn _getche_nolock() -> i32 {
    let c = _getch_nolock();
    if c == EOF {
        EOF
    } else {
        _putch_nolock(c)
    }
}

pub unsafe extern "win64" fn _getche() -> i32 {
    let _lock = ConsoleLock::acquire();
    _getche_nolock()
}

pub unsafe extern "win64" fn _getwche_nolock() -> u16 {
    // Use the wide input path for UTF-16, including _ungetwch pushback.
    read_wide_key(true)
}

pub unsafe extern "win64" fn _getwche() -> u16 {
    let _lock = ConsoleLock::acquire();
    _getwche_nolock()
}

unsafe fn read_line<T: Copy + From<u8> + PartialEq>(
    buffer: *mut T,
    limit: usize,
    next: unsafe fn(&mut Input) -> Result<Option<T>, i32>,
) -> Result<usize, i32> {
    if limit == 0 {
        return Ok(0);
    }
    let _lock = ConsoleLock::acquire();
    let mut input = Input::open(Mode::Line)?;
    if input.is_console() {
        // ReadConsole's line editor and pending input belong to the console,
        // shared with Win32 callers. Only this read forces cooked echo mode.
        let capacity = u32::try_from(limit).map_err(|_| errno::ERANGE)?;
        let wide = std::mem::size_of::<T>() == 2;
        let mut len = console::conio_line(&input.source, buffer.cast(), capacity, wide)
            .map_err(console_error)? as usize;
        if len == 0 || len > limit {
            return Err(errno::EIO);
        }
        // The queue drops a split LF atomically when the last unit was CR.
        for end in [b'\n', b'\r'] {
            if len > 0 && buffer.add(len - 1).read_unaligned() == end.into() {
                len -= 1;
            }
        }
        buffer.add(len).write_unaligned(0.into());
        return Ok(len);
    }
    let mut len = 0;
    while len < limit {
        let Some(c) = next(&mut input)? else {
            // An EOF after some data still yields a final unterminated line.
            if len == 0 {
                return Err(errno::EIO);
            }
            break;
        };
        if c == T::from(b'\r') {
            input.pending.skip_lf = true;
            input.finish_cr();
            break;
        }
        if c == T::from(b'\n') {
            break;
        }
        buffer.add(len).write_unaligned(c);
        len += 1;
    }
    buffer.add(len).write_unaligned(0.into());
    Ok(len)
}

// Check the byte span before touching either output. Legacy CRT callers
// share the check but select their own invalid-parameter handler.
pub(crate) fn valid_console_buffer<T>(buffer: *mut T, size: usize) -> bool {
    !buffer.is_null()
        && size != 0
        && size
            .checked_mul(std::mem::size_of::<T>())
            .is_some_and(|bytes| {
                bytes <= isize::MAX as usize && (buffer as usize).checked_add(bytes).is_some()
            })
}

unsafe fn gets_s<T: Copy + From<u8> + PartialEq>(
    buffer: *mut T,
    size: usize,
    read: *mut usize,
    next: unsafe fn(&mut Input) -> Result<Option<T>, i32>,
) -> i32 {
    if !valid_console_buffer(buffer, size) {
        return invalid("console read: invalid output buffer or size");
    }
    buffer.write_unaligned(0.into());
    if read.is_null() {
        return invalid("console read: null count");
    }
    read.write_unaligned(0);
    match read_line(buffer, size - 1, next) {
        Ok(len) => {
            read.write_unaligned(len);
            0
        }
        Err(e) => {
            buffer.write_unaligned(0.into());
            errno::set(e);
            e
        }
    }
}

pub unsafe extern "win64" fn _cgets_s(buffer: *mut u8, size: usize, read: *mut usize) -> i32 {
    gets_s(buffer, size, read, Input::byte)
}

pub unsafe extern "win64" fn _cgetws_s(buffer: *mut u16, size: usize, read: *mut usize) -> i32 {
    gets_s(buffer, size, read, Input::wide)
}

// Legacy layout is [maximum payload, actual payload, text..., NUL]. The
// header excludes the extra terminator, unlike the secure APIs' size.
pub unsafe extern "win64" fn _cgets(buffer: *mut u8) -> *mut u8 {
    if buffer.is_null() {
        invalid("_cgets: null buffer");
        return ptr::null_mut();
    }
    let limit = buffer.read_unaligned() as usize;
    let text = buffer.add(2);
    let mut count = 0;
    let error = _cgets_s(text, limit + 1, &mut count);
    buffer.add(1).write_unaligned(count as u8);
    if error == 0 {
        text
    } else {
        ptr::null_mut()
    }
}

pub unsafe extern "win64" fn _cgetws(buffer: *mut u16) -> *mut u16 {
    if buffer.is_null() {
        invalid("_cgetws: null buffer");
        return ptr::null_mut();
    }
    let limit = buffer.read_unaligned() as usize;
    let text = buffer.add(2);
    let mut count = 0;
    let error = _cgetws_s(text, limit + 1, &mut count);
    buffer.add(1).write_unaligned(count as u16);
    if error == 0 {
        text
    } else {
        ptr::null_mut()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kernel32::threads::CloseHandle;
    use crate::types::HANDLE;
    use runtime::{_cputs, _getch, _kbhit};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;

    const STDIN: u32 = -10i32 as u32;
    const STDOUT: u32 = -11i32 as u32;

    // As with the other std-handle tests, run serially. Install private
    // handles and restore the original pair even if a check fails.
    struct Redirect {
        old: [HANDLE; 2],
        owned: [HANDLE; 2],
    }

    impl Redirect {
        fn install(input: HANDLE, output: HANDLE) -> Self {
            let guard = Self {
                old: [file::std_handle(0), file::std_handle(1)],
                owned: [input, output],
            };
            unsafe {
                assert_ne!(file::SetStdHandle(STDIN, input), 0);
                assert_ne!(file::SetStdHandle(STDOUT, output), 0);
            }
            guard
        }
    }

    impl Drop for Redirect {
        fn drop(&mut self) {
            unsafe {
                file::SetStdHandle(STDIN, self.old[0]);
                file::SetStdHandle(STDOUT, self.old[1]);
                CloseHandle(self.owned[0]);
                CloseHandle(self.owned[1]);
            }
            NARROW.lock().unwrap().clear();
            WIDE.lock().unwrap().clear();
            PENDING.lock().unwrap().take();
        }
    }

    pub(crate) fn with_console(input: &[u8], run: impl FnOnce()) -> Vec<u8> {
        let (rx, mut tx) = std::io::pipe().unwrap();
        tx.write_all(input).unwrap();
        drop(tx);
        let (mut captured, output) = std::io::pipe().unwrap();
        let h_in = file::wrap_owned_fd(
            rx.into(),
            file::FileKind::Pipe,
            "conio-in".into(),
            0x8000_0000,
        );
        let h_out = file::wrap_owned_fd(
            output.into(),
            file::FileKind::Pipe,
            "conio-out".into(),
            0x4000_0000,
        );
        let _restore = Redirect::install(h_in, h_out);
        run();
        let mut len = 0i32;
        unsafe {
            assert_eq!(
                libc::ioctl(captured.as_raw_fd(), libc::FIONREAD, &mut len),
                0
            );
        }
        let mut bytes = vec![0; len as usize];
        captured.read_exact(&mut bytes).unwrap();
        bytes
    }

    fn with_virtual_console(run: impl FnOnce(HANDLE, HANDLE)) {
        use console::tests::{private_console, Session};
        let _session = Session::new();
        let input = private_console(true, 0xc000_0000);
        let output = private_console(false, 0xc000_0000);
        let _restore = Redirect::install(input, output);
        run(input, output);
    }

    fn key(unit: u16) -> [u16; 10] {
        [1, 0, 1, 0, 1, 0, 0, unit, 0, 0]
    }

    fn inject(input: HANDLE, events: &[[u16; 10]]) {
        let mut count = 0;
        let n = events.len() as u32;
        unsafe {
            assert_ne!(
                console::WriteConsoleInputW(input, events.as_ptr().cast(), n, &mut count),
                0
            );
        }
        assert_eq!(count, n);
    }

    #[test]
    fn console_peek_skips_nonkeys_and_reads_one_repeat_per_call() {
        with_virtual_console(|input, _| unsafe {
            assert_ne!(file::SetConsoleMode(input, 0), 0);
            assert_ne!(file::SetConsoleCP(1252), 0);
            let mut up = key(65);
            up[2] = 0;
            let mut mouse = key(66);
            mouse[0] = 2;
            inject(input, &[up, mouse, key(0)]);
            assert_eq!(_kbhit(), 0);
            let mut euro = key(0x20ac);
            euro[4] = 2;
            inject(input, &[euro]);
            assert_eq!((_kbhit(), _kbhit()), (1, 1));
            let mut n = 0;
            assert_ne!(file::GetNumberOfConsoleInputEvents(input, &mut n), 0);
            assert_eq!(n, 4);
            assert_eq!(_getch(), 0x80);
            assert_ne!(file::GetNumberOfConsoleInputEvents(input, &mut n), 0);
            assert_eq!(n, 1);
            assert_eq!(_getwch_nolock(), 0x20ac);
            assert_eq!(_kbhit(), 0);
            assert_ne!(file::GetConsoleMode(input, &mut n), 0);
            assert_eq!(n, 0);
        });
    }

    #[test]
    fn console_rejects_wrong_direction_handles_without_consuming_input() {
        with_virtual_console(|input, output| unsafe {
            inject(input, &[key(65), key(13)]);
            assert_ne!(file::SetStdHandle(STDIN, output), 0);
            assert_ne!(file::SetStdHandle(STDOUT, input), 0);
            assert_eq!(_kbhit(), 0);
            assert_eq!(_getch(), EOF);
            assert_eq!(errno::get(), errno::EBADF);
            assert_eq!(_getwch(), WEOF);
            assert_eq!(_putch(65), EOF);
            assert_eq!(_putwch(65), WEOF);
            let mut b = [0xaa; 4];
            let mut n = 99;
            assert_eq!(_cgets_s(b.as_mut_ptr(), 4, &mut n), errno::EBADF);
            assert_eq!((n, b), (0, [0, 0xaa, 0xaa, 0xaa]));
            assert_ne!(file::SetStdHandle(STDIN, input), 0);
            assert_eq!((_getch(), _getch()), (65, 13));
        });
    }

    #[test]
    fn unknown_pty_escape_keeps_lookahead_for_win32_and_cooked_reads() {
        use console::tests::{private_console, Session};
        use std::os::fd::{FromRawFd, OwnedFd};

        let _session = Session::new();
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master >= 0);
            let _master = OwnedFd::from_raw_fd(master);
            assert_eq!(libc::grantpt(master), 0);
            assert_eq!(libc::unlockpt(master), 0);
            let name = libc::ptsname(master);
            assert!(!name.is_null());
            let slave = libc::open(name, libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
            assert!(slave >= 0);
            let input = file::wrap_owned_fd(
                OwnedFd::from_raw_fd(slave),
                file::FileKind::Console,
                "CONIN$".into(),
                0xc000_0000,
            );
            let _restore = Redirect::install(input, private_console(false, 0xc000_0000));
            assert_ne!(file::SetConsoleMode(input, 0), 0);
            inject(input, &b"\x1b[?X\r\x1bOPZ\r".map(|b| key(b.into())));
            assert_eq!(_getch(), 0x1b);
            let mut wide = [0; 4];
            let mut n = 0;
            assert_ne!(
                file::ReadConsoleW(input, wide.as_mut_ptr(), 4, &mut n, ptr::null_mut()),
                0
            );
            assert_eq!((n, wide), (4, [91, 63, 88, 13]));
            assert_eq!((_getwch(), _getwch()), (0, 0x3b));
            let mut count = 0;
            assert_eq!(_cgetws_s(wide.as_mut_ptr(), 4, &mut count), 0);
            assert_eq!((count, wide[0], wide[1]), (1, 90, 0));
        }
    }

    #[test]
    fn blocking_console_reads_accept_injected_input_without_changing_mode() {
        use console::tests::{private_console, Session};
        use std::time::Duration;

        // An open, empty pipe cannot supply any characters. Only the Win32
        // queue should wake the reader. Close the writer on timeout so a
        // regression to a blocking raw fd read fails without hanging the suite.
        let _session = Session::new();
        let (rx, tx) = std::io::pipe().unwrap();
        let input = file::wrap_owned_fd(
            rx.into(),
            file::FileKind::Console,
            "CONIN$".into(),
            0xc000_0000,
        );
        let output = private_console(false, 0xc000_0000);
        let _restore = Redirect::install(input, output);
        unsafe {
            assert_ne!(file::SetConsoleMode(input, 1), 0);
            assert_eq!(_kbhit(), 0);
        }
        std::thread::scope(|scope| {
            let (done, completion) = std::sync::mpsc::channel();
            let timeout = scope.spawn(move || {
                let result = completion.recv_timeout(Duration::from_secs(3));
                drop(tx);
                result
            });
            let h = input as usize;
            scope.spawn(move || {
                let mut mode = 0;
                for text in [&[key(65)][..], &[key(66), key(13)][..]] {
                    std::thread::sleep(Duration::from_millis(10));
                    assert_ne!(unsafe { file::GetConsoleMode(h as HANDLE, &mut mode) }, 0);
                    assert_eq!(mode, 1);
                    inject(h as HANDLE, text);
                }
            });
            let mut line = [0xaa; 4];
            let mut n = 0;
            let ch = unsafe { _getch() };
            let rc = unsafe { _cgets_s(line.as_mut_ptr(), line.len(), &mut n) };
            let _ = done.send(());
            assert!(timeout.join().unwrap().is_ok());
            assert_eq!(ch, 65);
            assert_eq!((rc, n, line[0], line[1]), (0, 1, 66, 0));
        });
    }

    #[test]
    fn console_scan_pairs_and_encoded_tails_stay_in_order() {
        with_virtual_console(|input, _| unsafe {
            let mut ctrl_left = key(0);
            ctrl_left[6] = 0x4b;
            ctrl_left[8] = 0x108;
            let mut alt_up = key(0);
            alt_up[6] = 0x48;
            alt_up[8] = 0x105;
            let mut f1 = key(0);
            f1[6] = 0x3b;
            inject(input, &[ctrl_left, alt_up, f1]);
            assert_eq!(_getch(), 0xe0);
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getch_nolock(), 0x73);
            assert_eq!((_getwch(), _getwch()), (0, 0x98));
            assert_eq!((_getch(), _getch()), (0, 0x3b));
            assert_ne!(file::SetConsoleCP(65001), 0);
            inject(input, &[key(0xd83d), key(0xde00)]);
            assert_eq!(_getch(), 0xf0);
            assert_ne!(file::SetConsoleCP(1252), 0);
            for b in [0x9f, 0x98, 0x80] {
                assert_eq!(_kbhit(), 1);
                assert_eq!(_getch(), b);
            }
            assert_eq!(_kbhit(), 0);
            inject(input, &[key(0x20ac), key(0xd83d), key(0xde00)]);
            assert_eq!(_getch(), 0x80);
            assert_eq!((_getwch(), _getwch()), (0xd83d, 0xde00));
            assert_ne!(file::SetConsoleCP(932), 0);
            inject(input, &[key(0x65e5)]);
            assert_eq!(_getch(), 0x93);
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getch(), 0xfa);
            assert_eq!(_kbhit(), 0);
        });
    }

    #[test]
    fn console_wide_output_and_echo_bypass_the_output_code_page() {
        with_virtual_console(|input, output| unsafe {
            assert_ne!(file::SetConsoleCP(1252), 0);
            assert_ne!(file::SetConsoleOutputCP(1252), 0);
            assert_eq!(_putch(0x80), 0x80);
            assert_eq!(_putwch(0x03b2), 0x03b2);
            assert_eq!(_cputws([0x65e5, 0].as_ptr()), 0);
            inject(input, &[key(0x20ac), key(0xd83d), key(0xde00)]);
            assert_eq!(_getche(), 0x80);
            assert_eq!((_getwche(), _getwche_nolock()), (0xd83d, 0xde00));
            // 日 spans two screen cells even on CP1252. Character reads
            // omit the trailing half and report the UTF-16 units returned.
            let mut attrs = [0u16; 8];
            let mut n = 0;
            assert_ne!(
                console::ReadConsoleOutputAttribute(output, attrs.as_mut_ptr(), 8, 0, &mut n),
                0
            );
            assert_eq!(n, 8);
            assert_eq!(
                attrs.map(|attr| attr & 0x0300),
                [0, 0, 0x0100, 0x0200, 0, 0, 0, 0]
            );
            let mut cells = [0xaaaa; 8];
            assert_ne!(
                console::ReadConsoleOutputCharacterW(output, cells.as_mut_ptr(), 8, 0, &mut n),
                0
            );
            assert_eq!(n, 7);
            assert_eq!(
                cells,
                [0x20ac, 0x03b2, 0x65e5, 0x20ac, 0xd83d, 0xde00, 32, 0xaaaa]
            );
            let bytes = with_console(&[0x80], || {
                assert_eq!(_getche(), 0x80);
                assert_eq!(_putwch(0x03b2), 0x03b2);
            });
            assert_eq!(bytes, [0x80, 0xce, 0xb2]);
        });
    }

    #[test]
    fn console_dbcs_echo_waits_for_the_trailing_byte() {
        with_virtual_console(|input, output| unsafe {
            assert_ne!(file::SetConsoleCP(932), 0);
            assert_ne!(file::SetConsoleOutputCP(932), 0);
            inject(input, &[key(0x65e5)]);
            assert_eq!(_getche(), 0x93);
            let mut text = [0xaaaa; 2];
            let mut count = 0;
            assert_ne!(
                console::ReadConsoleOutputCharacterW(output, text.as_mut_ptr(), 2, 0, &mut count),
                0
            );
            assert_eq!((count, text), (2, [32, 32]));
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getche_nolock(), 0xfa);
            assert_eq!(_kbhit(), 0);
            text.fill(0xaaaa);
            assert_ne!(
                console::ReadConsoleOutputCharacterW(output, text.as_mut_ptr(), 2, 0, &mut count),
                0
            );
            assert_eq!((count, text), (1, [0x65e5, 0xaaaa]));
        });
    }

    #[test]
    fn cooked_console_line_input_shares_editing_and_discards_a_split_lf() {
        with_virtual_console(|input, _| unsafe {
            assert_ne!(file::SetConsoleMode(input, 0), 0);
            assert_ne!(file::SetConsoleCP(1252), 0);
            inject(input, &[65, 8, 0x20ac, 13, 0x03b2, 13, 13].map(key));
            let mut count = 0;
            let mut bytes = [0xaa; 4];
            assert_eq!(_cgets_s(bytes.as_mut_ptr(), 3, &mut count), 0);
            assert_eq!((count, bytes[0], bytes[1], bytes[3]), (1, 0x80, 0, 0xaa));
            let mut raw = [0xccu8; 10];
            let odd = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_cgetws_s(odd, 4, &mut count), 0);
            assert_eq!(count, 1);
            assert_eq!(odd.read_unaligned(), 0x03b2);
            assert_eq!(odd.add(1).read_unaligned(), 0);
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            assert_eq!(_cgets_s(bytes.as_mut_ptr(), 4, &mut count), 0);
            assert_eq!((count, bytes[0]), (0, 0));
            let mut mode = 42;
            assert_ne!(file::GetConsoleMode(input, &mut mode), 0);
            assert_eq!(mode, 0);

            // A truncated CRT line is still available to Win32 from the
            // same queue. A later raw Win32 read observes the original mode.
            inject(input, &[65, 66, 67, 13, 68].map(key));
            assert_eq!(_cgets_s(bytes.as_mut_ptr(), 3, &mut count), 0);
            assert_eq!(count, 2);
            assert_eq!(&bytes[..3], b"AB\0");
            let mut wide = [0xaaaa; 4];
            let mut n = 0;
            assert_ne!(
                file::ReadConsoleW(input, wide.as_mut_ptr(), 4, &mut n, ptr::null_mut()),
                0
            );
            assert_eq!((n, wide), (3, [67, 13, 10, 0xaaaa]));
            assert_ne!(
                file::ReadConsoleW(input, wide.as_mut_ptr(), 4, &mut n, ptr::null_mut()),
                0
            );
            assert_eq!((n, wide[0]), (1, 68));
        });
    }

    #[test]
    fn legacy_console_line_reads_share_f3_history_across_widths() {
        with_virtual_console(|input, _| unsafe {
            assert_ne!(file::SetConsoleCP(1252), 0);
            let mut f3 = key(0);
            f3[5] = 0x72; // VK_F3
            f3[6] = 0x3d;
            inject(input, &[key(65), key(0x20ac), key(13), f3, key(13)]);
            let mut narrow = [0xaa; 8];
            narrow[0] = 4;
            let p = narrow.as_mut_ptr();
            assert_eq!(_cgets(p), p.add(2));
            assert_eq!(&narrow[..5], &[4, 2, 65, 0x80, 0]);
            let mut wide = [0xaaaa; 8];
            wide[0] = 4;
            let p = wide.as_mut_ptr();
            assert_eq!(_cgetws(p), p.add(2));
            assert_eq!(&wide[..5], &[4, 2, 65, 0x20ac, 0]);
        });
    }

    #[test]
    fn typed_console_exports() {
        macro_rules! check {
            ($ty:ty, $($name:ident),+) => {$({
                let func: $ty = $name;
                let entry = crate::ucrt::EXPORTS.iter().find(|e| e.name == stringify!($name)).unwrap();
                assert_eq!(entry.ptr.0, func as *const (), "{}", entry.name);
            })+};
        }
        check!(
            unsafe extern "win64" fn() -> i32,
            _getch,
            _getch_nolock,
            _getche,
            _getche_nolock,
            _kbhit
        );
        check!(
            unsafe extern "win64" fn() -> u16,
            _getwch,
            _getwch_nolock,
            _getwche,
            _getwche_nolock
        );
        check!(
            unsafe extern "win64" fn(i32) -> i32,
            _putch,
            _putch_nolock,
            _ungetch,
            _ungetch_nolock
        );
        check!(
            unsafe extern "win64" fn(u16) -> u16,
            _putwch,
            _putwch_nolock,
            _ungetwch,
            _ungetwch_nolock
        );
        check!(unsafe extern "win64" fn(*const u8) -> i32, _cputs);
        check!(unsafe extern "win64" fn(*const u16) -> i32, _cputws);
        check!(unsafe extern "win64" fn(*mut u8) -> *mut u8, _cgets);
        check!(unsafe extern "win64" fn(*mut u16) -> *mut u16, _cgetws);
        check!(
            unsafe extern "win64" fn(*mut u8, usize, *mut usize) -> i32,
            _cgets_s
        );
        check!(
            unsafe extern "win64" fn(*mut u16, usize, *mut usize) -> i32,
            _cgetws_s
        );
    }

    #[test]
    fn scan_lookahead_precedes_buffered_key_codes() {
        let bytes = with_console(b"Z", || unsafe {
            let _guard = ConsoleLock::acquire();
            assert_eq!(_ungetch_nolock(0x48), 0x48);
            restore_scan_lookahead(false, &[0x31, 0x2b, 0xe0]);
            restore_scan_lookahead(true, &[0x20ac, 0x41]);
            assert_eq!(_ungetwch_nolock(0x42), WEOF);
            assert_eq!(scan_key(true), Some(0x20ac));
            assert_eq!(scan_key(true), Some(0x41));
            for expected in [0x31, 0x2b, 0xe0, 0x48, 0x5a] {
                assert_eq!(scan_key(false), Some(expected));
            }
            assert_eq!(scan_key(false), None);
        });
        assert_eq!(bytes, b"Z");
    }

    #[test]
    fn independent_pushback_slots_and_console_echo() {
        let bytes = with_console("é😀Az".as_bytes(), || unsafe {
            assert_eq!(_ungetch(EOF), EOF);
            assert_eq!(_ungetwch_nolock(WEOF), WEOF);
            assert_eq!(_ungetch_nolock(0x41), 0x41);
            assert_eq!(_ungetwch(0x03b2), 0x03b2);
            assert_eq!(_ungetch(0x42), EOF);
            assert_eq!(_ungetwch_nolock(0x43), WEOF);
            assert_eq!(_getwche_nolock(), 0x03b2);
            assert_eq!(_getche(), 0x41);
            assert_eq!(_getwch(), 0xe9);
            assert_eq!(_getwche(), 0xd83d);
            assert_eq!(_getwche_nolock(), 0xde00);
            assert_eq!(_getch_nolock(), 0x41);
            assert_eq!(_getche_nolock(), 0x7a);
            assert_eq!(_kbhit(), 0);
            assert_eq!(_getche(), EOF);
            assert_eq!(_getwche(), WEOF);
            assert_eq!(_ungetch(0), 0);
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getch(), 0);
            assert_eq!(_kbhit(), 0);
        });
        assert_eq!(bytes, "βA😀z".as_bytes());
    }

    #[test]
    fn malformed_utf8_keeps_the_following_byte_and_pipes_preserve_escapes() {
        let bytes = with_console(b"\xc3!\x1b[A\xf0\x9f", || unsafe {
            assert_eq!(_getwch(), WEOF);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(_getch(), b'!' as i32);
            assert_eq!(_getwch_nolock(), 0x1b);
            assert_eq!(_getch(), b'[' as i32);
            assert_eq!(_getch(), b'A' as i32);
            errno::set(0);
            assert_eq!(_getwch(), WEOF);
            assert_eq!(errno::get(), errno::EILSEQ);
        });
        assert!(bytes.is_empty());
        assert_eq!(scan_code(b"[A"), Some((0xe0, 0x48)));
        assert_eq!(scan_code(b"[1;5C"), Some((0xe0, 0x74)));
        assert_eq!(scan_code(b"[1;8A"), Some((0, 0x98)));
        assert_eq!(scan_code(b"[3;6~"), Some((0xe0, 0x93)));
        assert_eq!(scan_code(b"[5;2~"), Some((0xe0, 0x49)));
        assert_eq!(scan_code(b"[1;9C"), None);
        assert_eq!(scan_code(b"OP"), Some((0, 0x3b)));
        assert_eq!(scan_code(b"[?"), None);
    }

    #[test]
    fn output_uses_active_handle_and_does_not_append_newlines() {
        let bytes = with_console(b"", || unsafe {
            let mut storage = [0u16; 8];
            let odd = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            for (i, c) in "€😀".encode_utf16().chain([0]).enumerate() {
                odd.add(i).write_unaligned(c);
            }
            assert_eq!(_cputs(b"x\0cut\0".as_ptr()), 0);
            assert_eq!(_putch(0x141), 0x141);
            assert_eq!(_putch_nolock(0), 0);
            assert_eq!(_putwch(0x03b2), 0x03b2);
            assert_eq!(_putwch_nolock(0x00e9), 0x00e9);
            assert_eq!(_cputws(odd), 0);
            assert!(write_console_wide(&[65, 0, 66]));
            assert!(write_console_bytes(b"C\0D"));
            assert_ne!(file::SetStdHandle(STDOUT, file::std_handle(0)), 0);
            assert_eq!(_putch(65), EOF);
            assert_eq!(_putwch(65), WEOF);
            assert_eq!(_cputws(odd), EOF);
            assert_eq!(_cputs(b"fail\0".as_ptr()), EOF);
            assert_ne!(file::SetStdHandle(STDIN, ptr::null_mut()), 0);
            assert_eq!(_getch(), EOF);
            assert_eq!(_getwch(), WEOF);
            assert_eq!(_kbhit(), 0);
        });
        assert_eq!(bytes, "xA\0βé€😀A\0BC\0D".as_bytes());
    }

    #[test]
    fn one_element_buffer_and_bare_cr_preserve_the_next_character() {
        let bytes = with_console(b"a\rZ\nxyz", || unsafe {
            let mut b = [0x55; 5];
            let mut count = 42;
            assert_eq!(_cgets_s(b.as_mut_ptr(), 1, &mut count), 0);
            assert_eq!((count, b), (0, [0, 0x55, 0x55, 0x55, 0x55]));
            assert_eq!(_cgets_s(b.as_mut_ptr(), 4, &mut count), 0);
            assert_eq!(count, 1);
            assert_eq!(&b[..2], b"a\0");
            assert_eq!(_kbhit(), 1);
            assert_eq!(_cgets_s(b.as_mut_ptr(), 4, &mut count), 0);
            assert_eq!(count, 1);
            assert_eq!(&b[..2], b"Z\0");
            assert_eq!(_cgets_s(b.as_mut_ptr(), 5, &mut count), 0);
            assert_eq!(count, 3);
            assert_eq!(&b[..4], b"xyz\0");
            assert_eq!(_cgets_s(b.as_mut_ptr(), 5, &mut count), errno::EIO);
            assert_eq!((count, b[0]), (0, 0));
        });
        assert!(bytes.is_empty());
    }

    #[test]
    fn line_headers_bounds_and_unaligned_wide_counts() {
        let bytes = with_console("abc\r\n12345\n€😀\r\nβ\n\n".as_bytes(), || unsafe {
            let mut b = [0xcc; 9];
            b[1] = 4;
            let buf = b.as_mut_ptr().add(1);
            assert_eq!(_cgets(buf), buf.add(2));
            assert_eq!(b, [0xcc, 4, 3, b'a', b'b', b'c', 0, 0xcc, 0xcc]);
            b[1] = 3;
            assert_eq!(_cgets(buf), buf.add(2));
            assert_eq!(b, [0xcc, 3, 3, b'1', b'2', b'3', 0, 0xcc, 0xcc]);
            let mut count = [0xcccc_cccc_cccc_ccccu64; 2];
            let p = count.as_mut_ptr().cast::<u8>().add(1).cast::<usize>();
            assert_eq!(_cgets_s(buf, 4, p), 0);
            assert_eq!(p.read_unaligned(), 2);
            assert_eq!(&b[1..4], b"45\0");
            let mut w = [0xccccu16; 9];
            let odd = w.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            odd.write_unaligned(5);
            assert_eq!(_cgetws(odd), odd.add(2));
            for (i, expected) in [5, 3, 0x20ac, 0xd83d, 0xde00, 0, 0xcccc]
                .into_iter()
                .enumerate()
            {
                assert_eq!(odd.add(i).read_unaligned(), expected);
            }
            assert_eq!(_cgetws_s(odd, 3, p), 0);
            assert_eq!(p.read_unaligned(), 1);
            assert_eq!(odd.read_unaligned(), 0x03b2);
            assert_eq!(odd.add(1).read_unaligned(), 0);
            assert_eq!(odd.add(2).read_unaligned(), 0x20ac);
            assert_eq!(_cgetws_s(odd, 3, p), 0);
            assert_eq!((p.read_unaligned(), odd.read_unaligned()), (0, 0));
            assert_eq!(count[0] & 255, 0xcc);
            assert_eq!(count[1] >> 8, 0xcccc_cccc_cccc_cc);
            assert_eq!(w[0] & 255, 0xcc);
            b[1] = 4;
            assert!(_cgets(buf).is_null());
            assert_eq!(&b[1..4], &[4, 0, 0]);
        });
        assert!(bytes.is_empty());
    }

    #[test]
    fn invalid_parameters_do_not_overwrite_zero_sized_buffers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn resume(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            CALLS.store(0, Ordering::Relaxed);
            let old =
                runtime::_set_thread_local_invalid_parameter_handler(resume as *const () as usize);
            let mut b = [0x55; 3];
            let mut w = [0x7777; 3];
            let mut n = 17;
            errno::set(0);
            let errors = [
                _cgets_s(ptr::null_mut(), 3, &mut n),
                _cgetws_s(w.as_mut_ptr(), 0, &mut n),
                _cgetws_s(w.as_mut_ptr(), usize::MAX, &mut n),
                _cgets_s(b.as_mut_ptr(), 3, ptr::null_mut()),
            ];
            let null_get = (_cgets(ptr::null_mut()), _cgetws(ptr::null_mut()));
            let null_put = (_cputs(ptr::null()), _cputws(ptr::null()));
            runtime::_set_thread_local_invalid_parameter_handler(old);
            assert_eq!(CALLS.load(Ordering::Relaxed), 8);
            assert_eq!(errors, [errno::EINVAL; 4]);
            assert_eq!(w, [0x7777; 3]);
            assert_eq!(b, [0, 0x55, 0x55]);
            assert!(null_get.0.is_null() && null_get.1.is_null());
            assert_eq!(null_put, (EOF, EOF));
            assert_eq!(errno::get(), errno::EINVAL);
        }
    }
}
