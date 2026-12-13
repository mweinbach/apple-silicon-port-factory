//! Configuration Manager notifications for the runtime HID backend.
//! Filter validation and Win64 payload layout adapted from Wine 12.0-rc2
//! dlls/cfgmgr32/notification.c, tests/cfgmgr32.c and include/cfgmgr32.h.
//! Copyright (C) 2023 Mohamad Al-Jaf, 2025 Vibhav Pant and 2005 Mike
//! McCormack. LGPL-2.1-or-later.

use super::*;
use std::collections::{HashSet, VecDeque};
use std::sync::Condvar;
use std::thread::ThreadId;

const FILTER_SIZE: u32 = 416;
const DEVICE_INTERFACE: u32 = 0;
const DEVICE_HANDLE: u32 = 1;
const DEVICE_INSTANCE: u32 = 2;
const ALL_CLASSES: u32 = 1;
const ALL_INSTANCES: u32 = 2;
const INTERFACE_ARRIVAL: u32 = 0;
const INTERFACE_REMOVAL: u32 = 1;
const REMOVAL_COMPLETE: u32 = 5;
const INSTANCE_ENUMERATED: u32 = 7;
const INSTANCE_STARTED: u32 = 8;
const INSTANCE_REMOVED: u32 = 9;

enum Filter {
    Interface(Option<[u8; 16]>),
    Handle(u32),
    Instance(Option<String>),
}

impl Filter {
    unsafe fn read(ptr: *const u8) -> Result<Self, u32> {
        if !accessible(ptr as usize, FILTER_SIZE as usize, false)
            || ptr.cast::<u32>().read_unaligned() != FILTER_SIZE
        {
            return Err(CR_INVALID_DATA);
        }
        let flags = ptr.add(4).cast::<u32>().read_unaligned();
        let kind = ptr.add(8).cast::<u32>().read_unaligned();
        if ptr.add(12).cast::<u32>().read_unaligned() != 0 {
            return Err(CR_INVALID_DATA);
        }
        let data = ptr.add(16);
        match kind {
            DEVICE_INTERFACE => {
                let class = data.cast::<[u8; 16]>().read_unaligned();
                match flags {
                    0 => Ok(Self::Interface(Some(class))),
                    ALL_CLASSES if class == [0; 16] => Ok(Self::Interface(None)),
                    _ => Err(CR_INVALID_DATA),
                }
            }
            DEVICE_HANDLE if flags == 0 => {
                let raw = data.cast::<HANDLE>().read_unaligned();
                let handle =
                    crate::handles::get_as::<hid::HidHandle>(raw).ok_or(CR_INVALID_DATA)?;
                if !handle.dev.connected() {
                    return Err(CR_NO_SUCH_DEVNODE);
                }
                // Keep the device instance number, never extend the lifetime
                // of the file handle or of the underlying HID device.
                Ok(Self::Handle(handle.dev.inst))
            }
            DEVICE_INSTANCE => {
                let text = install::read_field(data, 200, true).map_err(|_| CR_INVALID_DATA)?;
                match flags {
                    0 if !text.is_empty() => Ok(Self::Instance(Some(
                        String::from_utf16(&text).map_err(|_| CR_INVALID_DATA)?,
                    ))),
                    ALL_INSTANCES if text.is_empty() => Ok(Self::Instance(None)),
                    _ => Err(CR_INVALID_DATA),
                }
            }
            _ => Err(CR_INVALID_DATA),
        }
    }

    fn watches_hid(&self) -> bool {
        !matches!(self, Self::Interface(Some(guid)) if *guid != GUID_DEVINTERFACE_HID)
    }
}

struct Registration {
    filter: Filter,
    callback: Callback,
    context: usize,
    // Ignore an arrival that was already in the registry when we subscribed,
    // even if the backend had not yet reached the notification hook.
    initial_max: u32,
    initial_devices: HashSet<u32>,
}

struct Delivery {
    token: usize,
    action: u32,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct State {
    registrations: HashMap<usize, Registration>,
    pending: VecDeque<Delivery>,
    running: bool,
    calling: Option<(usize, ThreadId)>,
}

fn hub() -> &'static (Mutex<State>, Condvar) {
    static HUB: OnceLock<(Mutex<State>, Condvar)> = OnceLock::new();
    HUB.get_or_init(Default::default)
}

