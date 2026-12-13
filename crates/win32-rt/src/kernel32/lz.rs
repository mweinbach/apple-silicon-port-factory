//! Legacy LZ32 exports forwarded to kernel32. SZDD type A uses a 4 KiB sliding
//! dictionary and groups of eight commands, least significant bit first.
//!
//! Adapted from Wine 12.0-rc2 dlls/kernel32/lzexpand.c and include/lzexpand.h.
//! Copyright 1996 Marcus Meissner.
//! Tests and COMPRESS.EXE vector from Wine 12.0-rc2 dlls/lz32/tests/lzexpand_main.c.
//! Copyright 2004 Evan Parry, Daniel Kegel.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! See LICENSE-LGPL-2.1.

use super::{file, memory};
use crate::strings::{cstr_slice, from_wide, write_wide_z};
use crate::teb;
use crate::thread::defer_lock;
use crate::types::{FILETIME, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR};
use std::os::unix::fs::MetadataExt;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

const LZERROR_BADINHANDLE: i32 = -1;
const LZERROR_BADOUTHANDLE: i32 = -2;
const LZERROR_READ: i32 = -3;
const LZERROR_WRITE: i32 = -4;
const LZERROR_GLOBALLOC: i32 = -5;
const LZERROR_BADVALUE: i32 = -7;
const LZERROR_UNKNOWNALG: i32 = -8;

const MAGIC: &[u8; 8] = b"SZDD\x88\xf0\x27\x33";
const HEADER_LEN: usize = 14;
const OF_EXIST: u16 = 0x4000;
const OF_REOPEN: u16 = 0x8000;
const OF_SHARE_MASK: u16 = 0x70;
const MAX_STREAMS: usize = 16;

fn handle(h: i32) -> HANDLE {
    h as isize as HANDLE
}

// The LZ APIs report their own negative error codes. OpenFile's OFSTRUCT and
// last error on a failed LZOpenFile are observable separately.
fn preserve_error<T>(f: impl FnOnce() -> T) -> T {
    let saved = teb::last_error();
    let result = f();
    teb::set_last_error(saved);
    result
}

struct Header {
    last: u8,
    length: u32,
}

// The length field begins at byte 10, not at a DWORD-aligned offset.
unsafe fn read_header(h: i32) -> Result<Option<Header>, i32> {
    if h <= 0 || file::_llseek(h, 0, 0) != 0 {
        return Err(LZERROR_BADINHANDLE);
    }
    let mut bytes = [0u8; HEADER_LEN];
    let n = file::_lread(h, bytes.as_mut_ptr().cast(), HEADER_LEN as u32);
    if n == u32::MAX {
        return Err(LZERROR_BADINHANDLE);
    }
    if n != HEADER_LEN as u32 || &bytes[..8] != MAGIC {
        return Ok(None);
    }
    if bytes[8] != b'A' {
        return Err(LZERROR_UNKNOWNALG);
    }
    Ok(Some(Header {
        last: bytes[9],
        length: u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]),
    }))
}

// Keep only a bounded window and read-ahead buffer, regardless of the size
// claimed by the file. A seek changes wanted without decoding until a read.
struct Decoder {
    raw: i32,
    length: u32,
    wanted: u32,
    decoded: u32,
    restart: bool,
    window: [u8; 4096],
    flags: u8,
    bits: u8,
    run: usize,
    left: u8,
    input: [u8; 2048],
    next: usize,
    end: usize,
}

impl Decoder {
    fn new(raw: i32, length: u32) -> Self {
        Self {
            raw,
            length,
            wanted: 0,
            decoded: 0,
            restart: false,
            window: [b' '; 4096],
            flags: 0,
            bits: 0,
            run: 0,
            left: 0,
            input: [0; 2048],
            next: 0,
            end: 0,
        }
    }

    fn input_byte(&mut self) -> Result<Option<u8>, i32> {
        if self.next == self.end {
            let n = unsafe {
                file::_lread(
                    self.raw,
                    self.input.as_mut_ptr().cast(),
                    self.input.len() as u32,
                )
            };
            match n {
                u32::MAX => return Err(LZERROR_READ),
                0 => return Ok(None),
                _ => {
                    self.next = 0;
                    self.end = n as usize;
                }
            }
        }
        let b = self.input[self.next];
        self.next += 1;
        Ok(Some(b))
    }

