//! InjectTouchInput and HSYNTHETICPOINTERDEVICE. These devices belong
//! exclusively to the guest desktop and never call native input services.

use super::capture as pointer_capture;
use super::devices as notifications;
use super::*;
use crate::misc::win32u::{edgy376, ink323, palm294, visual297};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, Weak};

const MAX_CONTACTS: usize = 256;
const MAX_DEVICES: usize = 64;
const SYNTHETIC_STRIDE: usize = 152; // POINTER_TYPE_INFO, union at +8
const BUSY: u32 = 170;
const NOT_READY: u32 = 21;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clock {
    System,
    Milliseconds(u32),
    Performance(u64),
}

#[derive(Clone, Copy)]
struct ActiveContact {
    contact: Contact,
    down_frame_id: u32,
}

#[derive(Clone)]
struct Device {
    kind: u32,
    feedback_mode: u32,
    limit: usize,
    cursor: u32,
    revision: u64,
    clock: Clock,
    active: BTreeMap<u32, ActiveContact>,
}

static NEXT_DEVICE: AtomicUsize = AtomicUsize::new(0x5a00_0000);
static NEXT_ID: AtomicU32 = AtomicU32::new(0);
static DISPLAY_EPOCH: AtomicU64 = AtomicU64::new(0);
static DEVICES: OnceLock<Mutex<HashMap<usize, Device>>> = OnceLock::new();
static EDGY_BUFFERED: OnceLock<Mutex<VecDeque<BufferedEdgyFrame>>> = OnceLock::new();

fn devices() -> &'static Mutex<HashMap<usize, Device>> {
    DEVICES.get_or_init(Default::default)
}

fn edgy_buffered() -> &'static Mutex<VecDeque<BufferedEdgyFrame>> {
    EDGY_BUFFERED.get_or_init(Default::default)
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
    let pending = {
        let mut all = devices().lock().unwrap();
        DISPLAY_EPOCH.fetch_add(1, Ordering::AcqRel);
        edgy_buffered()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        edgy376::on_display_changed();
        visual297::on_display_changed();
        ink323::on_display_changed();
        pointer_capture::display_changed();
        for (&id, device) in all.iter_mut() {
            let had_contacts = !device.active.is_empty();
            device.active.clear();
            device.revision = device.revision.wrapping_add(1);
            let handle = source_handle(id);
            notifications::range(handle, had_contacts, false);
            notifications::changed(handle, notifications::RESOLUTION);
        }
        palm294::on_display_changed()
    };
    pending.finish();
}

pub(super) fn forget(hwnd: usize) {
    let pending = {
        let mut all = devices().lock().unwrap();
        visual297::on_window_destroyed(hwnd);
        ink323::on_window_destroyed(hwnd);
        pointer_capture::forget_window(hwnd);
        let mut dropped = Vec::new();
        for (&id, device) in all.iter_mut() {
            let before = device.active.len();
            let mut dropped_ids = Vec::new();
            device.active.retain(|_, v| {
                if v.contact.pointer().target == hwnd {
                    dropped_ids.push(v.contact.pointer().id);
                    false
                } else {
                    true
                }
            });
            if before != device.active.len() {
                device.revision = device.revision.wrapping_add(1);
                let handle = source_handle(id);
                let now_empty = device.active.is_empty();
                notifications::range(handle, true, !now_empty);
                dropped.push((handle, device.kind == PT_PEN, now_empty, dropped_ids));
            }
        }
        let all_dropped_ids: Vec<u32> = dropped
            .iter()
            .flat_map(|(_, _, _, ids)| ids.iter().copied())
            .collect();
        match edgy376::on_window_destroyed(hwnd, &all_dropped_ids) {
            edgy376::EdgyWindowTeardown::None => {}
            edgy376::EdgyWindowTeardown::DiscardBuffered => {
                edgy_buffered()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clear();
            }
            edgy376::EdgyWindowTeardown::FlushBuffered => {
                let cur_epoch = edgy376::buffer_epoch();
                let drained: Vec<BufferedEdgyFrame> = edgy_buffered()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .drain(..)
                    .filter(|bf| bf.edgy_epoch == cur_epoch)
                    .collect();
                for bf in drained {
                    if DISPLAY_EPOCH.load(Ordering::Acquire) == bf.meta.display_epoch
                        && all.contains_key(&bf.meta.device_id)
                    {
                        let bf_batch = prepare_for_flush(
                            bf.samples,
                            &bf.expected_windows,
                            bf.meta.automatic,
                            bf.input_processor_start_qpc,
                            bf.meta.caller_tid,
                            None,
                        );
                        let _ = post_deliveries_locked(&all, bf_batch, bf.meta, true);
                    }
                }
            }
        }
        palm294::on_window_destroyed(hwnd, &dropped)
    };
    pending.finish();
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
            feedback_mode: mode,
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
        if edgy376::on_device_removed(device) {
            edgy_buffered()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clear();
        }
        visual297::on_device_removed(device);
        ink323::on_device_removed(device);
        pointer_capture::forget_device(device);
        let pending = palm294::retire_device(device);
        drop(all);
        pending.finish();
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
    window: Weak<window::Window>,
    tid: u32,
    target: Arc<message::Queue>,
    frame: Arc<Frame>,
    events: Vec<MSG>,
    packets: Vec<legacy::Prepared>,
    legacy_published: bool,
}