pub unsafe extern "win64" fn CM_Register_Notification(
    filter: *const u8,
    context: *mut c_void,
    callback: usize,
    handle: *mut HANDLE,
) -> u32 {
    if !accessible(handle as usize, std::mem::size_of::<HANDLE>(), true) {
        return CR_FAILURE;
    }
    handle.write_unaligned(std::ptr::null_mut());
    if callback == 0 {
        return CR_INVALID_DATA;
    }
    let filter = match Filter::read(filter) {
        Ok(filter) => filter,
        Err(cr) => return cr,
    };
    if crate::thread::NO_SPAWN.load(std::sync::atomic::Ordering::Relaxed) {
        return CR_CALL_NOT_IMPLEMENTED;
    }
    let Some(callback) = Callback::retain(callback) else {
        return CR_INVALID_DATA;
    };
    if filter.watches_hid() {
        hid::ensure_started();
    }
    // Take the snapshot and publish under the same lock. Otherwise a
    // removal could reach the hub in between and never reach the subscriber.
    // The HID hooks release the device registry before taking the hub lock.
    let mut state = hub().0.lock().unwrap();
    let (present, initial_max) = hid::devices_with_max_inst();
    let initial_devices: HashSet<_> = present.into_iter().map(|dev| dev.inst).collect();
    if let Filter::Handle(inst) = &filter {
        if !initial_devices.contains(inst) {
            return CR_NO_SUCH_DEVNODE;
        }
    }
    let token = devices::new_cookie();
    state.registrations.insert(
        token,
        Registration {
            filter,
            callback,
            context: context as usize,
            initial_max,
            initial_devices,
        },
    );
    handle.write_unaligned(token as HANDLE);
    CR_SUCCESS
}

pub extern "win64" fn CM_Unregister_Notification(handle: HANDLE) -> u32 {
    let token = handle as usize;
    let (table, complete) = hub();
    let mut state = table.lock().unwrap();
    if state.calling == Some((token, std::thread::current().id())) {
        // Windows documents that unregistering from the callback deadlocks.
        // Reject this misuse without invalidating the active registration.
        return CR_FAILURE;
    }
    let Some(registration) = state.registrations.remove(&token) else {
        return CR_INVALID_DATA;
    };
    state.pending.retain(|item| item.token != token);
    while state.calling.is_some_and(|(active, _)| active == token) {
        state = complete.wait(state).unwrap();
    }
    // Release the guest module after its last callback and outside the hub.
    drop(state);
    drop(registration);
    CR_SUCCESS
}

