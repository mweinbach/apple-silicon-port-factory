//! WM_TOUCH and WM_GESTURE own explicit, non-pointer packet handles.
//! Closing or passing a packet to DefWindowProc consumes that handle.

use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const INVALID_HANDLE: u32 = err::ERROR_INVALID_HANDLE;
const MAX_PACKETS: usize = 10_000;
const INPUT_SIZE: usize = 48;
const GESTURE_SIZE: usize = 56;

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

/// Allocates a target-thread-owned `HGESTUREINFO` packet for `hwnd`/`tid`,
/// posts `WM_GESTURE (0x0119)` with `wParam = dwID` and `lParam = handle`,
/// and frees the handle if posting fails or races window destruction.
pub(crate) fn inject_gesture_packet(
    hwnd: usize,
    tid: u32,
    raw_info: &[u8; GESTURE_SIZE],
    extra: &[u8],
) -> Result<(), u32> {
    let info = GestureInfo {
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
    };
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
    if !window::exists(hwnd) {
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
}