    fn byte(&mut self) -> Result<Option<u8>, i32> {
        if self.left == 0 {
            if self.bits == 0 {
                self.flags = self.input_byte()?.ok_or(LZERROR_READ)?;
                self.bits = 8;
            }
            let Some(first) = self.input_byte()? else {
                // An incomplete final group can have unused zero flag bits.
                // Never treat a missing literal or half a match as padding.
                return if self.bits < 8 && self.flags == 0 {
                    Ok(None)
                } else {
                    Err(LZERROR_READ)
                };
            };
            let literal = self.flags & 1 != 0;
            self.bits -= 1;
            self.flags >>= 1;
            if literal {
                return Ok(Some(self.emit(first)));
            }
            let second = self.input_byte()?.ok_or(LZERROR_READ)?;
            self.run = first as usize | (((second & 0xf0) as usize) << 4);
            self.left = (second & 0xf) + 3;
        }
        // Back-references can overlap the bytes they generate and wrap
        // around the dictionary. Read and insert each byte in that order.
        let b = self.window[self.run];
        self.run = (self.run + 1) & 0xfff;
        self.left -= 1;
        Ok(Some(self.emit(b)))
    }

    fn emit(&mut self, b: u8) -> u8 {
        self.window[(0xff0 + self.decoded as usize) & 0xfff] = b;
        self.decoded += 1;
        b
    }

    fn seek(&mut self, offset: i32, origin: i32) -> i32 {
        let offset = i64::from(offset);
        let target = match origin {
            0 => offset,
            1 => i64::from(self.wanted) + offset,
            // Compressed LZSeek counts a positive offset back from EOF.
            2 => i64::from(self.length) - offset,
            _ => return LZERROR_BADVALUE,
        };
        if target < 0 || target > i64::from(self.length) || target > i64::from(i32::MAX) {
            return LZERROR_BADVALUE;
        }
        self.wanted = target as u32;
        target as i32
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, i32> {
        if self.wanted == self.length || out.is_empty() {
            return Ok(0);
        }
        if self.restart || self.wanted < self.decoded {
            if unsafe { file::_llseek(self.raw, HEADER_LEN as i32, 0) } != HEADER_LEN as i32 {
                return Err(LZERROR_READ);
            }
            self.decoded = 0;
            self.window.fill(b' ');
            self.bits = 0;
            self.left = 0;
            self.next = self.end;
        }
        // An error can occur halfway through a two-byte match code. On
        // retry, replay to the last committed position before reading more.
        self.restart = true;
        while self.decoded < self.wanted {
            self.byte()?.ok_or(LZERROR_READ)?;
        }
        let count = out.len().min((self.length - self.wanted) as usize);
        for dest in &mut out[..count] {
            let Some(b) = self.byte()? else { break };
            *dest = b;
        }
        let n = (self.decoded - self.wanted) as usize;
        self.wanted = self.decoded;
        self.restart = false;
        Ok(n)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // A successful LZInit transfers ownership to the compressed handle.
        // An in-flight read keeps the underlying file alive through close.
        unsafe { file::_lclose(self.raw) };
    }
}

type Stream = Arc<Mutex<Decoder>>;
type Streams = Mutex<[Option<Stream>; MAX_STREAMS]>;

fn streams() -> &'static Streams {
    static STREAMS: OnceLock<Streams> = OnceLock::new();
    STREAMS.get_or_init(|| Mutex::new([const { None }; MAX_STREAMS]))
}

// The kernel handle table issues multiples of four, including 0x400.
// Keep Wine's 16 slots in a distinct, tagged HFILE namespace.
const FIRST_STREAM: i32 = 0x401;

fn slot(h: i32) -> Option<usize> {
    let delta = h.checked_sub(FIRST_STREAM)? as usize;
    (delta < 4 * MAX_STREAMS && delta % 4 == 0).then_some(delta / 4)
}

fn stream(h: i32) -> Option<Stream> {
    let index = slot(h)?;
    defer_lock(streams())[index].clone()
}

unsafe fn initialize(h: i32) -> i32 {
    let result = match read_header(h) {
        Ok(None) => h,
        Err(e) => e,
        Ok(Some(header)) => {
            let mut table = defer_lock(streams());
            if let Some(i) = table.iter().position(Option::is_none) {
                table[i] = Some(Arc::new(Mutex::new(Decoder::new(h, header.length))));
                return FIRST_STREAM + 4 * i as i32;
            }
            LZERROR_GLOBALLOC
        }
    };
    // Both plain files and failed initialization stay with the caller.
    if h > 0 {
        file::_llseek(h, 0, 0);
    }
    result
}

pub extern "win64" fn LZStart() -> i32 {
    let _ = streams();
    1
}

pub extern "win64" fn LZDone() {
    // Like Wine, Win32 manages state per file. This legacy notification
    // neither closes the caller's handles nor resets active dictionaries.
}

pub unsafe extern "win64" fn LZInit(h: i32) -> i32 {
    preserve_error(|| initialize(h))
}