impl Drop for Delivery {
    fn drop(&mut self) {
        if self.legacy_published {
            legacy::retract_messages(&self.events);
        }
    }
}

#[derive(Clone, Copy)]
struct DeliveryMeta {
    device_id: usize,
    device_kind: u32,
    feedback_mode: u32,
    display_epoch: u64,
    cancel: bool,
    automatic: bool,
    time: u32,
    caller_tid: Option<u32>,
}

struct BufferedEdgyFrame {
    edgy_epoch: u64,
    samples: Vec<(Contact, u32)>,
    expected_windows: Vec<OriginalTarget>,
    input_processor_start_qpc: u64,
    meta: DeliveryMeta,
}

struct OriginalTarget {
    hwnd: usize,
    window: Weak<window::Window>,
    queue: Weak<message::Queue>,
}

fn delivery_valid_common(d: &Delivery) -> Option<Arc<window::Window>> {
    let expected = d.window.upgrade()?;
    let live = window::get(d.frame.target)?;
    if !Arc::ptr_eq(&live, &expected) || live.tid != d.tid || live.data().destroying {
        return None;
    }
    let live_queue = message::queue_of(live.tid)?;
    if !Arc::ptr_eq(&live_queue, &d.target) {
        return None;
    }
    Some(live)
}

fn delivery_valid_sync(d: &Delivery, caller_tid: u32) -> bool {
    delivery_valid_common(d).is_some_and(|live| misc::same_desktop(caller_tid, live.tid))
}

fn delivery_valid_delayed(d: &Delivery) -> bool {
    misc::station::on_interactive_station() && delivery_valid_common(d).is_some()
}

fn delivery_still_valid(d: &Delivery, caller_tid: Option<u32>) -> bool {
    match caller_tid {
        Some(tid) => delivery_valid_sync(d, tid),
        None => delivery_valid_delayed(d),
    }
}

fn publish_batch_legacy(batch: &mut [Delivery]) -> Result<(), u32> {
    let mut all_packets = Vec::new();
    for d in batch.iter_mut() {
        all_packets.append(&mut d.packets);
    }
    if all_packets.is_empty() {
        return Ok(());
    }
    let mut orphaned = Vec::new();
    for msg in legacy::publish(all_packets)? {
        if let Some(record) = batch.iter_mut().find(|b| b.frame.target == msg.hwnd) {
            record.events.push(msg);
            record.legacy_published = true;
        } else {
            orphaned.push(msg);
        }
    }
    if !orphaned.is_empty() {
        legacy::retract_messages(&orphaned);
    }
    Ok(())
}

fn extract_frame_snapshot(
    batch: &[Delivery],
) -> (Vec<(Contact, u32)>, Vec<OriginalTarget>, u64) {
    let mut samples = Vec::new();
    let mut expected = Vec::with_capacity(batch.len());
    let start_qpc = batch.first().map_or(0, |d| d.frame.input_processor_start_qpc);
    for d in batch {
        expected.push(OriginalTarget {
            hwnd: d.frame.target,
            window: d.window.clone(),
            queue: Arc::downgrade(&d.target),
        });
        for (&contact, &down_frame_id) in d
            .frame
            .contacts
            .iter()
            .zip(d.frame.down_frame_ids.iter())
        {
            samples.push((contact, down_frame_id));
        }
    }
    (samples, expected, start_qpc)
}

