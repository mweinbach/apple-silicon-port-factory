//! WM_TOUCH and WM_GESTURE own explicit, non-pointer packet handles.
//! Closing or passing a packet to DefWindowProc consumes that handle.

use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const INVALID_HANDLE: u32 = err::ERROR_INVALID_HANDLE;
const ERROR_NO_MORE_USER_HANDLES: u32 = 1158;
const MAX_PACKETS: usize = 10_000;
const MAX_TOUCH_FRAME_INPUTS: usize = 4096;
const MAX_GESTURE_EXTRA_BYTES: usize = 64 * 1024;
const INPUT_SIZE: usize = 48;
const GESTURE_SIZE: usize = 56;
const GESTURE_ALLOC_OVERHEAD: u32 = 0x40;
const GESTURE_MAX_ID: u32 = 0x100;
const GESTURE_ALLOWED_FLAGS: u32 = 0x7;

#[repr(C)]
#[derive(Clone, Copy)]
struct TouchInput {
    x: i32,
    y: i32,
    source: usize,
    id: u32,
    flags: u32,
    mask: u32,
    time: u32,
    extra: usize,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GestureInfo {
    size: u32,
    flags: u32,
    id: u32,
    reserved: u32,
    target: usize,
    location: [i16; 2],
    instance: u32,
    sequence: u32,
    padding: u32,
    args: u64,
    extra: u32,
    trailing: u32,
}
const _: () =
    assert!(size_of::<TouchInput>() == INPUT_SIZE && size_of::<GestureInfo>() == GESTURE_SIZE);

#[derive(Clone)]
enum Data {
    Touch(Arc<[TouchInput]>),
    Gesture(GestureInfo, Arc<[u8]>),
}

#[derive(Clone)]
struct Packet {
    hwnd: usize,
    tid: u32,
    data: Data,
}

impl Packet {
    fn matches(&self, msg: u32) -> bool {
        matches!(
            (&self.data, msg),
            (Data::Touch(_), WM_TOUCH) | (Data::Gesture(..), WM_GESTURE)
        )
    }
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x5a10_0000);
static PACKETS: OnceLock<Mutex<HashMap<usize, Packet>>> = OnceLock::new();

fn packets() -> &'static Mutex<HashMap<usize, Packet>> {
    PACKETS.get_or_init(Default::default)
}

pub(super) fn forget(hwnd: usize) {
    if let Some(map) = PACKETS.get() {
        map.lock().unwrap().retain(|_, packet| packet.hwnd != hwnd);
    }
}

/// Queue teardown also retires PostThreadMessage packets, which have no
/// HWND to receive the normal destruction notification. This can run during
/// TLS destruction, so avoid thread lookup and any guest or driver callback.
pub(in crate::user32) fn forget_thread(tid: u32) {
    if let Some(map) = PACKETS.get() {
        map.lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, p| p.tid != tid);
    }
}

