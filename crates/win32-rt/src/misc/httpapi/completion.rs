//! Capture caller storage and the original completion event before any wait.
//! Never rediscover either by address/handle when a request finally arrives.
use super::{DWORD, OVERLAPPED};
use crate::handles::{self, Event};
use crate::kernel32::guest::{self, OutputBatch};
use std::mem::{offset_of, size_of};
use std::sync::Arc;

pub(super) struct Completion {
    buffer: Option<OutputBatch<1>>,
    count: Option<OutputBatch<1>>,
    header: Option<OutputBatch<1>>,
    event: Option<Arc<Event>>,
}

impl Completion {
    pub(super) unsafe fn capture(
        buffer: Option<(*mut u8, DWORD)>,
        count: *mut DWORD,
        ovl: *mut OVERLAPPED,
    ) -> Option<Self> {
        let mut ranges = Vec::with_capacity(3);
        let mut watch = |addr: usize, len: usize| {
            let end = addr.checked_add(len)?;
            if ranges.iter().any(|&(a, b)| addr < b && a < end) {
                return None;
            }
            ranges.push((addr, end));
            OutputBatch::capture([(addr, len)])
        };
        let buffer = match buffer {
            None => None,
            Some((p, n)) => Some(watch(p as usize, n as usize)?),
        };
        let count = if count.is_null() {
            None
        } else {
            Some(watch(count as usize, 4)?)
        };
        let mut event = None;
        let header = if ovl.is_null() {
            None
        } else {
            const _: () = assert!(
                offset_of!(OVERLAPPED, internal) == 0 && offset_of!(OVERLAPPED, internal_high) == 8
            );
            let span = watch(ovl as usize, size_of::<OVERLAPPED>())?;
            let bytes = guest::read(
                ovl.cast::<u8>()
                    .wrapping_add(offset_of!(OVERLAPPED, h_event)),
            )
            .ok()?;
            let handle = (usize::from_le_bytes(bytes) & !1) as crate::types::HANDLE;
            if !handle.is_null() {
                let original = handles::get_as::<Event>(handle)?;
                handles::event_access(handle, handles::EVENT_MODIFY_STATE).ok()?;
                if !Arc::ptr_eq(&original, &handles::get_as::<Event>(handle)?) {
                    return None;
                }
                event = Some(original);
            }
            Some(span.subrange(0, 16)?)
        };
        Some(Self {
            buffer,
            count,
            header,
            event,
        })
    }

    // Short-buffer and EOF returns publish the documented fields only.
    pub(super) unsafe fn publish(
        self,
        offset: usize,
        data: &[u8],
        total: DWORD,
        success: bool,
    ) -> Option<Option<Arc<Event>>> {
        let buffer = if data.is_empty() {
            None
        } else {
            Some(self.buffer?.subrange(offset, data.len())?)
        };
        let count = total.to_le_bytes();
        let mut header = [0; 16];
        header[8..].copy_from_slice(&u64::from(total).to_le_bytes());
        let ok = match (buffer, self.count, self.header.filter(|_| success)) {
            (Some(b), Some(c), Some(h)) => {
                OutputBatch::join([b, c, h])?.publish([data, &count, &header])
            }
            (Some(b), Some(c), None) => OutputBatch::join([b, c])?.publish([data, &count]),
            (Some(b), None, Some(h)) => OutputBatch::join([b, h])?.publish([data, &header]),
            (None, Some(c), Some(h)) => OutputBatch::join([c, h])?.publish([&count, &header]),
            (Some(b), None, None) => b.publish([data]),
            (None, Some(c), None) => c.publish([&count]),
            (None, None, Some(h)) => h.publish([&header]),
            (None, None, None) => true,
        };
        ok.then_some(self.event.filter(|_| success))
    }

    pub(super) unsafe fn finish(self, data: &[u8], total: DWORD) -> DWORD {
        match self.publish(0, data, total, true) {
            None => return super::ERROR_NOACCESS,
            Some(Some(event)) => event.set(),
            _ => {}
        }
        super::ERROR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::*;
    use std::ptr::null_mut;

    #[test]
    fn completion_observes_original_event_and_access() {
        unsafe {
            let first = Arc::new(Event::new(true, false, None));
            let second = Arc::new(Event::new(true, false, None));
            let mut ovl: OVERLAPPED = std::mem::zeroed();
            ovl.h_event = handles::insert_with_flags(
                first.clone(),
                handles::event_flags(handles::EVENT_SYNCHRONIZE),
            );
            assert!(Completion::capture(None, null_mut(), &mut ovl).is_none());
            assert!(handles::close(ovl.h_event));
            let h = handles::insert(first.clone());
            ovl.h_event = (h as usize | 1) as crate::types::HANDLE;
            let pending = Completion::capture(None, null_mut(), &mut ovl).unwrap();
            assert!(handles::close(h));
            ovl.h_event = handles::insert(second.clone());
            assert_eq!(pending.finish(&[], 41), super::super::ERROR_SUCCESS);
            assert_eq!(ovl.internal_high, 41);
            assert!(first.diag_state().0);
            assert!(!second.diag_state().0);
            assert!(handles::close(ovl.h_event));
        }
    }

    #[test]
    fn receive_never_publishes_into_reused_storage_or_aliases() {
        unsafe {
            let buf = VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!buf.is_null());
            let p = buf.cast::<u8>().add(1);
            let mut size = 123;
            let mut ovl: OVERLAPPED = std::mem::zeroed();
            ovl.internal = 42;
            let range = Some((p, 128));
            assert!(Completion::capture(range, p.add(64).cast(), &mut ovl).is_none());
            assert!(Completion::capture(range, &mut size, p.cast()).is_none());
            let first = Completion::capture(range, &mut size, &mut ovl).unwrap();
            assert_eq!(ResetWriteWatch(buf, 0x4000), 0);
            assert!(first.publish(16, &[7; 8], 999, false).is_some());
            assert_eq!(size, 999);
            assert_eq!(ovl.internal, 42);
            assert_eq!(guest::read::<8>(p.add(16)).unwrap(), [7; 8]);
            let pending = Completion::capture(range, &mut size, &mut ovl).unwrap();
            assert_ne!(VirtualFree(buf, 0, MEM_RELEASE), 0);
            let replacement = VirtualAlloc(buf, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(replacement, buf);
            assert_eq!(pending.finish(&[9; 32], 32), super::super::ERROR_NOACCESS);
            assert_eq!(size, 999);
            assert_eq!(ovl.internal, 42);
            assert_eq!(guest::read::<32>(p).unwrap(), [0; 32]);
            assert_ne!(VirtualFree(replacement, 0, MEM_RELEASE), 0);
        }
    }
}
