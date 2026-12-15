//! Direct local dispatch of BaseSrv shutdown and NLS cache requests.
//! AMD64 ntdll 26100.863, CsrClientCallServer RVA e6ec0: the client
//! builds a 0x40-byte header, supplies ClientId on direct dispatch (e7023)
//! and returns the server status at +0x34. KernelBase RVAs 10ec4c and
//! 162e70 use an eight-byte payload. RVA 1423fc uses four reserved bytes.
//! BaseSrv 26100.268 RVAs 6770, 7300 and 73e0 respectively store the
//! level/flags pair, retrieve it and mark the NLS cache dirty + bump its count.
//! No connection to a host service, port handoff or pointer relocation.

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
};
use crate::heap::OutputSpan;
use crate::kernel32::{memory, process, threads};
use crate::types::NTSTATUS;
use std::ffi::c_void;

const SET_SHUTDOWN: u32 = 0x1000c;
const GET_SHUTDOWN: u32 = 0x1000d;
const UPDATE_NLS_CACHE: u32 = 0x1001c;
const HEADER: usize = 0x40;
const PAYLOAD: usize = 8;

fn writable(addr: usize, len: usize) -> bool {
    addr != 0 && memory::inaccessible(addr, len, true).is_none()
}

pub unsafe extern "win64" fn CsrClientCallServer(
    message: *mut u8,
    capture: *mut c_void,
    api: u32,
    length: u32,
) -> NTSTATUS {
    // The guest may read ReturnValue even when it ignores the function's
    // return, as KernelBase does. Reject other requests without touching
    // their payloads, capture buffers or any embedded guest pointers.
    let reject = |status: NTSTATUS| {
        let Some(span) = OutputSpan::capture(message as usize, HEADER, writable) else {
            return STATUS_ACCESS_VIOLATION;
        };
        if span.publish(None, || {
            message.add(0x34).cast::<i32>().write_unaligned(status)
        }) {
            status
        } else {
            STATUS_ACCESS_VIOLATION
        }
    };
    // In an ordinary unprotected client the dispatch number excludes bit 28.
    let api = api & !0x1000_0000;
    if !capture.is_null() {
        return reject(STATUS_NOT_SUPPORTED);
    }
    let size = match api {
        SET_SHUTDOWN | GET_SHUTDOWN => PAYLOAD,
        UPDATE_NLS_CACHE => 4,
        _ => return reject(STATUS_NOT_SUPPORTED),
    };
    if length != size as u32 {
        return reject(STATUS_INFO_LENGTH_MISMATCH);
    }
    let Some(span) = OutputSpan::capture(message as usize, HEADER + size, writable) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let mut level = 0;
    let mut flags = 0;
    let update = if api == SET_SHUTDOWN {
        let mut input = [0u8; PAYLOAD];
        if memory::read_guest_io_bytes(message.add(HEADER), &mut input).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
        level = u32::from_le_bytes(input[..4].try_into().unwrap());
        flags = u32::from_le_bytes(input[4..].try_into().unwrap());
        process::shutdown_parameters(level, flags).map(Some)
    } else {
        if api == GET_SHUTDOWN {
            process::GetProcessShutdownParameters(&mut level, &mut flags);
        }
        Ok(None)
    };
    let status = update.err().unwrap_or(STATUS_SUCCESS);
    let pid = process::GetCurrentProcessId() as u64;
    let tid = threads::GetCurrentThreadId() as u64;
    if !span.publish(None, || {
        message.cast::<u16>().write_unaligned(0x18 + size as u16);
        message
            .add(2)
            .cast::<u16>()
            .write_unaligned((HEADER + size) as u16);
        message.add(4).cast::<u32>().write_unaligned(0);
        message.add(8).cast::<u64>().write_unaligned(pid);
        message.add(16).cast::<u64>().write_unaligned(tid);
        message.add(0x28).cast::<u64>().write_unaligned(0);
        message.add(0x30).cast::<u32>().write_unaligned(api);
        message.add(0x34).cast::<i32>().write_unaligned(status);
        if api == GET_SHUTDOWN {
            message.add(HEADER).cast::<u32>().write_unaligned(level);
            message.add(HEADER + 4).cast::<u32>().write_unaligned(flags);
        }
    }) {
        return STATUS_ACCESS_VIOLATION;
    }
    // A failed copyout must not commit the request. Only use our validated
    // snapshot here, never re-read a caller-modifiable packet.
    if let Ok(Some(packed)) = update {
        process::store_shutdown_parameters(packed);
    } else if api == UPDATE_NLS_CACHE {
        crate::kernel32::string::InvalidateNLSCache();
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn direct_dispatch_shares_process_state_and_preserves_unrelated_fields() {
        unsafe {
            let mut level = 0;
            let mut flags = 0;
            process::GetProcessShutdownParameters(&mut level, &mut flags);
            let mut bytes = [0xa5u8; HEADER + PAYLOAD + 2];
            let msg = bytes.as_mut_ptr().add(1);
            let call = |api| CsrClientCallServer(msg, null_mut(), api, 8);
            let word = |at| msg.add(at).cast::<u32>().read_unaligned();
            let set = |level: u32, flags: u32| {
                msg.add(HEADER).cast::<u32>().write_unaligned(level);
                msg.add(HEADER + 4).cast::<u32>().write_unaligned(flags);
                call(SET_SHUTDOWN)
            };
            assert_eq!(set(0x150, 1), STATUS_SUCCESS);
            let mut read_level = 0;
            let mut read_flags = 0;
            process::GetProcessShutdownParameters(&mut read_level, &mut read_flags);
            assert_eq!((read_level, read_flags), (0x150, 1));
            assert_eq!(set(0x500, 0), STATUS_SUCCESS);
            assert_eq!(set(0, 2), 0xc000_02ebu32 as i32);
            assert_eq!(word(0x34), 0xc000_02eb);
            assert_eq!(call(GET_SHUTDOWN | 0x1000_0000), STATUS_SUCCESS);
            assert_eq!(word(0x30), GET_SHUTDOWN);
            assert_eq!((word(0x40), word(0x44)), (0x500, 0));
            process::SetProcessShutdownParameters(level, flags);
            assert_eq!(call(GET_SHUTDOWN), STATUS_SUCCESS);
            assert_eq!((word(0x40), word(0x44)), (level, flags));
            assert_eq!((word(0), word(4)), (0x0048_0020, 0));
            assert_eq!(word(8), process::GetCurrentProcessId());
            assert_eq!(word(16), threads::GetCurrentThreadId());
            assert_eq!((word(0x28), word(0x2c)), (0, 0));
            assert_eq!((word(0x30), word(0x34)), (GET_SHUTDOWN, 0));
            assert_eq!((word(0x18), word(0x38)), (0xa5a5a5a5, 0xa5a5a5a5));
            assert_eq!(call(0x10000), STATUS_NOT_SUPPORTED);
            assert_eq!(word(0x34), STATUS_NOT_SUPPORTED as u32);
            assert_eq!(
                CsrClientCallServer(msg, null_mut(), SET_SHUTDOWN, u32::MAX),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(
                CsrClientCallServer(null_mut(), null_mut(), GET_SHUTDOWN, 8),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn nls_update_requires_a_complete_reply() {
        use crate::kernel32::nls_more::kernelbase::NlsGetCacheUpdateCount;
        unsafe {
            let mut bytes = [0xa5; HEADER + 5];
            let msg = bytes.as_mut_ptr();
            let before = NlsGetCacheUpdateCount();
            assert_eq!(
                CsrClientCallServer(msg, null_mut(), UPDATE_NLS_CACHE, 8),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(NlsGetCacheUpdateCount(), before);
            assert_eq!(
                CsrClientCallServer(msg, null_mut(), UPDATE_NLS_CACHE, 4),
                STATUS_SUCCESS
            );
            assert_eq!(NlsGetCacheUpdateCount(), before.wrapping_add(1).max(1));
            assert_eq!(&bytes[HEADER..], &[0xa5; 5]);
        }
    }
}
