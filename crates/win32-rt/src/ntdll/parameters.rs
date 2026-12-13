//! Caller-owned RTL_USER_PROCESS_PARAMETERS blocks and the PEB fast lock.
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{env.c,tests/env.c} and include/winternl.h.
//! Copyright (C) 1996, 1998 Alexandre Julliard, 2003 Eric Pouech and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::kernel32::memory::inaccessible;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::{heap, path, process, sync, teb, types::NTSTATUS};
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null, null_mut};

// Win64 RTL_USER_PROCESS_PARAMETERS through LoaderThreads. The eight
// UNICODE_STRINGs are stored in this order in the allocation's payload.
const HEADER: usize = 0x410;
const FLAGS: usize = 8;
const CONSOLE_FLAGS: usize = 0x18;
const STRINGS: [usize; 8] = [0x38, 0x50, 0x60, 0x70, 0xb0, 0xc0, 0xd0, 0xe0];
const ENVIRONMENT: usize = 0x80;
const ENVIRONMENT_SIZE: usize = 0x3f0;
const NORMALIZED: u32 = 1;
const DIRECTORY_BYTES: u16 = 260 * 2;
const STATUS_NAME_TOO_LONG: NTSTATUS = 0xc000_0106u32 as i32;

const _: () = assert!(size_of::<UNICODE_STRING>() == 16 && offset_of!(UNICODE_STRING, buf) == 8);

unsafe fn fast_peb_lock() -> *mut sync::CriticalSection {
    teb::field(teb::peb(), teb::peb_off::FAST_PEB_LOCK)
}

pub unsafe extern "win64" fn RtlAcquirePebLock() {
    sync::EnterCriticalSection(fast_peb_lock());
}

pub unsafe extern "win64" fn RtlReleasePebLock() {
    let lock = fast_peb_lock();
    if sync::is_cs_locked_by_thread(lock, teb::thread_id() as usize) {
        sync::LeaveCriticalSection(lock);
    }
}

unsafe fn console_flags() -> Result<u32, NTSTATUS> {
    RtlAcquirePebLock();
    let current: *mut u8 = teb::field(teb::peb(), teb::peb_off::PROCESS_PARAMETERS);
    let result = if current.is_null() {
        Ok(0)
    } else if inaccessible(current as usize, CONSOLE_FLAGS + 4, false).is_some() {
        Err(STATUS_ACCESS_VIOLATION)
    } else {
        Ok(current.add(CONSOLE_FLAGS).cast::<u32>().read_unaligned())
    };
    RtlReleasePebLock();
    result
}

unsafe fn rebase(params: *mut u8, normalized: bool) -> *mut u8 {
    // Only the eight Buffer fields change. Environment is an absolute
    // pointer in both representations, even though its storage is inline.
    let prefix = STRINGS[7] + size_of::<UNICODE_STRING>();
    if params.is_null() || inaccessible(params as usize, prefix, false).is_some() {
        return null_mut();
    }
    let flags = params.add(FLAGS).cast::<u32>();
    let old = flags.read_unaligned();
    if (old & NORMALIZED != 0) == normalized {
        return params;
    }
    if inaccessible(params as usize, prefix, true).is_some() {
        return null_mut();
    }
    for offset in STRINGS {
        let slot = params.add(offset + 8).cast::<usize>();
        let value = slot.read_unaligned();
        if value != 0 {
            // Match UINT_PTR arithmetic for caller-built blocks containing
            // negative relative offsets. No target is dereferenced here.
            slot.write_unaligned(if normalized {
                value.wrapping_add(params as usize)
            } else {
                value.wrapping_sub(params as usize)
            });
        }
    }
    flags.write_unaligned(old ^ NORMALIZED);
    params
}

pub unsafe extern "win64" fn RtlNormalizeProcessParams(params: *mut u8) -> *mut u8 {
    rebase(params, true)
}

pub unsafe extern "win64" fn RtlDeNormalizeProcessParams(params: *mut u8) -> *mut u8 {
    rebase(params, false)
}

#[derive(Clone, Copy)]
struct Source {
    bytes: *const u8,
    length: u16,
    maximum: u16,
}

