//! InjectTouchInput and HSYNTHETICPOINTERDEVICE. These devices belong
//! exclusively to the guest desktop and never call native input services.

use super::devices as notifications;
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const MAX_CONTACTS: usize = 256;
const MAX_DEVICES: usize = 64;
const SYNTHETIC_STRIDE: usize = 152; // POINTER_TYPE_INFO, union at +8
const WM_POINTERENTER: u32 = 0x0249;
const WM_POINTERLEAVE: u32 = 0x024a;
const BUSY: u32 = 170;
const NOT_READY: u32 = 21;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clock {
    System,
    Milliseconds(u32),
    Performance(u64),
}

#[derive(Clone)]
struct Device {
    kind: u32,
    limit: usize,
    cursor: u32,
    revision: u64,
    clock: Clock,
    active: BTreeMap<u32, Contact>,
}

static NEXT_DEVICE: AtomicUsize = AtomicUsize::new(0x5a00_0000);
static NEXT_ID: AtomicU32 = AtomicU32::new(0);
static DEVICES: OnceLock<Mutex<HashMap<usize, Device>>> = OnceLock::new();

fn devices() -> &'static Mutex<HashMap<usize, Device>> {
    DEVICES.get_or_init(Default::default)
}

fn source_handle(id: usize) -> usize {
    if id == 0 {
        usize::MAX
    } else {
        id
    }
}

fn describe(id: usize, device: &Device) -> notifications::Source {
    notifications::Source {
        handle: source_handle(id),
        kind: device.kind,
        cursor: device.cursor,
        contacts: device.limit as u16,
    }
}

pub(super) fn source(handle: usize) -> Option<notifications::Source> {
    let id = match handle {
        0 => return None,
        usize::MAX => 0,
        id => id,
    };
    devices()
        .lock()
        .unwrap()
        .get(&id)
        .map(|device| describe(id, device))
}

pub(super) fn sources() -> Vec<notifications::Source> {
    let mut list: Vec<_> = devices()
        .lock()
        .unwrap()
        .iter()
        .map(|(&id, device)| describe(id, device))
        .collect();
    list.sort_unstable_by_key(|d| d.cursor);
    list
}

/// The previous pixel coordinate space no longer identifies the same
/// physical contacts after a mode change. Invalidate any in-progress
/// frame, including frames temporarily inside WM_NCHITTEST.
pub(in crate::user32) fn display_changed() {
    if let Some(all) = DEVICES.get() {
        for (&id, device) in all.lock().unwrap().iter_mut() {
            let had_contacts = !device.active.is_empty();
            device.active.clear();
            device.revision = device.revision.wrapping_add(1);
            notifications::range(source_handle(id), had_contacts, false);
            notifications::changed(source_handle(id), notifications::RESOLUTION);
        }
    }
}

pub(super) fn forget(hwnd: usize) {
    if let Some(all) = DEVICES.get() {
        let mut all = all.lock().unwrap();
        for (&id, device) in all.iter_mut() {
            let before = device.active.len();
            device.active.retain(|_, v| v.pointer().target != hwnd);
            if before != device.active.len() {
                device.revision = device.revision.wrapping_add(1);
                notifications::range(source_handle(id), true, !device.active.is_empty());
            }
        }
    }
}

