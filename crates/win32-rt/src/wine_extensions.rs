//! Opt-in Wine extension ABI for Port Factory. The parent module and both
//! registry insertions are gated by the wine-extensions feature. No Wine
//! installation, process launcher, descriptor bridge or server is attached.
//!
//! ABI and behavior references in Wine 12.0-rc2, LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1.
//! - dlls/kernel32/path.c, Copyright 1993 Erik Bos, 1996 and 2004 Alexandre
//!   Julliard, 2003 Eric Pouech.
//! - dlls/ntdll/version.c, Copyright 1997 Marcus Meissner, 1998 Patrik
//!   Stridvall, 1998 and 2003 Andreas Mohr, 1997 and 2003 Alexandre Julliard.
//! - dlls/ntdll/thread.c and unix/debug.c, Copyright 1996, 2000 and 2003
//!   Alexandre Julliard. include/wine/debug.h, Copyright 1999 Patrik Stridvall.
//! - dlls/ntdll/loader.c, Copyright 1995 and 2003 Alexandre Julliard, 2002
//!   Dmitry Timoshkov for CodeWeavers. include/wine/server.h and
//!   dlls/ntdll/unix/server.c, Copyright 1998 Alexandre Julliard.
//! - server/protocol.def, Copyright 2001 Alexandre Julliard, via generated
//!   include/wine/server_protocol.h.

use crate::kernel32::{file, guest, memory};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED,
};
use crate::types::{err, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, NTSTATUS};
use crate::{heap, path, teb, thread};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Component, Path, PathBuf};
use std::ptr;
use std::sync::atomic::Ordering;

pub(crate) static KERNEL32: &[crate::Export] =
    crate::exports![wine_get_unix_file_name, wine_get_dos_file_name,];

pub(crate) static NTDLL: &[crate::Export] = crate::exports![
    wine_server_call,
    wine_server_fd_to_handle,
    wine_server_handle_to_fd,
    __wine_unix_spawnvp,
    __wine_ctrl_routine,
    __wine_dbg_write,
    __wine_dbg_get_channel_flags,
    __wine_dbg_header,
    __wine_dbg_output,
    __wine_dbg_strdup,
    wine_get_version,
    wine_get_build_id,
    wine_get_host_version,
];

// A readable guest page can extend past a short heap allocation. Bound
// strings and output slots by both the guest VM and the known payload size.
unsafe fn unit_limit<T>(src: *const T, max: usize) -> usize {
    if !memory::guest_io_accessible(src as usize, size_of::<T>(), false) {
        return max; // guest::ansi / wide will report the precise access error
    }
    heap::size(src.cast_mut().cast()).map_or(max, |bytes| max.min(bytes / size_of::<T>()))
}

unsafe fn ansi(src: LPCSTR, max: usize) -> Result<Vec<u8>, u32> {
    guest::ansi(src, unit_limit(src, max))
}

unsafe fn output_slot<T>(out: *mut T) -> bool {
    guest::writable(out, size_of::<T>())
        && heap::size(out.cast()).is_none_or(|size| size >= size_of::<T>())
}

// version.c exposes four borrowed, process-lifetime C strings. These APIs
// identify the implementing runtime. No version of Wine is reported installed.
const VERSION: &[u8] = concat!("Port Factory ", env!("CARGO_PKG_VERSION"), "\0").as_bytes();
const BUILD: &[u8] = concat!(
    "Apple Silicon Port Factory win32-rt ",
    env!("CARGO_PKG_VERSION"),
    " (Wine extension ABI 12.0-rc2)\0"
)
.as_bytes();
#[cfg(target_vendor = "apple")]
const HOST: &[u8] = b"Darwin\0";
#[cfg(not(target_vendor = "apple"))]
const HOST: &[u8] = b"unknown\0";
// The target tells us the system family, not the running kernel release.
const RELEASE: &[u8] = b"\0";

unsafe extern "win64" fn wine_get_version() -> LPCSTR {
    VERSION.as_ptr()
}

unsafe extern "win64" fn wine_get_build_id() -> LPCSTR {
    BUILD.as_ptr()
}

unsafe extern "win64" fn wine_get_host_version(sysname: *mut LPCSTR, release: *mut LPCSTR) {
    if !sysname.is_null()
        && !release.is_null()
        && sysname != release
        && (sysname as usize).abs_diff(release as usize) < size_of::<LPCSTR>()
    {
        return;
    }
    for out in [sysname, release] {
        if !out.is_null() && !output_slot(out) {
            return;
        }
    }
    for (out, value) in [(sysname, HOST), (release, RELEASE)] {
        if !out.is_null() {
            let _ = guest::write(out, &(value.as_ptr() as usize).to_le_bytes());
        }
    }
}

