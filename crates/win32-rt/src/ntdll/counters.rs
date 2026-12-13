//! Guest time and ID allocation. ABI from Wine 12.0-rc2
//! dlls/ntdll/unix/{security,sync}.c and include/winternl.h.
//! NtAllocateUuids uses a single reserved timestamp from the runtime's
//! existing local-only UUID generator (shared with RPC).

use super::{
    registry::{writable, write},
    STATUS_ACCESS_VIOLATION, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::types::{now_filetime, NTSTATUS};

pub unsafe extern "win64" fn NtQuerySystemTime(time: *mut i64) -> NTSTATUS {
    write(time.cast(), &now_filetime().to_le_bytes())
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn NtAllocateLocallyUniqueId(out: *mut u64) -> NTSTATUS {
    if writable(out.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut value = 0;
    if crate::advapi32::AllocateLocallyUniqueId(&mut value) == 0 {
        return STATUS_UNSUCCESSFUL;
    }
    write(out.cast(), &value.to_le_bytes())
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn NtAllocateUuids(
    time: *mut u64,
    range: *mut u32,
    sequence: *mut u32,
    seed: *mut u8,
) -> NTSTATUS {
    for (ptr, len) in [
        (time.cast(), 8),
        (range.cast(), 4),
        (sequence.cast(), 4),
        (seed, 6),
    ] {
        if writable(ptr, len).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
    }
    let mut uuid = [0u8; 16];
    let status = crate::misc::rpcrt4::UuidCreateSequential(uuid.as_mut_ptr());
    if status != 0 && status != 1824 {
        return STATUS_UNSUCCESSFUL;
    }
    // RFC 4122 v1 timestamps start in 1582. Native time starts in 1601.
    let ticks = u64::from_le_bytes(uuid[..8].try_into().unwrap()) & ((1 << 60) - 1);
    let timestamp = ticks.wrapping_sub(5_748_192_000_000_000);
    let seq = (u16::from_be_bytes([uuid[8], uuid[9]]) & 0x3fff) as u32;
    if write(time.cast(), &timestamp.to_le_bytes()).is_err()
        || write(range.cast(), &1u32.to_le_bytes()).is_err()
        || write(sequence.cast(), &seq.to_le_bytes()).is_err()
        || write(seed, &uuid[10..]).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if status == 1824 {
        0x4002_0056
    } else {
        STATUS_SUCCESS
    } // RPC_NT_UUID_LOCAL_ONLY
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_and_id_allocations_do_not_reuse_values() {
        unsafe {
            let mut now = 0;
            assert_eq!(NtQuerySystemTime(&mut now), 0);
            assert!(now > 0);
            let mut a = 0;
            let mut b = 0;
            assert_eq!(NtAllocateLocallyUniqueId(&mut a), 0);
            assert_ne!(crate::advapi32::AllocateLocallyUniqueId(&mut b), 0);
            assert_ne!(a, b);
            let mut seq = u32::MAX;
            let mut count = 0;
            let mut seed = [0u8; 7];
            assert_eq!(
                NtAllocateUuids(&mut a, &mut count, &mut seq, seed.as_mut_ptr()),
                0x4002_0056
            );
            assert_eq!(
                NtAllocateUuids(&mut b, &mut count, &mut seq, seed.as_mut_ptr()),
                0x4002_0056
            );
            assert!(b > a && count == 1 && seq < 0x4000);
            assert_eq!(seed[0] & 1, 1);
            assert_eq!(seed[6], 0);
            let saved = b;
            assert_eq!(
                NtAllocateUuids(&mut b, &mut count, &mut seq, std::ptr::null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(saved, b);
        }
    }
}
