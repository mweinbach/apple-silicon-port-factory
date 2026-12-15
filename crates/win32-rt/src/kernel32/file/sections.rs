//! Mapping access masks and backing checks. Adapted from Wine 12.0-rc2
//! dlls/kernelbase/{sync,memory}.c, dlls/ntdll/unix/sync.c and
//! server/mapping.c. Copyright 1996-1998 Marcus Meissner,
//! 1997-1999 Alexandre Julliard, 1999-2000 Juergen Schmied,
//! 2003 Eric Pouech. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const SECTION_QUERY: u32 = 1;
const SECTION_ALL_ACCESS: u32 = 0x000f_001f;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const STANDARD_RIGHTS_REQUIRED: u32 = 0x000f_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const SEC_COMMIT: u32 = 0x0800_0000;
const SEC_RESERVE: u32 = 0x0400_0000;

pub(crate) fn normalized_access(mut access: u32) -> u32 {
    if access & (GENERIC_ALL | MAXIMUM_ALLOWED) != 0 {
        access |= SECTION_ALL_ACCESS;
    }
    if access & GENERIC_READ != 0 {
        access |= READ_CONTROL | SECTION_QUERY | FILE_MAP_READ;
    }
    if access & GENERIC_WRITE != 0 {
        access |= READ_CONTROL | FILE_MAP_WRITE;
    }
    if access & GENERIC_EXECUTE != 0 {
        access |= READ_CONTROL | SECTION_MAP_EXECUTE;
    }
    access & !(GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | MAXIMUM_ALLOWED)
}

pub(super) fn create_access(protect: u32) -> Option<u32> {
    let data = match protect & 0xff {
        0x02 | 0x08 => FILE_MAP_READ,
        0x04 => FILE_MAP_READ | FILE_MAP_WRITE,
        0x20 | 0x80 => FILE_MAP_READ | SECTION_MAP_EXECUTE,
        0x40 => FILE_MAP_READ | FILE_MAP_WRITE | SECTION_MAP_EXECUTE,
        _ => return None,
    };
    Some(STANDARD_RIGHTS_REQUIRED | SECTION_QUERY | data)
}

pub(super) fn validate(protect: u32, pagefile: bool) -> Result<(), u32> {
    if !matches!(protect & 0xff, 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80)
        || protect & 0x007f_ff00 != 0
        || protect & (SEC_COMMIT | SEC_RESERVE) == SEC_COMMIT | SEC_RESERVE
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    match protect & !0xff {
        0 | SEC_COMMIT => Ok(()),
        SEC_RESERVE if !pagefile => Ok(()),
        // A raw data mapping cannot provide image layout, large pages
        // or deferred anonymous commitment.
        _ => {
            log::warn!(
                "CreateFileMapping unsupported section attributes {:#x}",
                protect & !0xff
            );
            Err(err::ERROR_NOT_SUPPORTED)
        }
    }
}

pub(super) fn check_backing(file: &FileObj, writable: bool) -> Result<(), u32> {
    if file.kind != FileKind::Disk
        || file.access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) == 0
        || writable
            && (file.is_protected_native()
                || file.access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA) == 0)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

/// The raw section represents the initial grant. A later open with a
/// different mask wraps the same underlying object. NT SECTION_QUERY
/// and Win32 FILE_MAP_COPY both have value 1, so only OpenFileMapping
/// translates that flag to SECTION_MAP_READ.
pub(crate) fn mapping_handle(section: Arc<dyn KObject>, access: u32, flags: u32) -> HANDLE {
    let Some(mapping) = section.as_any().downcast_ref::<MappingObj>() else {
        set_err(err::ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    };
    let access = normalized_access(access);
    if access == mapping.initial_access {
        handles::insert_with_flags(section, flags)
    } else {
        handles::insert_with_flags(Arc::new(MappingGrant { section, access }), flags)
    }
}

pub(crate) fn mapping_info(h: HANDLE) -> Option<(u64, u32, u32)> {
    const SEC_FILE: u32 = 0x0080_0000;
    MappingGrant::get(h).map(|m| {
        (
            m.size,
            m.access,
            if m.pagefile { SEC_COMMIT } else { SEC_FILE },
        )
    })
}

/// A runtime-owned alias of a guest pagefile section. The alias is never
/// registered as a guest view, so UnmapViewOfFile cannot retire or rebind
/// it while a provider is reading the header or tearing down the mapping.
pub(crate) struct SectionAlias {
    base: usize,
    len: usize,
}

impl MappingObj {
    pub(crate) fn writable_pagefile_alias(&self, len: usize) -> Result<SectionAlias, u32> {
        if !self.pagefile || !self.writable || self.exec {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if len == 0 || len as u64 > self.logical_size {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED, self.file.as_raw_fd(), 0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(errno_to_win32(last_errno()));
        }
        Ok(SectionAlias { base: p as usize, len })
    }
}

impl SectionAlias {
    pub(crate) fn read_word(&self, offset: usize) -> Option<u32> {
        if offset % 4 != 0 || offset.checked_add(4)? > self.len {
            return None;
        }
        let word = (self.base + offset) as *mut u32;
        Some(unsafe { std::sync::atomic::AtomicU32::from_ptr(word).load(Ordering::Acquire) })
    }

    #[cfg(test)]
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.base, self.len)
    }
}

