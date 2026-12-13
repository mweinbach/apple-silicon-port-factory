//! Guest data-file and directory volume queries. Adapted from Wine
//! 12.0-rc2 dlls/ntdll/unix/file.c, dlls/ntdll/tests/file.c and
//! include/{winternl,winioctl}.h. Copyright 1993 Erik Bos, 1996, 2004
//! Alexandre Julliard, 2003 Eric Pouech, 2007 Jeff Latimer and Andrey
//! Turkin, 2008 Jeff Zaroyko, 2011 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL,
};
use crate::handles;
use crate::kernel32::{file, memory};
use crate::types::{HANDLE, NTSTATUS};

#[cfg(target_vendor = "apple")]
fn device(file: &file::FileObj, output: &mut [u8; 96]) -> Result<(), NTSTATUS> {
    // Expose only guest device type and characteristics. No host mount
    // path, device name, UUID or descriptor is returned to the caller.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.fd(), &mut st) } != 0 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let fs = st.f_fstypename.map(|n| n as u8);
    let kind = fs.split(|b| *b == 0).next().unwrap_or_default();
    let mut flags = 0x20u32; // FILE_DEVICE_IS_MOUNTED
    if st.f_flags & libc::MNT_RDONLY as u32 != 0 {
        flags |= 2;
    }
    let device_type: u32 = if st.f_flags & libc::MNT_LOCAL as u32 == 0
        || matches!(kind, b"nfs" | b"nwfs" | b"smbfs" | b"afpfs")
    {
        flags |= 0x10;
        0x14 // FILE_DEVICE_NETWORK_FILE_SYSTEM
    } else if matches!(kind, b"cd9660" | b"udf") {
        flags |= 1;
        3 // FILE_DEVICE_CD_ROM_FILE_SYSTEM
    } else if kind == b"procfs" {
        0x24 // FILE_DEVICE_VIRTUAL_DISK
    } else {
        8 // FILE_DEVICE_DISK_FILE_SYSTEM
    };
    output[..4].copy_from_slice(&device_type.to_le_bytes());
    output[4..8].copy_from_slice(&flags.to_le_bytes());
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
fn device(_: &file::FileObj, _: &mut [u8; 96]) -> Result<(), NTSTATUS> {
    Err(STATUS_NOT_SUPPORTED)
}

fn record(
    file: &file::FileObj,
    class: u32,
    len: u32,
    out: &mut [u8; 96],
) -> Result<usize, NTSTATUS> {
    let size: usize = match class {
        3 => 24,  // FileFsSizeInformation
        4 => 8,   // FileFsDeviceInformation
        7 => 32,  // FileFsFullSizeInformation
        14 => 96, // FileFsFullSizeInformationEx
        1..=14 => return Err(STATUS_NOT_SUPPORTED),
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    if len < size as u32 {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    // Snapshot from the opened VFS descriptor. A rename, removal or a
    // replacement at its old path cannot change the measured file system.
    let (total, available, free, sectors, bytes) =
        file::volume_geometry(file).map_err(|error| match error {
            13 => STATUS_UNSUCCESSFUL,
            _ => file::win32_to_ntstatus(error) as NTSTATUS,
        })?;
    if class == 4 {
        device(file, out)?;
        return Ok(size);
    }

    let used = total.checked_sub(free).ok_or(STATUS_UNSUCCESSFUL)?;
    let caller = used.checked_add(available).ok_or(STATUS_UNSUCCESSFUL)?;
    let units: &[u64] = match class {
        3 => &[total, available],
        7 => &[total, available, free],
        // No storage pool, thin provisioning or reserved allocation units
        // in the guest volume model. Keep the same fields as kernel32.
        _ => &[total, free, 0, caller, available, 0, used, 0, 0, 0, 0],
    };
    for (slot, count) in out.chunks_exact_mut(8).zip(units) {
        slot.copy_from_slice(&count.to_le_bytes());
    }
    out[size - 8..size - 4].copy_from_slice(&sectors.to_le_bytes());
    out[size - 4..size].copy_from_slice(&bytes.to_le_bytes());
    Ok(size)
}

pub unsafe extern "win64" fn NtQueryVolumeInformationFile(
    handle: HANDLE,
    iosb: *mut u8,
    info: *mut u8,
    len: u32,
    class: u32,
) -> NTSTATUS {
    if !memory::guest_io_accessible(iosb as usize, 16, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut snapshot = [0u8; 96];
    let mut count = 0usize;
    let mut status = if let Some(file) = file::get_file(handle) {
        match record(&file, class, len, &mut snapshot) {
            Ok(size) => {
                if !memory::guest_io_accessible(info as usize, size, true)
                    || memory::write_guest_io_bytes(info, &snapshot[..size]).is_err()
                {
                    STATUS_ACCESS_VIOLATION
                } else {
                    count = size;
                    STATUS_SUCCESS
                }
            }
            Err(error) => error,
        }
    } else if handles::get(handle).is_some()
        || handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
    {
        STATUS_OBJECT_TYPE_MISMATCH
    } else {
        STATUS_INVALID_HANDLE
    };
    // On a rejected handle Wine sets only Status. For a submitted request,
    // Information reports precisely the number of complete bytes written.
    if !matches!(status, STATUS_INVALID_HANDLE | STATUS_OBJECT_TYPE_MISMATCH)
        && memory::write_guest_io_bytes(iosb.add(8), &count.to_le_bytes()).is_err()
    {
        status = STATUS_ACCESS_VIOLATION;
    }
    if memory::write_guest_io_bytes(iosb, &status.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}