impl Source {
    const ABSENT: Self = Self {
        bytes: null(),
        length: 0,
        maximum: 0,
    };
    const EMPTY: Self = Self {
        maximum: 2,
        ..Self::ABSENT
    };

    unsafe fn load(desc: *const UNICODE_STRING, fallback: Self) -> Result<Self, NTSTATUS> {
        if desc.is_null() {
            return Ok(fallback);
        }
        if inaccessible(desc as usize, size_of::<UNICODE_STRING>(), false).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        let data = desc.read_unaligned();
        if data.len > data.max || (data.len != 0 && data.buf.is_null()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if inaccessible(data.buf as usize, data.len as usize, false).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        // RuntimeInfo carries STARTUPINFO.lpReserved2 and may contain an
        // odd number of bytes. Preserve counted data without transcoding.
        Ok(Self {
            bytes: data.buf.cast(),
            length: data.len,
            maximum: data.max,
        })
    }

    fn space(self) -> usize {
        (self.maximum as usize).next_multiple_of(size_of::<usize>())
    }
}

// An empty environment is one zero WCHAR. Otherwise the last terminated
// row is followed by another zero. Probe each guest page before scanning,
// including a WCHAR split across a page boundary by an odd base address.
unsafe fn environment_bytes(env: *const u16) -> Result<usize, NTSTATUS> {
    let mut units = 0;
    let mut after_nul = true;
    while units < DEFAULT_MAX_STR_LEN {
        let p = env.wrapping_add(units);
        let page_left = 0x1000 - (p as usize & 0xfff);
        let chunk = (page_left / 2).max(1).min(DEFAULT_MAX_STR_LEN - units);
        if inaccessible(p as usize, chunk * 2, false).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        for i in 0..chunk {
            let zero = p.add(i).read_unaligned() == 0;
            if after_nul && zero {
                return Ok((units + i + 1) * 2);
            }
            after_nul = zero;
        }
        units += chunk;
    }
    Err(STATUS_INVALID_PARAMETER)
}

unsafe fn create(
    descriptors: [*const UNICODE_STRING; 8],
    environment: *const u16,
    flags: u32,
) -> Result<*mut u8, NTSTATUS> {
    let [directory, dll, image, command, title, desktop, shell, runtime] = descriptors;
    if image.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if flags & !NORMALIZED != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    // The loader's PEB holds startup snapshots. The live guest path and
    // environment stores also reflect later SetCurrentDirectory and
    // SetEnvironmentVariable calls. Keep the snapshots alive until copied.
    let cwd;
    let mut dir = if directory.is_null() {
        let current = path::cwd();
        cwd = current
            .trim_end_matches('\\')
            .encode_utf16()
            .chain(std::iter::once(b'\\' as u16))
            .collect::<Vec<_>>();
        if cwd.len() > DIRECTORY_BYTES as usize / 2 {
            return Err(STATUS_NAME_TOO_LONG);
        }
        Source {
            bytes: cwd.as_ptr().cast(),
            length: (cwd.len() * 2) as u16,
            maximum: DIRECTORY_BYTES,
        }
    } else {
        Source::load(directory, Source::ABSENT)?
    };
    if dir.length > DIRECTORY_BYTES {
        return Err(STATUS_NAME_TOO_LONG);
    }
    dir.maximum = DIRECTORY_BYTES;
    let image = Source::load(image, Source::ABSENT)?;
    let fields = [
        dir,
        Source::load(dll, Source::ABSENT)?,
        image,
        Source::load(command, image)?,
        Source::load(title, Source::EMPTY)?,
        Source::load(desktop, Source::EMPTY)?,
        Source::load(shell, Source::EMPTY)?,
        Source::load(runtime, Source::ABSENT)?,
    ];
    let snapshot;
    let (env, env_bytes) = if environment.is_null() {
        snapshot = process::environment_units();
        (
            snapshot.as_ptr(),
            std::mem::size_of_val(snapshot.as_slice()),
        )
    } else {
        (environment, environment_bytes(environment)?)
    };
    let env_space = env_bytes
        .checked_next_multiple_of(8)
        .ok_or(STATUS_NO_MEMORY)?;
    let size = fields
        .iter()
        .try_fold(HEADER, |n, field| n.checked_add(field.space()))
        .ok_or(STATUS_NO_MEMORY)?;
    let total = size.checked_add(env_space).ok_or(STATUS_NO_MEMORY)?;
    let size32 = u32::try_from(size).map_err(|_| STATUS_NO_MEMORY)?;
    let console = console_flags()?;
    let params =
        heap::alloc_with_flags(heap::process_heap(), total, heap::HEAP_ZERO_MEMORY)?.cast::<u8>();

    // AllocationSize and Size exclude the separately counted environment.
    params.cast::<u32>().write_unaligned(size32);
    params.add(4).cast::<u32>().write_unaligned(size32);
    params.add(FLAGS).cast::<u32>().write_unaligned(flags);
    params
        .add(CONSOLE_FLAGS)
        .cast::<u32>()
        .write_unaligned(console);
    let mut cursor = HEADER;
    for (offset, field) in STRINGS.into_iter().zip(fields) {
        if field.maximum == 0 {
            continue;
        }
        let desc = params.add(offset);
        desc.cast::<u16>().write_unaligned(field.length);
        desc.add(2).cast::<u16>().write_unaligned(field.maximum);
        let data = params.add(cursor);
        let buffer = if flags & NORMALIZED != 0 {
            data as usize
        } else {
            cursor
        };
        desc.add(8).cast::<usize>().write_unaligned(buffer);
        if field.length != 0 {
            copy_nonoverlapping(field.bytes, data, field.length as usize);
        }
        cursor += field.space();
    }
    let env_out = params.add(size);
    copy_nonoverlapping(env.cast::<u8>(), env_out, env_bytes);
    params
        .add(ENVIRONMENT)
        .cast::<*mut u8>()
        .write_unaligned(env_out);
    params
        .add(ENVIRONMENT_SIZE)
        .cast::<usize>()
        .write_unaligned(env_space);
    Ok(params)
}

pub unsafe extern "win64" fn RtlCreateProcessParametersEx(
    result: *mut *mut u8,
    image: *const UNICODE_STRING,
    dll: *const UNICODE_STRING,
    directory: *const UNICODE_STRING,
    command: *const UNICODE_STRING,
    environment: *const u16,
    title: *const UNICODE_STRING,
    desktop: *const UNICODE_STRING,
    shell: *const UNICODE_STRING,
    runtime: *const UNICODE_STRING,
    flags: u32,
) -> NTSTATUS {
    if result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if inaccessible(result as usize, size_of::<*mut u8>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let fields = [
        directory, dll, image, command, title, desktop, shell, runtime,
    ];
    match create(fields, environment, flags) {
        Ok(params) => {
            result.write_unaligned(params);
            STATUS_SUCCESS
        }
        Err(status) => {
            if status == STATUS_NO_MEMORY {
                result.write_unaligned(null_mut());
            }
            status
        }
    }
}

pub unsafe extern "win64" fn RtlCreateProcessParameters(
    result: *mut *mut u8,
    image: *const UNICODE_STRING,
    dll: *const UNICODE_STRING,
    directory: *const UNICODE_STRING,
    command: *const UNICODE_STRING,
    environment: *const u16,
    title: *const UNICODE_STRING,
    desktop: *const UNICODE_STRING,
    shell: *const UNICODE_STRING,
    runtime: *const UNICODE_STRING,
) -> NTSTATUS {
    RtlCreateProcessParametersEx(
        result,
        image,
        dll,
        directory,
        command,
        environment,
        title,
        desktop,
        shell,
        runtime,
        0,
    )
}

pub unsafe extern "win64" fn RtlDestroyProcessParameters(params: *mut u8) {
    // The environment and all string storage belong to this one allocation.
    heap::free_in(heap::process_heap(), 0, params.cast());
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn descriptor(p: *mut u8, offset: usize) -> UNICODE_STRING {
        p.add(offset).cast::<UNICODE_STRING>().read_unaligned()
    }

    unsafe fn read_word(p: *mut u8, offset: usize) -> usize {
        p.add(offset).cast::<usize>().read_unaligned()
    }

    unsafe fn read_dword(p: *mut u8, offset: usize) -> u32 {
        p.add(offset).cast::<u32>().read_unaligned()
    }

    #[test]
    fn default_parameters_copy_image_and_live_guest_defaults_as_relative_strings() {
        unsafe {
            let mut image = [0x41u16, 0, 0x42];
            let source = UNICODE_STRING {
                len: 6,
                max: 8,
                buf: image.as_mut_ptr(),
            };
            let mut p = null_mut();
            assert_eq!(
                RtlCreateProcessParameters(
                    &mut p,
                    &source,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null()
                ),
                STATUS_SUCCESS
            );
            image.fill(0);
            let size = 0x410 + 520 + 2 * 8 + 3 * 8;
            assert_eq!(read_dword(p, 0), size as u32);
            assert_eq!(read_dword(p, 4), size as u32);
            assert_eq!(read_dword(p, 8), 0);
            assert_eq!(read_word(p, 0x40), 0x410);
            assert_eq!(read_word(p, 0x58), 0);
            assert_eq!(read_word(p, 0x68), 0x410 + 520);
            assert_eq!(read_word(p, 0x78), 0x410 + 520 + 8);
            assert_eq!(read_word(p, 0xe8), 0);
            let env = process::environment_units();
            let env_size = (env.len() * 2).next_multiple_of(8);
            assert_eq!(read_word(p, 0x3f0), env_size);
            assert_eq!(read_word(p, 0x80), p.add(size) as usize);
            assert_eq!(heap::size(p.cast()), Some(size + env_size));
            for (i, &unit) in env.iter().enumerate() {
                assert_eq!(p.add(size).cast::<u16>().add(i).read_unaligned(), unit);
            }
            assert_eq!(RtlNormalizeProcessParams(p), p);
            let dir = descriptor(p, 0x38);
            assert_eq!(dir.max, 520);
            let expected = format!("{}\\", path::cwd().trim_end_matches('\\'));
            assert_eq!(dir.len as usize, expected.encode_utf16().count() * 2);
            for (i, unit) in expected.encode_utf16().enumerate() {
                assert_eq!(dir.buf.add(i).read_unaligned(), unit);
            }
            for at in [0x60, 0x70] {
                let d = descriptor(p, at);
                assert_eq!((d.len, d.max), (6, 8));
                assert_eq!(d.buf.read_unaligned(), 0x41);
                assert_eq!(d.buf.add(2).read_unaligned(), 0x42);
                assert_eq!(d.buf.add(3).read_unaligned(), 0);
            }
            for at in [0xb0, 0xc0, 0xd0] {
                let d = descriptor(p, at);
                assert_eq!((d.len, d.max), (0, 2));
                assert_eq!(d.buf.read_unaligned(), 0);
            }
            assert_eq!(read_word(p, 0x80), p.add(size) as usize);
            RtlDestroyProcessParameters(p);
        }
    }

    #[test]
    fn normalized_inputs_copy_binary_runtime_and_environment_across_a_page_edge() {
        unsafe {
            let mut source = [0xaau8, 0x58, 0, 0x33, 0];
            let mut unaligned = [0u8; 17];
            let text = unaligned.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            text.write_unaligned(UNICODE_STRING {
                len: 2,
                max: 10,
                buf: source.as_mut_ptr().add(1).cast(),
            });
            let binary = UNICODE_STRING {
                len: 3,
                max: 3,
                buf: source.as_mut_ptr().add(1).cast(),
            };
            let mut raw = [0xccu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut block = vec![0xddu8; 0x1100];
            let env = block
                .as_mut_ptr()
                .add(0xfff - (block.as_ptr() as usize & 0xfff));
            let data = b"A\0=\0Z\0\0\0B\0=\0Y\0\0\0\0\0";
            copy_nonoverlapping(data.as_ptr(), env, data.len());
            assert_eq!(
                RtlCreateProcessParametersEx(
                    out,
                    text,
                    text,
                    text,
                    text,
                    env.cast(),
                    text,
                    text,
                    text,
                    &binary,
                    1
                ),
                STATUS_SUCCESS
            );
            source.fill(0);
            block.fill(0);
            let p = out.read_unaligned();
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            assert_eq!(read_dword(p, 8), 1);
            let mut next = 0x410;
            for off in [0x38, 0x50, 0x60, 0x70, 0xb0, 0xc0, 0xd0] {
                let d = descriptor(p, off);
                assert_eq!(d.buf.cast::<u8>(), p.add(next));
                assert_eq!(d.len, 2);
                assert_eq!(d.max, if off == 0x38 { 520 } else { 10 });
                assert_eq!(d.buf.read_unaligned(), 0x58);
                assert_eq!(d.buf.add(1).read_unaligned(), 0);
                next += if off == 0x38 { 520 } else { 16 };
            }
            let runtime = descriptor(p, 0xe0);
            assert_eq!((runtime.len, runtime.max), (3, 3));
            assert_eq!(runtime.buf.cast::<u8>(), p.add(next));
            assert_eq!(
                std::slice::from_raw_parts(p.add(next), 4),
                &[0x58, 0, 0x33, 0]
            );
            let size = next + 8;
            assert_eq!(read_dword(p, 4) as usize, size);
            assert_eq!(read_word(p, 0x80), p.add(size) as usize);
            assert_eq!(read_word(p, 0x3f0), 24);
            assert_eq!(std::slice::from_raw_parts(p.add(size), data.len()), data);
            assert_eq!(std::slice::from_raw_parts(p.add(size + 18), 6), &[0; 6]);
            assert_eq!(RtlDeNormalizeProcessParams(p), p);
            assert_eq!(read_word(p, 0xe8), next);
            assert_eq!(read_word(p, 0x80), p.add(size) as usize);
            RtlDestroyProcessParameters(p);
        }
    }

    #[test]
    fn rebasing_only_touches_nonzero_string_pointers_and_the_normalization_bit() {
        unsafe {
            let mut raw = [0u8; 0xf2];
            let p = raw.as_mut_ptr().add(1);
            p.add(8).cast::<u32>().write_unaligned(0x4001);
            p.add(0x78)
                .cast::<usize>()
                .write_unaligned(p.sub(1) as usize);
            p.add(0x80).cast::<usize>().write_unaligned(0x5678);
            for _ in 0..2 {
                assert_eq!(RtlDeNormalizeProcessParams(p), p);
                assert_eq!(read_dword(p, 8), 0x4000);
                assert_eq!(read_word(p, 0x78), usize::MAX);
            }
            for _ in 0..2 {
                assert_eq!(RtlNormalizeProcessParams(p), p);
                assert_eq!(read_dword(p, 8), 0x4001);
                assert_eq!(read_word(p, 0x78), p.sub(1) as usize);
            }
            assert_eq!(read_word(p, 0x80), 0x5678);
            assert_eq!(read_word(p, 0xe8), 0);
            assert!(RtlNormalizeProcessParams(null_mut()).is_null());
            assert!(RtlDeNormalizeProcessParams(null_mut()).is_null());
        }
    }

    #[test]
    fn invalid_parameters_fail_before_publishing_a_block() {
        unsafe {
            let mut inputs = [0u16; 261];
            let empty = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            let malformed = UNICODE_STRING {
                len: 4,
                max: 2,
                buf: inputs.as_mut_ptr(),
            };
            let long_dir = UNICODE_STRING {
                len: 522,
                max: 522,
                buf: inputs.as_mut_ptr(),
            };
            let sentinel = inputs.as_mut_ptr().cast::<u8>();
            let mut out = sentinel;
            let mut attempt = |image, dir, env, flags| {
                RtlCreateProcessParametersEx(
                    &mut out,
                    image,
                    null(),
                    dir,
                    null(),
                    env,
                    null(),
                    null(),
                    null(),
                    null(),
                    flags,
                )
            };
            assert_eq!(attempt(null(), null(), null(), 0), STATUS_INVALID_PARAMETER);
            assert_eq!(
                attempt(&malformed, null(), null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(attempt(&empty, &long_dir, null(), 0), STATUS_NAME_TOO_LONG);
            assert_eq!(attempt(&empty, null(), null(), 2), STATUS_NOT_SUPPORTED);
            assert_eq!(
                attempt(&empty, null(), usize::MAX as *const u16, 0),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(out, sentinel);
            let missing_nul = vec![1u16; DEFAULT_MAX_STR_LEN];
            assert_eq!(
                environment_bytes(missing_nul.as_ptr()),
                Err(STATUS_INVALID_PARAMETER)
            );
            assert_eq!(environment_bytes([0].as_ptr()), Ok(2));
            RtlDestroyProcessParameters(null_mut());
        }
    }

    #[test]
    fn peb_lock_is_the_shared_recursive_critical_section() {
        unsafe {
            let lock: *mut sync::CriticalSection =
                teb::field(teb::peb(), teb::peb_off::FAST_PEB_LOCK);
            let tid = teb::thread_id() as usize;
            assert!(!sync::is_cs_locked_by_thread(lock, tid));
            RtlAcquirePebLock();
            RtlAcquirePebLock();
            let nested = console_flags();
            RtlReleasePebLock();
            let still_owned = sync::is_cs_locked_by_thread(lock, tid);
            RtlReleasePebLock();
            assert!(nested.is_ok());
            assert!(still_owned);
            assert!(!sync::is_cs_locked_by_thread(lock, tid));
        }
    }

    #[test]
    fn process_parameter_exports_match_their_win64_signatures() {
        type Str = *const UNICODE_STRING;
        macro_rules! handler {
            ($name:ident, ($($arg:ty),*) -> $result:ty) => {{
                type Handler = unsafe extern "win64" fn($($arg),*) -> $result;
                let _: Handler = $name;
                let name = stringify!($name);
                let entry = super::super::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert!(!entry.ptr.0.is_null());
                assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0), "{name}");
                std::mem::transmute::<*const (), Handler>(entry.ptr.0)
            }};
        }
        unsafe {
            let acquire = handler!(RtlAcquirePebLock, () -> ());
            let release = handler!(RtlReleasePebLock, () -> ());
            let lock = fast_peb_lock();
            let tid = teb::thread_id() as usize;
            acquire();
            let held = sync::is_cs_locked_by_thread(lock, tid);
            release();
            assert!(held && !sync::is_cs_locked_by_thread(lock, tid));

            let create = handler!(RtlCreateProcessParameters, (*mut *mut u8, Str, Str, Str, Str, *const u16, Str, Str, Str, Str) -> NTSTATUS);
            let create_ex = handler!(RtlCreateProcessParametersEx, (*mut *mut u8, Str, Str, Str, Str, *const u16, Str, Str, Str, Str, u32) -> NTSTATUS);
            let normalize = handler!(RtlNormalizeProcessParams, (*mut u8) -> *mut u8);
            let relative = handler!(RtlDeNormalizeProcessParams, (*mut u8) -> *mut u8);
            let destroy = handler!(RtlDestroyProcessParameters, (*mut u8) -> ());
            let mut data = [0x61u16, 0x62, 0];
            let image = UNICODE_STRING {
                len: 4,
                max: 6,
                buf: data.as_mut_ptr(),
            };
            let env = [0u16];
            let mut p = null_mut();
            assert_eq!(
                create(
                    &mut p,
                    &image,
                    null(),
                    &image,
                    null(),
                    env.as_ptr(),
                    null(),
                    null(),
                    null(),
                    null()
                ),
                STATUS_SUCCESS
            );
            assert!(!p.is_null());
            assert_eq!(read_dword(p, FLAGS), 0);
            let offset = read_word(p, 0x68);
            assert_eq!(offset, HEADER + DIRECTORY_BYTES as usize);
            assert_eq!(normalize(p), p);
            assert_eq!(read_word(p, 0x68), p.add(offset) as usize);
            assert_eq!(relative(p), p);
            assert_eq!(read_word(p, 0x68), offset);
            destroy(p);

            p = null_mut();
            assert_eq!(
                create_ex(
                    &mut p,
                    &image,
                    null(),
                    &image,
                    null(),
                    env.as_ptr(),
                    null(),
                    null(),
                    null(),
                    null(),
                    NORMALIZED
                ),
                STATUS_SUCCESS
            );
            assert!(!p.is_null());
            assert_eq!(read_dword(p, FLAGS), NORMALIZED);
            assert_eq!(read_word(p, 0x68), p.add(offset) as usize);
            destroy(p);
        }
    }
}
