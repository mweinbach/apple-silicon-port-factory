//! Guest page scatter/gather file I/O. Adapted from Wine 12.0-rc2,
//! dlls/kernelbase/file.c, dlls/ntdll/unix/file.c and the cases in
//! dlls/kernel32/tests/file.c (test_WriteFileGather).
//! Copyright 1993 John Burton and Erik Bos, 1996, 2004 Alexandre Julliard,
//! 2003 Eric Pouech, 2008 Jeff Zaroyko.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory::{
    guest_io_accessible, inaccessible, read_guest_io_bytes, write_guest_io_bytes,
};

// Guest SYSTEM_INFO.dwPageSize is 4 KiB even on hosts with 16 KiB pages.
const PAGE: usize = 0x1000;
const SECTOR: u32 = 512;
const REQUIRED_FLAGS: u32 = 0x6000_0000; // FILE_FLAG_{OVERLAPPED,NO_BUFFERING}
const INVALID: usize = 0xc000_000d;
const NOACCESS: usize = 0xc000_0005;
const NO_MEMORY: usize = 0xc000_0017;
const DENIED: usize = 0xc000_0022;
const DISK_FULL: usize = 0xc000_007f;

fn io_status(e: &std::io::Error) -> usize {
    match e.raw_os_error() {
        Some(libc::ENOSPC) | Some(libc::EDQUOT) => DISK_FULL,
        Some(libc::EFAULT) => NOACCESS,
        _ => win32_to_ntstatus(io_err(e)),
    }
}

/// Take an unaligned-safe snapshot of *all* FILE_SEGMENT_ELEMENT pointers
/// before changing the file or the first destination. A bad later segment
/// must not cause a partial transfer, and outputs can overlap the list.
unsafe fn page_list(segments: *const u64, bytes: usize, read: bool) -> Result<Vec<usize>, usize> {
    let n = bytes.div_ceil(PAGE);
    if !guest_io_accessible(segments as usize, n * 8, false) {
        return Err(NOACCESS);
    }
    let mut pages = Vec::new();
    pages.try_reserve_exact(n).map_err(|_| NO_MEMORY)?;
    for i in 0..n {
        let mut raw = [0u8; 8];
        read_guest_io_bytes(segments.add(i).cast(), &mut raw).map_err(|_| NOACCESS)?;
        let address = u64::from_le_bytes(raw) as usize;
        if address % PAGE != 0 {
            return Err(INVALID);
        }
        let length = PAGE.min(bytes - i * PAGE);
        if !guest_io_accessible(address, length, read) {
            return Err(NOACCESS);
        }
        pages.push(address);
    }
    Ok(pages)
}

