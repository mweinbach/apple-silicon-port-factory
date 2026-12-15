//! Pointer device enumeration, properties and notifications for the guest's
//! injected touch and pen devices. Types and usages follow Wine 12.0-rc2
//! include/{winuser,hidusage}.h, Copyright the Wine project and 2015 Austin
//! English, LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//!
//! A registered source has a stable cursor range. Pointer IDs in a
//! WM_POINTER message identify contacts and can change on each stroke.
//! No hardware handle or host input service is exposed.

use super::*;
use crate::misc::win32u::ptp298::{self, LivePtpDevice};
use crate::types::HANDLE;
use crate::misc::win32u::prop315::has_required_ptp_usages;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, Weak};

const DEVICE_CHANGE: u32 = 0x238;
const IN_RANGE_MSG: u32 = 0x239;
const OUT_OF_RANGE_MSG: u32 = 0x23a;
pub(super) const ARRIVAL: usize = 1;
pub(super) const REMOVAL: usize = 2;
pub(super) const MAPPING_CHANGE: usize = 0x100;
pub(super) const RESOLUTION: usize = 0x200;

// Public Win32 POINTER_DEVICE_TYPE_TOUCH_PAD (winuser.h). Retail win32kfull.sys
// `_GetPointerDeviceInfoProperties` (0x1c4c9c) maps internal win32kbase.sys RIM
// type 7 (`RIMIDESetPointerDeviceType` 0x1f8ac0) to public type 4.
const POINTER_DEVICE_TYPE_TOUCH_PAD: u32 = 4;

