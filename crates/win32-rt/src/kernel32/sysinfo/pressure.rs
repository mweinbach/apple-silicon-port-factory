//! Low and high physical-memory notifications. API validation and NT object
//! names follow Wine 12.0-rc2 dlls/kernelbase/memory.c, copyright 1997
//! Alexandre Julliard (LGPL-2.1-or-later). The sampler is Darwin-specific.

use crate::handles::{self, Event, KObject};
use crate::strings::to_wide_z;
use crate::types::{err, HANDLE};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

// MEMORY_RESOURCE_NOTIFICATION_TYPE, winbase.h
const LOW: usize = 0;
const HIGH: usize = 1;
const NAMES: [&str; 2] = [
    r"\KernelObjects\LowMemoryCondition",
    r"\KernelObjects\HighMemoryCondition",
];
const MIB: u64 = 1 << 20;
const SAMPLE_PERIOD: Duration = Duration::from_millis(250);

fn threshold_override(name: &str) -> Option<u32> {
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    const RRF_NOEXPAND: u32 = 1 << 28;
    let key = to_wide_z(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
    let name = to_wide_z(name);
    let mut value = 0u32;
    let mut size = 4;
    let result = unsafe {
        crate::advapi32::RegGetValueW(
            HKLM,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD | RRF_NOEXPAND,
            std::ptr::null_mut(),
            std::ptr::addr_of_mut!(value).cast(),
            &mut size,
        )
    };
    (result == err::ERROR_SUCCESS && size == 4).then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Thresholds {
    low: u64,
    high: u64,
}

impl Thresholds {
    fn load() -> Result<Self, u32> {
        Self::new(
            crate::process::physical_memory(),
            threshold_override("LowMemoryThreshold"),
            threshold_override("HighMemoryThreshold"),
        )
    }

    fn new(total: u64, low_mib: Option<u32>, high_mib: Option<u32>) -> Result<Self, u32> {
        if total == 0 {
            return Err(err::ERROR_GEN_FAILURE);
        }
        // Windows Internals, 4th ed., "Low and High Memory Notification":
        // legacy approximation of 32 MiB per 4 GiB, capped at 64 MiB.
        // Each DWORD overrides one default independently. The high default
        // is based on the default low value, even if low is overridden.
        let default_low = (total / 128).min(64 * MIB);
        let low = low_mib.map_or(default_low, |v| u64::from(v) * MIB);
        let high = high_mib.map_or(3 * default_low, |v| u64::from(v) * MIB);
        if low > high {
            // A contradictory guest configuration cannot define a neutral band.
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(Self { low, high })
    }

    fn condition(self, available: u64) -> Option<usize> {
        // Windows Internals, 6th ed., part 2, table 10-23. Strict bounds
        // leave both events clear at either threshold and between them.
        if available < self.low {
            Some(LOW)
        } else if available > self.high {
            Some(HIGH)
        } else {
            None
        }
    }
}

fn available_bytes() -> Option<u64> {
    super::measure_available_memory().map(|sample| sample.bytes)
}

type Events = [Option<Arc<Event>>; 2];

struct Observer {
    events: [Weak<Event>; 2],
    // Some while a single worker owns the polling loop. Its stop decision
    // and new handle creation are serialized by the same mutex.
    thresholds: Option<Thresholds>,
}

impl Observer {
    const fn new() -> Self {
        Self {
            events: [Weak::new(), Weak::new()],
            thresholds: None,
        }
    }

    fn live_events(&mut self) -> Events {
        // A thread's synchronization handle cache may keep an Arc after
        // CloseHandle. Named Events count live handles, including duplicates.
        self.events.each_mut().map(|slot| {
            let live = slot.upgrade().filter(|event| event.has_open_handles());
            if live.is_none() {
                *slot = Weak::new();
            }
            live
        })
    }

    fn signal(events: &Events, condition: Option<usize>) {
        // Clear the old condition first, even for a direct low-to-high jump.
        // try_take() is non-consuming for these manual-reset events.
        for (index, event) in events.iter().enumerate() {
            if let Some(event) = event {
                if Some(index) != condition && event.try_take() {
                    event.reset();
                }
            }
        }
        if let Some(event) = condition.and_then(|index| events[index].as_ref()) {
            if !event.try_take() {
                event.set();
            }
        }
    }

    fn open(
        &mut self,
        index: usize,
        load: impl FnOnce() -> Result<Thresholds, u32>,
        sample: impl FnOnce() -> Option<u64>,
        start: impl FnOnce() -> Result<(), u32>,
    ) -> Result<HANDLE, u32> {
        let events = self.live_events();
        let thresholds = match self.thresholds {
            Some(current) if events.iter().any(Option::is_some) => current,
            _ => load()?,
        };
        let Some(available) = sample() else {
            Self::signal(&events, None);
            return Err(err::ERROR_GEN_FAILURE);
        };
        let condition = thresholds.condition(available);
        if self.thresholds.is_none() {
            start()?;
        }
        self.thresholds = Some(thresholds);
        Self::signal(&events, condition);
        let event = events[index].clone().unwrap_or_else(|| {
            // The NT name enables Event's open-handle accounting. Keep these
            // kernel objects out of the application's named-event namespace.
            Arc::new(Event::new(
                true,
                condition == Some(index),
                Some(NAMES[index].into()),
            ))
        });
        self.events[index] = Arc::downgrade(&event);
        Ok(handles::insert(event))
    }

    fn poll(&mut self, sample: impl FnOnce() -> Option<u64>) -> bool {
        let events = self.live_events();
        if events.iter().all(Option::is_none) {
            *self = Self::new();
            return false;
        }
        // A transient failure cannot justify either condition. Invalidate
        // the old reading, then resume monitoring on the next tick.
        let available = sample();
        if available.is_none() {
            static WARNING: std::sync::Once = std::sync::Once::new();
            WARNING.call_once(|| log::warn!("memory notification sample unavailable"));
        }
        let condition = self
            .thresholds
            .zip(available)
            .and_then(|(t, n)| t.condition(n));
        Self::signal(&events, condition);
        true
    }
}

static OBSERVER: Mutex<Observer> = Mutex::new(Observer::new());

/// Only the observer's own objects have absolute NT names. A similarly named
/// guest event still belongs to BaseNamedObjects. Call outside handle-table
/// and registry locks since opening a notification takes the observer first.
pub(crate) fn memory_notification_name(event: &Event) -> Option<&'static str> {
    let name = event.name.as_deref()?;
    let index = NAMES.iter().position(|&nt_name| nt_name == name)?;
    let observer = crate::thread::defer_lock(&OBSERVER);
    let same = std::ptr::eq(observer.events[index].as_ptr(), event);
    (same && event.has_open_handles()).then_some(NAMES[index])
}

fn start_worker() -> Result<(), u32> {
    std::thread::Builder::new()
        .name("memory-notify".into())
        .spawn(|| loop {
            // No lock or strong event reference spans a sleep. The first
            // timeout after the last handle closes retires the worker.
            std::thread::sleep(SAMPLE_PERIOD);
            if !crate::thread::defer_lock(&OBSERVER).poll(available_bytes) {
                break;
            }
        })
        .map(|_| ())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)
}

pub(super) fn create(kind: u32) -> Result<HANDLE, u32> {
    let index = kind as usize;
    if index >= NAMES.len() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    crate::thread::defer_lock(&OBSERVER).open(
        index,
        Thresholds::load,
        available_bytes,
        start_worker,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::QueryMemoryResourceNotification;
    use crate::kernel32::sysinfo::CreateMemoryResourceNotification;
    use crate::kernel32::threads::{WaitForMultipleObjects, WaitForSingleObject};
    use crate::types::{BOOL, FALSE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};

    const FOUR_GIB: u64 = 4096 * MIB;

    fn defaults() -> Result<Thresholds, u32> {
        Thresholds::new(FOUR_GIB, None, None)
    }

    #[test]
    fn published_thresholds_override_independently_and_leave_a_neutral_band() {
        let limits = defaults().unwrap();
        assert_eq!((limits.low, limits.high), (32 * MIB, 96 * MIB));
        assert_eq!(limits.condition(limits.low - 1), Some(LOW));
        assert_eq!(limits.condition(limits.low), None);
        assert_eq!(limits.condition(limits.high), None);
        assert_eq!(limits.condition(limits.high + 1), Some(HIGH));
        let capped = Thresholds::new(u64::MAX, None, None).unwrap();
        assert_eq!((capped.low, capped.high), (64 * MIB, 192 * MIB));
        let custom = Thresholds::new(FOUR_GIB, Some(12), None).unwrap();
        assert_eq!((custom.low, custom.high), (12 * MIB, 96 * MIB));
        let custom = Thresholds::new(FOUR_GIB, None, Some(u32::MAX)).unwrap();
        assert_eq!(
            (custom.low, custom.high),
            (32 * MIB, u64::from(u32::MAX) * MIB)
        );
        assert_eq!(
            Thresholds::new(FOUR_GIB, Some(100), Some(10)),
            Err(err::ERROR_INVALID_DATA)
        );
        assert_eq!(Thresholds::new(0, None, None), Err(err::ERROR_GEN_FAILURE));
    }

    fn query(handle: HANDLE) -> BOOL {
        let mut bytes = [0xa7u8; 6];
        unsafe {
            let state = bytes.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(QueryMemoryResourceNotification(handle, state), TRUE);
            assert_eq!((bytes[0], bytes[5]), (0xa7, 0xa7));
            state.read_unaligned()
        }
    }

    #[test]
    fn sampled_notifications_share_manual_events_and_exclude_each_other() {
        let mut observer = Observer::new();
        let low = observer
            .open(LOW, defaults, || Some(MIB), || Ok(()))
            .unwrap();
        let reopen = |observer: &mut Observer, kind| {
            observer
                .open(
                    kind,
                    || panic!("reloaded active thresholds"),
                    || Some(MIB),
                    || panic!("started two workers"),
                )
                .unwrap()
        };
        let other = reopen(&mut observer, LOW);
        let high = reopen(&mut observer, HIGH);
        assert_ne!(low, other);
        let event = handles::get_as::<Event>(low).unwrap();
        assert!(event.manual_reset);
        assert!(Arc::ptr_eq(
            &event,
            &handles::get_as::<Event>(other).unwrap()
        ));
        assert_eq!(query(low), TRUE);
        assert_eq!(query(other), TRUE);
        assert_eq!(query(high), FALSE);
        let duplicate = handles::duplicate(low).unwrap();
        assert!(handles::close(low));
        assert!(handles::close(other));
        let pair = [duplicate, high];
        for (sample, expected) in [
            (Some(256 * MIB), [FALSE, TRUE]),
            (Some(0), [TRUE, FALSE]),
            (Some(48 * MIB), [FALSE, FALSE]),
            (Some(256 * MIB), [FALSE, TRUE]),
            (None, [FALSE, FALSE]),
            (Some(MIB), [TRUE, FALSE]),
        ] {
            assert!(observer.poll(|| sample));
            assert_eq!(pair.map(query), expected);
            assert_eq!(pair.map(query), expected);
            unsafe {
                assert_eq!(
                    WaitForMultipleObjects(2, pair.as_ptr(), TRUE, 0),
                    WAIT_TIMEOUT
                );
                for (handle, state) in pair.into_iter().zip(expected) {
                    let wait = if state == TRUE {
                        WAIT_OBJECT_0
                    } else {
                        WAIT_TIMEOUT
                    };
                    assert_eq!(WaitForSingleObject(handle, 0), wait);
                }
            }
        }
        let old_high = handles::get_as::<Event>(high).unwrap();
        assert!(handles::close(high));
        assert!(observer.poll(|| Some(MIB)));
        assert!(observer.events[HIGH].upgrade().is_none());
        assert!(!old_high.has_open_handles());
        assert!(handles::close(duplicate));
        // Simulate a stale HCACHE reference by retaining the Arc ourselves.
        assert!(!event.has_open_handles());
        assert!(!observer.poll(|| panic!("sampled without handles")));
        assert!(observer.thresholds.is_none());
        assert!(observer.events.iter().all(|weak| weak.upgrade().is_none()));
    }

    #[test]
    fn crossing_a_threshold_wakes_waiters_without_consuming_the_signal() {
        let mut observer = Observer::new();
        let high = observer
            .open(HIGH, defaults, || Some(0), || Ok(()))
            .unwrap();
        assert_eq!(query(high), FALSE);
        let ready = std::sync::Barrier::new(2);
        let handle_value = high as usize;
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                ready.wait();
                unsafe { WaitForSingleObject(handle_value as HANDLE, 5000) }
            });
            ready.wait();
            assert!(observer.poll(|| Some(256 * MIB)));
            assert_eq!(waiter.join().unwrap(), WAIT_OBJECT_0);
        });
        assert_eq!(query(high), TRUE);
        assert!(handles::close(high));
        assert!(!observer.poll(|| panic!("sampled without handles")));
    }

    #[test]
    fn reopen_before_worker_exit_replaces_closed_event_and_refreshes_thresholds() {
        let mut observer = Observer::new();
        let low = observer
            .open(LOW, defaults, || Some(16 * MIB), || Ok(()))
            .unwrap();
        let old = handles::get_as::<Event>(low).unwrap();
        assert_eq!(query(low), TRUE);
        assert!(handles::close(low));
        let next = observer
            .open(
                LOW,
                || Thresholds::new(FOUR_GIB, Some(8), None),
                || Some(16 * MIB),
                || panic!("worker still active"),
            )
            .unwrap();
        assert!(!Arc::ptr_eq(&old, &handles::get_as::<Event>(next).unwrap()));
        assert_eq!(query(next), FALSE);
        assert!(handles::close(next));
        assert!(!observer.poll(|| panic!("sampled without handles")));
    }

    #[test]
    fn failed_initial_read_and_worker_launch_publish_nothing() {
        let mut observer = Observer::new();
        assert_eq!(
            observer.open(HIGH, defaults, || None, || panic!("no initial sample")),
            Err(err::ERROR_GEN_FAILURE)
        );
        assert_eq!(
            observer.open(
                LOW,
                defaults,
                || Some(0),
                || Err(err::ERROR_NOT_ENOUGH_MEMORY)
            ),
            Err(err::ERROR_NOT_ENOUGH_MEMORY)
        );
        assert!(observer.thresholds.is_none());
        assert!(observer.live_events().iter().all(Option::is_none));
        let high = observer
            .open(HIGH, defaults, || Some(256 * MIB), || Ok(()))
            .unwrap();
        assert_eq!(query(high), TRUE);
        assert_eq!(
            observer.open(LOW, defaults, || None, || panic!("duplicate worker")),
            Err(err::ERROR_GEN_FAILURE)
        );
        assert_eq!(query(high), FALSE);
        assert!(observer.poll(|| Some(256 * MIB)));
        assert_eq!(query(high), TRUE);
        assert!(handles::close(high));
        assert!(!observer.poll(|| panic!("sampled without handles")));
    }

    #[test]
    fn real_read_is_waitable_and_sampler_stops_after_last_close() {
        unsafe {
            for invalid in [2, u32::MAX] {
                assert!(CreateMemoryResourceNotification(invalid).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            for kind in [LOW, HIGH] {
                crate::teb::set_last_error(0x1234);
                let handle = CreateMemoryResourceNotification(kind as u32);
                assert!(!handle.is_null());
                assert_eq!(crate::teb::last_error(), 0x1234);
                let actual = handles::get_as::<Event>(handle).unwrap();
                assert_eq!(memory_notification_name(&actual), Some(NAMES[kind]));
                let other = Arc::new(Event::new(true, false, Some(NAMES[kind].into())));
                let other_handle = handles::insert(other.clone());
                assert_eq!(memory_notification_name(&other), None);
                assert!(handles::close(other_handle));
                assert!(matches!(query(handle), TRUE | FALSE));
                assert!(matches!(
                    WaitForSingleObject(handle, 0),
                    WAIT_TIMEOUT | WAIT_OBJECT_0
                ));
                assert!(handles::close(handle));
                assert_eq!(memory_notification_name(&actual), None);
            }
        }
        let start = std::time::Instant::now();
        while crate::thread::defer_lock(&OBSERVER).thresholds.is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "sampler did not stop"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}