// Wine's public header stores a lazy bit in the channel's first byte. The
// remaining 15 bytes are a NUL-terminated name. Without a Wine PEB option
// vector the unconfigured classes are FIXME (bit 0) and ERR (bit 1).
const INIT: u8 = 1 << 7;
const DEFAULT_CLASSES: u8 = 0b0011;
const CHANNEL_LEN: usize = 15;
const CAPACITY: usize = 1020; // dlls/ntdll/thread.c struct debug_info
const MAX_DIRECT_WRITE: usize = 64 * 1024;

unsafe extern "win64" fn __wine_dbg_get_channel_flags(channel: *mut u8) -> u8 {
    if unit_limit(channel, CHANNEL_LEN + 1) != CHANNEL_LEN + 1 {
        return 0;
    }
    let Ok([flags]) = guest::read::<1>(channel) else {
        return 0;
    };
    if flags & INIT == 0 {
        return flags;
    }
    if guest::write(channel, &[DEFAULT_CLASSES]).is_err() {
        return 0;
    }
    DEFAULT_CLASSES
}

struct DebugStrings {
    bytes: [u8; CAPACITY],
    next: usize,
}

thread_local! {
    static STRINGS: RefCell<DebugStrings> = const {
        RefCell::new(DebugStrings { bytes: [0; CAPACITY], next: 0 })
    };
    static LINE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

// The caller borrows a thread-local string until this ring wraps. Stage
// the source first because it may itself be a previous return value.
unsafe extern "win64" fn __wine_dbg_strdup(input: LPCSTR) -> LPCSTR {
    let Ok(bytes) = ansi(input, CAPACITY) else {
        return ptr::null();
    };
    STRINGS.with(|slot| {
        let mut store = slot.borrow_mut();
        let size = bytes.len() + 1;
        let start = if store.next + size > CAPACITY {
            0
        } else {
            store.next
        };
        let end = start + size;
        store.bytes[start..end - 1].copy_from_slice(&bytes);
        store.bytes[end - 1] = 0;
        store.next = end;
        store.bytes.as_ptr().wrapping_add(start)
    })
}

// The .spec hint says "long" for argument two. include/wine/debug.h and
// thread.c both require the full Win64 channel pointer.
unsafe extern "win64" fn __wine_dbg_header(class: i32, channel: *mut u8, function: LPCSTR) -> i32 {
    const CLASSES: [&[u8]; 4] = [b"fixme", b"err", b"warn", b"trace"];
    let Some(label) = CLASSES.get(class as usize) else {
        return -1;
    };
    if __wine_dbg_get_channel_flags(channel) & (1 << class) == 0 {
        return -1;
    }
    if LINE.with(|line| !line.borrow().is_empty()) {
        return 0;
    }
    let mut header = format!("{:04x}:", teb::thread_id()).into_bytes();
    if !function.is_null() {
        let Ok(name) = guest::ansi(channel.wrapping_add(1), CHANNEL_LEN) else {
            return -1;
        };
        let Ok(func) = ansi(function, CAPACITY) else {
            return -1;
        };
        header.extend_from_slice(label);
        header.push(b':');
        header.extend_from_slice(&name);
        header.push(b':');
        header.extend_from_slice(&func);
        header.push(b' ');
    }
    if header.len() >= CAPACITY {
        return -1;
    }
    let length = header.len();
    LINE.with(|line| line.replace(header));
    length as i32
}

// Use the runtime's debug-string sink. Never accept a caller-selected
// descriptor or emit terminal escape sequences. Count original bytes.
fn emit(bytes: &[u8]) {
    if bytes.is_empty() || !log::log_enabled!(target: "debugstr", log::Level::Info) {
        return;
    }
    let text = String::from_utf8_lossy(bytes);
    let mut clean = String::new();
    for ch in text.trim_end_matches(['\r', '\n']).chars() {
        if ch.is_control() && !matches!(ch, '\t' | '\n') {
            clean.extend(ch.escape_default());
        } else {
            clean.push(ch);
        }
    }
    log::info!(target: "debugstr", "{}", clean);
}

unsafe extern "win64" fn __wine_dbg_write(input: LPCSTR, length: u32) -> i32 {
    let n = length as usize;
    if n == 0 {
        return 0;
    }
    if n > MAX_DIRECT_WRITE
        || !memory::guest_io_accessible(input as usize, n, false)
        || heap::size(input.cast_mut().cast()).is_some_and(|size| n > size)
    {
        return -1;
    }
    let mut bytes = vec![0; n];
    if memory::read_guest_io_bytes(input, &mut bytes).is_err() {
        return -1;
    }
    emit(&bytes);
    length as i32
}

unsafe extern "win64" fn __wine_dbg_output(input: LPCSTR) -> i32 {
    // thread.c flushes through the last newline, then starts another
    // fragment. Both pieces must fit separately, including a spare byte.
    let Ok(bytes) = ansi(input, 2 * CAPACITY - 1) else {
        return -1;
    };
    let split = bytes.iter().rposition(|b| *b == b'\n').map(|n| n + 1);
    let flushed = LINE.with(|slot| {
        let mut line = slot.borrow_mut();
        let end = split.unwrap_or(bytes.len());
        if line.len() + end >= CAPACITY || bytes.len() - end >= CAPACITY {
            // Wine drains the prior line on overflow. Do so here too, so
            // even a full fragment can recover on the next call.
            return Err(std::mem::take(&mut *line));
        }
        line.extend_from_slice(&bytes[..end]);
        Ok(split.map(|tail| std::mem::replace(&mut *line, bytes[tail..].to_vec())))
    });
    // Never hold a borrow across the log sink, which can reenter guest code.
    match flushed {
        Err(previous) => {
            emit(&previous);
            return -1;
        }
        Ok(Some(line)) => emit(&line),
        Ok(None) => {}
    }
    bytes.len() as i32
}

// include/wine/server.h, server_protocol.h (protocol 993). Only inspect the
// initialized fields of the fixed request and live vectors. Do not inspect or
// forward variable data, open any pipe, or mutate a reply on transport error.
const COMMANDS: u32 = 307; // REQ_NB_REQUESTS in the pinned server_protocol.h
const DATA_MAX: usize = 5; // __SERVER_MAX_DATA
const STATUS_PORT_DISCONNECTED: u32 = 0xc000_0037;

#[repr(C)]
struct ServerVector {
    address: usize,
    size: u32,
}

#[repr(C)]
struct ServerRequest {
    message: [u8; 64], // union generic_request / generic_reply
    count: u32,
    reply: usize,
    data: [ServerVector; DATA_MAX],
}

const _: () = {
    assert!(size_of::<ServerRequest>() == 160);
    assert!(std::mem::offset_of!(ServerRequest, count) == 64);
    assert!(std::mem::offset_of!(ServerRequest, reply) == 72);
    assert!(std::mem::offset_of!(ServerRequest, data) == 80);
};

unsafe fn validate_request(request: *mut u8) -> Result<(), NTSTATUS> {
    if request.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(request as usize, size_of::<ServerRequest>(), false)
        || heap::size(request.cast()).is_some_and(|n| n < size_of::<ServerRequest>())
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let word = |offset| {
        guest::read::<4>(request.wrapping_add(offset))
            .map(u32::from_le_bytes)
            .map_err(|_| STATUS_ACCESS_VIOLATION)
    };
    let pointer = |offset| {
        guest::read::<8>(request.wrapping_add(offset))
            .map(usize::from_le_bytes)
            .map_err(|_| STATUS_ACCESS_VIOLATION)
    };
    let count = word(std::mem::offset_of!(ServerRequest, count))? as usize;
    if word(0)? >= COMMANDS || count > DATA_MAX {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if word(8)? != 0 && pointer(std::mem::offset_of!(ServerRequest, reply))? == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut total = 0u32;
    for index in 0..count {
        let base = std::mem::offset_of!(ServerRequest, data) + index * size_of::<ServerVector>();
        let size = word(base + std::mem::offset_of!(ServerVector, size))?;
        if size != 0 && pointer(base)? == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        total = total.checked_add(size).ok_or(STATUS_INVALID_PARAMETER)?;
    }
    if total != word(4)? {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe extern "win64" fn wine_server_call(request: *mut c_void) -> u32 {
    if let Err(status) = validate_request(request.cast()) {
        return status as u32;
    }
    // A well-formed request cannot be delivered without a wineserver.
    // Do not synthesize a reply or touch any of its guest buffers.
    log::warn!("wine_server_call: no transport (STATUS_PORT_DISCONNECTED)");
    STATUS_PORT_DISCONNECTED
}

unsafe extern "win64" fn wine_server_fd_to_handle(
    fd: i32,
    _access: u32,
    _attributes: u32,
    handle: *mut HANDLE,
) -> NTSTATUS {
    if handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // dlls/ntdll/unix/server.c clears this slot before allocating a handle.
    if !output_slot(handle) || guest::write(handle, &0usize.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if fd < 0 {
        return STATUS_INVALID_HANDLE;
    }
    // Never probe, duplicate, wrap or close a host descriptor supplied by a guest.
    log::warn!("wine_server_fd_to_handle: host descriptor import denied");
    STATUS_NOT_SUPPORTED
}

unsafe extern "win64" fn wine_server_handle_to_fd(
    handle: HANDLE,
    _access: u32,
    unix_fd: *mut i32,
    options: *mut u32,
) -> NTSTATUS {
    if unix_fd.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !output_slot(unix_fd) || (!options.is_null() && !output_slot(options)) {
        return STATUS_ACCESS_VIOLATION;
    }
    if crate::handles::get(handle).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    // The output descriptor and optional flags are success-only fields.
    log::warn!("wine_server_handle_to_fd: host descriptor export denied");
    STATUS_NOT_SUPPORTED
}

// include/winternl.h and ntdll/loader.c declare argv first, followed by
// signed wait, despite the reversed types in the .spec hint.
unsafe extern "win64" fn __wine_unix_spawnvp(argv: *const LPCSTR, _wait: i32) -> NTSTATUS {
    if argv.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if unit_limit(argv, 1) != 1 {
        return STATUS_ACCESS_VIOLATION;
    }
    let Ok(program) = guest::read::<8>(argv.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let first = usize::from_le_bytes(program) as LPCSTR;
    if first.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if unit_limit(first, 1) == 0 {
        return STATUS_ACCESS_VIOLATION;
    }
    match guest::read::<1>(first) {
        Err(_) => STATUS_ACCESS_VIOLATION,
        Ok([0]) => STATUS_INVALID_PARAMETER,
        // A host exec is outside the guest process model. Do not inspect
        // further arguments, log command data, resolve PATH or start a child.
        Ok(_) => STATUS_ACCESS_DENIED,
    }
}

unsafe extern "win64" fn __wine_ctrl_routine(arg: *mut c_void) -> NTSTATUS {
    // Wine invokes this entry as a new guest control thread. Exclude the
    // initial guest thread, lightweight adopted host threads and stale TEBs.
    let managed = crate::try_loader().is_some()
        && thread::current_thread_object().is_some_and(|obj| {
            let tid = obj.tid.load(Ordering::Acquire) as u32;
            let current = teb::current_raw();
            tid != 0
                && tid != thread::initial_tid()
                && !current.is_null()
                && obj.teb.load(Ordering::Acquire) == current as usize
                && tid == teb::thread_id()
                && obj.start_address.load(Ordering::Acquire) != 0
                && thread::find_by_tid(tid).is_some_and(|live| std::sync::Arc::ptr_eq(&live, &obj))
        });
    if !managed {
        return STATUS_NOT_SUPPORTED;
    }
    // The built-in handler owns callback validation and guest dispatch.
    // Never interpret a guest thunk as a native function pointer.
    let code = file::CtrlRoutine(arg);
    thread::exit_current_thread(code)
}

// kernel32/path.c permits a missing final filename when its parent exists.
// Reverse conversion can append a whole missing suffix to an existing
// directory. Neither conversion creates a file or registers a new mount.
const PATH_LIMIT: usize = 32768;

#[derive(Clone, Copy)]
enum Missing {
    Leaf,
    Suffix,
}

fn checked_host(full: &str, missing: Missing) -> Result<PathBuf, u32> {
    if path::device_name(full).is_some() || full.contains(['*', '?', '<', '>', '|', '"']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let key = full.to_ascii_uppercase();
    let (mut prefix, root) = path::list_mounts()
        .into_iter()
        .find(|(name, _)| {
            let name = name.to_ascii_uppercase();
            !name.is_empty()
                && (key == name || key.strip_prefix(&name).is_some_and(|s| s.starts_with('\\')))
        })
        .ok_or(err::ERROR_PATH_NOT_FOUND)?;
    if !root.is_absolute() || root.parent().is_none() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    // The standard drive table also contains a host-wide volume. Never
    // turn it, or a configured alias of the filesystem root, into a bridge.
    let canonical = root.canonicalize().map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
    if canonical.parent().is_none() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !canonical.is_dir() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let mut current = root;
    let mut parts = full[prefix.len()..]
        .split('\\')
        .filter(|p| !p.is_empty())
        .peekable();
    // Walk one VFS component at a time. In particular, do not resolve a
    // descendant of an untrusted symlink or accept an alternate data stream.
    let mut absent = false;
    while let Some(part) = parts.next() {
        if matches!(part, "." | "..") || part.contains(':') {
            return Err(err::ERROR_INVALID_NAME);
        }
        prefix.push('\\');
        prefix.push_str(part);
        if absent {
            current.push(part);
            continue;
        }
        let next = path::to_host(&prefix).ok_or(err::ERROR_ACCESS_DENIED)?;
        if next.parent() != Some(current.as_path()) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        match std::fs::symlink_metadata(&next) {
            Ok(info) if info.is_symlink() => return Err(err::ERROR_ACCESS_DENIED),
            Ok(info) if !info.is_dir() && parts.peek().is_some() => {
                return Err(err::ERROR_PATH_NOT_FOUND)
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if matches!(missing, Missing::Leaf) && parts.peek().is_some() {
                    return Err(err::ERROR_PATH_NOT_FOUND);
                }
                absent = true;
            }
            Err(e) => return Err(crate::types::errno_to_win32(e.raw_os_error().unwrap_or(0))),
        }
        current = next;
    }
    // Keep VFS ownership and private-path exclusions authoritative for a
    // mount root, an absent suffix and a concurrent mount-table change.
    if path::to_host(full).as_deref() != Some(current.as_path()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(current)
}

fn unix_name(raw: &str) -> Result<Vec<u8>, u32> {
    if raw.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let full = path::absolute(raw);
    let host = checked_host(&full, Missing::Leaf)?;
    if raw.ends_with(['\\', '/']) && !host.is_dir() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let mut bytes = host
        .to_str()
        .ok_or(err::ERROR_NO_UNICODE_TRANSLATION)?
        .as_bytes()
        .to_vec();
    if raw.ends_with(['\\', '/']) && !bytes.ends_with(b"/") {
        bytes.push(b'/');
    }
    bytes.push(0);
    Ok(bytes)
}

fn dos_name(raw: &str) -> Result<Vec<u16>, u32> {
    if raw.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let mut full = if raw.starts_with('/') {
        let host = Path::new(raw);
        if raw.contains(['\\', ':']) || host.components().any(|c| c == Component::ParentDir) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let mut dos = path::to_win(host).ok_or(err::ERROR_ACCESS_DENIED)?;
        // A drive root has no trailing separator in the mount table. C:
        // alone is drive-relative and would be resolved against the cwd.
        if dos.len() == 2 && dos.ends_with(':') {
            dos.push('\\');
        }
        if checked_host(&dos, Missing::Suffix)? != host {
            // A more specific Windows mount can mask the apparent inverse.
            return Err(err::ERROR_ACCESS_DENIED);
        }
        dos
    } else {
        let dos = path::absolute(raw);
        checked_host(&dos, Missing::Suffix)?;
        dos
    };
    if raw.ends_with(['\\', '/']) && !full.ends_with('\\') {
        full.push('\\');
    }
    if full.encode_utf16().count() >= PATH_LIMIT {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(crate::strings::to_wide_z(&full))
}

// winbase.h requires both results to be released using HeapFree on the
// process heap. Both encodings include the trailing zero.
unsafe fn path_result<T: Copy>(result: Result<Vec<T>, u32>) -> *mut T {
    let result = result.and_then(|units| {
        let size = std::mem::size_of_val(units.as_slice());
        let output = heap::alloc(size, false);
        if output.is_null() {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), output.cast::<u8>(), size);
        Ok(output.cast())
    });
    result.unwrap_or_else(|e| {
        teb::set_last_error(e);
        ptr::null_mut()
    })
}

unsafe extern "win64" fn wine_get_unix_file_name(dos: LPCWSTR) -> LPSTR {
    path_result(
        guest::wide(dos, unit_limit(dos, PATH_LIMIT)).and_then(|units| {
            let name = String::from_utf16(&units).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
            unix_name(&name)
        }),
    )
}

unsafe extern "win64" fn wine_get_dos_file_name(unix: LPCSTR) -> LPWSTR {
    path_result(ansi(unix, PATH_LIMIT).and_then(|bytes| {
        let name = std::str::from_utf8(&bytes).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
        dos_name(name)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn exact_extension_tables_are_visible_only_in_their_owner() {
        let _: unsafe extern "win64" fn(*const LPCSTR, i32) -> NTSTATUS = __wine_unix_spawnvp;
        let _: unsafe extern "win64" fn(i32, *mut u8, LPCSTR) -> i32 = __wine_dbg_header;
        let _: unsafe extern "win64" fn(*mut u8) -> u8 = __wine_dbg_get_channel_flags;
        let _: unsafe extern "win64" fn(*mut c_void) -> u32 = wine_server_call;
        assert_eq!((KERNEL32.len(), NTDLL.len()), (2, 13));
        for (owner, other, exports) in [
            ("kernel32.dll", "ntdll.dll", KERNEL32),
            ("ntdll.dll", "kernel32.dll", NTDLL),
        ] {
            for export in exports {
                assert_eq!(
                    crate::lookup(owner, export.name),
                    Some(export.ptr.0),
                    "{}",
                    export.name
                );
                assert!(
                    crate::lookup(other, export.name).is_none(),
                    "{}",
                    export.name
                );
            }
        }
    }

    #[test]
    fn identity_strings_are_borrowed_and_optional_outputs_may_be_unaligned() {
        unsafe {
            teb::set_last_error(0xbeef);
            assert_eq!(wine_get_version(), wine_get_version());
            assert_eq!(wine_get_build_id(), wine_get_build_id());
            assert!(crate::strings::from_ansi(wine_get_version()).starts_with("Port Factory "));
            assert!(
                crate::strings::from_ansi(wine_get_build_id()).contains("Port Factory win32-rt")
            );
            let mut bytes = [0x5au8; 18];
            let system = bytes.as_mut_ptr().add(1).cast::<LPCSTR>();
            let release = bytes.as_mut_ptr().add(9).cast::<LPCSTR>();
            wine_get_host_version(system, bytes.as_mut_ptr().add(2).cast());
            assert_eq!(bytes, [0x5a; 18]);
            wine_get_host_version(system, usize::MAX as *mut LPCSTR);
            assert_eq!(bytes, [0x5a; 18]);
            wine_get_host_version(system, ptr::null_mut());
            assert_eq!(system.read_unaligned(), HOST.as_ptr());
            assert_eq!(&bytes[9..], &[0x5a; 9]);
            wine_get_host_version(ptr::null_mut(), release);
            assert_eq!(release.read_unaligned(), RELEASE.as_ptr());
            assert_eq!([bytes[0], bytes[17]], [0x5a; 2]);
            wine_get_host_version(ptr::null_mut(), ptr::null_mut());
            assert_eq!(teb::last_error(), 0xbeef);
        }
    }

    #[test]
    fn debug_classes_headers_and_partial_lines_follow_the_guest_thread() {
        unsafe {
            LINE.with(|line| line.borrow_mut().clear());
            let mut channel = [0u8; 16];
            channel[0] = INIT;
            channel[1..6].copy_from_slice(b"local");
            let ch = channel.as_mut_ptr();
            let function = c"fixture".as_ptr().cast();
            assert_eq!(__wine_dbg_get_channel_flags(ch), 3);
            assert_eq!(&channel[..7], b"\x03local\0");
            assert_eq!(__wine_dbg_header(3, ch, function), -1);
            assert_eq!(__wine_dbg_header(-1, ch, function), -1);
            let prefix = format!("{:04x}:err:local:fixture ", teb::thread_id());
            assert_eq!(__wine_dbg_header(1, ch, function), prefix.len() as i32);
            assert_eq!(__wine_dbg_header(1, ch, function), 0);
            assert_eq!(__wine_dbg_output(c"part".as_ptr().cast()), 4);
            LINE.with(|line| assert_eq!(*line.borrow(), format!("{prefix}part").as_bytes()));
            assert_eq!(__wine_dbg_output(c"1\n2\ntail".as_ptr().cast()), 8);
            LINE.with(|line| assert_eq!(*line.borrow(), b"tail"));
            let mut oversized = [b'x'; CAPACITY];
            oversized[CAPACITY - 1] = 0;
            assert_eq!(__wine_dbg_output(oversized.as_ptr()), -1);
            LINE.with(|line| assert!(line.borrow().is_empty()));
            assert_eq!(__wine_dbg_output(c"\n".as_ptr().cast()), 1);
            LINE.with(|line| assert!(line.borrow().is_empty()));
            channel[0] = 8;
            let ch = channel.as_mut_ptr();
            assert_eq!(__wine_dbg_get_channel_flags(ch), 8);
            assert_eq!(__wine_dbg_header(0, ch, function), -1);
            assert_eq!(__wine_dbg_header(3, ch, oversized.as_ptr()), -1);
            assert_eq!(
                __wine_dbg_header(3, ch, ptr::null()),
                format!("{:04x}:", teb::thread_id()).len() as i32
            );
            assert_eq!(__wine_dbg_output(c"\n".as_ptr().cast()), 1);
            assert_eq!(__wine_dbg_get_channel_flags(ptr::null_mut()), 0);
            assert_eq!(__wine_dbg_write(ptr::null(), 0), 0);
            assert_eq!(__wine_dbg_write(ptr::null(), 1), -1);
            assert_eq!(__wine_dbg_write(b"A\0B".as_ptr(), 3), 3);
            assert_eq!(__wine_dbg_write(ptr::dangling(), u32::MAX), -1);
        }
    }

    #[test]
    fn debug_output_checks_both_sides_of_the_last_newline_per_thread() {
        unsafe {
            LINE.with(|line| line.borrow_mut().clear());
            let mut combined = vec![b'a'; 2 * CAPACITY - 1];
            combined[CAPACITY - 2] = b'\n';
            combined[2 * CAPACITY - 2] = 0;
            assert_eq!(
                __wine_dbg_output(combined.as_ptr()),
                (2 * CAPACITY - 2) as i32
            );
            LINE.with(|line| assert_eq!(line.borrow().as_slice(), &[b'a'; CAPACITY - 1]));
            std::thread::spawn(|| {
                LINE.with(|line| assert!(line.borrow().is_empty()));
                assert_eq!(__wine_dbg_output(c"child".as_ptr().cast()), 5);
                LINE.with(|line| assert_eq!(line.borrow().as_slice(), b"child"));
            })
            .join()
            .unwrap();
            LINE.with(|line| assert_eq!(line.borrow().as_slice(), &[b'a'; CAPACITY - 1]));
            assert_eq!(__wine_dbg_output(c"b".as_ptr().cast()), -1);
            LINE.with(|line| assert!(line.borrow().is_empty()));
            assert_eq!(__wine_dbg_output(c"recovered\n".as_ptr().cast()), 10);
            combined[0] = b'\n';
            combined[CAPACITY - 2] = b'a';
            assert_eq!(__wine_dbg_output(combined.as_ptr()), -1);
            LINE.with(|line| assert!(line.borrow().is_empty()));
        }
    }

    #[test]
    fn debug_strdup_copies_and_wraps_without_growing_or_overwriting_neighbors() {
        unsafe {
            STRINGS.with(|slot| slot.borrow_mut().next = 0);
            let mut source = *b"alpha\0";
            let first = __wine_dbg_strdup(source.as_ptr());
            source[0] = b'b';
            let second = __wine_dbg_strdup(first);
            assert_eq!(second, first.add(6));
            assert_eq!(crate::strings::from_ansi(second), "alpha");
            assert_eq!(crate::strings::from_ansi(first), "alpha");
            let mut full = [b'x'; CAPACITY];
            assert!(__wine_dbg_strdup(full.as_ptr()).is_null());
            full[CAPACITY - 1] = 0;
            assert_eq!(__wine_dbg_strdup(full.as_ptr()), first);
            assert_eq!(__wine_dbg_strdup(source.as_ptr()), first);
            assert_eq!(crate::strings::from_ansi(first), "blpha");
            assert!(__wine_dbg_strdup(ptr::null()).is_null());
        }
    }

    #[test]
    fn request_envelopes_are_checked_without_reading_payloads_or_fabricating_replies() {
        unsafe {
            let mut bytes = [0u8; 162];
            let call = |buffer: &mut [u8; 162]| wine_server_call(buffer.as_mut_ptr().add(1).cast());
            assert_eq!(
                wine_server_call(ptr::null_mut()),
                STATUS_INVALID_PARAMETER as u32
            );
            assert_eq!(
                wine_server_call(usize::MAX as *mut c_void),
                STATUS_ACCESS_VIOLATION as u32
            );
            assert_eq!(call(&mut bytes), STATUS_PORT_DISCONNECTED);
            assert_eq!(bytes, [0; 162]);
            bytes[1..5].copy_from_slice(&COMMANDS.to_le_bytes());
            assert_eq!(call(&mut bytes), STATUS_INVALID_PARAMETER as u32);
            bytes[1..5].fill(0);
            bytes[65] = 6;
            assert_eq!(call(&mut bytes), STATUS_INVALID_PARAMETER as u32);
            bytes[65] = 1;
            bytes[5] = 3;
            bytes[89] = 3;
            assert_eq!(call(&mut bytes), STATUS_INVALID_PARAMETER as u32);
            let payload = b"abc";
            bytes[81..89].copy_from_slice(&(payload.as_ptr() as usize).to_le_bytes());
            let before = bytes;
            assert_eq!(call(&mut bytes), STATUS_PORT_DISCONNECTED);
            assert_eq!(bytes, before);
            bytes[5] = 2;
            assert_eq!(call(&mut bytes), STATUS_INVALID_PARAMETER as u32);
            bytes[5] = 3;
            bytes[9] = 1;
            assert_eq!(call(&mut bytes), STATUS_INVALID_PARAMETER as u32);
        }
    }

    #[test]
    fn mounted_names_round_trip_on_the_guest_heap_and_retain_separators() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = path::tests::scoped_mount_for_test(r"V:\PortFactoryFixture", root);
        unsafe {
            teb::set_last_error(0x4321);
            let input = crate::strings::to_wide_z(r"V:\PortFactoryFixture\src\..\src\é-fixture");
            let mut packed = vec![0xcc];
            packed.extend(input.iter().flat_map(|ch| ch.to_le_bytes()));
            let unix = wine_get_unix_file_name(packed.as_ptr().add(1).cast());
            assert!(!unix.is_null());
            let expected = root.join("src").join("é-fixture");
            assert_eq!(crate::strings::from_ansi(unix), expected.to_str().unwrap());
            assert_eq!(
                heap::size(unix.cast()),
                Some(expected.as_os_str().len() + 1)
            );
            let dos = wine_get_dos_file_name(unix);
            assert!(!dos.is_null());
            assert_eq!(teb::last_error(), 0x4321);
            assert!(heap::free(unix.cast()));
            assert_eq!(
                crate::strings::from_wide(dos),
                r"V:\PortFactoryFixture\src\é-fixture"
            );
            assert!(heap::free(dos.cast()));
            let directory = crate::strings::to_wide_z(r"V:\PortFactoryFixture\src\");
            let unix = wine_get_unix_file_name(directory.as_ptr());
            assert!(crate::strings::from_ansi(unix).ends_with("/src/"));
            let dos = wine_get_dos_file_name(unix);
            assert_eq!(
                crate::strings::from_wide(dos),
                r"V:\PortFactoryFixture\src\"
            );
            assert!(heap::free(unix.cast()));
            assert!(heap::free(dos.cast()));
        }
    }

    #[test]
    fn more_specific_mount_cannot_redirect_an_inverse_mapping() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let _base = path::tests::scoped_mount_for_test(r"V:\PortFactoryFixture", root);
        let _overlay = path::tests::scoped_mount_for_test(
            r"V:\PortFactoryFixture\src\kernel32",
            &root.join("src/misc"),
        );
        // The longest DOS prefix masks the apparent path to src/kernel32/file.rs.
        // Only the file under the actual destination can round-trip.
        assert_eq!(
            dos_name(root.join("src/kernel32/file.rs").to_str().unwrap()),
            Err(err::ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            dos_name(root.join("src/misc/wldap32.rs").to_str().unwrap()),
            Ok(crate::strings::to_wide_z(
                r"V:\PortFactoryFixture\src\kernel32\wldap32.rs"
            ))
        );
    }

    #[test]
    fn missing_parents_and_unmapped_names_never_escape_a_mount() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = path::tests::scoped_mount_for_test(r"V:\PortFactoryFixture", root);
        unsafe {
            let unknown =
                crate::strings::to_wide_z(r"V:\PortFactoryFixture\missing-parent-fixture\leaf");
            assert!(wine_get_unix_file_name(unknown.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            let missing = root.join("missing-parent-fixture/leaf");
            let dos = dos_name(missing.to_str().unwrap()).unwrap();
            assert_eq!(dos, unknown);
            let escape = root.join("../outside");
            assert_eq!(
                dos_name(escape.to_str().unwrap()),
                Err(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(dos_name("/"), Err(err::ERROR_ACCESS_DENIED));
            assert_eq!(
                unix_name(r"V:\PortFactoryFixture\src\probe:ads"),
                Err(err::ERROR_INVALID_NAME)
            );
            assert_eq!(
                unix_name(r"V:\PortFactoryFixture\NUL"),
                Err(err::ERROR_INVALID_NAME)
            );
            assert!(wine_get_unix_file_name(ptr::null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(wine_get_dos_file_name(b"\xff\0".as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert!(wine_get_unix_file_name([0xd800, 0].as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
        }
    }

    #[test]
    fn the_host_root_is_never_an_extension_mount() {
        let _mount = path::tests::scoped_mount_for_test(r"Z:\", Path::new("/"));
        assert_eq!(unix_name(r"Z:\"), Err(err::ERROR_ACCESS_DENIED));
        assert_eq!(
            unix_name(r"Z:\unmapped-fixture"),
            Err(err::ERROR_ACCESS_DENIED)
        );
        assert_eq!(dos_name("/unmapped-fixture"), Err(err::ERROR_ACCESS_DENIED));
    }

    #[test]
    fn known_heap_extents_bound_inputs_and_outputs() {
        unsafe {
            let p = heap::alloc(3, false).cast::<u8>();
            assert!(!p.is_null());
            p.write_bytes(b'X', 3);
            assert!(__wine_dbg_strdup(p).is_null());
            assert_eq!(__wine_dbg_output(p), -1);
            assert_eq!(__wine_dbg_write(p, 4), -1);
            assert!(wine_get_dos_file_name(p).is_null());
            assert!(wine_get_unix_file_name(p.cast()).is_null());
            assert_eq!(
                wine_server_fd_to_handle(0, 0, 0, p.cast()),
                STATUS_ACCESS_VIOLATION
            );
            wine_get_host_version(p.cast(), ptr::null_mut());
            assert_eq!(p.cast::<[u8; 3]>().read_unaligned(), [b'X'; 3]);
            assert!(heap::free(p.cast()));
        }
    }

    #[test]
    fn host_services_fail_closed_and_do_not_consume_guest_handles() {
        unsafe {
            teb::set_last_error(0xabcd);
            let mut raw = [0xccu8; 10];
            let handle = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                wine_server_fd_to_handle(-1, 0, 0, handle),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(raw, [0xcc, 0, 0, 0, 0, 0, 0, 0, 0, 0xcc]);
            raw.fill(0xee);
            let handle = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                wine_server_fd_to_handle(i32::MAX, u32::MAX, 0, handle),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(raw, [0xee, 0, 0, 0, 0, 0, 0, 0, 0, 0xee]);
            assert_eq!(
                wine_server_fd_to_handle(-1, 0, 0, ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut fd = -99;
            let mut options = 0x12345678;
            let event =
                crate::handles::insert(Arc::new(crate::handles::Event::new(false, false, None)));
            assert_eq!(
                wine_server_handle_to_fd(event, 0, &mut fd, &mut options),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                wine_server_handle_to_fd(event, 0, ptr::null_mut(), &mut options),
                STATUS_INVALID_PARAMETER
            );
            assert!(crate::handles::close(event));
            assert_eq!(
                wine_server_handle_to_fd(event, 0, &mut fd, ptr::null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!((fd, options), (-99, 0x12345678));
            let invalid = [ptr::null()];
            let denied = [c"disabled-fixture".as_ptr().cast(), ptr::null()];
            assert_eq!(
                __wine_unix_spawnvp(invalid.as_ptr(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                __wine_unix_spawnvp(denied.as_ptr(), 1),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(__wine_ctrl_routine(ptr::null_mut()), STATUS_NOT_SUPPORTED);
            assert_eq!(teb::last_error(), 0xabcd);
        }
    }
}
