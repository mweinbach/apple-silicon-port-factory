//! Local namespace changes via SIO_NSP_NOTIFY_CHANGE. Win64 ABI reference:
//! Wine 12.0-rc2 include/winsock2.h and dlls/ws2_32/protocol.c, attribution
//! in namespace.rs. Delivery semantics follow the Windows SDK WSANSPIoctl,
//! WSACOMPLETION and WSACleanup contracts. A stale local service lookup
//! remains stale until reopened. NLA has its own reusable delta cursor.

use super::*;
use crate::handles::{get_as, Event};
use crate::kernel32::file::{
    store_ov_internal, store_ov_internal_high, IoCompletionPort, IocpPacket, OVERLAPPED,
    STATUS_CANCELLED, STATUS_PENDING, STATUS_SUCCESS,
};
use crate::misc::ws2_32::{
    WSAEWOULDBLOCK, WSA_IO_PENDING, WSA_NOT_ENOUGH_MEMORY, WSA_OPERATION_ABORTED,
};
use crate::thread::{ensure_current_thread_object, queue_io_completion_apc_with_flags, ThreadObj};
use std::sync::atomic::AtomicU64;

const SIO_NSP_NOTIFY_CHANGE: u32 = 0x8800_0019; // _WSAIOW(IOC_WS2, 25)
const NSP_NOTIFY_IMMEDIATELY: u32 = 0;
const NSP_NOTIFY_HWND: u32 = 1;
const NSP_NOTIFY_EVENT: u32 = 2;
const NSP_NOTIFY_PORT: u32 = 3;
const NSP_NOTIFY_APC: u32 = 4;

// WSACOMPLETION has a 24-byte union aligned to eight bytes. Read only
// members selected by Type: unused union bytes can be uninitialized.
const COMPLETION_SIZE: u32 = 32;
static REVISION: AtomicU64 = AtomicU64::new(0);

enum Destination {
    Event(Arc<Event>),
    Port(Arc<IoCompletionPort>, usize),
    Apc(Arc<ThreadObj>, usize),
}

struct Pending {
    overlapped: usize,
    destination: Destination,
}

impl Pending {
    unsafe fn capture(kind: u32, completion: *const u8) -> Result<Self, u32> {
        match kind {
            NSP_NOTIFY_EVENT | NSP_NOTIFY_PORT | NSP_NOTIFY_APC => (),
            NSP_NOTIFY_HWND => return Err(WSAEOPNOTSUPP),
            _ => return Err(WSAEINVAL),
        }
        let ov = completion.add(8).cast::<*mut OVERLAPPED>().read_unaligned();
        writable(ov, 1)?;
        let destination = match kind {
            NSP_NOTIFY_EVENT => {
                let event = read(std::ptr::addr_of!((*ov).h_event))?;
                let event = get_as::<Event>((event as usize & !1) as HANDLE).ok_or(WSAEINVAL)?;
                Destination::Event(event)
            }
            NSP_NOTIFY_PORT => {
                let handle = completion.add(16).cast::<HANDLE>().read_unaligned();
                let key = completion.add(24).cast::<usize>().read_unaligned();
                let port = get_as::<IoCompletionPort>(handle).ok_or(WSAEINVAL)?;
                Destination::Port(port, key)
            }
            NSP_NOTIFY_APC => {
                let routine = completion.add(16).cast::<usize>().read_unaligned();
                if routine == 0 {
                    return Err(WSAEINVAL);
                }
                Destination::Apc(ensure_current_thread_object(), routine)
            }
            _ => unreachable!(),
        };
        Ok(Self {
            overlapped: ov as usize,
            destination,
        })
    }

    // OVERLAPPED belongs to the caller until we publish terminal status.
    // Capture all sinks up front and never read it again after publication.
    fn publish(&self, status: usize) {
        let ov = self.overlapped as *mut OVERLAPPED;
        if writable(ov, 1).is_ok() {
            unsafe {
                store_ov_internal_high(ov, 0);
                store_ov_internal(ov, status);
            }
        }
    }

    fn deliver(self, status: usize) {
        match self.destination {
            Destination::Event(event) => event.set(),
            Destination::Port(port, key) => port.post(IocpPacket {
                bytes: 0,
                key,
                overlapped: self.overlapped,
                internal_status: status,
            }),
            Destination::Apc(thread, routine) => {
                let error = if status == STATUS_CANCELLED {
                    WSA_OPERATION_ABORTED
                } else {
                    0
                };
                queue_io_completion_apc_with_flags(&thread, routine, error, 0, self.overlapped, 0);
            }
        }
    }
}

enum Issue {
    Changed,
    Queued,
    Ready(Pending),
}

pub(super) struct Changes {
    revision: u64,
    local: bool,
    pub(super) locations: Option<location::Locations>,
    waiting: Vec<Pending>,
}

impl Changes {
    pub(super) fn begin(namespace: u32, locations: Option<location::Locations>) -> Self {
        Self {
            revision: REVISION.load(Ordering::Acquire),
            local: matches!(namespace, 0 | NS_TCPIP_LOCAL)
                && !locations.as_ref().is_some_and(|nla| nla.exclusive),
            locations,
            waiting: Vec::new(),
        }
    }