pub unsafe extern "win64" fn LZClose(h: i32) {
    if let Some(i) = slot(h) {
        let removed = defer_lock(streams())[i].take();
        drop(removed); // _lclose runs outside the table lock.
    } else if h > 0 && file::get_file(handle(h)).is_some() {
        file::_lclose(h);
    }
}

pub unsafe extern "win64" fn LZSeek(h: i32, offset: i32, origin: i32) -> i32 {
    preserve_error(|| {
        if h <= 0 {
            return LZERROR_BADINHANDLE;
        }
        if !(0..=2).contains(&origin) {
            return LZERROR_BADVALUE;
        }
        match stream(h) {
            Some(s) => defer_lock(&s).seek(offset, origin),
            None => file::_llseek(h, offset, origin),
        }
    })
}

pub unsafe extern "win64" fn LZRead(h: i32, buf: LPSTR, count: i32) -> i32 {
    if h <= 0 {
        return LZERROR_BADINHANDLE;
    }
    if count < 0
        || (count != 0 && buf.is_null())
        || (buf as usize).checked_add(count as usize).is_none()
    {
        return LZERROR_BADVALUE;
    }
    preserve_error(|| {
        let Some(s) = stream(h) else {
            return file::_lread(h, buf.cast(), count as u32) as i32;
        };
        let mut decoder = defer_lock(&s);
        let mut block = [0u8; 4096];
        let mut done = 0;
        while done < count as usize && decoder.wanted < decoder.length {
            let size = block.len().min(count as usize - done);
            let n = match decoder.read(&mut block[..size]) {
                Ok(0) => return if done == 0 { LZERROR_READ } else { done as i32 },
                Err(e) => return if done == 0 { e } else { done as i32 },
                Ok(n) => n,
            };
            if memory::write_guest_io_bytes(buf.add(done), &block[..n]).is_err() {
                decoder.wanted -= n as u32;
                return LZERROR_BADVALUE;
            }
            done += n;
        }
        done as i32
    })
}

unsafe fn copy_stream(raw: i32, compressed: Option<&Stream>, dest: i32) -> i32 {
    let Some(source) = file::get_file(handle(raw)) else {
        return LZERROR_BADINHANDLE;
    };
    let Some(target) = file::get_file(handle(dest)) else {
        return LZERROR_BADOUTHANDLE;
    };
    // Separate handles can name the same file, including via a hard link.
    // Appending to one's own input could otherwise grow it without bound.
    if let (Ok(a), Ok(b)) = (source.file().metadata(), target.file().metadata()) {
        if a.dev() == b.dev() && a.ino() == b.ino() {
            return LZERROR_BADOUTHANDLE;
        }
    }

    let mut block = [0u8; 4096];
    let mut total = 0i32;
    loop {
        let n = if let Some(s) = compressed {
            match defer_lock(s).read(&mut block) {
                Ok(n) => n as u32,
                Err(e) => return e,
            }
        } else {
            file::_lread(raw, block.as_mut_ptr().cast(), block.len() as u32)
        };
        match n {
            // Wine's COMPRESS.EXE vector ends on padded command bits
            // before its declared length. Copy only the bytes available.
            0 => break,
            u32::MAX => return LZERROR_READ,
            _ => {}
        }
        let Some(bytes) = total.checked_add(n as i32) else {
            return LZERROR_BADVALUE;
        };
        if file::_lwrite(dest, block.as_ptr(), n) != n {
            return LZERROR_WRITE;
        }
        total = bytes;
    }

    let mut modified = FILETIME::default();
    if file::GetFileTime(handle(raw), null_mut(), null_mut(), &mut modified) != 0 {
        file::SetFileTime(handle(dest), null(), null(), &modified);
    }
    total
}

pub unsafe extern "win64" fn LZCopy(src: i32, dest: i32) -> i32 {
    preserve_error(|| {
        if src <= 0 {
            return LZERROR_BADINHANDLE;
        }
        if dest <= 0 || src == dest || file::get_file(handle(dest)).is_none() {
            return LZERROR_BADOUTHANDLE;
        }
        // Wine also accepts an ordinary HFILE and probes it for compression.
        // Close only an LZ handle created by this call, including on failure.
        let h = if slot(src).is_some() {
            src
        } else {
            initialize(src)
        };
        if h < 0 {
            return h;
        }
        let compressed = stream(h);
        let raw = compressed.as_ref().map_or(h, |s| defer_lock(s).raw);
        let result = copy_stream(raw, compressed.as_ref(), dest);
        if h != src {
            LZClose(h);
        }
        result
    })
}

pub unsafe extern "win64" fn CopyLZFile(src: i32, dest: i32) -> i32 {
    LZCopy(src, dest)
}