fn prepare_delivery(
    w: &Arc<window::Window>,
    queue: Arc<message::Queue>,
    samples: Vec<(Contact, u32)>,
    automatic: bool,
    input_processor_start_qpc: u64,
) -> Delivery {
    let (contacts, down_frame_ids): (Vec<Contact>, Vec<u32>) = samples.into_iter().unzip();
    let frame = Arc::new(Frame::new(
        w.hwnd,
        contacts,
        down_frame_ids,
        input_processor_start_qpc,
    ));
    let mut events = Vec::new();
    let mut packets = Vec::new();
    if let Some(items) = legacy::prepare(&frame, w.tid, automatic) {
        packets = items;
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
    Delivery {
        window: Arc::downgrade(w),
        tid: w.tid,
        target: queue,
        frame,
        events,
        packets,
        legacy_published: false,
    }
}

fn prepare_for_flush(
    mut samples: Vec<(Contact, u32)>,
    expected_windows: &[OriginalTarget],
    automatic: bool,
    input_processor_start_qpc: u64,
    caller_tid: Option<u32>,
    retarget: Option<&edgy376::EdgyRetarget>,
) -> Vec<Delivery> {
    // Reject a retired input queue even if its thread ID has been reused
    // and even when the frame is about to be redirected to another HWND.
    samples.retain(|(sample, _)| {
        let target = sample.pointer().target;
        expected_windows.iter().any(|entry| {
            entry.hwnd == target && window::get(target).is_some_and(|live| {
                entry.window.as_ptr() == Arc::as_ptr(&live)
                    && !live.data().destroying
                    && message::queue_of(live.tid).is_some_and(|q| {
                        entry.queue.as_ptr() == Arc::as_ptr(&q) && q.has_owner()
                    })
            })
        })
    });
    if let Some(rt) = retarget {
        for (sample, _) in &mut samples {
            let p = sample.pointer_mut();
            if p.id == rt.primary_pointer_id {
                p.target = rt.hwnd;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<(Contact, u32)>> = BTreeMap::new();
    for (sample, down_frame_id) in samples {
        groups
            .entry(sample.pointer().target)
            .or_default()
            .push((sample, down_frame_id));
    }
    let mut batch = Vec::new();
    for (target, contacts) in groups {
        let Some(w) = window::get(target) else {
            continue;
        };
        if w.data().destroying {
            continue;
        }
        let Some(queue) = message::queue_of(w.tid).filter(|q| q.has_owner()) else {
            continue;
        };
        let identity_ok = if let Some(rt) = retarget.filter(|rt| rt.hwnd == target) {
            rt.window.as_ptr() == Arc::as_ptr(&w) && rt.queue.as_ptr() == Arc::as_ptr(&queue)
        } else {
            expected_windows.iter().any(|entry| {
                entry.hwnd == target && entry.window.as_ptr() == Arc::as_ptr(&w)
                    && entry.queue.as_ptr() == Arc::as_ptr(&queue)
            })
        };
        if !identity_ok {
            continue;
        }
        let desktop_ok = match caller_tid {
            Some(caller) => misc::same_desktop(caller, w.tid),
            None => misc::station::on_interactive_station(),
        };
        if !desktop_ok {
            continue;
        }
        batch.push(prepare_delivery(&w, queue, contacts, automatic, input_processor_start_qpc));
    }
    batch
}

fn publish_visuals_for_batch(batch: &[Delivery], feedback_mode: u32) {
    let mut retiring_visuals = Vec::new();
    let mut active_visuals = Vec::new();
    for d in batch {
        let has_output = !d.events.is_empty() || !d.packets.is_empty();
        for contact in &d.frame.contacts {
            let p = contact.pointer();
            if has_output {
                active_visuals.push(visual297::VisualContact {
                    pointer_id: p.id,
                    source: p.source,
                    kind: p.kind,
                    target: p.target,
                    pixel: p.pixel,
                    flags: p.flags,
                    barrel: matches!(contact, Contact::Pen(pen) if pen.flags & 1 != 0),
                    feedback_mode,
                });
            } else if p.flags & (IN_RANGE | CANCELED) != IN_RANGE {
                retiring_visuals.push(visual297::VisualContact {
                    pointer_id: p.id,
                    source: p.source,
                    kind: p.kind,
                    target: p.target,
                    pixel: p.pixel,
                    flags: p.flags,
                    barrel: false,
                    feedback_mode,
                });
            }
        }
    }
    if !retiring_visuals.is_empty() {
        visual297::on_pointer_frame(&retiring_visuals);
        ink323::on_pointer_frame(&retiring_visuals);
    }
    if !active_visuals.is_empty() {
        visual297::on_pointer_frame(&active_visuals);
        ink323::on_pointer_frame(&active_visuals);
    }
}

fn post_deliveries_locked(
    all: &HashMap<usize, Device>,
    mut batch: Vec<Delivery>,
    meta: DeliveryMeta,
    publish_legacy: bool,
) -> bool {
    if batch.is_empty() {
        return false;
    }
    if DISPLAY_EPOCH.load(Ordering::Acquire) != meta.display_epoch
        || !all.contains_key(&meta.device_id)
    {
        return false;
    }
    batch.retain(|d| delivery_still_valid(d, meta.caller_tid));
    if batch.is_empty() {
        return false;
    }
    if publish_legacy {
        if let Err(code) = publish_batch_legacy(&mut batch) {
            log::warn!(
                "user32 delayed pointer flush failed to publish legacy packets: err={code}"
            );
            return false;
        }
        batch.retain(|d| delivery_still_valid(d, meta.caller_tid));
    }
    batch.retain(|d| !d.events.is_empty());
    if batch.is_empty() {
        return false;
    }
    // Publish the cursor state before the first recipient can read its frame,
    // and only when real (non-canceled) input is actually delivered.
    let any_non_canceled = batch
        .iter()
        .flat_map(|d| &d.frame.contacts)
        .any(|c| c.pointer().flags & CANCELED == 0);
    if !meta.cancel && any_non_canceled {
        crate::misc::win32u::suppress293::on_guest_pointer_input(meta.device_kind);
    }
    let generate_messages_qpc = qpc_now();
    for mut delivery in batch {
        delivery.frame.note_messages_generated(generate_messages_qpc);
        delivery.legacy_published = false;
        let events = std::mem::take(&mut delivery.events);
        let frame = Arc::clone(&delivery.frame);
        if !events.is_empty() && !matches!(events[0].message, WM_TOUCH | WM_GESTURE) {
            pointer_capture::register_frame(
                meta.device_id,
                delivery.frame.target,
                &delivery.window,
                delivery.tid,
                &frame,
            );
        }
        delivery.target.post_pointer_frame(events, frame);
    }
    true
}

/// Publishes visualization, runs Edgy buffered retargeting when active, and
/// posts pointer/legacy events while holding `DEVICES`, strictly serialized
/// against device removal, display mode changes, and window/queue teardown.
/// Any rejected `Delivery` retracts its published legacy handles via
/// [`Delivery::drop`].
fn deliver_locked(
    all: &mut HashMap<usize, Device>,
    mut batch: Vec<Delivery>,
    meta: DeliveryMeta,
    publish_legacy: bool,
) -> (bool, Option<edgy376::EdgyInertiaPost>) {
    if batch.is_empty() {
        return (false, None);
    }
    if DISPLAY_EPOCH.load(Ordering::Acquire) != meta.display_epoch
        || !all.contains_key(&meta.device_id)
    {
        return (false, None);
    }
    batch.retain(|d| delivery_still_valid(d, meta.caller_tid));
    if batch.is_empty() {
        return (false, None);
    }

    if !edgy376::is_enabled() {
        if publish_legacy {
            if let Err(code) = publish_batch_legacy(&mut batch) {
                log::warn!(
                    "user32 delayed pointer flush failed to publish legacy packets: err={code}"
                );
                return (false, None);
            }
            batch.retain(|d| delivery_still_valid(d, meta.caller_tid));
            if batch.is_empty() {
                return (false, None);
            }
        }
        publish_visuals_for_batch(&batch, meta.feedback_mode);
        let delivered = post_deliveries_locked(all, batch, meta, false);
        return (delivered, None);
    }

    // Retail CTouchProcessor::DoContactVisualizationAndGenerateMessages
    // (`0x20e1f0` -> `0x20e233`): contact visualization runs once per incoming
    // frame before Edgy disambiguation/buffering.
    publish_visuals_for_batch(&batch, meta.feedback_mode);

    let edgy_contacts: Vec<edgy376::EdgyContact> = batch
        .iter()
        .flat_map(|d| &d.frame.contacts)
        .map(|contact| {
            let p = contact.pointer();
            edgy376::EdgyContact {
                kind: p.kind,
                pointer_id: p.id,
                flags: p.flags,
                source: p.source,
                metric: p.metric,
                raw_metric: p.raw_metric,
                time: p.time,
            }
        })
        .collect();
    let screen = misc::virtual_screen();
    let dpi = window::dpi();
    let device_rect = RECT::new(
        0,
        0,
        himetric(i64::from(screen.right) - i64::from(screen.left), dpi),
        himetric(i64::from(screen.bottom) - i64::from(screen.top), dpi),
    );
    let cur_epoch = edgy376::buffer_epoch();
    let buffered_len = {
        let mut q = edgy_buffered().lock().unwrap_or_else(|p| p.into_inner());
        q.retain(|bf| bf.edgy_epoch == cur_epoch);
        q.len()
    };

    match edgy376::process_frame(&edgy_contacts, device_rect, buffered_len) {
        edgy376::EdgyDecision::Buffer => {
            let (samples, expected_windows, start_qpc) = extract_frame_snapshot(&batch);
            drop(batch);
            edgy_buffered()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_back(BufferedEdgyFrame {
                    edgy_epoch: edgy376::buffer_epoch(),
                    samples,
                    expected_windows,
                    input_processor_start_qpc: start_qpc,
                    meta,
                });
            (false, None)
        }
        edgy376::EdgyDecision::Deliver {
            flush_buffered,
            retarget,
            inertia_post,
        } => {
            if let Some(ref rt) = retarget {
                // Retail CTouchProcessor::AdjustEdgyFrameInputDest (`0x20a1e0`):
                // update pointer capture in `device.active` so subsequent
                // UPDATE/UP frames keep targeting the Edgy listener window.
                let rt_tid = rt.window.upgrade().map_or(0, |w| w.tid);
                if let Some(dev) = all.get_mut(&meta.device_id) {
                    for active in dev.active.values_mut() {
                        if active.contact.pointer().id == rt.primary_pointer_id {
                            active.contact.pointer_mut().target = rt.hwnd;
                            // A concurrent injector may already have snapshotted the old capture.
                            dev.revision = dev.revision.wrapping_add(1);
                            if active.down_frame_id != 0 && rt_tid != 0 {
                                pointer_capture::retarget_contact(
                                    rt.primary_pointer_id as u16,
                                    active.down_frame_id,
                                    rt.hwnd,
                                    rt.window.clone(),
                                    rt_tid,
                                );
                            }
                        }
                    }
                }
            }
            let mut any_delivered = false;
            if flush_buffered {
                let drained: Vec<BufferedEdgyFrame> = edgy_buffered()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .drain(..)
                    .filter(|bf| bf.edgy_epoch == cur_epoch)
                    .collect();
                for bf in drained {
                    if DISPLAY_EPOCH.load(Ordering::Acquire) == bf.meta.display_epoch
                        && all.contains_key(&bf.meta.device_id)
                    {
                        let bf_batch = prepare_for_flush(
                            bf.samples,
                            &bf.expected_windows,
                            bf.meta.automatic,
                            bf.input_processor_start_qpc,
                            bf.meta.caller_tid,
                            retarget.as_ref(),
                        );
                        if post_deliveries_locked(all, bf_batch, bf.meta, true) {
                            any_delivered = true;
                        }
                    }
                }
            }
            if retarget.is_some() {
                let (samples, expected_windows, start_qpc) = extract_frame_snapshot(&batch);
                drop(batch);
                let rebuilt = prepare_for_flush(
                    samples,
                    &expected_windows,
                    meta.automatic,
                    start_qpc,
                    meta.caller_tid,
                    retarget.as_ref(),
                );
                if post_deliveries_locked(all, rebuilt, meta, true) {
                    any_delivered = true;
                }
            } else if post_deliveries_locked(all, batch, meta, publish_legacy) {
                any_delivered = true;
            }
            (any_delivered, inertia_post)
        }
    }
}

fn deliver_published(batch: Vec<Delivery>, meta: DeliveryMeta, publish_legacy: bool) {
    if batch.is_empty() {
        return;
    }
    let (delivered, inertia_post) = {
        let mut all = devices().lock().unwrap();
        deliver_locked(&mut all, batch, meta, publish_legacy)
    };
    if let Some(post) = inertia_post {
        edgy376::post_edgy_inertia(post);
    }
    if delivered {
        super::super::record_last_input(meta.time);
    }
}

fn deliver_delayed(batch: Vec<Delivery>, meta: DeliveryMeta) {
    if batch.is_empty() {
        return;
    }
    let (delivered, inertia_post) = {
        let mut all = devices().lock().unwrap();
        deliver_locked(&mut all, batch, meta, true)
    };
    if let Some(post) = inertia_post {
        edgy376::post_edgy_inertia(post);
    }
    if delivered {
        super::super::record_last_input(meta.time);
    }
}

fn prepare(
    samples: Vec<(Contact, u32)>,
    automatic: bool,
    input_processor_start_qpc: u64,
) -> Result<Vec<Delivery>, u32> {
    let mut groups: BTreeMap<usize, Vec<(Contact, u32)>> = BTreeMap::new();
    for (sample, down_frame_id) in samples {
        groups
            .entry(sample.pointer().target)
            .or_default()
            .push((sample, down_frame_id));
    }
    let mut batch = Vec::new();
    let caller = crate::teb::thread_id();
    for (target, contacts) in groups {
        let w = window::get(target).ok_or(e::INVALID_WINDOW_HANDLE)?;
        if w.data().destroying {
            return Err(e::INVALID_WINDOW_HANDLE);
        }
        if !misc::same_desktop(caller, w.tid) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let queue = message::queue_of(w.tid).ok_or(e::INVALID_WINDOW_HANDLE)?;
        batch.push(prepare_delivery(&w, queue, contacts, automatic, input_processor_start_qpc));
    }
    Ok(batch)
}

fn allocate_pointer(used: &mut HashSet<u32>) -> Result<u32, u32> {
    // WM_POINTER* encodes the ID in LOWORD(wParam). ID 1 is the
    // existing mouse device, and zero is reserved. Precision touchpads
    // allocate the high half under a separate device lock.
    const COUNT: u32 = 0x8000 - 2;
    for _ in 0..COUNT {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) % COUNT + 2;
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
    palm294::flush_expired_delay_zones();
    let (device, mut used, display_epoch) = {
        let all = devices().lock().unwrap();
        let device = all.get(&device_id).ok_or(err::ERROR_INVALID_HANDLE)?;
        let ids = all
            .values()
            .flat_map(|d| d.active.values().map(|s| s.contact.pointer().id))
            .collect::<HashSet<_>>();
        (device.clone(), ids, DISPLAY_EPOCH.load(Ordering::Acquire))
    };
    let screen = misc::virtual_screen();
    let mut samples = capture(device_id, &device, count, raw, screen)?;
    let (clock, time, performance) = stamp(samples[0].pointer(), &device)?;
    let mut cancel = false;
    for sample in &samples {
        let p = sample.pointer();
        let old = device.active.get(&p.id).map(|a| a.contact.pointer());
        validate(old, p)?;
        if device.kind == PT_TOUCH && p.flags & UP != 0 && old.is_some_and(|v| v.raw_pixel != p.pixel) {
            cancel = true;
        }
    }
    if cancel {
        samples = device
            .active
            .iter()
            .map(|(&id, active)| {
                let mut value = active.contact;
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
    let mut prepared_samples = Vec::with_capacity(samples.len());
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
        let old_active = device.active.get(&requested_id);
        let old = old_active.map(|a| a.contact.pointer());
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
            p.target = crate::misc::win32u::target301::redirect_target(device.kind)
                .unwrap_or_else(|| window::WindowFromPoint(p.pixel) as usize);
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
        let down_frame_id = if p.flags & DOWN != 0 {
            frame
        } else {
            old_active.map_or(0, |a| a.down_frame_id)
        };
        if p.flags & (IN_RANGE | CANCELED) == IN_RANGE {
            let next_down = if p.flags & UP != 0 { 0 } else { down_frame_id };
            next.insert(
                requested_id,
                ActiveContact {
                    contact: *sample,
                    down_frame_id: next_down,
                },
            );
        }
        prepared_samples.push((*sample, down_frame_id));
    }
    let source = source_handle(device_id);
    let device_kind = device.kind;
    let is_pen = device_kind == PT_PEN;
    let palm_contacts: Vec<palm294::PalmContact> = samples
        .iter()
        .map(|s| {
            let p = s.pointer();
            palm294::PalmContact {
                pointer_id: p.id,
                flags: p.flags,
                pixel: p.pixel,
            }
        })
        .collect();
    let visible_samples: Vec<(Contact, u32)> = if is_pen {
        prepared_samples
    } else {
        prepared_samples
            .into_iter()
            .filter(|(s, _)| !palm294::is_contact_suppressed(source, s.pointer().id))
            .collect()
    };
    let mut batch = prepare(visible_samples, clock == Clock::System, input_processor_start_qpc)?;
    let eval = palm294::evaluate_frame(is_pen, &palm_contacts);
    let caller_tid = crate::teb::thread_id();
    let revision = device.revision;
    let feedback_mode = device.feedback_mode;
    let mut all = devices().lock().unwrap();
    let device = all.get_mut(&device_id).ok_or(err::ERROR_INVALID_HANDLE)?;
    if device.revision != revision || DISPLAY_EPOCH.load(Ordering::Acquire) != display_epoch {
        return Err(BUSY);
    }
    // A new contact need not have an entry in device.active yet. A
    // window destroyed or re-bound during hit-testing or packet preparation
    // must not gain an outstanding WM_TOUCH handle, even on a brand new frame.
    if batch.iter().any(|d| !delivery_valid_sync(d, caller_tid)) {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    let plan = palm294::plan_pointer_frame(source, is_pen, &palm_contacts, &eval);
    if !is_pen && plan != palm294::FramePlan::Suppressed {
        let batch_ids: Vec<u32> = batch
            .iter()
            .flat_map(|d| d.frame.contacts.iter().map(|c| c.pointer().id))
            .collect();
        if palm294::any_contact_suppressed(source, &batch_ids) {
            return Err(BUSY);
        }
    }
    let meta = DeliveryMeta {
        device_id,
        device_kind,
        feedback_mode,
        display_epoch,
        cancel,
        automatic: clock == Clock::System,
        time,
        caller_tid: Some(caller_tid),
    };
    match plan {
        palm294::FramePlan::DispatchNow => {
            // Reserve the original target's packet handles before committing
            // any input state. Buffered or redirected frames drop the original
            // Delivery, which retracts these handles before rebuilding it.
            publish_batch_legacy(&mut batch)?;
            notifications::range(source, !device.active.is_empty(), !next.is_empty());
            device.active = next;
            device.clock = clock;
            device.revision = device.revision.wrapping_add(1);
            let pending = palm294::commit_dispatch_now(source, is_pen, &palm_contacts, &eval);
            if pending.has_dispatch() {
                drop(all);
                pending.finish();
                deliver_published(batch, meta, false);
            } else {
                let (delivered, inertia_post) =
                    deliver_locked(&mut all, batch, meta, false);
                drop(all);
                pending.finish();
                if let Some(post) = inertia_post {
                    edgy376::post_edgy_inertia(post);
                }
                if delivered {
                    super::super::record_last_input(time);
                }
            }
        }
        palm294::FramePlan::Buffer => {
            let target_entries: Vec<(usize, Arc<message::Queue>)> = batch
                .iter()
                .map(|d| (d.frame.target, Arc::clone(&d.target)))
                .collect();
            notifications::range(source, !device.active.is_empty(), !next.is_empty());
            device.active = next;
            device.clock = clock;
            device.revision = device.revision.wrapping_add(1);
            let delayed_meta = DeliveryMeta {
                caller_tid: None,
                ..meta
            };
            let dispatch = Box::new(move || deliver_delayed(batch, delayed_meta));
            let pending =
                palm294::commit_buffered(source, &palm_contacts, &eval, target_entries, dispatch);
            drop(all);
            pending.finish();
        }
        palm294::FramePlan::Suppressed => {
            notifications::range(source, !device.active.is_empty(), !next.is_empty());
            device.active = next;
            device.clock = clock;
            device.revision = device.revision.wrapping_add(1);
            let pending = palm294::commit_suppressed(source, &palm_contacts, &eval);
            drop(all);
            pending.finish();
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LPCWSTR;
    use crate::user32::{class, cursor, ws, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; SYNTHETIC_STRIDE] {
        let mut out = [0u8; SYNTHETIC_STRIDE];
        out[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[108..112].copy_from_slice(&7u32.to_le_bytes());
        out[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        out[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        out[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        out[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        out[144..148].copy_from_slice(&90u32.to_le_bytes());
        out[148..152].copy_from_slice(&512u32.to_le_bytes());
        out
    }

    unsafe fn make_window(name: &str, x: i32, y: i32, w: i32, h: i32) -> (HWND, Vec<u16>) {
        let cls: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    #[test]
    fn legacy_publish_quota_failure_rolls_back_without_committing_active_state() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let (filler, filler_cls) = make_window("InjQuotaFillerWnd", 20, 20, 120, 120);
            let (target, target_cls) = make_window("InjQuotaTargetWnd", 200, 20, 120, 120);
            assert_eq!(RegisterTouchWindow(filler, 0), TRUE);
            assert_eq!(RegisterTouchWindow(target, 0), TRUE);

            let filler_dev = CreateSyntheticPointerDevice(PT_TOUCH, 1, 3);
            let target_dev = CreateSyntheticPointerDevice(PT_TOUCH, 1, 3);
            assert_ne!(filler_dev, 0);
            assert_ne!(target_dev, 0);

            // Exhaust legacy::PACKETS (MAX_PACKETS = 10_000) via filler_hwnd.
            let f_down = build_touch_pti(1, 50, 50, DOWN | IN_RANGE | IN_CONTACT);
            let f_upd = build_touch_pti(1, 50, 50, UPDATE | IN_RANGE | IN_CONTACT);
            assert_eq!(InjectSyntheticPointerInput(filler_dev, f_down.as_ptr(), 1), TRUE);
            let mut hit_quota = false;
            for _ in 0..10_005 {
                if InjectSyntheticPointerInput(filler_dev, f_upd.as_ptr(), 1) == FALSE {
                    assert_eq!(crate::teb::last_error(), 1816);
                    hit_quota = true;
                    break;
                }
            }
            assert!(hit_quota);

            // An unrelated shell listener must not defer quota failures until
            // after the target contact has already been committed.
            let (shell, shell_cls) = make_window("InjQuotaShellWnd", 380, 20, 120, 120);
            assert_eq!(window::SetShellWindow(shell), TRUE);
            let entry = [filler_dev, shell as usize, 0usize, 0usize];
            assert_eq!(edgy376::NtUserRegisterEdgy(1, entry.as_ptr().cast(), TRUE), TRUE);

            // Target device injection must fail with ERROR_NOT_ENOUGH_QUOTA (1816)
            // WITHOUT committing target_dev.active!
            let t_down = build_touch_pti(1, 240, 50, DOWN | IN_RANGE | IN_CONTACT);
            let t_up = build_touch_pti(1, 240, 50, UP);
            crate::teb::set_last_error(0);
            assert_eq!(InjectSyntheticPointerInput(target_dev, t_down.as_ptr(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), 1816);
            assert!(
                devices()
                    .lock()
                    .unwrap()
                    .get(&target_dev)
                    .unwrap()
                    .active
                    .is_empty(),
                "failed legacy::publish must not commit device.active"
            );

            // Freeing filler packets allows the exact same DOWN + UP to succeed.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert_eq!(class::UnregisterClassW(shell_cls.as_ptr(), null_mut()), TRUE);
            assert_eq!(window::DestroyWindow(filler), TRUE);
            assert_eq!(class::UnregisterClassW(filler_cls.as_ptr(), null_mut()), TRUE);
            DestroySyntheticPointerDevice(filler_dev);

            assert_eq!(InjectSyntheticPointerInput(target_dev, t_down.as_ptr(), 1), TRUE);
            assert_eq!(InjectSyntheticPointerInput(target_dev, t_up.as_ptr(), 1), TRUE);

            DestroySyntheticPointerDevice(target_dev);
            assert_eq!(window::DestroyWindow(target), TRUE);
            assert_eq!(class::UnregisterClassW(target_cls.as_ptr(), null_mut()), TRUE);
        }
    }

    fn build_pen_pti(id: u32, x: i32, y: i32, flags: u32, pressure: u32) -> [u8; SYNTHETIC_STRIDE] {
        let mut out = [0u8; SYNTHETIC_STRIDE];
        out[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        out[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[108..112].copy_from_slice(&1u32.to_le_bytes());
        out[112..116].copy_from_slice(&pressure.to_le_bytes());
        out
    }

    #[test]
    fn retired_device_display_and_target_do_not_leak_legacy_packets_or_publish_state() {
        use crate::misc::win32u::suppress293;

        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        palm294::reset_for_test();
        suppress293::reset_cursor_suppression_for_test();

        unsafe {
            let (hwnd, cls) = make_window("InjRetireNoLeakWnd", 40, 40, 220, 220);
            assert_eq!(RegisterTouchWindow(hwnd, 0), TRUE);
            let pen_dev = CreateSyntheticPointerDevice(PT_PEN, 1, 3);
            assert_ne!(pen_dev, 0);

            // Prime pen presence so subsequent in-zone touch frames buffer.
            let p_down = build_pen_pti(1, 100, 100, DOWN | IN_RANGE | IN_CONTACT, 512);
            let p_up = build_pen_pti(1, 100, 100, UP, 0);
            assert_eq!(InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1), TRUE);
            assert_eq!(InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1), TRUE);
            let mut m = MSG::default();
            while message::PeekMessageW(&mut m, hwnd, 0x0245, 0x024a, message::PM_REMOVE) != FALSE {
            }

            let zone_rect = RECT::new(40, 40, 260, 260);
            let zone_id = palm294::NtUserCreatePalmRejectionDelayZone(
                null_mut(),
                &zone_rect,
                null_mut(),
                null(),
                FALSE,
            );
            assert_ne!(zone_id, 0);

            // 1. Device removal while buffered drops frames without leaking WM_TOUCH packets
            // or suppressing cursor / publishing visualization.
            suppress293::reset_cursor_suppression_for_test();
            let touch_dev1 = CreateSyntheticPointerDevice(PT_TOUCH, 1, 1);
            assert_ne!(touch_dev1, 0);
            let t_down = build_touch_pti(1, 100, 100, DOWN | IN_RANGE | IN_CONTACT);
            assert_eq!(
                InjectSyntheticPointerInput(touch_dev1, t_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(palm294::buffered_count_for_test(), 1);
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            DestroySyntheticPointerDevice(touch_dev1);
            assert_eq!(palm294::buffered_count_for_test(), 0);
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, WM_TOUCH, WM_TOUCH, message::PM_REMOVE),
                FALSE
            );

            // 2. Display change while buffered retires frames without leaking packets or
            // suppressing cursor.
            let touch_dev2 = CreateSyntheticPointerDevice(PT_TOUCH, 1, 1);
            assert_ne!(touch_dev2, 0);
            assert_eq!(
                InjectSyntheticPointerInput(touch_dev2, t_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(palm294::buffered_count_for_test(), 1);
            display_changed();
            assert_eq!(palm294::buffered_count_for_test(), 0);
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, WM_TOUCH, WM_TOUCH, message::PM_REMOVE),
                FALSE
            );

            // 3. In-flight deliver_published / deliver_delayed races retract published
            // legacy packets and skip visual/suppression publication when display_epoch,
            // device handle, or target HWND has retired.
            let make_contact = |target_hwnd: usize, dev: usize, pid: u32| -> (Contact, u32) {
                let mut t: Touch = std::mem::zeroed();
                t.pointer.kind = PT_TOUCH;
                t.pointer.id = pid;
                t.pointer.frame = 1;
                t.pointer.source = dev;
                t.pointer.target = target_hwnd;
                t.pointer.flags = DOWN | IN_RANGE | IN_CONTACT;
                t.pointer.pixel = POINT { x: 100, y: 100 };
                (Contact::Touch(t), 1)
            };

            // 3a. Stale display epoch in deliver_published retracts WM_TOUCH handle.
            let stale_epoch = DISPLAY_EPOCH.load(Ordering::Acquire).wrapping_sub(1);
            let mut batch_epoch = prepare(
                vec![make_contact(hwnd as usize, touch_dev2, 41001)],
                true,
                qpc_now(),
            )
            .unwrap();
            publish_batch_legacy(&mut batch_epoch).unwrap();
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 1);
            deliver_published(
                batch_epoch,
                DeliveryMeta {
                    device_id: touch_dev2,
                    device_kind: PT_TOUCH,
                    feedback_mode: 1,
                    display_epoch: stale_epoch,
                    cancel: false,
                    automatic: true,
                    time: 1,
                    caller_tid: Some(crate::teb::thread_id()),
                },
                false,
            );
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(visual297::NtUserHidePointerContactVisualization(41001), FALSE);

            // 3b. Removed device in deliver_published retracts WM_TOUCH handle.
            let cur_epoch = DISPLAY_EPOCH.load(Ordering::Acquire);
            let mut batch_dev = prepare(
                vec![make_contact(hwnd as usize, touch_dev1, 41002)],
                true,
                qpc_now(),
            )
            .unwrap();
            publish_batch_legacy(&mut batch_dev).unwrap();
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 1);
            deliver_published(
                batch_dev,
                DeliveryMeta {
                    device_id: touch_dev1,
                    device_kind: PT_TOUCH,
                    feedback_mode: 1,
                    display_epoch: cur_epoch,
                    cancel: false,
                    automatic: true,
                    time: 1,
                    caller_tid: Some(crate::teb::thread_id()),
                },
                false,
            );
            assert_eq!(legacy::packet_count_for_hwnd(hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(visual297::NtUserHidePointerContactVisualization(41002), FALSE);

            // 3c. Destroyed target in deliver_published & deliver_delayed leaks nothing.
            let (dead_hwnd, dead_cls) = make_window("InjRetireDeadWnd", 300, 40, 120, 120);
            assert_eq!(RegisterTouchWindow(dead_hwnd, 0), TRUE);
            let mut batch_dead_pub = prepare(
                vec![make_contact(dead_hwnd as usize, touch_dev2, 41003)],
                true,
                qpc_now(),
            )
            .unwrap();
            publish_batch_legacy(&mut batch_dead_pub).unwrap();
            let batch_dead_del = prepare(
                vec![make_contact(dead_hwnd as usize, touch_dev2, 41004)],
                true,
                qpc_now(),
            )
            .unwrap();
            assert_eq!(window::DestroyWindow(dead_hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(dead_cls.as_ptr(), null_mut()), TRUE);
            deliver_published(
                batch_dead_pub,
                DeliveryMeta {
                    device_id: touch_dev2,
                    device_kind: PT_TOUCH,
                    feedback_mode: 1,
                    display_epoch: cur_epoch,
                    cancel: false,
                    automatic: true,
                    time: 1,
                    caller_tid: Some(crate::teb::thread_id()),
                },
                false,
            );
            deliver_delayed(
                batch_dead_del,
                DeliveryMeta {
                    device_id: touch_dev2,
                    device_kind: PT_TOUCH,
                    feedback_mode: 1,
                    display_epoch: cur_epoch,
                    cancel: false,
                    automatic: true,
                    time: 1,
                    caller_tid: None,
                },
            );
            assert_eq!(legacy::packet_count_for_hwnd(dead_hwnd as usize), 0);
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(visual297::NtUserHidePointerContactVisualization(41003), FALSE);
            assert_eq!(visual297::NtUserHidePointerContactVisualization(41004), FALSE);

            // 4. Non-delivered hover-only frame on RegisterTouchWindow must not publish
            // cursor suppression, while a delivered DOWN frame does.
            assert_eq!(palm294::NtUserDestroyPalmRejectionDelayZone(zone_id), TRUE);
            let t_hover = build_touch_pti(9, 100, 100, UPDATE | IN_RANGE);
            let t_hover_leave = build_touch_pti(9, 100, 100, UPDATE);
            assert_eq!(
                InjectSyntheticPointerInput(touch_dev2, t_hover.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, WM_TOUCH, WM_TOUCH, message::PM_REMOVE),
                FALSE
            );
            assert!(!suppress293::is_cursor_suppressed());
            assert_eq!(
                InjectSyntheticPointerInput(touch_dev2, t_hover_leave.as_ptr(), 1),
                TRUE
            );
            assert!(!suppress293::is_cursor_suppressed());

            assert_eq!(
                InjectSyntheticPointerInput(touch_dev2, t_down.as_ptr(), 1),
                TRUE
            );
            assert!(suppress293::is_cursor_suppressed());
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, WM_TOUCH, WM_TOUCH, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(CloseTouchInputHandle(m.lparam as usize), TRUE);

            // Cleanup.
            DestroySyntheticPointerDevice(touch_dev2);
            DestroySyntheticPointerDevice(pen_dev);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
            palm294::reset_for_test();
            suppress293::reset_cursor_suppression_for_test();
        }
    }
}
