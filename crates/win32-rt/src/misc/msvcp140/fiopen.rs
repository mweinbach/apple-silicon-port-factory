// Adapted from Wine 12.0-rc2 dlls/msvcp90/{ios.c,msvcp90.h}.
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Translation between the C++ openmode bits and CRT descriptor flags.
//! The real open enforces _Nocreate and _Noreplace so a failed exclusive
//! open cannot truncate an existing file after a separate existence check.

use crate::ucrt::stdio::{
    self, FILE, O_APPEND, O_BINARY, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
};
use std::ffi::c_char;
use std::ptr;

const END: i32 = 4;
const BINARY: i32 = 0x20;
const NO_CREATE: i32 = 0x40;
const NO_REPLACE: i32 = 0x80;
const DENY_NONE: i32 = 0x40;

struct Mode {
    open: i32,
    stream: [u8; 4],
}

fn translate(mode: i32) -> Option<Mode> {
    let (mut open, first, update) = match mode & !(END | BINARY | NO_CREATE | NO_REPLACE) {
        0x01 => (O_RDONLY, b'r', false),
        0x02 | 0x12 => (O_WRONLY | O_CREAT | O_TRUNC, b'w', false),
        0x03 => (O_RDWR, b'r', true),
        0x13 => (O_RDWR | O_CREAT | O_TRUNC, b'w', true),
        0x08 | 0x0a => (O_WRONLY | O_CREAT | O_APPEND, b'a', false),
        0x09 | 0x0b => (O_RDWR | O_CREAT | O_APPEND, b'a', true),
        _ => return None,
    };
    if mode & NO_REPLACE != 0 && open & 3 != O_RDONLY {
        if mode & NO_CREATE != 0 || open & O_CREAT == 0 {
            return None;
        }
        open |= O_EXCL;
    }
    if mode & NO_CREATE != 0 {
        open &= !O_CREAT;
    }
    let mut stream = [first, 0, 0, 0];
    if update {
        stream[1] = b'+';
    }
    if mode & BINARY != 0 {
        open |= O_BINARY;
        stream[1 + usize::from(update)] = b'b';
    }
    Some(Mode { open, stream })
}

unsafe fn open(mode: i32, start: impl FnOnce(i32) -> i32) -> *mut FILE {
    let Some(opts) = translate(mode) else {
        return ptr::null_mut();
    };
    let fd = start(opts.open);
    if fd < 0 {
        return ptr::null_mut();
    }
    let stream = stdio::_fdopen(fd, opts.stream.as_ptr());
    if stream.is_null() {
        stdio::_close(fd);
    } else if mode & END != 0 && stdio::fseek(stream, 0, 2) != 0 {
        stdio::fclose(stream);
        return ptr::null_mut();
    }
    stream
}

pub(in crate::misc) unsafe extern "win64" fn narrow(
    name: *const c_char,
    mode: i32,
    share: i32,
) -> *mut FILE {
    open(mode, |flags| {
        stdio::_sopen(name.cast(), flags, share, 0x180)
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide(
    name: *const u16,
    mode: i32,
    share: i32,
) -> *mut FILE {
    open(mode, |flags| stdio::_wsopen(name, flags, share, 0x180))
}

pub(in crate::misc) unsafe extern "win64" fn vc6(name: *const c_char, mode: i32) -> *mut FILE {
    narrow(name, mode, DENY_NONE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::errno;
    use std::ffi::CString;

    #[test]
    fn crt_open_modes_reject_undefined_combinations_before_open() {
        for mode in 0..32 {
            assert_eq!(
                translate(mode).is_some(),
                matches!(mode & !END, 1 | 2 | 3 | 8..=11 | 18 | 19)
            );
        }
        for invalid in [0x100, 0xc2, 0x83, -1] {
            assert!(translate(invalid).is_none());
        }
        let update = translate(0x13 | BINARY | NO_CREATE).unwrap();
        assert_eq!(update.open, O_RDWR | O_TRUNC | O_BINARY);
        assert_eq!(&update.stream, b"w+b\0");
    }

    #[test]
    fn registrations_preserve_data_across_exclusive_append_update_and_seek() {
        const A: &str = "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z";
        const W: &str = "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z";
        const G: &str = "?_Fiopen@std@@YAPEAU_iobuf@@PEBGHH@Z";
        type Ansi = unsafe extern "win64" fn(*const c_char, i32, i32) -> *mut FILE;
        type Wide = unsafe extern "win64" fn(*const u16, i32, i32) -> *mut FILE;
        let saved = errno::get();
        let dir =
            std::env::temp_dir().join(format!("rt-msvcp-open-{}-{}", std::process::id(), unsafe {
                libc::arc4random()
            }));
        std::fs::create_dir(&dir).unwrap();
        let mount = crate::path::tests::scoped_mount_for_test(r"Q:\MsvcpOpen", &dir);
        for (i, table) in [
            super::super::EXTRA_EXPORTS,
            crate::misc::msvcp_win::EXTRA_EXPORTS,
            crate::misc::msvcp80::EXTRA_EXPORTS,
            crate::misc::msvcp90::EXTRA_EXPORTS,
            crate::misc::msvcp100::EXTRA_EXPORTS,
            crate::misc::msvcp110::EXTRA_EXPORTS,
            crate::misc::msvcp120::EXTRA_EXPORTS,
        ]
        .into_iter()
        .enumerate()
        {
            unsafe {
                let resolve = |name| table.iter().find(|e| e.name == name).unwrap().ptr.0;
                let ansi: Ansi = std::mem::transmute(resolve(A));
                let wide: Wide = std::mem::transmute(resolve(W));
                let short: Wide = std::mem::transmute(resolve(G));
                let path = format!(r"Q:\MsvcpOpen\{i}.dat");
                let p = CString::new(path.as_str()).unwrap();
                let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
                assert!(ansi(p.as_ptr(), 2 | NO_CREATE, DENY_NONE).is_null());
                let f = ansi(p.as_ptr(), 2 | BINARY | NO_REPLACE, DENY_NONE);
                assert!(!f.is_null());
                assert_eq!(stdio::fputc(65, f), 65);
                assert_eq!(stdio::fclose(f), 0);
                assert!(wide(units.as_ptr(), 2 | NO_REPLACE, DENY_NONE).is_null());
                let reader = ansi(p.as_ptr(), 1 | BINARY, 0x20);
                assert!(!reader.is_null());
                assert!(wide(units.as_ptr(), 2 | BINARY, DENY_NONE).is_null());
                assert_eq!(errno::get(), 13);
                assert_eq!(stdio::fgetc(reader), 65);
                assert_eq!(stdio::fclose(reader), 0);
                let f = short(units.as_ptr(), 8 | BINARY, DENY_NONE);
                assert!(!f.is_null());
                assert_eq!(stdio::fputc(66, f), 66);
                assert_eq!(stdio::fclose(f), 0);
                let f = wide(units.as_ptr(), 3 | END | BINARY, DENY_NONE);
                assert!(!f.is_null());
                assert_eq!(stdio::ftell(f), 2);
                assert_eq!(stdio::fseek(f, 0, 0), 0);
                assert_eq!(stdio::fgetc(f), 65);
                assert_eq!(stdio::fgetc(f), 66);
                assert_eq!(stdio::fclose(f), 0);
            }
        }
        drop(mount);
        std::fs::remove_dir_all(dir).unwrap();
        errno::set(saved);
    }
}