// COMPRESS.EXE appends "._" to a dotless name, appends "_" to a short
// extension, and replaces the final character of longer extensions.
fn compressed_name(mut name: String) -> Vec<u8> {
    let base = name.rsplit(['\\', '/', ':']).next().unwrap_or_default();
    match base.split_once('.') {
        None => name.push('.'),
        Some((_, ext)) if ext.chars().count() >= 3 => {
            name.pop();
        }
        _ => {}
    }
    name.push('_');
    name.push('\0');
    name.into_bytes()
}

pub unsafe extern "win64" fn LZOpenFileA(name: LPCSTR, ofs: *mut u8, mode: u16) -> i32 {
    if ofs.is_null() {
        return LZERROR_BADVALUE;
    }
    // cBytes can be uninitialized on entry. Preserve its representation on
    // open failure while retaining OpenFile's nErrCode and final path.
    let cbytes = ofs.cast::<std::mem::MaybeUninit<u8>>();
    let original = cbytes.read_unaligned();
    let mut h = file::OpenFile(name, ofs, mode as u32);
    // Wine 12 retries any failed OpenFile with a mangled name. Only look
    // for a missing read source here. A denied write, create or delete
    // must never operate on a different file in the guest filesystem.
    let operation = mode & !OF_SHARE_MASK;
    if h == -1
        && matches!(operation, 0 | OF_EXIST)
        && teb::last_error() == crate::types::err::ERROR_FILE_NOT_FOUND
        && !name.is_null()
        && name.read() != 0
    {
        let alternate = compressed_name(crate::strings::from_ansi(name));
        h = file::OpenFile(alternate.as_ptr(), ofs, mode as u32);
    }
    if h == -1 {
        cbytes.write_unaligned(original);
        return LZERROR_BADINHANDLE;
    }
    if operation != 0 {
        return h;
    }
    let result = LZInit(h);
    if result < 0 {
        // A recognized but unsupported algorithm or a full stream table is
        // an error, not permission to expose compressed bytes as plaintext.
        file::_lclose(h);
    }
    result
}

unsafe fn ansi_path(name: LPCWSTR) -> Vec<u8> {
    let mut bytes = from_wide(name).into_bytes();
    bytes.push(0);
    bytes
}

pub unsafe extern "win64" fn LZOpenFileW(name: LPCWSTR, ofs: *mut u8, mode: u16) -> i32 {
    if ofs.is_null() {
        return LZERROR_BADVALUE;
    }
    // OFSTRUCT carries an ANSI path even for W. Our process ACP is UTF-8.
    if mode & OF_REOPEN != 0 || name.is_null() {
        return LZOpenFileA(null(), ofs, mode);
    }
    LZOpenFileA(ansi_path(name).as_ptr(), ofs, mode)
}

