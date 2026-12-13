//! ICMP handle lifetime and errors. ABI from Wine 12.0-rc2
//! dlls/iphlpapi/iphlpapi_main.c and include/{icmpapi,ipexport}.h.
//! Copyright (C) 2003, 2006 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.
//!
//! An unbound Darwin ICMP datagram descriptor supplies the host resource.
//! Opening or closing it performs no network I/O and needs no raw socket.

use super::*;
use crate::handles::{self, KObject};
use crate::misc::mswsock::storage::{read, writable};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

const IP_NO_RESOURCES: u32 = 11006;

struct IcmpHandle {
    ipv6: bool,
    first: Mutex<Option<OwnedFd>>,
    legacy: Mutex<Vec<(usize, Result<echo::Echo, u32>)>>,
}

impl KObject for IcmpHandle {
    fn type_name(&self) -> &'static str {
        "Icmp"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn open(ipv6: bool) -> Result<OwnedFd, u32> {
    let (family, protocol) = if ipv6 {
        (libc::AF_INET6, libc::IPPROTO_ICMPV6)
    } else {
        (libc::AF_INET, libc::IPPROTO_ICMP)
    };
    let raw = unsafe { libc::socket(family, libc::SOCK_DGRAM, protocol) };
    if raw < 0 {
        return Err(match last_errno() {
            libc::ENOMEM | libc::ENOBUFS | libc::EMFILE | libc::ENFILE => IP_NO_RESOURCES,
            libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT | libc::EOPNOTSUPP => {
                err::ERROR_NOT_SUPPORTED
            }
            e => errno_to_win32(e),
        });
    }
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(errno_to_win32(last_errno()));
    }
    Ok(socket)
}