impl Drop for SectionAlias {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.base as LPVOID, self.len); }
    }
}

const GRANULARITY: usize = 0x10000;
const ERROR_MAPPED_ALIGNMENT: u32 = 1132;

/// Wine dlls/ntdll/unix/virtual.c, NtMapViewOfSectionEx:
/// the base and file offset are allocation-granularity aligned. Explicit
/// alignment in an extended address requirement is invalid for views.
pub(super) unsafe fn map(
    mapping: &MappingObj,
    offset: u64,
    len: usize,
    at: usize,
    prot: i32,
    copy: bool,
    limits: crate::kernel32::memory::MemAddressRequirements,
) -> Result<LPVOID, u32> {
    let low = limits.lowest_starting_address;
    let high = limits.highest_ending_address;
    if limits.alignment != 0 || (at != 0 && (low != 0 || high != 0)) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if at % GRANULARITY != 0 || offset % GRANULARITY as u64 != 0 {
        return Err(ERROR_MAPPED_ALIGNMENT);
    }
    let flags = if copy {
        libc::MAP_PRIVATE
    } else {
        libc::MAP_SHARED
    };
    let map_at = |hint: usize| {
        libc::mmap(
            hint as LPVOID,
            len,
            prot,
            flags,
            mapping.file.as_raw_fd(),
            offset as i64,
        )
    };
    if at != 0 {
        // An occupied caller-supplied address must never be replaced.
        if at.checked_add(len).is_none() || at > 0x7fff_fffe_ffff {
            return Err(err::ERROR_INVALID_ADDRESS);
        }
        let p = map_at(at);
        if p == libc::MAP_FAILED {
            return Err(errno_to_win32(last_errno()));
        }
        if p as usize != at {
            libc::munmap(p, len);
            return Err(err::ERROR_INVALID_ADDRESS);
        }
        return Ok(p);
    }

    let span = len
        .checked_next_multiple_of(4096)
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let highest = if high != 0 { high } else { 0x7fff_fffe_ffff };
    let last = highest
        .checked_sub(span - 1)
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut hint = low;
    // Use an inaccessible anonymous reservation only to find an aligned
    // hint, then release it. A concurrent allocator can win that address.
    // Check what mmap actually returned and never use MAP_FIXED.
    for _ in 0..32 {
        if hint == 0 {
            let need = len
                .checked_add(GRANULARITY - 1)
                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            let reserve = libc::mmap(
                std::ptr::null_mut(),
                need,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            if reserve == libc::MAP_FAILED {
                return Err(errno_to_win32(last_errno()));
            }
            if libc::munmap(reserve, need) != 0 {
                return Err(errno_to_win32(last_errno()));
            }
            hint = (reserve as usize)
                .checked_next_multiple_of(GRANULARITY)
                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            if hint > last && high != 0 {
                hint = GRANULARITY;
            }
        }
        if hint > last {
            break;
        }
        let p = map_at(hint);
        if p == libc::MAP_FAILED {
            return Err(errno_to_win32(last_errno()));
        }
        let addr = p as usize;
        if addr != 0 && addr % GRANULARITY == 0 && (low..=last).contains(&addr) {
            return Ok(p);
        }
        if libc::munmap(p, len) != 0 {
            return Err(errno_to_win32(last_errno()));
        }
        if low == 0 && high == 0 {
            hint = 0;
        } else {
            hint = addr
                .max(hint)
                .checked_add(1)
                .and_then(|next| next.checked_next_multiple_of(GRANULARITY))
                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        }
    }
    Err(err::ERROR_NOT_ENOUGH_MEMORY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        query, MemAddressRequirements, MemExtendedParameter, PAGE_NOACCESS,
    };
    use std::ptr::{null, null_mut};

    #[test]
    fn mapping_backing_rights_are_checked_before_growth_or_shared_writes() {
        let dir = std::env::temp_dir().join(format!("port-mapping-rights-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\section-tests", &dir);
        let host = dir.join("data");
        std::fs::write(&host, [0x6du8; 4090]).unwrap();
        let name = to_wide_z(r"Q:\section-tests\data");
        unsafe {
            let metadata = CreateFileW(
                name.as_ptr(),
                0,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            let read = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            let rw = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            for handle in [metadata, read, rw] {
                assert_ne!(handle, INVALID_HANDLE_VALUE);
            }
            for prot in [2, 4, 8] {
                assert!(CreateFileMappingW(metadata, null_mut(), prot, 0, 0, null()).is_null());
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            }
            assert!(CreateFileMappingW(read, null_mut(), 4, 0, 4096, null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(CreateFileMappingW(rw, null_mut(), 8, 0, 4096, null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            for prot in [1, 3, 0x10, 0x104, SEC_COMMIT | SEC_RESERVE | 4] {
                assert!(CreateFileMappingW(rw, null_mut(), prot, 0, 4096, null()).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(std::fs::metadata(&host).unwrap().len(), 4090);
            for handle in [read, rw] {
                let section = CreateFileMappingW(handle, null_mut(), 8, 0, 0, null());
                assert!(!section.is_null());
                assert_eq!(
                    mapping_info(section),
                    Some((4090, 0x000f_0005, 0x0080_0000))
                );
                assert!(MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 0).is_null());
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                let p = MapViewOfFile(section, FILE_MAP_COPY, 0, 0, 0);
                assert!(!p.is_null());
                p.cast::<u8>().write(0x42);
                assert_eq!(p.cast::<u8>().read(), 0x42);
                assert_eq!(UnmapViewOfFile(p), TRUE);
                assert!(handles::close(section));
            }
            assert_eq!(std::fs::read(&host).unwrap(), vec![0x6d; 4090]);
            for h in [metadata, read, rw] {
                assert!(handles::close(h));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mapping2_desired_access_is_independent_of_backing_protection_and_named_reopens() {
        type Create = unsafe extern "win64" fn(
            HANDLE,
            LPVOID,
            u32,
            u32,
            u32,
            u64,
            LPCWSTR,
            LPVOID,
            u32,
        ) -> HANDLE;
        let create: Create = CreateFileMapping2;
        assert_eq!(
            crate::lookup("kernel32.dll", "CreateFileMapping2"),
            Some(create as *const ())
        );
        let name = to_wide_z(r"Local\Port-Map2-Grants");
        unsafe {
            let read = create(
                INVALID_HANDLE_VALUE,
                null_mut(),
                FILE_MAP_READ,
                4,
                SEC_COMMIT,
                4090,
                name.as_ptr(),
                null_mut(),
                0,
            );
            assert!(!read.is_null());
            assert_eq!(mapping_info(read), Some((4096, FILE_MAP_READ, SEC_COMMIT)));
            assert_eq!(mapping_size(read), Some(4090));
            assert!(MapViewOfFile(read, FILE_MAP_WRITE, 0, 0, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let query = create(
                INVALID_HANDLE_VALUE,
                null_mut(),
                SECTION_QUERY,
                4,
                0,
                4096,
                name.as_ptr(),
                null_mut(),
                0,
            );
            assert!(!query.is_null());
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(mapping_info(query), Some((4096, SECTION_QUERY, SEC_COMMIT)));
            assert_eq!(mapping_size(query), Some(4090));
            assert!(MapViewOfFile(query, FILE_MAP_READ, 0, 0, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let write =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 4096, name.as_ptr());
            assert!(!write.is_null());
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert!(Arc::ptr_eq(
                mapping_identity(&handles::get(read).unwrap()),
                mapping_identity(&handles::get(write).unwrap())
            ));
            let rw = MapViewOfFile(write, FILE_MAP_WRITE, 0, 0, 4096);
            let ro = MapViewOfFile(read, FILE_MAP_READ, 0, 0, 4096);
            assert!(!rw.is_null() && !ro.is_null());
            rw.cast::<u32>().write_unaligned(0x1234_5678);
            assert_eq!(ro.cast::<u32>().read_unaligned(), 0x1234_5678);
            assert_eq!(UnmapViewOfFile(rw), TRUE);
            assert_eq!(UnmapViewOfFile(ro), TRUE);
            for h in [read, query, write] {
                assert!(handles::close(h));
            }
            assert!(create(
                INVALID_HANDLE_VALUE,
                null_mut(),
                FILE_MAP_READ,
                4,
                SEC_COMMIT,
                4096,
                null(),
                null_mut(),
                1
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn views_use_allocation_granularity_and_unmap_accepts_interior_pointers() {
        unsafe {
            let section =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 0x30000, null());
            assert!(!section.is_null());
            let denied = MapViewOfFile(section, 0, 0, 0, 4096);
            assert!(!denied.is_null());
            assert_eq!(query(denied as usize).unwrap().protect, PAGE_NOACCESS);
            assert_eq!(UnmapViewOfFile(denied), TRUE);
            assert!(MapViewOfFile(section, FILE_MAP_READ, 0, 0x4000, 4096).is_null());
            assert_eq!(teb::last_error(), ERROR_MAPPED_ALIGNMENT);
            let mut pointers = Vec::new();
            for len in [1, 4090, 4096, 0x4000, 0x5555, 0x10000, 0x11111] {
                let p = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0x10000, len);
                assert!(!p.is_null());
                assert_eq!(p as usize % GRANULARITY, 0);
                assert!(MapViewOfFileEx(section, FILE_MAP_READ, 0, 0, 4096, p).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
                assert!(MapViewOfFileEx(
                    section,
                    FILE_MAP_READ,
                    0,
                    0,
                    4096,
                    p.cast::<u8>().add(1).cast()
                )
                .is_null());
                assert_eq!(teb::last_error(), ERROR_MAPPED_ALIGNMENT);
                pointers.push((p, len));
            }
            for (p, len) in pointers {
                assert_eq!(UnmapViewOfFile(p.cast::<u8>().add(len - 1).cast()), TRUE);
                assert_eq!(mapped_file_path_at(p as usize), None);
                assert_eq!(UnmapViewOfFile(p), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            }
            assert!(handles::close(section));
        }
    }

    #[test]
    fn extended_views_validate_unaligned_descriptors_and_address_limits() {
        unsafe {
            let section =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 0x20000, null());
            assert!(!section.is_null());
            let mut raw = [0xadu8; 58];
            let req = raw.as_mut_ptr().add(1).cast::<MemAddressRequirements>();
            let ext = raw.as_mut_ptr().add(25).cast::<MemExtendedParameter>();
            let options = MemExtendedParameter {
                ty_flags: 1,
                value: req as u64,
            };
            ext.write_unaligned(options);
            ext.add(1).write_unaligned(MemExtendedParameter {
                ty_flags: 2,
                value: 0,
            });
            req.write_unaligned(MemAddressRequirements {
                alignment: GRANULARITY,
                ..Default::default()
            });
            let create = |descriptor: *mut MemExtendedParameter, attrs| {
                CreateFileMapping2(
                    INVALID_HANDLE_VALUE,
                    null_mut(),
                    FILE_MAP_READ,
                    4,
                    attrs,
                    111,
                    null(),
                    descriptor.cast(),
                    1,
                )
            };
            assert!(create(ext, SEC_COMMIT).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(create(ext.add(1), SEC_RESERVE).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let numa = create(ext.add(1), SEC_COMMIT);
            assert_eq!(mapping_size(numa), Some(111));
            assert_eq!(mapping_info(numa), Some((4096, FILE_MAP_READ, SEC_COMMIT)));
            assert!(MapViewOfFile3(
                numa,
                handles::CURRENT_PROCESS,
                null_mut(),
                0,
                0,
                crate::kernel32::memory::MEM_REPLACE_PLACEHOLDER,
                2,
                null_mut(),
                0,
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(handles::close(numa));
            let map = |base| {
                MapViewOfFile3(
                    section,
                    handles::CURRENT_PROCESS,
                    base,
                    0,
                    4096,
                    0,
                    4,
                    ext.cast(),
                    2,
                )
            };
            assert!(map(null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            req.write_unaligned(MemAddressRequirements {
                lowest_starting_address: GRANULARITY,
                ..Default::default()
            });
            assert!(map(GRANULARITY as LPVOID).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            req.write_unaligned(MemAddressRequirements::default());
            let p = map(null_mut());
            assert!(!p.is_null());
            assert_eq!(p as usize % GRANULARITY, 0);
            assert_eq!(UnmapViewOfFile(p), TRUE);
            ext.add(1).write_unaligned(options);
            assert!(map(null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((raw[0], raw[57]), (0xad, 0xad));
            assert!(handles::close(section));
        }
    }
}