#[derive(Clone, Copy)]
pub(super) struct Source {
    pub handle: usize,
    pub kind: u32,
    pub cursor: u32,
    pub contacts: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceInfo {
    orientation: u32,
    _pad0: u32,
    handle: usize,
    kind: u32,
    _pad1: u32,
    monitor: usize,
    first_cursor: u32,
    contacts: u16,
    product: [u16; 520],
    _pad2: u16,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Property {
    min: i32,
    max: i32,
    physical_min: i32,
    physical_max: i32,
    unit: u32,
    exponent: u32,
    page: u16,
    usage: u16,
}

const _: () = assert!(size_of::<DeviceInfo>() == 1080 && size_of::<Property>() == 28);

impl Source {
    fn info(self, monitor: usize) -> DeviceInfo {
        let (kind, name) = match self.kind {
            PT_PEN => (2, "Synthetic pen"),
            _ if self.handle == usize::MAX => (3, "Touch injection"),
            _ => (3, "Synthetic touch"),
        };
        let mut product = [0; 520];
        for (unit, dst) in name.encode_utf16().zip(&mut product) {
            *dst = unit;
        }
        DeviceInfo {
            // POINTER_DEVICE_INFO specifies zero orientation for injection.
            orientation: 0,
            _pad0: 0,
            handle: self.handle,
            kind,
            _pad1: 0,
            monitor,
            first_cursor: self.cursor,
            contacts: self.contacts,
            product,
            _pad2: 0,
        }
    }

    fn properties(self, screen: RECT) -> Vec<Property> {
        let dpi = window::dpi();
        let axis = |usage, first: i32, end: i32| {
            // Synthetic devices use physical pixels from the desktop origin.
            // InjectTouchInput uses absolute desktop coordinates instead.
            let min = if self.handle == usize::MAX { first } else { 0 };
            let span = (i64::from(end) - i64::from(first) - 1).max(0);
            Property {
                min,
                max: (i64::from(min) + span).min(i64::from(i32::MAX)) as i32,
                physical_min: 0,
                physical_max: himetric(span, dpi),
                unit: 0x11,     // HID SI linear, centimeters
                exponent: 0x0d, // 10^-3 cm per HIMETRIC unit
                page: 1,
                usage,
            }
        };
        let digitizer = |usage, min, max| Property {
            min,
            max,
            physical_min: 0,
            physical_max: 0,
            unit: 0,
            exponent: 0,
            page: 0x0d,
            usage,
        };
        let mut items = vec![
            axis(0x30, screen.left, screen.right),
            axis(0x31, screen.top, screen.bottom),
            digitizer(0x30, 0, 1024), // tip pressure
            digitizer(0x32, 0, 1),    // in range
            digitizer(0x42, 0, 1),    // tip switch
        ];
        if self.kind == PT_PEN {
            items.extend([
                digitizer(0x3d, -90, 90),
                digitizer(0x3e, -90, 90),
                digitizer(0x44, 0, 1), // barrel switch
            ]);
        }
        items
    }
}

unsafe fn copy_records<T: Copy>(count: *mut u32, out: *mut u8, values: &[T]) -> BOOL {
    if count.is_null() {
        return fail(INVALID);
    }
    if !guest::valid(count as usize, 4, true)
        || (!out.is_null() && !guest::valid(count as usize, 4, false))
    {
        return fail(err::ERROR_NOACCESS);
    }
    let needed = values.len() as u32;
    if !out.is_null() {
        if count.read_unaligned() < needed {
            count.write_unaligned(needed);
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if !values.is_empty() {
            let bytes = std::mem::size_of_val(values);
            if !guest::valid(out as usize, bytes, true) {
                return fail(err::ERROR_NOACCESS);
            }
            std::ptr::copy_nonoverlapping(values.as_ptr().cast(), out, bytes);
        }
    }
    count.write_unaligned(needed);
    TRUE
}

fn live_valid_ptp_device(handle: usize) -> Option<LivePtpDevice> {
    let dev = ptp298::live_ptp_device(handle)?;
    if dev.live.upgrade().is_none() || !has_required_ptp_usages(&dev.usages) {
        return None;
    }
    Some(dev)
}

fn ptp_device_info(dev: &LivePtpDevice) -> DeviceInfo {
    let mut product = [0u16; 520];
    for (unit, dst) in "Synthetic touchpad".encode_utf16().zip(&mut product) {
        *dst = unit;
    }
    DeviceInfo {
        orientation: 0,
        _pad0: 0,
        handle: dev.handle,
        kind: POINTER_DEVICE_TYPE_TOUCH_PAD,
        _pad1: 0,
        // Retail win32kbase.sys `RIMIDECreatePointerDeviceInfo` (0x1f902d..0x1f9045):
        // indirect Precision Touchpad (internal type 7) has NULL monitor binding.
        monitor: 0,
        first_cursor: dev.cursor,
        contacts: dev.max_contacts.min(u16::MAX as u32) as u16,
        product,
        _pad2: 0,
    }
}

fn ptp_device_properties(dev: &LivePtpDevice) -> Vec<Property> {
    dev.usages
        .iter()
        .map(|u| Property {
            min: u.logical_minimum,
            max: u.logical_maximum,
            physical_min: u.physical_minimum,
            physical_max: u.physical_maximum,
            unit: u32::from(u.unit),
            exponent: u32::from(u.exponent),
            page: u.page,
            usage: u.usage,
        })
        .collect()
}

pub unsafe extern "win64" fn GetPointerDevices(count: *mut u32, out: *mut u8) -> BOOL {
    // Input is mapped across the virtual desktop. There is no unique
    // HMONITOR when the mapping spans multiple displays.
    let monitor = match crate::macos::display::monitors().as_slice() {
        [m] => crate::user32::monitor::hmonitor_for_id(m.id),
        _ => 0,
    };
    let sources = injection::sources();
    let mut infos: Vec<DeviceInfo> = sources
        .into_iter()
        .map(|source| source.info(monitor))
        .collect();
    for ptp in ptp298::live_ptp_devices() {
        if ptp.live.upgrade().is_some() && has_required_ptp_usages(&ptp.usages) {
            infos.push(ptp_device_info(&ptp));
        }
    }
    copy_records(count, out, &infos)
}

pub unsafe extern "win64" fn GetPointerDeviceProperties(
    device: HANDLE,
    count: *mut u32,
    out: *mut u8,
) -> BOOL {
    let handle = device as usize;
    if let Some(source) = injection::source(handle) {
        return copy_records(count, out, &source.properties(misc::virtual_screen()));
    }
    if let Some(ptp) = live_valid_ptp_device(handle) {
        return copy_records(count, out, &ptp_device_properties(&ptp));
    }
    fail(err::ERROR_INVALID_HANDLE)
}

pub(in crate::user32::input) fn is_pointer_source(handle: usize) -> bool {
    injection::source(handle).is_some() || live_valid_ptp_device(handle).is_some()
}

fn raw_value(contact: &Contact, property: Property, screen: RECT) -> Option<i32> {
    let p = contact.pointer();
    let relative = p.source != usize::MAX;
    match (property.page, property.usage) {
        (1, 0x30) => p
            .raw_pixel
            .x
            .checked_sub(if relative { screen.left } else { 0 }),
        (1, 0x31) => p
            .raw_pixel
            .y
            .checked_sub(if relative { screen.top } else { 0 }),
        (0x0d, 0x30) => Some(match contact {
            Contact::Touch(t) => t.pressure as i32,
            Contact::Pen(t) => t.pressure as i32,
        }),
        (0x0d, 0x32) => Some((p.flags & IN_RANGE != 0) as i32),
        (0x0d, 0x42) => Some((p.flags & IN_CONTACT != 0) as i32),
        _ => match contact {
            Contact::Pen(pen) => match property.usage {
                0x3d => Some(pen.x_tilt),
                0x3e => Some(pen.y_tilt),
                0x44 => Some((pen.flags & 1 != 0) as i32),
                _ => None,
            },
            _ => None,
        },
    }
}

pub unsafe extern "win64" fn GetRawPointerDeviceData(
    id: u32,
    history: u32,
    count: u32,
    properties: *const u8,
    values: *mut i32,
) -> BOOL {
    if history == 0 || count == 0 || properties.is_null() || values.is_null() {
        return fail(INVALID);
    }
    let frame = match current(id) {
        Ok(frame) => frame,
        Err(e) => return fail(e),
    };
    let Some(contact) = frame.find(id) else {
        return fail(INVALID);
    };
    let Some(source) = injection::source(contact.pointer().source) else {
        return fail(NO_DATA);
    };
    // The injection queue delivers one immutable, uncoalesced frame.
    if history != 1 || source.kind != contact.pointer().kind {
        return fail(NO_DATA);
    }
    let screen = misc::virtual_screen();
    let supported = source.properties(screen);
    let count = count as usize;
    if count > supported.len() {
        return fail(INVALID);
    }
    if !guest::valid(properties as usize, count * size_of::<Property>(), false)
        || !guest::valid(values as usize, count * 4, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    // Snapshot before writing. An invalid trailing descriptor must not
    // leave a partially updated row, including when the arrays overlap.
    let mut row = Vec::with_capacity(count);
    for i in 0..count {
        let p = properties.cast::<Property>().add(i).read_unaligned();
        if !supported.contains(&p) {
            return fail(INVALID);
        }
        let Some(v) = raw_value(contact, p, screen) else {
            return fail(INVALID);
        };
        row.push(v);
    }
    for (i, value) in row.into_iter().enumerate() {
        values.add(i).write_unaligned(value);
    }
    TRUE
}

struct Recipient {
    queue: Weak<message::Queue>,
    range: bool,
}

static RECIPIENTS: OnceLock<Mutex<HashMap<usize, Recipient>>> = OnceLock::new();

pub unsafe extern "win64" fn RegisterPointerDeviceNotifications(hwnd: HWND, range: BOOL) -> BOOL {
    let hwnd = hwnd as usize;
    let Some(w) = window::get(hwnd) else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    if !misc::same_desktop(crate::teb::thread_id(), w.tid) {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let Some(queue) = message::queue_of(w.tid) else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    let mut map = RECIPIENTS.get_or_init(Default::default).lock().unwrap();
    if !window::exists(hwnd) {
        return fail(e::INVALID_WINDOW_HANDLE);
    }
    map.insert(
        hwnd,
        Recipient {
            queue: Arc::downgrade(&queue),
            range: range != FALSE,
        },
    );
    TRUE
}

pub(super) fn forget(hwnd: usize) {
    if let Some(map) = RECIPIENTS.get() {
        map.lock().unwrap().remove(&hwnd);
    }
}

// Called with the device lock held. Only enqueue messages. Never run a
// window procedure, including when notification originates on the host UI
// thread. lParam identifies the guest source associated with the change.
fn notify(handle: usize, msg: u32, change: usize) {
    let Some(map) = RECIPIENTS.get() else { return };
    let time = tick_ms();
    let pt = crate::user32::cursor::cursor_pos();
    map.lock().unwrap().retain(|&hwnd, recipient| {
        let Some(queue) = recipient.queue.upgrade() else {
            return false;
        };
        if msg == DEVICE_CHANGE || recipient.range {
            queue.post(MSG {
                hwnd,
                message: msg,
                wparam: change,
                lparam: handle as isize,
                time,
                pt,
                l_private: 0,
            });
        }
        true
    });
}

pub(super) fn changed(handle: usize, reason: usize) {
    notify(handle, DEVICE_CHANGE, reason);
}

pub(super) fn range(handle: usize, was_in: bool, is_in: bool) {
    if was_in != is_in {
        notify(
            handle,
            if is_in {
                IN_RANGE_MSG
            } else {
                OUT_OF_RANGE_MSG
            },
            0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, peek};
    use super::*;
    use crate::user32::input;
    use std::ptr::null_mut;

    #[test]
    fn device_entry_points_have_typed_user32_bindings() {
        macro_rules! check {
            ($name:ident($($t:ty),*)) => {{
                let f: unsafe extern "win64" fn($($t),*) -> BOOL = input::$name;
                assert_eq!(crate::lookup("user32.dll", stringify!($name)), Some(f as *const ()));
            }};
        }
        check!(GetPointerDevices(*mut u32, *mut u8));
        check!(GetPointerDeviceProperties(HANDLE, *mut u32, *mut u8));
        check!(GetRawPointerDeviceData(u32, u32, u32, *const u8, *mut i32));
        check!(RegisterPointerDeviceNotifications(HWND, BOOL));
    }

    unsafe fn count_devices() -> u32 {
        let mut count = 0;
        assert_eq!(GetPointerDevices(&mut count, null_mut()), TRUE);
        count
    }

    #[test]
    fn pen_device_reports_raw_data_and_announces_arrival_range_and_removal() {
        fixture("PointerPenDevice", |hwnd| unsafe {
            let before = count_devices();
            assert_eq!(GetPointerDevices(null_mut(), null_mut()), FALSE);
            assert_eq!(RegisterPointerDeviceNotifications(null_mut(), TRUE), FALSE);
            assert_eq!(RegisterPointerDeviceNotifications(hwnd, TRUE), TRUE);
            let handle = CreateSyntheticPointerDevice(PT_PEN, 1, 3);
            assert_ne!(handle, 0);
            let device = handle as HANDLE;
            let arrival = peek(hwnd, DEVICE_CHANGE);
            assert_eq!((arrival.wparam, arrival.lparam as usize), (ARRIVAL, handle));
            let expected = before + 1;
            assert_eq!(count_devices(), expected);
            let mut list = vec![0xbcu8; 1080 * expected as usize + 2];
            let ptr = list.as_mut_ptr().add(1);
            let mut count = before;
            assert_eq!(GetPointerDevices(&mut count, ptr), FALSE);
            assert_eq!(count, expected);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(list.iter().all(|&v| v == 0xbc));
            assert_eq!(GetPointerDevices(&mut count, ptr), TRUE);
            let device_info = (0..count as usize)
                .map(|i| ptr.cast::<DeviceInfo>().add(i).read_unaligned())
                .find(|item| item.handle == handle)
                .unwrap();
            assert_eq!(
                (
                    device_info.kind,
                    device_info.contacts,
                    device_info.orientation
                ),
                (2, 1, 0)
            );
            assert!(device_info.first_cursor > 1 && device_info.product[0] != 0);
            assert_eq!((list[0], list[list.len() - 1]), (0xbc, 0xbc));
            let screen = misc::virtual_screen();
            let (mut logical, mut actual) = (RECT::default(), RECT::default());
            assert_eq!(
                input::GetPointerDeviceRects(device, &mut logical, &mut actual),
                TRUE
            );
            assert_eq!(actual, screen);
            let mut props = [0xccu8; 8 * 28 + 2];
            let desc = props.as_mut_ptr().add(1);
            count = 3;
            assert_eq!(GetPointerDeviceProperties(device, &mut count, desc), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(count, 8);
            assert_eq!(props, [0xcc; 8 * 28 + 2]);
            assert_eq!(GetPointerDeviceProperties(device, &mut count, desc), TRUE);
            assert_eq!((props[0], props[225]), (0xcc, 0xcc));

            let mut raw = [0u8; 153];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(PT_PEN);
            let mut pen: Pen = std::mem::zeroed();
            pen.pointer.kind = PT_PEN;
            pen.pointer.pixel = POINT {
                x: 55 - screen.left,
                y: 65 - screen.top,
            };
            pen.pointer.flags = DOWN | IN_RANGE | IN_CONTACT;
            pen.flags = 1;
            pen.mask = 15;
            pen.pressure = 701;
            pen.x_tilt = 9;
            pen.y_tilt = -12;
            p.add(8).cast::<Pen>().write_unaligned(pen);
            assert_eq!(InjectSyntheticPointerInput(handle, p, 1), TRUE);
            assert_eq!(peek(hwnd, IN_RANGE_MSG).lparam as usize, handle);
            let id = peek(hwnd, WM_POINTERDOWN).wparam as u16 as u32;
            let mut output = [0xfcu8; 34];
            let values = output.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(GetRawPointerDeviceData(id, 2, count, desc, values), FALSE);
            assert_eq!(crate::teb::last_error(), NO_DATA);
            let invalid = desc.add(7 * 28 + 26).cast::<u16>();
            let saved = invalid.read_unaligned();
            invalid.write_unaligned(0xdead);
            assert_eq!(GetRawPointerDeviceData(id, 1, count, desc, values), FALSE);
            assert_eq!(output, [0xfc; 34]);
            invalid.write_unaligned(saved);
            assert_eq!(GetRawPointerDeviceData(id, 1, count, desc, values), TRUE);
            assert_eq!(
                values.cast::<[i32; 8]>().read_unaligned(),
                [55 - screen.left, 65 - screen.top, 701, 1, 1, 9, -12, 1]
            );
            assert_eq!((output[0], output[33]), (0xfc, 0xfc));
            pen.pointer.flags = UP;
            p.add(8).cast::<Pen>().write_unaligned(pen);
            assert_eq!(InjectSyntheticPointerInput(handle, p, 1), TRUE);
            assert_eq!(peek(hwnd, OUT_OF_RANGE_MSG).lparam as usize, handle);
            assert_eq!(peek(hwnd, WM_POINTERUP).wparam as u16 as u32, id);
            DestroySyntheticPointerDevice(handle);
            let removal = peek(hwnd, DEVICE_CHANGE);
            assert_eq!((removal.wparam, removal.lparam as usize), (REMOVAL, handle));
            assert_eq!(count_devices(), before);
            assert_eq!(GetPointerDeviceProperties(device, &mut count, desc), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                input::GetPointerDeviceRects(device, &mut logical, &mut actual),
                FALSE
            );
        });
    }

    #[test]
    fn single_contact_nt_query_uses_the_requested_id_and_range_registration_is_replaceable() {
        fixture("PointerDeviceContacts", |hwnd| unsafe {
            assert_eq!(RegisterPointerDeviceNotifications(hwnd, TRUE), TRUE);
            assert_eq!(RegisterPointerDeviceNotifications(hwnd, FALSE), TRUE);
            let handle = CreateSyntheticPointerDevice(PT_TOUCH, 2, 3);
            assert_ne!(handle, 0);
            assert_eq!(peek(hwnd, DEVICE_CHANGE).wparam, ARRIVAL);
            let screen = misc::virtual_screen();
            let mut raw = [0u8; 304];
            for index in 0..2 {
                let p = raw.as_mut_ptr().add(152 * index);
                let mut touch: Touch = std::mem::zeroed();
                touch.pointer.id = 11 + index as u32;
                touch.pointer.kind = PT_TOUCH;
                touch.pointer.flags = DOWN | IN_RANGE | IN_CONTACT;
                touch.pointer.pixel = POINT {
                    x: 55 - screen.left + index as i32 * 10,
                    y: 65 - screen.top,
                };
                touch.mask = 4;
                touch.pressure = 600 + index as u32;
                p.cast::<u32>().write_unaligned(PT_TOUCH);
                p.add(8).cast::<Touch>().write_unaligned(touch);
            }
            assert_eq!(InjectSyntheticPointerInput(handle, raw.as_ptr(), 2), TRUE);
            let mut event = MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut event,
                    hwnd,
                    IN_RANGE_MSG,
                    IN_RANGE_MSG,
                    message::PM_REMOVE
                ),
                FALSE
            );
            let first = peek(hwnd, WM_POINTERDOWN).wparam as u16 as u32;
            let second = peek(hwnd, WM_POINTERDOWN).wparam as u16 as u32;
            assert_ne!(first, second);
            let mut one = 1u32;
            let counter = &mut one as *mut u32;
            let mut record = [0x3cu8; 146];
            let out = record.as_mut_ptr().add(1);
            assert_eq!(
                crate::misc::win32u::NtUserGetPointerInfoList(
                    second, PT_TOUCH, 0, 0, 144, counter, counter, out
                ),
                TRUE
            );
            let sample = out.cast::<Touch>().read_unaligned();
            assert_eq!((one, sample.pointer.id, sample.pressure), (1, second, 601));
            assert_eq!((record[0], record[145]), (0x3c, 0x3c));
            let mut descriptor = [0u8; 140];
            let mut count = 5;
            assert_eq!(
                GetPointerDeviceProperties(handle as HANDLE, &mut count, descriptor.as_mut_ptr()),
                TRUE
            );
            assert_eq!(count, 5);
            let mut pressure = 0;
            assert_eq!(
                GetRawPointerDeviceData(second, 1, 1, descriptor.as_ptr().add(56), &mut pressure),
                TRUE
            );
            assert_eq!(pressure, 601);
            assert_eq!(RegisterPointerDeviceNotifications(hwnd, TRUE), TRUE);
            DestroySyntheticPointerDevice(handle);
            assert_eq!(peek(hwnd, OUT_OF_RANGE_MSG).lparam as usize, handle);
            assert_eq!(peek(hwnd, DEVICE_CHANGE).wparam, REMOVAL);
        });
    }

    #[test]
    fn ptp_device_enumeration_requires_valid_hid_usages_and_ends_on_remove() {
        use crate::misc::win32u::{
            NtUserGetPointerDevice, NtUserGetPointerDeviceCursors,
            NtUserGetPointerDeviceInputSpace, NtUserGetPointerDeviceOrientation,
        };
        use crate::user32::input::ext::{initialize_input_device_injection, remove_input_device, UsageProperties};
        const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
        const HID_USAGE_X: u16 = 0x30;
        const HID_USAGE_Y: u16 = 0x31;
        const HID_PAGE_BUTTON: u16 = 0x09;
        const HID_USAGE_BUTTON_1: u16 = 0x01;
        const HID_PAGE_DIGITIZER: u16 = 0x0D;
        const HID_USAGE_TIP_SWITCH: u16 = 0x42;
        const HID_USAGE_CONFIDENCE: u16 = 0x47;
        const HID_USAGE_CONTACT_ID: u16 = 0x51;

        struct PtpGuard(usize);
        impl Drop for PtpGuard {
            fn drop(&mut self) {
                if self.0 != 0 {
                    let _ = remove_input_device(self.0);
                }
            }
        }

        let mk_usage = |page: u16, usage: u16, lo: i32, hi: i32| UsageProperties {
            level: 1,
            page,
            usage,
            logical_minimum: lo,
            logical_maximum: hi,
            unit: 0x11,
            exponent: 0x0e,
            count: 1,
            physical_minimum: lo,
            physical_maximum: hi,
        };

        fixture("PointerPtpDevice", move |_hwnd| unsafe {
            let before = count_devices();

            // Incomplete (0x0D, 0x05) device missing Confidence (0x0D/0x47) must not enumerate.
            let incomplete_usages = [
                mk_usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 0, 1000),
                mk_usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 0, 800),
                mk_usage(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 1),
                mk_usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 5),
                mk_usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_1, 0, 1),
            ];
            let mut h_bad: HANDLE = null_mut();
            assert_eq!(
                initialize_input_device_injection(
                    HID_PAGE_DIGITIZER,
                    0x05,
                    incomplete_usages.as_ptr(),
                    incomplete_usages.len() as u32,
                    null_mut(),
                    3,
                    &mut h_bad,
                ),
                TRUE
            );
            let bad_guard = PtpGuard(h_bad as usize);
            assert_eq!(count_devices(), before);
            assert!(!is_pointer_source(bad_guard.0));
            let mut prop_n = 0u32;
            assert_eq!(GetPointerDeviceProperties(h_bad, &mut prop_n, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            drop(bad_guard);

            // Genuine clickpad PTP with all required HID usages enumerates as type 4 (internal 7).
            let valid_usages = [
                mk_usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 0, 1200),
                mk_usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 0, 900),
                mk_usage(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 1),
                mk_usage(HID_PAGE_DIGITIZER, HID_USAGE_CONFIDENCE, 0, 1),
                mk_usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 5),
                mk_usage(HID_PAGE_DIGITIZER, 0x55, 1, 5),
                mk_usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_1, 0, 1),
            ];
            let mut h_ptp: HANDLE = null_mut();
            assert_eq!(
                initialize_input_device_injection(
                    HID_PAGE_DIGITIZER,
                    0x05,
                    valid_usages.as_ptr(),
                    valid_usages.len() as u32,
                    null_mut(),
                    3,
                    &mut h_ptp,
                ),
                TRUE
            );
            let ptp_guard = PtpGuard(h_ptp as usize);
            assert!(is_pointer_source(ptp_guard.0));
            let expected = before + 1;
            assert_eq!(count_devices(), expected);

            let mut list = vec![0xabu8; 1080 * expected as usize + 2];
            let ptr = list.as_mut_ptr().add(1);
            let mut count = expected;
            assert_eq!(GetPointerDevices(&mut count, ptr), TRUE);
            let info = (0..count as usize)
                .map(|i| ptr.cast::<DeviceInfo>().add(i).read_unaligned())
                .find(|d| d.handle == ptp_guard.0)
                .expect("live PTP device must appear in GetPointerDevices");
            assert_eq!(
                (info.kind, info.monitor, info.orientation, info.contacts),
                (POINTER_DEVICE_TYPE_TOUCH_PAD, 0, 0, 5)
            );
            assert!(info.first_cursor > 1 && info.product[0] != 0);
            assert_eq!((list[0], list[list.len() - 1]), (0xab, 0xab));

            // Cross-API consistency: NtUserGetPointerDevice, properties, rects, cursors, orientation, input space.
            let mut single = [0x55u8; 1082];
            assert_eq!(NtUserGetPointerDevice(h_ptp, single.as_mut_ptr().add(1)), TRUE);
            let single_info = single.as_ptr().add(1).cast::<DeviceInfo>().read_unaligned();
            assert_eq!((single_info.handle, single_info.kind, single_info.contacts), (ptp_guard.0, 4, 5));

            let mut props_raw = vec![0xddu8; valid_usages.len() * 28 + 2];
            let mut pn = 2u32;
            assert_eq!(GetPointerDeviceProperties(h_ptp, &mut pn, props_raw.as_mut_ptr().add(1)), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(pn, valid_usages.len() as u32);
            assert_eq!(GetPointerDeviceProperties(h_ptp, &mut pn, props_raw.as_mut_ptr().add(1)), TRUE);
            let first_prop = props_raw.as_ptr().add(1).cast::<Property>().read_unaligned();
            assert_eq!((first_prop.page, first_prop.usage, first_prop.min, first_prop.max), (1, 0x30, 0, 1200));

            let (mut logical, mut actual) = (RECT::default(), RECT::default());
            assert_eq!(input::GetPointerDeviceRects(h_ptp, &mut logical, &mut actual), TRUE);
            let mut cn = 0u32;
            assert_eq!(NtUserGetPointerDeviceCursors(h_ptp, &mut cn, null_mut()), TRUE);
            assert_eq!(cn, 1);
            let mut orient = 99u32;
            assert_eq!(NtUserGetPointerDeviceOrientation(h_ptp, &mut orient), TRUE);
            assert_eq!(orient, 0);
            let mut luid = 0u64;
            assert_eq!(NtUserGetPointerDeviceInputSpace(h_ptp, &mut luid), TRUE);

            // Lifetime ends immediately with remove_input_device across every API.
            let stale = h_ptp;
            drop(ptp_guard);
            assert_eq!(count_devices(), before);
            assert!(!is_pointer_source(stale as usize));
            assert_eq!(NtUserGetPointerDevice(stale, single.as_mut_ptr().add(1)), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetPointerDeviceProperties(stale, &mut pn, props_raw.as_mut_ptr().add(1)), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(input::GetPointerDeviceRects(stale, &mut logical, &mut actual), FALSE);
            assert_eq!(NtUserGetPointerDeviceCursors(stale, &mut cn, null_mut()), FALSE);
            assert_eq!(NtUserGetPointerDeviceOrientation(stale, &mut orient), FALSE);
            assert_eq!(NtUserGetPointerDeviceInputSpace(stale, &mut luid), FALSE);
        });
    }
}
