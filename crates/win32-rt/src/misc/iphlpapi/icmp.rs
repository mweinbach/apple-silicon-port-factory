//! ICMP handle lifetime and errors. ABI from Wine 12.0-rc2
//! dlls/iphlpapi/iphlpapi_main.c and include/{icmpapi,ipexport}.h.
//! Copyright (C) 2003, 2006 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.
//!
//! An unbound Darwin ICMP datagram descriptor supplies the host resource.
//! Opening or closing it performs no network I/O and needs no raw socket.

use super::*;
use crate::handles::{self, KObject};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;

const IP_NO_RESOURCES: u32 = 11006;

struct IcmpHandle {
    _socket: OwnedFd,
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
        Ok(socket) => handles::insert(Arc::new(IcmpHandle { _socket: socket })),
        Err(e) => {
            crate::teb::set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
            let fd = obj._socket.as_raw_fd();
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