// WM_TOUCH is an ownership transfer, even when sender and receiver share
// a queue. Microsoft Learn, “SendMessage, PostMessage, and Related
// Functions”, requires the sender's HTOUCHINPUT to be invalid afterwards.
// Never publish a guest address or forward the sender's handle unchanged.
fn take_touch(map: &mut HashMap<usize, Packet>, token: usize, tid: u32) -> Result<Packet, u32> {
    let Some(packet) = map.get(&token).filter(|p| p.matches(WM_TOUCH)) else {
        return Err(INVALID_HANDLE);
    };
    if packet.tid != tid {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    map.remove(&token).ok_or(INVALID_HANDLE)
}

pub(in crate::user32) fn forward_touch(hwnd: usize, tid: u32, lp: isize) -> Result<isize, u32> {
    let caller = crate::teb::thread_id();
    let mut map = packets().lock().unwrap();
    let mut packet = take_touch(&mut map, lp as usize, caller)?;
    packet.hwnd = hwnd;
    packet.tid = tid;
    let handle = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
    map.insert(handle, packet);
    Ok(handle as isize)
}

/// Only the queue owner (or the sender while retracting a pending send)
/// can retire this unique token. A message already dispatched is left to
/// its receiver, including across an early ReplyMessage or a timeout.
pub(in crate::user32) fn retract_touch(tid: u32, lp: isize) {
    if let Some(map) = PACKETS.get() {
        let _ = take_touch(&mut map.lock().unwrap(), lp as usize, tid);
    }
}

/// A broadcast needs independent transfers. The callback receives a fresh
/// sender-owned token. Invalid destinations can fail before consuming it.
pub(in crate::user32) fn broadcast_touch(
    lp: isize,
    destinations: Vec<usize>,
    mut send: impl FnMut(usize, isize),
) -> Result<(), u32> {
    let caller = crate::teb::thread_id();
    let mut source = take_touch(&mut packets().lock().unwrap(), lp as usize, caller)?;
    source.hwnd = 0;
    for hwnd in destinations {
        let token = {
            let mut map = packets().lock().unwrap();
            if map.len() == MAX_PACKETS {
                return Err(1816);
            }
            let h = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
            map.insert(h, source.clone());
            h as isize
        };
        send(hwnd, token);
        retract_touch(caller, token);
    }
    Ok(())
}

fn read(handle: usize) -> Result<Data, u32> {
    let tid = crate::teb::thread_id();
    let map = packets().lock().unwrap();
    let packet = map.get(&handle).ok_or(INVALID_HANDLE)?;
    if packet.tid != tid {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(packet.data.clone())
}

fn close(handle: usize, msg: u32, hwnd: Option<usize>) -> Result<(), u32> {
    let tid = crate::teb::thread_id();
    let mut map = packets().lock().unwrap();
    let packet = map.get(&handle).ok_or(INVALID_HANDLE)?;
    if !packet.matches(msg) || hwnd.is_some_and(|hwnd| packet.hwnd != hwnd) {
        return Err(INVALID_HANDLE);
    }
    if packet.tid != tid {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    map.remove(&handle);
    Ok(())
}

pub(in crate::user32) fn def_message(hwnd: usize, msg: u32, lp: isize) -> isize {
    let _ = close(lp as usize, msg, Some(hwnd));
    0
}

pub unsafe extern "win64" fn GetTouchInputInfo(
    handle: usize,
    count: u32,
    output: *mut u8,
    size: i32,
) -> BOOL {
    if count == 0 || size != INPUT_SIZE as i32 || output.is_null() {
        return fail(INVALID);
    }
    let inputs = match read(handle) {
        Ok(Data::Touch(samples)) => samples,
        Ok(_) => return fail(INVALID_HANDLE),
        Err(e) => return fail(e),
    };
    let n = inputs.len().min(count as usize);
    if !guest::valid(output as usize, n * INPUT_SIZE, true) {
        return fail(err::ERROR_NOACCESS);
    }
    std::ptr::copy_nonoverlapping(inputs.as_ptr().cast::<u8>(), output, n * INPUT_SIZE);
    TRUE
}

pub unsafe extern "win64" fn CloseTouchInputHandle(handle: usize) -> BOOL {
    close(handle, WM_TOUCH, None).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetGestureInfo(handle: usize, output: *mut u8) -> BOOL {
    if output.is_null() {
        return fail(INVALID);
    }
    if !guest::valid(output as usize, 4, false) {
        return fail(err::ERROR_NOACCESS);
    }
    if output.cast::<u32>().read_unaligned() as usize != GESTURE_SIZE {
        return fail(INVALID);
    }
    if !guest::valid(output as usize, GESTURE_SIZE, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let value = match read(handle) {
        Ok(Data::Gesture(value, _)) => value,
        Ok(_) => return fail(INVALID_HANDLE),
        Err(e) => return fail(e),
    };
    output.cast::<GestureInfo>().write_unaligned(value);
    TRUE
}

pub unsafe extern "win64" fn GetGestureExtraArgs(handle: usize, count: u32, args: *mut u8) -> BOOL {
    let (info, extra) = match read(handle) {
        Ok(Data::Gesture(info, extra)) => (info, extra),
        Ok(_) => return fail(INVALID_HANDLE),
        Err(code) => return fail(code),
    };
    // Standard recognized gestures carry cbExtraArgs == 0; reading the empty
    // payload never consumes the handle.
    if extra.is_empty() && info.extra == 0 {
        return if count == 0 { TRUE } else { fail(NO_DATA) };
    }
    if args.is_null() {
        return fail(INVALID);
    }
    if (count as usize) < extra.len() {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::valid(args as usize, extra.len(), true)
        || crate::kernel32::memory::write_guest_io_bytes(args, &*extra).is_err()
    {
        return fail(err::ERROR_INVALID_ADDRESS);
    }
    TRUE
}

pub unsafe extern "win64" fn CloseGestureInfoHandle(handle: usize) -> BOOL {
    close(handle, WM_GESTURE, None).map_or_else(fail, |_| TRUE)
}

fn touch_input_from_bytes(chunk: &[u8]) -> TouchInput {
    TouchInput {
        x: i32::from_le_bytes(chunk[0x00..0x04].try_into().unwrap()),
        y: i32::from_le_bytes(chunk[0x04..0x08].try_into().unwrap()),
        source: u64::from_le_bytes(chunk[0x08..0x10].try_into().unwrap()) as usize,
        id: u32::from_le_bytes(chunk[0x10..0x14].try_into().unwrap()),
        flags: u32::from_le_bytes(chunk[0x14..0x18].try_into().unwrap()),
        mask: u32::from_le_bytes(chunk[0x18..0x1c].try_into().unwrap()),
        time: u32::from_le_bytes(chunk[0x1c..0x20].try_into().unwrap()),
        extra: u64::from_le_bytes(chunk[0x20..0x28].try_into().unwrap()) as usize,
        width: u32::from_le_bytes(chunk[0x28..0x2c].try_into().unwrap()),
        height: u32::from_le_bytes(chunk[0x2c..0x30].try_into().unwrap()),
    }
}

fn gesture_info_from_bytes(raw_info: &[u8; GESTURE_SIZE]) -> GestureInfo {
    GestureInfo {
        size: u32::from_le_bytes(raw_info[0x00..0x04].try_into().unwrap()),
        flags: u32::from_le_bytes(raw_info[0x04..0x08].try_into().unwrap()),
        id: u32::from_le_bytes(raw_info[0x08..0x0c].try_into().unwrap()),
        reserved: u32::from_le_bytes(raw_info[0x0c..0x10].try_into().unwrap()),
        target: u64::from_le_bytes(raw_info[0x10..0x18].try_into().unwrap()) as usize,
        location: [
            i16::from_le_bytes(raw_info[0x18..0x1a].try_into().unwrap()),
            i16::from_le_bytes(raw_info[0x1a..0x1c].try_into().unwrap()),
        ],
        instance: u32::from_le_bytes(raw_info[0x1c..0x20].try_into().unwrap()),
        sequence: u32::from_le_bytes(raw_info[0x20..0x24].try_into().unwrap()),
        padding: u32::from_le_bytes(raw_info[0x24..0x28].try_into().unwrap()),
        args: u64::from_le_bytes(raw_info[0x28..0x30].try_into().unwrap()),
        extra: u32::from_le_bytes(raw_info[0x30..0x34].try_into().unwrap()),
        trailing: u32::from_le_bytes(raw_info[0x34..0x38].try_into().unwrap()),
    }
}

fn validate_same_thread_window(hwnd: HWND) -> Result<(usize, u32), u32> {
    let hwnd_val = hwnd as usize;
    if hwnd_val == 0 || hwnd_val == window::DESKTOP_HWND {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let Some(w) = window::get(hwnd_val) else {
        return Err(err::ERROR_ACCESS_DENIED);
    };
    let destroying = w.data().destroying;
    let owner_tid = w.tid;
    drop(w);
    let tid = crate::teb::thread_id();
    if destroying || owner_tid != tid {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((hwnd_val, tid))
}

fn retract_gesture(tid: u32, handle: usize) {
    if let Some(map) = PACKETS.get() {
        let mut map = map.lock().unwrap_or_else(|p| p.into_inner());
        if map
            .get(&handle)
            .is_some_and(|p| p.matches(WM_GESTURE) && p.tid == tid)
        {
            map.remove(&handle);
        }
    }
}

/// Ordinal `#1502` (`SendTouchFrame`, retail `user32.dll` 10.0.26100.712
/// RVA `0x2b3f0..0x2b574`, ordinal-only `-noname`).
///
/// Validates that `hwnd` is a live window owned by the calling thread
/// (`ERROR_ACCESS_DENIED`), validates `count` (`1..=u32::MAX / 48`,
/// `ERROR_INVALID_PARAMETER`), reads `count` 48-byte `TOUCHINPUT` records from
/// guest memory, allocates a current-thread-owned `HTOUCHINPUT` packet, drops
/// the packet lock, and delivers synchronous `WM_TOUCH (0x0240)` to `hwnd` via
/// `SendMessageW(hwnd, WM_TOUCH, count, hTouchInput)`.
pub(crate) unsafe extern "win64" fn send_touch_frame(
    hwnd: HWND,
    count: u32,
    inputs: *const u8,
) -> BOOL {
    let (hwnd_val, tid) = match validate_same_thread_window(hwnd) {
        Ok(v) => v,
        Err(code) => return fail(code),
    };
    let Some(byte_len_u32) = count.checked_mul(INPUT_SIZE as u32).filter(|&n| n != 0) else {
        return fail(INVALID);
    };
    let byte_len = byte_len_u32 as usize;
    if inputs.is_null() {
        return fail(INVALID);
    }
    let inputs_addr = inputs as usize;
    if inputs_addr.checked_add(byte_len).is_none() || !guest::valid(inputs_addr, byte_len, false) {
        return fail(err::ERROR_NOACCESS);
    }
    if (count as usize) > MAX_TOUCH_FRAME_INPUTS {
        return fail(err::ERROR_OUTOFMEMORY);
    }
    let mut raw = vec![0u8; byte_len];
    if crate::kernel32::memory::read_guest_io_bytes(inputs, &mut raw).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    let samples: Arc<[TouchInput]> = raw
        .chunks_exact(INPUT_SIZE)
        .map(touch_input_from_bytes)
        .collect();
    let handle = {
        let mut map = packets().lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_PACKETS {
            return fail(ERROR_NO_MORE_USER_HANDLES);
        }
        let h = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
        map.insert(
            h,
            Packet {
                hwnd: hwnd_val,
                tid,
                data: Data::Touch(samples),
            },
        );
        h
    };
    if message::send_message_timeout(
        hwnd_val,
        WM_TOUCH,
        count as usize,
        handle as isize,
        crate::types::INFINITE,
    )
    .is_none()
    {
        retract_touch(tid, handle as isize);
        return FALSE;
    }
    TRUE
}

/// Ordinal `#2506` (`SendGesture`, retail `user32.dll` 10.0.26100.712
/// RVA `0x2b0c0..0x2b2c2`, ordinal-only `-noname`).
///
/// Validates that `hwnd` is a live window owned by the calling thread
/// (`ERROR_ACCESS_DENIED`), reads the 56-byte `GESTUREINFO` descriptor,
/// validates `hwndTarget == hwnd`, `dwID in 1..=256`, `dwFlags & !7 == 0`,
/// `(cbExtraArgs == 0) == extra_args.is_null()`, and `cbExtraArgs + 0x40`
/// overflow (`ERROR_OUTOFMEMORY`), copies optional extra arguments, allocates
/// a current-thread-owned `HGESTUREINFO` packet, drops the packet lock, and
/// delivers synchronous `WM_GESTURE (0x0119)` to `hwnd` via
/// `SendMessageW(hwnd, WM_GESTURE, dwID, hGestureInfo)`.
pub(crate) unsafe extern "win64" fn send_gesture(
    hwnd: HWND,
    gesture_info: *const u8,
    extra_args: *const u8,
) -> BOOL {
    let (hwnd_val, tid) = match validate_same_thread_window(hwnd) {
        Ok(v) => v,
        Err(code) => return fail(code),
    };
    if gesture_info.is_null() {
        return fail(INVALID);
    }
    let info_addr = gesture_info as usize;
    if info_addr.checked_add(GESTURE_SIZE).is_none() || !guest::valid(info_addr, GESTURE_SIZE, false)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let mut raw_info = [0u8; GESTURE_SIZE];
    if crate::kernel32::memory::read_guest_io_bytes(gesture_info, &mut raw_info).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    let info = gesture_info_from_bytes(&raw_info);
    if info.target != hwnd_val
        || info.id == 0
        || info.id > GESTURE_MAX_ID
        || (info.flags & !GESTURE_ALLOWED_FLAGS) != 0
        || (info.extra == 0) != extra_args.is_null()
    {
        return fail(INVALID);
    }
    if info.extra.checked_add(GESTURE_ALLOC_OVERHEAD).is_none() {
        return fail(err::ERROR_OUTOFMEMORY);
    }
    let extra = if info.extra != 0 {
        let extra_len = info.extra as usize;
        let extra_addr = extra_args as usize;
        if extra_addr.checked_add(extra_len).is_none()
            || !guest::valid(extra_addr, extra_len, false)
        {
            return fail(err::ERROR_NOACCESS);
        }
        if extra_len > MAX_GESTURE_EXTRA_BYTES {
            return fail(err::ERROR_OUTOFMEMORY);
        }
        let mut buf = vec![0u8; extra_len];
        if crate::kernel32::memory::read_guest_io_bytes(extra_args, &mut buf).is_err() {
            return fail(err::ERROR_NOACCESS);
        }
        Arc::<[u8]>::from(buf)
    } else {
        Arc::<[u8]>::from(&[][..])
    };
    let handle = {
        let mut map = packets().lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_PACKETS {
            return fail(ERROR_NO_MORE_USER_HANDLES);
        }
        let h = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
        map.insert(
            h,
            Packet {
                hwnd: hwnd_val,
                tid,
                data: Data::Gesture(info, extra),
            },
        );
        h
    };
    if message::send_message_timeout(
        hwnd_val,
        WM_GESTURE,
        info.id as usize,
        handle as isize,
        crate::types::INFINITE,
    )
    .is_none()
    {
        retract_gesture(tid, handle);
        return FALSE;
    }
    TRUE
}

/// Allocates a target-thread-owned `HGESTUREINFO` packet for `hwnd`/`tid`,
/// posts `WM_GESTURE (0x0119)` with `wParam = dwID` and `lParam = handle`,
/// and frees the handle if posting fails or races window destruction.
pub(crate) fn inject_gesture_packet(
    hwnd: usize,
    tid: u32,
    raw_info: &[u8; GESTURE_SIZE],
    extra: &[u8],
) -> Result<(), u32> {
    let info = gesture_info_from_bytes(raw_info);
    let handle = {
        let mut map = packets().lock().unwrap();
        if map.len() >= MAX_PACKETS {
            return Err(err::ERROR_NOT_ENOUGH_QUOTA);
        }
        let h = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
        map.insert(
            h,
            Packet {
                hwnd,
                tid,
                data: Data::Gesture(info, Arc::from(extra)),
            },
        );
        h
    };
    if message::post_message(hwnd, WM_GESTURE, info.id as usize, handle as isize) == FALSE {
        let code = crate::teb::last_error();
        packets().lock().unwrap().remove(&handle);
        return Err(if code != 0 {
            code
        } else {
            e::INVALID_WINDOW_HANDLE
        });
    }
    if !window::exists(hwnd) || !message::has_queue(tid) {
        packets().lock().unwrap().remove(&handle);
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    super::super::record_last_input(tick_ms());
    Ok(())
}

fn touch_data(frame: &Frame, flags: u32, clock: bool) -> Option<Data> {
    let mut samples = Vec::new();
    for sample in &frame.contacts {
        let Contact::Touch(t) = sample else { continue };
        let p = &t.pointer;
        if p.flags & (IN_CONTACT | UP) == 0 {
            continue;
        }
        let mut event = match p.flags & (DOWN | UP) {
            DOWN => 2,
            UP => 4,
            _ => 1,
        };
        if p.flags & IN_RANGE != 0 {
            event |= 8;
        }
        if p.flags & PRIMARY != 0 {
            event |= 0x10;
        }
        if flags & 1 != 0 {
            event |= 0x20;
        }
        let has_area = t.mask & 1 != 0;
        samples.push(TouchInput {
            x: p.pixel.x.saturating_mul(100),
            y: p.pixel.y.saturating_mul(100),
            source: p.source,
            id: p.id,
            flags: event,
            mask: u32::from(clock) | if has_area { 4 } else { 0 },
            time: p.time,
            extra: 0,
            width: if has_area {
                t.area.right.abs_diff(t.area.left).saturating_mul(100)
            } else {
                0
            },
            height: if has_area {
                t.area.bottom.abs_diff(t.area.top).saturating_mul(100)
            } else {
                0
            },
        });
    }
    (!samples.is_empty()).then(|| Data::Touch(samples.into()))
}

fn gesture_data(p: &PointerInfo, id: u32, flags: u32) -> Data {
    Data::Gesture(
        GestureInfo {
            size: GESTURE_SIZE as u32,
            flags,
            id,
            reserved: 0,
            target: p.target,
            location: [p.pixel.x as i16, p.pixel.y as i16],
            instance: p.id,
            sequence: p.id,
            padding: 0,
            args: 0, // no inertia is synthesized
            extra: 0,
            trailing: 0,
        },
        Arc::<[u8]>::from(&[][..]),
    )
}

pub(super) struct Prepared {
    message: MSG,
    packet: Packet,
}

pub(super) fn prepare(frame: &Frame, tid: u32, automatic: bool) -> Option<Vec<Prepared>> {
    let p = frame.contacts.first()?.pointer();
    if p.kind != PT_TOUCH {
        return None;
    }
    let mut pending = Vec::new();
    let mut append = |p: &PointerInfo, data: Data| {
        let (message, count) = match &data {
            Data::Touch(records) => (WM_TOUCH, records.len()),
            Data::Gesture(..) => (WM_GESTURE, 0),
        };
        pending.push(Prepared {
            message: MSG {
                hwnd: frame.target,
                message,
                wparam: count,
                time: p.time,
                pt: p.pixel,
                ..Default::default()
            },
            packet: Packet {
                hwnd: frame.target,
                tid,
                data,
            },
        });
    };
    if let Some(flags) = config::flags(frame.target) {
        if let Some(data) = touch_data(frame, flags, automatic) {
            append(p, data);
        }
        return Some(pending);
    }
    // A window can explicitly opt into single-finger pan in either
    // direction. Send one gesture sequence, without transferring any
    // pointer or interpreting arbitrary bytes as a packet handle.
    if frame.contacts.len() != 1 || config::pan(frame.target) & 6 == 0 {
        return None;
    }
    if p.flags & DOWN != 0 {
        append(p, gesture_data(p, 1, 1)); // GID_BEGIN
        append(p, gesture_data(p, 4, 1)); // GID_PAN | GF_BEGIN
    } else if p.flags & (UP | CANCELED) != 0 {
        append(p, gesture_data(p, 4, 4)); // GF_END
        append(p, gesture_data(p, 2, 4)); // GID_END
    } else if p.flags & IN_CONTACT != 0 {
        append(p, gesture_data(p, 4, 0));
    }
    Some(pending)
}

/// Publish every legacy record atomically or fail the whole input frame.
/// This is called under the device lock but never under a queue lock.
pub(super) fn publish(pending: Vec<Prepared>) -> Result<Vec<MSG>, u32> {
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let mut map = packets().lock().unwrap();
    if map.len() + pending.len() > MAX_PACKETS {
        return Err(1816); // ERROR_NOT_ENOUGH_QUOTA
    }
    let mut messages = Vec::with_capacity(pending.len());
    for Prepared {
        mut message,
        packet,
    } in pending
    {
        let h = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
        message.lparam = h as isize;
        map.insert(h, packet);
        messages.push(message);
    }
    Ok(messages)
}

/// Retract unpublished/undelivered `WM_TOUCH` and `WM_GESTURE` packet handles
/// allocated by [`publish`] when a frame is aborted before queueing.
pub(super) fn retract_messages(events: &[MSG]) {
    let mut handles = Vec::new();
    for msg in events {
        if matches!(msg.message, WM_TOUCH | WM_GESTURE) && msg.lparam != 0 {
            handles.push((msg.lparam as usize, msg.message));
        }
    }
    if handles.is_empty() {
        return;
    }
    if let Some(map) = PACKETS.get() {
        let mut map = map.lock().unwrap_or_else(|p| p.into_inner());
        for (handle, kind) in handles {
            if map.get(&handle).is_some_and(|p| p.matches(kind)) {
                map.remove(&handle);
            }
        }
    }
}

#[cfg(test)]
pub(super) fn packet_count_for_hwnd(hwnd: usize) -> usize {
    PACKETS.get().map_or(0, |map| {
        map.lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|p| p.hwnd == hwnd)
            .count()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn pending_sample() -> isize {
        let sample = TouchInput {
            x: 101,
            y: -55,
            source: 0,
            id: 12,
            flags: 2,
            mask: 0,
            time: 0,
            extra: 0,
            width: 0,
            height: 0,
        };
        let packet = Packet {
            hwnd: 0,
            tid: crate::teb::thread_id(),
            data: Data::Touch(Arc::from([sample])),
        };
        let mut message = MSG::default();
        message.message = WM_TOUCH;
        publish(vec![Prepared { message, packet }]).unwrap()[0].lparam
    }

    #[test]
    fn thread_posts_move_packet_ownership_and_broadcast_clones_per_recipient() {
        let token = pending_sample();
        let (send, ready) = mpsc::channel();
        let (release, begin) = mpsc::channel();
        let receiver = std::thread::spawn(move || unsafe {
            let _queue = message::current_queue();
            send.send(crate::teb::thread_id()).unwrap();
            begin.recv().unwrap();
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    std::ptr::null_mut(),
                    WM_TOUCH,
                    WM_TOUCH,
                    message::PM_REMOVE
                ),
                TRUE
            );
            assert_ne!(msg.lparam, token);
            let mut out = [0u8; 48];
            assert_eq!(
                GetTouchInputInfo(msg.lparam as usize, 1, out.as_mut_ptr(), 48),
                TRUE
            );
            assert_eq!(out.as_ptr().cast::<[i32; 2]>().read_unaligned(), [101, -55]);
            assert_eq!(CloseTouchInputHandle(msg.lparam as usize), TRUE);
        });
        let tid = ready.recv().unwrap();
        assert_eq!(
            unsafe { message::PostThreadMessageW(tid, WM_TOUCH, 1, token) },
            TRUE
        );
        assert!(matches!(read(token as usize), Err(INVALID_HANDLE)));
        release.send(()).unwrap();
        receiver.join().unwrap();

        let token = pending_sample();
        let mut delivered = Vec::new();
        broadcast_touch(token, vec![1, 2], |hwnd, sender| {
            let handle = forward_touch(hwnd, crate::teb::thread_id(), sender).unwrap();
            delivered.push(handle);
        })
        .unwrap();
        assert_eq!(delivered.len(), 2);
        assert_ne!(delivered[0], delivered[1]);
        assert!(matches!(read(token as usize), Err(INVALID_HANDLE)));
        retract_touch(crate::teb::thread_id(), delivered[0]);
        assert!(matches!(read(delivered[0] as usize), Err(INVALID_HANDLE)));
        assert!(matches!(read(delivered[1] as usize), Ok(Data::Touch(_))));
        assert_eq!(def_message(2, WM_TOUCH, delivered[1]), 0);
        assert!(matches!(read(delivered[1] as usize), Err(INVALID_HANDLE)));
    }

    #[test]
    fn retract_messages_cleans_both_touch_and_gesture_handles_idempotently() {
        let tid = crate::teb::thread_id();
        let touch_prep = Prepared {
            message: MSG {
                hwnd: 0x1234,
                message: WM_TOUCH,
                wparam: 1,
                ..Default::default()
            },
            packet: Packet {
                hwnd: 0x1234,
                tid,
                data: Data::Touch(Arc::from([TouchInput {
                    x: 10,
                    y: 20,
                    source: 0,
                    id: 7,
                    flags: 2,
                    mask: 0,
                    time: 0,
                    extra: 0,
                    width: 0,
                    height: 0,
                }])),
            },
        };
        let gesture_prep = Prepared {
            message: MSG {
                hwnd: 0x1234,
                message: WM_GESTURE,
                wparam: 0,
                ..Default::default()
            },
            packet: Packet {
                hwnd: 0x1234,
                tid,
                data: Data::Gesture(
                    GestureInfo {
                        size: GESTURE_SIZE as u32,
                        flags: 1,
                        id: 4,
                        reserved: 0,
                        target: 0x1234,
                        location: [10, 20],
                        instance: 7,
                        sequence: 7,
                        padding: 0,
                        args: 0,
                        extra: 0,
                        trailing: 0,
                    },
                    Arc::<[u8]>::from(&[][..]),
                ),
            },
        };
        let msgs = publish(vec![touch_prep, gesture_prep]).unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(matches!(read(msgs[0].lparam as usize), Ok(Data::Touch(_))));
        assert!(matches!(read(msgs[1].lparam as usize), Ok(Data::Gesture(..))));
        assert_eq!(packet_count_for_hwnd(0x1234), 2);

        retract_messages(&msgs);
        assert!(matches!(read(msgs[0].lparam as usize), Err(INVALID_HANDLE)));
        assert!(matches!(read(msgs[1].lparam as usize), Err(INVALID_HANDLE)));
        assert_eq!(packet_count_for_hwnd(0x1234), 0);

        // Idempotent second call must not panic or affect other packets.
        retract_messages(&msgs);
    }

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;

    struct TestWindow {
        hwnd: HWND,
        class_name: Vec<u16>,
    }

    impl TestWindow {
        unsafe fn new(name: &str, wndproc: usize) -> Self {
            let atom = crate::user32::class::register(crate::user32::class::ClassDesc {
                name: name.to_owned(),
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            assert_ne!(atom, 0);
            let class_name = crate::strings::to_wide_z(name);
            let hwnd = window::CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                crate::user32::ws::POPUP,
                0,
                0,
                120,
                80,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            Self { hwnd, class_name }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.hwnd);
                let _ = crate::user32::class::UnregisterClassW(
                    self.class_name.as_ptr(),
                    std::ptr::null_mut(),
                );
            }
        }
    }

    fn encode_touch_input(
        x: i32,
        y: i32,
        source: usize,
        id: u32,
        flags: u32,
        mask: u32,
        time: u32,
        extra: usize,
        width: u32,
        height: u32,
    ) -> [u8; INPUT_SIZE] {
        let mut buf = [0u8; INPUT_SIZE];
        buf[0x00..0x04].copy_from_slice(&x.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&y.to_le_bytes());
        buf[0x08..0x10].copy_from_slice(&(source as u64).to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&id.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        buf[0x18..0x1c].copy_from_slice(&mask.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&time.to_le_bytes());
        buf[0x20..0x28].copy_from_slice(&(extra as u64).to_le_bytes());
        buf[0x28..0x2c].copy_from_slice(&width.to_le_bytes());
        buf[0x2c..0x30].copy_from_slice(&height.to_le_bytes());
        buf
    }

    fn encode_gesture_info(
        cb_size: u32,
        flags: u32,
        id: u32,
        target: HWND,
        x: i16,
        y: i16,
        instance: u32,
        sequence: u32,
        args: u64,
        cb_extra: u32,
    ) -> [u8; GESTURE_SIZE] {
        let mut buf = [0u8; GESTURE_SIZE];
        buf[0x00..0x04].copy_from_slice(&cb_size.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&flags.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&id.to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&(target as usize as u64).to_le_bytes());
        buf[0x18..0x1a].copy_from_slice(&x.to_le_bytes());
        buf[0x1a..0x1c].copy_from_slice(&y.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&instance.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&sequence.to_le_bytes());
        buf[0x28..0x30].copy_from_slice(&args.to_le_bytes());
        buf[0x30..0x34].copy_from_slice(&cb_extra.to_le_bytes());
        buf
    }

    #[derive(Default)]
    struct TouchCapture {
        calls: Vec<(usize, Vec<u8>)>,
        nested_payload: Option<[u8; INPUT_SIZE]>,
        pass_to_def: bool,
    }

    #[derive(Default)]
    struct GestureCapture {
        calls: Vec<(usize, [u8; GESTURE_SIZE], Vec<u8>)>,
        nested_payload: Option<[u8; GESTURE_SIZE]>,
        pass_to_def: bool,
    }

    thread_local! {
        static TOUCH_CAPTURE: RefCell<TouchCapture> = RefCell::new(TouchCapture::default());
        static GESTURE_CAPTURE: RefCell<GestureCapture> = RefCell::new(GestureCapture::default());
    }

    unsafe extern "win64" fn capture_touch_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: crate::user32::WPARAM,
        lparam: crate::user32::LPARAM,
    ) -> crate::user32::LRESULT {
        if msg == WM_TOUCH {
            let handle = lparam as usize;
            assert_ne!(handle, 0);
            let count = wparam as u32;
            let mut out = vec![0xAAu8; (count as usize) * INPUT_SIZE + 2];
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(GetTouchInputInfo(handle, count, dst, INPUT_SIZE as i32), TRUE);
            let captured = out[1..1 + (count as usize) * INPUT_SIZE].to_vec();

            let nested = TOUCH_CAPTURE.with(|c| c.borrow_mut().nested_payload.take());
            if let Some(nested_bytes) = nested {
                assert_eq!(send_touch_frame(hwnd, 1, nested_bytes.as_ptr()), TRUE);
            }

            let pass_to_def = TOUCH_CAPTURE.with(|c| {
                let mut st = c.borrow_mut();
                st.calls.push((wparam, captured));
                st.pass_to_def
            });
            if pass_to_def {
                return crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            assert_eq!(CloseTouchInputHandle(handle), TRUE);
            assert_eq!(CloseTouchInputHandle(handle), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_HANDLE);
            return 0;
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe extern "win64" fn capture_gesture_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: crate::user32::WPARAM,
        lparam: crate::user32::LPARAM,
    ) -> crate::user32::LRESULT {
        if msg == WM_GESTURE {
            let handle = lparam as usize;
            assert_ne!(handle, 0);
            let mut out_raw = [0xCCu8; GESTURE_SIZE + 2];
            let dst = out_raw.as_mut_ptr().add(1);
            dst.cast::<u32>().write_unaligned(GESTURE_SIZE as u32);
            assert_eq!(GetGestureInfo(handle, dst), TRUE);
            let mut gi = [0u8; GESTURE_SIZE];
            gi.copy_from_slice(&out_raw[1..1 + GESTURE_SIZE]);
            let cb_extra = u32::from_le_bytes(gi[0x30..0x34].try_into().unwrap());
            let extra = if cb_extra == 0 {
                assert_eq!(GetGestureExtraArgs(handle, 0, std::ptr::null_mut()), TRUE);
                let mut probe = [0u8; 4];
                assert_eq!(GetGestureExtraArgs(handle, 4, probe.as_mut_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), NO_DATA);
                Vec::new()
            } else {
                let mut short = vec![0u8; (cb_extra as usize).saturating_sub(1)];
                assert_eq!(
                    GetGestureExtraArgs(handle, cb_extra - 1, short.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                let mut buf = vec![0xDDu8; cb_extra as usize + 2];
                assert_eq!(
                    GetGestureExtraArgs(handle, cb_extra, buf.as_mut_ptr().add(1)),
                    TRUE
                );
                buf[1..1 + cb_extra as usize].to_vec()
            };

            let nested = GESTURE_CAPTURE.with(|c| c.borrow_mut().nested_payload.take());
            if let Some(nested_gi) = nested {
                assert_eq!(
                    send_gesture(hwnd, nested_gi.as_ptr(), std::ptr::null()),
                    TRUE
                );
            }

            let pass_to_def = GESTURE_CAPTURE.with(|c| {
                let mut st = c.borrow_mut();
                st.calls.push((wparam, gi, extra));
                st.pass_to_def
            });
            if pass_to_def {
                return crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            assert_eq!(CloseGestureInfoHandle(handle), TRUE);
            assert_eq!(CloseGestureInfoHandle(handle), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_HANDLE);
            return 0;
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn send_touch_frame_validates_and_delivers_sync_wm_touch() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let proc_handle = crate::user32::register_typed_host_wndproc(capture_touch_wndproc);
            let win = TestWindow::new("LegacySendTouchFrameWnd", proc_handle);
            let def_win = TestWindow::new(
                "LegacySendTouchFrameDefWnd",
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let noacc = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT_RESERVE,
                PAGE_NOACCESS,
            );
            assert!(!noacc.is_null());

            let t0 = encode_touch_input(1200, -3400, 0x1001, 11, 0x12, 0x05, 777, 0x55AA, 400, 500);
            let t1 = encode_touch_input(5600, 7800, 0x1002, 12, 0x09, 0x01, 778, 0xAA55, 0, 0);

            // Invalid/null/desktop HWND -> ERROR_ACCESS_DENIED (5).
            for bad in [
                std::ptr::null_mut(),
                window::DESKTOP_HWND as HWND,
                0xBEEFusize as HWND,
            ] {
                assert_eq!(send_touch_frame(bad, 1, t0.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // Cross-thread window -> ERROR_ACCESS_DENIED (5).
            let (tx_h, rx_h) = mpsc::channel::<usize>();
            let (tx_end, rx_end) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let w = TestWindow::new(
                    "LegacySendTouchFrameWorker",
                    crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
                );
                tx_h.send(w.hwnd as usize).unwrap();
                rx_end.recv().unwrap();
            });
            let other_hwnd = rx_h.recv().unwrap() as HWND;
            assert_eq!(send_touch_frame(other_hwnd, 1, t0.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            tx_end.send(()).unwrap();
            worker.join().unwrap();

            // Zero count, u32 byte-size overflow, and null pointer -> ERROR_INVALID_PARAMETER (87).
            assert_eq!(send_touch_frame(win.hwnd, 0, t0.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(
                send_touch_frame(win.hwnd, (u32::MAX / INPUT_SIZE as u32) + 1, t0.as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(send_touch_frame(win.hwnd, u32::MAX, t0.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(send_touch_frame(win.hwnd, 1, std::ptr::null()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);

            // Unreadable guest buffer -> ERROR_NOACCESS (998).
            assert_eq!(send_touch_frame(win.hwnd, 1, noacc.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // Bounded allocation cap (> MAX_TOUCH_FRAME_INPUTS) -> ERROR_OUTOFMEMORY (14).
            let over_count = (MAX_TOUCH_FRAME_INPUTS + 1) as u32;
            let big = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                (over_count as usize) * INPUT_SIZE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!big.is_null());
            assert_eq!(send_touch_frame(win.hwnd, over_count, big.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_OUTOFMEMORY);
            assert_eq!(
                crate::kernel32::memory::VirtualFree(big, 0, MEM_RELEASE),
                TRUE
            );

            // Unaligned multi-contact synchronous WM_TOUCH delivery + readback + close.
            let mut unaligned = [0x55u8; INPUT_SIZE * 2 + 2];
            unaligned[1..1 + INPUT_SIZE].copy_from_slice(&t0);
            unaligned[1 + INPUT_SIZE..1 + INPUT_SIZE * 2].copy_from_slice(&t1);
            TOUCH_CAPTURE.with(|c| *c.borrow_mut() = TouchCapture::default());
            assert_eq!(
                send_touch_frame(win.hwnd, 2, unaligned.as_ptr().add(1)),
                TRUE
            );
            TOUCH_CAPTURE.with(|c| {
                let st = c.borrow();
                assert_eq!(st.calls.len(), 1);
                assert_eq!(st.calls[0].0, 2);
                assert_eq!(&st.calls[0].1[..INPUT_SIZE], &t0);
                assert_eq!(&st.calls[0].1[INPUT_SIZE..], &t1);
            });
            assert_eq!(packet_count_for_hwnd(win.hwnd as usize), 0);

            // Nested re-entrant send_touch_frame inside WM_TOUCH handler (no lock held across callback)
            // + DefWindowProcW cleanup path + LastError preservation.
            let nested = encode_touch_input(99, -88, 0x2000, 99, 0x04, 0, 999, 0, 0, 0);
            TOUCH_CAPTURE.with(|c| {
                *c.borrow_mut() = TouchCapture {
                    calls: Vec::new(),
                    nested_payload: Some(nested),
                    pass_to_def: true,
                };
            });
            crate::teb::set_last_error(0x2468);
            assert_eq!(send_touch_frame(win.hwnd, 1, t0.as_ptr()), TRUE);
            assert_eq!(crate::teb::last_error(), 0x2468);
            TOUCH_CAPTURE.with(|c| {
                let st = c.borrow();
                assert_eq!(st.calls.len(), 2);
                assert_eq!(st.calls[0].1.as_slice(), &nested);
                assert_eq!(st.calls[1].1.as_slice(), &t0);
            });
            assert_eq!(packet_count_for_hwnd(win.hwnd as usize), 0);

            // DefWindowProcW window consumes handle cleanly.
            assert_eq!(send_touch_frame(def_win.hwnd, 1, t1.as_ptr()), TRUE);
            assert_eq!(packet_count_for_hwnd(def_win.hwnd as usize), 0);

            assert_eq!(
                crate::kernel32::memory::VirtualFree(noacc, 0, MEM_RELEASE),
                TRUE
            );
        }
    }

    #[test]
    fn send_gesture_validates_and_delivers_sync_wm_gesture() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let proc_handle = crate::user32::register_typed_host_wndproc(capture_gesture_wndproc);
            let win = TestWindow::new("LegacySendGestureWnd", proc_handle);
            let other_same_thread = TestWindow::new(
                "LegacySendGestureOtherWnd",
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let noacc = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT_RESERVE,
                PAGE_NOACCESS,
            );
            assert!(!noacc.is_null());

            let gi_ok = encode_gesture_info(
                GESTURE_SIZE as u32,
                0x7,
                4,
                win.hwnd,
                120,
                -45,
                31,
                7,
                0x1122_3344_5566_7788,
                0,
            );

            // Invalid/null/desktop HWND -> ERROR_ACCESS_DENIED (5).
            for bad in [
                std::ptr::null_mut(),
                window::DESKTOP_HWND as HWND,
                0xCAFEusize as HWND,
            ] {
                assert_eq!(send_gesture(bad, gi_ok.as_ptr(), std::ptr::null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // Cross-thread window -> ERROR_ACCESS_DENIED (5).
            let (tx_h, rx_h) = mpsc::channel::<usize>();
            let (tx_end, rx_end) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let w = TestWindow::new(
                    "LegacySendGestureWorker",
                    crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
                );
                tx_h.send(w.hwnd as usize).unwrap();
                rx_end.recv().unwrap();
            });
            let worker_hwnd = rx_h.recv().unwrap() as HWND;
            let gi_worker = encode_gesture_info(56, 1, 4, worker_hwnd, 0, 0, 1, 1, 0, 0);
            assert_eq!(
                send_gesture(worker_hwnd, gi_worker.as_ptr(), std::ptr::null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            tx_end.send(()).unwrap();
            worker.join().unwrap();

            // Null or unreadable GESTUREINFO.
            assert_eq!(
                send_gesture(win.hwnd, std::ptr::null(), std::ptr::null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(send_gesture(win.hwnd, noacc.cast(), std::ptr::null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // Field validation: hwndTarget mismatch, dwID outside 1..=256, flags outside 0..=7,
            // and cbExtraArgs / extra_args presence mismatch -> ERROR_INVALID_PARAMETER (87).
            let gi_wrong_hwnd =
                encode_gesture_info(56, 1, 4, other_same_thread.hwnd, 0, 0, 1, 1, 0, 0);
            assert_eq!(
                send_gesture(win.hwnd, gi_wrong_hwnd.as_ptr(), std::ptr::null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);

            for bad_id in [0u32, 257, u32::MAX] {
                let gi_bad_id = encode_gesture_info(56, 1, bad_id, win.hwnd, 0, 0, 1, 1, 0, 0);
                assert_eq!(
                    send_gesture(win.hwnd, gi_bad_id.as_ptr(), std::ptr::null()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), INVALID);
            }

            for bad_flags in [0x8u32, 0x10, 0x8000_0000] {
                let gi_bad_flags =
                    encode_gesture_info(56, bad_flags, 4, win.hwnd, 0, 0, 1, 1, 0, 0);
                assert_eq!(
                    send_gesture(win.hwnd, gi_bad_flags.as_ptr(), std::ptr::null()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), INVALID);
            }

            let extra_sample = [0x11u8, 0x22, 0x33, 0x44];
            assert_eq!(
                send_gesture(win.hwnd, gi_ok.as_ptr(), extra_sample.as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);

            let gi_needs_extra = encode_gesture_info(56, 1, 4, win.hwnd, 0, 0, 1, 1, 0, 4);
            assert_eq!(
                send_gesture(win.hwnd, gi_needs_extra.as_ptr(), std::ptr::null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);

            // cbExtraArgs + 0x40 overflow -> ERROR_OUTOFMEMORY (14).
            for overflow_cb in [0xFFFF_FFC0u32, u32::MAX] {
                let gi_ovf =
                    encode_gesture_info(56, 1, 4, win.hwnd, 0, 0, 1, 1, 0, overflow_cb);
                assert_eq!(
                    send_gesture(win.hwnd, gi_ovf.as_ptr(), extra_sample.as_ptr()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_OUTOFMEMORY);
            }

            // Unreadable extra_args -> ERROR_NOACCESS (998).
            assert_eq!(
                send_gesture(win.hwnd, gi_needs_extra.as_ptr(), noacc.cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // Bounded extra_args cap (> MAX_GESTURE_EXTRA_BYTES) -> ERROR_OUTOFMEMORY (14).
            let over_extra = (MAX_GESTURE_EXTRA_BYTES + 16) as u32;
            let big = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                over_extra as usize,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!big.is_null());
            let gi_big = encode_gesture_info(56, 1, 4, win.hwnd, 0, 0, 1, 1, 0, over_extra);
            assert_eq!(send_gesture(win.hwnd, gi_big.as_ptr(), big.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_OUTOFMEMORY);
            assert_eq!(
                crate::kernel32::memory::VirtualFree(big, 0, MEM_RELEASE),
                TRUE
            );

            // Synchronous delivery with unaligned GESTUREINFO and cbExtraArgs == 0 (boundary dwID = 256).
            let gi_max_id = encode_gesture_info(
                GESTURE_SIZE as u32,
                0x7,
                GESTURE_MAX_ID,
                win.hwnd,
                -12,
                34,
                0,
                9,
                0xDEAD_BEEF_CAFE_BABE,
                0,
            );
            let mut unaligned_gi = [0x33u8; GESTURE_SIZE + 2];
            unaligned_gi[1..1 + GESTURE_SIZE].copy_from_slice(&gi_max_id);
            GESTURE_CAPTURE.with(|c| *c.borrow_mut() = GestureCapture::default());
            assert_eq!(
                send_gesture(win.hwnd, unaligned_gi.as_ptr().add(1), std::ptr::null()),
                TRUE
            );
            GESTURE_CAPTURE.with(|c| {
                let st = c.borrow();
                assert_eq!(st.calls.len(), 1);
                assert_eq!(st.calls[0].0, GESTURE_MAX_ID as usize);
                assert_eq!(st.calls[0].1, gi_max_id);
                assert!(st.calls[0].2.is_empty());
            });
            assert_eq!(packet_count_for_hwnd(win.hwnd as usize), 0);

            // Unaligned GESTUREINFO + unaligned 13-byte extra args + nested re-entrancy + DefWindowProcW cleanup.
            let extra_payload: [u8; 13] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
            let mut unaligned_extra = [0xEEu8; 15];
            unaligned_extra[1..14].copy_from_slice(&extra_payload);
            let gi_with_extra = encode_gesture_info(
                GESTURE_SIZE as u32,
                1,
                3,
                win.hwnd,
                50,
                60,
                19,
                20,
                0x0102_0304_0506_0708,
                13,
            );
            let nested_gi = encode_gesture_info(
                GESTURE_SIZE as u32,
                4,
                1,
                win.hwnd,
                1,
                2,
                3,
                4,
                0,
                0,
            );
            GESTURE_CAPTURE.with(|c| {
                *c.borrow_mut() = GestureCapture {
                    calls: Vec::new(),
                    nested_payload: Some(nested_gi),
                    pass_to_def: true,
                };
            });
            assert_eq!(
                send_gesture(
                    win.hwnd,
                    gi_with_extra.as_ptr(),
                    unaligned_extra.as_ptr().add(1)
                ),
                TRUE
            );
            GESTURE_CAPTURE.with(|c| {
                let st = c.borrow();
                assert_eq!(st.calls.len(), 2);
                assert_eq!(st.calls[0].0, 1);
                assert_eq!(st.calls[0].1, nested_gi);
                assert!(st.calls[0].2.is_empty());
                assert_eq!(st.calls[1].0, 3);
                assert_eq!(st.calls[1].1, gi_with_extra);
                assert_eq!(st.calls[1].2.as_slice(), &extra_payload);
            });
            assert_eq!(packet_count_for_hwnd(win.hwnd as usize), 0);

            // DefWindowProcW window consumes handle cleanly and preserves LastError on success.
            let gi_def = encode_gesture_info(
                GESTURE_SIZE as u32,
                1,
                4,
                other_same_thread.hwnd,
                10,
                20,
                5,
                6,
                0,
                0,
            );
            crate::teb::set_last_error(0x1357);
            assert_eq!(
                send_gesture(other_same_thread.hwnd, gi_def.as_ptr(), std::ptr::null()),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), 0x1357);
            assert_eq!(packet_count_for_hwnd(other_same_thread.hwnd as usize), 0);

            assert_eq!(
                crate::kernel32::memory::VirtualFree(noacc, 0, MEM_RELEASE),
                TRUE
            );
        }
    }
}
