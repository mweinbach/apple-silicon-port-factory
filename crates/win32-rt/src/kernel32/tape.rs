//! Tape controls adapted from Wine 12.0-rc2 dlls/kernel32/tape.c
//! (Chris Morgan and James Abbatiello 1999, Hans Leidekker 2006).
//! IOCTL layout from include/ddk/ntddtape.h. LGPL-2.1-or-later.
//! Dispatch only through the guest file-device manager. A regular file
//! is not a tape drive and no request is passed to a host device.

use super::{file::DeviceIoControl, guest};
use crate::types::{err, BOOL, HANDLE};
use std::ptr::{null, null_mut};

fn status(error: u32) -> u32 {
    crate::teb::set_last_error(error);
    error
}

const fn tape(function: u32) -> u32 {
    let access = match function {
        0 | 2 | 6 | 10 => 3, // read and write
        _ => 1,              // read
    };
    (0x1f << 16) | (access << 14) | (function << 2)
}

unsafe fn control(device: HANDLE, function: u32, input: &[u8], out: &mut [u8]) -> u32 {
    let mut returned = 0;
    if DeviceIoControl(
        device,
        tape(function),
        if input.is_empty() {
            null()
        } else {
            input.as_ptr().cast()
        },
        input.len() as u32,
        if out.is_empty() {
            null_mut()
        } else {
            out.as_mut_ptr().cast()
        },
        out.len() as u32,
        &mut returned,
        null_mut(),
    ) == 0
    {
        return crate::teb::last_error();
    }
    status(if returned as usize == out.len() {
        0
    } else {
        err::ERROR_BAD_LENGTH
    })
}

pub unsafe extern "win64" fn GetTapeStatus(device: HANDLE) -> u32 {
    control(device, 9, &[], &mut [])
}

pub unsafe extern "win64" fn CreateTapePartition(
    device: HANDLE,
    method: u32,
    count: u32,
    size: u32,
) -> u32 {
    let mut data = [0; 12];
    data[..4].copy_from_slice(&method.to_le_bytes());
    data[4..8].copy_from_slice(&count.to_le_bytes());
    data[8..].copy_from_slice(&size.to_le_bytes());
    control(device, 10, &data, &mut [])
}

unsafe fn operation(device: HANDLE, function: u32, op: u32, immediate: BOOL) -> u32 {
    let mut data = [0; 8];
    data[..4].copy_from_slice(&op.to_le_bytes());
    data[4] = (immediate != 0) as u8;
    control(device, function, &data, &mut [])
}

pub unsafe extern "win64" fn EraseTape(device: HANDLE, kind: u32, immediate: BOOL) -> u32 {
    operation(device, 0, kind, immediate)
}

pub unsafe extern "win64" fn PrepareTape(device: HANDLE, op: u32, immediate: BOOL) -> u32 {
    operation(device, 1, op, immediate)
}

pub unsafe extern "win64" fn WriteTapemark(
    device: HANDLE,
    kind: u32,
    count: u32,
    immediate: BOOL,
) -> u32 {
    let mut data = [0; 12];
    data[..4].copy_from_slice(&kind.to_le_bytes());
    data[4..8].copy_from_slice(&count.to_le_bytes());
    data[8] = (immediate != 0) as u8;
    control(device, 2, &data, &mut [])
}

pub unsafe extern "win64" fn SetTapePosition(
    device: HANDLE,
    method: u32,
    partition: u32,
    low: u32,
    high: u32,
    immediate: BOOL,
) -> u32 {
    let mut data = [0; 24];
    data[..4].copy_from_slice(&method.to_le_bytes());
    data[4..8].copy_from_slice(&partition.to_le_bytes());
    data[8..12].copy_from_slice(&low.to_le_bytes());
    data[12..16].copy_from_slice(&high.to_le_bytes());
    data[16] = (immediate != 0) as u8;
    control(device, 4, &data, &mut [])
}

pub unsafe extern "win64" fn GetTapePosition(
    device: HANDLE,
    kind: u32,
    partition: *mut u32,
    low: *mut u32,
    high: *mut u32,
) -> u32 {
    if [partition, low, high]
        .iter()
        .any(|&p| !guest::writable(p, 4))
    {
        return status(err::ERROR_NOACCESS);
    }
    let mut request = [0; 16];
    request[..4].copy_from_slice(&kind.to_le_bytes());
    let mut answer = [0; 16];
    let result = control(device, 3, &request, &mut answer);
    if result != 0 {
        return result;
    }
    for (p, b) in [partition, low, high]
        .into_iter()
        .zip(answer[4..].chunks_exact(4))
    {
        if let Err(e) = guest::write(p, b) {
            return status(e);
        }
    }
    result
}

pub unsafe extern "win64" fn SetTapeParameters(device: HANDLE, op: u32, info: *const u8) -> u32 {
    match op {
        0 => match guest::read::<4>(info) {
            Ok(b) => control(device, 8, &b, &mut []),
            Err(e) => status(e),
        },
        1 => match guest::read::<8>(info) {
            Ok(b) => control(device, 6, &b, &mut []),
            Err(e) => status(e),
        },
        _ => status(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn GetTapeParameters(
    device: HANDLE,
    op: u32,
    size: *mut u32,
    info: *mut u8,
) -> u32 {
    let function = match op {
        0 => 7,
        1 => 5,
        _ => return status(err::ERROR_INVALID_PARAMETER),
    };
    let capacity = match guest::read::<4>(size.cast()) {
        Ok(b) => u32::from_le_bytes(b),
        Err(e) => return status(e),
    };
    // Both Win64 GET structures are 32 bytes, including padding.
    if capacity < 32 {
        return status(
            guest::write(size, &32u32.to_le_bytes())
                .err()
                .unwrap_or(err::ERROR_MORE_DATA),
        );
    }
    if !guest::writable(size, 4) || !guest::writable(info, 32) {
        return status(err::ERROR_NOACCESS);
    }
    let mut data = [0; 32];
    let result = control(device, function, &[], &mut data);
    if result != 0 {
        return result;
    }
    status(
        guest::write(info, &data)
            .and_then(|_| guest::write(size, &32u32.to_le_bytes()))
            .err()
            .unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_values_and_rejected_requests_do_not_mutate_buffers() {
        assert_eq!(tape(0), 0x001f_c000);
        assert_eq!(tape(9), 0x001f_4024);
        unsafe {
            let mut data = [0xcc; 33];
            let mut n = 31;
            assert_eq!(
                GetTapeParameters(null_mut(), 1, &mut n, data.as_mut_ptr().add(1)),
                err::ERROR_MORE_DATA
            );
            assert_eq!(n, 32);
            assert_eq!(
                GetTapeParameters(null_mut(), 0, &mut n, data.as_mut_ptr().add(1)),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(data, [0xcc; 33]);
            assert_eq!(
                SetTapeParameters(null_mut(), 2, null()),
                err::ERROR_INVALID_PARAMETER
            );
        }
    }
}