pub(super) fn create(ipv6: bool) -> HANDLE {
    match open(ipv6) {
        Ok(socket) => handles::insert(Arc::new(IcmpHandle {
            ipv6,
            first: Mutex::new(Some(socket)),
            legacy: Mutex::new(Vec::new()),
        })),
        Err(e) => {
            crate::teb::set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

/// Give each outstanding request its own descriptor so concurrent requests
/// cannot consume one another's replies or retain one another's IP options.
pub(super) fn take_socket(handle: HANDLE, ipv6: bool) -> Result<OwnedFd, u32> {
    let object = handles::get_as::<IcmpHandle>(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    if object.ipv6 != ipv6 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let first = object.first.lock().unwrap().take();
    first.map_or_else(|| open(ipv6), Ok)
}

pub(super) fn close(handle: HANDLE) -> BOOL {
    // Preserve LastError for the two sentinel values, as Wine does.
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return FALSE;
    }
    if handles::get_as::<IcmpHandle>(handle).is_none() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !handles::close(handle) {
        crate::teb::set_last_error(if handles::is_protected_from_close(handle) {
            err::ERROR_ACCESS_DENIED
        } else {
            err::ERROR_INVALID_HANDLE
        });
        return FALSE;
    }
    TRUE
}

// Legacy IPv4 ABI. Wine's old icmp.spec omits the arguments of the two
// ten-slot functions. Verified against the three public iphlpapi entries
// on Windows 10.0.26100.1150 x64 and MinGW lib32/iphlpapi.def (@40).
pub extern "win64" fn register_icmp() -> HANDLE {
    let handle = create(false);
    if handle == INVALID_HANDLE_VALUE {
        crate::teb::set_last_error(err::ERROR_INVALID_FUNCTION);
        return (-3isize) as HANDLE;
    }
    handle
}

// The return value reports queueing. The synchronous echo's result is
// retrieved later by do_echo_rep, newest first for this exact handle.
pub unsafe extern "win64" fn do_echo_req(
    handle: HANDLE,
    destination: u32,
    data: *const u8,
    size: u32,
    _options: *const u8,
    options_size: u32,
    df: i32,
    ttl: u32,
    precedence_slot: u64,
    service: u32,
) -> u32 {
    let Some(owner) = handles::get_as::<IcmpHandle>(handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return err::ERROR_INVALID_HANDLE;
    };
    let options = [
        if ttl == 0 { 32 } else { ttl as u8 },
        ((precedence_slot as u8) << 4) | service as u8,
        u8::from(df != 0) * 2,
        options_size as u8,
    ];
    let result = if size > u16::MAX.into() || options_size > u8::MAX.into() {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        echo::legacy_request(handle, destination, data, size as u16, options)
    };
    let mut queue = owner.legacy.lock().unwrap();
    if queue.try_reserve(1).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    crate::teb::set_last_error(result.as_ref().err().copied().unwrap_or(0));
    queue.push((handle as usize, result));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn do_echo_rep(
    handle: HANDLE,
    data: *mut u8,
    size: i32,
    status: *mut u32,
    ttl: *mut u32,
    precedence: *mut u32,
    service: *mut u32,
    df: *mut u32,
    options: *mut u8,
    options_size: *mut i32,
) -> i32 {
    let failure = |error| {
        crate::teb::set_last_error(error);
        -1
    };
    let result = handles::get_as::<IcmpHandle>(handle).and_then(|owner| {
        let mut queue = owner.legacy.lock().unwrap();
        let index = queue.iter().rposition(|(key, _)| *key == handle as usize)?;
        Some(queue.remove(index).1)
    });
    let reply = match result {
        Some(Ok(reply)) if size >= reply.data.len() as i32 => reply,
        Some(Err(11010)) => return failure(ERROR_SUCCESS), // IP_REQ_TIMED_OUT
        _ => return failure(err::ERROR_INVALID_FUNCTION),
    };
    if [status, ttl, precedence, service, df]
        .into_iter()
        .any(|p| writable(p, 1).is_err())
        || (!reply.data.is_empty() && writable(data, reply.data.len()).is_err())
        || (!options.is_null()
            && (writable(options_size, 1).is_err() || read(options_size).unwrap_or(-1) < 0))
    {
        return failure(err::ERROR_INVALID_FUNCTION);
    }
    if !reply.data.is_empty() {
        std::ptr::copy_nonoverlapping(reply.data.as_ptr(), data, reply.data.len());
    }
    status.write_unaligned(0);
    // The restricted endpoint has no reply flags or IP option list.
    df.write_unaligned(0);
    ttl.write_unaligned(reply.ttl.into());
    precedence.write_unaligned((reply.tos >> 4).into());
    service.write_unaligned((reply.tos & 0xf).into());
    if !options.is_null() {
        options_size.write_unaligned(0);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_errors_are_consumed_once_and_stay_on_their_handle() {
        let h = register_icmp();
        if h as isize == -3 {
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);
            return;
        }
        let other = register_icmp();
        assert_ne!(other as isize, -3);
        let src = [1u8, 2];
        let obj = handles::get_as::<IcmpHandle>(h).unwrap();
        unsafe {
            assert_eq!(
                do_echo_req(h, 0, src.as_ptr(), 2, std::ptr::null(), 0, 0, 0, 0, 0),
                0
            );
            assert_eq!(crate::teb::last_error(), 1214);
            obj.legacy.lock().unwrap().push((h as usize, Err(11010)));
            let mut out = [0x5au8; 21];
            let p = out.as_mut_ptr().add(1);
            for (owner, error) in [(other, 1), (h, 0), (h, 1), (h, 1)] {
                assert_eq!(
                    do_echo_rep(
                        owner,
                        p,
                        2,
                        p.cast(),
                        p.add(4).cast(),
                        p.add(8).cast(),
                        p.add(12).cast(),
                        p.add(16).cast(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    -1
                );
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(out, [0x5a; 21]);
            }
        }
        assert!(obj.legacy.lock().unwrap().is_empty());
        assert_eq!(IcmpCloseHandle(h), TRUE);
        assert_eq!(IcmpCloseHandle(other), TRUE);
    }

    #[test]
    fn icmp_handles_own_unbound_datagram_descriptors_and_reject_stale_handles() {
        for family in [libc::AF_INET, libc::AF_INET6] {
            let handle = if family == libc::AF_INET {
                IcmpCreateFile()
            } else {
                Icmp6CreateFile()
            };
            if handle == INVALID_HANDLE_VALUE {
                assert!(matches!(
                    crate::teb::last_error(),
                    err::ERROR_ACCESS_DENIED | err::ERROR_NOT_SUPPORTED
                ));
                continue;
            }
            let obj = handles::get_as::<IcmpHandle>(handle).unwrap();
            let weak = Arc::downgrade(&obj);
            let fd = obj.first.lock().unwrap().as_ref().unwrap().as_raw_fd();
            let mut addr = [0u8; 128];
            let mut size = addr.len() as libc::socklen_t;
            let rc = unsafe { libc::getsockname(fd, addr.as_mut_ptr().cast(), &mut size) };
            assert_eq!(rc, 0);
            assert_eq!(addr[1] as i32, family);
            assert_eq!(&addr[2..4], &[0, 0]);
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
                0
            );
            drop(obj);
            assert_eq!(IcmpCloseHandle(handle), TRUE);
            assert!(weak.upgrade().is_none());
            assert_eq!(IcmpCloseHandle(handle), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn icmp_close_does_not_close_other_kernel_handles() {
        let event = handles::insert(Arc::new(handles::Event::new(false, false, None)));
        assert_eq!(IcmpCloseHandle(event), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert!(handles::close(event));
        crate::teb::set_last_error(123);
        assert_eq!(IcmpCloseHandle(std::ptr::null_mut()), FALSE);
        assert_eq!(IcmpCloseHandle(INVALID_HANDLE_VALUE), FALSE);
        assert_eq!(crate::teb::last_error(), 123);
    }
}