    fn stale(&self) -> bool {
        (self.local && self.revision != REVISION.load(Ordering::Acquire))
            || self.locations.as_ref().is_some_and(|nla| nla.stale())
    }

    pub(super) fn next_locations(&mut self) -> Result<Vec<Row>, u32> {
        match &mut self.locations {
            Some(nla) if self.waiting.is_empty() => nla.changes(),
            _ => Ok(Vec::new()),
        }
    }

    unsafe fn issue(
        &mut self,
        code: u32,
        returned: *mut u32,
        completion: *const u8,
    ) -> Result<Issue, u32> {
        if code != SIO_NSP_NOTIFY_CHANGE || (!self.local && self.locations.is_none()) {
            return Err(WSAEOPNOTSUPP);
        }
        if !returned.is_null() {
            writable(returned, 1)?;
        }
        let kind = if completion.is_null() {
            NSP_NOTIFY_IMMEDIATELY
        } else {
            readable(completion, COMPLETION_SIZE)?;
            completion.cast::<u32>().read_unaligned()
        };
        if self.locations.is_some() && !self.waiting.is_empty() {
            return Err(WSAEALREADY);
        }
        if kind == NSP_NOTIFY_IMMEDIATELY {
            if let Some(nla) = &mut self.locations {
                nla.subscribe(false)?;
            }
            if !self.stale() {
                return Err(WSAEWOULDBLOCK);
            }
            if !returned.is_null() {
                returned.write_unaligned(0);
            }
            return Ok(Issue::Changed);
        }
        let pending = Pending::capture(kind, completion)?;
        if self
            .waiting
            .iter()
            .any(|p| p.overlapped == pending.overlapped)
        {
            return Err(WSAEALREADY);
        }
        self.waiting
            .try_reserve(1)
            .map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
        if let Some(nla) = &mut self.locations {
            nla.subscribe(true)?;
        }
        if let Destination::Event(event) = &pending.destination {
            event.reset();
        }
        if !returned.is_null() {
            returned.write_unaligned(0);
        }
        if self.stale() {
            if let Some(nla) = &mut self.locations {
                nla.stop();
            }
            pending.publish(STATUS_SUCCESS);
            Ok(Issue::Ready(pending))
        } else {
            pending.publish(STATUS_PENDING);
            self.waiting.push(pending);
            Ok(Issue::Queued)
        }
    }

    fn finish(&mut self, status: usize) -> Vec<Pending> {
        if let Some(nla) = &mut self.locations {
            nla.stop();
        }
        let ready = std::mem::take(&mut self.waiting);
        for pending in &ready {
            pending.publish(status);
        }
        ready
    }

    pub(super) fn cancel(mut self, notify: bool) {
        // WSALookupServiceEnd reports aborts. A final WSACleanup cancels
        // outstanding operations without posting completion notifications.
        let aborted = self.finish(STATUS_CANCELLED);
        if notify {
            for pending in aborted {
                pending.deliver(STATUS_CANCELLED);
            }
        }
    }
}

// The catalog calls this after releasing its own lock. Advance the revision
// before looking at waiters. A concurrent registration will then either see
// a stale cursor or be picked up by this pass. Publish while serialized with
// WSALookupServiceEnd, then deliver without holding either lock.
pub(in crate::misc) fn changed() {
    REVISION.fetch_add(1, Ordering::AcqRel);
    deliver_changes(None);
}

// NSI only invokes the provider after releasing its own locks. Read the
// adapters once per wakeup and complete only changed network snapshots.
pub(super) fn network_changed() {
    if let Ok(adapters) = crate::misc::iphlpapi::network_location_adapters() {
        deliver_changes(Some(&adapters));
    }
}

fn deliver_changes(adapters: Option<&[crate::misc::iphlpapi::NetworkLocationAdapter]>) {
    for key in QUERIES.keys() {
        let ready = QUERIES.with_mut(key, |cursor| {
            if cursor.changes.waiting.is_empty() {
                return Vec::new();
            }
            if let (Some(adapters), Some(nla)) = (adapters, &mut cursor.changes.locations) {
                nla.observe(adapters);
            }
            if cursor.changes.stale() {
                cursor.changes.finish(STATUS_SUCCESS)
            } else {
                Vec::new()
            }
        });
        for pending in ready.into_iter().flatten() {
            pending.deliver(STATUS_SUCCESS);
        }
    }
}

pub unsafe extern "win64" fn WSANSPIoctl(
    handle: HANDLE,
    code: u32,
    _input: *const u8,
    _input_size: u32,
    _output: *mut u8,
    _output_size: u32,
    returned: *mut u32,
    completion: *const u8,
) -> i32 {
    invoke(|| {
        let issue = QUERIES
            .with_mut(handle as usize, |cursor| {
                cursor.changes.issue(code, returned, completion)
            })
            .ok_or(WSA_INVALID_HANDLE)??;
        match issue {
            Issue::Changed => Ok(()),
            Issue::Queued => Err(WSA_IO_PENDING),
            Issue::Ready(pending) => {
                pending.deliver(STATUS_SUCCESS);
                Err(WSA_IO_PENDING)
            }
        }
    })
}

#[cfg(test)]
mod tests;