fn create(kind: u32, count: u32, mode: u32, synthetic: bool) -> Result<usize, u32> {
    if !matches!(kind, PT_TOUCH | PT_PEN)
        || !(1..=3).contains(&mode)
        || !(1..=MAX_CONTACTS as u32).contains(&count)
        || (kind == PT_PEN && count != 1)
    {
        return Err(INVALID);
    }
    if mode == 2 {
        log::warn!("user32 pointer injection does not provide indirect contact visualization");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if !misc::station::on_interactive_station() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut all = devices().lock().unwrap();
    let id = if synthetic {
        if all.len() >= MAX_DEVICES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        NEXT_DEVICE.fetch_add(4, Ordering::Relaxed)
    } else {
        0
    };
    let (cursor, revision, change) = if let Some(old) = all.get(&id) {
        if !old.active.is_empty() {
            return Err(BUSY);
        }
        let change = (old.limit != count as usize).then_some(notifications::MAPPING_CHANGE);
        (old.cursor, old.revision.wrapping_add(1), change)
    } else {
        // Reserve a distinct range for the lifetime of each injection
        // source, including reconfiguration of the default touch device.
        let cursor = (0..=MAX_DEVICES)
            .map(|i| 2 + (i * MAX_CONTACTS) as u32)
            .find(|base| all.values().all(|d| d.cursor != *base))
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        (cursor, 1, Some(notifications::ARRIVAL))
    };
    all.insert(
        id,
        Device {
            kind,
            limit: count as usize,
            cursor,
            revision,
            clock: Clock::System,
            active: BTreeMap::new(),
        },
    );
    if let Some(change) = change {
        notifications::changed(source_handle(id), change);
    }
    Ok(id)
}

pub unsafe extern "win64" fn InitializeTouchInjection(count: u32, mode: u32) -> BOOL {
    create(PT_TOUCH, count, mode, false).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn CreateSyntheticPointerDevice(
    kind: u32,
    count: u32,
    mode: u32,
) -> usize {
    create(kind, count, mode, true).unwrap_or_else(|e| fail(e) as usize)
}

pub unsafe extern "win64" fn DestroySyntheticPointerDevice(device: usize) {
    let mut all = devices().lock().unwrap();
    if let Some(removed) = (device != 0).then(|| all.remove(&device)).flatten() {
        notifications::range(device, !removed.active.is_empty(), false);
        notifications::changed(device, notifications::REMOVAL);
        return;
    }
    drop(all);
    if super::super::ext::remove_input_device(device) {
        return;
    }
    fail(err::ERROR_INVALID_HANDLE);
}

unsafe fn stamp(first: &PointerInfo, device: &Device) -> Result<(Clock, u32, u64), u32> {
    let mut qpc = 0i64;
    crate::kernel32::time::QueryPerformanceCounter(&mut qpc);
    let now = tick_ms();
    let previous = (!device.active.is_empty()).then_some(device.clock);
    let result = match (first.time, first.performance) {
        (0, 0) => (Clock::System, now, qpc as u64),
        (time, 0) => {
            if (now.wrapping_sub(time) as i32) < 0 {
                return Err(INVALID);
            }
            if let Some(Clock::Milliseconds(old)) = previous {
                if time == old {
                    return Err(NOT_READY);
                }
                if (time.wrapping_sub(old) as i32) < 0 {
                    return Err(INVALID);
                }
            }
            let diff = u64::from(now.wrapping_sub(time));
            (
                Clock::Milliseconds(time),
                time,
                (qpc as u64).saturating_sub(diff * 10_000),
            )
        }
        (0, tick) => {
            if tick > qpc as u64 {
                return Err(INVALID);
            }
            if let Some(Clock::Performance(old)) = previous {
                if tick < old {
                    return Err(INVALID);
                }
                if tick - old < 1000 {
                    return Err(NOT_READY);
                }
            }
            let milliseconds = (qpc as u64 - tick) / 10_000;
            (
                Clock::Performance(tick),
                now.wrapping_sub(milliseconds as u32),
                tick,
            )
        }
        _ => return Err(INVALID),
    };
    if previous.is_some_and(|old| std::mem::discriminant(&old) != std::mem::discriminant(&result.0))
    {
        return Err(INVALID);
    }
    Ok(result)
}

fn translate(pt: POINT, delta: POINT) -> Result<POINT, u32> {
    Ok(POINT {
        x: pt.x.checked_add(delta.x).ok_or(INVALID)?,
        y: pt.y.checked_add(delta.y).ok_or(INVALID)?,
    })
}

unsafe fn capture(
    id: usize,
    device: &Device,
    count: usize,
    raw: *const u8,
    screen: RECT,
) -> Result<Vec<Contact>, u32> {
    if count == 0 || count > device.limit || raw.is_null() {
        return Err(INVALID);
    }
    let stride = if id == 0 {
        size_of::<Touch>()
    } else {
        SYNTHETIC_STRIDE
    };
    if !guest::valid(raw as usize, count * stride, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let offset = if id != 0 {
        POINT {
            x: screen.left,
            y: screen.top,
        }
    } else {
        POINT::default()
    };
    let mut samples = Vec::with_capacity(count);
    let mut ids = HashSet::new();
    for index in 0..count {
        let mut ptr = raw.add(index * stride);
        if id != 0 {
            if ptr.cast::<u32>().read_unaligned() != device.kind {
                return Err(INVALID);
            }
            ptr = ptr.add(8);
        }
        let mut contact = if device.kind == PT_TOUCH {
            let mut t = ptr.cast::<Touch>().read_unaligned();
            if t.flags != 0
                || t.mask & !7 != 0
                || (t.mask & 2 != 0 && t.orientation > 359)
                || (t.mask & 4 != 0 && t.pressure > 1024)
            {
                return Err(INVALID);
            }
            if t.mask & 1 != 0 {
                let a = t.area;
                if a.right <= a.left || a.bottom <= a.top {
                    return Err(INVALID);
                }
                t.area = RECT::new(
                    a.left.checked_add(offset.x).ok_or(INVALID)?,
                    a.top.checked_add(offset.y).ok_or(INVALID)?,
                    a.right.checked_add(offset.x).ok_or(INVALID)?,
                    a.bottom.checked_add(offset.y).ok_or(INVALID)?,
                );
            } else {
                t.area = RECT::default();
            }
            t.raw = t.area;
            if t.mask & 2 == 0 {
                t.orientation = 90;
            }
            if t.mask & 4 == 0 {
                t.pressure = 512;
            }
            Contact::Touch(t)
        } else {
            let mut p = ptr.cast::<Pen>().read_unaligned();
            if p.flags & !7 != 0
                || p.mask & !15 != 0
                || (p.mask & 1 != 0 && p.pressure > 1024)
                || (p.mask & 2 != 0 && p.rotation > 359)
                || (p.mask & 4 != 0 && !(-90..=90).contains(&p.x_tilt))
                || (p.mask & 8 != 0 && !(-90..=90).contains(&p.y_tilt))
            {
                return Err(INVALID);
            }
            if p.mask & 1 == 0 {
                p.pressure = 0;
            }
            if p.mask & 2 == 0 {
                p.rotation = 0;
            }
            if p.mask & 4 == 0 {
                p.x_tilt = 0;
            }
            if p.mask & 8 == 0 {
                p.y_tilt = 0;
            }
            Contact::Pen(p)
        };
        let p = contact.pointer_mut();
        p.pixel = translate(p.pixel, offset)?;
        if p.kind != device.kind || !screen.contains(p.pixel.x, p.pixel.y) || !ids.insert(p.id) {
            return Err(INVALID);
        }
        samples.push(contact);
    }
    // A call describes one complete device frame. Never silently retire
    // a missing contact or manufacture a second DOWN for the same ID.
    if device.active.keys().any(|k| !ids.contains(k)) {
        return Err(INVALID);
    }
    Ok(samples)
}

fn validate(old: Option<&PointerInfo>, sample: &PointerInfo) -> Result<(), u32> {
    let flags = sample.flags;
    let permitted =
        IN_RANGE | IN_CONTACT | FIRST_BUTTON | 0x20 | CONFIDENCE | CANCELED | DOWN | UPDATE | UP;
    if flags & !permitted != 0 || flags & (CANCELED | DOWN) == CANCELED | DOWN {
        return Err(INVALID);
    }
    let was_down = old.is_some_and(|o| o.flags & IN_CONTACT != 0);
    let in_range = flags & IN_RANGE != 0;
    let down = flags & IN_CONTACT != 0;
    let ok = match flags & (DOWN | UPDATE | UP) {
        DOWN => !was_down && in_range && down,
        UPDATE if flags & CANCELED != 0 => old.is_some(),
        UPDATE => (old.is_some() || in_range) && was_down == down && (!down || in_range),
        UP => was_down && !down,
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn pointer_message(p: &PointerInfo, message: u32) -> MSG {
    MSG {
        hwnd: p.target,
        message,
        wparam: (p.id | (p.flags << 16)) as usize,
        lparam: make_long(p.pixel.x, p.pixel.y),
        time: p.time,
        pt: p.pixel,
        l_private: 0,
    }
}

struct Delivery {
    target: Arc<message::Queue>,
    frame: Arc<Frame>,
    events: Vec<MSG>,
}

fn prepare(
    samples: Vec<Contact>,
    automatic: bool,
    input_processor_start_qpc: u64,
) -> Result<(Vec<Delivery>, Vec<legacy::Prepared>), u32> {
    let mut groups: BTreeMap<usize, Vec<Contact>> = BTreeMap::new();
    for sample in samples {
        groups
            .entry(sample.pointer().target)
            .or_default()
            .push(sample);
    }
    let mut batch = Vec::new();
    let mut packets = Vec::new();
    let caller = crate::teb::thread_id();
    for (target, contacts) in groups {
        let w = window::get(target).ok_or(e::INVALID_WINDOW_HANDLE)?;
        if !misc::same_desktop(caller, w.tid) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let queue = message::queue_of(w.tid).ok_or(e::INVALID_WINDOW_HANDLE)?;
        let frame = Arc::new(Frame::new(target, contacts, input_processor_start_qpc));
        let mut events = Vec::new();
        if let Some(mut items) = legacy::prepare(&frame, w.tid, automatic) {
            packets.append(&mut items);
        } else {
            for sample in &frame.contacts {
                let p = sample.pointer();
                if p.flags & NEW != 0 {
                    events.push(pointer_message(p, WM_POINTERENTER));
                }
                let event = match p.flags & (DOWN | UP) {
                    DOWN => WM_POINTERDOWN,
                    UP => WM_POINTERUP,
                    _ => WM_POINTERUPDATE,
                };
                events.push(pointer_message(p, event));
                if p.flags & (IN_RANGE | CANCELED) != IN_RANGE {
                    events.push(pointer_message(p, WM_POINTERLEAVE));
                }
            }
        }
        batch.push(Delivery {
            target: queue,
            frame,
            events,
        });
    }
    Ok((batch, packets))
}

fn allocate_pointer(used: &mut HashSet<u32>) -> Result<u32, u32> {
    // WM_POINTER* encodes the ID in LOWORD(wParam). ID 1 is the
    // existing mouse device, and zero is reserved.
    for _ in 0..65534 {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) % 65534 + 2;
        if used.insert(id) {
            return Ok(id);
        }
    }
    Err(err::ERROR_NOT_ENOUGH_MEMORY)
}

unsafe fn inject(device_id: usize, raw: *const u8, count: usize) -> Result<(), u32> {
    if super::super::groups::injection_blocked() || !misc::station::on_interactive_station() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let (device, mut used) = {
        let all = devices().lock().unwrap();
        let device = all.get(&device_id).ok_or(err::ERROR_INVALID_HANDLE)?;
        let ids = all
            .values()
            .flat_map(|d| d.active.values().map(|s| s.pointer().id))
            .collect::<HashSet<_>>();
        (device.clone(), ids)
    };
    let screen = misc::virtual_screen();
    let mut samples = capture(device_id, &device, count, raw, screen)?;
    let (clock, time, performance) = stamp(samples[0].pointer(), &device)?;
    let mut cancel = false;
    for sample in &samples {
        let p = sample.pointer();
        let old = device.active.get(&p.id).map(Contact::pointer);
        validate(old, p)?;
        if device.kind == PT_TOUCH && p.flags & UP != 0 && old.is_some_and(|v| v.raw_pixel != p.pixel) {
            cancel = true;
        }
    }
    if cancel {
        samples = device
            .active
            .iter()
            .map(|(&id, &contact)| {
                let mut value = contact;
                let p = value.pointer_mut();
                p.id = id;
                p.flags = CANCELED
                    | if p.flags & IN_CONTACT != 0 {
                        UP
                    } else {
                        UPDATE
                    };
                value
            })
            .collect();
    }
    let frame = next_frame();
    let input_processor_start_qpc = qpc_now();
    let mut primary = device.active.is_empty();
    let dpi = window::dpi();
    let mut next = BTreeMap::new();
    for sample in &mut samples {
        let touch_down = match *sample {
            Contact::Touch(t) if t.pointer.flags & DOWN != 0 => Some(t),
            _ => None,
        };
        let p = sample.pointer_mut();
        if !cancel {
            p.raw_pixel = p.pixel;
        }
        let requested_id = p.id;
        let old = device.active.get(&requested_id).map(Contact::pointer);
        if let Some(old) = old {
            if old.raw_pixel == p.raw_pixel {
                p.pixel = old.pixel;
            }
            p.target = old.target;
            p.id = old.id;
            p.flags |= old.flags & PRIMARY;
        } else {
            // WindowFromPoint may invoke the guest's WM_NCHITTEST. Never
            // retain a reference into shared device state across that call.
            p.target = window::WindowFromPoint(p.pixel) as usize;
            if !window::exists(p.target) {
                return Err(e::INVALID_WINDOW_HANDLE);
            }
            p.id = allocate_pointer(&mut used)?;
            if let Some(touch) = touch_down {
                if let Some(hit) = proximity::adjust(touch, p.id, p.target) {
                    p.pixel = hit;
                }
            }
            p.flags |= NEW;
            if primary {
                p.flags |= PRIMARY;
                primary = false;
            }
        }
        if p.flags & IN_CONTACT != 0 {
            p.flags |= FIRST_BUTTON;
        }
        p.flags |= CONFIDENCE;
        p.source = source_handle(device_id);
        p.frame = frame;
        p.time = time;
        p.performance = performance;
        p.history = 1;
        p.metric = POINT {
            x: himetric(i64::from(p.pixel.x) - i64::from(screen.left), dpi),
            y: himetric(i64::from(p.pixel.y) - i64::from(screen.top), dpi),
        };
        p.raw_metric = POINT {
            x: himetric(i64::from(p.raw_pixel.x) - i64::from(screen.left), dpi),
            y: himetric(i64::from(p.raw_pixel.y) - i64::from(screen.top), dpi),
        };
        p.input = 0;
        p.keys = (u32::from(super::super::shift_down()) << 2)
            | (u32::from(super::super::async_down(0x11)) << 3);
        p.change = match p.flags & (DOWN | UP) {
            DOWN => 1,
            UP => 2,
            _ => 0,
        };
        p.padding = 0;
        if p.flags & (IN_RANGE | CANCELED) == IN_RANGE {
            next.insert(requested_id, *sample);
        }
    }
    let (mut batch, packets) = prepare(samples, clock == Clock::System, input_processor_start_qpc)?;
    let revision = device.revision;
    let mut all = devices().lock().unwrap();
    let device = all.get_mut(&device_id).ok_or(err::ERROR_INVALID_HANDLE)?;
    if device.revision != revision {
        return Err(BUSY);
    }
    // A new contact need not have an entry in device.active yet. A
    // window destroyed during hit-testing or packet preparation must not
    // gain an outstanding WM_TOUCH handle, even on a brand new frame.
    if batch.iter().any(|d| !window::exists(d.frame.target)) {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    for msg in legacy::publish(packets)? {
        if let Some(record) = batch.iter_mut().find(|b| b.frame.target == msg.hwnd) {
            record.events.push(msg);
        }
    }
    notifications::range(
        source_handle(device_id),
        !device.active.is_empty(),
        !next.is_empty(),
    );
    device.active = next;
    device.clock = clock;
    device.revision = device.revision.wrapping_add(1);
    let generate_messages_qpc = qpc_now();
    for delivery in batch {
        delivery.frame.note_messages_generated(generate_messages_qpc);
        delivery.target.post_pointer_frame(delivery.events, delivery.frame);
    }
    drop(all);
    super::super::record_last_input(time);
    if cancel {
        Err(INVALID)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn InjectTouchInput(count: u32, samples: *const u8) -> BOOL {
    inject(0, samples, count as usize).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn InjectSyntheticPointerInput(
    device: usize,
    samples: *const u8,
    count: u32,
) -> BOOL {
    if device == 0 {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    inject(device, samples, count as usize).map_or_else(fail, |_| TRUE)
}