fn packet(kind: u32, text: &str) -> Vec<u8> {
    // CM_NOTIFY_EVENT_DATA begins with FilterType and a reserved DWORD.
    let mut data = kind.to_le_bytes().to_vec();
    data.extend_from_slice(&[0; 4]);
    if kind == DEVICE_HANDLE {
        // A surprise removal has no custom driver payload.
        data.resize(32, 0);
    } else {
        if kind == DEVICE_INTERFACE {
            data.extend_from_slice(&GUID_DEVINTERFACE_HID);
        }
        data.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    data
}

fn deliver() -> u32 {
    let (table, complete) = hub();
    loop {
        let (mut event, callback, context) = {
            let mut state = table.lock().unwrap();
            let Some(event) = state.pending.pop_front() else {
                state.running = false;
                return 0;
            };
            let Some(registration) = state.registrations.get(&event.token) else {
                continue;
            };
            let (callback, context) = (registration.callback.address(), registration.context);
            state.calling = Some((event.token, std::thread::current().id()));
            (event, callback, context)
        };
        // The Windows worker has a TEB/TLS and no HID or subscription locks
        // are held. The packet is private to this invocation. It remains
        // live while guest code runs, including a reentrant device lookup.
        unsafe {
            crate::call_guest8(
                callback,
                event.token as u64,
                context as u64,
                event.action as u64,
                event.bytes.as_mut_ptr() as u64,
                event.bytes.len() as u64,
                0,
                0,
                0,
            );
        }
        let mut state = table.lock().unwrap();
        state.calling = None;
        complete.notify_all();
    }
}

fn enqueue(instance: u32, id: &str, path: &str, arrived: bool) {
    let (table, _) = hub();
    let mut guard = table.lock().unwrap();
    let State {
        registrations,
        pending,
        running,
        ..
    } = &mut *guard;
    for (&token, registration) in registrations {
        if instance <= registration.initial_max
            && (arrived || !registration.initial_devices.remove(&instance))
        {
            continue;
        }
        let mut add = |action, kind, text| {
            pending.push_back(Delivery {
                token,
                action,
                bytes: packet(kind, text),
            })
        };
        match &registration.filter {
            Filter::Interface(None | Some(GUID_DEVINTERFACE_HID)) => {
                add(
                    if arrived {
                        INTERFACE_ARRIVAL
                    } else {
                        INTERFACE_REMOVAL
                    },
                    DEVICE_INTERFACE,
                    path,
                );
            }
            Filter::Instance(filter)
                if filter.as_deref().is_none_or(|s| s.eq_ignore_ascii_case(id)) =>
            {
                if arrived {
                    add(INSTANCE_ENUMERATED, DEVICE_INSTANCE, id);
                    add(INSTANCE_STARTED, DEVICE_INSTANCE, id);
                } else {
                    add(INSTANCE_REMOVED, DEVICE_INSTANCE, id);
                }
            }
            Filter::Handle(target) if !arrived && *target == instance => {
                add(REMOVAL_COMPLETE, DEVICE_HANDLE, "");
            }
            _ => {}
        }
    }
    if *running || pending.is_empty() {
        return;
    }
    *running = true;
    drop(guard);
    // Never run a guest callback on the backend's platform/event thread.
    // A short-lived worker drains ordered events and exits when idle.
    if let Err(error) = crate::thread::spawn(Box::new(deliver), 0, false, false) {
        let mut state = table.lock().unwrap();
        state.running = false;
        let count = state.pending.len();
        state.pending.clear();
        drop(state);
        log::warn!("CM notification worker could not start, dropped {count} events: {error}");
    }
}

// The HID backend calls only after releasing its registry and reader locks.
pub(crate) fn notify_hid_change(dev: &Device, arrived: bool) {
    super::query::signal_hid_change();
    if hub().0.lock().unwrap().registrations.is_empty() {
        return;
    }
    enqueue(
        dev.inst,
        &hid_instance_id(dev, hid_index(dev)),
        &dev.path,
        arrived,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(5);

    struct Event {
        token: usize,
        action: u32,
        bytes: Vec<u8>,
        worker: ThreadId,
        recursive_status: u32,
    }

    struct Context {
        report: Sender<Event>,
        release: Mutex<Option<Receiver<()>>>,
    }

    unsafe extern "win64" fn callback(
        handle: u64,
        context: u64,
        action: u64,
        data: u64,
        size: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state = &*(context as *const Context);
        let bytes = std::slice::from_raw_parts(data as *const u8, size as usize).to_vec();
        let event = Event {
            token: handle as usize,
            action: action as u32,
            bytes,
            worker: std::thread::current().id(),
            recursive_status: CM_Unregister_Notification(handle as HANDLE),
        };
        let _ = state.report.send(event);
        if let Some(wait) = state.release.lock().unwrap().take() {
            let _ = wait.recv_timeout(WAIT);
        }
        0
    }

    struct Watch {
        token: usize,
        events: Receiver<Event>,
        _context: Box<Context>,
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            CM_Unregister_Notification(self.token as HANDLE);
        }
    }

    impl Watch {
        fn new(kind: u32, flags: u32, target: &[u8], wait: Option<Receiver<()>>) -> Self {
            let (report, events) = mpsc::channel();
            let mut context = Box::new(Context {
                report,
                release: Mutex::new(wait),
            });
            let mut filter = [0u8; 417];
            filter[1..5].copy_from_slice(&FILTER_SIZE.to_le_bytes());
            filter[5..9].copy_from_slice(&flags.to_le_bytes());
            filter[9..13].copy_from_slice(&kind.to_le_bytes());
            filter[17..17 + target.len()].copy_from_slice(target);
            let mut handle = [0xccu8; 10];
            let token = unsafe {
                let out = handle.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    CM_Register_Notification(
                        filter.as_ptr().add(1),
                        (&mut *context as *mut Context).cast(),
                        callback as *const () as usize,
                        out
                    ),
                    CR_SUCCESS
                );
                out.read_unaligned() as usize
            };
            assert_eq!((handle[0], handle[9]), (0xcc, 0xcc));
            assert_ne!(token, 0);
            Self {
                token,
                events,
                _context: context,
            }
        }

        fn next(&self, action: u32) -> Vec<u8> {
            let event = self.events.recv_timeout(WAIT).unwrap();
            assert_eq!((event.token, event.action), (self.token, action));
            assert_ne!(event.worker, std::thread::current().id());
            assert_eq!(event.recursive_status, CR_FAILURE);
            event.bytes
        }
    }

    #[test]
    fn filter_shape_and_opaque_notification_handles_are_checked() {
        unsafe {
            let register: unsafe extern "win64" fn(
                *const u8,
                *mut c_void,
                usize,
                *mut HANDLE,
            ) -> u32 = CM_Register_Notification;
            assert_eq!(
                crate::lookup("cfgmgr32.dll", "CM_Register_Notification"),
                Some(register as *const ())
            );
            assert_eq!(register(null(), null_mut(), 0, null_mut()), CR_FAILURE);
            let mut out = std::ptr::dangling_mut();
            assert_eq!(register(null(), null_mut(), 0, &mut out), CR_INVALID_DATA);
            assert!(out.is_null());
            let mut f = [0u8; 416];
            let cb = callback as *const () as usize;
            assert_eq!(
                register(std::ptr::dangling(), null_mut(), cb, &mut out),
                CR_INVALID_DATA
            );
            assert_eq!(
                register(f.as_ptr(), null_mut(), cb, std::ptr::dangling_mut()),
                CR_FAILURE
            );
            assert_eq!(
                register(f.as_ptr(), null_mut(), cb, &mut out),
                CR_INVALID_DATA
            );
            f[..4].copy_from_slice(&FILTER_SIZE.to_le_bytes());
            f[4] = 1;
            f[16..32].copy_from_slice(&GUID_DEVINTERFACE_DISPLAY_ADAPTER);
            assert_eq!(
                register(f.as_ptr(), null_mut(), cb, &mut out),
                CR_INVALID_DATA
            );
            f[8] = 2;
            assert_eq!(
                register(f.as_ptr(), null_mut(), cb, &mut out),
                CR_INVALID_DATA
            );
            f[4] = 0;
            f[16..].fill(0x77);
            assert_eq!(
                register(f.as_ptr(), null_mut(), cb, &mut out),
                CR_INVALID_DATA
            );
            assert!(out.is_null());
            assert_eq!(CM_Unregister_Notification(null_mut()), CR_INVALID_DATA);
        }
    }

    #[test]
    fn filtered_packets_are_ordered_and_unregistration_waits_for_the_guest() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let instance = u32::MAX - 1;
        let id = r"HID\VID_0123&PID_4567\42";
        let path = r"\\?\hid#vid_0123&pid_4567#test";
        let display = Watch::new(
            DEVICE_INTERFACE,
            0,
            &GUID_DEVINTERFACE_DISPLAY_ADAPTER,
            None,
        );
        let instance_watch = Watch::new(DEVICE_INSTANCE, 0, &wide_bytes(&id.to_lowercase()), None);
        enqueue(instance, id, path, true);
        let payload = instance_watch.next(INSTANCE_ENUMERATED);
        assert_eq!(&payload[..8], &[2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&payload[8..], wide_bytes(&format!("{id}\0")));
        assert_eq!(instance_watch.next(INSTANCE_STARTED), payload);
        enqueue(instance, id, path, false);
        assert_eq!(instance_watch.next(INSTANCE_REMOVED), payload);
        drop(instance_watch);
        let (release, wait) = mpsc::channel();
        let watch = Watch::new(DEVICE_INTERFACE, ALL_CLASSES, &[], Some(wait));
        enqueue(instance, id, path, true);
        let payload = watch.next(INTERFACE_ARRIVAL);
        assert_eq!(&payload[..8], &[0; 8]);
        assert_eq!(&payload[8..24], &GUID_DEVINTERFACE_HID);
        assert_eq!(&payload[24..], wide_bytes(&format!("{path}\0")));
        enqueue(instance, id, path, false);
        let token = watch.token;
        let worker = std::thread::spawn(move || CM_Unregister_Notification(token as HANDLE));
        let deadline = Instant::now() + WAIT;
        while hub().0.lock().unwrap().registrations.contains_key(&token) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!worker.is_finished());
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), CR_SUCCESS);
        assert_eq!(CM_Unregister_Notification(token as HANDLE), CR_INVALID_DATA);
        assert!(watch.events.try_recv().is_err());
        assert!(display.events.try_recv().is_err());
    }

    #[test]
    fn hid_backend_emits_real_interface_and_surprise_removal_events() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        struct DeviceGuard(u64);
        impl Drop for DeviceGuard {
            fn drop(&mut self) {
                hid::device_removed(self.0);
            }
        }
        const ID: u64 = 0xd5_1101;
        let interface = Watch::new(DEVICE_INTERFACE, 0, &GUID_DEVINTERFACE_HID, None);
        let instance = Watch::new(DEVICE_INSTANCE, ALL_INSTANCES, &[], None);
        hid::tests::install_fake_dualsense(ID);
        let remove = DeviceGuard(ID);
        let dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == ID)
            .unwrap();
        let arrival = interface.next(INTERFACE_ARRIVAL);
        assert_eq!(&arrival[24..], wide_bytes(&format!("{}\0", dev.path)));
        let id = device_id(dev.inst).unwrap();
        let enumerated = instance.next(INSTANCE_ENUMERATED);
        assert_eq!(&enumerated[8..], wide_bytes(&format!("{id}\0")));
        assert_eq!(instance.next(INSTANCE_STARTED), enumerated);
        let (mut iface, mut info) = ([0u8; 32], [0u8; 32]);
        iface[0] = 32;
        info[0] = 32;
        let set = unsafe {
            let set = SetupDiCreateDeviceInfoList(null(), null_mut());
            assert_eq!(
                SetupDiOpenDeviceInterfaceW(
                    set,
                    to_wide_z(&dev.path).as_ptr(),
                    0,
                    iface.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, info.as_mut_ptr()), TRUE);
            assert_eq!(iface[20], SPINT_ACTIVE as u8);
            set
        };
        let open = hid::create_file(&dev.path, 0, 0).unwrap();
        assert_ne!(open, INVALID_HANDLE_VALUE);
        let handle = Watch::new(DEVICE_HANDLE, 0, &(open as usize).to_le_bytes(), None);
        let late = Watch::new(DEVICE_INTERFACE, ALL_CLASSES, &[], None);
        drop(remove);
        assert_eq!(interface.next(INTERFACE_REMOVAL), arrival);
        assert_eq!(late.next(INTERFACE_REMOVAL), arrival);
        assert_eq!(instance.next(INSTANCE_REMOVED), enumerated);
        let mut filter = [0u8; FILTER_SIZE as usize];
        filter[..4].copy_from_slice(&FILTER_SIZE.to_le_bytes());
        filter[8..12].copy_from_slice(&DEVICE_HANDLE.to_le_bytes());
        filter[16..24].copy_from_slice(&(open as usize).to_le_bytes());
        let mut token = std::ptr::dangling_mut();
        assert_eq!(
            unsafe {
                CM_Register_Notification(
                    filter.as_ptr(),
                    null_mut(),
                    callback as *const () as usize,
                    &mut token,
                )
            },
            CR_NO_SUCH_DEVNODE
        );
        assert!(token.is_null());
        let complete = handle.next(REMOVAL_COMPLETE);
        assert_eq!(&complete[..8], &[1, 0, 0, 0, 0, 0, 0, 0]);
        unsafe {
            let class = GUID_DEVINTERFACE_HID.as_ptr();
            assert_eq!(
                SetupDiEnumDeviceInterfaces(set, info.as_ptr(), class, 0, iface.as_mut_ptr()),
                TRUE
            );
            assert_eq!(iface[20], SPINT_REMOVED as u8);
            assert_eq!(
                SetupDiCreateDeviceInterfaceW(set, info.as_ptr(), class, null(), 0, null_mut()),
                FALSE
            );
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
        assert!(crate::handles::close(open));
    }
}