/// The Win32 and NT wrappers own their respective IO_STATUS_BLOCK, event,
/// port and APC contracts. Err means no request was accepted. Ok contains
/// a terminal NTSTATUS and the number of bytes actually transferred.
pub(crate) unsafe fn scatter_gather_io(
    file: &FileObj,
    read: bool,
    segments: *const u64,
    count: u32,
    offset: u64,
) -> Result<(usize, usize), usize> {
    if file.kind != FileKind::Disk
        || file.flags & REQUIRED_FLAGS != REQUIRED_FLAGS
        || count % SECTOR != 0
        || (!read && count as usize % PAGE != 0)
        || offset % u64::from(SECTOR) != 0
        || offset > i64::MAX as u64 - u64::from(count)
    {
        return Err(INVALID);
    }
    let access = if read {
        GENERIC_READ | FILE_READ_DATA
    } else {
        GENERIC_WRITE | FILE_WRITE_DATA
    };
    if file.access & (GENERIC_ALL | access) == 0 {
        return Err(DENIED);
    }
    let metadata = file.file().metadata().map_err(|e| io_status(&e))?;
    if !metadata.is_file() {
        return Err(INVALID);
    }
    if !read
        && (file.is_protected_native()
            || attrs::validate_open_file(file.file(), &file.win_path, &metadata).is_err())
    {
        return Err(DENIED);
    }
    let bytes = count as usize;
    let _range = ranges::access(file, Some(offset), bytes, !read).map_err(win32_to_ntstatus)?;
    let pages = page_list(segments, bytes, read)?;
    #[cfg(target_vendor = "apple")]
    if libc::fcntl(file.fd(), libc::F_NOCACHE, 1) < 0 {
        return Err(io_status(&std::io::Error::last_os_error()));
    }

    let _pending = PendingIo::begin();
    let mut done = 0;
    let mut page = [0u8; PAGE];
    for address in pages {
        let length = PAGE.min(bytes - done);
        let data = &mut page[..length];
        if read {
            let n = match read_full_at(file.file(), data, offset + done as u64) {
                Ok(n) => n,
                Err(e) => return Ok((io_status(&e), done)),
            };
            if write_guest_io_bytes(address as *mut u8, &data[..n]).is_err() {
                return Ok((NOACCESS, done));
            }
            done += n;
            if n < length {
                break;
            }
        } else {
            if read_guest_io_bytes(address as *const u8, data).is_err() {
                return Ok((NOACCESS, done));
            }
            let mut start = 0;
            while start < length {
                match file.file().write_at(&data[start..], offset + done as u64) {
                    Ok(0) => return Ok((DISK_FULL, done)),
                    Ok(n) => {
                        start += n;
                        done += n;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Ok((io_status(&e), done)),
                }
            }
        }
    }
    let status = if read && done == 0 {
        STATUS_END_OF_FILE
    } else {
        STATUS_SUCCESS
    };
    Ok((status, done))
}

unsafe fn request(
    file: HANDLE,
    segments: *const u64,
    count: u32,
    reserved: *mut u32,
    ov: *mut OVERLAPPED,
    read: bool,
) -> BOOL {
    if !reserved.is_null() || ov.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(f) = get_file(file) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let size = std::mem::size_of::<OVERLAPPED>();
    if inaccessible(ov as usize, size, true).is_some()
        || inaccessible(ov as usize, size, false).is_some()
    {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    let offset = read_ov_offset(ov);
    prepare_overlapped_pending(ov);
    let (status, n) = match super::scatter_gather_io(&f, read, segments, count, offset) {
        Ok(result) => result,
        Err(e) => {
            store_ov_internal(ov, e);
            set_err(ntstatus_to_win32_local(e));
            return FALSE;
        }
    };
    if read {
        // Wine returns STATUS_PENDING even when the scatter read has
        // finished inline. This includes EOF and bypasses skip-on-success.
        complete_overlapped_binding(Some(&f.completion), ov, status, n, false);
        set_err(err::ERROR_IO_PENDING);
        FALSE
    } else if status == STATUS_SUCCESS {
        complete_overlapped_binding(Some(&f.completion), ov, status, n, true);
        TRUE
    } else {
        store_ov_internal_high(ov, n);
        store_ov_internal(ov, status);
        set_err(if status == DISK_FULL {
            112
        } else {
            ntstatus_to_win32_local(status)
        });
        FALSE
    }
}

pub unsafe extern "win64" fn ReadFileScatter(
    file: HANDLE,
    segments: *const u64,
    count: u32,
    reserved: *mut u32,
    ov: *mut OVERLAPPED,
) -> BOOL {
    request(file, segments, count, reserved, ov, true)
}

pub unsafe extern "win64" fn WriteFileGather(
    file: HANDLE,
    segments: *const u64,
    count: u32,
    reserved: *mut u32,
    ov: *mut OVERLAPPED,
) -> BOOL {
    request(file, segments, count, reserved, ov, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
    use std::ptr::{null, null_mut};

    #[repr(align(4096))]
    struct Page([u8; PAGE]);

    #[test]
    fn scatter_gather_keeps_guest_page_order_and_completion_contracts() {
        type VectorIo =
            unsafe extern "win64" fn(HANDLE, *const u64, u32, *mut u32, *mut OVERLAPPED) -> BOOL;
        let read: VectorIo = ReadFileScatter;
        let write: VectorIo = WriteFileGather;
        assert_eq!(
            crate::lookup("kernel32.dll", "ReadFileScatter"),
            Some(read as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "WriteFileGather"),
            Some(write as *const ())
        );
        let dir = std::env::temp_dir().join(format!("port-scatter-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\scatter", &dir);
        let name = to_wide_z(r"Q:\scatter\blocks");
        let mut first = Box::new(Page([0x55; PAGE]));
        let mut second = Box::new(Page([0xaa; PAGE]));
        unsafe {
            let file = CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE | GENERIC_READ,
                3,
                null_mut(),
                CREATE_NEW,
                REQUIRED_FLAGS,
                null_mut(),
            );
            assert_ne!(file, INVALID_HANDLE_VALUE);
            let event = CreateEventW(null_mut(), TRUE, FALSE, null());
            let port = CreateIoCompletionPort(file, null_mut(), 9, 1);
            assert!(!event.is_null() && !port.is_null());
            let mut descriptors = [0xadu8; 18];
            let list = descriptors.as_mut_ptr().add(1).cast::<u64>();
            list.write_unaligned(second.0.as_mut_ptr() as u64);
            list.add(1).write_unaligned(first.0.as_mut_ptr() as u64);
            let mut block = [0u8; 34];
            let ov = block.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(event);
            let mut bytes = 0;
            let mut key = 0;
            let mut ptr = null_mut();
            assert_eq!(write(file, list, 8192, null_mut(), ov), TRUE);
            assert_eq!(GetOverlappedResult(file, ov, &mut bytes, FALSE), TRUE);
            assert_eq!(bytes, 8192);
            assert_eq!(WaitForSingleObject(event, 0), 0);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ptr, 0),
                TRUE
            );
            assert_eq!((bytes, key, ptr), (8192, 9, ov));
            let data = std::fs::read(dir.join("blocks")).unwrap();
            assert_eq!(&data[..PAGE], &second.0);
            assert_eq!(&data[PAGE..], &first.0);

            assert_eq!(SetFileCompletionNotificationModes(file, 1), TRUE);
            first.0.fill(0);
            second.0.fill(0);
            list.write_unaligned(first.0.as_mut_ptr() as u64);
            list.add(1).write_unaligned(second.0.as_mut_ptr() as u64);
            assert_eq!(read(file, list, 6144, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ptr, 0),
                TRUE
            );
            assert_eq!((bytes, key, ptr), (6144, 9, ov));
            assert_eq!(GetOverlappedResult(file, ov, &mut bytes, TRUE), TRUE);
            assert_eq!(bytes, 6144);
            assert!(first.0.iter().all(|&b| b == 0xaa));
            assert!(second.0[..2048].iter().all(|&b| b == 0x55));
            assert!(second.0[2048..].iter().all(|&b| b == 0));

            std::ptr::addr_of_mut!((*ov).offset).write_unaligned(PAGE as u32);
            second.0.fill(9);
            assert_eq!(read(file, list, 8192, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ptr, 0),
                TRUE
            );
            assert_eq!(bytes, 4096);
            assert!(first.0.iter().all(|&b| b == 0x55));
            assert!(second.0.iter().all(|&b| b == 9));
            std::ptr::addr_of_mut!((*ov).offset).write_unaligned(8192);
            assert_eq!(read(file, list, 4096, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ptr, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!((bytes, key, ptr), (0, 9, ov));
            assert_eq!(GetOverlappedResult(file, ov, &mut bytes, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);

            // Failed preflight cannot change the file, even on the second page.
            std::ptr::addr_of_mut!((*ov).offset).write_unaligned(0);
            list.add(1)
                .write_unaligned(second.0.as_mut_ptr() as u64 + 1);
            assert_eq!(write(file, list, 8192, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(write(file, list, 2048, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read(file, list, 4096, null_mut(), null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read(file, null(), 4096, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(std::fs::read(dir.join("blocks")).unwrap(), data);
            assert_eq!((descriptors[0], descriptors[17]), (0xad, 0xad));
            assert_eq!((block[0], block[33]), (0, 0));

            let buffered = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                3,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(buffered, INVALID_HANDLE_VALUE);
            assert_eq!(read(buffered, list, 4096, null_mut(), ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for h in [buffered, file, event, port] {
                assert!(handles::close(h));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