unsafe fn expanded_name(name: LPCSTR) -> Result<Vec<u8>, i32> {
    let mut ofs = [0u8; 136];
    let raw = file::OpenFile(name, ofs.as_mut_ptr(), 0);
    if raw < 0 {
        return Err(LZERROR_BADINHANDLE);
    }
    let header = read_header(raw);
    file::_lclose(raw);
    let mut out = cstr_slice(name).to_vec();
    if let Ok(Some(header)) = header {
        let base = out
            .rsplit(|b| matches!(b, b'\\' | b'/' | b':'))
            .next()
            .unwrap_or_default();
        if let Some(dot) = base.iter().position(|&b| b == b'.') {
            if dot + 1 == base.len() {
                out.pop();
            } else if base.last() == Some(&b'_') {
                let lower = base
                    .iter()
                    .rev()
                    .find(|c| c.is_ascii_alphabetic())
                    .is_none_or(|c| c.is_ascii_lowercase());
                out.pop();
                if header.last != 0 {
                    out.push(if lower {
                        header.last.to_ascii_lowercase()
                    } else {
                        header.last.to_ascii_uppercase()
                    });
                }
            }
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn GetExpandedNameA(name: LPCSTR, out: LPSTR) -> i32 {
    if name.is_null() || out.is_null() {
        return LZERROR_BADVALUE;
    }
    preserve_error(|| match expanded_name(name) {
        Ok(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            out.add(bytes.len()).write(0);
            1
        }
        Err(e) => e,
    })
}

pub unsafe extern "win64" fn GetExpandedNameW(name: LPCWSTR, out: LPWSTR) -> i32 {
    if name.is_null() || out.is_null() {
        return LZERROR_BADVALUE;
    }
    preserve_error(|| match expanded_name(ansi_path(name).as_ptr()) {
        Ok(bytes) => {
            write_wide_z(out, bytes.len() + 1, &String::from_utf8_lossy(&bytes));
            1
        }
        Err(e) => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, to_wide_z};
    use crate::types::err;
    use std::fs;

    // Wine's COMPRESS.EXE fixture has a declared length of 0x1475 but
    // only 20 available bytes. Its last two literals leave six padding bits.
    const WINE_FILE: &[u8] =
        b"SZDD\x88\xf0\x27\x33Atu\x14\0\0\xdfThis \xf2\xf0a \xfftest fil\x03e.";
    const TEXT: &[u8] = b"This is a test file.";
    const SRC: &[u8] = b"Q:\\lz32\\text.tx_\0";
    const DST: &[u8] = b"Q:\\lz32\\out.txt\0";

    fn compressed(size: u32, tokens: &[u8]) -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        v.extend_from_slice(b"At");
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(tokens);
        v
    }

    fn with_files(label: &str, f: impl FnOnce(&std::path::Path)) {
        let dir = std::env::temp_dir().join(format!("port-lz32-{}-{label}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mount = crate::path::tests::scoped_mount_for_test(r"Q:\lz32", &dir);
        f(&dir);
        drop(mount);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lz32_forwards_the_complete_interface() {
        for name in [
            "LZStart",
            "LZDone",
            "LZInit",
            "LZRead",
            "LZSeek",
            "LZClose",
            "LZCopy",
            "CopyLZFile",
            "LZOpenFileA",
            "LZOpenFileW",
            "GetExpandedNameA",
            "GetExpandedNameW",
        ] {
            let address = crate::lookup("lz32.dll", name);
            assert!(address.is_some(), "{name}");
            assert_eq!(address, crate::lookup("kernel32.dll", name));
        }
    }

    #[test]
    fn wine_fixture_search_read_copy_and_unaligned_names() {
        with_files("fixture", |dir| unsafe {
            assert_eq!(LZStart(), 1);
            fs::write(dir.join("text.tx_"), WINE_FILE).unwrap();
            let mut record = [0xa5a5u16; 69];
            let ofs = record.as_mut_ptr().cast::<u8>().add(1);
            let h = LZOpenFileA(b"Q:\\lz32\\text.txt\0".as_ptr(), ofs, 0x40);
            assert!(slot(h).is_some());
            assert_eq!(ofs.sub(1).read(), 0xa5);
            assert_eq!(ofs.add(136).read(), 0xa5);
            assert_eq!(ofs.read(), 136);
            assert_eq!(ofs.add(2).cast::<u16>().read_unaligned(), 0);
            assert_eq!(from_ansi(ofs.add(8)), r"Q:\lz32\text.tx_");
            let mut dest = [0xcc; 22];
            LZDone();
            assert_eq!(LZRead(h, dest.as_mut_ptr().add(1), 20), 20);
            assert_eq!(&dest[1..21], TEXT);
            assert_eq!((dest[0], dest[21]), (0xcc, 0xcc));
            assert_eq!(LZRead(h, dest.as_mut_ptr(), 20), LZERROR_READ);
            assert_eq!(LZSeek(h, 0, 0), 0);
            let dst = LZOpenFileA(DST.as_ptr(), ofs, 0x1000);
            assert!(dst > 0);
            assert_eq!(LZCopy(h, dst), 20);
            assert_eq!(LZSeek(h, 0, 1), 20);
            LZClose(dst);
            LZClose(h);
            assert_eq!(fs::read(dir.join("out.txt")).unwrap(), TEXT);
            assert_eq!(LZRead(h, dest.as_mut_ptr(), 1), LZERROR_BADINHANDLE);
            assert_eq!(GetExpandedNameA(SRC.as_ptr(), dest.as_mut_ptr()), 1);
            assert_eq!(from_ansi(dest.as_ptr()), r"Q:\lz32\text.txt");

            fs::write(dir.join("Résumé.TX_"), WINE_FILE).unwrap();
            let mut wide = [0xcdcdu16; 48];
            let ptr = wide.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            for (i, ch) in to_wide_z(r"Q:\lz32\Résumé.TX_").into_iter().enumerate() {
                ptr.add(i).write_unaligned(ch);
            }
            let wide_h = LZOpenFileW(ptr, ofs, 0);
            assert!(slot(wide_h).is_some());
            LZClose(wide_h);
            assert_eq!(GetExpandedNameW(ptr, ptr), 1);
            assert_eq!(from_wide(ptr), r"Q:\lz32\Résumé.TXT");
            assert_eq!(ptr.cast::<u8>().sub(1).read(), 0xcd);
            assert_eq!(ptr.cast::<u8>().add(94).read(), 0xcd);
        });
    }

    #[test]
    fn split_overlapping_match_wrap_and_lazy_seek() {
        with_files("seek", |dir| unsafe {
            // One literal Z, a length-18 self-overlap at 0xff0, !, three
            // bytes from offset 0 after wrap, and three prefilled spaces.
            let body = [0x05, b'Z', 0xf0, 0xff, b'!', 0, 0, 0x20, 0, 0xff, b'x'];
            fs::write(dir.join("text.tx_"), compressed(26, &body)).unwrap();
            let raw = file::_lopen(SRC.as_ptr(), 0);
            let h = LZInit(raw);
            assert!(slot(h).is_some());
            let mut out = [0xa5; 32];
            assert_eq!(LZRead(h, null_mut(), 0), 0);
            assert_eq!(LZRead(h, null_mut(), 1), LZERROR_BADVALUE);
            assert_eq!(LZRead(h, out.as_mut_ptr(), -1), LZERROR_BADVALUE);
            assert_eq!(LZRead(h, out.as_mut_ptr(), 6), 6);
            assert_eq!(LZRead(h, out.as_mut_ptr().add(6), 26), 20);
            assert_eq!(&out[..19], &[b'Z'; 19]);
            assert_eq!(&out[19..26], b"!ZZZ   ");
            assert_eq!(&out[26..], &[0xa5; 6]);
            assert_eq!(LZRead(h, out.as_mut_ptr(), 1), 0);
            assert_eq!(LZSeek(h, 5, 2), 21);
            assert_eq!(LZSeek(h, -2, 1), 19);
            for (off, origin) in [
                (-1, 0),
                (27, 0),
                (-1, 2),
                (i32::MIN, 2),
                (i32::MAX, 1),
                (0, 3),
            ] {
                assert_eq!(LZSeek(h, off, origin), LZERROR_BADVALUE);
            }
            assert_eq!(LZSeek(h, 0, 1), 19);
            assert_eq!(LZRead(h, out.as_mut_ptr(), 7), 7);
            assert_eq!(&out[..7], b"!ZZZ   ");
            LZClose(h);
            assert!(file::get_file(handle(raw)).is_none());
        });
    }

    #[test]
    fn matches_across_refills_and_several_dictionary_wraps() {
        with_files("replay", |dir| unsafe {
            // Each pair points two bytes behind the write head and adds
            // eighteen alternating bytes, starting with the literals "ok".
            let mut tokens = vec![3, b'o', b'k'];
            let mut size = 2u32;
            for i in 2..1152 {
                if i % 8 == 0 {
                    tokens.push(0);
                }
                let pos = (0xff0 + size - 2) & 0xfff;
                tokens.extend([pos as u8, ((pos >> 4) as u8 & 0xf0) | 0xf]);
                size += 18;
            }
            fs::write(dir.join("text.tx_"), compressed(size, &tokens)).unwrap();
            let h = LZInit(file::_lopen(SRC.as_ptr(), 0));
            let mut buf = [0; 5000];
            for offset in [15_001, 2, 16_383, 0] {
                assert_eq!(LZSeek(h, offset, 0), offset);
                let count = (size as i32 - offset).min(buf.len() as i32);
                assert_eq!(LZRead(h, buf.as_mut_ptr(), buf.len() as i32), count);
                for (index, byte) in buf[..count as usize].iter().enumerate() {
                    assert_eq!(*byte, b"ok"[(offset as usize + index) % 2]);
                }
            }
            LZClose(h);
        });
    }

    #[test]
    fn alternate_name_cannot_redirect_denied_or_mutating_opens() {
        with_files("protected", |dir| unsafe {
            let original = dir.join("text.txt");
            let alternate = dir.join("text.tx_");
            let ansi = b"Q:\\lz32\\text.txt\0";
            let wide = to_wide_z(r"Q:\lz32\text.txt");
            fs::write(&alternate, b"writable sibling").unwrap();
            let check = |mode, error| {
                for unicode in [false, true] {
                    let mut bytes = [0xa5u8; 138];
                    let ofs = bytes.as_mut_ptr().add(1);
                    let h = if unicode {
                        LZOpenFileW(wide.as_ptr(), ofs, mode)
                    } else {
                        LZOpenFileA(ansi.as_ptr(), ofs, mode)
                    };
                    assert_eq!(h, LZERROR_BADINHANDLE, "mode {mode:#x}, W={unicode}");
                    assert_eq!(teb::last_error(), error);
                    assert_eq!(ofs.add(2).cast::<u16>().read_unaligned(), error as u16);
                    assert_eq!(from_ansi(ofs.add(8)), r"Q:\lz32\text.txt");
                    assert_eq!((bytes[0], bytes[1], bytes[137]), (0xa5, 0xa5, 0xa5));
                    assert_eq!(fs::read(&alternate).unwrap(), b"writable sibling");
                }
            };

            // OF_WRITE, OF_READWRITE, OF_DELETE and a write-mode OF_EXIST.
            for mode in [1, 2, 0x0200, OF_EXIST | 1] {
                check(mode, err::ERROR_FILE_NOT_FOUND);
            }
            // A directory is present but cannot be opened as a regular file.
            fs::create_dir(&original).unwrap();
            check(0, err::ERROR_ACCESS_DENIED);
            check(OF_EXIST | 0x40, err::ERROR_ACCESS_DENIED);
            fs::remove_dir(&original).unwrap();

            fs::write(&original, b"protected original").unwrap();
            let _guard = crate::path::tests::snapshot_protected_native_for_test();
            crate::path::protect_native_file(&original);
            assert!(!crate::path::is_protected_host_write(&alternate));
            for mode in [1, 2, 0x0200, 0x1000, 0x1000 | OF_EXIST] {
                check(mode, err::ERROR_ACCESS_DENIED);
                assert_eq!(fs::read(&original).unwrap(), b"protected original");
            }
        });
    }

    #[test]
    fn plain_files_and_failed_lookups_preserve_openfile_contract() {
        with_files("plain", |dir| unsafe {
            let mut ofs = [0xa5u8; 136];
            let p = ofs.as_mut_ptr();
            assert_eq!(
                LZOpenFileA(b"Q:\\lz32\\absent\0".as_ptr(), p, 0x4000),
                LZERROR_BADINHANDLE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(ofs[0], 0xa5);
            assert_eq!(
                p.add(2).cast::<u16>().read_unaligned(),
                err::ERROR_FILE_NOT_FOUND as u16
            );
            assert_eq!(from_ansi(p.add(8)), r"Q:\lz32\absent._");
            assert_eq!(compressed_name("a.b\\file.".into()), b"a.b\\file._\0");
            assert_eq!(compressed_name("a.b/file.xx".into()), b"a.b/file.xx_\0");
            assert_eq!(compressed_name("file.xxxx_".into()), b"file.xxxx_\0");
            fs::write(dir.join("text.tx_"), b"SZDD").unwrap();
            let raw = LZOpenFileA(SRC.as_ptr(), p, 0);
            assert!(raw > 0 && slot(raw).is_none());
            assert_eq!(LZSeek(raw, 2, 0), 2);
            assert_eq!(LZInit(raw), raw);
            assert_eq!(LZSeek(raw, 0, 1), 0);
            assert_eq!(LZSeek(raw, -1, 2), 3);
            let mut buf = [0u8; 32];
            assert_eq!(LZRead(raw, buf.as_mut_ptr(), 8), 1);
            assert_eq!(buf[0], b'D');
            assert_eq!(GetExpandedNameA(SRC.as_ptr(), buf.as_mut_ptr()), 1);
            assert_eq!(&buf[..SRC.len()], SRC);
            let dest = LZOpenFileA(DST.as_ptr(), p, 0x1000);
            assert_eq!(CopyLZFile(raw, dest), 4);
            assert_eq!(LZCopy(raw, raw), LZERROR_BADOUTHANDLE);
            assert_eq!(LZCopy(raw, -1), LZERROR_BADOUTHANDLE);
            assert!(file::get_file(handle(raw)).is_some());
            LZClose(raw);
            LZClose(dest);
            assert_eq!(fs::read(dir.join("out.txt")).unwrap(), b"SZDD");
            assert!(LZOpenFileA(DST.as_ptr(), p, 0x0200) >= 0);
            assert!(!dir.join("out.txt").exists());
        });
    }

    #[test]
    fn non_read_modes_return_openfile_results_and_copy_errors_release_ownership() {
        with_files("modes", |dir| unsafe {
            let mut ofs = [0u8; 136];
            let p = ofs.as_mut_ptr();
            let payload = compressed(1, &[1, b'a']);
            fs::write(dir.join("text.tx_"), &payload).unwrap();
            let original = to_wide_z(r"Q:\lz32\text.txt");
            assert!(LZOpenFileW(original.as_ptr(), p, 0x4000) >= 0);
            assert_eq!(from_ansi(p.add(8)), r"Q:\lz32\text.tx_");
            for (name, mode) in [(null(), OF_REOPEN), (SRC.as_ptr(), 2)] {
                let h = LZOpenFileA(name, p, mode);
                assert!(h > 0 && slot(h).is_none());
                let mut prefix = [0; 8];
                assert_eq!(LZRead(h, prefix.as_mut_ptr(), 8), 8);
                assert_eq!(&prefix, MAGIC);
                LZClose(h);
            }

            let raw = file::_lopen(SRC.as_ptr(), 0);
            fs::write(dir.join("out.txt"), b"unchanged").unwrap();
            let read_only = file::_lopen(DST.as_ptr(), 0);
            assert_eq!(LZCopy(raw, read_only), LZERROR_WRITE);
            assert!(file::get_file(handle(raw)).is_none());
            assert!(file::get_file(handle(read_only)).is_some());
            LZClose(read_only);
            assert_eq!(fs::read(dir.join("out.txt")).unwrap(), b"unchanged");

            let h = LZOpenFileA(SRC.as_ptr(), p, 0);
            let alias = file::_lopen(SRC.as_ptr(), 2);
            assert_eq!(LZCopy(h, alias), LZERROR_BADOUTHANDLE);
            assert_eq!(LZSeek(h, 0, 1), 0);
            LZClose(alias);
            LZClose(h);
            assert_eq!(fs::read(dir.join("text.tx_")).unwrap(), payload);
        });
    }

    #[test]
    fn multi_block_copy_and_automatic_stream_cleanup() {
        with_files("blocks", |dir| unsafe {
            let payload: Vec<u8> = (0..10000).map(|i| (i % 251) as u8).collect();
            let mut tokens = Vec::new();
            for group in payload.chunks_exact(8) {
                tokens.push(0xff);
                tokens.extend_from_slice(group);
            }
            let source = dir.join("text.tx_");
            fs::write(&source, compressed(payload.len() as u32, &tokens)).unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
            fs::File::options()
                .write(true)
                .open(&source)
                .unwrap()
                .set_modified(time)
                .unwrap();
            let raw = file::_lopen(SRC.as_ptr(), 0);
            let dest = file::_lcreat(DST.as_ptr(), 0);
            assert_eq!(CopyLZFile(raw, dest), payload.len() as i32);
            assert!(file::get_file(handle(raw)).is_none());
            assert!(file::get_file(handle(dest)).is_some());
            LZClose(dest);
            let output = dir.join("out.txt");
            assert_eq!(fs::read(&output).unwrap(), payload);
            assert_eq!(fs::metadata(output).unwrap().modified().unwrap(), time);
        });
    }

    #[test]
    fn exhausted_slots_bad_algorithms_and_torn_tokens_fail_closed() {
        with_files("errors", |dir| unsafe {
            let mut ofs = [0u8; 136];
            let p = ofs.as_mut_ptr();
            let mut data = compressed(u32::MAX, &[0, 0xf0]);
            data[8] = b'X';
            fs::write(dir.join("text.tx_"), &data).unwrap();
            let raw = file::_lopen(SRC.as_ptr(), 0);
            teb::set_last_error(0x1234);
            assert_eq!(LZInit(-1), LZERROR_BADINHANDLE);
            assert_eq!(LZInit(raw), LZERROR_UNKNOWNALG);
            assert_eq!(teb::last_error(), 0x1234);
            assert_eq!(file::_llseek(raw, 0, 1), 0);
            assert_eq!(file::_lclose(raw), 0);
            assert_eq!(LZOpenFileA(SRC.as_ptr(), p, 0), LZERROR_UNKNOWNALG);
            assert_eq!(LZOpenFileA(SRC.as_ptr(), null_mut(), 0), LZERROR_BADVALUE);
            assert_eq!(GetExpandedNameA(SRC.as_ptr(), null_mut()), LZERROR_BADVALUE);
            assert_eq!(GetExpandedNameW(null(), null_mut()), LZERROR_BADVALUE);
            data[8] = b'A';
            fs::write(dir.join("text.tx_"), &data).unwrap();
            let handles: Vec<_> = (0..MAX_STREAMS)
                .map(|_| LZOpenFileA(SRC.as_ptr(), p, 0))
                .collect();
            assert!(handles.iter().all(|&h| slot(h).is_some()));
            assert_eq!(LZOpenFileA(SRC.as_ptr(), p, 0), LZERROR_GLOBALLOC);
            assert_eq!(LZSeek(handles[0], 0, 2), LZERROR_BADVALUE);
            let mut byte = 0xab;
            assert_eq!(LZRead(handles[0], &mut byte, 1), LZERROR_READ);
            assert_eq!(byte, 0xab);
            let dest = file::_lcreat(DST.as_ptr(), 0);
            assert_eq!(LZCopy(handles[0], dest), LZERROR_READ);
            assert_eq!(LZCopy(handles[1], dest), LZERROR_READ);
            LZClose(dest);
            for h in handles {
                LZClose(h);
            }
            let h = LZOpenFileA(SRC.as_ptr(), p, 0);
            assert!(slot(h).is_some());
            LZClose(h);
        });
    }
}
