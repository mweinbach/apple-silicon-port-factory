// SPDX-License-Identifier: LGPL-2.1-or-later
// Log settings and session scope adapted from Wine 12.0-rc2
// dlls/msi/{msi,package}.c and include/msi.h, copyright Mike McCormack
// and CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Guest-requested MSI logging. Sessions retain their original destination
//! after MsiEnableLog changes the default. Only action identifiers, status
//! codes and session metadata are emitted. Never log property values,
//! command lines, custom action targets or formatted dialog text.

use super::*;
use interchange::ArchiveDir;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;

const LOG_FAILURE: u32 = 1622; // ERROR_INSTALL_LOG_FAILURE
const APPEND: u32 = 1;
const FLUSH: u32 = 2;
const ERROR: u32 = 1 << 1;
const INFO: u32 = 1 << 4;
const SOURCE: u32 = 1 << 6;
const DISK: u32 = 1 << 7;
const START: u32 = 1 << 8;
const DATA: u32 = 1 << 9;
const PROPERTIES: u32 = 1 << 10;
const COMMON: u32 = 1 << 11;
const VERBOSE: u32 = 1 << 12;
const DEBUG: u32 = 1 << 13;
const ON_ERROR: u32 = 1 << 14;

struct Sink {
    file: File,
    pending: u8,
    failed: bool,
}

pub(super) struct Log {
    mode: u32,
    flush: bool,
    sink: Mutex<Sink>,
}

fn writable(file: &File) -> bool {
    file.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.nlink() == 1 && !meta.permissions().readonly())
        && !crate::path::is_protected_fd(file.as_raw_fd())
}

fn open(filename: &str, append: bool) -> Option<File> {
    let path = filename.replace('/', "\\");
    let bytes = path.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || !path[1..].starts_with(":\\")
        || path[3..]
            .split('\\')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return None;
    }
    let (parent, leaf) = path.rsplit_once('\\')?;
    let folder = ArchiveDir::open(&format!("{parent}\\")).ok()?;
    let (_, host, name) = folder.child(leaf, true).ok()?;
    let expected = match host.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 && !meta.permissions().readonly() => {
            Some(meta)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => return None,
    };
    let create = if expected.is_none() {
        libc::O_CREAT | libc::O_EXCL
    } else {
        0
    };
    // Validate both file identity and protection before truncating any
    // bytes. O_APPEND makes writes from concurrent sessions indivisible.
    let flags =
        libc::O_WRONLY | libc::O_APPEND | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let fd = unsafe {
        libc::openat(
            folder.dir.as_raw_fd(),
            name.as_ptr(),
            flags | create,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        return None;
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let current = file.metadata().ok()?;
    let same =
        |other: &std::fs::Metadata| current.dev() == other.dev() && current.ino() == other.ino();
    if !writable(&file)
        || expected.as_ref().is_some_and(|meta| !same(meta))
        || !same(&host.symlink_metadata().ok()?)
    {
        return None;
    }
    if !append {
        file.set_len(0).ok()?;
    }
    Some(file)
}

pub(super) fn enable(mode: u32, file: Option<String>, attributes: u32) -> u32 {
    let next = if let Some(name) = file {
        if name.is_empty()
            || name.encode_utf16().count() >= 32768
            || mode == 0
            || mode & !0x7fff != 0
            || attributes & !(APPEND | FLUSH) != 0
        {
            return ERROR_INVALID_PARAMETER;
        }
        if mode & (PROPERTIES | ON_ERROR) != 0 {
            log::warn!("msi!MsiEnableLog: property dumps and deferred error-only logs require a complete installation lifecycle");
            return ERROR_INVALID_PARAMETER;
        }
        let Some(file) = open(&name, attributes & APPEND != 0) else {
            return LOG_FAILURE;
        };
        Some(Arc::new(Log {
            mode,
            flush: attributes & FLUSH != 0,
            sink: Mutex::new(Sink {
                file,
                pending: 0,
                failed: false,
            }),
        }))
    } else {
        None
    };
    let old = {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut state.log, next)
    };
    drop(old);
    ERROR_SUCCESS
}

pub(super) fn automation(mode: &str, filename: String) -> u32 {
    if filename.is_empty() {
        return enable(0, None, 0);
    }
    let (mut mask, mut attributes) = (0, 0);
    for letter in mode.bytes().map(|c| c.to_ascii_lowercase()) {
        mask |= match letter {
            b'i' => INFO,
            b'w' => 1 << 2,
            b'e' => ERROR,
            b'f' => 1 << 5,
            b'a' => START,
            b'r' => DATA,
            b'u' => 1 << 3,
            b'c' => COMMON,
            b'm' => 1,
            b'v' => VERBOSE,
            b'p' => PROPERTIES,
            b'x' => DEBUG,
            b'o' => DISK,
            b'+' => {
                attributes |= APPEND;
                0
            }
            b'!' => {
                attributes |= FLUSH;
                0
            }
            _ => return ERROR_INVALID_PARAMETER,
        };
    }
    enable(mask, Some(filename), attributes)
}

impl Log {
    fn line(&self, mask: u32, text: impl FnOnce() -> String) {
        if self.mode & mask == 0 && (mask == DEBUG || self.mode & VERBOSE == 0) {
            return;
        }
        let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        if sink.failed {
            return;
        }
        let line = format!("{}\r\n", text());
        sink.pending += 1;
        let flush = self.flush || sink.pending == 20;
        if !writable(&sink.file)
            || sink.file.write_all(line.as_bytes()).is_err()
            || (flush && sink.file.sync_all().is_err())
        {
            // A failed sink cannot authorize a new path lookup or redirect
            // a later session. The action's own MSI return code is separate.
            sink.failed = true;
            log::warn!("msi!MsiEnableLog: guest log destination is no longer writable");
        }
        if flush {
            sink.pending = 0;
        }
    }
    pub(super) fn message(&self, kind: u32) {
        if let Some(mask) = 1u32.checked_shl(kind >> 24) {
            // Preserve this provider's privacy boundary: never emit guest
            // property values, command lines, record fields or formatted UI.
            if kind >> 24 != 10 {
                self.line(mask, || format!("MSI (c): Installer message {kind:#010x}."));
            }
        }
    }
    pub(super) fn opened(&self, h: MSIHANDLE, ui: u32) {
        self.line(INFO, || "MSI (c): Session opened.".to_owned());
        self.line(COMMON, || format!("MSI (c): UI level {}.", ui & 7));
        self.line(DEBUG, || format!("MSI (c): Created session handle {h}."));
    }
    pub(super) fn completed(&self, status: u32) {
        if status != ERROR_SUCCESS {
            let category = match status {
                112 => DISK, // ERROR_DISK_FULL
                ERROR_OUTOFMEMORY => 1,
                _ => 0,
            };
            self.line(ERROR | category, || {
                format!("MSI (c): Action failed with error {status}.")
            });
        }
        self.line(DATA, || format!("MSI (c): Action returned {status}."));
    }
}

pub(super) fn action(h: MSIHANDLE, name: &str) -> Option<Arc<Log>> {
    let log = {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get(&h) else {
            return None;
        };
        inst.log.clone()?
    };
    let mask = if name == "ResolveSource" {
        START | SOURCE
    } else {
        START
    };
    log.line(mask, || {
        let name = if !name.is_empty()
            && name.len() <= 72
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'))
        {
            name
        } else {
            "<invalid identifier>"
        };
        format!("Action start: {name}.")
    });
    Some(log)
}

#[cfg(test)]
mod tests;
