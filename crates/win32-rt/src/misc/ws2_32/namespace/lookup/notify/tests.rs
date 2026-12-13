use super::*;
use crate::kernel32::file::{
    load_ov_internal, load_ov_internal_high, CreateIoCompletionPort, GetQueuedCompletionStatus,
};
use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
use crate::kernel32::time::SleepEx;
use crate::misc::ws2_32::{WSACleanup, WSAGetLastError, WSAStartup};
use crate::types::{
    FALSE, INVALID_HANDLE_VALUE, TRUE, WAIT_IO_COMPLETION, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use std::ptr::{null, null_mut};

unsafe fn lookup() -> HANDLE {
    let mut data = [0; 408];
    assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
    let mut handle = null_mut();
    let q = Query {
        size: size_of::<Query>() as u32,
        namespace: NS_TCPIP_LOCAL,
        ..std::mem::zeroed()
    };
    assert_eq!(
        WSALookupServiceBeginA(std::ptr::from_ref(&q).cast(), LUP_RETURN_ALL, &mut handle),
        0
    );
    handle
}

unsafe fn request(handle: HANDLE, returned: *mut u32, spec: *const u8) -> i32 {
    WSANSPIoctl(
        handle,
        SIO_NSP_NOTIFY_CHANGE,
        null(),
        0,
        null_mut(),
        0,
        returned,
        spec,
    )
}

#[test]
fn repeated_poll_observes_committed_changes_and_signals_unaligned_event() {
    unsafe {
        let _: unsafe extern "win64" fn(
            HANDLE,
            u32,
            *const u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            *const u8,
        ) -> i32 = WSANSPIoctl;
        assert!(crate::lookup("ws2_32.dll", "WSANSPIoctl").is_some());
        assert!(crate::lookup("wsock32.dll", "WSANSPIoctl").is_none());
        let handle = lookup();
        let mut returned = 0x98;
        assert_eq!(request(handle, &mut returned, null()), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEWOULDBLOCK);
        assert_eq!(returned, 0x98);
        let mut spec = [0x2eu8; 34];
        let options = spec.as_mut_ptr().add(1);
        options.cast::<u32>().write_unaligned(NSP_NOTIFY_EVENT);
        options.add(8).cast::<usize>().write_unaligned(0);
        assert_eq!(request(handle, &mut returned, options), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        let event = CreateEventW(null_mut(), TRUE, TRUE, null());
        assert!(!event.is_null());
        let mut ov_bytes = [0x8du8; 34];
        let ov = ov_bytes.as_mut_ptr().add(1).cast::<OVERLAPPED>();
        std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(event);
        options.add(8).cast::<usize>().write_unaligned(ov as usize);
        assert_eq!(request(handle, &mut returned, options), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_IO_PENDING);
        assert_eq!(
            (returned, load_ov_internal(ov), load_ov_internal_high(ov)),
            (0, STATUS_PENDING, 0)
        );
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        assert_eq!(request(handle, &mut returned, options), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEALREADY);
        spec.fill(0);

        let id = crate::com::guid("6b8a26b4-6205-4c4a-8382-949e60af37d2");
        let service = Query {
            size: size_of::<Query>() as u32,
            id: &id,
            namespace: NS_TCPIP_LOCAL,
            name: c"change-target".as_ptr().cast(),
            ..std::mem::zeroed()
        };
        let p = std::ptr::from_ref(&service).cast();
        assert_eq!(WSASetServiceA(p, 2, 0), -1);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        assert_eq!(WSASetServiceA(p, 0, 0), 0);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
        assert_eq!(
            (load_ov_internal(ov), load_ov_internal_high(ov)),
            (STATUS_SUCCESS, 0)
        );
        assert_eq!((ov_bytes[0], ov_bytes[33]), (0x8d, 0x8d));
        returned = 0x45;
        assert_eq!(request(handle, &mut returned, null()), 0);
        assert_eq!(returned, 0);
        assert_eq!(request(handle, &mut returned, spec.as_ptr()), 0);
        assert_eq!(WSASetServiceA(p, 2, 0), 0);
        assert_eq!(WSALookupServiceEnd(handle), 0);
        assert_eq!(request(handle, &mut returned, null()), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_INVALID_HANDLE);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(WSACleanup(), 0);
    }
}

#[test]
fn end_cancels_pending_port_and_apc_on_the_issuing_thread() {
    use std::sync::atomic::{AtomicU32, AtomicUsize};
    static APC_ERROR: AtomicU32 = AtomicU32::new(0);
    static APC_OV: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn callback(error: u32, bytes: u32, ov: usize, flags: u32) {
        if bytes == 0 && flags == 0 {
            APC_ERROR.store(error, Ordering::Release);
            APC_OV.store(ov, Ordering::Release);
        }
    }

    unsafe {
        let handle = lookup();
        let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1);
        assert!(!port.is_null());
        let mut ov: OVERLAPPED = std::mem::zeroed();
        let mut apc: OVERLAPPED = std::mem::zeroed();
        let ov_ptr = std::ptr::from_mut(&mut ov);
        let apc_ptr = std::ptr::from_mut(&mut apc);
        let key = 0xadd4_e556_7414_6f7cusize;
        let message = [
            NSP_NOTIFY_PORT as usize,
            ov_ptr as usize,
            port as usize,
            key,
        ];
        let call = [
            NSP_NOTIFY_APC as usize,
            apc_ptr as usize,
            callback as *const () as usize,
            0,
        ];
        APC_OV.store(0, Ordering::Release);
        APC_ERROR.store(0, Ordering::Release);
        let mut returned = 32;
        for spec in [&message, &call] {
            assert_eq!(request(handle, &mut returned, spec.as_ptr().cast()), -1);
            assert_eq!(WSAGetLastError() as u32, WSA_IO_PENDING);
        }
        assert_eq!(WSALookupServiceEnd(handle), 0);
        assert_eq!(load_ov_internal(ov_ptr), STATUS_CANCELLED);
        assert_eq!(load_ov_internal(apc_ptr), STATUS_CANCELLED);
        let mut bytes = u32::MAX;
        let mut delivered_key = 0;
        let mut packet = null_mut();
        assert_eq!(
            GetQueuedCompletionStatus(port, &mut bytes, &mut delivered_key, &mut packet, 0),
            FALSE
        );
        assert_eq!(WSAGetLastError() as u32, WSA_OPERATION_ABORTED);
        assert_eq!((bytes, delivered_key, packet), (0, key, ov_ptr));
        assert_eq!(APC_OV.load(Ordering::Acquire), 0);
        assert_eq!(SleepEx(0, TRUE), WAIT_IO_COMPLETION);
        assert_eq!(APC_OV.load(Ordering::Acquire), apc_ptr as usize);
        assert_eq!(APC_ERROR.load(Ordering::Acquire), WSA_OPERATION_ABORTED);
        assert_eq!(CloseHandle(port), TRUE);
        assert_eq!(WSACleanup(), 0);
    }
}

#[test]
fn cleanup_cancels_silently_and_rejects_stale_handles() {
    unsafe {
        let handle = lookup();
        let event = CreateEventW(null_mut(), TRUE, TRUE, null());
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.h_event = event;
        let ov_ptr = std::ptr::from_mut(&mut ov);
        let spec = [NSP_NOTIFY_EVENT as usize, ov_ptr as usize, 0, 0];
        let mut returned = 0;
        assert_eq!(
            WSANSPIoctl(handle, 0, null(), 0, null_mut(), 0, &mut returned, null()),
            -1
        );
        assert_eq!(WSAGetLastError() as u32, WSAEOPNOTSUPP);
        assert_eq!(request(handle, &mut returned, spec.as_ptr().cast()), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_IO_PENDING);
        cleanup();
        assert_eq!(load_ov_internal(ov_ptr), STATUS_CANCELLED);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        assert_eq!(WSALookupServiceEnd(handle), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_INVALID_HANDLE);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(WSACleanup(), 0);
    }
}
