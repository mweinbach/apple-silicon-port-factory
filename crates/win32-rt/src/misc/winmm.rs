//! winmm.dll: PCM playback, multimedia timers, RIFF/mmio streams, driver notifications and joystick APIs.
//!
//! Driver callbacks, waveform audio, multimedia errors, task helpers and RIFF I/O adapted from
//! Wine 12.0-rc2, dlls/winmm/{driver.c,winmm.c,waveform.c,mci.c,playsound.c,
//! mmio.c,winmm.rc,tests/mmio.c} and dlls/kernel32/sync.c (LGPL-2.1-or-later).
//! Copyright 1993-1994 Martin Ayotte, 1998 Marcus Meissner, 1998-2002 Eric Pouech,
//! 1998 Andrew Taylor, 1998 Ove Kåven, 1998 Alexandre Julliard,
//! 2005 Dmitry Timoshkov, 2011 Andrew Eikum for CodeWeavers. See LICENSE-LGPL-2.1.

use crate::types::*;
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

mod playsound;

mod low_level;
pub use low_level::*;
// @exports auxGetNumDevs auxGetDevCapsA auxGetDevCapsW auxGetVolume auxSetVolume auxOutMessage midiInGetNumDevs
// @exports midiInGetDevCapsA midiInGetDevCapsW midiInOpen midiInClose midiInGetID midiInPrepareHeader
// @exports midiInUnprepareHeader midiInAddBuffer midiInStart midiInStop midiInReset midiInMessage
// @exports midiOutGetNumDevs midiOutGetDevCapsA midiOutGetDevCapsW midiOutOpen midiOutClose midiOutGetID
// @exports midiOutGetVolume midiOutSetVolume midiOutPrepareHeader midiOutUnprepareHeader midiOutShortMsg
// @exports midiOutLongMsg midiOutReset midiOutCachePatches midiOutCacheDrumPatches midiOutMessage midiConnect
// @exports midiDisconnect midiStreamOpen midiStreamClose midiStreamOut midiStreamPause midiStreamRestart
// @exports midiStreamStop midiStreamPosition midiStreamProperty

mod drivers;
pub use drivers::*;
// @exports CloseDriver GetDriverFlags GetDriverModuleHandle OpenDriver OpenDriverA SendDriverMessage
// @exports DrvClose DrvGetModuleHandle DrvOpen DrvOpenA DrvSendMessage

mod mci;
pub use mci::*;
// @exports mciDriverYield mciExecute mciGetCreatorTask mciGetDeviceIDA mciGetDeviceIDW
// @exports mciGetDeviceIDFromElementIDA mciGetDeviceIDFromElementIDW
// @exports mciGetDriverData mciGetYieldProc mciSendCommandA mciSendCommandW
// @exports mciSendStringA mciSendStringW mciSetDriverData mciSetYieldProc
// @exports mciLoadCommandResource mciFreeCommandResource

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "PlaySound",
    ptr: crate::Ptr(PlaySoundA as *const ()),
}];
// Desktop x64 WINMM (19041 and 26100) names the two slots Wine leaves
// anonymous. The OneCore time-only forwarder has a different ordinal base.
pub static ORDINALS: &[(u16, &str)] = &[(2, "PlaySoundA"), (3, "mciExecute"), (4, "CloseDriver")];

pub unsafe extern "win64" fn PlaySoundA(sound: LPCSTR, module: HMODULE, flags: u32) -> BOOL {
    playsound::play(sound, module, flags, false)
}

pub unsafe extern "win64" fn PlaySoundW(sound: LPCWSTR, module: HMODULE, flags: u32) -> BOOL {
    playsound::play(sound.cast(), module, flags, true)
}

pub unsafe extern "win64" fn sndPlaySoundA(sound: LPCSTR, flags: u32) -> BOOL {
    PlaySoundA(sound, std::ptr::null_mut(), flags & playsound::LEGACY_FLAGS)
}

pub unsafe extern "win64" fn sndPlaySoundW(sound: LPCWSTR, flags: u32) -> BOOL {
    PlaySoundW(sound, std::ptr::null_mut(), flags & playsound::LEGACY_FLAGS)
}

const TIMERR_NOERROR: u32 = 0;
const TIMERR_NOCANDO: u32 = 97;
const TIME_PERIOD_MIN_MS: u32 = 1;
const TIME_PERIOD_MAX_MS: u32 = 1_000_000;

/// Active minimum requested multimedia timer period in ms (`0` = none active).
/// Read lock-free by `kernel32::time::sleep_ms` to engage precise `mach_wait_until` waits.
static ACTIVE_MIN_PERIOD_MS: AtomicU32 = AtomicU32::new(0);
static PERIOD_COUNTS: Mutex<BTreeMap<u32, u32>> = Mutex::new(BTreeMap::new());

/// Smallest currently active period requested via `timeBeginPeriod`, if any.
#[inline]
pub fn requested_timer_period_ms() -> Option<u32> {
    let p = ACTIVE_MIN_PERIOD_MS.load(Ordering::Acquire);
    (p > 0).then_some(p)
}

/// Returns `true` when any guest component holds an active `timeBeginPeriod(<= 15 ms)`
/// request (finer than Windows' 15.6 ms default system timer tick).
#[inline]
pub fn high_res_timer_active() -> bool {
    let p = ACTIVE_MIN_PERIOD_MS.load(Ordering::Acquire);
    p > 0 && p <= 15
}

#[inline(never)]
pub unsafe extern "win64" fn timeGetTime() -> u32 {
    (crate::kernel32::time::interrupt_time_100ns() / 10_000) as u32
}

/// The packed MMTIME is 12 bytes. Only wType and u.ms are defined for TIME_MS.
pub unsafe extern "win64" fn timeGetSystemTime(time: *mut u32, size: u32) -> u32 {
    if size >= 12 {
        if time.is_null() {
            return TIMERR_NOCANDO;
        }
        time.write_unaligned(1); // TIME_MS
        time.add(1).write_unaligned(timeGetTime());
    }
    TIMERR_NOERROR
}

pub unsafe extern "win64" fn mmsystemGetVersion() -> u32 {
    0x030a // Legacy multimedia subsystem version 3.10.
}

pub unsafe extern "win64" fn mmGetCurrentTask() -> u32 {
    crate::kernel32::threads::GetCurrentThreadId()
}

pub unsafe extern "win64" fn mmTaskCreate(callback: usize, event: *mut HANDLE, client: usize) -> u32 {
    if callback == 0 {
        return 1; // TASKERR_NOTASKSUPPORT
    }
    // Keep a reference to the event object, so closing an early handle cannot
    // cause the worker to signal a recycled handle after the callback returns.
    let completion = (!event.is_null()).then(|| std::sync::Arc::new(crate::handles::Event::new(false, false, None)));
    let signal = completion.clone();
    let body = Box::new(move || {
        crate::kernel32::threads::SetThreadPriority(crate::kernel32::threads::GetCurrentThread(), 15);
        crate::call_guest8(callback, client as u64, 0, 0, 0, 0, 0, 0, 0);
        if let Some(signal) = signal {
            signal.set();
        }
        0
    });
    if crate::thread::spawn_with_start_address(body, 0, false, false, callback).is_err() {
        return 2; // TASKERR_OUTOFMEMORY
    }
    if let Some(completion) = completion {
        event.write_unaligned(crate::handles::insert(completion));
    }
    0
}

pub unsafe extern "win64" fn mmTaskBlock(_tid: u32) {
    use crate::user32::message::{DispatchMessageA, GetMessageA, PostQuitMessage};
    let mut m = crate::user32::MSG::default();
    loop {
        let result = GetMessageA(&mut m, NULL, 0, 0);
        if result <= 0 {
            if result == 0 {
                PostQuitMessage(m.wparam as i32);
            }
            return;
        }
        if m.hwnd != 0 {
            DispatchMessageA(&m);
        }
        if m.message == 0x400 {
            return;
        }
    }
}

pub unsafe extern "win64" fn mmTaskYield() {
    std::thread::yield_now();
}

pub unsafe extern "win64" fn mmTaskSignal(tid: u32) -> BOOL {
    crate::user32::message::PostThreadMessageW(tid, 0x400, 0, 0) // WM_USER
}

pub unsafe extern "win64" fn mciDriverNotify(hwnd: HWND, device_id: u32, status: u32) -> BOOL {
    crate::user32::message::PostMessageW(hwnd, 0x3b9, status as usize, device_id as isize)
}

pub unsafe extern "win64" fn DefDriverProc(_id: usize, _driver: HANDLE, msg: u32, _p1: isize, _p2: isize) -> isize {
    match msg {
        1 | 2 | 5 | 6 => 1, // DRV_LOAD, ENABLE, DISABLE, FREE
        9 | 10 => 1,        // DRV_INSTALL, REMOVE -> DRV_SUCCESS
        _ => 0,
    }
}

pub unsafe extern "win64" fn DrvDefDriverProc(id: usize, driver: HANDLE, msg: u32, p1: isize, p2: isize) -> isize {
    DefDriverProc(id, driver, msg, p1, p2)
}

/// DCB_* uses the low three bits, unlike the CALLBACK_* flags for waveOutOpen.
pub unsafe extern "win64" fn DriverCallback(
    callback: usize,
    flags: u32,
    device: HANDLE,
    msg: u32,
    user: usize,
    p1: usize,
    p2: usize,
) -> BOOL {
    if callback == 0 {
        return FALSE;
    }
    match flags & 7 {
        1 => crate::user32::message::PostMessageA(callback as HWND, msg, device as usize, p1 as isize),
        2 => crate::user32::message::PostThreadMessageA(callback as u32, msg, device as usize, p1 as isize),
        3 => {
            crate::call_guest8(callback, device as u64, msg as u64, user as u64, p1 as u64, p2 as u64, 0, 0, 0);
            TRUE
        }
        5 => crate::kernel32::threads::SetEvent(callback as HANDLE),
        _ => FALSE,
    }
}

/// Request a minimum timer resolution of `p` milliseconds (`1..=1_000_000`).
/// Tracked with reference counts so `kernel32::time::sleep_ms` engages precise
/// `mach_wait_until` deadlines whenever high-resolution timing (`<= 15 ms`) is active.
pub unsafe extern "win64" fn timeBeginPeriod(p: u32) -> u32 {
    if !(TIME_PERIOD_MIN_MS..=TIME_PERIOD_MAX_MS).contains(&p) {
        return TIMERR_NOCANDO;
    }
    let mut counts = crate::thread::defer_lock(&PERIOD_COUNTS);
    let entry = counts.entry(p).or_insert(0);
    *entry = entry.saturating_add(1);
    let min_p = counts.keys().next().copied().unwrap_or(0);
    ACTIVE_MIN_PERIOD_MS.store(min_p, Ordering::Release);
    log::debug!("timeBeginPeriod({p}) -> active min period = {min_p} ms");
    TIMERR_NOERROR
}

/// Release a previously requested timer resolution of `p` milliseconds.
pub unsafe extern "win64" fn timeEndPeriod(p: u32) -> u32 {
    if !(TIME_PERIOD_MIN_MS..=TIME_PERIOD_MAX_MS).contains(&p) {
        return TIMERR_NOCANDO;
    }
    let mut counts = crate::thread::defer_lock(&PERIOD_COUNTS);
    let Some(entry) = counts.get_mut(&p) else {
        return TIMERR_NOCANDO;
    };
    if *entry <= 1 {
        counts.remove(&p);
    } else {
        *entry -= 1;
    }
    let min_p = counts.keys().next().copied().unwrap_or(0);
    ACTIVE_MIN_PERIOD_MS.store(min_p, Ordering::Release);
    log::debug!("timeEndPeriod({p}) -> active min period = {min_p} ms");
    TIMERR_NOERROR
}

#[repr(C)]
pub struct TIMECAPS {
    period_min: u32,
    period_max: u32,
}

pub unsafe extern "win64" fn timeGetDevCaps(tc: *mut TIMECAPS, size: u32) -> u32 {
    if tc.is_null() || (size as usize) < std::mem::size_of::<TIMECAPS>() {
        return TIMERR_NOCANDO;
    }
    std::ptr::write_unaligned(tc, TIMECAPS { period_min: 1, period_max: 1_000_000 });
    TIMERR_NOERROR
}

struct WinmmTimer {
    cb: usize,
    user: usize,
    flags: u32,
    period: Duration,
}

struct WinmmHeapEntry {
    due: Instant,
    id: u32,
}

impl PartialEq for WinmmHeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.due == other.due && self.id == other.id
    }
}
impl Eq for WinmmHeapEntry {}
impl PartialOrd for WinmmHeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for WinmmHeapEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.due.cmp(&self.due) // min-heap by due time
    }
}

struct WinmmScheduler {
    mu: Mutex<WinmmSchedState>,
    cv: Condvar,
}

struct WinmmSchedState {
    active: HashMap<u32, WinmmTimer>,
    heap: BinaryHeap<WinmmHeapEntry>,
    in_flight: Option<(u32, std::thread::ThreadId)>,
    started: bool,
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

fn scheduler() -> &'static WinmmScheduler {
    static S: OnceLock<WinmmScheduler> = OnceLock::new();
    S.get_or_init(|| WinmmScheduler {
        mu: Mutex::new(WinmmSchedState {
            active: HashMap::new(),
            heap: BinaryHeap::new(),
            in_flight: None,
            started: false,
        }),
        cv: Condvar::new(),
    })
}

fn ensure_timer_thread() -> Result<(), std::io::Error> {
    let s = scheduler();
    let mut st = s.mu.lock().unwrap();
    if st.started {
        return Ok(());
    }
    let body = Box::new(move || {
        let s = scheduler();
        loop {
            let fired = {
                let mut st = s.mu.lock().unwrap();
                loop {
                    let now = Instant::now();
                    match st.heap.peek() {
                        None => st = s.cv.wait(st).unwrap(),
                        Some(e) if e.due > now => {
                            let d = e.due - now;
                            st = s.cv.wait_timeout(st, d).unwrap().0;
                        }
                        Some(_) => {
                            let e = st.heap.pop().unwrap();
                            let Some(t) = st.active.get(&e.id) else {
                                continue;
                            };
                            let (cb, user, flags, period) = (t.cb, t.user, t.flags, t.period);
                            let periodic = flags & 1 != 0;
                            if periodic {
                                let next_due = (e.due + period).max(now);
                                st.heap.push(WinmmHeapEntry { due: next_due, id: e.id });
                            } else {
                                st.active.remove(&e.id);
                            }
                            st.in_flight = Some((e.id, std::thread::current().id()));
                            break (e.id, cb, user, flags);
                        }
                    }
                }
            };
            let (id, cb, user, flags) = fired;
            unsafe {
                if flags & 0x10 != 0 {
                    crate::kernel32::threads::SetEvent(cb as HANDLE);
                } else if flags & 0x20 != 0 {
                    crate::kernel32::threads::SetEvent(cb as HANDLE);
                    crate::kernel32::threads::ResetEvent(cb as HANDLE);
                } else {
                    crate::call_guest8(cb, id as u64, 0, user as u64, 0, 0, 0, 0, 0);
                }
            }
            {
                let mut st = s.mu.lock().unwrap();
                st.in_flight = None;
                s.cv.notify_all();
            }
        }
    });
    crate::thread::spawn(body, 256 * 1024, false, false)?;
    st.started = true;
    Ok(())
}

/// `timeSetEvent(delay, resolution, callback_or_event, user, flags)`.
/// Dispatches via a shared Windows timer thread. Flags: TIME_PERIODIC 1,
/// TIME_CALLBACK_EVENT_SET 0x10, TIME_CALLBACK_EVENT_PULSE 0x20.
pub unsafe extern "win64" fn timeSetEvent(delay: u32, _res: u32, cb: usize, user: usize, flags: u32) -> u32 {
    if delay == 0 || cb == 0 {
        return 0;
    }
    if let Err(e) = ensure_timer_thread() {
        log::error!("timeSetEvent: timer thread spawn failed: {e}");
        return 0;
    }
    let mut id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    }
    let period = Duration::from_millis(delay as u64);
    let due = Instant::now() + period;
    let s = scheduler();
    let mut st = s.mu.lock().unwrap();
    st.active.insert(id, WinmmTimer { cb, user, flags, period });
    st.heap.push(WinmmHeapEntry { due, id });
    s.cv.notify_all();
    id
}

pub unsafe extern "win64" fn timeKillEvent(id: u32) -> u32 {
    let s = scheduler();
    let mut st = s.mu.lock().unwrap();
    match st.active.remove(&id) {
        Some(t) => {
            st.heap.retain(|e| e.id != id);
            // TIME_KILL_SYNCHRONOUS (0x100): wait if this timer's callback is currently running
            // on the timer thread (avoiding self-deadlock if called from inside the callback).
            let me = std::thread::current().id();
            if t.flags & 0x100 != 0 {
                while matches!(st.in_flight, Some((fid, tid)) if fid == id && tid != me) {
                    st = s.cv.wait(st).unwrap();
                }
            }
            TIMERR_NOERROR
        }
        None => 96, // MMSYSERR_INVALPARAM -> invalid id
    }
}

const MMSYSERR_NODRIVER: u32 = 6;
const MMSYSERR_INVALHANDLE: u32 = 5;

const MMSYSERR_BADERRNUM: u32 = 9;

// English STRINGTABLE from Wine's dlls/winmm/winmm.rc. Keep resource gaps:
// a numeric code inside a device's range need not have an error string.
fn multimedia_error(code: u32) -> Option<&'static str> {
    Some(match code {
        0 => "The specified command was carried out.",
        1 => "Undefined external error.",
        2 => "A device ID has been used that is out of range for your system.",
        3 => "The driver was not enabled.",
        4 => "The specified device is already in use. Wait until it is free, and then try again.",
        5 => "The specified device handle is invalid.",
        6 => "There is no driver installed on your system!",
        7 => "Not enough memory available for this task. Quit one or more applications to increase available memory, and then try again.",
        8 => "This function is not supported. Use the Capabilities function to determine which functions and messages the driver supports.",
        9 => "An error number was specified that is not defined in the system.",
        10 => "An invalid flag was passed to a system function.",
        11 => "An invalid parameter was passed to a system function.",
        32 => "The specified format is not supported or cannot be translated. Use the Capabilities function to determine the supported formats.",
        33 => "Cannot perform this operation while media data is still playing. Reset the device, or wait until the data is finished playing.",
        34 => "The wave header was not prepared. Use the Prepare function to prepare the header, and then try again.",
        35 => "Cannot open the device without using the WAVE_ALLOWSYNC flag. Use the flag, and then try again.",
        64 => "The MIDI header was not prepared. Use the Prepare function to prepare the header, and then try again.",
        65 => "Cannot perform this operation while media data is still playing. Reset the device, or wait until the data is finished playing.",
        66 => "A MIDI map was not found. There may be a problem with the driver, or the MIDIMAP.CFG file may be corrupt or missing.",
        67 => "The port is transmitting data to the device. Wait until the data has been transmitted, and then try again.",
        68 => "The current MIDI Mapper setup refers to a MIDI device that is not installed on the system.",
        69 => "The current MIDI setup is damaged. Copy the original MIDIMAP.CFG file to the Windows SYSTEM directory, and then try again.",
        257 => "Invalid MCI device ID. Use the ID returned when opening the MCI device.",
        259 => "The driver cannot recognize the specified command parameter.",
        261 => "The driver cannot recognize the specified command.",
        262 => "There is a problem with your media device. Make sure it is working correctly or contact the device manufacturer.",
        263 => "The specified device is not open or is not recognized by MCI.",
        264 => "Not enough memory available for this task. Quit one or more applications to increase available memory, and then try again.",
        265 => "The device name is already being used as an alias by this application. Use a unique alias.",
        266 => "There is an undetectable problem in loading the specified device driver.",
        267 => "No command was specified.",
        268 => "The output string was too large to fit in the return buffer. Increase the size of the buffer.",
        269 => "The specified command requires a character-string parameter. Please provide one.",
        270 => "The specified integer is invalid for this command.",
        271 => "The device driver returned an invalid return type. Check with the device manufacturer about obtaining a new driver.",
        272 => "There is a problem with the device driver. Check with the device manufacturer about obtaining a new driver.",
        273 => "The specified command requires a parameter. Please supply one.",
        274 => "The MCI device you are using does not support the specified command.",
        275 => "Cannot find the specified file. Make sure the path and filename are correct.",
        276 => "The device driver is not ready.",
        277 => "A problem occurred in initializing MCI. Try restarting Windows.",
        278 => "There is a problem with the device driver. The driver has closed. Cannot access error.",
        279 => "Cannot use 'all' as the device name with the specified command.",
        280 => "Errors occurred in more than one device. Specify each command and device separately to determine which devices caused the error.",
        281 => "Cannot determine the device type from the given filename extension.",
        282 => "The specified parameter is out of range for the specified command.",
        284 => "The specified parameters cannot be used together.",
        286 => "Cannot save the specified file. Make sure you have enough disk space or are still connected to the network.",
        287 => "Cannot find the specified device. Make sure it is installed and that the device name is spelled correctly.",
        288 => "The specified device is now being closed. Wait a few seconds, and then try again.",
        289 => "The specified alias is already being used in this application. Use a unique alias.",
        290 => "The specified parameter is invalid for this command.",
        291 => "The device driver is already in use. To share it, use the 'shareable' parameter with each 'open' command.",
        292 => "The specified command requires an alias, file, driver, or device name. Please supply one.",
        293 => "The specified value for the time format is invalid. Refer to the MCI documentation for valid formats.",
        294 => "A closing double-quotation mark is missing from the parameter value. Please supply one.",
        295 => "A parameter or value was specified twice. Only specify it once.",
        296 => "The specified file cannot be played on the specified MCI device. The file may be corrupt, or not in the correct format.",
        297 => "A null parameter block was passed to MCI.",
        298 => "Cannot save an unnamed file. Supply a filename.",
        299 => "You must specify an alias when using the 'new' parameter.",
        300 => "Cannot use the 'notify' flag with auto-opened devices.",
        301 => "Cannot use a filename with the specified device.",
        302 => "Cannot carry out the commands in the order specified. Correct the command sequence, and then try again.",
        303 => "Cannot carry out the specified command on an auto-opened device. Wait until the device is closed, and then try again.",
        304 => "The filename is invalid. Make sure the filename is not longer than 8 characters, followed by a period and an extension.",
        305 => "Cannot specify extra characters after a string enclosed in quotation marks.",
        306 => "The specified device is not installed on the system. Use the Drivers option in Control Panel to install the device.",
        307 => "Cannot access the specified file or MCI device. Try changing directories or restarting your computer.",
        308 => "Cannot access the specified file or MCI device because the application cannot change directories.",
        309 => "Cannot access specified file or MCI device because the application cannot change drives.",
        310 => "Specify a device or driver name that is less than 79 characters.",
        311 => "Specify a device or driver name that is less than 69 characters.",
        312 => "The specified command requires an integer parameter. Please provide one.",
        320 => "All wave devices that can play files in the current format are in use. Wait until a wave device is free, and then try again.",
        321 => "Cannot set the current wave device for play back because it is in use. Wait until the device is free, and then try again.",
        322 => "All wave devices that can record files in the current format are in use. Wait until a wave device is free, and then try again.",
        323 => "Cannot set the current wave device for recording because it is in use. Wait until the device is free, and then try again.",
        324 => "Any compatible waveform playback device may be used.",
        325 => "Any compatible waveform recording device may be used.",
        326 => "No wave device that can play files in the current format is installed. Use the Drivers option to install the wave device.",
        327 => "The device you are trying to play to cannot recognize the current file format.",
        328 => "No wave device that can record files in the current format is installed. Use the Drivers option to install the wave device.",
        329 => "The device you are trying to record from cannot recognize the current file format.",
        336 => "The time formats of the \"song pointer\" and SMPTE are mutually exclusive. You can't use them together.",
        337 => "The specified MIDI port is already in use. Wait until it is free, and then try again.",
        338 => "The specified MIDI device is not installed on the system. Use the Drivers option from the Control Panel to install a MIDI device.",
        339 => "The current MIDI Mapper setup refers to a MIDI device that is not installed on the system.",
        340 => "An error occurred with the specified port.",
        341 => "All multimedia timers are being used by other applications. Quit one of these applications, and then try again.",
        342 => "The system doesn't have a current MIDI port specified.",
        343 => "The system has no installed MIDI devices. Use the Drivers option from the Control Panel to install a MIDI driver.",
        346 => "There is no display window.",
        347 => "Could not create or use window.",
        348 => "Cannot read the specified file. Make sure the file is still present, or check your disk or network connection.",
        349 => "Cannot write to the specified file. Make sure you have enough disk space or are still connected to the network.",
        _ => return None,
    })
}

// All messages in this resource are ASCII. The A and W functions truncate
// at the same character boundary and the W destination may be unaligned.
unsafe fn copy_error<T: From<u8>>(dst: *mut T, cap: u32, text: &str) -> bool {
    if dst.is_null() || cap == 0 {
        return false;
    }
    let n = text.len().min(cap as usize - 1);
    for (i, byte) in text.bytes().take(n).enumerate() {
        dst.add(i).write_unaligned(T::from(byte));
    }
    dst.add(n).write_unaligned(T::from(0));
    n > 0
}

unsafe fn device_error<T: From<u8>>(code: u32, dst: *mut T, cap: u32, midi: bool) -> u32 {
    if dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if cap == 0 {
        return 0;
    }
    let device_range = if midi { 64..=71 } else { 32..=35 };
    if code <= 21 || device_range.contains(&code) {
        if let Some(text) = multimedia_error(code) {
            // LoadStringW terminates a one-WCHAR buffer but reports zero
            // characters. The ANSI adapter only converts successful results.
            if cap == 1 && std::mem::size_of::<T>() == 1 {
                return MMSYSERR_BADERRNUM;
            }
            if copy_error(dst, cap, text) {
                return 0;
            }
        }
    }
    MMSYSERR_BADERRNUM
}

pub unsafe extern "win64" fn waveOutGetErrorTextA(code: u32, dst: *mut u8, cap: u32) -> u32 {
    device_error(code, dst, cap, false)
}

pub unsafe extern "win64" fn waveOutGetErrorTextW(code: u32, dst: *mut u16, cap: u32) -> u32 {
    device_error(code, dst, cap, false)
}

pub unsafe extern "win64" fn waveInGetErrorTextA(code: u32, dst: *mut u8, cap: u32) -> u32 {
    waveOutGetErrorTextA(code, dst, cap)
}

pub unsafe extern "win64" fn waveInGetErrorTextW(code: u32, dst: *mut u16, cap: u32) -> u32 {
    waveOutGetErrorTextW(code, dst, cap)
}

pub unsafe extern "win64" fn midiOutGetErrorTextA(code: u32, dst: *mut u8, cap: u32) -> u32 {
    device_error(code, dst, cap, true)
}

pub unsafe extern "win64" fn midiOutGetErrorTextW(code: u32, dst: *mut u16, cap: u32) -> u32 {
    device_error(code, dst, cap, true)
}

pub unsafe extern "win64" fn midiInGetErrorTextA(code: u32, dst: *mut u8, cap: u32) -> u32 {
    midiOutGetErrorTextA(code, dst, cap)
}

pub unsafe extern "win64" fn midiInGetErrorTextW(code: u32, dst: *mut u16, cap: u32) -> u32 {
    midiOutGetErrorTextW(code, dst, cap)
}

pub unsafe extern "win64" fn mciGetErrorStringA(code: u32, dst: *mut u8, cap: u32) -> BOOL {
    (code >= 256 && multimedia_error(code).is_some_and(|text| copy_error(dst, cap, text))) as BOOL
}

pub unsafe extern "win64" fn mciGetErrorStringW(code: u32, dst: *mut u16, cap: u32) -> BOOL {
    (code >= 256 && multimedia_error(code).is_some_and(|text| copy_error(dst, cap, text))) as BOOL
}

// ---------------------------------------------------------------------------
// Waveform audio. Win64 layouts and queue semantics follow Wine 12.0-rc2,
// dlls/winmm/waveform.c, tests/{capture,wave,mixer}.c and include/{mmsystem,mmddk}.h.
// Additional reference copyrights: 1998 Luiz Otavio L. Zorzella, 1999 Eric
// Pouech, 2002 Francois Gouget, 2004 Robert Reif and the Wine project.
// SPDX-License-Identifier: LGPL-2.1-or-later
// ---------------------------------------------------------------------------

use crate::audio::{
    audioclient::{self, CaptureObj, ClientObj},
    backend::{self, OutputStream, StreamShared},
    com::{IID_IAudioCaptureClient, AUDCLNT_S_BUFFER_EMPTY},
    format::{self, SampleType, WaveFormat},
    mmdevapi::Endpoint,
    ring::Ring,
};
use std::collections::VecDeque;

const MMSYSERR_ERROR: u32 = 1;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_NOMEM: u32 = 7;
const MMSYSERR_INVALFLAG: u32 = 10;
const WAVERR_BADFORMAT: u32 = 32;
const WAVERR_STILLPLAYING: u32 = 33;
const WAVERR_UNPREPARED: u32 = 34;
const WHDR_DONE: u32 = 1;
const WHDR_PREPARED: u32 = 2;
const WHDR_BEGINLOOP: u32 = 4;
const WHDR_ENDLOOP: u32 = 8;
const WHDR_INQUEUE: u32 = 16;
const WAVE_MAPPER: u32 = u32::MAX;
const WAVE_FORMAT_QUERY: u32 = 1;
const CALLBACK_TYPEMASK: u32 = 0x0007_0000;
const WOM_OPEN: u32 = 0x3bb;
const WOM_CLOSE: u32 = 0x3bc;
const WOM_DONE: u32 = 0x3bd;
const WIM_OPEN: u32 = 0x3be;
const WIM_CLOSE: u32 = 0x3bf;
const WIM_DATA: u32 = 0x3c0;

#[repr(C, packed)]
struct WaveHeader {
    data: usize,
    bytes: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: usize,
    reserved: usize,
}

const WAVE_HEADER_SIZE: usize = std::mem::size_of::<WaveHeader>();
const _: () = assert!(WAVE_HEADER_SIZE == 48);
const _: () = assert!(std::mem::offset_of!(WaveHeader, flags) == 24);
const _: () = assert!(std::mem::offset_of!(WaveHeader, next) == 32);

fn mm_writable<T>(ptr: *mut T, len: usize) -> bool {
    !ptr.is_null() && crate::kernel32::memory::inaccessible(ptr as usize, len, true).is_none()
}

fn enumerate_wave_endpoints(input: bool) -> Result<Vec<Arc<Endpoint>>, u32> {
    let devices = if input {
        backend::input_devices()
    } else if backend::use_null_in_headless_mode() && backend::backend() != backend::Backend::Null {
        vec![backend::null_device()]
    } else {
        backend::output_devices_preserving_session().map_err(|error| {
            log::warn!("winmm.dll!waveOut cannot enumerate the active audio session: {error}");
            MMSYSERR_NODRIVER
        })?
    };
    Ok(devices
        .into_iter()
        .map(|dev| {
            if input {
                Endpoint::new_capture(dev)
            } else {
                Endpoint::new(dev)
            }
        })
        .filter(|ep| crate::audio::devnotify::endpoint_present(&ep.id))
        .map(Arc::new)
        .collect())
}

fn wave_endpoints(input: bool) -> Vec<Arc<Endpoint>> {
    enumerate_wave_endpoints(input).unwrap_or_default()
}

fn wave_mapper(id: usize) -> bool {
    id == usize::MAX || id == WAVE_MAPPER as usize || id == u16::MAX as usize
}

unsafe fn wave_format(src: *const u8) -> Result<WaveFormat, u32> {
    // Legacy PCMWAVEFORMAT ends at offset 16, even when passed as WAVEFORMATEX.
    let mut raw = [0u8; 40];
    if !crate::crash::safe_read(src as u64, &mut raw[..16]) {
        return Err(MMSYSERR_INVALPARAM);
    }
    let tag = u16::from_le_bytes([raw[0], raw[1]]);
    if tag == format::WAVE_FORMAT_PCM {
        let channels = u16::from_le_bytes([raw[2], raw[3]]);
        let rate = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        if rate == 0 {
            return Err(MMSYSERR_INVALPARAM);
        }
        // WinMM repairs stale align/rate fields on integer PCM and rounds
        // partial bytes up before asking the audio backend about the format.
        let bits = u16::from_le_bytes([raw[14], raw[15]]);
        let bits = bits.checked_add(7).ok_or(WAVERR_BADFORMAT)? & !7;
        let align = channels.checked_mul(bits / 8).ok_or(WAVERR_BADFORMAT)?;
        let avg = rate.checked_mul(align as u32).ok_or(WAVERR_BADFORMAT)?;
        raw[8..12].copy_from_slice(&avg.to_le_bytes());
        raw[12..14].copy_from_slice(&align.to_le_bytes());
        raw[14..16].copy_from_slice(&bits.to_le_bytes());
    } else if tag == format::WAVE_FORMAT_EXTENSIBLE {
        if !crate::crash::safe_read(src as u64, &mut raw[..18]) {
            return Err(MMSYSERR_INVALPARAM);
        }
        if u16::from_le_bytes([raw[16], raw[17]]) < 22 {
            return Err(WAVERR_BADFORMAT);
        }
        if !crate::crash::safe_read(src as u64, &mut raw) {
            return Err(MMSYSERR_INVALPARAM);
        }
    }
    WaveFormat::from_ptr(raw.as_ptr().cast()).map_err(|error| {
        log::warn!("winmm.dll!waveInOpen/waveOutOpen unsupported format {tag:#x} ({error:?})");
        WAVERR_BADFORMAT
    })
}

// Capture uses the runtime's own IAudioCaptureClient. Its normal endpoint policy
// supplies paced AUDCLNT_BUFFERFLAGS_SILENT packets, without microphone access.
// The only COM objects here are created locally and never published to the guest.
// All calls and releases are serialized by WaveState.
struct WaveCapture {
    client: *mut ClientObj,
    reader: *mut CaptureObj,
}

unsafe impl Send for WaveCapture {}

impl Drop for WaveCapture {
    fn drop(&mut self) {
        unsafe {
            if !self.reader.is_null() {
                CaptureObj::release(self.reader);
            }
            ClientObj::release(self.client);
        }
    }
}

impl WaveCapture {
    unsafe fn open(endpoint: Arc<Endpoint>, fmt: WaveFormat) -> Result<Self, u32> {
        use crate::audio::com::GUID;
        use std::ffi::c_void;
        let mut input = Self {
            client: audioclient::new_client(endpoint),
            reader: std::ptr::null_mut(),
        };
        let ext = fmt.to_extensible();
        let hr = audioclient::initialize(
            ClientObj::inner(input.client),
            audioclient::AUDCLNT_SHAREMODE_SHARED,
            audioclient::AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            0,
            0,
            std::ptr::addr_of!(ext.Format),
            None,
        );
        if hr < 0 {
            return Err(MMSYSERR_NODRIVER);
        }
        // IAudioClient::GetService (slot 14).
        let get: unsafe extern "win64" fn(*mut ClientObj, *const GUID, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(input.client_slot(14));
        let mut service = std::ptr::null_mut();
        if get(input.client, &IID_IAudioCaptureClient, &mut service) < 0 || service.is_null() {
            return Err(MMSYSERR_NODRIVER);
        }
        input.reader = service.cast();
        Ok(input)
    }

    unsafe fn client_slot(&self, slot: usize) -> usize {
        let v = (*self.client).vtbl as *const _ as *const usize;
        v.add(slot).read()
    }

    // IAudioClient::{Start,Stop,Reset} (slots 10-12).
    unsafe fn control(&mut self, slot: usize) -> bool {
        let call: unsafe extern "win64" fn(*mut ClientObj) -> HRESULT = std::mem::transmute(self.client_slot(slot));
        call(self.client) >= 0
    }

    unsafe fn read(&mut self, queue: &mut WaveQueue) -> Result<(), u32> {
        let v = (*self.reader).vtbl as *const _ as *const usize;
        let get: unsafe extern "win64" fn(
            *mut CaptureObj,
            *mut *mut u8,
            *mut u32,
            *mut u32,
            *mut u64,
            *mut u64,
        ) -> HRESULT = std::mem::transmute(v.add(3).read());
        let release: unsafe extern "win64" fn(*mut CaptureObj, u32) -> HRESULT = std::mem::transmute(v.add(4).read());
        loop {
            let (mut pcm, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            let hr = get(
                self.reader,
                &mut pcm,
                &mut frames,
                &mut flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if hr == AUDCLNT_S_BUFFER_EMPTY {
                return Ok(());
            }
            if hr < 0 {
                return Err(MMSYSERR_NODRIVER);
            }
            let silent = flags & audioclient::AUDCLNT_BUFFERFLAGS_SILENT != 0;
            let valid = frames != 0 && (silent || !pcm.is_null());
            if valid {
                queue.capture(pcm, frames as usize, silent);
            }
            if release(self.reader, frames) < 0 || !valid {
                return Err(MMSYSERR_ERROR);
            }
        }
    }
}

// The guest must keep each submitted buffer alive until WHDR_DONE. Snapshot
// its prepared size and address instead of following guest lpNext pointers.
#[derive(Clone, Copy)]
struct WaveBuffer {
    header: usize,
    data: usize,
    frames: usize,
    flags: u32,
    loops: u32,
    begin: Option<u64>,
    finish: Option<u64>,
}

struct WaveQueue {
    fmt: WaveFormat,
    mixer: Arc<WaveMixer>,
    buffers: VecDeque<WaveBuffer>,
    notifications: VecDeque<(u32, usize)>,
    position: u64,
    captured: usize,
}

impl WaveQueue {
    unsafe fn complete(&mut self, input: bool) {
        let buf = self.buffers.pop_front().unwrap();
        let header = buf.header as *mut WaveHeader;
        let flags = std::ptr::addr_of_mut!((*header).flags);
        std::ptr::addr_of_mut!((*header).next).write_unaligned(0);
        flags.write_unaligned((flags.read_unaligned() & !WHDR_INQUEUE) | WHDR_DONE);
        self.notifications
            .push_back((if input { WIM_DATA } else { WOM_DONE }, buf.header));
        self.captured = 0;
    }

    unsafe fn capture(&mut self, pcm: *const u8, frames: usize, silent: bool) {
        let align = self.fmt.block_align as usize;
        let gain = self.mixer.gain();
        let mut used = 0;
        while let Some(buf) = self.buffers.front() {
            let n = (frames - used).min(buf.frames - self.captured);
            let dst = (buf.data as *mut u8).add(self.captured * align);
            if silent || gain == 0.0 {
                // Unsigned 8-bit PCM is centered at 128.
                let zero = if self.fmt.sample == SampleType::U8 { 128 } else { 0 };
                std::ptr::write_bytes(dst, zero, n * align);
            } else {
                std::ptr::copy_nonoverlapping(pcm.add(used * align), dst, n * align);
                wave_scale_capture(std::slice::from_raw_parts_mut(dst, n * align), self.fmt.sample, gain);
            }
            self.captured += n;
            self.position += n as u64;
            used += n;
            let header = buf.header as *mut WaveHeader;
            std::ptr::addr_of_mut!((*header).recorded).write_unaligned((self.captured * align) as u32);
            if self.captured == buf.frames {
                self.complete(true);
            }
            if used == frames {
                break;
            }
        }
    }
}

struct WaveLoop {
    start: usize,
    remaining: u32,
    first_frame: u64,
}

// Playback rate and pitch are independent unsigned 16.16 ratios. Rate advances
// the source clock. Pitch advances two overlapping read heads. Align each
// incoming grain to the previous one by normalized stereo correlation (WSOLA)
// and crossfade over one hop. Unity never resamples or searches for overlap.
const WAVE_UNITY: u32 = 1 << 16;

struct WaveTempo {
    rate: u32,
    pitch: u32,
    hop: u32,
    phase: u32,
    heads: [i64; 2],
    cursor: u64,
    base: u64,
    source: VecDeque<[f32; 2]>,
    output: Vec<f32>,
    // Each queued backend frame records its source position. Rate changes,
    // stall silence and decoded lookahead must not advance GetPosition early.
    clock: VecDeque<u64>,
    played: u64,
}

impl WaveTempo {
    fn new(sample_rate: u32) -> Self {
        Self {
            rate: WAVE_UNITY,
            pitch: WAVE_UNITY,
            hop: (sample_rate / 80).clamp(32, 2048),
            phase: 0,
            heads: [0; 2],
            cursor: 0,
            base: 0,
            source: VecDeque::new(),
            output: Vec::new(),
            clock: VecDeque::new(),
            played: 0,
        }
    }

    fn reset(&mut self, position: u64) {
        self.phase = 0;
        self.heads = [0; 2];
        self.cursor = position << 16;
        self.base = position;
        self.source.clear();
        self.clock.clear();
        self.played = position;
    }

    fn set(&mut self, pitch: bool, value: u32) -> u32 {
        if value == 0 {
            return MMSYSERR_INVALPARAM;
        }
        // Keep the overlap and read-ahead bounded for this software driver.
        if !(WAVE_UNITY / 2..=WAVE_UNITY * 2).contains(&value) {
            let api = if pitch {
                "waveOutSetPitch"
            } else {
                "waveOutSetPlaybackRate"
            };
            log::warn!("winmm.dll!{api} unsupported 16.16 ratio {value:#x}, expected 0x8000..=0x20000");
            return MMSYSERR_NOTSUPPORTED;
        }
        let control = if pitch { &mut self.pitch } else { &mut self.rate };
        if *control != value {
            *control = value;
            self.phase = 0;
            self.heads = [0; 2];
        }
        0
    }

    fn position(&self, padding: usize) -> u64 {
        let done = self.clock.len().saturating_sub(padding);
        if done == 0 {
            self.played
        } else {
            self.clock[done - 1]
        }
    }

    fn needed(&self, frames: usize) -> usize {
        if frames == 0 {
            return 0;
        }
        let future = if self.rate != self.pitch {
            3 * self.hop as u64
        } else {
            1
        };
        let end = (self.cursor + frames as u64 * self.rate as u64).div_ceil(WAVE_UNITY as u64);
        (end + future).saturating_sub(self.base + self.source.len() as u64) as usize
    }

    fn feed(&mut self, pcm: &[f32]) {
        self.source
            .extend(pcm.chunks_exact(2).map(|frame| [frame[0], frame[1]]));
    }

    fn sample(&self, shift: i64) -> Option<[f32; 2]> {
        let pos = self.cursor.checked_add_signed(shift)?;
        let i = (pos >> 16).checked_sub(self.base)? as usize;
        let a = *self.source.get(i)?;
        let frac = pos as u16;
        if frac == 0 {
            return Some(a);
        }
        let b = self.source.get(i + 1).copied().unwrap_or(a);
        Some(Self::blend(a, b, frac as f32 / WAVE_UNITY as f32))
    }

    #[inline]
    fn blend(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }

    fn match_head(&self, previous: i64, ideal: i64) -> i64 {
        let radius = (self.hop / 3) as i64;
        let mut best = ideal;
        let mut high = -2.0f64;
        let step = (radius / 64).max(1);
        let mut delta = -radius;
        while delta <= radius {
            let candidate = ideal + (delta << 16);
            let (mut dot, mut power_a, mut power_b, mut pairs) = (0.0f64, 0.0f64, 0.0f64, 0);
            for n in 0..24 {
                let t = n * self.hop as i64 * self.pitch as i64 / 24;
                let (Some(a), Some(b)) = (self.sample(previous + t), self.sample(candidate + t)) else {
                    continue;
                };
                for ch in 0..2 {
                    let (a, b) = (a[ch] as f64, b[ch] as f64);
                    dot += a * b;
                    power_a += a * a;
                    power_b += b * b;
                }
                pairs += 1;
            }
            if pairs >= 8 && power_a * power_b > 1e-20 {
                // Prefer the nominal time when equivalent alignments exist.
                let distance = delta as f64 / radius as f64;
                let score = dot / (power_a * power_b).sqrt() - 0.005 * distance * distance;
                if score > high {
                    high = score;
                    best = candidate;
                }
            }
            delta += step;
        }
        best
    }

    fn next(&mut self) -> [f32; 2] {
        let direct = self.source[((self.cursor >> 16) - self.base) as usize];
        if self.pitch == self.rate {
            return if self.cursor as u16 == 0 {
                direct
            } else {
                self.sample(0).unwrap_or(direct)
            };
        }
        let difference = self.pitch as i64 - self.rate as i64;
        if self.phase == 0 {
            self.heads[1] = self.match_head(self.heads[0], -(self.hop as i64) * difference);
        }
        let shift = self.phase as i64 * difference;
        let frame = match (self.sample(self.heads[0] + shift), self.sample(self.heads[1] + shift)) {
            (Some(a), Some(b)) => {
                let x = self.phase as f32 / self.hop as f32;
                Self::blend(a, b, x * x * (3.0 - 2.0 * x))
            }
            (Some(frame), None) | (None, Some(frame)) => frame,
            _ => direct,
        };
        self.phase += 1;
        if self.phase == self.hop {
            self.heads[0] = self.heads[1] + self.hop as i64 * difference;
            self.phase = 0;
        }
        frame
    }

    fn render(&mut self, ring: &Ring, frames: usize, volume: u32, gain: f32) {
        let padding = ring.len();
        self.played = self.position(padding);
        self.clock.drain(..self.clock.len().saturating_sub(padding));
        let left = (volume & 0xffff) as f32 * gain / 65535.0;
        let right = (volume >> 16) as f32 * gain / 65535.0;
        let end = (self.base + self.source.len() as u64) << 16;
        self.output.clear();
        for _ in 0..frames.min(ring.free()) {
            if self.cursor >= end {
                break;
            }
            let [l, r] = self.next();
            self.output.extend_from_slice(&[l * left, r * right]);
            self.cursor = (self.cursor + self.rate as u64).min(end);
            self.clock.push_back(self.cursor >> 16);
        }
        ring.push(&self.output);
        // Bound the history retained for overlap matching, even for a loop
        // spanning days or a long streaming recording.
        let keep_from = (self.cursor >> 16).saturating_sub(2 * self.hop as u64);
        let discard = keep_from.saturating_sub(self.base);
        self.source.drain(..discard as usize);
        self.base += discard;
    }

    // Discard decoded look-ahead beyond a loop break. When queued audio
    // already crosses the boundary, retain the exact unplayed PCM prefix,
    // including any rate/pitch/gain changes that contributed to those samples.
    fn limit(&mut self, ring: &Ring, frame: u64) {
        if self.cursor < frame << 16 {
            self.source.truncate((frame - self.base) as usize);
            return;
        }
        let padding = ring.len();
        self.played = self.position(padding);
        self.clock.drain(..self.clock.len().saturating_sub(padding));
        if let Some(i) = self.clock.iter().position(|&n| n >= frame) {
            self.clock[i] = frame;
            if i + 1 < self.clock.len() {
                // Consumer stopped by break_loop.
                self.output.resize((i + 1) * 2, 0.0);
                let kept = ring.pop_into(&mut self.output);
                ring.clear();
                ring.push(&self.output[..kept * 2]);
                self.clock.truncate(kept);
            }
        }
        self.cursor = frame << 16;
        self.idle();
    }

    fn idle(&mut self) {
        self.phase = 0;
        self.heads = [0; 2];
        self.source.clear();
        self.base = self.cursor >> 16;
    }
}

struct WaveRender {
    tempo: WaveTempo,
    stream: OutputStream,
    shared: Arc<StreamShared>,
    matrix: Vec<f32>,
    target: usize,
    pcm: Vec<f32>,
    stereo: Vec<f32>,
    volume: u32,
    sent: u64,
    index: usize,
    offset: usize,
    looping: Option<WaveLoop>,
}

impl WaveRender {
    // The ring is in client frames. CoreAudio grants frames at the endpoint
    // rate. Match WASAPI's two slices, converter slack and one 10 ms refill.
    fn target_frames(rate: u32, endpoint_rate: u32, frames: u32) -> usize {
        let slice = (frames as u64 * rate as u64).div_ceil(endpoint_rate as u64);
        (2 * (slice + 16) + rate.div_ceil(100) as u64) as usize
    }

    fn open(ep: &Endpoint, fmt: WaveFormat) -> Result<Self, u32> {
        // The null clock consumes io_request directly at the client rate.
        // A fixed 512-frame request would stall a 1 kHz stream for 512 ms.
        let null = ep.info.id == 0 || backend::backend() == backend::Backend::Null;
        let (rate, largest) = if null {
            (fmt.rate, fmt.rate.div_ceil(100))
        } else {
            if ep.info.rate < 1000 {
                return Err(MMSYSERR_NODRIVER);
            }
            (ep.info.rate, backend::MAX_SLICE)
        };
        let capacity = Self::target_frames(fmt.rate, rate, largest).max(8192);
        let shared = StreamShared::new(Ring::new(capacity, 2));
        let stream =
            OutputStream::open_preserving_device_period(&ep.info, fmt.rate, 2, shared.clone()).map_err(|error| {
                log::warn!("winmm.dll!waveOutOpen could not open the output stream: {error}");
                MMSYSERR_NODRIVER
            })?;
        let rate = if stream.kind == backend::Backend::Null {
            fmt.rate
        } else {
            rate
        };
        let target = Self::target_frames(fmt.rate, rate, stream.io_frames).min(capacity);
        Ok(Self {
            tempo: WaveTempo::new(fmt.rate),
            stream,
            shared,
            target,
            matrix: format::channel_matrix(fmt.channels, fmt.mask, 2, 3),
            pcm: Vec::new(),
            stereo: Vec::new(),
            volume: u32::MAX,
            sent: 0,
            index: 0,
            offset: 0,
            looping: None,
        })
    }

    fn reset(&mut self, position: u64) {
        self.shared.ring.clear(); // caller stopped the stream
        self.sent = position;
        self.tempo.reset(position);
        self.index = 0;
        self.offset = 0;
        self.looping = None;
    }

    fn position(&self) -> u64 {
        self.tempo.position(self.shared.ring.len())
    }

    // Stop replay at the end of the pass the device is actually consuming.
    // Decode can be several short passes ahead of the audible cursor.
    fn break_loop(&mut self, q: &mut WaveQueue, running: bool) -> Result<(), u32> {
        let position = self.position();
        let active = q.buffers.iter().position(|buf| {
            buf.begin.is_some_and(|start| start <= position) && buf.finish.is_none_or(|end| position < end)
        });
        let Some(start) = active else {
            // A paused stream may have queued its first loop before the worker
            // has filled the ring. Leave later unrelated loops untouched.
            if let Some(first) = q.buffers.front_mut() {
                if first.begin.is_none() && first.flags & WHDR_BEGINLOOP != 0 {
                    first.loops = 1;
                    if !q.buffers.iter().any(|buf| buf.flags & WHDR_ENDLOOP != 0) {
                        q.buffers.back_mut().unwrap().flags |= WHDR_ENDLOOP;
                    }
                }
            }
            return Ok(());
        };
        let end = (start..q.buffers.len())
            .find(|&i| q.buffers[i].flags & WHDR_ENDLOOP != 0)
            .unwrap_or(q.buffers.len() - 1);
        // An unfinished loop cannot retain already-submitted blocks forever.
        // Mark only our snapshot so the guest can reuse its header unchanged.
        q.buffers[end].flags |= WHDR_ENDLOOP;
        if self.index > end && self.looping.as_ref().is_some_and(|r| r.start == start) {
            // The decoder exhausted an unterminated loop before the break.
            // It cannot revisit the new end marker. Retire this pass as the
            // remaining samples drain, even if the ring is already empty.
            self.looping = None;
            for buf in q.buffers.range_mut(start..=end) {
                buf.finish = Some(self.sent);
            }
            return Ok(());
        }
        let begin = q.buffers[start].begin.unwrap();
        let span: u64 = q.buffers.range(start..=end).map(|buf| buf.frames as u64).sum();
        let finish = |played: u64| {
            if span == 0 {
                return begin;
            }
            begin + ((played - begin) / span + 1) * span
        };
        let limit = finish(position);
        if q.buffers[start].finish == Some(limit) {
            return Ok(());
        }
        if limit > self.sent {
            if let Some(repeat) = &mut self.looping {
                repeat.remaining = 1;
            }
            return Ok(());
        }
        // A live consumer must stop before we replace its queued audio.
        let stop = running && self.tempo.cursor >> 16 >= limit;
        if stop {
            self.stream.stop();
        }
        q.position = self.position();
        let limit = finish(q.position);
        if q.buffers[start].finish.is_none_or(|n| limit < n) && limit <= self.sent {
            self.tempo.limit(&self.shared.ring, limit);
            self.sent = limit;
            self.index = end + 1;
            self.offset = 0;
            self.looping = None;
            for buf in q.buffers.range_mut(start..=end) {
                buf.finish = Some(limit);
            }
            // Subsequent blocks, including later independent loops, will be
            // decoded again from their still-owned guest buffers.
            for buf in q.buffers.range_mut(self.index..) {
                buf.begin = None;
                buf.finish = None;
            }
        } else if self.looping.as_ref().is_some_and(|r| r.start == start) {
            self.looping.as_mut().unwrap().remaining = 1;
        }
        if stop {
            self.stream.start().map_err(|_| MMSYSERR_NODRIVER)?;
        }
        Ok(())
    }

    unsafe fn fill(&mut self, q: &mut WaveQueue) -> Result<(), u32> {
        if self.shared.invalid.load(Ordering::Acquire) {
            return Err(MMSYSERR_NODRIVER);
        }
        let align = q.fmt.block_align as usize;
        let output_frames = self.target.saturating_sub(self.shared.ring.len());
        let mut free = self.tempo.needed(output_frames);
        let gain = q.mixer.gain() as f32;
        while let Some(buf) = q.buffers.get(self.index).copied() {
            if self.offset == 0 && self.looping.is_none() && buf.flags & WHDR_BEGINLOOP != 0 {
                q.buffers[self.index].begin = Some(self.sent);
                self.looping = Some(WaveLoop {
                    start: self.index,
                    remaining: buf.loops,
                    first_frame: self.sent,
                });
            }
            let n = free.min(buf.frames - self.offset);
            if n != 0 {
                let src = std::slice::from_raw_parts((buf.data + self.offset * align) as *const u8, n * align);
                format::decode_pcm_buffer_f32(q.fmt.sample, src, &mut self.pcm);
                format::apply_matrix(&self.matrix, q.fmt.channels as usize, 2, &self.pcm, &mut self.stereo);
                self.tempo.feed(&self.stereo);
                self.sent += n as u64;
                self.offset += n;
                free -= n;
            }
            if self.offset != buf.frames {
                break;
            }
            self.offset = 0;
            // A multi-header loop retains all its buffers until the final pass.
            // Never iterate a cycle containing no complete PCM frames.
            if let Some(repeat) = &mut self.looping {
                if buf.flags & WHDR_ENDLOOP != 0 {
                    if repeat.remaining > 1 && repeat.first_frame != self.sent {
                        repeat.remaining -= 1;
                        repeat.first_frame = self.sent;
                        self.index = repeat.start;
                        continue;
                    }
                    for i in repeat.start..=self.index {
                        q.buffers[i].finish = Some(self.sent);
                    }
                    self.looping = None;
                }
            } else {
                q.buffers[self.index].finish = Some(self.sent);
            }
            self.index += 1;
        }
        let volume = q.mixer.render_volume(self.volume);
        self.tempo.render(&self.shared.ring, output_frames, volume, gain);
        Ok(())
    }

    unsafe fn pump(&mut self, q: &mut WaveQueue) -> Result<(), u32> {
        self.fill(q)?;
        // Only consumed samples count. Ring padding and host underrun silence
        // are not playback position and must not cause premature WOM_DONE.
        q.position = self.position();
        while q
            .buffers
            .front()
            .and_then(|b| b.finish)
            .is_some_and(|n| n <= q.position)
        {
            q.complete(false);
            self.index -= 1;
            if let Some(repeat) = &mut self.looping {
                repeat.start -= 1;
            }
        }
        if q.buffers.is_empty() {
            self.tempo.idle();
        }
        Ok(())
    }
}

enum WaveIo {
    In(WaveCapture),
    Out(Box<WaveRender>),
    Closed,
}

struct WaveState {
    io: WaveIo,
    queue: WaveQueue,
    prepared: HashMap<usize, (usize, u32)>,
    running: bool,
    paused: bool,
    failed: bool,
    dispatcher: Option<std::thread::ThreadId>,
}

impl WaveState {
    unsafe fn start(&mut self) -> u32 {
        if self.failed {
            return MMSYSERR_NODRIVER;
        }
        if !self.running {
            self.running = match &mut self.io {
                WaveIo::In(port) => port.control(10),
                WaveIo::Out(port) => {
                    // An output device may pull its first slice synchronously
                    // in start(). Prefill without completing any guest headers.
                    port.fill(&mut self.queue).is_ok() && port.stream.start().is_ok()
                }
                WaveIo::Closed => return MMSYSERR_INVALHANDLE,
            };
            if !self.running {
                return MMSYSERR_NODRIVER;
            }
        }
        0
    }

    unsafe fn stop(&mut self) -> u32 {
        if self.running {
            self.running = false;
            match &mut self.io {
                WaveIo::In(port) => {
                    if !port.control(11) {
                        self.failed = true;
                    }
                }
                WaveIo::Out(port) => port.stream.stop(),
                WaveIo::Closed => return MMSYSERR_INVALHANDLE,
            }
        }
        if self.failed {
            MMSYSERR_NODRIVER
        } else {
            0
        }
    }

    unsafe fn tick(&mut self) {
        let result = match &mut self.io {
            WaveIo::Out(port) => port.pump(&mut self.queue),
            WaveIo::In(port) => port.read(&mut self.queue),
            WaveIo::Closed => return,
        };
        if result.is_err() {
            // Return ownership even on device loss. Later writes/start/position
            // fail until the client reopens, while unprepare and close still work.
            self.lose_device();
        } else if self.queue.buffers.is_empty() && matches!(self.io, WaveIo::Out(_)) {
            self.stop();
        }
    }

    unsafe fn lose_device(&mut self) {
        self.failed = true;
        self.stop();
        self.return_buffers();
    }

    unsafe fn return_buffers(&mut self) {
        let input = matches!(self.io, WaveIo::In(_));
        while !self.queue.buffers.is_empty() {
            self.queue.complete(input);
        }
    }

    unsafe fn reset(&mut self) -> u32 {
        let status = self.stop();
        self.paused = false;
        match &mut self.io {
            WaveIo::Out(port) => port.reset(0),
            WaveIo::In(port) => {
                if !port.control(12) {
                    self.failed = true;
                }
            }
            WaveIo::Closed => return MMSYSERR_INVALHANDLE,
        }
        self.queue.position = 0;
        self.return_buffers();
        if self.failed {
            MMSYSERR_NODRIVER
        } else {
            status
        }
    }
}

// Pin a CALLBACK_EVENT object, so recycling its guest handle can never wake
// an unrelated waiter. Window and thread callbacks are posted asynchronously.
#[derive(Clone)]
struct MmCallback {
    kind: u32,
    callback: usize,
    instance: usize,
    event: Option<Arc<crate::handles::Event>>,
}

impl MmCallback {
    unsafe fn new(kind: u32, callback: usize, instance: usize, mixer: bool) -> Result<Self, u32> {
        match kind {
            0 | 2 | 5 => {}
            1 => {
                if callback != 0 && crate::user32::window::IsWindow(callback as HWND) == FALSE {
                    return Err(MMSYSERR_INVALPARAM);
                }
            }
            3 if !mixer => {}
            _ => return Err(MMSYSERR_INVALFLAG),
        }
        let event = if kind == 5 && callback != 0 {
            Some(crate::handles::get_as::<crate::handles::Event>(callback as HANDLE).ok_or(MMSYSERR_INVALPARAM)?)
        } else {
            None
        };
        Ok(Self {
            kind,
            callback,
            instance,
            event,
        })
    }

    unsafe fn notify(&self, device: usize, msg: u32, param: usize) {
        if let Some(event) = &self.event {
            event.set();
        } else if self.kind != 0 && self.callback != 0 {
            DriverCallback(self.callback, self.kind, device as HANDLE, msg, self.instance, param, 0);
        }
    }
}

struct WavePort {
    handle: usize,
    device_id: u32,
    endpoint: Arc<Endpoint>,
    callback: MmCallback,
    state: Mutex<WaveState>,
    changed: Condvar,
}

// mixerOpen accepts a UINT that may contain an HWAVE, HMIDI or HMIXER
// handle. Share a 32-bit, non-recycling namespace across the classes,
// excluding numeric device IDs and mapper sentinels.
fn next_mm_handle() -> Option<usize> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x4d58_0000);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(4))
        .ok()
        .map(|h| h as usize)
}

static WAVE_PORTS: Mutex<BTreeMap<usize, Arc<WavePort>>> = Mutex::new(BTreeMap::new());

fn wave_port(handle: usize, input: bool) -> Option<Arc<WavePort>> {
    WAVE_PORTS
        .lock()
        .unwrap()
        .get(&handle)
        .filter(|p| p.endpoint.is_capture() == input)
        .cloned()
}

impl WavePort {
    // One dispatcher per port, including during reset/close. Guest callbacks
    // can re-enter: take no lock across DriverCallback, and let an outer drain
    // deliver any notifications queued by a nested call on the same thread.
    fn dispatch(&self) {
        let id = std::thread::current().id();
        let mut state = self.state.lock().unwrap();
        while let Some(owner) = state.dispatcher {
            if owner == id {
                return;
            }
            state = self.changed.wait(state).unwrap();
        }
        state.dispatcher = Some(id);
        while let Some((msg, header)) = state.queue.notifications.pop_front() {
            drop(state);
            unsafe { self.callback.notify(self.handle, msg, header) };
            state = self.state.lock().unwrap();
        }
        state.dispatcher = None;
        self.changed.notify_all();
    }

    fn run(&self) {
        let mut state = self.state.lock().unwrap();
        loop {
            if matches!(state.io, WaveIo::Closed) {
                return;
            }
            if !state.running {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            unsafe { state.tick() };
            if !state.queue.notifications.is_empty() {
                drop(state);
                self.dispatch();
                state = self.state.lock().unwrap();
            } else if state.running {
                state = self.changed.wait_timeout(state, Duration::from_millis(3)).unwrap().0;
            }
        }
    }
}

fn wave_action(handle: usize, input: bool, action: impl FnOnce(&mut WaveState) -> u32) -> u32 {
    let Some(port) = wave_port(handle, input) else {
        return MMSYSERR_INVALHANDLE;
    };
    let mut state = port.state.lock().unwrap();
    if matches!(state.io, WaveIo::Closed) {
        return MMSYSERR_INVALHANDLE;
    }
    let was_running = state.running;
    let status = action(&mut state);
    if state.running != was_running {
        port.changed.notify_all();
    }
    status
}

unsafe fn wave_open(
    out: *mut usize,
    id: u32,
    src: *const u8,
    callback: usize,
    instance: usize,
    flags: u32,
    input: bool,
) -> u32 {
    let query = flags & WAVE_FORMAT_QUERY != 0;
    if (!query && !mm_writable(out, 8)) || src.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let kind = (flags & CALLBACK_TYPEMASK) >> 16;
    if flags & !(CALLBACK_TYPEMASK | 0x1f) != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let callback = match MmCallback::new(kind, callback, instance, false) {
        Ok(cb) => cb,
        Err(err) => return err,
    };
    if !query && !input {
        out.write_unaligned(0);
    }
    let mapper = wave_mapper(id as usize);
    let index = if mapper { 0 } else { id as usize };
    let endpoints = match enumerate_wave_endpoints(input) {
        Ok(list) => list,
        Err(error) => return error,
    };
    let Some(endpoint) = endpoints.into_iter().nth(index) else {
        return MMSYSERR_BADDEVICEID;
    };
    let fmt = match wave_format(src) {
        Ok(fmt) => fmt,
        Err(err) => return err,
    };
    if query {
        return 0; // No handle, stream, worker, or callback on a format query.
    }
    let io = if input {
        match WaveCapture::open(endpoint.clone(), fmt) {
            Ok(port) => WaveIo::In(port),
            Err(err) => return err,
        }
    } else {
        match WaveRender::open(&endpoint, fmt) {
            Ok(port) => WaveIo::Out(Box::new(port)),
            Err(err) => return err,
        }
    };
    let mixer = WaveMixer::for_endpoint(&endpoint);
    let Some(handle) = next_mm_handle() else {
        return MMSYSERR_NOMEM;
    };
    let port = Arc::new(WavePort {
        handle,
        device_id: if mapper { WAVE_MAPPER } else { id },
        endpoint,
        callback,
        state: Mutex::new(WaveState {
            io,
            queue: WaveQueue {
                fmt,
                mixer,
                buffers: VecDeque::new(),
                notifications: VecDeque::from([(if input { WIM_OPEN } else { WOM_OPEN }, 0)]),
                position: 0,
                captured: 0,
            },
            prepared: HashMap::new(),
            running: false,
            paused: false,
            failed: false,
            dispatcher: None,
        }),
        changed: Condvar::new(),
    });
    let worker = port.clone();
    // Function callbacks require the normal TEB/TLS and guest exception barrier.
    if crate::thread::spawn(
        Box::new(move || {
            worker.run();
            0
        }),
        0,
        false,
        false,
    )
    .is_err()
    {
        return MMSYSERR_NOMEM;
    }
    WAVE_PORTS.lock().unwrap().insert(handle, port.clone());
    out.write_unaligned(handle);
    port.dispatch();
    0
}

unsafe fn wave_close(handle: usize, input: bool) -> u32 {
    let Some(port) = wave_port(handle, input) else {
        return MMSYSERR_INVALHANDLE;
    };
    let old = {
        let mut state = port.state.lock().unwrap();
        if matches!(state.io, WaveIo::Closed) {
            return MMSYSERR_INVALHANDLE;
        }
        if !state.queue.buffers.is_empty() {
            return WAVERR_STILLPLAYING;
        }
        state.stop();
        state
            .queue
            .notifications
            .push_back((if input { WIM_CLOSE } else { WOM_CLOSE }, 0));
        std::mem::replace(&mut state.io, WaveIo::Closed)
    };
    WAVE_PORTS.lock().unwrap().remove(&handle);
    port.changed.notify_all();
    drop(old);
    port.dispatch();
    0
}

unsafe fn wave_reset(handle: usize, input: bool) -> u32 {
    let Some(port) = wave_port(handle, input) else {
        return MMSYSERR_INVALHANDLE;
    };
    let status = port.state.lock().unwrap().reset();
    port.dispatch();
    status
}

unsafe fn wave_prepare(handle: usize, ptr: *mut u8, size: u32, input: bool, prepare: bool) -> u32 {
    if (size as usize) < WAVE_HEADER_SIZE || !mm_writable(ptr, WAVE_HEADER_SIZE) {
        return MMSYSERR_INVALPARAM;
    }
    wave_action(handle, input, |state| {
        let hdr = ptr.cast::<WaveHeader>();
        let flags = std::ptr::addr_of_mut!((*hdr).flags);
        let old = flags.read_unaligned();
        let addr = hdr as usize;
        if !prepare {
            if old & WHDR_INQUEUE != 0 || state.queue.buffers.iter().any(|b| b.header == addr) {
                return WAVERR_STILLPLAYING;
            }
            if state.prepared.remove(&addr).is_none() && old & WHDR_PREPARED != 0 {
                return WAVERR_UNPREPARED;
            }
            flags.write_unaligned(old & !WHDR_PREPARED);
            return 0;
        }
        if state.prepared.contains_key(&addr) {
            return 0;
        }
        if old & WHDR_PREPARED != 0 {
            return WAVERR_UNPREPARED;
        }
        let data = std::ptr::addr_of!((*hdr).data).read_unaligned();
        let bytes = std::ptr::addr_of!((*hdr).bytes).read_unaligned();
        if data == 0 || crate::kernel32::memory::inaccessible(data, bytes as usize, input).is_some() {
            return MMSYSERR_INVALPARAM;
        }
        state.prepared.insert(addr, (data, bytes));
        flags.write_unaligned((old & !(WHDR_INQUEUE | WHDR_DONE)) | WHDR_PREPARED);
        0
    })
}

unsafe fn wave_submit(handle: usize, ptr: *mut u8, size: u32, input: bool) -> u32 {
    if (size as usize) < WAVE_HEADER_SIZE || !mm_writable(ptr, WAVE_HEADER_SIZE) {
        return MMSYSERR_INVALPARAM;
    }
    wave_action(handle, input, |state| {
        if state.failed {
            return MMSYSERR_NODRIVER;
        }
        let hdr = ptr.cast::<WaveHeader>();
        let addr = hdr as usize;
        let flags = std::ptr::addr_of_mut!((*hdr).flags);
        let old = flags.read_unaligned();
        let Some(&(data, max_bytes)) = state.prepared.get(&addr) else {
            return WAVERR_UNPREPARED;
        };
        if old & WHDR_PREPARED == 0 || data != std::ptr::addr_of!((*hdr).data).read_unaligned() {
            return WAVERR_UNPREPARED;
        }
        if old & WHDR_INQUEUE != 0 || state.queue.buffers.iter().any(|b| b.header == addr) {
            return WAVERR_STILLPLAYING;
        }
        let bytes = std::ptr::addr_of!((*hdr).bytes).read_unaligned();
        if bytes > max_bytes || crate::kernel32::memory::inaccessible(data, bytes as usize, input).is_some() {
            return MMSYSERR_INVALPARAM;
        }
        let previous = state.queue.buffers.back().map(|b| b.header);
        state.queue.buffers.push_back(WaveBuffer {
            header: addr,
            data,
            frames: bytes as usize / state.queue.fmt.block_align as usize,
            flags: old,
            loops: if old & WHDR_BEGINLOOP != 0 {
                std::ptr::addr_of!((*hdr).loops).read_unaligned()
            } else {
                0
            },
            begin: None,
            finish: None,
        });
        if input {
            std::ptr::addr_of_mut!((*hdr).recorded).write_unaligned(0);
        } else if previous.is_none() && !state.paused {
            let status = state.start();
            if status != 0 {
                // Only the new buffer was staged. The guest still owns it,
                // and an earlier completed stream retains its sample clock.
                state.queue.buffers.pop_back();
                if let WaveIo::Out(port) = &mut state.io {
                    port.reset(state.queue.position);
                    state.failed = port.shared.invalid.load(Ordering::Acquire);
                }
                return status;
            }
        }
        if let Some(last) = previous {
            std::ptr::addr_of_mut!((*(last as *mut WaveHeader)).next).write_unaligned(addr);
        }
        std::ptr::addr_of_mut!((*hdr).next).write_unaligned(0);
        flags.write_unaligned((old & !WHDR_DONE) | WHDR_INQUEUE);
        0
    })
}

fn mm_put_name(dst: &mut [u8], name: &str, wide: bool) {
    dst.fill(0);
    let slots = dst.len() / if wide { 2 } else { 1 };
    let mut units: Vec<_> = name.encode_utf16().take(slots.saturating_sub(1)).collect();
    if units.last().is_some_and(|unit| (0xd800..=0xdbff).contains(unit)) {
        units.pop();
    }
    if wide {
        for (pair, unit) in dst.chunks_exact_mut(2).zip(units) {
            pair.copy_from_slice(&unit.to_le_bytes());
        }
        return;
    }
    // Drop complete characters to fit. CP_ACP can use multiple bytes per
    // character, so truncating a byte vector could split a DBCS lead/trail pair.
    while !units.is_empty() {
        let Ok((bytes, _)) = (unsafe { crate::kernel32::string::wide_to_mb(0, 0, &units, None) }) else {
            return;
        };
        if bytes.len() < slots {
            dst[..bytes.len()].copy_from_slice(&bytes);
            return;
        }
        if units.pop().is_some_and(|unit| (0xdc00..=0xdfff).contains(&unit)) {
            units.pop();
        }
    }
}

fn mm_caps_prefix(dst: &mut [u8], name: &str, wide: bool) -> usize {
    let end = if wide { 72 } else { 40 };
    dst[..2].copy_from_slice(&0xffu16.to_le_bytes());
    dst[2..4].copy_from_slice(&0xffu16.to_le_bytes());
    dst[4..8].copy_from_slice(&0x0001_0001u32.to_le_bytes());
    mm_put_name(&mut dst[8..end], name, wide);
    end
}

unsafe fn mm_copy_caps(dst: *mut u8, size: u32, src: &[u8]) -> u32 {
    let n = src.len().min(size as usize);
    if !mm_writable(dst, n) {
        return MMSYSERR_INVALPARAM;
    }
    std::ptr::copy_nonoverlapping(src.as_ptr(), dst, n);
    0
}

unsafe fn wave_caps(id: usize, dst: *mut u8, size: u32, input: bool, wide: bool) -> u32 {
    if dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mapper = wave_mapper(id);
    let name = if let Some(port) = wave_port(id, input) {
        port.endpoint.friendly_name()
    } else {
        let Some(ep) = wave_endpoints(input).into_iter().nth(if mapper { 0 } else { id }) else {
            return MMSYSERR_BADDEVICEID;
        };
        if mapper {
            "Sound Mapper".into()
        } else {
            ep.friendly_name()
        }
    };
    // WAVEOUTCAPSA/W = 52/84 bytes. WAVEINCAPSA/W omit dwSupport.
    let mut bytes = [0u8; 84];
    let tail = mm_caps_prefix(&mut bytes, &name, wide);
    let formats: u32 = if mapper { u32::MAX } else { 0x000f_ffff };
    bytes[tail..tail + 4].copy_from_slice(&formats.to_le_bytes());
    bytes[tail + 4..tail + 6].copy_from_slice(&2u16.to_le_bytes());
    bytes[tail + 8..tail + 12].copy_from_slice(&0x2fu32.to_le_bytes()); // pitch, rate, stereo volume, sample position
    mm_copy_caps(dst, size, &bytes[..tail + if input { 8 } else { 12 }])
}

unsafe fn wave_get_id(handle: usize, out: *mut u32, input: bool) -> u32 {
    if !mm_writable(out, 4) {
        return MMSYSERR_INVALPARAM;
    }
    let Some(port) = wave_port(handle, input) else {
        return MMSYSERR_INVALHANDLE;
    };
    out.write_unaligned(port.device_id);
    0
}

unsafe fn wave_position(handle: usize, dst: *mut u8, size: u32, input: bool) -> u32 {
    if size == 0 || dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if size < 12 {
        return MMSYSERR_ERROR;
    }
    if !mm_writable(dst, 8) {
        return MMSYSERR_INVALPARAM;
    }
    wave_action(handle, input, |state| {
        if state.failed {
            return MMSYSERR_NODRIVER;
        }
        let frames = match &state.io {
            WaveIo::Out(port) => port.position(),
            _ => state.queue.position,
        } as u32;
        let time = dst.cast::<u32>();
        let value = if time.read_unaligned() == 2 {
            // TIME_SAMPLES
            frames
        } else {
            time.write_unaligned(4); // TIME_BYTES is the fallback for unsupported units.
            frames.wrapping_mul(state.queue.fmt.block_align as u32)
        };
        time.add(1).write_unaligned(value);
        0
    })
}

// DRV_QUERYDEVICEINTERFACE uses the same SWD interface paths accepted by
// ActivateAudioInterfaceAsync. Its length is a ULONG byte count, unlike the
// pointer-sized DRV_QUERYFUNCTIONINSTANCEIDSIZE result. The waveform mapper
// itself has no endpoint and returns just the terminator.
unsafe fn mm_endpoint_interface(endpoint: Option<(usize, &Endpoint)>, msg: u32, p1: usize, p2: usize) -> u32 {
    use crate::audio::activate::{DEVINTERFACE_AUDIO_CAPTURE, DEVINTERFACE_AUDIO_RENDER};
    // The current activation path recognizes the capture interface class as
    // the default input. Never issue a path that resolves to another device.
    if let Some((id, ep)) = endpoint {
        if ep.is_capture() && id != 0 {
            log::warn!("winmm.dll!waveInMessage/mixerMessage cannot activate capture interface {id} for {msg:#x}");
            return MMSYSERR_NOTSUPPORTED;
        }
    }
    let interface = endpoint.map_or_else(String::new, |(_, ep)| {
        let class = if ep.is_capture() {
            DEVINTERFACE_AUDIO_CAPTURE
        } else {
            DEVINTERFACE_AUDIO_RENDER
        };
        format!(
            r"\\?\SWD#MMDEVAPI#{}#{}",
            ep.id,
            format!("{class:?}").to_ascii_lowercase()
        )
    });
    let units = crate::strings::to_wide_z(&interface);
    let size = units.len() * 2;
    if msg == 0x80d {
        if !mm_writable(p1 as *mut u32, 4) {
            return MMSYSERR_INVALPARAM;
        }
        (p1 as *mut u32).write_unaligned(size as u32);
    } else {
        if p2 < size || !mm_writable(p1 as *mut u8, size) {
            return MMSYSERR_INVALPARAM;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), p1 as *mut u8, size);
    }
    0
}

fn mm_unhandled_message(api: &str, msg: u32) -> u32 {
    log::warn!("winmm.dll!{api} unsupported driver message {msg:#x}");
    MMSYSERR_NOTSUPPORTED
}

unsafe fn mm_preferred(id: Option<u32>, p1: usize, p2: usize) -> u32 {
    if !mm_writable(p1 as *mut u32, 4) || !mm_writable(p2 as *mut u32, 4) {
        return MMSYSERR_INVALPARAM;
    }
    (p1 as *mut u32).write_unaligned(id.unwrap_or(u32::MAX));
    (p2 as *mut u32).write_unaligned(0);
    0
}

unsafe fn wave_message(id: usize, msg: u32, p1: usize, p2: usize, input: bool) -> u32 {
    let api = if input { "waveInMessage" } else { "waveOutMessage" };
    // System-intercepted queries take IDs cast to handles, never an open
    // stream. Preserve Wine's compatibility with numeric IDs for mapper calls.
    if id > u16::MAX as usize && !wave_mapper(id) {
        return if wave_port(id, input).is_some() {
            mm_unhandled_message(api, msg)
        } else {
            MMSYSERR_INVALHANDLE
        };
    }
    match msg {
        // DRVM_MAPPER_PREFERRED_GET / DRVM_MAPPER_CONSOLEVOICECOM_GET.
        // The runtime uses the first device for all default endpoint roles.
        0x2015 | 0x2017 => {
            let endpoints = wave_endpoints(input);
            if !wave_mapper(id) && id >= endpoints.len() {
                return MMSYSERR_INVALHANDLE;
            }
            mm_preferred((!endpoints.is_empty()).then_some(0), p1, p2)
        }
        0x80c | 0x80d => {
            if wave_mapper(id) {
                return mm_endpoint_interface(None, msg, p1, p2);
            }
            let Some(ep) = wave_endpoints(input).into_iter().nth(id) else {
                return MMSYSERR_INVALHANDLE;
            };
            mm_endpoint_interface(Some((id, &ep)), msg, p1, p2)
        }
        // DRV_QUERYMAPPABLE, DRV_QUERYFUNCTIONINSTANCEID[SIZE].
        0x805 | 0x811 | 0x812 => {
            let Some(ep) = wave_endpoints(input).into_iter().nth(id) else {
                return MMSYSERR_INVALHANDLE;
            };
            if msg == 0x805 {
                return 0;
            }
            let units = crate::strings::to_wide_z(&ep.id);
            let len = units.len() * 2;
            if msg == 0x812 {
                if !mm_writable(p1 as *mut usize, 8) {
                    return MMSYSERR_INVALPARAM;
                }
                (p1 as *mut usize).write_unaligned(len);
            } else {
                if p2 < len {
                    return MMSYSERR_ERROR;
                }
                if !mm_writable(p1 as *mut u8, len) {
                    return MMSYSERR_INVALPARAM;
                }
                std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), p1 as *mut u8, len);
            }
            0
        }
        _ => mm_unhandled_message(api, msg),
    }
}

pub unsafe extern "win64" fn waveOutGetNumDevs() -> u32 {
    wave_endpoints(false).len() as u32
}

pub unsafe extern "win64" fn waveOutOpen(
    out: *mut usize,
    id: u32,
    fmt: *const u8,
    callback: usize,
    instance: usize,
    flags: u32,
) -> u32 {
    wave_open(out, id, fmt, callback, instance, flags, false)
}

pub unsafe extern "win64" fn waveOutClose(handle: usize) -> u32 {
    wave_close(handle, false)
}

pub unsafe extern "win64" fn waveOutPrepareHeader(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_prepare(handle, header, size, false, true)
}

pub unsafe extern "win64" fn waveOutUnprepareHeader(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_prepare(handle, header, size, false, false)
}

pub unsafe extern "win64" fn waveOutWrite(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_submit(handle, header, size, false)
}

pub unsafe extern "win64" fn waveOutPause(handle: usize) -> u32 {
    wave_action(handle, false, |state| {
        state.paused = true;
        state.stop()
    })
}

// Restart and loop cancellation can restart the backend with guest buffers
// already owned. Return those buffers exactly once if the device was lost.
unsafe fn wave_out_control(handle: usize, action: impl FnOnce(&mut WaveState) -> u32) -> u32 {
    let status = wave_action(handle, false, |state| {
        if state.failed {
            return MMSYSERR_NODRIVER;
        }
        let status = action(state);
        if status == MMSYSERR_NODRIVER {
            state.lose_device();
        }
        status
    });
    if status == MMSYSERR_NODRIVER {
        if let Some(port) = wave_port(handle, false) {
            port.dispatch();
        }
    }
    status
}

pub unsafe extern "win64" fn waveOutRestart(handle: usize) -> u32 {
    wave_out_control(handle, |state| {
        state.paused = false;
        if state.queue.buffers.is_empty() {
            0
        } else {
            state.start()
        }
    })
}

pub unsafe extern "win64" fn waveOutReset(handle: usize) -> u32 {
    wave_reset(handle, false)
}

pub unsafe extern "win64" fn waveOutBreakLoop(handle: usize) -> u32 {
    wave_out_control(handle, |state| {
        let WaveIo::Out(port) = &mut state.io else {
            return MMSYSERR_INVALHANDLE;
        };
        port.break_loop(&mut state.queue, state.running).err().unwrap_or(0)
    })
}

unsafe fn wave_get_ratio(handle: usize, dst: *mut u32, pitch: bool) -> u32 {
    if !mm_writable(dst, 4) {
        return MMSYSERR_INVALPARAM;
    }
    wave_action(handle, false, |state| {
        let WaveIo::Out(port) = &state.io else {
            return MMSYSERR_INVALHANDLE;
        };
        dst.write_unaligned(if pitch { port.tempo.pitch } else { port.tempo.rate });
        0
    })
}

fn wave_set_ratio(handle: usize, value: u32, pitch: bool) -> u32 {
    wave_action(handle, false, |state| {
        let WaveIo::Out(port) = &mut state.io else {
            return MMSYSERR_INVALHANDLE;
        };
        port.tempo.set(pitch, value)
    })
}

pub unsafe extern "win64" fn waveOutGetPitch(handle: usize, dst: *mut u32) -> u32 {
    wave_get_ratio(handle, dst, true)
}

pub unsafe extern "win64" fn waveOutSetPitch(handle: usize, value: u32) -> u32 {
    wave_set_ratio(handle, value, true)
}

pub unsafe extern "win64" fn waveOutGetPlaybackRate(handle: usize, dst: *mut u32) -> u32 {
    wave_get_ratio(handle, dst, false)
}

pub unsafe extern "win64" fn waveOutSetPlaybackRate(handle: usize, value: u32) -> u32 {
    wave_set_ratio(handle, value, false)
}

// Numeric IDs address a shared stereo control for this endpoint. HWAVEOUT
// handles address each stream's own gain. Neither changes the host device.
fn wave_device_volume(id: usize) -> Option<Arc<WaveMixer>> {
    let index = if wave_mapper(id) { 0 } else { id };
    let endpoint = wave_endpoints(false).into_iter().nth(index)?;
    Some(WaveMixer::for_endpoint(&endpoint))
}

pub unsafe extern "win64" fn waveOutSetVolume(handle: usize, volume: u32) -> u32 {
    if handle <= u16::MAX as usize || wave_mapper(handle) {
        let Some(device) = wave_device_volume(handle) else {
            return MMSYSERR_INVALHANDLE;
        };
        device.volume.store(volume, Ordering::Release);
        return 0;
    }
    wave_action(handle, false, |state| {
        let WaveIo::Out(port) = &mut state.io else {
            return MMSYSERR_INVALHANDLE;
        };
        port.volume = volume;
        0
    })
}

pub unsafe extern "win64" fn waveOutGetVolume(handle: usize, out: *mut u32) -> u32 {
    if !mm_writable(out, 4) {
        return MMSYSERR_INVALPARAM;
    }
    if handle <= u16::MAX as usize || wave_mapper(handle) {
        let Some(device) = wave_device_volume(handle) else {
            return MMSYSERR_INVALHANDLE;
        };
        out.write_unaligned(device.volume.load(Ordering::Acquire));
        return 0;
    }
    wave_action(handle, false, |state| {
        let WaveIo::Out(port) = &state.io else {
            return MMSYSERR_INVALHANDLE;
        };
        out.write_unaligned(port.volume);
        0
    })
}

pub unsafe extern "win64" fn waveOutGetPosition(handle: usize, dst: *mut u8, size: u32) -> u32 {
    wave_position(handle, dst, size, false)
}

pub unsafe extern "win64" fn waveOutGetID(handle: usize, out: *mut u32) -> u32 {
    wave_get_id(handle, out, false)
}

pub unsafe extern "win64" fn waveOutGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    wave_caps(id, dst, size, false, true)
}

pub unsafe extern "win64" fn waveOutGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    wave_caps(id, dst, size, false, false)
}

pub unsafe extern "win64" fn waveOutMessage(id: usize, msg: u32, p1: usize, p2: usize) -> u32 {
    wave_message(id, msg, p1, p2, false)
}

pub unsafe extern "win64" fn waveInGetNumDevs() -> u32 {
    wave_endpoints(true).len() as u32
}

pub unsafe extern "win64" fn waveInGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    wave_caps(id, dst, size, true, false)
}

pub unsafe extern "win64" fn waveInGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    wave_caps(id, dst, size, true, true)
}

pub unsafe extern "win64" fn waveInOpen(
    out: *mut usize,
    id: u32,
    fmt: *const u8,
    callback: usize,
    instance: usize,
    flags: u32,
) -> u32 {
    wave_open(out, id, fmt, callback, instance, flags, true)
}

pub unsafe extern "win64" fn waveInClose(handle: usize) -> u32 {
    wave_close(handle, true)
}

pub unsafe extern "win64" fn waveInPrepareHeader(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_prepare(handle, header, size, true, true)
}

pub unsafe extern "win64" fn waveInUnprepareHeader(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_prepare(handle, header, size, true, false)
}

pub unsafe extern "win64" fn waveInAddBuffer(handle: usize, header: *mut u8, size: u32) -> u32 {
    wave_submit(handle, header, size, true)
}

pub unsafe extern "win64" fn waveInStart(handle: usize) -> u32 {
    wave_action(handle, true, |state| state.start())
}

pub unsafe extern "win64" fn waveInStop(handle: usize) -> u32 {
    let Some(port) = wave_port(handle, true) else {
        return MMSYSERR_INVALHANDLE;
    };
    let status = {
        let mut state = port.state.lock().unwrap();
        if matches!(state.io, WaveIo::Closed) {
            return MMSYSERR_INVALHANDLE;
        }
        let status = state.stop();
        state.tick(); // drain packets already available when the endpoint stopped
        if state.queue.captured != 0 {
            state.queue.complete(true);
        }
        if state.failed {
            MMSYSERR_NODRIVER
        } else {
            status
        }
    };
    port.dispatch();
    status
}

pub unsafe extern "win64" fn waveInReset(handle: usize) -> u32 {
    wave_reset(handle, true)
}

pub unsafe extern "win64" fn waveInGetPosition(handle: usize, dst: *mut u8, size: u32) -> u32 {
    wave_position(handle, dst, size, true)
}

pub unsafe extern "win64" fn waveInGetID(handle: usize, out: *mut u32) -> u32 {
    wave_get_id(handle, out, true)
}

pub unsafe extern "win64" fn waveInMessage(id: usize, msg: u32, p1: usize, p2: usize) -> u32 {
    wave_message(id, msg, p1, p2, true)
}

// ---------------------------------------------------------------------------
// Mixer topology and object routing follow Wine 12.0-rc2 dlls/winmm/waveform.c.
// Every wave endpoint has a destination and one connected source. Apply both
// controls in the WinMM stream, never to host hardware or other applications.
// ---------------------------------------------------------------------------

const MIXERR_INVALLINE: u32 = 1024;
const MIXERR_INVALCONTROL: u32 = 1025;
const MIXER_OBJECT_MASK: u32 = 0xf000_0000;
const MIXER_OBJECT_HMIXER: u32 = 0x8000_0000;
const MIXER_DESTINATION: u32 = 0xffff_0000;
const MIXER_VOLUME: u32 = 0x5003_0001;
const MIXER_MUTE: u32 = 0x2001_0002;
const MM_MIXM_CONTROL_CHANGE: u32 = 0x3d1;

// Destination volume/mute, then source volume/mute. These are session gains
// for the endpoint. They stay attached across close/reopen and are shared by
// all mixer handles and active wave streams referring to the same endpoint.
struct WaveMixer {
    controls: [AtomicU32; 4],
    volume: AtomicU32,
}

static WAVE_MIXERS: Mutex<BTreeMap<String, Arc<WaveMixer>>> = Mutex::new(BTreeMap::new());

impl WaveMixer {
    fn unity() -> Self {
        Self {
            controls: [0xffffu32.into(), 0u32.into(), 0xffffu32.into(), 0u32.into()],
            volume: u32::MAX.into(),
        }
    }

    fn for_endpoint(ep: &Endpoint) -> Arc<Self> {
        WAVE_MIXERS
            .lock()
            .unwrap()
            .entry(ep.id.clone())
            .or_insert_with(|| Arc::new(Self::unity()))
            .clone()
    }

    fn render_volume(&self, stream: u32) -> u32 {
        let device = self.volume.load(Ordering::Acquire);
        let channel = |a: u32, b: u32| (a * b + 0x7fff) / 0xffff;
        channel(stream & 0xffff, device & 0xffff) | (channel(stream >> 16, device >> 16) << 16)
    }

    fn gain(&self) -> f64 {
        if self.controls[1].load(Ordering::Relaxed) != 0 || self.controls[3].load(Ordering::Relaxed) != 0 {
            return 0.0;
        }
        let master = self.controls[0].load(Ordering::Relaxed) as f64;
        let source = self.controls[2].load(Ordering::Relaxed) as f64;
        (master * source) / (65535.0 * 65535.0)
    }
}

// Scale captured PCM in its native representation, including packed 24-bit
// samples. Unity bypasses conversion, preserving integer and float bits.
fn wave_scale_capture(bytes: &mut [u8], sample: SampleType, gain: f64) {
    if gain == 1.0 {
        return;
    }
    for slot in bytes.chunks_exact_mut(sample.bytes_per_sample()) {
        match sample {
            SampleType::U8 => slot[0] = ((slot[0] as f64 - 128.0) * gain + 128.0).round() as u8,
            SampleType::I16 => {
                let x = i16::from_le_bytes([slot[0], slot[1]]);
                slot.copy_from_slice(&((x as f64 * gain).round() as i16).to_le_bytes());
            }
            SampleType::I24 => {
                let x = i32::from_le_bytes([0, slot[0], slot[1], slot[2]]) >> 8;
                slot.copy_from_slice(&((x as f64 * gain).round() as i32).to_le_bytes()[..3]);
            }
            SampleType::I32 => {
                let x = i32::from_le_bytes((&*slot).try_into().unwrap());
                slot.copy_from_slice(&((x as f64 * gain).round() as i32).to_le_bytes());
            }
            SampleType::F32 => {
                let x = f32::from_le_bytes((&*slot).try_into().unwrap());
                slot.copy_from_slice(&(x * gain as f32).to_le_bytes());
            }
            SampleType::F64 => {
                let x = f64::from_le_bytes((&*slot).try_into().unwrap());
                slot.copy_from_slice(&(x * gain).to_le_bytes());
            }
        }
    }
}

#[derive(Clone)]
struct MixerDevice {
    id: u32,
    wave_id: u32,
    endpoint: Arc<Endpoint>,
}

struct MixerHandle {
    device: MixerDevice,
    callback: MmCallback,
}

static MIXER_HANDLES: Mutex<BTreeMap<usize, MixerHandle>> = Mutex::new(BTreeMap::new());

fn mixer_device(id: usize, flags: u32) -> Option<MixerDevice> {
    let kind = flags & MIXER_OBJECT_MASK;
    if matches!(kind, 0 | MIXER_OBJECT_HMIXER) {
        // Windows also accepts an open HMIXER when the object bits are zero.
        if let Some(mixer) = MIXER_HANDLES.lock().unwrap().get(&id) {
            return Some(mixer.device.clone());
        }
        if kind == MIXER_OBJECT_HMIXER || id > u16::MAX as usize {
            return None;
        }
    } else if !matches!(kind, 0x1000_0000 | 0x2000_0000 | 0x9000_0000 | 0xa000_0000) {
        // AUX and MIDI objects are resolved by the registered mixer driver.
        // Do not query host endpoints to reject a stale handle or bad flag.
        return None;
    }
    let outputs = wave_endpoints(false);
    let offset = outputs.len();
    let (input, index) = match kind {
        0 if id < offset => (false, id),
        0 => (true, id - offset),
        0x1000_0000 | 0x2000_0000 => (kind == 0x2000_0000, if wave_mapper(id) { 0 } else { id }),
        0x9000_0000 | 0xa000_0000 => {
            let port = wave_port(id, kind == 0xa000_0000)?;
            let input = port.endpoint.is_capture();
            let endpoints = if input { wave_endpoints(true) } else { outputs };
            let wave_id = endpoints.iter().position(|ep| ep.id == port.endpoint.id)?;
            return Some(MixerDevice {
                id: (wave_id + if input { offset } else { 0 }) as u32,
                wave_id: wave_id as u32,
                endpoint: port.endpoint.clone(),
            });
        }
        _ => return None,
    };
    let endpoints = if input { wave_endpoints(true) } else { outputs };
    let endpoint = endpoints.into_iter().nth(index)?;
    Some(MixerDevice {
        id: (index + if input { offset } else { 0 }) as u32,
        wave_id: index as u32,
        endpoint,
    })
}

unsafe fn mixer_wave_count() -> u32 {
    waveOutGetNumDevs() + waveInGetNumDevs()
}

pub unsafe extern "win64" fn mixerGetNumDevs() -> u32 {
    mixer_wave_count() + low_level::mixer_count()
}

pub unsafe extern "win64" fn mixerMessage(id: usize, msg: u32, p1: usize, p2: usize) -> u32 {
    low_level::mixer_message(id, msg, p1, p2)
}

unsafe fn mixer_caps(id: usize, dst: *mut u8, size: u32, wide: bool) -> u32 {
    if dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let Some(device) = mixer_device(id, 0) else {
        return low_level::mixer_caps(id, dst, size, wide);
    };
    let mut bytes = [0u8; 80];
    let tail = mm_caps_prefix(&mut bytes, &device.endpoint.friendly_name(), wide);
    bytes[tail + 4..tail + 8].copy_from_slice(&1u32.to_le_bytes());
    mm_copy_caps(dst, size, &bytes[..tail + 8])
}

pub unsafe extern "win64" fn mixerGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    mixer_caps(id, dst, size, false)
}

pub unsafe extern "win64" fn mixerGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    mixer_caps(id, dst, size, true)
}

pub unsafe extern "win64" fn mixerOpen(out: *mut usize, id: u32, callback: usize, instance: usize, flags: u32) -> u32 {
    if !mm_writable(out, 8) {
        return MMSYSERR_INVALPARAM;
    }
    let kind = (flags & CALLBACK_TYPEMASK) >> 16;
    if flags & !(MIXER_OBJECT_MASK | CALLBACK_TYPEMASK) != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let callback = match MmCallback::new(kind, callback, instance, true) {
        Ok(cb) => cb,
        Err(err) => return err,
    };
    let Some(device) = mixer_device(id as usize, flags) else {
        return low_level::mixer_open(out, id, callback.callback, callback.instance, flags);
    };
    let Some(handle) = next_mm_handle() else {
        return MMSYSERR_NOMEM;
    };
    MIXER_HANDLES
        .lock()
        .unwrap()
        .insert(handle, MixerHandle { device, callback });
    out.write_unaligned(handle);
    0
}

pub unsafe extern "win64" fn mixerClose(handle: usize) -> u32 {
    let removed = MIXER_HANDLES.lock().unwrap().remove(&handle);
    if removed.is_some() {
        0
    } else {
        low_level::mixer_close(handle)
    }
}

pub unsafe extern "win64" fn mixerGetID(object: usize, dst: *mut u32, flags: u32) -> u32 {
    if !mm_writable(dst, 4) {
        return MMSYSERR_INVALPARAM;
    }
    if flags & !MIXER_OBJECT_MASK != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let Some(device) = mixer_device(object, flags) else {
        return low_level::mixer_id(object, dst, flags);
    };
    dst.write_unaligned(device.id);
    0
}

fn mixer_struct(ptr: *const u8, size: usize, write: bool) -> bool {
    !ptr.is_null()
        && crate::kernel32::memory::inaccessible(ptr as usize, 4, false).is_none()
        && unsafe { ptr.cast::<u32>().read_unaligned() as usize } >= size
        && crate::kernel32::memory::inaccessible(ptr as usize, size, write).is_none()
}

// MIXER_GETLINEINFOF_TARGETTYPE identifies a target using the capability
// prefix (wMid, wPid, vDriverVersion and szPname). dwDeviceID is output.
// Ignore padding after the first terminated product name.
fn same_mixer_target(left: &[u8], right: &[u8], wide: bool) -> bool {
    let width = if wide { 2 } else { 1 };
    let nonzero = |unit: &&[u8]| unit.iter().any(|&v| v != 0);
    left[..8] == right[..8]
        && left[8..]
            .chunks_exact(width)
            .take_while(nonzero)
            .eq(right[8..].chunks_exact(width).take_while(nonzero))
}

// Win64, pack(1): dwUser occupies bytes 20..28 and the fixed fields end at
// 44. szShortName[16], szName[64] and Target.szPname[32] differ by charset.
unsafe fn mixer_line(object: usize, dst: *mut u8, flags: u32, wide: bool) -> u32 {
    let width = if wide { 2 } else { 1 };
    let target = 44 + 80 * width;
    let size = target + 16 + 32 * width; // MIXERLINEA 172, MIXERLINEW 284
    if !mixer_struct(dst, size, true) {
        return MMSYSERR_INVALPARAM;
    }
    if flags & !(MIXER_OBJECT_MASK | 0xf) != 0 || flags & 0xf > 4 {
        return MMSYSERR_INVALFLAG;
    }
    let Some(device) = mixer_device(object, flags) else {
        return low_level::mixer_line(object, dst, flags, wide);
    };
    let input = device.endpoint.is_capture();
    let (dest_component, src_component, target_type) = if input {
        (7u32, 0x1003u32, 2u32) // WAVEIN <- MICROPHONE
    } else {
        (4u32, 0x1008u32, 1u32) // SPEAKERS <- WAVEOUT
    };
    let get = |offset: usize| dst.add(offset).cast::<u32>().read_unaligned();
    let source = match flags & 0xf {
        0 if get(4) == 0 => false,
        1 if get(4) == 0 && get(8) == 0 => true,
        2 if get(12) == MIXER_DESTINATION => false,
        2 if get(12) == 0 => true,
        3 if get(28) == dest_component => false,
        3 if get(28) == src_component => true,
        4 if get(target) == target_type => {
            let mut identity = [0u8; 72];
            let n = mm_caps_prefix(&mut identity, &device.endpoint.friendly_name(), wide);
            let requested = std::slice::from_raw_parts(dst.add(target + 8), n);
            if !same_mixer_target(requested, &identity[..n], wide) {
                return MIXERR_INVALLINE;
            }
            !input
        }
        _ => return MIXERR_INVALLINE,
    };
    let mut line = [0u8; 284];
    line[..4].copy_from_slice(&get(0).to_le_bytes());
    line[8..12].copy_from_slice(&(if source { 0u32 } else { u32::MAX }).to_le_bytes());
    line[12..16].copy_from_slice(&(if source { 0 } else { MIXER_DESTINATION }).to_le_bytes());
    line[16..20].copy_from_slice(&(if source { 0x8000_0001u32 } else { 1 }).to_le_bytes());
    line[28..32].copy_from_slice(&(if source { src_component } else { dest_component }).to_le_bytes());
    line[32..36].copy_from_slice(&(if source { 1u32 } else { 2 }).to_le_bytes());
    line[36..40].copy_from_slice(&u32::from(!source).to_le_bytes());
    line[40..44].copy_from_slice(&2u32.to_le_bytes());
    let short = if source {
        if input {
            "Microphone"
        } else {
            "Wave"
        }
    } else {
        "Volume"
    };
    mm_put_name(&mut line[44..44 + 16 * width], short, wide);
    mm_put_name(
        &mut line[44 + 16 * width..target],
        if source { short } else { "Master Volume" },
        wide,
    );
    if source != input {
        line[target..target + 4].copy_from_slice(&target_type.to_le_bytes());
        line[target + 4..target + 8].copy_from_slice(&device.wave_id.to_le_bytes());
        mm_caps_prefix(&mut line[target + 8..size], &device.endpoint.friendly_name(), wide);
    }
    std::ptr::copy_nonoverlapping(line.as_ptr(), dst, size);
    0
}

pub unsafe extern "win64" fn mixerGetLineInfoA(object: usize, line: *mut u8, flags: u32) -> u32 {
    mixer_line(object, line, flags, false)
}

pub unsafe extern "win64" fn mixerGetLineInfoW(object: usize, line: *mut u8, flags: u32) -> u32 {
    mixer_line(object, line, flags, true)
}

#[repr(C, packed)]
struct MixerLineControls {
    size: u32,
    line: u32,
    selector: u32,
    count: u32,
    stride: u32,
    array: *mut u8,
}

const _: () = assert!(std::mem::size_of::<MixerLineControls>() == 28);
const _: () = assert!(std::mem::offset_of!(MixerLineControls, array) == 20);

unsafe fn mixer_controls(object: usize, ptr: *mut u8, flags: u32, wide: bool) -> u32 {
    let query = flags & 0xf;
    if flags & !(MIXER_OBJECT_MASK | 0xf) != 0 || query > 2 {
        return MMSYSERR_INVALFLAG;
    }
    if !mixer_struct(ptr, 28, false) {
        return MMSYSERR_INVALPARAM;
    }
    if mixer_device(object, flags).is_none() {
        return low_level::mixer_controls(object, ptr, flags, wide);
    }
    let ctrl = ptr.cast::<MixerLineControls>();
    let count = std::ptr::addr_of!((*ctrl).count).read_unaligned() as usize;
    let stride = std::ptr::addr_of!((*ctrl).stride).read_unaligned() as usize;
    let array = std::ptr::addr_of!((*ctrl).array).read_unaligned();
    let width = if wide { 2 } else { 1 };
    let bounds = 20 + 80 * width;
    let size = bounds + 48; // MIXERCONTROLA 148, MIXERCONTROLW 228
    if count != (if query == 0 { 2 } else { 1 }) || stride < size || !mm_writable(array, (count - 1) * stride + size) {
        return MMSYSERR_INVALPARAM;
    }
    let first = if query == 1 {
        // ONEBYID: the control ID identifies its line.
        let id = std::ptr::addr_of!((*ctrl).selector).read_unaligned();
        if id > 3 {
            return MIXERR_INVALCONTROL;
        }
        id
    } else {
        let base = match std::ptr::addr_of!((*ctrl).line).read_unaligned() {
            MIXER_DESTINATION => 0,
            0 => 2,
            _ => return MIXERR_INVALLINE,
        };
        if query == 0 {
            base
        } else {
            match std::ptr::addr_of!((*ctrl).selector).read_unaligned() {
                MIXER_VOLUME => base,
                MIXER_MUTE => base + 1,
                kind => {
                    log::warn!("winmm.dll!mixerGetLineControls unsupported endpoint control type {kind:#x}");
                    return MMSYSERR_NOTSUPPORTED;
                }
            }
        }
    };
    for i in 0..count {
        let id = first + i as u32;
        let mute = id & 1 != 0;
        let name = if mute { "Mute" } else { "Volume" };
        let mut control = [0u8; 228];
        control[..4].copy_from_slice(&(size as u32).to_le_bytes());
        control[4..8].copy_from_slice(&id.to_le_bytes());
        control[8..12].copy_from_slice(&(if mute { MIXER_MUTE } else { MIXER_VOLUME }).to_le_bytes());
        control[12..16].copy_from_slice(&1u32.to_le_bytes()); // MIXERCONTROL_CONTROLF_UNIFORM
        mm_put_name(&mut control[20..20 + 16 * width], name, wide);
        mm_put_name(&mut control[20 + 16 * width..bounds], name, wide);
        control[bounds + 4..bounds + 8].copy_from_slice(&(if mute { 1u32 } else { 0xffff }).to_le_bytes());
        if !mute {
            control[bounds + 24..bounds + 28].copy_from_slice(&65536u32.to_le_bytes());
        }
        std::ptr::copy_nonoverlapping(control.as_ptr(), array.add(i * stride), size);
    }
    0
}

pub unsafe extern "win64" fn mixerGetLineControlsA(object: usize, ptr: *mut u8, flags: u32) -> u32 {
    mixer_controls(object, ptr, flags, false)
}

pub unsafe extern "win64" fn mixerGetLineControlsW(object: usize, ptr: *mut u8, flags: u32) -> u32 {
    mixer_controls(object, ptr, flags, true)
}

#[repr(C, packed)]
struct MixerDetails {
    size: u32,
    id: u32,
    channels: u32,
    multiple_items: u32,
    owner_hi: u32, // high word of the HWND union, ignored for uniform controls
    stride: u32,
    value: *mut u32,
}

const _: () = assert!(std::mem::size_of::<MixerDetails>() == 32);
const _: () = assert!(std::mem::offset_of!(MixerDetails, value) == 24);

unsafe fn mixer_details(object: usize, ptr: *mut u8, flags: u32, set: bool, wide: bool) -> u32 {
    if flags & !(MIXER_OBJECT_MASK | 0xf) != 0 || flags & 0xf > 1 {
        return MMSYSERR_INVALFLAG;
    }
    if !mixer_struct(ptr, 32, false) {
        return MMSYSERR_INVALPARAM;
    }
    let Some(device) = mixer_device(object, flags) else {
        return low_level::mixer_details(object, ptr, flags, set, wide);
    };
    if flags & 1 != 0 {
        // Wave endpoints only expose scalar volume and mute controls.
        let api = if set {
            "mixerSetControlDetails"
        } else {
            "mixerGetControlDetails"
        };
        log::warn!("winmm.dll!{api} unsupported custom/list request {flags:#x} for a waveform endpoint");
        return MMSYSERR_NOTSUPPORTED;
    }
    let info = ptr.cast::<MixerDetails>();
    let id = std::ptr::addr_of!((*info).id).read_unaligned();
    let value = std::ptr::addr_of!((*info).value).read_unaligned();
    if value.is_null()
        || std::ptr::addr_of!((*info).channels).read_unaligned() != 1
        || std::ptr::addr_of!((*info).multiple_items).read_unaligned() != 0
        || std::ptr::addr_of!((*info).stride).read_unaligned() < 4
        || crate::kernel32::memory::inaccessible(value as usize, 4, !set).is_some()
    {
        return MMSYSERR_INVALPARAM;
    }
    let mixer = WaveMixer::for_endpoint(&device.endpoint);
    let Some(control) = mixer.controls.get(id as usize) else {
        return MIXERR_INVALCONTROL;
    };
    if !set {
        value.write_unaligned(control.load(Ordering::Acquire));
        return 0;
    }
    let mut new = value.read_unaligned();
    if id & 1 != 0 {
        new = u32::from(new != 0);
    } else if new > 65535 {
        return MMSYSERR_INVALPARAM;
    }
    if control.swap(new, Ordering::AcqRel) != new {
        let subscribers: Vec<_> = MIXER_HANDLES
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, h)| {
                h.device.endpoint.id == device.endpoint.id && h.callback.kind != 0 && h.callback.callback != 0
            })
            .map(|(&handle, h)| (handle, h.callback.clone()))
            .collect();
        for (handle, callback) in subscribers {
            callback.notify(handle, MM_MIXM_CONTROL_CHANGE, id as usize);
        }
    }
    0
}

pub unsafe extern "win64" fn mixerGetControlDetailsA(object: usize, ptr: *mut u8, flags: u32) -> u32 {
    mixer_details(object, ptr, flags, false, false)
}

pub unsafe extern "win64" fn mixerGetControlDetailsW(object: usize, ptr: *mut u8, flags: u32) -> u32 {
    mixer_details(object, ptr, flags, false, true)
}

pub unsafe extern "win64" fn mixerSetControlDetails(object: usize, ptr: *mut u8, flags: u32) -> u32 {
    mixer_details(object, ptr, flags, true, true)
}

// ---------------------------------------------------------------------------
// Multimedia I/O (`mmio*` RIFF/file/memory stream API)
// ---------------------------------------------------------------------------

use crate::kernel32::file as disk;
use std::sync::Arc;

const MMSYSERR_NOTSUPPORTED: u32 = 8;
const MMSYSERR_HANDLEBUSY: u32 = 12;
const MMIO_INSTALLPROC: u32 = 0x0001_0000;
const MMIO_REMOVEPROC: u32 = 0x0002_0000;
const MMIO_FINDPROC: u32 = 0x0004_0000;
const MMIOM_READ: u32 = 0;
const MMIOM_WRITE: u32 = 1;
const MMIOM_SEEK: u32 = 2;
const MMIOM_OPEN: u32 = 3;
const MMIOM_CLOSE: u32 = 4;
const MMIOM_WRITEFLUSH: u32 = 5;
const MMIOM_RENAME: u32 = 6;
const MMIOM_USER: u32 = 0x8000;

const MMIO_WRITE: u32 = 0x0000_0001;
const MMIO_READWRITE: u32 = 0x0000_0002;
const MMIO_DELETE: u32 = 0x0000_0200;
const MMIO_CREATE: u32 = 0x0000_1000;
const MMIO_EXIST: u32 = 0x0000_4000;

const MMIO_PARSE: u32 = 0x100;
const MMIO_ALLOCBUF: u32 = 0x10000;
const MMIO_GETTEMP: u32 = 0x20000;
const MMIO_DIRTY: u32 = 0x10000000;
const MMIO_FHOPEN: u32 = 0x10;
const MMIO_EMPTYBUF: u32 = 0x10;
const MMIO_DEFAULTBUFFER: i32 = 8192;

const MMIO_FINDCHUNK: u32 = 0x0010;
const MMIO_FINDRIFF: u32 = 0x0020;
const MMIO_FINDLIST: u32 = 0x0040;

const FOURCC_RIFF: u32 = u32::from_le_bytes(*b"RIFF");
const FOURCC_LIST: u32 = u32::from_le_bytes(*b"LIST");
const FOURCC_MEM: u32 = u32::from_le_bytes(*b"MEM ");

const MMIOERR_FILENOTFOUND: u32 = 257;
const MMIOERR_OUTOFMEMORY: u32 = 258;
const MMIOERR_CANNOTREAD: u32 = 261;
const MMIOERR_CANNOTWRITE: u32 = 262;
const MMIOERR_UNBUFFERED: u32 = 266;
const MMIOERR_CANNOTOPEN: u32 = 259;
const MMIOERR_CANNOTSEEK: u32 = 263;
const MMIOERR_CHUNKNOTFOUND: u32 = 265;

const MMIO_SEEK_SET: i32 = 0;
const MMIO_SEEK_CUR: i32 = 1;
const MMIO_SEEK_END: i32 = 2;

/// Win64 `MMCKINFO` (`mmsystem.h` under `#include <pshpack1.h>`, 20 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct MmckInfo {
    pub ckid: u32,
    pub cksize: u32,
    pub fcc_type: u32,
    pub dw_data_offset: u32,
    pub dw_flags: u32,
}
const _: () = assert!(std::mem::size_of::<MmckInfo>() == 20);
const _: () = assert!(std::mem::offset_of!(MmckInfo, dw_data_offset) == 12);

/// Win64 `MMIOINFO` (`mmiscapi.h` / `mmsystem.h` under `#include <pshpack1.h>`, 100 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MmioInfo {
    pub dw_flags: u32,
    pub fcc_io_proc: u32,
    pub p_io_proc: usize,
    pub w_error_ret: u32,
    pub h_task: usize,
    pub cch_buffer: i32,
    pub pch_buffer: *mut u8,
    pub pch_next: *mut u8,
    pub pch_end_read: *mut u8,
    pub pch_end_write: *mut u8,
    pub l_buf_offset: i32,
    pub l_disk_offset: i32,
    pub adw_info: [u32; 3],
    pub dw_reserved1: u32,
    pub dw_reserved2: u32,
    pub hmmio: usize,
}
const _: () = assert!(std::mem::size_of::<MmioInfo>() == 100);
const _: () = assert!(std::mem::offset_of!(MmioInfo, w_error_ret) == 16);
const _: () = assert!(std::mem::offset_of!(MmioInfo, cch_buffer) == 28);
const _: () = assert!(std::mem::offset_of!(MmioInfo, pch_buffer) == 32);
const _: () = assert!(std::mem::offset_of!(MmioInfo, l_disk_offset) == 68);
const _: () = assert!(std::mem::offset_of!(MmioInfo, adw_info) == 72);
const _: () = assert!(std::mem::offset_of!(MmioInfo, dw_reserved1) == 84);
const _: () = assert!(std::mem::offset_of!(MmioInfo, hmmio) == 92);

// Installed entries shadow older registrations with the same FOURCC. A
// stream holds a strong reference until after CLOSE, preventing removal
// while a guest callback or stream still uses the procedure.
struct MmioProcedure {
    code: u32,
    callback: usize,
    wide: bool,
}

static MMIO_PROCEDURES: Mutex<Vec<Arc<MmioProcedure>>> = Mutex::new(Vec::new());

fn installed_proc(code: u32) -> Option<Arc<MmioProcedure>> {
    MMIO_PROCEDURES.lock().unwrap().iter().rev().find(|p| p.code == code).cloned()
}

fn builtin_proc(code: u32) -> usize {
    match code {
        FOURCC_MEM => mmio_memory_proc as *const () as usize,
        FOURCC_DOS => mmio_builtin_proc as *const () as usize,
        _ => 0,
    }
}

fn install_proc(code: u32, callback: usize, flags: u32, wide: bool) -> usize {
    match flags {
        MMIO_FINDPROC => {
            if let Some(p) = installed_proc(code) {
                return p.callback;
            }
            let native = builtin_proc(code);
            if native != 0 {
                crate::register_native_va(native as u64, native);
            }
            native
        }
        MMIO_INSTALLPROC if callback != 0 => {
            MMIO_PROCEDURES.lock().unwrap().push(Arc::new(MmioProcedure { code, callback, wide }));
            callback
        }
        MMIO_REMOVEPROC => {
            let mut list = MMIO_PROCEDURES.lock().unwrap();
            let Some(i) = list.iter().rposition(|p| if code == 0 { p.callback == callback } else { p.code == code })
            else {
                return 0;
            };
            if Arc::strong_count(&list[i]) != 1 {
                return 0;
            }
            list.remove(i).callback
        }
        _ => 0, // Global procedures and contradictory flags are unsupported.
    }
}

pub unsafe extern "win64" fn mmioInstallIOProcA(code: u32, callback: usize, flags: u32) -> usize {
    install_proc(code, callback, flags, false)
}

pub unsafe extern "win64" fn mmioInstallIOProcW(code: u32, callback: usize, flags: u32) -> usize {
    install_proc(code, callback, flags, true)
}

impl MmioProcedure {
    unsafe fn send(&self, info: &mut MmioInfo, msg: u32, a: isize, b: isize) -> isize {
        crate::call_guest8(self.callback, info as *mut _ as u64, msg as u64, a as u64, b as u64, 0, 0, 0, 0) as isize
    }

    // OPEN and RENAME carry filenames in the procedure's character set.
    // Keep the conversions alive until its synchronous callback returns.
    unsafe fn filenames(&self, info: &mut MmioInfo, msg: u32, a: Option<&str>, b: Option<&str>) -> isize {
        if self.wide {
            let a = a.map(crate::strings::to_wide_z);
            let b = b.map(crate::strings::to_wide_z);
            self.send(
                info,
                msg,
                a.as_ref().map_or(0, |v| v.as_ptr() as isize),
                b.as_ref().map_or(0, |v| v.as_ptr() as isize),
            )
        } else {
            let a = a.and_then(|s| std::ffi::CString::new(s).ok());
            let b = b.and_then(|s| std::ffi::CString::new(s).ok());
            self.send(
                info,
                msg,
                a.as_ref().map_or(0, |v| v.as_ptr() as isize),
                b.as_ref().map_or(0, |v| v.as_ptr() as isize),
            )
        }
    }
}

// File compound names select the extension just before the last '+'.
// A normal DOS filename bypasses an installed FOURCC_DOS override unless
// the caller explicitly requested that code through MMIOINFO.
fn resolve_proc(info: &MmioInfo, name: Option<&str>, wide: bool) -> (u32, Option<Arc<MmioProcedure>>) {
    let mut code = info.fcc_io_proc;
    let callback = info.p_io_proc;
    if callback != 0 {
        for builtin in [FOURCC_DOS, FOURCC_MEM] {
            if callback == builtin_proc(builtin) {
                return (builtin, None);
            }
        }
        let p = Arc::new(MmioProcedure { code, callback, wide });
        return (code, Some(p));
    }
    if code == 0 {
        if name.is_none() && !info.pch_buffer.is_null() {
            return (FOURCC_MEM, None);
        }
        let extension = name.and_then(|s| s.rsplit_once('+')).and_then(|(s, _)| s.rsplit_once('.'));
        let Some((_, ext)) = extension else { return (FOURCC_DOS, None) };
        code = fourcc(ext.as_bytes(), MMIO_TOUPPER);
        if let Some(p) = installed_proc(code) {
            return (code, Some(p));
        }
        return (if code == FOURCC_MEM { FOURCC_MEM } else { FOURCC_DOS }, None);
    }
    (code, installed_proc(code))
}

/// The buffer is either a guest allocation or owned here. Its address stays
/// stable across moves of the stream in the handle table.
struct MmioBuffer {
    base: usize,
    len: usize,
    owned: Option<Box<[u8]>>,
}

impl MmioBuffer {
    fn new(ptr: *mut u8, size: i32) -> Result<Self, u32> {
        let len = usize::try_from(size).map_err(|_| MMSYSERR_INVALPARAM)?;
        if !ptr.is_null() || len == 0 {
            let base = ptr as usize;
            base.checked_add(len).ok_or(MMSYSERR_INVALPARAM)?;
            return Ok(Self { base, len, owned: None });
        }
        // Request zeroed pages directly, avoiding a manual write across a
        // potentially large guest-requested allocation before the first I/O.
        let layout = std::alloc::Layout::array::<u8>(len).map_err(|_| MMIOERR_OUTOFMEMORY)?;
        // SAFETY: len is nonzero and the allocation and Box use the same
        // global allocator, size and byte alignment.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            return Err(MMIOERR_OUTOFMEMORY);
        }
        let mut data = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) };
        Ok(Self { base: data.as_mut_ptr() as usize, len, owned: Some(data) })
    }

    fn ptr(&self, offset: usize) -> *mut u8 {
        (self.base + offset) as *mut u8
    }

    fn offset(&self, ptr: *mut u8) -> Result<usize, u32> {
        (ptr as usize).checked_sub(self.base).filter(|&i| i <= self.len).ok_or(MMSYSERR_INVALPARAM)
    }
}

/// A DOS stream's logical cursor is the start of its current buffer plus
/// pchNext. The underlying file cursor can be ahead after a buffered read.
/// A MEM stream has a single fixed buffer, no file and both offsets zero.
struct MmioBacking {
    handle: usize,
    closed: bool,
    code: u32,
    proc: Option<Arc<MmioProcedure>>,
    io_error: u32,
    file: Option<usize>,
    adw: [u32; 3],
    flags: u32,
    buf: MmioBuffer,
    offset: usize,
    disk_offset: usize,
    next: usize,
    end_read: usize,
    end_write: usize,
}

impl MmioBacking {
    fn memory(&self) -> bool {
        self.file.is_none() && self.proc.is_none()
    }

    // Only the callback's private words and reported error are mutable
    // across I/O. Never adopt untrusted guest pointers as buffer ownership.
    unsafe fn send(&mut self, msg: u32, a: isize, b: isize) -> isize {
        let Some(proc) = &self.proc else { return MMSYSERR_NOTSUPPORTED as isize };
        let mut view = self.info();
        let result = proc.send(&mut view, msg, a, b);
        self.adw = view.adw_info;
        self.io_error = view.w_error_ret;
        result
    }

    fn writable(&self) -> bool {
        self.flags & (MMIO_WRITE | MMIO_READWRITE | MMIO_CREATE) != 0
    }

    fn pos(&self) -> usize {
        self.offset + self.next
    }

    unsafe fn len(&self) -> Result<usize, u32> {
        let Some(file) = self.file else { return Ok(self.buf.len) };
        let mut len = 0;
        if disk::GetFileSizeEx(file as HANDLE, &mut len) == FALSE {
            return Err(MMIOERR_CANNOTSEEK);
        }
        let pending = if self.flags & MMIO_DIRTY != 0 { self.pos() } else { 0 };
        Ok((len as usize).max(pending))
    }

    fn info(&self) -> MmioInfo {
        let mut info: MmioInfo = unsafe { std::mem::zeroed() };
        info.dw_flags = self.flags;
        info.fcc_io_proc = self.code;
        info.p_io_proc = self.proc.as_ref().map_or_else(|| builtin_proc(self.code), |p| p.callback);
        info.w_error_ret = self.io_error;
        info.cch_buffer = self.buf.len as i32;
        info.pch_buffer = self.buf.ptr(0);
        info.pch_next = self.buf.ptr(self.next);
        info.pch_end_read = self.buf.ptr(self.end_read);
        info.pch_end_write = self.buf.ptr(self.end_write);
        info.l_buf_offset = self.offset as i32;
        info.l_disk_offset = self.disk_offset as i32;
        info.adw_info = self.adw;
        info.hmmio = self.handle;
        info
    }

    // The caller may advance buffer cursors and mark edits dirty, but cannot
    // replace the allocation, seek the disk or forge a handle via mmioSetInfo.
    fn set_info(&mut self, info: MmioInfo) -> Result<(), u32> {
        if info.pch_buffer as usize != self.buf.base
            || info.cch_buffer != self.buf.len as i32
            || info.l_buf_offset != self.offset as i32
        {
            return Err(MMSYSERR_INVALPARAM);
        }
        let next = self.buf.offset(info.pch_next)?;
        let end_read = self.buf.offset(info.pch_end_read)?;
        let end_write = self.buf.offset(info.pch_end_write)?;
        if self.offset + next.max(end_read) > i32::MAX as usize {
            return Err(MMSYSERR_INVALPARAM);
        }
        if info.dw_flags & MMIO_DIRTY != 0 {
            if !self.writable() || next > end_write {
                return Err(MMIOERR_CANNOTWRITE);
            }
            self.flags |= MMIO_DIRTY;
        }
        if self.proc.is_some() {
            self.adw = info.adw_info;
            self.io_error = info.w_error_ret;
        }
        self.next = next;
        self.end_read = if self.memory() && self.flags & MMIO_DIRTY != 0 { end_read.max(next) } else { end_read };
        self.end_write = end_write;
        Ok(())
    }

    unsafe fn seek_disk(&mut self, target: usize) -> Result<(), u32> {
        if target > i32::MAX as usize {
            return Err(MMIOERR_CANNOTSEEK);
        }
        if let Some(file) = self.file {
            if disk::SetFilePointerEx(file as HANDLE, target as i64, std::ptr::null_mut(), 0) == FALSE {
                return Err(MMIOERR_CANNOTSEEK);
            }
        } else if self.proc.is_none() || self.send(MMIOM_SEEK, target as isize, 0) != target as isize {
            return Err(MMIOERR_CANNOTSEEK);
        }
        self.disk_offset = target;
        Ok(())
    }

    fn empty_buffer(&mut self) {
        self.offset = self.disk_offset;
        self.next = 0;
        self.end_read = 0;
        self.end_write = self.buf.len;
    }

    unsafe fn disk_write(&mut self, src: *const u8, count: usize) -> Result<usize, u32> {
        let n = if let Some(file) = self.file {
            let mut n = 0;
            if disk::WriteFile(file as HANDLE, src.cast(), count as u32, &mut n, std::ptr::null_mut()) == FALSE {
                return Err(MMIOERR_CANNOTWRITE);
            }
            n as usize
        } else {
            self.send(MMIOM_WRITE, src as isize, count as isize) as usize
        };
        if n > count {
            return Err(MMIOERR_CANNOTWRITE);
        }
        self.disk_offset += n;
        Ok(n)
    }

    unsafe fn flush(&mut self, empty: bool) -> Result<(), u32> {
        if !self.memory() {
            if self.flags & MMIO_DIRTY != 0 {
                if self.disk_offset != self.offset {
                    self.seek_disk(self.offset)?;
                }
                if self.disk_write(self.buf.ptr(0), self.next)? != self.next {
                    return Err(MMIOERR_CANNOTWRITE);
                }
            }
            if empty {
                self.empty_buffer();
            }
        }
        self.flags &= !MMIO_DIRTY;
        Ok(())
    }

    unsafe fn seek_to(&mut self, target: usize) -> Result<usize, u32> {
        if target > i32::MAX as usize {
            return Err(MMIOERR_CANNOTSEEK);
        }
        if self.memory() {
            if target > self.buf.len {
                return Err(MMIOERR_CANNOTSEEK);
            }
            self.next = target;
        } else if target != self.pos() {
            if self.flags & MMIO_DIRTY == 0 && (self.offset..=self.offset + self.end_read).contains(&target) {
                self.next = target - self.offset;
            } else {
                self.flush(false)?;
                self.seek_disk(target)?;
                self.empty_buffer();
            }
        }
        Ok(target)
    }

    unsafe fn disk_read(&mut self, dst: *mut u8, count: usize) -> Result<usize, u32> {
        let count = count.min((i32::MAX as usize).saturating_sub(self.disk_offset));
        if count == 0 {
            return Ok(0);
        }
        let n = if let Some(file) = self.file {
            let mut n = 0;
            if disk::ReadFile(file as HANDLE, dst.cast(), count as u32, &mut n, std::ptr::null_mut()) == FALSE {
                return Err(MMIOERR_CANNOTREAD);
            }
            n as usize
        } else {
            self.send(MMIOM_READ, dst as isize, count as isize) as usize
        };
        // A negative or oversized guest result must never become a buffer length.
        if n > count {
            return Err(MMIOERR_CANNOTREAD);
        }
        self.disk_offset += n;
        Ok(n)
    }

    unsafe fn refill(&mut self) -> Result<(), u32> {
        self.flush(true)?;
        self.end_read = self.disk_read(self.buf.ptr(0), self.buf.len)?;
        Ok(())
    }

    unsafe fn read_into(&mut self, dst: *mut u8, count: usize) -> Result<usize, u32> {
        if count == 0 {
            return Ok(0);
        }
        if !self.memory() {
            if self.flags & MMIO_DIRTY != 0 {
                self.flush(true)?;
            }
            if count > self.buf.len {
                // Large reads bypass the buffer, starting at the logical cursor.
                if self.disk_offset != self.pos() {
                    self.seek_disk(self.pos())?;
                }
                self.empty_buffer();
                let n = self.disk_read(dst, count)?;
                self.empty_buffer();
                return Ok(n);
            }
        }
        let mut done = 0;
        while done < count {
            if self.next >= self.end_read {
                if self.memory() {
                    break;
                }
                self.refill()?;
                if self.end_read == 0 {
                    break;
                }
            }
            let n = (count - done).min(self.end_read - self.next);
            std::ptr::copy(self.buf.ptr(self.next), dst.add(done), n);
            self.next += n;
            done += n;
        }
        Ok(done)
    }

    unsafe fn write_from(&mut self, src: *const u8, count: usize) -> Result<usize, u32> {
        if !self.writable() || self.pos() + count > i32::MAX as usize {
            return Err(MMIOERR_CANNOTWRITE);
        }
        if count == 0 {
            return Ok(0);
        }
        if !self.memory() {
            if self.end_read != 0 {
                // A client may have edited the prefetched bytes via mmioSetInfo.
                self.flush(false)?;
                self.seek_disk(self.pos())?;
                self.empty_buffer();
            }
            if self.buf.len == 0 {
                let n = self.disk_write(src, count)?;
                self.empty_buffer();
                return Ok(n);
            }
        }
        let mut done = 0;
        while done < count {
            if self.next >= self.end_write {
                if self.memory() {
                    break;
                }
                self.flush(true)?;
            }
            let n = (count - done).min(self.end_write - self.next);
            std::ptr::copy(src.add(done), self.buf.ptr(self.next), n);
            self.next += n;
            done += n;
            self.flags |= MMIO_DIRTY;
            if self.memory() {
                self.end_read = self.end_read.max(self.next);
            } else if self.next == self.end_write {
                self.flush(true)?;
            }
        }
        Ok(done)
    }

    unsafe fn read_exact_bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut buf = [0u8; N];
        let got = self.read_into(buf.as_mut_ptr(), N).ok()?;
        (got == N).then_some(buf)
    }
}

static NEXT_MMIO: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x004D_4D10);

fn mmio_table() -> &'static Mutex<HashMap<usize, Option<MmioBacking>>> {
    static T: OnceLock<Mutex<HashMap<usize, Option<MmioBacking>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

// A guest procedure may open another stream or query the procedure list.
// Move its stream out of the table for the duration of each operation.
// Re-entry on the same handle reports busy instead of deadlocking or
// handing out two mutable references to its buffer.
fn with_mmio<R>(handle: usize, error: impl FnOnce(u32) -> R, op: impl FnOnce(&mut MmioBacking) -> R) -> R {
    let mut table = mmio_table().lock().unwrap();
    let Some(slot) = table.get_mut(&handle) else { return error(MMSYSERR_INVALHANDLE) };
    let Some(stream) = slot.as_mut() else { return error(MMSYSERR_HANDLEBUSY) };
    if stream.proc.is_some() {
        let mut active = slot.take().unwrap();
        drop(table);
        let result = op(&mut active);
        let mut table = mmio_table().lock().unwrap();
        if active.closed {
            table.remove(&handle);
        } else {
            table.insert(handle, Some(active));
        }
        result
    } else {
        let result = op(stream);
        if stream.closed {
            table.remove(&handle);
        }
        result
    }
}

unsafe fn set_mmio_error(pmmioinfo: *mut MmioInfo, err: u32) {
    if !pmmioinfo.is_null() {
        std::ptr::addr_of_mut!((*pmmioinfo).w_error_ret).write_unaligned(err);
    }
}

const MMIO_TOUPPER: u32 = 0x10;
const FOURCC_DOS: u32 = u32::from_le_bytes(*b"DOS ");

fn fourcc(bytes: &[u8], flags: u32) -> u32 {
    let mut out = [b' '; 4];
    for (slot, &ch) in out.iter_mut().zip(bytes) {
        if ch == 0 {
            break;
        }
        *slot = if flags & MMIO_TOUPPER != 0 { ch.to_ascii_uppercase() } else { ch };
    }
    u32::from_le_bytes(out)
}

pub unsafe extern "win64" fn mmioStringToFOURCCA(name: LPCSTR, flags: u32) -> u32 {
    if name.is_null() {
        return 0;
    }
    // A four-byte tag need not have a trailing NUL.
    let mut bytes = [0; 4];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = name.add(i).read();
        if *byte == 0 {
            break;
        }
    }
    fourcc(&bytes, flags)
}

pub unsafe extern "win64" fn mmioStringToFOURCCW(name: LPCWSTR, flags: u32) -> u32 {
    if name.is_null() {
        return 0;
    }
    let text = crate::strings::read_wide_z(name, 4);
    fourcc(&crate::strings::encode_cp(crate::strings::ACP, &text), flags)
}

// DOS renames use the shared virtual filesystem and its native-file guard.
unsafe fn mmio_rename(
    old: &str,
    new: &str,
    info: *const MmioInfo,
    flags: u32,
    wide: bool,
    move_file: impl FnOnce() -> BOOL,
) -> u32 {
    if flags != 0 {
        return MMSYSERR_INVALPARAM;
    }
    let mut view: MmioInfo = if info.is_null() { std::mem::zeroed() } else { info.read_unaligned() };
    let (code, proc) = resolve_proc(&view, Some(old), wide);
    if let Some(proc) = proc {
        view.fcc_io_proc = code;
        view.p_io_proc = proc.callback;
        return proc.filenames(&mut view, MMIOM_RENAME, Some(old), Some(new)) as u32;
    }
    // Empty DOS paths would otherwise resolve to the virtual working directory.
    if code != FOURCC_DOS || old.is_empty() || new.is_empty() {
        return MMSYSERR_INVALPARAM;
    }
    if move_file() == FALSE {
        MMIOERR_FILENOTFOUND
    } else {
        0
    }
}

pub unsafe extern "win64" fn mmioRenameA(old: LPCSTR, new: LPCSTR, info: *const MmioInfo, flags: u32) -> u32 {
    if old.is_null() || new.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    mmio_rename(&crate::strings::from_ansi(old), &crate::strings::from_ansi(new), info, flags, false, || {
        disk::MoveFileA(old, new)
    })
}

pub unsafe extern "win64" fn mmioRenameW(old: LPCWSTR, new: LPCWSTR, info: *const MmioInfo, flags: u32) -> u32 {
    if old.is_null() || new.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    mmio_rename(&crate::strings::from_wide(old), &crate::strings::from_wide(new), info, flags, true, || {
        disk::MoveFileW(old, new)
    })
}

pub unsafe extern "win64" fn mmioOpenA(psz_file_name: LPCSTR, pmmioinfo: *mut MmioInfo, fdw_open: u32) -> usize {
    mmio_open(crate::strings::from_ansi_opt(psz_file_name), pmmioinfo, fdw_open, false)
}

pub unsafe extern "win64" fn mmioOpenW(psz_file_name: LPCWSTR, pmmioinfo: *mut MmioInfo, fdw_open: u32) -> usize {
    mmio_open(crate::strings::from_wide_opt(psz_file_name), pmmioinfo, fdw_open, true)
}

// A Win32 HFILE, never the host file descriptor, is exposed in adwInfo[0].
// Delay truncation until after the live descriptor has passed the native-file guard.
fn mmio_dos_open(name: &str, flags: u32) -> Result<usize, u32> {
    use std::os::fd::AsRawFd;
    if name.is_empty() {
        return Err(MMIOERR_FILENOTFOUND);
    }
    let host = crate::path::to_host(name).ok_or(MMIOERR_FILENOTFOUND)?;
    let create = flags & MMIO_CREATE != 0;
    let write = create || flags & (MMIO_WRITE | MMIO_READWRITE) != 0;
    let read = create || flags & MMIO_WRITE == 0;
    if write && crate::path::is_protected_host_open_for_write(&host) {
        return Err(MMIOERR_CANNOTOPEN);
    }
    // Use O_EXCL for a missing leaf. Existing files and valid aliases are
    // opened without O_CREAT so a dangling symlink cannot create its target.
    let new_leaf = create && host.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let file = std::fs::OpenOptions::new().read(read).write(write).create_new(new_leaf).open(&host).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            MMIOERR_FILENOTFOUND
        } else {
            MMIOERR_CANNOTOPEN
        }
    })?;
    if !file.metadata().is_ok_and(|m| m.is_file()) || (write && crate::path::is_protected_fd(file.as_raw_fd())) {
        return Err(MMIOERR_CANNOTOPEN);
    }
    if create {
        file.set_len(0).map_err(|_| MMIOERR_CANNOTOPEN)?;
    }
    let access = ((read as u32) << 31) | ((write as u32) << 30);
    let h = disk::wrap_owned_fd(file.into(), disk::FileKind::Disk, crate::path::absolute(name), access);
    if h as usize > i32::MAX as usize {
        crate::handles::close(h);
        return Err(MMIOERR_CANNOTOPEN);
    }
    Ok(h as usize)
}

// The built-in procedures are also callable directly through the function
// pointers returned by mmioGetInfo and mmioInstallIOProc(MMIO_FINDPROC).
unsafe extern "win64" fn mmio_memory_proc(p: *mut MmioInfo, msg: u32, _a: isize, _b: isize) -> isize {
    if p.is_null() {
        return MMSYSERR_INVALPARAM as isize;
    }
    match msg {
        MMIOM_OPEN => {
            let mut info = p.read_unaligned();
            if info.dw_flags & MMIO_CREATE == 0 {
                info.pch_end_read = info.pch_end_write;
            }
            let mut adw = info.adw_info;
            adw[0] = u32::MAX;
            info.adw_info = adw;
            p.write_unaligned(info);
            0
        }
        MMIOM_READ | MMIOM_WRITE | MMIOM_CLOSE | MMIOM_WRITEFLUSH => 0, // No further backing block.
        MMIOM_SEEK => -1,
        _ => MMSYSERR_NOTSUPPORTED as isize,
    }
}

unsafe extern "win64" fn mmio_builtin_proc(p: *mut MmioInfo, msg: u32, a: isize, b: isize) -> isize {
    if p.is_null() {
        return MMSYSERR_INVALPARAM as isize;
    }
    let mut info = p.read_unaligned();
    let mut adw = info.adw_info;
    let file = adw[0] as usize as HANDLE;
    if matches!(msg, MMIOM_READ | MMIOM_WRITE | MMIOM_SEEK | MMIOM_CLOSE | MMIOM_WRITEFLUSH)
        && !disk::get_file(file).is_some_and(|f| f.kind == disk::FileKind::Disk)
    {
        return if msg == MMIOM_CLOSE { MMSYSERR_INVALHANDLE as isize } else { -1 };
    }
    match msg {
        MMIOM_OPEN => {
            if info.dw_flags & MMIO_GETTEMP != 0 {
                return MMIOERR_CANNOTOPEN as isize;
            }
            if a != 0 {
                match mmio_dos_open(&crate::strings::from_ansi(a as LPCSTR), info.dw_flags) {
                    Ok(h) => adw[0] = h as u32,
                    Err(e) => return e as isize,
                }
            } else if !disk::get_file(file).is_some_and(|f| f.kind == disk::FileKind::Disk) {
                return MMIOERR_CANNOTOPEN as isize;
            }
            info.adw_info = adw;
            p.write_unaligned(info);
            0
        }
        MMIOM_CLOSE => {
            if a as u32 & MMIO_FHOPEN != 0 || crate::handles::close(file) {
                0
            } else {
                MMSYSERR_INVALHANDLE as isize
            }
        }
        MMIOM_READ | MMIOM_WRITE | MMIOM_WRITEFLUSH => {
            if !(0..=i32::MAX as isize).contains(&b) || (b != 0 && a == 0) {
                return -1;
            }
            let mut n = 0;
            let ok = if msg == MMIOM_READ {
                disk::ReadFile(file, a as *mut _, b as u32, &mut n, std::ptr::null_mut())
            } else {
                disk::WriteFile(file, a as *const _, b as u32, &mut n, std::ptr::null_mut())
            };
            if ok == FALSE {
                return -1;
            }
            info.l_disk_offset = info.l_disk_offset.wrapping_add(n as i32);
            p.write_unaligned(info);
            n as isize
        }
        MMIOM_SEEK => {
            let mut pos = 0;
            let delta = if b == 2 { -(a as i32 as i64) } else { a as i32 as i64 };
            if disk::SetFilePointerEx(file, delta, &mut pos, b as u32) == FALSE {
                return -1;
            }
            info.l_disk_offset = pos as i32;
            p.write_unaligned(info);
            pos as isize
        }
        MMIOM_RENAME => {
            if a == 0 || b == 0 || (a as LPCSTR).read() == 0 || (b as LPCSTR).read() == 0 {
                return MMSYSERR_INVALPARAM as isize;
            }
            if disk::MoveFileA(a as LPCSTR, b as LPCSTR) == FALSE {
                MMIOERR_FILENOTFOUND as isize
            } else {
                0
            }
        }
        _ => MMSYSERR_NOTSUPPORTED as isize,
    }
}

unsafe fn mmio_open(name: Option<String>, p: *mut MmioInfo, flags: u32, wide: bool) -> usize {
    let mut info: MmioInfo = if p.is_null() { std::mem::zeroed() } else { p.read_unaligned() };
    let fail = |code| {
        set_mmio_error(p, code);
        0
    };
    let (code, proc) = resolve_proc(&info, name.as_deref(), wide);
    if (proc.is_none() && builtin_proc(code) == 0) || flags & (MMIO_GETTEMP | MMIO_PARSE) != 0 {
        log::warn!("winmm: unsupported MMIO procedure or open flags {flags:#x}");
        return fail(MMIOERR_CANNOTOPEN);
    }
    if flags & (MMIO_EXIST | MMIO_DELETE) != 0 {
        if proc.is_some() || code != FOURCC_DOS {
            return fail(MMIOERR_CANNOTOPEN);
        }
        let Some(host) = name.as_deref().filter(|path| !path.is_empty()).and_then(crate::path::to_host) else {
            return fail(MMIOERR_FILENOTFOUND);
        };
        if flags & MMIO_EXIST != 0 {
            return if host.is_file() { 1 } else { fail(MMIOERR_FILENOTFOUND) };
        }
        if crate::path::is_protected_host_remove_or_rename(&host) {
            return fail(MMIOERR_CANNOTOPEN);
        }
        return if std::fs::remove_file(host).is_ok() { 1 } else { fail(MMIOERR_FILENOTFOUND) };
    }
    let mem = proc.is_none() && code == FOURCC_MEM;
    let size = if info.cch_buffer == 0 && flags & MMIO_ALLOCBUF != 0 { MMIO_DEFAULTBUFFER } else { info.cch_buffer };
    let buf = match MmioBuffer::new(info.pch_buffer, size) {
        Ok(buf) => buf,
        Err(e) => return fail(e),
    };
    let mut adw = info.adw_info;
    let mut offset = 0i64;
    let file = if proc.is_some() {
        None
    } else if mem {
        adw[0] = u32::MAX;
        None
    } else if let Some(name) = name.as_deref() {
        match mmio_dos_open(name, flags) {
            Ok(h) => {
                adw[0] = h as u32;
                Some(h)
            }
            Err(e) => return fail(e),
        }
    } else {
        let h = adw[0] as usize;
        if !disk::get_file(h as HANDLE).is_some_and(|f| f.kind == disk::FileKind::Disk)
            || disk::SetFilePointerEx(h as HANDLE, 0, &mut offset, 1) == FALSE
            || !(0..=i32::MAX as i64).contains(&offset)
        {
            return fail(MMIOERR_CANNOTOPEN);
        }
        Some(h)
    };
    let handle = NEXT_MMIO.fetch_add(4, Ordering::Relaxed);
    let mut flags = flags & !(MMIO_ALLOCBUF | MMIO_DIRTY);
    if buf.owned.is_some() {
        flags |= MMIO_ALLOCBUF;
    }
    let mut stream = MmioBacking {
        handle,
        closed: false,
        code,
        proc,
        io_error: 0,
        file,
        adw,
        flags,
        offset: offset as usize,
        disk_offset: offset as usize,
        next: 0,
        end_read: if mem && flags & MMIO_CREATE == 0 { buf.len } else { 0 },
        end_write: buf.len,
        buf,
    };
    if let Some(proc) = &stream.proc {
        let mut view = stream.info();
        let result = proc.filenames(&mut view, MMIOM_OPEN, name.as_deref(), None);
        if result != 0 {
            return fail(result as u32);
        }
        stream.adw = view.adw_info;
        stream.io_error = view.w_error_ret;
        stream.code = view.fcc_io_proc;
        stream.disk_offset = view.l_disk_offset.max(0) as usize;
        stream.offset = stream.disk_offset;
    } else {
        let native = builtin_proc(code);
        crate::register_native_va(native as u64, native);
    }
    mmio_table().lock().unwrap().insert(handle, Some(stream));
    if !p.is_null() {
        info.w_error_ret = 0;
        info.hmmio = handle;
        p.write_unaligned(info);
    }
    handle
}

pub unsafe extern "win64" fn mmioSendMessage(handle: usize, msg: u32, a: isize, b: isize) -> isize {
    if msg < MMIOM_USER {
        return MMSYSERR_INVALPARAM as isize;
    }
    with_mmio(handle, |e| e as isize, |stream| stream.send(msg, a, b))
}

pub unsafe extern "win64" fn mmioGetInfo(handle: usize, out: *mut MmioInfo, _flags: u32) -> u32 {
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    with_mmio(
        handle,
        |e| e,
        |stream| {
            out.write_unaligned(stream.info());
            0
        },
    )
}

pub unsafe extern "win64" fn mmioSetInfo(handle: usize, info: *const MmioInfo, _flags: u32) -> u32 {
    if info.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    with_mmio(handle, |e| e, |stream| stream.set_info(info.read_unaligned()).err().unwrap_or(0))
}

pub unsafe extern "win64" fn mmioSetBuffer(handle: usize, ptr: *mut u8, len: i32, _flags: u32) -> u32 {
    with_mmio(
        handle,
        |e| e,
        |stream| {
            // Reject an attempt to retain a pointer into the old owned buffer after freeing it.
            let buf = match MmioBuffer::new(ptr, len) {
                Ok(buf) => buf,
                Err(e) => return e,
            };
            if stream.buf.owned.is_some()
                && !ptr.is_null()
                && (stream.buf.offset(ptr).is_ok()
                    || (buf.base < stream.buf.base && buf.base + buf.len > stream.buf.base))
            {
                return MMSYSERR_INVALPARAM;
            }
            if let Err(e) = stream.flush(true) {
                return e;
            }
            stream.flags &= !MMIO_ALLOCBUF;
            if buf.owned.is_some() {
                stream.flags |= MMIO_ALLOCBUF;
            }
            stream.buf = buf;
            stream.empty_buffer();
            0
        },
    )
}

pub unsafe extern "win64" fn mmioFlush(handle: usize, flags: u32) -> u32 {
    with_mmio(handle, |e| e, |stream| stream.flush(flags & MMIO_EMPTYBUF != 0).err().unwrap_or(0))
}

pub unsafe extern "win64" fn mmioAdvance(handle: usize, info: *mut MmioInfo, flags: u32) -> u32 {
    with_mmio(
        handle,
        |e| e,
        |stream| {
            if stream.buf.len == 0 {
                return MMIOERR_UNBUFFERED;
            }
            if flags > MMIO_WRITE {
                return MMSYSERR_INVALPARAM;
            }
            if flags == MMIO_WRITE && !info.is_null() {
                let view = info.read_unaligned();
                if view.dw_flags & MMIO_DIRTY != 0 {
                    if let Err(e) = stream.set_info(view) {
                        return e;
                    }
                }
            }
            let result = if stream.memory() {
                // There is no subsequent block in a fixed-size memory file.
                stream.flags &= !MMIO_DIRTY;
                stream.next = stream.end_read;
                Ok(())
            } else if flags == MMIO_WRITE {
                stream.flush(true)
            } else {
                stream.refill()
            };
            if let Err(e) = result {
                return e;
            }
            if !info.is_null() {
                info.write_unaligned(stream.info());
            }
            0
        },
    )
}

pub unsafe extern "win64" fn mmioDescend(
    hmmio: usize,
    pmmcki: *mut MmckInfo,
    pmmcki_parent: *const MmckInfo,
    fu_descend: u32,
) -> u32 {
    if pmmcki.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    // A plain descent treats MMCKINFO as output-only. Read only search
    // fields selected by the flags, since callers need not initialize others.
    let want_ckid =
        if fu_descend & MMIO_FINDCHUNK != 0 { std::ptr::addr_of!((*pmmcki).ckid).read_unaligned() } else { 0 };
    let want_fcc = if fu_descend & (MMIO_FINDRIFF | MMIO_FINDLIST) != 0 {
        std::ptr::addr_of!((*pmmcki).fcc_type).read_unaligned()
    } else {
        0
    };
    let (parent_start, parent_end) = if pmmcki_parent.is_null() {
        (0, u64::MAX)
    } else {
        let start = std::ptr::addr_of!((*pmmcki_parent).dw_data_offset).read_unaligned() as u64;
        let size = std::ptr::addr_of!((*pmmcki_parent).cksize).read_unaligned() as u64;
        (start, start + size)
    };

    with_mmio(
        hmmio,
        |e| e,
        |stream| {
            let find_flags = fu_descend & (MMIO_FINDCHUNK | MMIO_FINDRIFF | MMIO_FINDLIST);
            loop {
                let hdr_pos = stream.pos() as u64;
                if hdr_pos < parent_start || hdr_pos + 8 > parent_end {
                    return MMIOERR_CHUNKNOTFOUND;
                }
                let Some(hdr) = stream.read_exact_bytes::<8>() else {
                    let _ = stream.seek_to(hdr_pos as usize);
                    return MMIOERR_CHUNKNOTFOUND;
                };
                let ckid = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
                let cksize = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                let data_offset = hdr_pos + 8;
                let is_container = ckid == FOURCC_RIFF || ckid == FOURCC_LIST;
                if data_offset + cksize as u64 > parent_end || (is_container && cksize < 4) {
                    let _ = stream.seek_to(hdr_pos as usize);
                    return MMIOERR_CHUNKNOTFOUND;
                }
                let fcc_type = if is_container {
                    let Some(fcc_bytes) = stream.read_exact_bytes::<4>() else {
                        let _ = stream.seek_to(hdr_pos as usize);
                        return MMIOERR_CHUNKNOTFOUND;
                    };
                    u32::from_le_bytes(fcc_bytes)
                } else {
                    0
                };

                let matched = match find_flags {
                    0 => true,
                    f if (f & MMIO_FINDRIFF) != 0 => ckid == FOURCC_RIFF && (want_fcc == 0 || fcc_type == want_fcc),
                    f if (f & MMIO_FINDLIST) != 0 => ckid == FOURCC_LIST && (want_fcc == 0 || fcc_type == want_fcc),
                    f if (f & MMIO_FINDCHUNK) != 0 => want_ckid == 0 || ckid == want_ckid,
                    _ => true,
                };

                if matched {
                    pmmcki.write_unaligned(MmckInfo {
                        ckid,
                        cksize,
                        fcc_type,
                        dw_data_offset: data_offset as u32,
                        dw_flags: 0,
                    });
                    return 0;
                }

                // Skip over this chunk's payload plus optional word-alignment pad byte.
                let next_pos = data_offset + cksize as u64 + (cksize & 1) as u64;
                if next_pos > parent_end || stream.seek_to(next_pos as usize).is_err() {
                    let _ = stream.seek_to(hdr_pos as usize);
                    return MMIOERR_CHUNKNOTFOUND;
                }
            }
        },
    )
}

pub unsafe extern "win64" fn mmioRead(hmmio: usize, pch: *mut u8, cch: i32) -> i32 {
    if cch < 0 || (cch != 0 && pch.is_null()) {
        return -1;
    }
    with_mmio(
        hmmio,
        |_| -1,
        |stream| match stream.read_into(pch, cch as usize) {
            Ok(n) => n as i32,
            Err(_) => -1,
        },
    )
}

pub unsafe extern "win64" fn mmioWrite(handle: usize, src: *const u8, count: i32) -> i32 {
    if count < 0 || (count != 0 && src.is_null()) {
        return -1;
    }
    with_mmio(handle, |_| -1, |stream| stream.write_from(src, count as usize).map_or(-1, |n| n as i32))
}

pub unsafe extern "win64" fn mmioCreateChunk(handle: usize, chunk: *mut MmckInfo, flags: u32) -> u32 {
    if chunk.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    with_mmio(
        handle,
        |e| e,
        |stream| {
            let mut ck = chunk.read_unaligned();
            match flags {
                MMIO_FINDRIFF => ck.ckid = FOURCC_RIFF, // MMIO_CREATERIFF
                MMIO_FINDLIST => ck.ckid = FOURCC_LIST, // MMIO_CREATELIST
                0 => {}
                _ => return MMSYSERR_INVALPARAM,
            }
            let old = stream.pos();
            let bytes = if matches!(ck.ckid, FOURCC_RIFF | FOURCC_LIST) { 12 } else { 8 };
            if stream.memory() && old + bytes > stream.end_write {
                return MMIOERR_CANNOTWRITE;
            }
            ck.dw_data_offset = (old + 8) as u32;
            ck.dw_flags = MMIO_DIRTY;
            // The packed MMCKINFO starts with the exact little-endian RIFF header.
            if stream.write_from(std::ptr::addr_of!(ck).cast(), bytes) != Ok(bytes) {
                let _ = stream.seek_to(old);
                return MMIOERR_CANNOTWRITE;
            }
            chunk.write_unaligned(ck);
            0
        },
    )
}

pub unsafe extern "win64" fn mmioAscend(handle: usize, chunk: *mut MmckInfo, _flags: u32) -> u32 {
    if chunk.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    with_mmio(
        handle,
        |e| e,
        |stream| {
            let mut ck = chunk.read_unaligned();
            let start = ck.dw_data_offset as usize;
            let dirty = ck.dw_flags & MMIO_DIRTY != 0;
            if dirty {
                let old = stream.pos();
                if start < 8 || old < start || !stream.writable() {
                    return MMIOERR_CANNOTWRITE;
                }
                let size = (old - start) as u32;
                if size & 1 != 0 && stream.write_from(&0, 1) != Ok(1) {
                    return MMIOERR_CANNOTWRITE;
                }
                if size != ck.cksize {
                    if stream.seek_to(start - 4).is_err() || stream.write_from(size.to_le_bytes().as_ptr(), 4) != Ok(4)
                    {
                        let _ = stream.seek_to(old);
                        return MMIOERR_CANNOTWRITE;
                    }
                    ck.cksize = size;
                }
                ck.dw_flags = 0;
            }
            let end = start + ck.cksize as usize + (ck.cksize & 1) as usize;
            if stream.seek_to(end).is_err() {
                return MMIOERR_CANNOTSEEK;
            }
            if dirty {
                chunk.write_unaligned(ck);
            }
            0
        },
    )
}

pub unsafe extern "win64" fn mmioSeek(handle: usize, offset: i32, origin: i32) -> i32 {
    with_mmio(
        handle,
        |_| -1,
        |stream| {
            if stream.proc.is_some() && (stream.buf.len == 0 || origin == MMIO_SEEK_END) {
                if !matches!(origin, MMIO_SEEK_SET | MMIO_SEEK_CUR | MMIO_SEEK_END) || stream.flush(false).is_err() {
                    return -1;
                }
                let position = stream.send(MMIOM_SEEK, offset as isize, origin as isize);
                if !(0..=i32::MAX as isize).contains(&position) {
                    return -1;
                }
                stream.disk_offset = position as usize;
                stream.empty_buffer();
                return position as i32;
            }
            // MMIO's SEEK_END uses a positive distance *back* from end.
            let target = match origin {
                MMIO_SEEK_SET => offset as i64,
                MMIO_SEEK_CUR => stream.pos() as i64 + offset as i64,
                MMIO_SEEK_END => match stream.len() {
                    Ok(len) => len as i64 - offset as i64,
                    Err(_) => return -1,
                },
                _ => return -1,
            };
            if !(0..=i32::MAX as i64).contains(&target) {
                return -1;
            }
            stream.seek_to(target as usize).map_or(-1, |pos| pos as i32)
        },
    )
}

pub unsafe extern "win64" fn mmioClose(handle: usize, flags: u32) -> u32 {
    with_mmio(
        handle,
        |e| e,
        |stream| {
            if let Err(e) = stream.flush(false) {
                return e;
            }
            stream.closed = true;
            if stream.proc.is_some() {
                return stream.send(MMIOM_CLOSE, flags as isize, 0) as u32;
            }
            if let Some(file) = stream.file {
                if flags & MMIO_FHOPEN == 0 && !crate::handles::close(file as HANDLE) {
                    return MMSYSERR_INVALHANDLE;
                }
            }
            0
        },
    )
}

// ---------------------------------------------------------------------------
// Multimedia Joystick API (`joyGetNumDevs`, `joyGetDevCapsA/W`, `joyGetPos`,
// `joyGetPosEx`, `joySetCapture`, `joyReleaseCapture`, `joyGetThreshold`,
// `joySetThreshold`, `joyConfigChanged`)
//
// Backed directly by live Apple `GameController` (`misc::xinput1_4`) and
// `IOHIDManager` (`misc::hid`) controller state.
// ---------------------------------------------------------------------------

const MMSYSERR_INVALPARAM: u32 = 11;

const JOYERR_NOERROR: u32 = 0;
const JOYERR_PARMS: u32 = 165;
const JOYERR_NOCANDO: u32 = 166;
const JOYERR_UNPLUGGED: u32 = 167;

const MAX_JOYSTICKS: usize = 16;
const MAX_CAPTURE_JOYSTICKS: usize = 2; // JOYSTICKID1 (0) and JOYSTICKID2 (1)

const JOY_PERIOD_MIN_MS: u32 = 10;
const JOY_PERIOD_MAX_MS: u32 = 1000;
const JOY_AXIS_CENTER: u32 = 32_768;
const JOY_AXIS_MAX: u32 = 65_535;
const JOY_DEADZONE_HALF: u32 = 1_638; // ~5% of half-range around center

const JOYCAPS_HASZ: u32 = 0x0001;
const JOYCAPS_HASR: u32 = 0x0002;
const JOYCAPS_HASU: u32 = 0x0004;
const JOYCAPS_HASV: u32 = 0x0008;
const JOYCAPS_HASPOV: u32 = 0x0010;
const JOYCAPS_POV4DIR: u32 = 0x0020;
const JOYCAPS_POVCTS: u32 = 0x0040;

const JOY_RETURNX: u32 = 0x0000_0001;
const JOY_RETURNY: u32 = 0x0000_0002;
const JOY_RETURNZ: u32 = 0x0000_0004;
const JOY_RETURNR: u32 = 0x0000_0008;
const JOY_RETURNU: u32 = 0x0000_0010;
const JOY_RETURNV: u32 = 0x0000_0020;
const JOY_RETURNPOV: u32 = 0x0000_0040;
const JOY_RETURNBUTTONS: u32 = 0x0000_0080;
const JOY_RETURNRAWDATA: u32 = 0x0000_0100;
const JOY_RETURNPOVCTS: u32 = 0x0000_0200;
const JOY_RETURNCENTERED: u32 = 0x0000_0400;
const JOY_USEDEADZONE: u32 = 0x0000_0800;

const JOY_POVCENTERED: u32 = 0x0000_FFFF;

const MM_JOY1MOVE: u32 = 0x03A0;
const MM_JOY1ZMOVE: u32 = 0x03A2;
const MM_JOY1BUTTONDOWN: u32 = 0x03B5;
const MM_JOY1BUTTONUP: u32 = 0x03B7;

/// Win64 `JOYINFO` (`joystickapi.h` under `#include <pshpack1.h>`, 16 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct JoyInfo {
    pub w_xpos: u32,
    pub w_ypos: u32,
    pub w_zpos: u32,
    pub w_buttons: u32,
}
const _: () = assert!(std::mem::size_of::<JoyInfo>() == 16);

/// Win64 `JOYINFOEX` (`joystickapi.h` under `#include <pshpack1.h>`, 52 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct JoyInfoEx {
    pub dw_size: u32,
    pub dw_flags: u32,
    pub dw_xpos: u32,
    pub dw_ypos: u32,
    pub dw_zpos: u32,
    pub dw_rpos: u32,
    pub dw_upos: u32,
    pub dw_vpos: u32,
    pub dw_buttons: u32,
    pub dw_button_number: u32,
    pub dw_pov: u32,
    pub dw_reserved1: u32,
    pub dw_reserved2: u32,
}
const _: () = assert!(std::mem::size_of::<JoyInfoEx>() == 52);
const _: () = assert!(std::mem::offset_of!(JoyInfoEx, dw_buttons) == 32);
const _: () = assert!(std::mem::offset_of!(JoyInfoEx, dw_pov) == 40);

/// Win64 `JOYCAPSA` (`joystickapi.h` under `#include <pshpack1.h>`, 404 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JoyCapsA {
    pub w_mid: u16,
    pub w_pid: u16,
    pub sz_pname: [u8; 32],
    pub w_xmin: u32,
    pub w_xmax: u32,
    pub w_ymin: u32,
    pub w_ymax: u32,
    pub w_zmin: u32,
    pub w_zmax: u32,
    pub w_num_buttons: u32,
    pub w_period_min: u32,
    pub w_period_max: u32,
    pub w_rmin: u32,
    pub w_rmax: u32,
    pub w_umin: u32,
    pub w_umax: u32,
    pub w_vmin: u32,
    pub w_vmax: u32,
    pub w_caps: u32,
    pub w_max_axes: u32,
    pub w_num_axes: u32,
    pub w_max_buttons: u32,
    pub sz_reg_key: [u8; 32],
    pub sz_oem_vxd: [u8; 260],
}
const _: () = assert!(std::mem::size_of::<JoyCapsA>() == 404);
const _: () = assert!(std::mem::offset_of!(JoyCapsA, w_xmin) == 36);
const _: () = assert!(std::mem::offset_of!(JoyCapsA, w_caps) == 96);
const _: () = assert!(std::mem::offset_of!(JoyCapsA, sz_reg_key) == 112);
const _: () = assert!(std::mem::offset_of!(JoyCapsA, sz_oem_vxd) == 144);

/// Win64 `JOYCAPS2A` (`joystickapi.h` under `#include <pshpack1.h>`, 452 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JoyCaps2A {
    pub base: JoyCapsA,
    pub manufacturer_guid: [u8; 16],
    pub product_guid: [u8; 16],
    pub name_guid: [u8; 16],
}
const _: () = assert!(std::mem::size_of::<JoyCaps2A>() == 452);

/// Win64 `JOYCAPSW` (`joystickapi.h` under `#include <pshpack1.h>`, 728 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JoyCapsW {
    pub w_mid: u16,
    pub w_pid: u16,
    pub sz_pname: [u16; 32],
    pub w_xmin: u32,
    pub w_xmax: u32,
    pub w_ymin: u32,
    pub w_ymax: u32,
    pub w_zmin: u32,
    pub w_zmax: u32,
    pub w_num_buttons: u32,
    pub w_period_min: u32,
    pub w_period_max: u32,
    pub w_rmin: u32,
    pub w_rmax: u32,
    pub w_umin: u32,
    pub w_umax: u32,
    pub w_vmin: u32,
    pub w_vmax: u32,
    pub w_caps: u32,
    pub w_max_axes: u32,
    pub w_num_axes: u32,
    pub w_max_buttons: u32,
    pub sz_reg_key: [u16; 32],
    pub sz_oem_vxd: [u16; 260],
}
const _: () = assert!(std::mem::size_of::<JoyCapsW>() == 728);
const _: () = assert!(std::mem::offset_of!(JoyCapsW, w_xmin) == 68);
const _: () = assert!(std::mem::offset_of!(JoyCapsW, w_caps) == 128);
const _: () = assert!(std::mem::offset_of!(JoyCapsW, sz_reg_key) == 144);
const _: () = assert!(std::mem::offset_of!(JoyCapsW, sz_oem_vxd) == 208);

/// Win64 `JOYCAPS2W` (`joystickapi.h` under `#include <pshpack1.h>`, 776 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JoyCaps2W {
    pub base: JoyCapsW,
    pub manufacturer_guid: [u8; 16],
    pub product_guid: [u8; 16],
    pub name_guid: [u8; 16],
}
const _: () = assert!(std::mem::size_of::<JoyCaps2W>() == 776);

#[derive(Clone, Debug)]
struct JoyDeviceCaps {
    mid: u16,
    pid: u16,
    name: String,
    has_z: bool,
    has_r: bool,
    has_u: bool,
    has_v: bool,
    has_pov: bool,
    pov_cts: bool,
    num_axes: u32,
    num_buttons: u32,
}

#[derive(Clone, Copy, Debug)]
struct JoySample {
    x: u32,
    y: u32,
    z: u32,
    r: u32,
    u: u32,
    v: u32,
    buttons: u32,
    pov: u32,
}

impl Default for JoySample {
    fn default() -> Self {
        Self {
            x: JOY_AXIS_CENTER,
            y: JOY_AXIS_CENTER,
            z: JOY_AXIS_CENTER,
            r: JOY_AXIS_CENTER,
            u: JOY_AXIS_CENTER,
            v: JOY_AXIS_CENTER,
            buttons: 0,
            pov: JOY_POVCENTERED,
        }
    }
}

fn ensure_joy_backends_started() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        crate::macos::gamepad::start();
        crate::misc::hid::ensure_started();
    });
}

fn scale_i16_to_joy_axis(v: i16, invert: bool) -> u32 {
    let mut norm = if v < 0 {
        (v as f64) / 32_768.0
    } else {
        (v as f64) / 32_767.0
    };
    if invert {
        norm = -norm;
    }
    ((norm + 1.0) * 0.5 * (JOY_AXIS_MAX as f64))
        .round()
        .clamp(0.0, JOY_AXIS_MAX as f64) as u32
}

fn apply_joy_deadzone(val: u32) -> u32 {
    let diff = val.abs_diff(JOY_AXIS_CENTER);
    if diff <= JOY_DEADZONE_HALF {
        return JOY_AXIS_CENTER;
    }
    if val < JOY_AXIS_CENTER {
        let usable = (JOY_AXIS_CENTER - JOY_DEADZONE_HALF) as f64;
        let scaled = (val as f64) / usable * (JOY_AXIS_CENTER as f64);
        scaled.round().clamp(0.0, JOY_AXIS_CENTER as f64) as u32
    } else {
        let lo = JOY_AXIS_CENTER + JOY_DEADZONE_HALF;
        let usable = (JOY_AXIS_MAX - lo) as f64;
        let scaled = (JOY_AXIS_CENTER as f64)
            + ((val - lo) as f64) / usable * ((JOY_AXIS_MAX - JOY_AXIS_CENTER) as f64);
        scaled.round().clamp(JOY_AXIS_CENTER as f64, JOY_AXIS_MAX as f64) as u32
    }
}

/// Quantize a continuous POV angle (hundredths of a degree, `0..36_000`) to one of the four
/// cardinal WinMM POV constants (`JOY_POVFORWARD=0`, `JOY_POVRIGHT=9000`,
/// `JOY_POVBACKWARD=18000`, `JOY_POVLEFT=27000`), preserving `JOY_POVCENTERED`.
fn quantize_pov_4dir(pov: u32) -> u32 {
    if pov >= 36_000 {
        return JOY_POVCENTERED;
    }
    (((pov + 4_500) / 9_000) % 4) * 9_000
}

fn xinput_dpad_to_joy_pov(buttons: u16) -> u32 {
    use crate::misc::xinput1_4::btn;
    let up = (buttons & btn::DPAD_UP) != 0;
    let down = (buttons & btn::DPAD_DOWN) != 0;
    let left = (buttons & btn::DPAD_LEFT) != 0;
    let right = (buttons & btn::DPAD_RIGHT) != 0;
    let u = up && !down;
    let d = down && !up;
    let l = left && !right;
    let r = right && !left;
    match (u, d, l, r) {
        (true, false, false, false) => 0,
        (true, false, false, true) => 4_500,
        (false, false, false, true) => 9_000,
        (false, true, false, true) => 13_500,
        (false, true, false, false) => 18_000,
        (false, true, true, false) => 22_500,
        (false, false, true, false) => 27_000,
        (true, false, true, false) => 31_500,
        _ => JOY_POVCENTERED,
    }
}

fn xinput_to_joy(
    slot: usize,
    info: &crate::misc::xinput1_4::DeviceInfo,
    pad: &crate::misc::xinput1_4::Gamepad,
) -> (JoyDeviceCaps, JoySample) {
    use crate::misc::xinput1_4::btn;
    let name = if info.name.is_empty() {
        format!("GameController Gamepad {}", slot + 1)
    } else {
        info.name.clone()
    };
    let caps = JoyDeviceCaps {
        mid: 0x045E, // Microsoft Xbox-compatible gamepad
        pid: 0x028E,
        name,
        has_z: true,
        has_r: true,
        has_u: true,
        has_v: false,
        has_pov: true,
        pov_cts: true,
        num_axes: 5,
        num_buttons: 11,
    };
    let mut buttons = 0u32;
    for (idx, mask) in [
        btn::A,
        btn::B,
        btn::X,
        btn::Y,
        btn::LEFT_SHOULDER,
        btn::RIGHT_SHOULDER,
        btn::BACK,
        btn::START,
        btn::LEFT_THUMB,
        btn::RIGHT_THUMB,
        btn::GUIDE,
    ]
    .iter()
    .enumerate()
    {
        if (pad.buttons & *mask) != 0 {
            buttons |= 1u32 << idx;
        }
    }
    let z_norm = ((pad.left_trigger as f64) - (pad.right_trigger as f64)) / 255.0;
    let z = ((z_norm + 1.0) * 0.5 * (JOY_AXIS_MAX as f64))
        .round()
        .clamp(0.0, JOY_AXIS_MAX as f64) as u32;
    let sample = JoySample {
        x: scale_i16_to_joy_axis(pad.thumb_lx, false),
        y: scale_i16_to_joy_axis(pad.thumb_ly, true),
        z,
        r: scale_i16_to_joy_axis(pad.thumb_ry, true),
        u: scale_i16_to_joy_axis(pad.thumb_rx, false),
        v: 0,
        buttons,
        pov: xinput_dpad_to_joy_pov(pad.buttons),
    };
    (caps, sample)
}

fn scale_hid_axis_to_joy(raw: i64, lmin: i32, lmax: i32) -> u32 {
    if lmax <= lmin {
        return JOY_AXIS_CENTER;
    }
    let lo = lmin as i64;
    let hi = lmax as i64;
    let clamped = raw.clamp(lo, hi);
    let frac = ((clamped - lo) as f64) / ((hi - lo) as f64);
    (frac * (JOY_AXIS_MAX as f64))
        .round()
        .clamp(0.0, JOY_AXIS_MAX as f64) as u32
}

fn scale_hid_hat_to_joy_pov(raw: i64, cap: &crate::misc::hid::parse::ValueCap) -> u32 {
    let lo = cap.logical_min as i64;
    let hi = cap.logical_max as i64;
    if hi < lo || raw < lo || raw > hi {
        return JOY_POVCENTERED;
    }
    let idx = raw - lo;
    let span = (hi - lo).max(1);
    if cap.physical_max > cap.physical_min && cap.physical_max <= 360 {
        let deg = (cap.physical_min as f64)
            + (idx as f64) * ((cap.physical_max - cap.physical_min) as f64) / (span as f64);
        ((deg * 100.0).round() as i64).rem_euclid(36_000) as u32
    } else {
        let steps = hi - lo + 1;
        ((idx * 36_000 / steps) % 36_000) as u32
    }
}

fn hid_to_joy(dev: &crate::misc::hid::Device) -> (JoyDeviceCaps, JoySample) {
    use crate::misc::hid::{self, parse::HIDP_INPUT};

    #[derive(Clone, Copy)]
    struct HidAxis<'a> {
        cap: &'a hid::parse::ValueCap,
        elem_idx: usize,
    }

    let in_vals = &dev.caps.values[HIDP_INPUT];
    let mut used: Vec<(*const hid::parse::ValueCap, usize)> = Vec::new();
    let mut claim_usage = |page: u16, usage: u16| -> Option<HidAxis<'_>> {
        for v in in_vals {
            if v.usage_page == page && usage >= v.usage_min && usage <= v.usage_max {
                let elem_idx = if v.is_range {
                    (usage - v.usage_min) as usize
                } else {
                    0
                };
                let key = (v as *const _, elem_idx);
                if !used.contains(&key) {
                    used.push(key);
                    return Some(HidAxis { cap: v, elem_idx });
                }
            }
        }
        None
    };

    // Standard WinMM / HID Generic Desktop (0x01) direct axis bindings, with
    // Wheel (0x38) as Z fallback and Simulation Rudder (0x02/0xBA) as R fallback.
    let axis_x = claim_usage(0x01, 0x30);
    let axis_y = claim_usage(0x01, 0x31);
    let mut axis_z = claim_usage(0x01, 0x32).or_else(|| claim_usage(0x01, 0x38));
    let mut axis_r = claim_usage(0x01, 0x35).or_else(|| claim_usage(0x02, 0xBA));
    let mut axis_u = claim_usage(0x01, 0x33);
    let mut axis_v = claim_usage(0x01, 0x34);
    let axis_hat = claim_usage(0x01, 0x39);

    // Map remaining Generic Desktop Slider (0x36), Dial (0x37), Wheel (0x38), and
    // Simulation Controls (0x02) Throttle (0xBB) / Rudder (0xBA) controls into any
    // still-available WinMM axis slots (Z -> U -> V -> R).
    let mut extras: Vec<HidAxis<'_>> = Vec::new();
    for v in in_vals {
        let is_fallback_usage = |page: u16, usage: u16| -> bool {
            (page == 0x01 && matches!(usage, 0x36 | 0x37 | 0x38))
                || (page == 0x02 && matches!(usage, 0xBA | 0xBB))
        };
        if v.is_range {
            for u in v.usage_min..=v.usage_max {
                if is_fallback_usage(v.usage_page, u) {
                    let elem_idx = (u - v.usage_min) as usize;
                    let key = (v as *const _, elem_idx);
                    if !used.contains(&key) {
                        used.push(key);
                        extras.push(HidAxis { cap: v, elem_idx });
                    }
                }
            }
        } else if is_fallback_usage(v.usage_page, v.usage_min) {
            let count = (v.report_count as usize).max(1);
            for elem_idx in 0..count {
                let key = (v as *const _, elem_idx);
                if !used.contains(&key) {
                    used.push(key);
                    extras.push(HidAxis { cap: v, elem_idx });
                }
            }
        }
    }
    for extra in extras {
        if axis_z.is_none() {
            axis_z = Some(extra);
        } else if axis_u.is_none() {
            axis_u = Some(extra);
        } else if axis_v.is_none() {
            axis_v = Some(extra);
        } else if axis_r.is_none() {
            axis_r = Some(extra);
        } else {
            break;
        }
    }

    let mut num_buttons = 0u32;
    for b in &dev.caps.buttons[HIDP_INPUT] {
        if b.usage_page == 0x09 {
            let max_u = if b.is_range { b.usage_max } else { b.usage_min };
            num_buttons = num_buttons.max((max_u as u32).min(32));
        }
    }
    let num_axes = [
        axis_x.is_some(),
        axis_y.is_some(),
        axis_z.is_some(),
        axis_r.is_some(),
        axis_u.is_some(),
        axis_v.is_some(),
    ]
    .into_iter()
    .filter(|&present| present)
    .count()
    .max(2) as u32;
    let pov_cts = axis_hat
        .is_some_and(|h| (h.cap.logical_max as i64 - h.cap.logical_min as i64 + 1) >= 8);
    let name = dev
        .desc
        .product
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("HID Game Controller")
        .to_string();

    let caps = JoyDeviceCaps {
        mid: dev.desc.vendor_id,
        pid: dev.desc.product_id,
        name,
        has_z: axis_z.is_some(),
        has_r: axis_r.is_some(),
        has_u: axis_u.is_some(),
        has_v: axis_v.is_some(),
        has_pov: axis_hat.is_some(),
        pov_cts,
        num_axes,
        num_buttons,
    };

    let reports = dev.last_input_reports_snapshot();
    let read_axis = |axis: Option<HidAxis<'_>>, present: bool| -> u32 {
        if !present {
            return 0;
        }
        let Some(a) = axis else {
            return JOY_AXIS_CENTER;
        };
        let Some(rep) = reports.get(&a.cap.report_id) else {
            return JOY_AXIS_CENTER;
        };
        match hid::extract_input_value_at(a.cap, a.elem_idx, rep) {
            Some(v) => scale_hid_axis_to_joy(v, a.cap.logical_min, a.cap.logical_max),
            None => JOY_AXIS_CENTER,
        }
    };
    let pov = match axis_hat {
        Some(h) => reports
            .get(&h.cap.report_id)
            .and_then(|rep| hid::extract_input_value_at(h.cap, h.elem_idx, rep))
            .map_or(JOY_POVCENTERED, |raw| scale_hid_hat_to_joy_pov(raw, h.cap)),
        None => JOY_POVCENTERED,
    };
    let sample = JoySample {
        x: read_axis(axis_x, true),
        y: read_axis(axis_y, true),
        z: read_axis(axis_z, caps.has_z),
        r: read_axis(axis_r, caps.has_r),
        u: read_axis(axis_u, caps.has_u),
        v: read_axis(axis_v, caps.has_v),
        buttons: hid::extract_input_buttons_mask(&dev.caps, &reports),
        pov,
    };
    (caps, sample)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JoyBinding {
    XInput(usize),
    Hid(u32),
}

fn joy_slots() -> &'static Mutex<[Option<JoyBinding>; MAX_JOYSTICKS]> {
    static SLOTS: OnceLock<Mutex<[Option<JoyBinding>; MAX_JOYSTICKS]>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new([None; MAX_JOYSTICKS]))
}

/// True when `dev` is a non-Sony HID controller supported by `GameController.framework`
/// (`+[GCController supportsHIDDevice:]` / `GCSyntheticDevice`) and therefore eligible to be
/// represented by a connected physical `xinput1_4` slot (up to `XUSER_MAX_COUNT`).
///
/// Sony (`0x054C`) DualSense / DualShock controllers are intentionally excluded from XInput
/// by `macos::gamepad::hid_owned` whenever exposed through `misc::hid`, so WinMM always
/// serves them from `misc::hid`.
fn is_gc_non_sony_hid(dev: &crate::misc::hid::Device) -> bool {
    dev.desc.gc_supported && dev.desc.vendor_id != 0x054C
}

fn snapshot_live_joysticks() -> (
    [Option<(crate::misc::xinput1_4::DeviceInfo, crate::misc::xinput1_4::Gamepad)>;
        crate::misc::xinput1_4::XUSER_MAX_COUNT],
    usize,
    Vec<std::sync::Arc<crate::misc::hid::Device>>,
) {
    let xinput_live = std::array::from_fn(crate::misc::xinput1_4::slot_info);
    let xinput_phys_count = crate::misc::xinput1_4::physical_slot_count();
    let hid_candidates = crate::misc::hid::devices()
        .into_iter()
        .filter(|dev| {
            dev.connected()
                && dev.caps.usage_page == 0x01
                && matches!(dev.caps.usage, 0x04 | 0x05 | 0x08)
        })
        .collect();
    (xinput_live, xinput_phys_count, hid_candidates)
}

/// Reconcile persistent WinMM joystick ID bindings (`0..MAX_JOYSTICKS`) against live
/// `xinput1_4` and `misc::hid` devices without compacting or displacing already-bound IDs.
///
/// Only as many non-Sony `gc_supported` HID devices as there are actually connected physical
/// XInput slots (`xinput_phys_count`, max 4) are suppressed as duplicates; any additional
/// `gc_supported` controllers beyond the 4-slot XInput cap remain exposed through HID.
fn reconcile_joy_slots(
    xinput_live: &[Option<(crate::misc::xinput1_4::DeviceInfo, crate::misc::xinput1_4::Gamepad)>;
        crate::misc::xinput1_4::XUSER_MAX_COUNT],
    xinput_phys_count: usize,
    hid_candidates: &[std::sync::Arc<crate::misc::hid::Device>],
    query_idx: Option<usize>,
) -> Option<JoyBinding> {
    let mut slots = joy_slots().lock().unwrap();

    // Determine which non-Sony `gc_supported` HID devices are already backed by an active
    // physical XInput slot. Prefer suppressing unbound devices first so already-bound
    // overflow (>4) HID controllers keep their WinMM IDs across unrelated hotplug events.
    let gc_non_sony_insts: Vec<u32> = hid_candidates
        .iter()
        .filter(|d| is_gc_non_sony_hid(d))
        .map(|d| d.inst)
        .collect();
    let suppress_target = xinput_phys_count.min(gc_non_sony_insts.len());
    let mut suppressed_insts: Vec<u32> = Vec::with_capacity(suppress_target);
    if suppress_target > 0 {
        for &inst in &gc_non_sony_insts {
            if suppressed_insts.len() >= suppress_target {
                break;
            }
            if !slots.iter().any(|s| *s == Some(JoyBinding::Hid(inst))) {
                suppressed_insts.push(inst);
            }
        }
        if suppressed_insts.len() < suppress_target {
            for &inst in &gc_non_sony_insts {
                if suppressed_insts.len() >= suppress_target {
                    break;
                }
                if !suppressed_insts.contains(&inst) {
                    suppressed_insts.push(inst);
                }
            }
        }
    }

    let hid_eligible = |inst: u32| -> bool {
        !suppressed_insts.contains(&inst) && hid_candidates.iter().any(|d| d.inst == inst)
    };

    // 1. Evict disconnected or newly-claimed bindings in place; never shift surviving IDs.
    for entry in slots.iter_mut() {
        let alive = match *entry {
            None => false,
            Some(JoyBinding::XInput(xi)) => xinput_live.get(xi).is_some_and(Option::is_some),
            Some(JoyBinding::Hid(inst)) => hid_eligible(inst),
        };
        if !alive {
            *entry = None;
        }
    }

    // 2. Bind newly-connected XInput slots: prefer WinMM ID == XInput user index when free,
    //    otherwise pick the lowest free slot without displacing any existing HID binding.
    for (xi, item) in xinput_live.iter().enumerate() {
        if item.is_none() {
            continue;
        }
        let binding = JoyBinding::XInput(xi);
        if slots.iter().any(|s| *s == Some(binding)) {
            continue;
        }
        if slots[xi].is_none() {
            slots[xi] = Some(binding);
        } else if let Some(free) = slots.iter_mut().find(|s| s.is_none()) {
            *free = Some(binding);
        }
    }

    // 3. Bind newly-connected eligible HID controllers to the lowest free slots.
    for dev in hid_candidates {
        if suppressed_insts.contains(&dev.inst) {
            continue;
        }
        let binding = JoyBinding::Hid(dev.inst);
        if slots.iter().any(|s| *s == Some(binding)) {
            continue;
        }
        if let Some(free) = slots.iter_mut().find(|s| s.is_none()) {
            *free = Some(binding);
        }
    }

    query_idx.and_then(|idx| slots.get(idx).copied().flatten())
}

/// Update persistent WinMM joystick slot bindings on controller connect/disconnect without
/// eagerly starting native backends.
pub(crate) fn on_joy_topology_changed() {
    let (xinput_live, xinput_phys_count, hid_candidates) = snapshot_live_joysticks();
    let _ = reconcile_joy_slots(&xinput_live, xinput_phys_count, &hid_candidates, None);
}

/// Read the real connected joystick at WinMM slot `u_joy_id` (`0..MAX_JOYSTICKS`).
///
/// Combines `GameController` (`xinput1_4` slots `0..4`) with non-duplicated `IOHIDManager`
/// game controllers (`misc::hid`, such as Sony DualSense/DS4 pads hidden from XInput,
/// overflow controllers beyond the 4-slot XInput cap, or generic HID joysticks), keeping
/// each device's WinMM ID stable across hotplug events.
fn read_joystick(u_joy_id: u32) -> Option<(JoyDeviceCaps, JoySample)> {
    let idx = u_joy_id as usize;
    if idx >= MAX_JOYSTICKS {
        return None;
    }
    ensure_joy_backends_started();

    let (xinput_live, xinput_phys_count, hid_candidates) = snapshot_live_joysticks();
    let binding = reconcile_joy_slots(&xinput_live, xinput_phys_count, &hid_candidates, Some(idx))?;
    match binding {
        JoyBinding::XInput(xi) => {
            let (info, pad) = xinput_live[xi].as_ref()?;
            Some(xinput_to_joy(xi, info, pad))
        }
        JoyBinding::Hid(inst) => {
            let dev = hid_candidates.iter().find(|d| d.inst == inst)?;
            Some(hid_to_joy(dev))
        }
    }
}

fn copy_ansi_fixed<const N: usize>(s: &str) -> [u8; N] {
    let mut buf = [0u8; N];
    if N == 0 {
        return buf;
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(N - 1);
    buf[..n].copy_from_slice(&bytes[..n]);
    buf
}

fn copy_wide_fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    if N == 0 {
        return buf;
    }
    let mut len = 0usize;
    for unit in s.encode_utf16().take(N - 1) {
        buf[len] = unit;
        len += 1;
    }
    // Avoid leaving an unpaired trailing UTF-16 high surrogate.
    if len > 0 && (0xD800..=0xDBFF).contains(&buf[len - 1]) {
        buf[len - 1] = 0;
    }
    buf
}

fn pidvid_guid(mid: u16, pid: u16) -> [u8; 16] {
    let d1 = ((pid as u32) << 16) | (mid as u32);
    let b = d1.to_le_bytes();
    [b[0], b[1], b[2], b[3], 0, 0, 0, 0, 0, 0, b'P', b'I', b'D', b'V', b'I', b'D']
}

fn joy_caps_wcaps(c: &JoyDeviceCaps) -> u32 {
    let mut w = 0u32;
    if c.has_z {
        w |= JOYCAPS_HASZ;
    }
    if c.has_r {
        w |= JOYCAPS_HASR;
    }
    if c.has_u {
        w |= JOYCAPS_HASU;
    }
    if c.has_v {
        w |= JOYCAPS_HASV;
    }
    if c.has_pov {
        w |= JOYCAPS_HASPOV | JOYCAPS_POV4DIR;
        if c.pov_cts {
            w |= JOYCAPS_POVCTS;
        }
    }
    w
}

fn build_joy_caps_a(c: &JoyDeviceCaps) -> JoyCapsA {
    JoyCapsA {
        w_mid: c.mid,
        w_pid: c.pid,
        sz_pname: copy_ansi_fixed(&c.name),
        w_xmin: 0,
        w_xmax: JOY_AXIS_MAX,
        w_ymin: 0,
        w_ymax: JOY_AXIS_MAX,
        w_zmin: 0,
        w_zmax: if c.has_z { JOY_AXIS_MAX } else { 0 },
        w_num_buttons: c.num_buttons,
        w_period_min: JOY_PERIOD_MIN_MS,
        w_period_max: JOY_PERIOD_MAX_MS,
        w_rmin: 0,
        w_rmax: if c.has_r { JOY_AXIS_MAX } else { 0 },
        w_umin: 0,
        w_umax: if c.has_u { JOY_AXIS_MAX } else { 0 },
        w_vmin: 0,
        w_vmax: if c.has_v { JOY_AXIS_MAX } else { 0 },
        w_caps: joy_caps_wcaps(c),
        w_max_axes: 6,
        w_num_axes: c.num_axes,
        w_max_buttons: 32,
        sz_reg_key: copy_ansi_fixed("DINPUT.DLL"),
        sz_oem_vxd: [0u8; 260],
    }
}

fn build_joy_caps_w(c: &JoyDeviceCaps) -> JoyCapsW {
    JoyCapsW {
        w_mid: c.mid,
        w_pid: c.pid,
        sz_pname: copy_wide_fixed(&c.name),
        w_xmin: 0,
        w_xmax: JOY_AXIS_MAX,
        w_ymin: 0,
        w_ymax: JOY_AXIS_MAX,
        w_zmin: 0,
        w_zmax: if c.has_z { JOY_AXIS_MAX } else { 0 },
        w_num_buttons: c.num_buttons,
        w_period_min: JOY_PERIOD_MIN_MS,
        w_period_max: JOY_PERIOD_MAX_MS,
        w_rmin: 0,
        w_rmax: if c.has_r { JOY_AXIS_MAX } else { 0 },
        w_umin: 0,
        w_umax: if c.has_u { JOY_AXIS_MAX } else { 0 },
        w_vmin: 0,
        w_vmax: if c.has_v { JOY_AXIS_MAX } else { 0 },
        w_caps: joy_caps_wcaps(c),
        w_max_axes: 6,
        w_num_axes: c.num_axes,
        w_max_buttons: 32,
        sz_reg_key: copy_wide_fixed("DINPUT.DLL"),
        sz_oem_vxd: [0u16; 260],
    }
}

// ---------------------------------------------------------------------------
// Joystick threshold & window capture manager (`joySetCapture` polling thread)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct JoyCaptureSlot {
    hwnd: usize,
    period: Duration,
    changed_only: bool,
    next_due: Instant,
    last_x: u32,
    last_y: u32,
    last_z: u32,
    last_buttons: u32,
    generation: u64,
}

struct JoyManager {
    mu: Mutex<JoyManagerState>,
    cv: Condvar,
}

struct JoyManagerState {
    thresholds: [u32; MAX_JOYSTICKS],
    captures: [Option<JoyCaptureSlot>; MAX_CAPTURE_JOYSTICKS],
    next_gen: u64,
    thread_started: bool,
}

fn joy_manager() -> &'static JoyManager {
    static M: OnceLock<JoyManager> = OnceLock::new();
    M.get_or_init(|| JoyManager {
        mu: Mutex::new(JoyManagerState {
            thresholds: [0; MAX_JOYSTICKS],
            captures: [None, None],
            next_gen: 1,
            thread_started: false,
        }),
        cv: Condvar::new(),
    })
}

/// Release any active `joySetCapture` slots bound to `hwnd` (called from `DestroyWindow`).
pub(crate) fn forget_joy_capture_window(hwnd: usize) {
    let m = joy_manager();
    let mut st = m.mu.lock().unwrap();
    let mut changed = false;
    for slot in &mut st.captures {
        if slot.is_some_and(|c| c.hwnd == hwnd) {
            *slot = None;
            changed = true;
        }
    }
    if changed {
        m.cv.notify_all();
    }
}

/// Post an `MM_JOY*` window message to `hwnd`'s owner queue without touching the calling
/// host thread's TEB. Returns `false` if `hwnd` (or its owner queue) no longer exists.
fn post_joy_message(hwnd: usize, msg: u32, wparam: usize, lparam: isize) -> bool {
    let Some(w) = crate::user32::window::get(hwnd) else {
        return false;
    };
    let Some(q) = crate::user32::message::queue_of(w.tid) else {
        return false;
    };
    let time = (crate::kernel32::time::interrupt_time_100ns() / 10_000) as u32;
    let pt = crate::user32::cursor::cursor_pos();
    q.post(crate::user32::MSG {
        hwnd,
        message: msg,
        wparam,
        lparam,
        time,
        pt,
        l_private: 0,
    });
    true
}

fn joy_capture_poll_loop() {
    let m = joy_manager();
    loop {
        let due_batch: Vec<(usize, JoyCaptureSlot)> = {
            let mut st = m.mu.lock().unwrap();
            loop {
                let now = Instant::now();
                let mut ready = Vec::new();
                let mut earliest: Option<Instant> = None;
                for (id, slot_opt) in st.captures.iter().enumerate() {
                    if let Some(cap) = *slot_opt {
                        if cap.next_due <= now {
                            ready.push((id, cap));
                        } else {
                            earliest = Some(match earliest {
                                Some(e) => e.min(cap.next_due),
                                None => cap.next_due,
                            });
                        }
                    }
                }
                if !ready.is_empty() {
                    break ready;
                }
                match earliest {
                    None => st = m.cv.wait(st).unwrap(),
                    Some(wake_at) => {
                        let wait = wake_at.saturating_duration_since(now);
                        st = m.cv.wait_timeout(st, wait).unwrap().0;
                    }
                }
            }
        };

        let now = Instant::now();
        for (id, cap) in due_batch {
            // Read live device state outside `m.mu` so gamepad/HID locks stay strictly
            // independent of the capture manager mutex.
            let sample = if crate::user32::window::exists(cap.hwnd) {
                read_joystick(id as u32)
            } else {
                None
            };

            // Re-validate capture generation under `m.mu` before posting so neither
            // `joyReleaseCapture` nor `DestroyWindow` can observe stale messages after return.
            // Lock order is strictly `m.mu -> user32::{table, QUEUES, queue}` (leaf locks only).
            let mut st = m.mu.lock().unwrap();
            let threshold = st.thresholds[id];
            let Some(slot) = st.captures[id].as_mut() else {
                continue;
            };
            if slot.generation != cap.generation {
                continue;
            }
            let mut still_alive = crate::user32::window::exists(slot.hwnd);
            if still_alive {
                if let Some((caps, cur)) = sample {
                    let cur_btns = cur.buttons & 0xF;
                    let xy_lparam =
                        (((cur.x & 0xFFFF) | ((cur.y & 0xFFFF) << 16)) as u32) as usize as isize;
                    let z_lparam = (cur.z & 0xFFFF) as usize as isize;
                    let id_off = id as u32;

                    // Button press / release transitions (always delivered, even with fChanged=TRUE).
                    let changed_btns = (slot.last_buttons & 0xF) ^ cur_btns;
                    let pressed = changed_btns & cur_btns;
                    let released = changed_btns & !cur_btns;
                    if pressed != 0 && still_alive {
                        let wparam = (cur_btns | (pressed << 8)) as usize;
                        still_alive = post_joy_message(
                            slot.hwnd,
                            MM_JOY1BUTTONDOWN + id_off,
                            wparam,
                            xy_lparam,
                        );
                    }
                    if released != 0 && still_alive {
                        let wparam = (cur_btns | (released << 8)) as usize;
                        still_alive = post_joy_message(
                            slot.hwnd,
                            MM_JOY1BUTTONUP + id_off,
                            wparam,
                            xy_lparam,
                        );
                    }
                    slot.last_buttons = cur_btns;

                    // X/Y movement notification.
                    let dx = cur.x.abs_diff(slot.last_x);
                    let dy = cur.y.abs_diff(slot.last_y);
                    if still_alive && (!slot.changed_only || dx > threshold || dy > threshold) {
                        still_alive = post_joy_message(
                            slot.hwnd,
                            MM_JOY1MOVE + id_off,
                            cur_btns as usize,
                            xy_lparam,
                        );
                        slot.last_x = cur.x;
                        slot.last_y = cur.y;
                    }

                    // Z movement notification (when device has Z axis).
                    let dz = cur.z.abs_diff(slot.last_z);
                    if still_alive && caps.has_z && (!slot.changed_only || dz > threshold) {
                        still_alive = post_joy_message(
                            slot.hwnd,
                            MM_JOY1ZMOVE + id_off,
                            cur_btns as usize,
                            z_lparam,
                        );
                        slot.last_z = cur.z;
                    }
                }
            }
            if !still_alive {
                st.captures[id] = None;
            } else {
                slot.next_due = (slot.next_due + slot.period).max(now + Duration::from_millis(1));
            }
        }
    }
}

fn ensure_joy_capture_thread(st: &mut JoyManagerState) -> Result<(), std::io::Error> {
    if st.thread_started {
        return Ok(());
    }
    std::thread::Builder::new()
        .name("winmm-joy-capture".to_string())
        .spawn(joy_capture_poll_loop)?;
    st.thread_started = true;
    Ok(())
}

pub unsafe extern "win64" fn joyGetNumDevs() -> u32 {
    ensure_joy_backends_started();
    on_joy_topology_changed();
    MAX_JOYSTICKS as u32
}

pub unsafe extern "win64" fn joyGetDevCapsA(
    u_joy_id: usize,
    pjc: *mut JoyCapsA,
    cbjc: u32,
) -> u32 {
    if pjc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let sz_v1 = std::mem::size_of::<JoyCapsA>();
    let sz_v2 = std::mem::size_of::<JoyCaps2A>();
    let want_v2 = match cbjc as usize {
        n if n == sz_v1 => false,
        n if n == sz_v2 => true,
        _ => return MMSYSERR_INVALPARAM,
    };
    if u_joy_id == usize::MAX || u_joy_id == u32::MAX as usize {
        let mut base: JoyCapsA = std::mem::zeroed();
        base.sz_reg_key = copy_ansi_fixed("DINPUT.DLL");
        if want_v2 {
            let out = JoyCaps2A {
                base,
                manufacturer_guid: [0u8; 16],
                product_guid: [0u8; 16],
                name_guid: [0u8; 16],
            };
            (pjc as *mut JoyCaps2A).write_unaligned(out);
        } else {
            pjc.write_unaligned(base);
        }
        return JOYERR_NOERROR;
    }
    if u_joy_id >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    let Some((caps, _)) = read_joystick(u_joy_id as u32) else {
        return MMSYSERR_NODRIVER;
    };
    let base = build_joy_caps_a(&caps);
    if want_v2 {
        let out = JoyCaps2A {
            base,
            manufacturer_guid: [0u8; 16],
            product_guid: pidvid_guid(caps.mid, caps.pid),
            name_guid: [0u8; 16],
        };
        (pjc as *mut JoyCaps2A).write_unaligned(out);
    } else {
        pjc.write_unaligned(base);
    }
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyGetDevCapsW(
    u_joy_id: usize,
    pjc: *mut JoyCapsW,
    cbjc: u32,
) -> u32 {
    if pjc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let sz_v1 = std::mem::size_of::<JoyCapsW>();
    let sz_v2 = std::mem::size_of::<JoyCaps2W>();
    let want_v2 = match cbjc as usize {
        n if n == sz_v1 => false,
        n if n == sz_v2 => true,
        _ => return MMSYSERR_INVALPARAM,
    };
    if u_joy_id == usize::MAX || u_joy_id == u32::MAX as usize {
        let mut base: JoyCapsW = std::mem::zeroed();
        base.sz_reg_key = copy_wide_fixed("DINPUT.DLL");
        if want_v2 {
            let out = JoyCaps2W {
                base,
                manufacturer_guid: [0u8; 16],
                product_guid: [0u8; 16],
                name_guid: [0u8; 16],
            };
            (pjc as *mut JoyCaps2W).write_unaligned(out);
        } else {
            pjc.write_unaligned(base);
        }
        return JOYERR_NOERROR;
    }
    if u_joy_id >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    let Some((caps, _)) = read_joystick(u_joy_id as u32) else {
        return MMSYSERR_NODRIVER;
    };
    let base = build_joy_caps_w(&caps);
    if want_v2 {
        let out = JoyCaps2W {
            base,
            manufacturer_guid: [0u8; 16],
            product_guid: pidvid_guid(caps.mid, caps.pid),
            name_guid: [0u8; 16],
        };
        (pjc as *mut JoyCaps2W).write_unaligned(out);
    } else {
        pjc.write_unaligned(base);
    }
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyGetPos(u_joy_id: u32, pji: *mut JoyInfo) -> u32 {
    if pji.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (u_joy_id as usize) >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    let Some((caps, sample)) = read_joystick(u_joy_id) else {
        return JOYERR_UNPLUGGED;
    };
    pji.write_unaligned(JoyInfo {
        w_xpos: sample.x,
        w_ypos: sample.y,
        w_zpos: if caps.has_z { sample.z } else { 0 },
        w_buttons: sample.buttons,
    });
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyGetPosEx(u_joy_id: u32, pji: *mut JoyInfoEx) -> u32 {
    if pji.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let req = pji.read_unaligned();
    if req.dw_size != std::mem::size_of::<JoyInfoEx>() as u32 {
        return JOYERR_PARMS;
    }
    if (u_joy_id as usize) >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    let Some((caps, sample)) = read_joystick(u_joy_id) else {
        return JOYERR_UNPLUGGED;
    };

    let req_flags = req.dw_flags;
    let use_deadzone = (req_flags & JOY_USEDEADZONE) != 0 && (req_flags & JOY_RETURNRAWDATA) == 0;
    let axis = |v: u32| if use_deadzone { apply_joy_deadzone(v) } else { v };

    let mut out = JoyInfoEx {
        dw_size: req.dw_size,
        dw_flags: req_flags & (JOY_RETURNRAWDATA | JOY_RETURNCENTERED | JOY_USEDEADZONE),
        ..Default::default()
    };

    if (req_flags & JOY_RETURNX) != 0 {
        out.dw_xpos = axis(sample.x);
        out.dw_flags |= JOY_RETURNX;
    }
    if (req_flags & JOY_RETURNY) != 0 {
        out.dw_ypos = axis(sample.y);
        out.dw_flags |= JOY_RETURNY;
    }
    if (req_flags & JOY_RETURNZ) != 0 && caps.has_z {
        out.dw_zpos = axis(sample.z);
        out.dw_flags |= JOY_RETURNZ;
    }
    if (req_flags & JOY_RETURNR) != 0 && caps.has_r {
        out.dw_rpos = axis(sample.r);
        out.dw_flags |= JOY_RETURNR;
    }
    if (req_flags & JOY_RETURNU) != 0 && caps.has_u {
        out.dw_upos = axis(sample.u);
        out.dw_flags |= JOY_RETURNU;
    }
    if (req_flags & JOY_RETURNV) != 0 && caps.has_v {
        out.dw_vpos = axis(sample.v);
        out.dw_flags |= JOY_RETURNV;
    }
    if (req_flags & (JOY_RETURNPOV | JOY_RETURNPOVCTS)) != 0 {
        if caps.has_pov {
            let want_cts = (req_flags & JOY_RETURNPOVCTS) != 0 && caps.pov_cts;
            out.dw_pov = if want_cts {
                sample.pov
            } else {
                quantize_pov_4dir(sample.pov)
            };
            if (req_flags & JOY_RETURNPOV) != 0 {
                out.dw_flags |= JOY_RETURNPOV;
            }
            if want_cts {
                out.dw_flags |= JOY_RETURNPOVCTS;
            }
        } else {
            out.dw_pov = JOY_POVCENTERED;
        }
    }
    if (req_flags & JOY_RETURNBUTTONS) != 0 {
        out.dw_buttons = sample.buttons;
        // Matches real Windows winmm.dll (DINPUT.DLL driver) and Wine dlls/winmm/joystick.c:
        // dwButtonNumber reports the count of currently pressed buttons (popcount of dwButtons),
        // while callers inspecting individual button indices use the dwButtons bitmask.
        out.dw_button_number = sample.buttons.count_ones();
        out.dw_flags |= JOY_RETURNBUTTONS;
    }

    pji.write_unaligned(out);
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joySetCapture(
    hwnd: HWND,
    u_joy_id: u32,
    u_period: u32,
    f_changed: BOOL,
) -> u32 {
    let hwnd_u = hwnd as usize;
    if hwnd_u == 0 || !crate::user32::window::exists(hwnd_u) {
        return JOYERR_PARMS;
    }
    if (u_joy_id as usize) >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    let Some((_caps, initial)) = read_joystick(u_joy_id) else {
        return JOYERR_UNPLUGGED;
    };
    let id = u_joy_id as usize;
    // Win32 only defines MM_JOY1* and MM_JOY2* capture window messages (slots 0..2).
    if id >= MAX_CAPTURE_JOYSTICKS {
        return JOYERR_NOCANDO;
    }

    let period_ms = u_period.clamp(JOY_PERIOD_MIN_MS, JOY_PERIOD_MAX_MS);
    let period = Duration::from_millis(period_ms as u64);

    let m = joy_manager();
    let mut st = m.mu.lock().unwrap();
    if let Some(existing) = st.captures[id] {
        if crate::user32::window::exists(existing.hwnd) {
            return JOYERR_NOCANDO;
        }
        st.captures[id] = None;
    }
    if let Err(e) = ensure_joy_capture_thread(&mut st) {
        log::error!("winmm: joySetCapture polling thread spawn failed: {e}");
        return JOYERR_NOCANDO;
    }
    let gen = st.next_gen;
    st.next_gen = st.next_gen.wrapping_add(1).max(1);
    st.captures[id] = Some(JoyCaptureSlot {
        hwnd: hwnd_u,
        period,
        changed_only: f_changed != 0,
        next_due: Instant::now() + period,
        last_x: initial.x,
        last_y: initial.y,
        last_z: initial.z,
        last_buttons: initial.buttons & 0xF,
        generation: gen,
    });
    m.cv.notify_all();
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyReleaseCapture(u_joy_id: u32) -> u32 {
    let id = u_joy_id as usize;
    if id >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    if id < MAX_CAPTURE_JOYSTICKS {
        let m = joy_manager();
        let mut st = m.mu.lock().unwrap();
        if st.captures[id].take().is_some() {
            m.cv.notify_all();
        }
    }
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyGetThreshold(u_joy_id: u32, pu_threshold: *mut u32) -> u32 {
    if pu_threshold.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let id = u_joy_id as usize;
    if id >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    if read_joystick(u_joy_id).is_none() {
        return JOYERR_UNPLUGGED;
    }
    let val = joy_manager().mu.lock().unwrap().thresholds[id];
    pu_threshold.write_unaligned(val);
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joySetThreshold(u_joy_id: u32, u_threshold: u32) -> u32 {
    let id = u_joy_id as usize;
    if id >= MAX_JOYSTICKS {
        return JOYERR_PARMS;
    }
    if read_joystick(u_joy_id).is_none() {
        return JOYERR_UNPLUGGED;
    }
    joy_manager().mu.lock().unwrap().thresholds[id] = u_threshold;
    JOYERR_NOERROR
}

pub unsafe extern "win64" fn joyConfigChanged(dw_flags: u32) -> u32 {
    if dw_flags != 0 {
        return JOYERR_PARMS;
    }
    ensure_joy_backends_started();
    on_joy_topology_changed();
    JOYERR_NOERROR
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};

    fn wave_test_backend() -> crate::audio::AudioTestGuard {
        let guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(backend::Backend::Null));
        backend::force_output_devices(Some(vec![backend::null_device()]));
        backend::force_input_devices(Some(vec![backend::null_capture_device()]));
        guard
    }

    // Header storage and PCM data must outlive the stream even on a failed assertion.
    struct TestWave(usize, bool);

    impl Drop for TestWave {
        fn drop(&mut self) {
            unsafe {
                wave_reset(self.0, self.1);
                wave_close(self.0, self.1);
            }
        }
    }

    fn wave_test_pcm(bits: u16) -> [u8; 17] {
        let mut fmt = [0u8; 17]; // unaligned, no cbSize
        fmt[1..3].copy_from_slice(&1u16.to_le_bytes());
        fmt[3..5].copy_from_slice(&1u16.to_le_bytes());
        fmt[5..9].copy_from_slice(&48000u32.to_le_bytes());
        fmt[9..13].copy_from_slice(&(48000 * u32::from(bits / 8)).to_le_bytes());
        fmt[13..15].copy_from_slice(&(bits / 8).to_le_bytes());
        fmt[15..17].copy_from_slice(&bits.to_le_bytes());
        fmt
    }

    fn wave_test_buffer(storage: &mut [u8; 50], samples: &mut [u8], flags: u32, loops: u32) -> *mut u8 {
        storage[1..9].copy_from_slice(&(samples.as_mut_ptr() as usize).to_le_bytes());
        storage[9..13].copy_from_slice(&(samples.len() as u32).to_le_bytes());
        storage[25..29].copy_from_slice(&flags.to_le_bytes());
        storage[29..33].copy_from_slice(&loops.to_le_bytes());
        storage[1..].as_mut_ptr()
    }

    #[test]
    fn winmm_wave_caps_queries_and_registration() {
        let _audio = wave_test_backend();
        unsafe {
            let caps: unsafe extern "win64" fn(usize, *mut u8, u32) -> u32 = waveInGetDevCapsW;
            let pos: unsafe extern "win64" fn(usize, *mut u8, u32) -> u32 = waveInGetPosition;
            let input_id: unsafe extern "win64" fn(usize, *mut u32) -> u32 = waveInGetID;
            let output_id: unsafe extern "win64" fn(usize, *mut u32) -> u32 = waveOutGetID;
            let stop: unsafe extern "win64" fn(usize) -> u32 = waveInStop;
            let cancel: unsafe extern "win64" fn(usize) -> u32 = waveOutBreakLoop;
            let pitch: unsafe extern "win64" fn(usize, *mut u32) -> u32 = waveOutGetPitch;
            let set_pitch: unsafe extern "win64" fn(usize, u32) -> u32 = waveOutSetPitch;
            let rate: unsafe extern "win64" fn(usize, *mut u32) -> u32 = waveOutGetPlaybackRate;
            let set_rate: unsafe extern "win64" fn(usize, u32) -> u32 = waveOutSetPlaybackRate;
            for (name, ptr) in [
                ("waveInGetDevCapsW", caps as *const ()),
                ("waveInGetPosition", pos as *const ()),
                ("waveInGetID", input_id as *const ()),
                ("waveOutGetID", output_id as *const ()),
                ("waveInStop", stop as *const ()),
                ("waveOutBreakLoop", cancel as *const ()),
                ("waveOutGetPitch", pitch as *const ()),
                ("waveOutSetPitch", set_pitch as *const ()),
                ("waveOutGetPlaybackRate", rate as *const ()),
                ("waveOutSetPlaybackRate", set_rate as *const ()),
            ] {
                assert_eq!(crate::lookup("winmm.dll", name), Some(ptr), "{name}");
            }
            assert_eq!((waveOutGetNumDevs(), waveInGetNumDevs()), (1, 1));
            let mut raw = [0xa5u8; 130];
            let dst = raw.as_mut_ptr().add(1);
            assert_eq!(caps(0, std::ptr::null_mut(), 80), MMSYSERR_INVALPARAM);
            assert_eq!(caps(1, dst, 80), MMSYSERR_BADDEVICEID);
            assert_eq!(caps(0, dst, 4), 0);
            assert_eq!(&raw[..6], &[0xa5, 0xff, 0, 0xff, 0, 0xa5]);
            assert_eq!(caps(0, dst, 128), 0);
            assert_eq!(dst.add(72).cast::<u32>().read_unaligned(), 0x000f_ffff);
            assert_eq!(dst.add(76).cast::<u16>().read_unaligned(), 2);
            assert_eq!(raw[81], 0xa5);
            assert!(crate::strings::from_wide(dst.add(8).cast()).starts_with("Microphone"));
            assert_eq!(waveOutGetDevCapsA(usize::MAX, dst, 52), 0);
            assert_eq!(dst.add(40).cast::<u32>().read_unaligned(), u32::MAX);
            assert_eq!(dst.add(48).cast::<u32>().read_unaligned(), 0x2f);
            assert_eq!(waveInMessage(0, 0x812, dst as usize, 0), 0);
            let n = dst.cast::<usize>().read_unaligned();
            assert!(n < 128 && n > 2);
            assert_eq!(waveInMessage(0, 0x811, dst as usize, n - 1), MMSYSERR_ERROR);
            assert_eq!(waveInMessage(0, 0x811, dst as usize, n), 0);
            assert_eq!(
                crate::strings::from_wide(dst.cast()),
                Endpoint::new_capture(backend::null_capture_device()).id
            );
            assert_eq!(waveOutMessage(0, 0x2015, 0, 0), MMSYSERR_INVALPARAM);
            assert_eq!(waveOutMessage(0, 0x2015, dst as usize, dst.add(4) as usize), 0);
            assert_eq!(dst.cast::<u64>().read_unaligned(), 0);
            let fmt = wave_test_pcm(16);
            let mut handle = 0x9876_1234_5678usize;
            assert_eq!(
                waveOutOpen(&mut handle, WAVE_MAPPER, fmt.as_ptr().add(1), 0, 0, WAVE_FORMAT_QUERY),
                0
            );
            assert_eq!(handle, 0x9876_1234_5678);
            assert_eq!(waveInOpen(std::ptr::null_mut(), 0, fmt.as_ptr().add(1), 0, 0, 1), 0);
            assert_eq!(
                waveOutOpen(&mut handle, 0, std::ptr::null(), 0, 0, 1),
                MMSYSERR_INVALPARAM
            );
            assert_eq!(
                waveOutOpen(&mut handle, 0, fmt.as_ptr().add(1), 0, 0, 0x40001),
                MMSYSERR_INVALFLAG
            );
            let bad = wave_test_pcm(0);
            assert_eq!(
                waveOutOpen(&mut handle, 0, bad.as_ptr().add(1), 0, 0, 0),
                WAVERR_BADFORMAT
            );
            assert_eq!(handle, 0);
            assert_eq!(pos(99, dst, 11), MMSYSERR_ERROR);
            assert_eq!(pos(99, dst, 12), MMSYSERR_INVALHANDLE);
            assert_eq!(input_id(99, std::ptr::null_mut()), MMSYSERR_INVALPARAM);
            assert_eq!(output_id(99, dst.cast()), MMSYSERR_INVALHANDLE);
            assert_eq!(stop(99), MMSYSERR_INVALHANDLE);
            assert_eq!(cancel(99), MMSYSERR_INVALHANDLE);
            backend::force_output_devices(Some(vec![]));
            assert_eq!(waveOutGetNumDevs(), 0);
            assert_eq!(
                waveOutOpen(&mut handle, WAVE_MAPPER, fmt.as_ptr().add(1), 0, 0, 1),
                MMSYSERR_BADDEVICEID
            );
        }
    }

    #[test]
    fn winmm_waveout_queue_pause_loop_position_and_reset() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_test_pcm(16);
            let mut pcm = [0x21u8; 512];
            let mut hdr = [0xabu8; 50];
            let wave = wave_test_buffer(&mut hdr, &mut pcm, WHDR_BEGINLOOP | WHDR_ENDLOOP | WHDR_DONE, 3);
            let event = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let mut raw = [0xcdu8; 14];
            let odd = raw.as_mut_ptr().add(1);
            assert_eq!(
                waveOutOpen(odd.cast(), WAVE_MAPPER, fmt.as_ptr().add(1), event as usize, 0, 0x50000),
                0
            );
            let h = odd.cast::<usize>().read_unaligned();
            let _close = TestWave(h, false);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0); // WOM_OPEN
            assert_eq!(waveInGetID(h, odd.cast()), MMSYSERR_INVALHANDLE);
            assert_eq!(waveOutGetID(h, odd.cast()), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), WAVE_MAPPER);
            assert_eq!(waveOutGetDevCapsW(h, odd, 8), 0);
            assert_eq!(waveOutGetPitch(h, odd.cast()), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), WAVE_UNITY);
            assert_eq!(waveOutSetPitch(h, 0), MMSYSERR_INVALPARAM);
            assert_eq!(waveOutSetPitch(h, 0x8000), 0);
            assert_eq!(waveOutSetPlaybackRate(h, 0x20000), 0);
            assert_eq!(waveOutSetPlaybackRate(h, 0x20001), MMSYSERR_NOTSUPPORTED);
            assert_eq!(waveOutGetPitch(h, odd.cast()), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), 0x8000);
            assert_eq!(waveOutGetPlaybackRate(h, odd.cast()), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), 0x20000);
            assert_eq!(waveOutSetPitch(h, WAVE_UNITY), 0);
            assert_eq!(waveOutSetPlaybackRate(h, WAVE_UNITY), 0);
            assert_eq!(waveOutSetVolume(h, 0x2468_1357), 0);
            assert_eq!(waveOutGetVolume(h, odd.cast()), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), 0x2468_1357);
            assert_eq!(waveOutPause(h), 0);
            assert_eq!(waveOutWrite(h, wave, 48), WAVERR_UNPREPARED);
            assert_eq!(waveOutPrepareHeader(h, wave, 47), MMSYSERR_INVALPARAM);
            assert_eq!(waveOutPrepareHeader(h, wave, 48), 0);
            let flags = wave.add(24).cast::<u32>();
            assert_eq!(flags.read_unaligned(), WHDR_BEGINLOOP | WHDR_ENDLOOP | WHDR_PREPARED);
            wave.add(8).cast::<u32>().write_unaligned(513);
            assert_eq!(waveOutWrite(h, wave, 48), MMSYSERR_INVALPARAM);
            wave.add(8).cast::<u32>().write_unaligned(512);
            assert_eq!(waveOutWrite(h, wave, 48), 0);
            assert_eq!(waveOutWrite(h, wave, 48), WAVERR_STILLPLAYING);
            assert_eq!(waveOutUnprepareHeader(h, wave, 48), WAVERR_STILLPLAYING);
            assert_eq!(waveOutClose(h), WAVERR_STILLPLAYING);
            odd.cast::<u32>().write_unaligned(2);
            assert_eq!(waveOutGetPosition(h, odd, 12), 0);
            assert_eq!(odd.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(WaitForSingleObject(event, 20), WAIT_TIMEOUT);
            assert_eq!(waveOutRestart(h), 0);
            assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0); // WOM_DONE
            assert_eq!(flags.read_unaligned() & (WHDR_DONE | WHDR_INQUEUE), WHDR_DONE);
            assert_eq!(waveOutGetPosition(h, odd, 12), 0);
            assert_eq!(odd.add(4).cast::<u32>().read_unaligned(), 768);
            odd.cast::<u32>().write_unaligned(1);
            assert_eq!(waveOutGetPosition(h, odd, 12), 0);
            assert_eq!(odd.cast::<u32>().read_unaligned(), 4);
            assert_eq!(odd.add(4).cast::<u32>().read_unaligned(), 1536);
            assert_eq!(waveOutReset(h), 0);
            assert_eq!(waveOutPause(h), 0);
            assert_eq!(waveOutWrite(h, wave, 48), 0);
            assert_eq!(waveOutBreakLoop(h), 0);
            assert_eq!(waveOutRestart(h), 0);
            assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
            assert_eq!(waveOutGetPosition(h, odd, 12), 0);
            assert_eq!(odd.add(4).cast::<u32>().read_unaligned(), 512);
            assert_eq!(waveOutPause(h), 0);
            assert_eq!(waveOutWrite(h, wave, 48), 0);
            assert_eq!(waveOutReset(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(waveOutGetPosition(h, odd, 12), 0);
            assert_eq!(odd.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(waveOutUnprepareHeader(h, wave, 48), 0);
            assert_eq!(waveOutUnprepareHeader(h, wave, 48), 0);
            assert_eq!(waveOutClose(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0); // WOM_CLOSE
            assert_eq!(waveOutRestart(h), MMSYSERR_INVALHANDLE);
            assert_eq!(CloseHandle(event), TRUE);
            assert_eq!((raw[0], raw[9], hdr[0], hdr[49]), (0xcd, 0xcd, 0xab, 0xab));
        }
    }

    #[test]
    fn winmm_wavein_paced_packets_stop_releases_only_partial_reset_returns_rest() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_test_pcm(8);
            let mut data = vec![0x77u8; 96002];
            let mut second_data = [0x77u8; 32];
            let mut first = [0u8; 50];
            let mut second = [0u8; 50];
            let a = wave_test_buffer(&mut first, &mut data[1..96001], 0, 0);
            let b = wave_test_buffer(&mut second, &mut second_data, 0, 0);
            let event = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let mut h = 0;
            assert_eq!(
                waveInOpen(&mut h, 0, fmt.as_ptr().add(1), event as usize, 0, 0x50000),
                0
            );
            let _close = TestWave(h, true);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            let mut time = [0xccu8; 14];
            let dst = time.as_mut_ptr().add(1);
            assert_eq!(waveInGetID(h, dst.cast()), 0);
            assert_eq!(dst.cast::<u32>().read_unaligned(), 0);
            assert_eq!(waveOutClose(h), MMSYSERR_INVALHANDLE);
            assert_eq!(waveInAddBuffer(h, a, 48), WAVERR_UNPREPARED);
            for p in [a, b] {
                assert_eq!(waveInPrepareHeader(h, p, 48), 0);
                assert_eq!(waveInAddBuffer(h, p, 48), 0);
            }
            assert_eq!(waveInAddBuffer(h, b, 48), WAVERR_STILLPLAYING);
            assert_eq!(waveInStop(h), 0);
            assert_eq!(waveInClose(h), WAVERR_STILLPLAYING);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(waveInStart(h), 0);
            dst.cast::<u32>().write_unaligned(2);
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                assert_eq!(waveInGetPosition(h, dst, 12), 0);
                if dst.add(4).cast::<u32>().read_unaligned() > 0 {
                    break;
                }
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(waveInStop(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            let n = a.add(12).cast::<u32>().read_unaligned() as usize;
            assert!(n > 0 && n < 96000);
            assert_eq!(waveInGetPosition(h, dst, 12), 0);
            assert_eq!(dst.add(4).cast::<u32>().read_unaligned(), n as u32);
            assert!(data[1..=n].iter().all(|&byte| byte == 128));
            assert_eq!((data[0], data[n + 1]), (0x77, 0x77));
            assert_eq!(waveInUnprepareHeader(h, a, 48), 0);
            assert_eq!(waveInUnprepareHeader(h, b, 48), WAVERR_STILLPLAYING);
            assert_eq!(waveInReset(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(b.add(12).cast::<u32>().read_unaligned(), 0);
            assert_eq!(second_data, [0x77; 32]);
            assert_eq!(waveInGetPosition(h, dst, 12), 0);
            assert_eq!(dst.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(waveInUnprepareHeader(h, b, 48), 0);
            assert_eq!(waveInClose(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(event), TRUE);
            assert_eq!(waveInStart(h), MMSYSERR_INVALHANDLE);
            assert_eq!((time[0], time[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn winmm_wave_queue_pcm_loop_and_split_capture_offline() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_format(wave_test_pcm(16).as_ptr().add(1)).unwrap();
            let mut q = WaveQueue {
                fmt,
                mixer: Arc::new(WaveMixer::unity()),
                buffers: VecDeque::new(),
                notifications: VecDeque::new(),
                position: 0,
                captured: 0,
            };
            let mut first = [0u8; 50];
            let mut second = [0u8; 50];
            let mut a = [0, 0x40, 0, 0xc0];
            let mut b = [0, 0x20];
            let p1 = wave_test_buffer(&mut first, &mut a, WHDR_PREPARED | WHDR_INQUEUE, 2);
            let p2 = wave_test_buffer(&mut second, &mut b, WHDR_PREPARED | WHDR_INQUEUE, 0);
            let buffers = [
                WaveBuffer {
                    header: p1 as usize,
                    data: a.as_ptr() as usize,
                    frames: 2,
                    flags: WHDR_BEGINLOOP,
                    loops: 2,
                    begin: None,
                    finish: None,
                },
                WaveBuffer {
                    header: p2 as usize,
                    data: b.as_ptr() as usize,
                    frames: 1,
                    flags: WHDR_ENDLOOP,
                    loops: 0,
                    begin: None,
                    finish: None,
                },
            ];
            q.buffers.extend(buffers);
            let mut port = WaveRender::open(&Endpoint::new(backend::null_device()), fmt).unwrap();
            port.volume = 0xffff; // Left only. Inspect the actual converted PCM before backend consumption.
            port.pump(&mut q).unwrap();
            assert!(q.notifications.is_empty());
            assert_eq!(q.position, 0);
            let mut out = [0.0f32; 12];
            assert_eq!(port.shared.ring.pop_into(&mut out[..6]), 3);
            port.pump(&mut q).unwrap();
            assert_eq!(q.position, 3);
            assert!(q.notifications.is_empty());
            assert_eq!(port.shared.ring.pop_into(&mut out[6..]), 3);
            assert_eq!(out, [0.5, 0.0, -0.5, 0.0, 0.25, 0.0, 0.5, 0.0, -0.5, 0.0, 0.25, 0.0]);
            port.pump(&mut q).unwrap();
            assert_eq!(q.position, 6);
            assert!(q.buffers.is_empty());
            assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, p1 as usize)));
            assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, p2 as usize)));
            q.position = 0;
            q.buffers.extend(buffers);
            q.capture([1u8, 2].as_ptr(), 1, false);
            assert_eq!(p1.add(12).cast::<u32>().read_unaligned(), 2);
            assert!(q.notifications.is_empty());
            q.capture([3u8, 4, 5, 6, 7, 8].as_ptr(), 3, false);
            assert_eq!(a, [1, 2, 3, 4]);
            assert_eq!(b, [5, 6]);
            assert_eq!(q.position, 3);
            assert_eq!(q.notifications.pop_front(), Some((WIM_DATA, p1 as usize)));
            assert_eq!(q.notifications.pop_front(), Some((WIM_DATA, p2 as usize)));
        }
    }

    #[test]
    fn winmm_mixer_line_ids_controls_and_software_gain_offline() {
        let _audio = wave_test_backend();
        unsafe {
            assert_eq!(mixerGetNumDevs(), 2);
            let mut interface = [0xaau8; 6];
            let buf = interface.as_mut_ptr().add(1);
            assert_eq!(mixerMessage(0, 0x80d, buf as usize, 0), 0);
            assert!(buf.cast::<u32>().read_unaligned() > 2);
            assert_eq!((interface[0], interface[5]), (0xaa, 0xaa));
            assert_eq!(mixerMessage(0, 0x80c, buf as usize, 1), MMSYSERR_INVALPARAM);
            assert_eq!(mixerMessage(0, 0x4000, 0, 0), MMSYSERR_NOTSUPPORTED);
            assert_eq!(mixerMessage(2, 0x4000, 0, 0), MMSYSERR_INVALHANDLE);
            let mut raw = [0xcdu8; 288];
            let dst = raw.as_mut_ptr().add(1);
            let word = |offset: usize| dst.add(offset).cast::<u32>();
            let mut id = u32::MAX;
            assert_eq!(mixerGetID(0, &mut id, 0x2000_0000), 0); // waveIn #0 follows the output
            assert_eq!(id, 1);
            assert_eq!(mixerGetID(0, &mut id, 0x1000_0000), 0);
            assert_eq!(id, 0);
            assert_eq!(mixerGetID(0, &mut id, 0x1000_0001), MMSYSERR_INVALFLAG);
            assert_eq!(mixerGetDevCapsW(2, dst, 80), MMSYSERR_BADDEVICEID);
            assert_eq!(mixerGetDevCapsW(1, dst, 200), 0);
            assert_eq!(word(76).read_unaligned(), 1);
            assert_eq!(raw[81], 0xcd);
            assert_eq!(mixerGetDevCapsA(0, dst, 48), 0);
            assert_eq!(word(44).read_unaligned(), 1);
            assert_eq!(mixerOpen(dst.cast(), 0, 0, 0, 0x30000), MMSYSERR_INVALFLAG);
            assert_eq!(mixerOpen(dst.cast(), 2, 0, 0, 0), MMSYSERR_BADDEVICEID);
            assert_eq!(mixerOpen(dst.cast(), 0, 0, 0, 0), 0);
            let h = dst.cast::<usize>().read_unaligned();
            assert_eq!(mixerGetID(h, &mut id, MIXER_OBJECT_HMIXER), 0);
            assert_eq!(id, 0);
            word(0).write_unaligned(283);
            assert_eq!(mixerGetLineInfoW(h, dst, 0), MMSYSERR_INVALPARAM);
            word(0).write_unaligned(284);
            word(4).write_unaligned(0);
            assert_eq!(mixerGetLineInfoW(h, dst, 0x80), MMSYSERR_INVALFLAG);
            assert_eq!(mixerGetLineInfoW(h, dst, MIXER_OBJECT_HMIXER), 0);
            assert_eq!(word(12).read_unaligned(), MIXER_DESTINATION);
            assert_eq!(word(28).read_unaligned(), 4);
            assert_eq!(word(36).read_unaligned(), 1);
            assert_eq!(word(40).read_unaligned(), 2);
            assert_eq!((raw[0], raw[285]), (0xcd, 0xcd));
            word(8).write_unaligned(0);
            assert_eq!(mixerGetLineInfoW(h, dst, 1), 0);
            assert_eq!(word(12).read_unaligned(), 0);
            assert_eq!(word(16).read_unaligned(), 0x8000_0001);
            assert_eq!(word(28).read_unaligned(), 0x1008);
            assert_eq!(word(204).read_unaligned(), 1);
            word(208).write_unaligned(42); // output field, not a selector
            assert_eq!(mixerGetLineInfoW(h, dst, 4), 0);
            assert_eq!(word(208).read_unaligned(), 0);
            word(212).write_unaligned(0);
            assert_eq!(mixerGetLineInfoW(h, dst, 4), MIXERR_INVALLINE);
            assert_eq!(mixerGetLineInfoW(0, dst, 0x1000_0001), 0);
            assert_eq!(word(28).read_unaligned(), 0x1008);
            word(0).write_unaligned(172);
            word(28).write_unaligned(0x1003);
            assert_eq!(mixerGetLineInfoA(h, dst, 3), MIXERR_INVALLINE);
            assert_eq!(mixerGetLineInfoA(1, dst, 3), 0);
            assert_eq!(word(28).read_unaligned(), 0x1003);
            word(12).write_unaligned(MIXER_DESTINATION);
            assert_eq!(mixerGetLineInfoA(1, dst, 2), 0);
            assert_eq!(word(28).read_unaligned(), 7);
            assert_eq!(word(124).read_unaligned(), 2);
            let mut array = [0xabu8; 462];
            let controls = array.as_mut_ptr().add(1);
            word(0).write_unaligned(28);
            word(4).write_unaligned(MIXER_DESTINATION);
            word(12).write_unaligned(2);
            word(16).write_unaligned(227);
            dst.add(20).cast::<usize>().write_unaligned(controls as usize);
            assert_eq!(mixerGetLineControlsW(h, dst, 0), MMSYSERR_INVALPARAM);
            word(16).write_unaligned(230);
            assert_eq!(mixerGetLineControlsW(h, dst, 0), 0);
            assert_eq!(controls.cast::<u32>().read_unaligned(), 228);
            assert_eq!(controls.add(8).cast::<u32>().read_unaligned(), MIXER_VOLUME);
            assert_eq!(controls.add(184).cast::<u32>().read_unaligned(), 65535);
            assert_eq!(controls.add(230 + 8).cast::<u32>().read_unaligned(), MIXER_MUTE);
            assert_eq!((array[0], array[229], array[230], array[459]), (0xab, 0xab, 0xab, 0xab));
            word(4).write_unaligned(0);
            word(8).write_unaligned(MIXER_MUTE);
            word(12).write_unaligned(1);
            word(16).write_unaligned(148);
            assert_eq!(mixerGetLineControlsA(h, dst, 2), 0);
            assert_eq!(controls.add(4).cast::<u32>().read_unaligned(), 3);
            assert_eq!(mixerGetLineControlsA(0, dst, 0x1000_0002), 0);
            assert_eq!(controls.add(4).cast::<u32>().read_unaligned(), 3);
            word(8).write_unaligned(2);
            assert_eq!(mixerGetLineControlsA(h, dst, 1), 0);
            assert_eq!(controls.add(8).cast::<u32>().read_unaligned(), MIXER_VOLUME);
            word(8).write_unaligned(9);
            assert_eq!(mixerGetLineControlsA(h, dst, 1), MIXERR_INVALCONTROL);
            assert_eq!(mixerGetLineControlsA(h, dst, 2), MMSYSERR_NOTSUPPORTED);
            assert_eq!(controls.add(8).cast::<u32>().read_unaligned(), MIXER_VOLUME);

            let value = controls.cast::<u32>();
            word(0).write_unaligned(32);
            word(4).write_unaligned(0);
            word(8).write_unaligned(1);
            word(12).write_unaligned(0);
            word(20).write_unaligned(4);
            dst.add(24).cast::<usize>().write_unaligned(controls as usize);
            assert_eq!(mixerGetControlDetailsW(h, dst, MIXER_OBJECT_HMIXER), 0);
            assert_eq!(
                mixerGetControlDetailsW(h, dst, MIXER_OBJECT_HMIXER | 1),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(
                mixerSetControlDetails(h, dst, MIXER_OBJECT_HMIXER | 1),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(value.read_unaligned(), 65535);
            value.write_unaligned(65536);
            assert_eq!(mixerSetControlDetails(h, dst, 0), MMSYSERR_INVALPARAM);
            value.write_unaligned(32768);
            assert_eq!(mixerSetControlDetails(h, dst, 0), 0);
            value.write_unaligned(0);
            assert_eq!(mixerGetControlDetailsA(0, dst, 0), 0);
            assert_eq!(value.read_unaligned(), 32768);
            let mixer = WaveMixer::for_endpoint(&wave_endpoints(false)[0]);
            assert!((mixer.gain() - 0.5).abs() < 0.00001);
            assert_eq!(WaveMixer::for_endpoint(&wave_endpoints(true)[0]).gain(), 1.0);
            word(4).write_unaligned(3);
            value.write_unaligned(1);
            assert_eq!(mixerSetControlDetails(h, dst, 0), 0);
            assert_eq!(mixer.gain(), 0.0);
            value.write_unaligned(0);
            assert_eq!(mixerSetControlDetails(h, dst, 0), 0);
            word(4).write_unaligned(0);
            value.write_unaligned(65535);
            assert_eq!(mixerSetControlDetails(h, dst, 0), 0);
            assert_eq!(mixer.gain(), 1.0);
            word(4).write_unaligned(4);
            assert_eq!(mixerGetControlDetailsW(h, dst, 0), MIXERR_INVALCONTROL);
            word(20).write_unaligned(3);
            assert_eq!(mixerGetControlDetailsW(h, dst, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mixerClose(h), 0);
            assert_eq!(mixerClose(h), MMSYSERR_INVALHANDLE);
            assert_eq!(mixerGetID(h, &mut id, MIXER_OBJECT_HMIXER), MMSYSERR_INVALHANDLE);
            let mut signed = [0, 0, 0x80, 0, 0, 0x40];
            wave_scale_capture(&mut signed, SampleType::I24, 0.5);
            assert_eq!(signed, [0, 0, 0xc0, 0, 0, 0x20]);
            let mut unsigned = [0, 128, 254];
            wave_scale_capture(&mut unsigned, SampleType::U8, 0.5);
            assert_eq!(unsigned, [64, 128, 191]);
        }
    }

    #[test]
    fn winmm_mixer_exports_and_control_change_events() {
        let _audio = wave_test_backend();
        unsafe {
            type Get = unsafe extern "win64" fn(usize, *mut u8, u32) -> u32;
            let entries: [(&str, Get); 9] = [
                ("mixerGetDevCapsA", mixerGetDevCapsA),
                ("mixerGetDevCapsW", mixerGetDevCapsW),
                ("mixerGetLineInfoA", mixerGetLineInfoA),
                ("mixerGetLineInfoW", mixerGetLineInfoW),
                ("mixerGetLineControlsA", mixerGetLineControlsA),
                ("mixerGetLineControlsW", mixerGetLineControlsW),
                ("mixerGetControlDetailsA", mixerGetControlDetailsA),
                ("mixerGetControlDetailsW", mixerGetControlDetailsW),
                ("mixerSetControlDetails", mixerSetControlDetails),
            ];
            for (name, function) in entries {
                assert_eq!(crate::lookup("winmm.dll", name), Some(function as *const ()));
            }
            let open: unsafe extern "win64" fn(*mut usize, u32, usize, usize, u32) -> u32 = mixerOpen;
            let close: unsafe extern "win64" fn(usize) -> u32 = mixerClose;
            let get_id: unsafe extern "win64" fn(usize, *mut u32, u32) -> u32 = mixerGetID;
            let count: unsafe extern "win64" fn() -> u32 = mixerGetNumDevs;
            let message: unsafe extern "win64" fn(usize, u32, usize, usize) -> u32 = mixerMessage;
            for (name, ptr) in [
                ("mixerMessage", message as *const ()),
                ("mixerOpen", open as *const ()),
                ("mixerClose", close as *const ()),
                ("mixerGetID", get_id as *const ()),
                ("mixerGetNumDevs", count as *const ()),
            ] {
                assert_eq!(crate::lookup("winmm.dll", name), Some(ptr));
            }
            let mut h = 0;
            let event = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert_eq!(open(&mut h, 0, event as usize, 0, 0x50000), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            let mut value: u32 = 1;
            let mut details = MixerDetails {
                size: 32,
                id: 1,
                channels: 1,
                multiple_items: 0,
                owner_hi: 0,
                stride: 4,
                value: &mut value,
            };
            let dst = std::ptr::addr_of_mut!(details).cast::<u8>();
            assert_eq!(mixerSetControlDetails(0, dst, 0), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(mixerSetControlDetails(0, dst, 0), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(close(h), 0);
            details.value.write_unaligned(0);
            assert_eq!(mixerSetControlDetails(0, dst, 0), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(event), TRUE);
        }
    }

    #[test]
    fn winmm_waveout_converts_endpoint_periods_to_client_frames_offline() {
        let _audio = wave_test_backend();
        assert_eq!(WaveRender::target_frames(44_100, 48_000, 512), 1415);
        assert_eq!(WaveRender::target_frames(48_000, 44_100, 512), 1628);
        assert_eq!(WaveRender::target_frames(192_000, 44_100, 1024), 10870);
        assert_eq!(WaveRender::target_frames(768_000, 48_000, 4096), 138784);
        let ep = Endpoint::new(backend::null_device());
        for rate in [1000u32, 44_100, 192_000, 768_000] {
            let mut raw = wave_test_pcm(16);
            raw[5..9].copy_from_slice(&rate.to_le_bytes());
            let fmt = unsafe { wave_format(raw.as_ptr().add(1)) }.unwrap();
            let output = WaveRender::open(&ep, fmt).unwrap();
            let period = rate.div_ceil(100);
            assert_eq!(output.stream.kind, backend::Backend::Null);
            assert_eq!(output.stream.io_frames, period);
            assert_eq!(output.target, (3 * period + 32) as usize);
            assert!(output.shared.ring.capacity() >= output.target);
        }
    }

    #[test]
    fn winmm_waveout_rate_and_pitch_are_independent_offline() {
        const HZ: u32 = 48000;
        let samples: Vec<_> = (0..HZ)
            .flat_map(|i| {
                let x = (i as f32 * std::f32::consts::TAU * 440.0 / HZ as f32).sin() * 0.75;
                [x, -x]
            })
            .collect();
        for (rate, pitch) in [
            (1.0, 1.0),
            (1.0, 2.0),
            (1.0, 0.5),
            (2.0, 1.0),
            (0.5, 1.0),
            (1.5, 1.25),
            (0.5, 2.0),
            (2.0, 0.5),
        ] {
            let mut tempo = WaveTempo::new(HZ);
            assert_eq!(tempo.set(false, (rate * 65536.0) as u32), 0);
            assert_eq!(tempo.set(true, (pitch * 65536.0) as u32), 0);
            let ring = Ring::new(512, 2);
            let mut input = 0;
            let mut output = Vec::new();
            let mut last = 0;
            while input < samples.len() || tempo.position(0) < HZ as u64 {
                let end = (input + tempo.needed(512) * 2).min(samples.len());
                tempo.feed(&samples[input..end]);
                input = end;
                tempo.render(&ring, 512, u32::MAX, 1.0);
                assert_eq!(tempo.position(ring.len()), last);
                let mut chunk = [0.0f32; 1024];
                let n = ring.pop_into(&mut chunk);
                assert!(n > 0);
                output.extend(chunk[..2 * n].chunks_exact(2).map(|frame| {
                    assert!(frame[0].is_finite() && frame[0].abs() <= 0.751);
                    assert!((frame[0] + frame[1]).abs() < 0.00001);
                    frame[0]
                }));
                last = tempo.position(0);
                assert!(output.len() <= 2 * HZ as usize);
            }
            assert_eq!(last, HZ as u64);
            assert_eq!(output.len(), (HZ as f64 / rate).ceil() as usize);
            if rate == 1.0 && pitch == 1.0 {
                assert!(output.iter().copied().eq(samples.iter().copied().step_by(2)));
            }
            // Ignore the two boundary grains when measuring the tone.
            let interior = &output[1200..output.len() - 1200];
            let crossings = interior
                .windows(2)
                .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
                .count();
            let measured = crossings as f64 * HZ as f64 / interior.len() as f64;
            assert!(
                (measured - 440.0 * pitch).abs() < 5.0,
                "rate {rate}, pitch {pitch}, measured {measured}"
            );
        }
    }

    #[test]
    fn winmm_waveout_position_preserves_queued_rate_changes_offline() {
        let ring = Ring::new(16, 2);
        let mut tempo = WaveTempo::new(44100);
        tempo.feed(&[0.25f32; 24]);
        tempo.render(&ring, 4, u32::MAX, 1.0);
        assert_eq!(tempo.position(ring.len()), 0);
        assert_eq!(ring.discard(2), 2);
        assert_eq!(tempo.position(ring.len()), 2);
        assert_eq!(tempo.set(false, WAVE_UNITY * 2), 0);
        tempo.render(&ring, 2, u32::MAX, 1.0);
        assert_eq!(tempo.position(ring.len()), 2);
        assert_eq!(ring.discard(2), 2);
        assert_eq!(tempo.position(ring.len()), 4);
        assert_eq!(ring.discard(1), 1);
        assert_eq!(tempo.position(ring.len()), 6);
        assert_eq!(tempo.set(false, WAVE_UNITY / 2), 0);
        tempo.render(&ring, 10, u32::MAX, 1.0);
        assert_eq!(ring.len(), 9);
        assert_eq!(ring.discard(3), 3);
        assert_eq!(tempo.position(ring.len()), 9);
        assert_eq!(ring.discard(6), 6);
        assert_eq!(tempo.position(ring.len()), 12);
        tempo.reset(0);
        assert_eq!(tempo.rate, WAVE_UNITY / 2);
        assert_eq!(tempo.position(0), 0);
    }

    #[test]
    fn winmm_waveout_break_loop_keeps_whole_active_pass_offline() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_format(wave_test_pcm(16).as_ptr().add(1)).unwrap();
            let mut port = WaveRender::open(&Endpoint::new(backend::null_device()), fmt).unwrap();
            // The entire four-pass loop and the following block fit within a
            // single refill. Break at each possible position in its first 12
            // frames and inspect both the PCM and the return of each header.
            for played in 0..12usize {
                port.reset(0);
                let mut q = WaveQueue {
                    fmt,
                    mixer: Arc::new(WaveMixer::unity()),
                    buffers: VecDeque::new(),
                    notifications: VecDeque::new(),
                    position: 0,
                    captured: 0,
                };
                let mut headers = [[0u8; 50]; 3];
                let mut a = [0, 0x40, 0, 0xc0];
                let mut b = [0, 0x20];
                let mut c = [0, 0x10];
                let mut addresses = Vec::new();
                for (header, (data, flags)) in headers.iter_mut().zip([
                    (a.as_mut_slice(), WHDR_BEGINLOOP),
                    (b.as_mut_slice(), WHDR_ENDLOOP),
                    (c.as_mut_slice(), 0),
                ]) {
                    let ptr = wave_test_buffer(header, data, WHDR_PREPARED | WHDR_INQUEUE | flags, 4);
                    q.buffers.push_back(WaveBuffer {
                        header: ptr as usize,
                        data: data.as_ptr() as usize,
                        frames: data.len() / 2,
                        flags,
                        loops: 4,
                        begin: None,
                        finish: None,
                    });
                    addresses.push(ptr as usize);
                }
                port.pump(&mut q).unwrap();
                assert_eq!(port.shared.ring.len(), 13);
                assert_eq!(port.shared.ring.discard(played), played);
                port.break_loop(&mut q, false).unwrap();
                port.pump(&mut q).unwrap();
                let remaining = 3 - played % 3;
                assert_eq!(port.shared.ring.len(), remaining + 1);
                assert_eq!(q.position, played as u64);
                let mut pair = [0.0; 2];
                for i in 0..remaining {
                    assert!(q.notifications.is_empty());
                    assert_eq!(port.shared.ring.pop_into(&mut pair), 1);
                    let x = [0.5, -0.5, 0.25][(played + i) % 3];
                    assert_eq!(pair, [x, x]);
                    port.pump(&mut q).unwrap();
                }
                assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, addresses[0])));
                assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, addresses[1])));
                assert!(q.notifications.is_empty());
                assert_eq!(port.shared.ring.pop_into(&mut pair), 1);
                assert_eq!(pair, [0.125, 0.125]);
                port.pump(&mut q).unwrap();
                assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, addresses[2])));
                assert_eq!(q.position, (played + remaining + 1) as u64);
            }
        }
    }

    #[test]
    fn winmm_waveout_break_releases_unterminated_loop_after_underrun_offline() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_format(wave_test_pcm(16).as_ptr().add(1)).unwrap();
            let mut port = WaveRender::open(&Endpoint::new(backend::null_device()), fmt).unwrap();
            // The client breaks a loop before submitting an ENDLOOP header.
            // Its last queued block may already have left the render ring.
            for played in 0..=2 {
                port.reset(0);
                let mut q = WaveQueue {
                    fmt,
                    mixer: Arc::new(WaveMixer::unity()),
                    buffers: VecDeque::new(),
                    notifications: VecDeque::new(),
                    position: 0,
                    captured: 0,
                };
                let mut header = [0u8; 50];
                let mut data = [0, 0x40, 0, 0xc0];
                let flags = WHDR_PREPARED | WHDR_INQUEUE | WHDR_BEGINLOOP;
                let ptr = wave_test_buffer(&mut header, &mut data, flags, 4);
                q.buffers.push_back(WaveBuffer {
                    header: ptr as usize,
                    data: data.as_ptr() as usize,
                    frames: 2,
                    flags,
                    loops: 4,
                    begin: None,
                    finish: None,
                });
                port.pump(&mut q).unwrap();
                assert_eq!(port.shared.ring.discard(played), played);
                port.pump(&mut q).unwrap();
                assert!(q.notifications.is_empty());
                port.break_loop(&mut q, false).unwrap();
                port.pump(&mut q).unwrap();
                if played < 2 {
                    assert!(q.notifications.is_empty());
                    assert_eq!(port.shared.ring.discard(2), 2 - played);
                    port.pump(&mut q).unwrap();
                }
                assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, ptr as usize)));
                assert!(q.notifications.is_empty() && q.buffers.is_empty() && port.looping.is_none());
                assert_eq!(q.position, 2);
                assert_eq!(
                    ptr.add(24).cast::<u32>().read_unaligned(),
                    WHDR_PREPARED | WHDR_DONE | WHDR_BEGINLOOP
                );
            }
        }
    }

    #[test]
    fn winmm_waveout_device_volume_scales_each_instance_offline() {
        let _audio = wave_test_backend();
        unsafe {
            struct RestoreVolume(Arc<WaveMixer>, u32);
            impl Drop for RestoreVolume {
                fn drop(&mut self) {
                    self.0.volume.store(self.1, Ordering::Release);
                }
            }
            let fmt = wave_format(wave_test_pcm(16).as_ptr().add(1)).unwrap();
            let mut primary = backend::null_device();
            primary.uid = "test-winmm-primary".into();
            let mut secondary = backend::null_device();
            secondary.uid = "test-winmm-secondary".into();
            backend::force_output_devices(Some(vec![primary.clone(), secondary.clone()]));
            let endpoint = Endpoint::new(primary.clone());
            let mixer = WaveMixer::for_endpoint(&endpoint);
            let other = WaveMixer::for_endpoint(&Endpoint::new(secondary.clone()));
            let _restore = RestoreVolume(mixer.clone(), mixer.volume.load(Ordering::Acquire));
            let _restore_other = RestoreVolume(other.clone(), other.volume.load(Ordering::Acquire));
            let mut raw = [0xceu8; 6];
            let volume = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(waveOutSetVolume(0, 0xffff_8000), 0);
            assert_eq!(waveOutSetVolume(1, 0x1843_2065), 0);
            assert_eq!(waveOutGetVolume(WAVE_MAPPER as usize, volume), 0);
            assert_eq!(volume.read_unaligned(), 0xffff_8000);
            assert_eq!(waveOutGetVolume(1, volume), 0);
            assert_eq!(volume.read_unaligned(), 0x1843_2065);
            // IDs follow enumeration order. The stored gain follows the endpoint.
            backend::force_output_devices(Some(vec![secondary, primary]));
            assert_eq!(waveOutGetVolume(0, volume), 0);
            assert_eq!(volume.read_unaligned(), 0x1843_2065);
            assert_eq!(waveOutSetVolume(usize::MAX, 0x4444_9999), 0);
            assert_eq!(waveOutGetVolume(1, volume), 0);
            assert_eq!(volume.read_unaligned(), 0xffff_8000);
            assert_eq!(waveOutGetVolume(2, volume), MMSYSERR_INVALHANDLE);
            assert_eq!(volume.read_unaligned(), 0xffff_8000);
            assert_eq!(waveOutSetVolume(2, 0), MMSYSERR_INVALHANDLE);
            assert_eq!(other.volume.load(Ordering::Acquire), 0x4444_9999);
            assert_eq!((raw[0], raw[5]), (0xce, 0xce));
            let mut port = WaveRender::open(&endpoint, fmt).unwrap();
            let mut q = WaveQueue {
                fmt,
                mixer,
                buffers: VecDeque::new(),
                notifications: VecDeque::new(),
                position: 0,
                captured: 0,
            };
            let mut header = [0u8; 50];
            let mut data = [0, 0x40];
            for (instance, left) in [(0xffff_ffff, 0x8000u32), (0xffff_8000, 0x4000), (0xffff_0000, 0)] {
                port.volume = instance;
                let ptr = wave_test_buffer(&mut header, &mut data, WHDR_PREPARED | WHDR_INQUEUE, 0);
                q.buffers.push_back(WaveBuffer {
                    header: ptr as usize,
                    data: data.as_ptr() as usize,
                    frames: 1,
                    flags: 0,
                    loops: 0,
                    begin: None,
                    finish: None,
                });
                port.pump(&mut q).unwrap();
                let mut pair = [0.0; 2];
                assert_eq!(port.shared.ring.pop_into(&mut pair), 1);
                assert_eq!(pair, [0.5 * left as f32 / 65535.0, 0.5]);
                port.pump(&mut q).unwrap();
                assert_eq!(q.notifications.pop_front(), Some((WOM_DONE, ptr as usize)));
            }
        }
    }

    #[test]
    fn winmm_wave_and_mixer_interface_paths_are_endpoint_specific() {
        let _audio = wave_test_backend();
        unsafe {
            type Message = unsafe extern "win64" fn(usize, u32, usize, usize) -> u32;
            let cases: [(Message, usize, bool); 4] = [
                (waveOutMessage, 0, false),
                (waveInMessage, 0, true),
                (mixerMessage, 0, false),
                (mixerMessage, 1, true),
            ];
            for (call, id, input) in cases {
                let mut bytes = [0xacu8; 258];
                let ptr = bytes.as_mut_ptr().add(1);
                assert_eq!(call(id, 0x80d, ptr as usize, 0), 0);
                let len = ptr.cast::<u32>().read_unaligned() as usize;
                assert!((6..=256).contains(&len));
                assert_eq!(bytes[5], 0xac);
                assert_eq!(call(id, 0x80c, ptr as usize, len - 1), MMSYSERR_INVALPARAM);
                assert_eq!(ptr.cast::<u32>().read_unaligned() as usize, len);
                assert_eq!(call(id, 0x80c, ptr as usize, len), 0);
                assert_eq!((bytes[0], bytes[len + 1]), (0xac, 0xac));
                let path = crate::strings::from_wide(ptr.cast());
                let ep = wave_endpoints(input).remove(0);
                assert!(path.contains(&format!("#MMDEVAPI#{}#", ep.id)));
                assert_eq!((path.encode_utf16().count() + 1) * 2, len);
                if !input {
                    assert_eq!(
                        crate::audio::activate::parse_path(&path),
                        crate::audio::activate::Target::Id(ep.id.clone())
                    );
                }
            }
            let mut size = 0u32;
            assert_eq!(
                waveOutMessage(usize::MAX, 0x80d, std::ptr::addr_of_mut!(size) as usize, 0),
                0
            );
            assert_eq!(size, 2);
            assert_eq!(
                waveInMessage(1, 0x80d, std::ptr::addr_of_mut!(size) as usize, 0),
                MMSYSERR_INVALHANDLE
            );
            let mut secondary = backend::null_capture_device();
            secondary.uid = "test-second-input".into();
            backend::force_input_devices(Some(vec![backend::null_capture_device(), secondary]));
            assert_eq!(
                waveInMessage(1, 0x80d, std::ptr::addr_of_mut!(size) as usize, 0),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(
                mixerMessage(2, 0x80d, std::ptr::addr_of_mut!(size) as usize, 0),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(size, 2);
        }
    }

    #[test]
    fn winmm_waveout_function_callback_reenters_after_header_return_offline() {
        const INSTANCE: usize = 0xfedc_ba98_7654_3210;
        static CALLS: Mutex<Vec<(usize, u32, usize, usize, usize)>> = Mutex::new(Vec::new());
        static NESTED: Mutex<Option<(u32, u32, u32)>> = Mutex::new(None);
        unsafe extern "win64" fn notify(h: HANDLE, msg: u32, instance: usize, p1: usize, p2: usize) {
            let handle = h as usize;
            crate::thread::defer_lock(&CALLS).push((handle, msg, instance, p1, p2));
            if msg == WOM_DONE && p1 != 0 {
                let hdr = p1 as *mut u8;
                let flags = hdr.add(24).cast::<u32>().read_unaligned();
                let release = waveOutUnprepareHeader(handle, hdr, 48);
                let close = waveOutClose(handle);
                *crate::thread::defer_lock(&NESTED) = Some((flags, release, close));
            }
        }
        let _audio = wave_test_backend();
        crate::thread::defer_lock(&CALLS).clear();
        *crate::thread::defer_lock(&NESTED) = None;
        unsafe {
            let fmt = wave_test_pcm(16);
            let mut data = [0x44u8; 512];
            let mut storage = [0xceu8; 50];
            let hdr = wave_test_buffer(&mut storage, &mut data, 0, 0);
            let mut h = 0;
            assert_eq!(
                waveOutOpen(
                    &mut h,
                    0,
                    fmt.as_ptr().add(1),
                    notify as *const () as usize,
                    INSTANCE,
                    0x30000
                ),
                0
            );
            let _close = TestWave(h, false);
            let mut result = [0x33u32; 2];
            assert_eq!(
                waveOutMessage(
                    h,
                    0x2015,
                    result.as_mut_ptr() as usize,
                    result.as_mut_ptr().add(1) as usize
                ),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(result, [0x33, 0x33]);
            assert_eq!(waveOutPause(h), 0);
            assert_eq!(waveOutPrepareHeader(h, hdr, 48), 0);
            assert_eq!(waveOutWrite(h, hdr, 48), 0);
            assert_eq!(waveOutReset(h), 0);
            assert_eq!(
                *crate::thread::defer_lock(&NESTED),
                Some((WHDR_DONE | WHDR_PREPARED, 0, 0))
            );
            assert_eq!(
                &*crate::thread::defer_lock(&CALLS),
                &[
                    (h, WOM_OPEN, INSTANCE, 0, 0),
                    (h, WOM_DONE, INSTANCE, hdr as usize, 0),
                    (h, WOM_CLOSE, INSTANCE, 0, 0),
                ]
            );
            assert_eq!(waveOutClose(h), MMSYSERR_INVALHANDLE);
            assert_eq!(hdr.add(24).cast::<u32>().read_unaligned(), WHDR_DONE);
            assert_eq!((storage[0], storage[49]), (0xce, 0xce));
        }
    }

    #[test]
    fn winmm_waveout_device_loss_returns_all_headers_before_close_offline() {
        let _audio = wave_test_backend();
        unsafe {
            let fmt = wave_test_pcm(16);
            let mut data = [[0x44u8; 128]; 2];
            let mut storage = [[0xceu8; 50]; 2];
            let mut h = 0;
            assert_eq!(waveOutOpen(&mut h, 0, fmt.as_ptr().add(1), 0, 0, 0), 0);
            let _close = TestWave(h, false);
            assert_eq!(waveOutPause(h), 0);
            let mut headers = [std::ptr::null_mut(); 2];
            for i in 0..2 {
                headers[i] = wave_test_buffer(&mut storage[i], &mut data[i], 0, 0);
                assert_eq!(waveOutPrepareHeader(h, headers[i], 48), 0);
                assert_eq!(waveOutWrite(h, headers[i], 48), 0);
            }
            let port = wave_port(h, false).unwrap();
            {
                // Inject a lost backend before the paused stream starts.
                let mut state = port.state.lock().unwrap();
                let WaveIo::Out(output) = &state.io else {
                    panic!("expected render port")
                };
                output.shared.invalid.store(true, Ordering::Release);
                state.tick();
                assert!(state.failed && !state.running && state.queue.buffers.is_empty());
                assert_eq!(
                    state.queue.notifications.iter().copied().collect::<Vec<_>>(),
                    headers.map(|ptr| (WOM_DONE, ptr as usize))
                );
            }
            port.dispatch();
            let mut time = [0x7fu8; 12];
            assert_eq!(waveOutGetPosition(h, time.as_mut_ptr(), 12), MMSYSERR_NODRIVER);
            assert_eq!(time, [0x7f; 12]);
            for hdr in headers {
                assert_eq!(hdr.add(24).cast::<u32>().read_unaligned(), WHDR_PREPARED | WHDR_DONE);
                assert_eq!(waveOutWrite(h, hdr, 48), MMSYSERR_NODRIVER);
                assert_eq!(waveOutUnprepareHeader(h, hdr, 48), 0);
            }
            assert_eq!(waveOutRestart(h), MMSYSERR_NODRIVER);
            assert_eq!(waveOutBreakLoop(h), MMSYSERR_NODRIVER);
            assert_eq!(waveOutReset(h), MMSYSERR_NODRIVER);
            assert_eq!(waveOutClose(h), 0);
        }
    }

    #[test]
    fn winmm_wave_device_names_preserve_character_boundaries_offline() {
        let mut bytes = [0xedu8; 10];
        mm_put_name(&mut bytes[1..9], "AB\u{1f3b5}", true);
        assert_eq!(bytes, [0xed, b'A', 0, b'B', 0, 0, 0, 0, 0, 0xed]);
        let name = "AB\u{3042}";
        let units = name.encode_utf16().collect::<Vec<_>>();
        let (encoded, _) = unsafe { crate::kernel32::string::wide_to_mb(0, 0, &units, None) }.unwrap();
        mm_put_name(&mut bytes[1..5], name, false);
        assert_eq!(&bytes[1..3], b"AB");
        assert_eq!(bytes[3], if encoded.len() == 3 { encoded[2] } else { 0 });
        assert_eq!((bytes[0], bytes[4], bytes[9]), (0xed, 0, 0xed));
    }

    #[test]
    fn winmm_waveout_failed_initial_submit_keeps_guest_header_offline() {
        let _audio = wave_test_backend();
        unsafe {
            for paused in [false, true] {
                let fmt = wave_test_pcm(16);
                let mut bytes = [0xabu8; 256];
                let mut storage = [0xf3u8; 50];
                let hdr = wave_test_buffer(&mut storage, &mut bytes, 0, 0);
                let mut h = 0;
                assert_eq!(waveOutOpen(&mut h, 0, fmt.as_ptr().add(1), 0, 0, 0), 0);
                let _close = TestWave(h, false);
                assert_eq!(waveOutPrepareHeader(h, hdr, 48), 0);
                let saved = storage;
                if paused {
                    assert_eq!(waveOutPause(h), 0);
                    assert_eq!(waveOutWrite(h, hdr, 48), 0);
                }
                let port = wave_port(h, false).unwrap();
                {
                    let state = port.state.lock().unwrap();
                    let WaveIo::Out(output) = &state.io else {
                        panic!("expected render port")
                    };
                    output.shared.invalid.store(true, Ordering::Release);
                }
                if paused {
                    assert_eq!(waveOutRestart(h), MMSYSERR_NODRIVER);
                    assert_eq!(hdr.add(24).cast::<u32>().read_unaligned(), WHDR_PREPARED | WHDR_DONE);
                } else {
                    assert_eq!(waveOutWrite(h, hdr, 48), MMSYSERR_NODRIVER);
                    assert_eq!(storage, saved);
                }
                {
                    let state = port.state.lock().unwrap();
                    assert!(state.failed && !state.running && state.queue.buffers.is_empty());
                    assert!(state.queue.notifications.is_empty());
                }
                assert_eq!(waveOutUnprepareHeader(h, hdr, 48), 0);
                assert_eq!(waveOutClose(h), 0);
            }
        }
    }

    #[test]
    fn winmm_waveout_repeated_pause_break_reset_returns_headers_once_offline() {
        static DONE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn completion(_: HANDLE, msg: u32, _: usize, ptr: usize, _: usize) {
            if msg == WOM_DONE {
                crate::thread::defer_lock(&DONE).push(ptr);
            }
        }
        let _audio = wave_test_backend();
        crate::thread::defer_lock(&DONE).clear();
        unsafe {
            let fmt = wave_test_pcm(16);
            let mut data = [[0x27u8; 256]; 2];
            let mut storage = [[0xacu8; 50]; 2];
            let a = wave_test_buffer(&mut storage[0], &mut data[0], WHDR_BEGINLOOP, 3);
            let b = wave_test_buffer(&mut storage[1], &mut data[1], WHDR_ENDLOOP, 0);
            let mut h = 0;
            assert_eq!(
                waveOutOpen(
                    &mut h,
                    0,
                    fmt.as_ptr().add(1),
                    completion as *const () as usize,
                    0,
                    0x30000
                ),
                0
            );
            let _close = TestWave(h, false);
            for header in [a, b] {
                assert_eq!(waveOutPrepareHeader(h, header, 48), 0);
            }
            for round in 0..32 {
                assert_eq!(waveOutPause(h), 0);
                for header in [a, b] {
                    assert_eq!(waveOutWrite(h, header, 48), 0);
                }
                assert_eq!(waveOutRestart(h), 0);
                if round % 2 == 0 {
                    assert_eq!(waveOutBreakLoop(h), 0);
                }
                if round % 3 == 0 {
                    assert_eq!(waveOutPause(h), 0);
                }
                assert_eq!(waveOutReset(h), 0);
                let mut completed = crate::thread::defer_lock(&DONE);
                assert_eq!(&*completed, &[a as usize, b as usize]);
                completed.clear();
                for header in [a, b] {
                    let flags = header.add(24).cast::<u32>().read_unaligned();
                    assert_eq!(flags & (WHDR_INQUEUE | WHDR_DONE), WHDR_DONE);
                    assert_eq!(header.add(32).cast::<usize>().read_unaligned(), 0);
                }
            }
            for header in [a, b] {
                assert_eq!(waveOutUnprepareHeader(h, header, 48), 0);
            }
            assert_eq!(waveOutClose(h), 0);
        }
    }

    #[test]
    fn winmm_wave_extensible_queries_validate_format_without_opening_offline() {
        let _audio = wave_test_backend();
        unsafe {
            let expected = WaveFormat::float_mix(48_000, 6, 0x3f);
            let mut bytes = [0xceu8; 42];
            bytes[1..41].copy_from_slice(&expected.extensible_bytes());
            let src = bytes.as_mut_ptr().add(1);
            let fmt = wave_format(src).unwrap();
            assert_eq!(
                (fmt.rate, fmt.channels, fmt.mask, fmt.sample),
                (48_000, 6, 0x3f, SampleType::F32)
            );
            type Open = unsafe extern "win64" fn(*mut usize, u32, *const u8, usize, usize, u32) -> u32;
            for call in [waveInOpen as Open, waveOutOpen] {
                let mut handle = 0xbeef_a55a_5aa5_ccdd;
                assert_eq!(call(&mut handle, 0, src, 0, 0, WAVE_FORMAT_QUERY), 0);
                assert_eq!(handle, 0xbeef_a55a_5aa5_ccdd);
                src.add(16).cast::<u16>().write_unaligned(21);
                assert_eq!(call(&mut handle, 0, src, 0, 0, WAVE_FORMAT_QUERY), WAVERR_BADFORMAT);
                src.add(16).cast::<u16>().write_unaligned(22);
                src.add(18).cast::<u16>().write_unaligned(33);
                assert_eq!(call(&mut handle, 0, src, 0, 0, WAVE_FORMAT_QUERY), WAVERR_BADFORMAT);
                src.add(18).cast::<u16>().write_unaligned(32);
                let original = src.add(24).read();
                src.add(24).write(original ^ 0xff);
                assert_eq!(call(&mut handle, 0, src, 0, 0, WAVE_FORMAT_QUERY), WAVERR_BADFORMAT);
                src.add(24).write(original);
                src.cast::<u16>().write_unaligned(0x55); // MPEG Layer III requires a decoder.
                assert_eq!(call(&mut handle, 0, src, 0, 0, WAVE_FORMAT_QUERY), WAVERR_BADFORMAT);
                src.cast::<u16>().write_unaligned(format::WAVE_FORMAT_EXTENSIBLE);
                assert_eq!(handle, 0xbeef_a55a_5aa5_ccdd);
                assert_eq!((bytes[0], bytes[41]), (0xce, 0xce));
            }
        }
    }

    #[test]
    fn winmm_system_time_and_driver_callbacks() {
        unsafe extern "win64" fn driver(dev: HANDLE, msg: u32, user: usize, p1: usize, p2: usize) {
            (user as *mut [usize; 4]).write_unaligned([dev as usize, msg as usize, p1, p2]);
        }
        unsafe {
            let mut raw = [0xcbu8; 14];
            let t = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(timeGetSystemTime(t, 11), 0);
            assert_eq!(raw, [0xcb; 14]);
            assert_eq!(timeGetSystemTime(std::ptr::null_mut(), 12), TIMERR_NOCANDO);
            let before = timeGetTime();
            assert_eq!(timeGetSystemTime(t, 12), 0);
            assert_eq!(t.read_unaligned(), 1);
            let ms = t.add(1).read_unaligned();
            assert!(ms.wrapping_sub(before) <= timeGetTime().wrapping_sub(before));
            assert_eq!(raw[0], 0xcb);
            assert_eq!(&raw[9..], &[0xcb; 5]);
            assert_eq!(mmsystemGetVersion(), 0x030a);
            assert_eq!(mmGetCurrentTask(), crate::kernel32::threads::GetCurrentThreadId());
            let dev = 0x100001234usize as HANDLE;
            for msg in 0..=12 {
                let result = matches!(msg, 1 | 2 | 5 | 6 | 9 | 10) as isize;
                assert_eq!(DefDriverProc(1, dev, msg, 0, 0), result);
                assert_eq!(DrvDefDriverProc(1, dev, msg, 0, 0), result);
            }
            let mut args = [0usize; 4];
            let user = args.as_mut_ptr() as usize;
            let cb = driver as *const () as usize;
            assert_eq!(DriverCallback(0, 3, dev, 1, user, 1, 2), FALSE);
            assert_eq!(DriverCallback(cb, 0, dev, 1, user, 1, 2), FALSE);
            assert_eq!(DriverCallback(cb, 7, dev, 1, user, 1, 2), FALSE);
            assert_eq!(args, [0; 4]);
            assert_eq!(DriverCallback(cb, 0x13, dev, 7, user, usize::MAX, 12), TRUE);
            assert_eq!(args, [dev as usize, 7, usize::MAX, 12]);
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            assert_eq!(DriverCallback(ev as usize, 5, dev, 1, user, 1, 2), TRUE);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn multimedia_tasks_and_notifications_use_the_thread_queue() {
        use crate::user32::message::{current_queue, PeekMessageW};
        use std::sync::atomic::AtomicUsize;
        static CLIENT: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn task(client: usize) {
            CLIENT.store(client, Ordering::Release);
        }
        unsafe {
            let _queue = current_queue();
            let tid = mmGetCurrentTask();
            assert_eq!(mmTaskSignal(tid), TRUE);
            mmTaskBlock(tid);
            mmTaskYield();
            let mut m = crate::user32::MSG::default();
            assert_eq!(PeekMessageW(&mut m, NULL, 0x400, 0x400, 1), FALSE);
            assert_eq!(mciDriverNotify(NULL, 0x1234, 8), TRUE);
            assert_eq!(PeekMessageW(&mut m, NULL, 0x3b9, 0x3b9, 1), TRUE);
            assert_eq!((m.message, m.wparam, m.lparam), (0x3b9, 8, 0x1234));
            let dev = 0x1234567887654321usize;
            assert_eq!(DriverCallback(tid as usize, 2, dev as HANDLE, 0x3bd, 0, usize::MAX, 0), TRUE);
            assert_eq!(PeekMessageW(&mut m, NULL, 0x3bd, 0x3bd, 1), TRUE);
            assert_eq!((m.message, m.wparam, m.lparam), (0x3bd, dev, -1));

            let mut raw = [0xcdu8; 10];
            let event = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(mmTaskCreate(0, event, 123), 1);
            assert_eq!(raw, [0xcd; 10]);
            CLIENT.store(0, Ordering::Release);
            assert_eq!(mmTaskCreate(task as *const () as usize, event, dev), 0);
            let h = event.read_unaligned();
            assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
            assert_eq!(WaitForSingleObject(h, 5000), WAIT_OBJECT_0);
            assert_eq!(CLIENT.load(Ordering::Acquire), dev);
            assert_eq!(WaitForSingleObject(h, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn error_text_keeps_device_namespaces_and_guest_bounds() {
        unsafe {
            let mut a = [0xcdu8; 64];
            let mut w = [0xcdu8; 129];
            let odd = w.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(waveInGetErrorTextA(0, std::ptr::null_mut(), 0), MMSYSERR_INVALPARAM);
            assert_eq!(waveOutGetErrorTextA(999, a.as_mut_ptr(), 0), 0);
            assert_eq!(waveOutGetErrorTextA(64, a.as_mut_ptr(), 2), MMSYSERR_BADERRNUM);
            assert_eq!(midiInGetErrorTextA(32, a.as_mut_ptr(), 2), MMSYSERR_BADERRNUM);
            assert_eq!(mciGetErrorStringA(32, a.as_mut_ptr(), 2), FALSE);
            assert_eq!(a, [0xcd; 64]);
            assert_eq!(waveInGetErrorTextA(32, a.as_mut_ptr(), 5), 0);
            assert_eq!(&a[..6], b"The \0\xcd");
            assert_eq!(waveOutGetErrorTextW(32, odd, 5), 0);
            assert_eq!(crate::strings::from_wide(odd), "The ");
            assert_eq!((w[0], w[11]), (0xcd, 0xcd));
            assert_eq!(waveInGetErrorTextW(1, odd, 1), MMSYSERR_BADERRNUM);
            assert_eq!(odd.read_unaligned(), 0);
            assert_eq!(midiOutGetErrorTextW(64, odd, 64), 0);
            assert!(crate::strings::from_wide(odd).starts_with("The MIDI header"));
            assert_eq!(midiInGetErrorTextW(1, odd, 64), 0);
            assert_eq!(crate::strings::from_wide(odd), "Undefined external error.");
            assert_eq!(midiOutGetErrorTextA(1, a.as_mut_ptr(), 64), 0);
            assert_eq!(crate::strings::from_ansi(a.as_ptr()), "Undefined external error.");
            assert_eq!(mciGetErrorStringW(257, odd, 64), TRUE);
            assert!(crate::strings::from_wide(odd).starts_with("Invalid MCI device ID."));
            assert_eq!(mciGetErrorStringA(257, a.as_mut_ptr(), 8), TRUE);
            assert_eq!(&a[..8], b"Invalid\0");
            assert_eq!(mciGetErrorStringA(258, a.as_mut_ptr(), 8), FALSE);
        }
    }

    #[test]
    fn winmm_shared_timer_event_and_callback() {
        unsafe extern "win64" fn timer_cb(_id: u32, _msg: u32, user: usize, _dw1: usize, _dw2: usize) {
            let hits = &*(user as *const AtomicU32);
            hits.fetch_add(1, Ordering::AcqRel);
        }

        unsafe {
            // 1. One-shot event-set timer.
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let id1 = timeSetEvent(15, 1, ev as usize, 0, 0x10 /* TIME_CALLBACK_EVENT_SET */);
            assert_ne!(id1, 0);
            assert_eq!(WaitForSingleObject(ev, 5_000), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(ev), TRUE);

            // 2. Periodic callback timer routed through call_guest8 + TIME_KILL_SYNCHRONOUS.
            let hits = AtomicU32::new(0);
            let id2 = timeSetEvent(
                10,
                1,
                timer_cb as *const () as usize,
                &hits as *const AtomicU32 as usize,
                1 | 0x100, /* TIME_PERIODIC | TIME_KILL_SYNCHRONOUS */
            );
            assert_ne!(id2, 0);
            let deadline = Instant::now() + Duration::from_secs(3);
            while hits.load(Ordering::Acquire) < 2 {
                assert!(Instant::now() < deadline, "periodic winmm timer did not fire twice");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(timeKillEvent(id2), TIMERR_NOERROR);
            // Killing an already-killed id returns MMSYSERR_INVALPARAM (96).
            assert_eq!(timeKillEvent(id2), 96);
        }
    }

    #[test]
    fn time_begin_and_end_period_track_min_period_and_precise_sleep() {
        unsafe {
            assert_eq!(timeBeginPeriod(0), TIMERR_NOCANDO);
            assert_eq!(timeBeginPeriod(1_000_001), TIMERR_NOCANDO);
            assert_eq!(timeEndPeriod(0), TIMERR_NOCANDO);
            assert_eq!(timeEndPeriod(1), TIMERR_NOCANDO);
            assert_eq!(requested_timer_period_ms(), None);
            assert!(!high_res_timer_active());

            assert_eq!(timeBeginPeriod(5), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), Some(5));
            assert!(high_res_timer_active());
            if std::env::var_os("PORT_PRECISE_SLEEP").is_none()
                && std::env::var_os("AW2_PRECISE_SLEEP").is_none()
            {
                assert!(crate::kernel32::time::should_use_precise_sleep(1));
                assert!(crate::kernel32::time::should_use_precise_sleep(15));
                assert!(!crate::kernel32::time::should_use_precise_sleep(16));
                assert!(!crate::kernel32::time::should_use_precise_sleep(0));
            }

            // Finer period lowers the active minimum; nested refs must unwind cleanly.
            assert_eq!(timeBeginPeriod(1), TIMERR_NOERROR);
            assert_eq!(timeBeginPeriod(1), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), Some(1));
            assert_eq!(timeEndPeriod(1), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), Some(1));
            assert_eq!(timeEndPeriod(1), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), Some(5));

            // Coarser period (>15ms) does not engage high-res sleep once finer periods end.
            assert_eq!(timeBeginPeriod(20), TIMERR_NOERROR);
            assert_eq!(timeEndPeriod(5), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), Some(20));
            assert!(!high_res_timer_active());

            assert_eq!(timeEndPeriod(20), TIMERR_NOERROR);
            assert_eq!(requested_timer_period_ms(), None);
            assert!(!high_res_timer_active());
            assert_eq!(timeEndPeriod(20), TIMERR_NOCANDO);
        }
    }

    fn build_sample_riff_wave() -> Vec<u8> {
        // Construct RIFF('WAVE', chunk('JUNK', 3 bytes + 1 pad), chunk('fmt ', 4 bytes), chunk('data', 5 bytes + 1 pad))
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"JUNK");
        body.extend_from_slice(&3u32.to_le_bytes());
        body.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0x00]); // odd size 3 + 1 pad byte
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&4u32.to_le_bytes());
        body.extend_from_slice(&[1, 0, 2, 0]);
        body.extend_from_slice(b"data");
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&[10, 20, 30, 40, 50, 0]);

        let mut riff = Vec::new();
        riff.extend_from_slice(b"RIFF");
        riff.extend_from_slice(&(body.len() as u32).to_le_bytes());
        riff.extend_from_slice(&body);
        riff
    }

    #[test]
    fn fourcc_tags_are_bounded_padded_and_optional_uppercase() {
        unsafe {
            assert_eq!(mmioStringToFOURCCA(std::ptr::null(), 0), 0);
            assert_eq!(mmioStringToFOURCCW(std::ptr::null(), 0), 0);
            assert_eq!(mmioStringToFOURCCA(b"\0".as_ptr(), 0), u32::from_le_bytes(*b"    "));
            assert_eq!(mmioStringToFOURCCA(b"fmt\0".as_ptr(), 0), u32::from_le_bytes(*b"fmt "));
            assert_eq!(mmioStringToFOURCCA(b"riff".as_ptr(), MMIO_TOUPPER), FOURCC_RIFF);
            assert_eq!(mmioStringToFOURCCA(b"list-extra".as_ptr(), MMIO_TOUPPER), FOURCC_LIST);
            let raw = [0, b'm', 0, b'e', 0, b'm', 0, 0, 0];
            assert_eq!(mmioStringToFOURCCW(raw.as_ptr().add(1).cast(), MMIO_TOUPPER), FOURCC_MEM);
            assert_eq!(mmioStringToFOURCCW([65, 66, 67, 68].as_ptr(), 0), u32::from_le_bytes(*b"ABCD"));
        }
    }

    #[test]
    fn mmio_wide_file_open_and_non_replacing_rename() {
        unsafe {
            let tmp = std::env::temp_dir().join(format!("mmio_wide_{}", std::process::id()));
            std::fs::create_dir_all(&tmp).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("M:\\MmioWide", &tmp);
            std::fs::write(tmp.join("original.wav"), b"wave").unwrap();
            std::fs::write(tmp.join("existing.wav"), b"existing").unwrap();
            let a = b"M:\\MmioWide\\original.wav\0";
            let b = b"M:\\MmioWide\\existing.wav\0";
            let c = crate::strings::to_wide_z("M:\\MmioWide\\original.wav");
            let d = crate::strings::to_wide_z("M:\\MmioWide\\音声.wav");
            let _ = std::fs::remove_file(tmp.join("音声.wav"));
            assert_eq!(mmioRenameA(a.as_ptr(), b.as_ptr(), std::ptr::null(), 0), MMIOERR_FILENOTFOUND);
            assert_eq!(std::fs::read(tmp.join("existing.wav")).unwrap(), b"existing");
            assert_eq!(mmioRenameW(c.as_ptr(), d.as_ptr(), std::ptr::null(), 0), 0);
            let h = mmioOpenW(d.as_ptr(), std::ptr::null_mut(), 0);
            assert_ne!(h, 0);
            let mut bytes = [0; 4];
            assert_eq!(mmioRead(h, bytes.as_mut_ptr(), 4), 4);
            assert_eq!(&bytes, b"wave");
            assert_eq!(mmioClose(h, 0), 0);
            let mut info: MmioInfo = std::mem::zeroed();
            info.fcc_io_proc = FOURCC_MEM;
            assert_eq!(mmioRenameW(d.as_ptr(), c.as_ptr(), &info, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioRenameW(d.as_ptr(), c.as_ptr(), std::ptr::null(), 0), 0);
            assert_eq!(mmioOpenW(d.as_ptr(), std::ptr::null_mut(), MMIO_EXIST), 0);
            let _ = std::fs::remove_dir_all(tmp);
        }
    }

    #[test]
    fn mmio_rejects_empty_dos_renames_and_read_ranges_past_long_max() {
        unsafe {
            let mut info: MmioInfo = std::mem::zeroed();
            let empty = b"\0".as_ptr();
            for flags in [MMIO_EXIST, MMIO_DELETE, MMIO_CREATE, 0] {
                assert_eq!(mmioOpenA(empty, std::ptr::null_mut(), flags), 0);
            }
            let name = b"M:\\MmioBounds\\data.wav\0".as_ptr();
            let wide = crate::strings::to_wide_z(r"M:\MmioBounds\data.wav");
            for (old, new) in [(empty, name), (name, empty)] {
                assert_eq!(mmioRenameA(old, new, std::ptr::null(), 0), MMSYSERR_INVALPARAM);
                assert_eq!(
                    mmio_builtin_proc(&mut info, MMIOM_RENAME, old as isize, new as isize),
                    MMSYSERR_INVALPARAM as isize
                );
            }
            assert_eq!(mmioRenameW([0u16].as_ptr(), wide.as_ptr(), &info, 0), MMSYSERR_INVALPARAM);
            let tmp = std::env::temp_dir().join(format!("mmio_bounds_{}", std::process::id()));
            std::fs::create_dir_all(&tmp).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"M:\MmioBounds", &tmp);
            std::fs::write(tmp.join("data.wav"), b"sentinel").unwrap();
            let _ = std::fs::remove_file(tmp.join("dangling.wav"));
            std::os::unix::fs::symlink(tmp.join("absent.wav"), tmp.join("dangling.wav")).unwrap();
            let dangling = crate::strings::to_wide_z(r"M:\MmioBounds\dangling.wav");
            assert_eq!(mmioOpenW(dangling.as_ptr(), std::ptr::null_mut(), MMIO_CREATE), 0);
            assert!(!tmp.join("absent.wav").exists());
            let handle = mmioOpenA(name, std::ptr::null_mut(), MMIO_ALLOCBUF);
            assert_ne!(handle, 0);
            assert_eq!(mmioSeek(handle, i32::MAX, MMIO_SEEK_SET), i32::MAX);
            assert_eq!(mmioGetInfo(handle, &mut info, 0), 0);
            assert_eq!(mmioSetInfo(handle, &info, 0), 0);
            info.pch_end_read = info.pch_buffer.add(1);
            assert_eq!(mmioSetInfo(handle, &info, 0), MMSYSERR_INVALPARAM);
            let mut data = [0xa5u8; 8193];
            assert_eq!(mmioRead(handle, data.as_mut_ptr(), 1), 0);
            assert_eq!(mmioRead(handle, data.as_mut_ptr(), data.len() as i32), 0);
            assert_eq!(data[0], 0xa5);
            assert_eq!(mmioSeek(handle, 0, MMIO_SEEK_CUR), i32::MAX);
            assert_eq!(mmioClose(handle, 0), 0);
            std::fs::remove_dir_all(tmp).unwrap();
        }
    }

    #[test]
    fn mmio_fixed_memory_writes_stop_at_capacity_and_validate_guest_cursors() {
        unsafe {
            let mut data = [0xa5u8; 11];
            let mut input: MmioInfo = std::mem::zeroed();
            input.fcc_io_proc = FOURCC_MEM;
            input.pch_buffer = data.as_mut_ptr().add(1);
            input.cch_buffer = 9;
            let h = mmioOpenW(std::ptr::null(), &mut input, MMIO_READWRITE);
            assert_ne!(h, 0);
            let mut view = [0xeeu8; 102];
            let info = view.as_mut_ptr().add(1).cast::<MmioInfo>();
            assert_eq!(mmioGetInfo(h, info, 0), 0);
            assert_eq!(mmioSendMessage(h, MMIOM_USER, 1, 2), MMSYSERR_NOTSUPPORTED as isize);
            assert_eq!((view[0], view[101]), (0xee, 0xee));
            let mut state = info.read_unaligned();
            let base = state.pch_buffer;
            assert_eq!(base, data.as_mut_ptr().add(1));
            assert_eq!((state.pch_next, state.pch_end_read, state.pch_end_write), (base, base.add(9), base.add(9)));
            assert_eq!((state.hmmio, state.cch_buffer, state.dw_flags), (h, 9, MMIO_READWRITE));
            assert_ne!({ state.p_io_proc }, 0);
            state.pch_next = base.wrapping_add(10);
            info.write_unaligned(state);
            assert_eq!(mmioSetInfo(h, info, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 0);
            state.pch_next = base.add(1);
            info.write_unaligned(state);
            assert_eq!(mmioSetInfo(h, info, 0), 0);
            assert_eq!(mmioWrite(h, b"1234567890".as_ptr(), 10), 8);
            assert_eq!(mmioWrite(h, b"X".as_ptr(), 1), 0);
            assert_eq!(mmioWrite(h, std::ptr::null(), 1), -1);
            assert_eq!(mmioWrite(h, std::ptr::null(), 0), 0);
            assert_eq!(mmioWrite(h, b"x".as_ptr(), -1), -1);
            assert_eq!(&data, b"\xa5\xa512345678\xa5");
            assert_eq!(mmioGetInfo(h, info, 0), 0);
            assert_eq!(info.read_unaligned().dw_flags & MMIO_DIRTY, MMIO_DIRTY);
            assert_eq!(mmioFlush(h, 0), 0);
            assert_eq!(mmioGetInfo(h, info, 0), 0);
            assert_eq!(info.read_unaligned().dw_flags & MMIO_DIRTY, 0);
            assert_eq!(mmioSeek(h, 2, MMIO_SEEK_END), 7);
            assert_eq!(mmioSeek(h, -1, MMIO_SEEK_END), -1);
            let mut tail = [0; 3];
            assert_eq!(mmioRead(h, tail.as_mut_ptr(), 3), 2);
            assert_eq!(&tail, b"78\0");
            assert_eq!(mmioSetBuffer(h, std::ptr::null_mut(), -1, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioSetBuffer(h, std::ptr::null_mut(), 0, 0), 0);
            assert_eq!(mmioAdvance(h, info, 0), MMIOERR_UNBUFFERED);
            assert_eq!(mmioSetBuffer(h, std::ptr::null_mut(), 256, 0), 0);
            assert_eq!(mmioGetInfo(h, info, 0), 0);
            let own = info.read_unaligned();
            assert_eq!((own.cch_buffer, own.dw_flags), (256, MMIO_READWRITE | MMIO_ALLOCBUF));
            assert!(!own.pch_buffer.is_null());
            assert_eq!(mmioSetBuffer(h, own.pch_buffer, 256, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioSetBuffer(h, own.pch_buffer.wrapping_sub(1), 2, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioSetBuffer(h, usize::MAX as *mut u8, 2, 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioClose(h, 0), 0);
            assert_eq!(mmioGetInfo(h, info, 0), MMSYSERR_INVALHANDLE);
            assert_eq!(mmioSetInfo(h, info, 0), MMSYSERR_INVALHANDLE);
            assert_eq!(mmioWrite(h, b"x".as_ptr(), 1), -1);
            assert_eq!(mmioFlush(h, 0), MMSYSERR_INVALHANDLE);

            let read_only = mmioOpenA(std::ptr::null(), &mut input, 0);
            assert_ne!(read_only, 0);
            assert_eq!(mmioWrite(read_only, b"change".as_ptr(), 6), -1);
            let mut ck = MmckInfo::default();
            assert_eq!(mmioCreateChunk(read_only, &mut ck, 0), MMIOERR_CANNOTWRITE);
            assert_eq!(&data, b"\xa5\xa512345678\xa5");
            assert_eq!(mmioClose(read_only, 0), 0);
        }
    }

    #[test]
    fn mmio_rejects_out_of_parent_and_truncated_headers_without_consuming_bytes() {
        unsafe {
            let mut bytes = *b"data\x04\0\0\0abcdLIST\x04\0\0\0xy";
            let mut info: MmioInfo = std::mem::zeroed();
            info.fcc_io_proc = FOURCC_MEM;
            info.pch_buffer = bytes.as_mut_ptr();
            info.cch_buffer = bytes.len() as i32;
            let h = mmioOpenA(std::ptr::null(), &mut info, 0);
            assert_ne!(h, 0);
            let mut out = MmckInfo::default();
            let mut parent = MmckInfo { dw_data_offset: 2, cksize: 12, ..Default::default() };
            assert_eq!(mmioDescend(h, &mut out, &parent, 0), MMIOERR_CHUNKNOTFOUND);
            parent.dw_data_offset = 0;
            parent.cksize = 10;
            assert_eq!(mmioDescend(h, &mut out, &parent, 0), MMIOERR_CHUNKNOTFOUND);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 0);
            parent.cksize = 12;
            assert_eq!(mmioDescend(h, &mut out, &parent, MMIO_FINDCHUNK), 0);
            assert_eq!((out.ckid, out.cksize), (u32::from_le_bytes(*b"data"), 4));
            assert_eq!(mmioAscend(h, &mut out, 0), 0);
            assert_eq!(mmioDescend(h, &mut out, std::ptr::null(), 0), MMIOERR_CHUNKNOTFOUND);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 12);
            assert_eq!(mmioSeek(h, 2, MMIO_SEEK_END), 20);
            assert_eq!(mmioDescend(h, &mut out, std::ptr::null(), 0), MMIOERR_CHUNKNOTFOUND);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 20);
            assert_eq!(mmioDescend(h, std::ptr::null_mut(), std::ptr::null(), 0), MMSYSERR_INVALPARAM);
            assert_eq!(mmioClose(h, 0), 0);
            assert_eq!(mmioRead(h, std::ptr::null_mut(), 0), -1);
        }
    }

    #[test]
    fn mmio_custom_procedures_follow_extension_stack_and_release_after_close() {
        use std::sync::atomic::AtomicUsize;
        const CODE: u32 = u32::from_le_bytes(*b"XYZ ");
        static CLOSED: AtomicUsize = AtomicUsize::new(0);
        static DATA: &[u8] = b"RIFF\x10\0\0\0WAVEdata\x03\0\0\0abc\0";
        unsafe extern "win64" fn reject(_p: *mut MmioInfo, _msg: u32, _a: isize, _b: isize) -> isize {
            MMIOERR_CANNOTOPEN as isize
        }
        unsafe extern "win64" fn custom(p: *mut MmioInfo, msg: u32, a: isize, b: isize) -> isize {
            let mut view = p.read_unaligned();
            let mut words = view.adw_info;
            let pos = view.l_disk_offset as usize;
            let result = match msg {
                MMIOM_OPEN => {
                    if a == 0 || crate::strings::from_wide(a as LPCWSTR) != "file+name.xyz+one.two" {
                        return MMIOERR_FILENOTFOUND as isize;
                    }
                    words[0] = 0xcafe;
                    0
                }
                MMIOM_RENAME => {
                    if crate::strings::from_wide(a as LPCWSTR) == "file+name.xyz+one.two"
                        && crate::strings::from_wide(b as LPCWSTR) == "renamed"
                    {
                        0
                    } else {
                        257
                    }
                }
                MMIOM_READ => {
                    let n = DATA.len().saturating_sub(pos).min(b as usize);
                    if n != 0 {
                        std::ptr::copy_nonoverlapping(DATA.as_ptr().add(pos), a as *mut u8, n);
                    }
                    words[1] += n as u32;
                    n as isize
                }
                MMIOM_SEEK => match b {
                    0 => a,
                    1 => pos as isize + a,
                    2 => DATA.len() as isize - a,
                    _ => -1,
                },
                MMIOM_USER => {
                    // This callback can query the registry and other handles
                    // even though recursive operations on its own stream fail.
                    if mmioInstallIOProcA(CODE, 0, MMIO_FINDPROC) != view.p_io_proc {
                        return -1;
                    }
                    let mut nested: MmioInfo = std::mem::zeroed();
                    words[2] = mmioGetInfo(view.hmmio, &mut nested, 0);
                    nested.fcc_io_proc = FOURCC_MEM;
                    let other = mmioOpenA(std::ptr::null(), &mut nested, 0);
                    if other == 0 || mmioClose(other, 0) != 0 {
                        return -1;
                    }
                    a ^ b
                }
                MMIOM_CLOSE => {
                    CLOSED.store(view.hmmio, Ordering::Release);
                    0
                }
                _ => -1,
            };
            view.adw_info = words;
            p.write_unaligned(view);
            result
        }

        unsafe {
            let cb = custom as *const () as usize;
            let denied = reject as *const () as usize;
            let filename = b"file+name.xyz+one.two\0";
            assert_eq!(mmioInstallIOProcA(CODE, 0, MMIO_FINDPROC), 0);
            assert_eq!(mmioInstallIOProcA(CODE, 0, MMIO_INSTALLPROC), 0);
            assert_eq!(mmioInstallIOProcW(CODE, cb, MMIO_INSTALLPROC), cb);
            assert_eq!(mmioInstallIOProcA(CODE, denied, MMIO_INSTALLPROC), denied);
            assert_eq!(mmioInstallIOProcW(CODE, 0, MMIO_FINDPROC), denied);
            let mut info: MmioInfo = std::mem::zeroed();
            assert_eq!(mmioOpenA(filename.as_ptr(), &mut info, 0), 0);
            assert_eq!({ info.w_error_ret }, MMIOERR_CANNOTOPEN);
            assert_eq!(mmioInstallIOProcA(0, denied, MMIO_REMOVEPROC), denied);
            assert_eq!(mmioInstallIOProcA(CODE, 0, MMIO_FINDPROC), cb);
            assert_eq!(mmioRenameA(filename.as_ptr(), b"renamed\0".as_ptr(), std::ptr::null(), 0), 0);

            let h = mmioOpenA(filename.as_ptr(), std::ptr::null_mut(), MMIO_ALLOCBUF);
            assert_ne!(h, 0);
            assert_eq!(mmioInstallIOProcA(CODE, 0, MMIO_REMOVEPROC), 0);
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!((info.fcc_io_proc, info.p_io_proc, info.hmmio), (CODE, cb, h));
            assert_eq!({ info.adw_info }, [0xcafe, 0, 0]);
            assert_eq!(mmioSendMessage(h, MMIOM_CLOSE, 0, 0), MMSYSERR_INVALPARAM as isize);
            assert_eq!(mmioSendMessage(h, MMIOM_USER, isize::MAX, 0x1234), isize::MAX ^ 0x1234);
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!({ info.adw_info }, [0xcafe, 0, MMSYSERR_HANDLEBUSY]);
            let mut riff = MmckInfo { fcc_type: u32::from_le_bytes(*b"WAVE"), ..Default::default() };
            let mut data = MmckInfo::default();
            assert_eq!(mmioDescend(h, &mut riff, std::ptr::null(), MMIO_FINDRIFF), 0);
            assert_eq!(mmioDescend(h, &mut data, &riff, 0), 0);
            assert_eq!((data.ckid, data.cksize), (u32::from_le_bytes(*b"data"), 3));
            assert_eq!(mmioSeek(h, 4, MMIO_SEEK_END), 20);
            let mut bytes = [0; 3];
            assert_eq!(mmioRead(h, bytes.as_mut_ptr(), 3), 3);
            assert_eq!(&bytes, b"abc");
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!({ info.adw_info }, [0xcafe, 28, MMSYSERR_HANDLEBUSY]);
            assert_eq!(mmioClose(h, 0), 0);
            assert_eq!(CLOSED.load(Ordering::Acquire), h);
            assert_eq!(mmioSendMessage(h, MMIOM_USER, 0, 0), MMSYSERR_INVALHANDLE as isize);
            assert_eq!(mmioInstallIOProcW(CODE, 0, MMIO_REMOVEPROC), cb);
            assert_eq!(mmioInstallIOProcA(CODE, 0, MMIO_FINDPROC), 0);
            assert_ne!(mmioInstallIOProcW(FOURCC_DOS, 0, MMIO_FINDPROC), 0);
            assert_ne!(mmioInstallIOProcA(FOURCC_MEM, 0, MMIO_FINDPROC), 0);
            assert_eq!(mmioInstallIOProcA(FOURCC_MEM, 0, MMIO_REMOVEPROC), 0);
            assert_ne!(mmioInstallIOProcA(FOURCC_MEM, 0, MMIO_FINDPROC), 0);
        }
    }

    #[test]
    fn mmio_explicit_proc_checks_byte_counts_and_propagates_private_state() {
        unsafe extern "win64" fn custom(p: *mut MmioInfo, msg: u32, a: isize, b: isize) -> isize {
            let mut info = p.read_unaligned();
            let mut words = info.adw_info;
            let result = match msg {
                MMIOM_OPEN => {
                    if a == 0 {
                        0
                    } else {
                        MMIOERR_CANNOTOPEN as isize
                    }
                }
                MMIOM_WRITE => {
                    words[0] +=
                        std::slice::from_raw_parts(a as *const u8, b as usize).iter().map(|&c| c as u32).sum::<u32>();
                    b
                }
                MMIOM_READ => {
                    info.w_error_ret = MMIOERR_CANNOTREAD;
                    b + 1 // invalid procedure result, rejected by the MMIO layer
                }
                MMIOM_SEEK => match b {
                    0 => a,
                    1 => info.l_disk_offset as isize + a,
                    _ => -1,
                },
                MMIOM_CLOSE => 260, // MMIOERR_CANNOTCLOSE
                _ => -1,
            };
            info.adw_info = words;
            p.write_unaligned(info);
            result
        }

        unsafe {
            let mut info: MmioInfo = std::mem::zeroed();
            info.p_io_proc = custom as *const () as usize;
            info.adw_info = [10, 0, 0];
            let h = mmioOpenW(std::ptr::null(), &mut info, MMIO_READWRITE);
            assert_ne!(h, 0);
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            info.adw_info = [10, 0xf00d, 0];
            assert_eq!(mmioSetInfo(h, &info, 0), 0);
            assert_eq!(mmioWrite(h, b"ab".as_ptr(), 2), 2);
            assert_eq!(mmioSeek(h, -1, MMIO_SEEK_CUR), 1);
            let mut bytes = [0xcdu8; 2];
            assert_eq!(mmioRead(h, bytes.as_mut_ptr(), 1), -1);
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!((info.l_disk_offset, info.w_error_ret), (1, MMIOERR_CANNOTREAD));
            assert_eq!({ info.adw_info }, [205, 0xf00d, 0]);
            assert_eq!(bytes, [0xcd; 2]);
            assert_eq!(mmioClose(h, 0), 260);
            assert_eq!(mmioClose(h, 0), MMSYSERR_INVALHANDLE);
        }
    }

    #[test]
    fn mmio_builds_nested_riff_in_fixed_memory_without_overwriting_padding_guards() {
        unsafe {
            let mut bytes = [0xcdu8; 26];
            let mut info: MmioInfo = std::mem::zeroed();
            info.fcc_io_proc = FOURCC_MEM;
            info.pch_buffer = bytes.as_mut_ptr().add(1);
            info.cch_buffer = 24;
            let h = mmioOpenA(std::ptr::null(), &mut info, MMIO_READWRITE | MMIO_CREATE);
            assert_ne!(h, 0);
            let mut outer = MmckInfo { fcc_type: u32::from_le_bytes(*b"WAVE"), ..Default::default() };
            assert_eq!(mmioCreateChunk(h, &mut outer, MMIO_FINDRIFF), 0);
            assert_eq!((outer.ckid, outer.dw_data_offset, outer.dw_flags), (FOURCC_RIFF, 8, MMIO_DIRTY));
            let mut raw = [0x7fu8; 22];
            let sub = raw.as_mut_ptr().add(1).cast::<MmckInfo>();
            sub.write_unaligned(MmckInfo { ckid: u32::from_le_bytes(*b"data"), ..Default::default() });
            assert_eq!(mmioCreateChunk(h, sub, 0), 0);
            assert_eq!(mmioWrite(h, b"abc".as_ptr(), 3), 3);
            assert_eq!(mmioAscend(h, sub, 0), 0);
            let ck = sub.read_unaligned();
            assert_eq!((ck.cksize, ck.dw_data_offset, ck.dw_flags), (3, 20, 0));
            assert_eq!((raw[0], raw[21]), (0x7f, 0x7f));
            assert_eq!(mmioAscend(h, &mut outer, 0), 0);
            assert_eq!((outer.cksize, outer.dw_flags), (16, 0));
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 24);
            assert_eq!(mmioCreateChunk(h, sub, 0), MMIOERR_CANNOTWRITE);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), 24);
            assert_eq!(&bytes, b"\xcdRIFF\x10\0\0\0WAVEdata\x03\0\0\0abc\0\xcd");
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_SET), 0);
            assert_eq!(mmioDescend(h, &mut outer, std::ptr::null(), MMIO_FINDRIFF), 0);
            assert_eq!(mmioDescend(h, sub, &outer, MMIO_FINDCHUNK), 0);
            let mut out = [0; 3];
            assert_eq!(mmioRead(h, out.as_mut_ptr(), 3), 3);
            assert_eq!(&out, b"abc");
            assert_eq!(mmioClose(h, 0), 0);
        }
    }

    // Equivalent to Wine's dlls/winmm/tests/mmio.c test_riff_write. A caller
    // may mix ordinary mmioWrite calls with direct pchNext edits and advances.
    #[test]
    fn mmio_buffered_riff_roundtrip_and_inherited_hfile() {
        unsafe {
            let tmp = std::env::temp_dir().join(format!("mmio_roundtrip_{}", std::process::id()));
            std::fs::create_dir_all(&tmp).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("M:\\MmioRoundtrip", &tmp);
            let name = b"M:\\MmioRoundtrip\\chunk.wav\0";
            let h = mmioOpenA(name.as_ptr(), std::ptr::null_mut(), MMIO_ALLOCBUF | MMIO_CREATE | MMIO_READWRITE);
            assert_ne!(h, 0);
            let mut parent = MmckInfo { fcc_type: u32::from_le_bytes(*b"WAVE"), ..Default::default() };
            let mut data = MmckInfo { ckid: u32::from_le_bytes(*b"data"), ..Default::default() };
            assert_eq!(mmioCreateChunk(h, &mut parent, MMIO_FINDRIFF), 0);
            assert_eq!(mmioCreateChunk(h, &mut data, 0), 0);
            assert_eq!(mmioWrite(h, [0xde; 8].as_ptr(), 8), 8);
            let mut info: MmioInfo = std::mem::zeroed();
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!((info.cch_buffer, info.fcc_io_proc), (MMIO_DEFAULTBUFFER, FOURCC_DOS));
            assert_eq!(info.pch_next as usize - info.pch_buffer as usize, 28);
            assert_eq!(info.dw_flags & MMIO_DIRTY, MMIO_DIRTY);
            std::ptr::write_bytes(info.pch_next, 0xef, 8);
            info.pch_next = info.pch_next.add(8);
            assert_eq!(mmioAdvance(h, &mut info, MMIO_WRITE), 0);
            assert_eq!((info.l_buf_offset, info.l_disk_offset), (36, 36));
            info.dw_flags |= MMIO_DIRTY;
            std::ptr::write_bytes(info.pch_next, 0xba, 8);
            info.pch_next = info.pch_next.add(8);
            assert_eq!(mmioAdvance(h, &mut info, MMIO_WRITE), 0);
            assert_eq!((info.l_buf_offset, info.l_disk_offset), (44, 44));
            info.dw_flags |= MMIO_DIRTY;
            std::ptr::write_bytes(info.pch_next, 0xef, 3);
            info.pch_next = info.pch_next.add(3);
            assert_eq!(mmioSetInfo(h, &info, 0), 0);
            assert_eq!(mmioAscend(h, &mut data, 0), 0);
            assert_eq!(mmioAscend(h, &mut parent, 0), 0);
            assert_eq!((data.cksize, parent.cksize), (27, 40));
            assert_eq!(mmioClose(h, 0), 0);
            let mut expected = b"RIFF\x28\0\0\0WAVEdata\x1b\0\0\0".to_vec();
            expected.extend([0xde; 8]);
            expected.extend([0xef; 8]);
            expected.extend([0xba; 8]);
            expected.extend([0xef, 0xef, 0xef, 0]);
            assert_eq!(std::fs::read(tmp.join("chunk.wav")).unwrap(), expected);

            let mut buf = [0u8; 5];
            info = std::mem::zeroed();
            info.pch_buffer = buf.as_mut_ptr();
            info.cch_buffer = buf.len() as i32;
            let h = mmioOpenA(name.as_ptr(), &mut info, 0);
            assert_ne!(h, 0);
            assert_eq!(mmioAdvance(h, &mut info, 0), 0);
            assert_eq!(&buf, &expected[..5]);
            assert_eq!(mmioSeek(h, 2, MMIO_SEEK_SET), 2);
            assert_eq!(mmioGetInfo(h, &mut info, 0), 0);
            assert_eq!((info.l_buf_offset, info.l_disk_offset), (0, 5));
            assert_eq!(info.pch_next as usize - info.pch_buffer as usize, 2);
            assert_eq!(mmioSeek(h, 16, MMIO_SEEK_END), 32);
            let mut dst = [0; 16];
            assert_eq!(mmioRead(h, dst.as_mut_ptr(), 16), 16);
            assert_eq!(&dst, &expected[32..]);
            assert_eq!(mmioAdvance(h, &mut info, 0), 0);
            assert_eq!((info.pch_next, info.pch_end_read), (buf.as_mut_ptr(), buf.as_mut_ptr()));
            assert_eq!(mmioSeek(h, 12, MMIO_SEEK_SET), 12);
            let adw = info.adw_info;
            let raw = adw[0] as usize as HANDLE;
            assert_eq!(mmioClose(h, MMIO_FHOPEN), 0);
            assert!(disk::get_file(raw).is_some());
            // The returned IOProc is usable on its own with an HFILE and
            // updates lDiskOffset on successful seeks and reads.
            assert_eq!(mmio_builtin_proc(&mut info, 2, 0, 1), 12);
            assert_eq!(mmio_builtin_proc(&mut info, 0, dst.as_mut_ptr() as isize, 4), 4);
            assert_eq!(&dst[..4], b"data");
            assert_eq!({ info.l_disk_offset }, 16);
            assert_eq!(mmio_builtin_proc(&mut info, 2, -4, 1), 12);
            assert_eq!(mmio_builtin_proc(&mut info, 0, 0, 1), -1);
            info = std::mem::zeroed();
            info.fcc_io_proc = FOURCC_DOS;
            info.adw_info = adw;
            let inherited = mmioOpenA(std::ptr::null(), &mut info, 0);
            assert_ne!(inherited, 0);
            assert_eq!(mmioSeek(inherited, 0, MMIO_SEEK_CUR), 12);
            assert_eq!(mmioRead(inherited, dst.as_mut_ptr(), 4), 4);
            assert_eq!(&dst[..4], b"data");
            assert_eq!(mmioClose(inherited, 0), 0);
            assert!(disk::get_file(raw).is_none());
            let _ = std::fs::remove_dir_all(tmp);
        }
    }

    #[test]
    fn mmio_memory_and_file_riff_parsing_with_odd_chunk_padding() {
        let mut wav = build_sample_riff_wave();
        let fcc_wave = u32::from_le_bytes(*b"WAVE");
        let fcc_fmt = u32::from_le_bytes(*b"fmt ");
        let fcc_data = u32::from_le_bytes(*b"data");

        unsafe {
            // 1. In-memory FOURCC_MEM stream.
            let mut info: MmioInfo = std::mem::zeroed();
            info.fcc_io_proc = FOURCC_MEM;
            info.pch_buffer = wav.as_mut_ptr();
            info.cch_buffer = wav.len() as i32;
            let h = mmioOpenA(std::ptr::null(), &mut info, 0);
            assert_ne!(h, 0);

            let mut parent = MmckInfo { fcc_type: fcc_wave, ..Default::default() };
            assert_eq!(mmioDescend(h, &mut parent, std::ptr::null(), MMIO_FINDRIFF), 0);
            let p_ckid = parent.ckid;
            let p_fcc = parent.fcc_type;
            let p_off = parent.dw_data_offset;
            assert_eq!(p_ckid, FOURCC_RIFF);
            assert_eq!(p_fcc, fcc_wave);
            assert_eq!(p_off, 8);

            // Skipping odd-sized JUNK chunk must respect the 1-byte word-alignment pad.
            let mut sub = MmckInfo { ckid: fcc_fmt, ..Default::default() };
            assert_eq!(mmioDescend(h, &mut sub, &parent, MMIO_FINDCHUNK), 0);
            let fmt_size = sub.cksize;
            assert_eq!(fmt_size, 4);
            let mut fmt_buf = [0u8; 4];
            assert_eq!(mmioRead(h, fmt_buf.as_mut_ptr(), 4), 4);
            assert_eq!(fmt_buf, [1, 0, 2, 0]);
            assert_eq!(mmioAscend(h, &mut sub, 0), 0);

            // Descend into 'data', read, seek back, re-read.
            let mut data_ck = MmckInfo { ckid: fcc_data, ..Default::default() };
            assert_eq!(mmioDescend(h, &mut data_ck, &parent, MMIO_FINDCHUNK), 0);
            let data_size = data_ck.cksize;
            let data_off = data_ck.dw_data_offset;
            assert_eq!(data_size, 5);
            let mut data_buf = [0u8; 5];
            assert_eq!(mmioRead(h, data_buf.as_mut_ptr(), 5), 5);
            assert_eq!(data_buf, [10, 20, 30, 40, 50]);
            assert_eq!(mmioSeek(h, data_off as i32 + 2, MMIO_SEEK_SET), data_off as i32 + 2);
            let mut b1 = [0u8; 2];
            assert_eq!(mmioRead(h, b1.as_mut_ptr(), 2), 2);
            assert_eq!(b1, [30, 40]);
            assert_eq!(mmioAscend(h, &mut data_ck, 0), 0);
            assert_eq!(mmioSeek(h, 0, MMIO_SEEK_CUR), wav.len() as i32);
            assert_eq!(mmioClose(h, 0), 0);
            assert_eq!(mmioClose(h, 0), MMSYSERR_INVALHANDLE);

            // 2. File-backed stream via virtual Windows mount.
            let tmp_dir = std::env::temp_dir().join(format!("winmm_mmio_test_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let tmp_file = tmp_dir.join("sample.wav");
            std::fs::write(&tmp_file, &wav).unwrap();
            crate::path::add_mount("M:\\MmioTest", &tmp_dir);
            let cpath = std::ffi::CString::new("M:\\MmioTest\\sample.wav").unwrap();
            assert_eq!(mmioOpenA(cpath.as_ptr().cast(), std::ptr::null_mut(), MMIO_EXIST), 1);
            let hf = mmioOpenA(cpath.as_ptr().cast(), std::ptr::null_mut(), 0);
            assert_ne!(hf, 0);
            let mut fp = MmckInfo { fcc_type: fcc_wave, ..Default::default() };
            assert_eq!(mmioDescend(hf, &mut fp, std::ptr::null(), MMIO_FINDRIFF), 0);
            let mut fd = MmckInfo { ckid: fcc_data, ..Default::default() };
            assert_eq!(mmioDescend(hf, &mut fd, &fp, MMIO_FINDCHUNK), 0);
            let mut fbuf = [0u8; 5];
            assert_eq!(mmioRead(hf, fbuf.as_mut_ptr(), 5), 5);
            assert_eq!(fbuf, [10, 20, 30, 40, 50]);
            assert_eq!(mmioClose(hf, 0), 0);

            // 3. Protected host paths must be blocked for MMIO_DELETE, MMIO_CREATE, and write modes.
            let prot_dir = tmp_dir.join("protected_bundle");
            std::fs::create_dir_all(&prot_dir).unwrap();
            let prot_file = prot_dir.join("runner.bin");
            std::fs::write(&prot_file, b"PROTECTED_BYTES").unwrap();
            crate::path::protect_native_subtree(&prot_dir);
            let prot_win = std::ffi::CString::new("M:\\MmioTest\\protected_bundle\\runner.bin").unwrap();

            let mut err_info: MmioInfo = std::mem::zeroed();
            assert_eq!(mmioOpenA(prot_win.as_ptr().cast(), &mut err_info, MMIO_DELETE), 0);
            let err_del = err_info.w_error_ret;
            assert_eq!(err_del, MMIOERR_CANNOTOPEN);
            assert_eq!(std::fs::read(&prot_file).unwrap(), b"PROTECTED_BYTES");

            err_info = std::mem::zeroed();
            assert_eq!(mmioOpenA(prot_win.as_ptr().cast(), &mut err_info, MMIO_CREATE | MMIO_WRITE), 0);
            let err_cr = err_info.w_error_ret;
            assert_eq!(err_cr, MMIOERR_CANNOTOPEN);
            assert_eq!(std::fs::read(&prot_file).unwrap(), b"PROTECTED_BYTES");

            err_info = std::mem::zeroed();
            assert_eq!(mmioOpenA(prot_win.as_ptr().cast(), &mut err_info, MMIO_READWRITE), 0);
            let err_rw = err_info.w_error_ret;
            assert_eq!(err_rw, MMIOERR_CANNOTOPEN);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }

    #[test]
    fn mmio_info_matches_100_byte_sdk_layout_without_overrunning_canary() {
        // Independently sized 100-byte Win64 packed MMIOINFO plus 8-byte trailing canary
        // (tested at both aligned and odd unaligned offsets).
        const SDK_MMIOINFO_SIZE: usize = 100;
        const OFF_FCC_IO_PROC: usize = 4;
        const OFF_W_ERROR_RET: usize = 16;
        const OFF_CCH_BUFFER: usize = 28;
        const OFF_PCH_BUFFER: usize = 32;
        const OFF_HMMIO: usize = 92;
        const CANARY: [u8; 8] = [0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE];

        let mut wav = build_sample_riff_wave();

        for base_off in [0usize, 1usize] {
            let mut raw = [0u8; 1 + SDK_MMIOINFO_SIZE + CANARY.len()];
            raw[base_off + SDK_MMIOINFO_SIZE..base_off + SDK_MMIOINFO_SIZE + CANARY.len()]
                .copy_from_slice(&CANARY);

            // 1. Successful FOURCC_MEM open: writes wErrorRet=0 at +16 and hmmio at +92, never past +100.
            raw[base_off + OFF_FCC_IO_PROC..base_off + OFF_FCC_IO_PROC + 4]
                .copy_from_slice(&FOURCC_MEM.to_le_bytes());
            raw[base_off + OFF_W_ERROR_RET..base_off + OFF_W_ERROR_RET + 4]
                .copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
            raw[base_off + OFF_CCH_BUFFER..base_off + OFF_CCH_BUFFER + 4]
                .copy_from_slice(&(wav.len() as i32).to_le_bytes());
            raw[base_off + OFF_PCH_BUFFER..base_off + OFF_PCH_BUFFER + 8]
                .copy_from_slice(&(wav.as_mut_ptr() as usize).to_le_bytes());

            let pinfo = unsafe { raw.as_mut_ptr().add(base_off) as *mut MmioInfo };
            let h = unsafe { mmioOpenA(std::ptr::null(), pinfo, 0) };
            assert_ne!(h, 0);
            assert_eq!(
                u32::from_le_bytes(
                    raw[base_off + OFF_W_ERROR_RET..base_off + OFF_W_ERROR_RET + 4]
                        .try_into()
                        .unwrap()
                ),
                0
            );
            assert_eq!(
                usize::from_le_bytes(
                    raw[base_off + OFF_HMMIO..base_off + OFF_HMMIO + 8]
                        .try_into()
                        .unwrap()
                ),
                h
            );
            assert_eq!(
                &raw[base_off + SDK_MMIOINFO_SIZE..base_off + SDK_MMIOINFO_SIZE + CANARY.len()],
                &CANARY,
                "mmioOpenA success overwrote trailing canary (base_off={base_off})"
            );
            assert_eq!(unsafe { mmioClose(h, 0) }, 0);

            // 2. Failed open: writes wErrorRet at +16 and leaves trailing canary untouched.
            raw[base_off..base_off + SDK_MMIOINFO_SIZE].fill(0);
            let h_fail = unsafe { mmioOpenA(std::ptr::null(), pinfo, 0) };
            assert_eq!(h_fail, 0);
            assert_eq!(
                u32::from_le_bytes(
                    raw[base_off + OFF_W_ERROR_RET..base_off + OFF_W_ERROR_RET + 4]
                        .try_into()
                        .unwrap()
                ),
                MMIOERR_CANNOTOPEN
            );
            assert_eq!(
                &raw[base_off + SDK_MMIOINFO_SIZE..base_off + SDK_MMIOINFO_SIZE + CANARY.len()],
                &CANARY,
                "mmioOpenA failure overwrote trailing canary (base_off={base_off})"
            );
        }
    }

    fn reset_test_joysticks() {
        for slot in 0..crate::misc::xinput1_4::XUSER_MAX_COUNT {
            crate::misc::xinput1_4::backend_disconnect(slot);
        }
        crate::misc::xinput1_4::set_virtual_gamepad(false, crate::misc::xinput1_4::Gamepad::default());
        for dev in crate::misc::hid::devices() {
            crate::misc::hid::device_removed(dev.desc.id);
        }
        unsafe {
            for id in 0..MAX_CAPTURE_JOYSTICKS as u32 {
                let _ = joyReleaseCapture(id);
            }
        }
        joy_manager().mu.lock().unwrap().thresholds = [0; MAX_JOYSTICKS];
        *joy_slots().lock().unwrap() = [None; MAX_JOYSTICKS];
    }

    fn make_joy_test_window(name: &str) -> HWND {
        let cls = crate::strings::to_wide_z(name);
        unsafe {
            let wc = crate::user32::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<crate::user32::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: crate::user32::register_typed_host_wndproc(
                    crate::user32::defproc::DefWindowProcW,
                ),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = crate::user32::class::RegisterClassExW(&wc);
            let h = crate::user32::window::CreateWindowExW(
                0,
                cls.as_ptr(),
                cls.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                crate::user32::window::HWND_MESSAGE as HWND,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h.is_null(), "CreateWindowExW failed for joy test window");
            h
        }
    }

    #[test]
    fn winmm_joy_exports_present_and_unplugged_error_contract() {
        reset_test_joysticks();

        for sym in [
            "joyGetNumDevs",
            "joyGetDevCapsA",
            "joyGetDevCapsW",
            "joyGetPos",
            "joyGetPosEx",
            "joySetCapture",
            "joyReleaseCapture",
            "joyGetThreshold",
            "joySetThreshold",
            "joyConfigChanged",
        ] {
            assert!(
                crate::lookup("winmm.dll", sym).is_some(),
                "missing export winmm.dll!{sym}"
            );
        }

        unsafe {
            assert_eq!(joyGetNumDevs(), MAX_JOYSTICKS as u32);
            assert_eq!(joyConfigChanged(0), JOYERR_NOERROR);
            assert_eq!(joyConfigChanged(1), JOYERR_PARMS);

            // Null pointers and invalid parameters.
            assert_eq!(joyGetPos(0, std::ptr::null_mut()), MMSYSERR_INVALPARAM);
            assert_eq!(joyGetPosEx(0, std::ptr::null_mut()), MMSYSERR_INVALPARAM);
            assert_eq!(
                joyGetDevCapsA(0, std::ptr::null_mut(), std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_INVALPARAM
            );
            assert_eq!(
                joyGetDevCapsW(0, std::ptr::null_mut(), std::mem::size_of::<JoyCapsW>() as u32),
                MMSYSERR_INVALPARAM
            );
            assert_eq!(joyGetThreshold(0, std::ptr::null_mut()), MMSYSERR_INVALPARAM);

            // Bad dwSize -> JOYERR_PARMS without mutating buffer.
            let mut bad_ex = JoyInfoEx {
                dw_size: 16,
                dw_flags: 0xFF,
                dw_xpos: 0xDEAD_BEEF,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut bad_ex), JOYERR_PARMS);
            assert_eq!({ bad_ex.dw_xpos }, 0xDEAD_BEEF);

            // Out-of-range uJoyID -> JOYERR_PARMS.
            let mut ok_ex = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: 0xFF,
                dw_xpos: 0xCAFE_BABE,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(MAX_JOYSTICKS as u32, &mut ok_ex), JOYERR_PARMS);
            assert_eq!({ ok_ex.dw_xpos }, 0xCAFE_BABE);
            let mut ji = JoyInfo::default();
            assert_eq!(joyGetPos(MAX_JOYSTICKS as u32, &mut ji), JOYERR_PARMS);
            let mut th = 0u32;
            assert_eq!(joyGetThreshold(MAX_JOYSTICKS as u32, &mut th), JOYERR_PARMS);
            assert_eq!(joySetThreshold(MAX_JOYSTICKS as u32, 100), JOYERR_PARMS);
            assert_eq!(joyReleaseCapture(MAX_JOYSTICKS as u32), JOYERR_PARMS);

            // Valid slot 0 when unplugged -> JOYERR_UNPLUGGED / MMSYSERR_NODRIVER.
            assert_eq!(joyGetPosEx(0, &mut ok_ex), JOYERR_UNPLUGGED);
            assert_eq!({ ok_ex.dw_xpos }, 0xCAFE_BABE);
            assert_eq!(joyGetPos(0, &mut ji), JOYERR_UNPLUGGED);
            assert_eq!(joyGetThreshold(0, &mut th), JOYERR_UNPLUGGED);
            assert_eq!(joySetThreshold(0, 50), JOYERR_UNPLUGGED);

            let mut caps_a: JoyCapsA = std::mem::zeroed();
            let mut caps_w: JoyCapsW = std::mem::zeroed();
            assert_eq!(joyGetDevCapsA(0, &mut caps_a, 16), MMSYSERR_INVALPARAM);
            assert_eq!(joyGetDevCapsW(0, &mut caps_w, 16), MMSYSERR_INVALPARAM);
            assert_eq!(
                joyGetDevCapsA(MAX_JOYSTICKS, &mut caps_a, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_PARMS
            );
            assert_eq!(
                joyGetDevCapsA(0, &mut caps_a, std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_NODRIVER
            );
            assert_eq!(
                joyGetDevCapsW(0, &mut caps_w, std::mem::size_of::<JoyCapsW>() as u32),
                MMSYSERR_NODRIVER
            );

            // Special uJoyID == -1 succeeds even with no physical joystick and populates szRegKey.
            assert_eq!(
                joyGetDevCapsA(usize::MAX, &mut caps_a, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            let reg_a = crate::strings::from_ansi(caps_a.sz_reg_key.as_ptr());
            assert_eq!(reg_a, "DINPUT.DLL");
            assert_eq!(
                joyGetDevCapsW(u32::MAX as usize, &mut caps_w, std::mem::size_of::<JoyCapsW>() as u32),
                JOYERR_NOERROR
            );
            let reg_key_w = caps_w.sz_reg_key;
            let reg_w = crate::strings::from_wide(reg_key_w.as_ptr());
            assert_eq!(reg_w, "DINPUT.DLL");

            // joySetCapture rejects null/invalid HWND with JOYERR_PARMS, and unplugged ID with JOYERR_UNPLUGGED.
            assert_eq!(joySetCapture(std::ptr::null_mut(), 0, 20, TRUE), JOYERR_PARMS);
            assert_eq!(joySetCapture(0xDEAD_BEEFusize as HWND, 0, 20, TRUE), JOYERR_PARMS);
            let hwnd = make_joy_test_window("WinmmJoyUnpluggedCls");
            assert_eq!(joySetCapture(hwnd, MAX_JOYSTICKS as u32, 20, TRUE), JOYERR_PARMS);
            assert_eq!(joySetCapture(hwnd, 0, 20, TRUE), JOYERR_UNPLUGGED);
            assert_eq!(crate::user32::window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn winmm_joy_xinput_caps_pos_flags_deadzone_and_unaligned_buffers() {
        use crate::misc::xinput1_4::{self, btn, DeviceInfo, Gamepad};
        reset_test_joysticks();

        xinput1_4::backend_connect(
            0,
            DeviceInfo {
                name: "Xbox Test Controller".into(),
                wireless: true,
                rumble: true,
                battery: Some(0.8),
            },
        );
        xinput1_4::backend_update(
            0,
            Gamepad {
                buttons: btn::A | btn::X | btn::START | btn::DPAD_UP | btn::DPAD_RIGHT,
                left_trigger: 255,
                right_trigger: 0,
                thumb_lx: -32_768,
                thumb_ly: 32_767, // full UP -> winmm Y = 0
                thumb_rx: 32_767, // full right -> winmm U = 65535
                thumb_ry: -32_768, // full DOWN -> winmm R = 65535
            },
        );

        const CANARY: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

        unsafe {
            // 1. Unaligned JOYCAPS2A and JOYCAPS2W with trailing canaries.
            let mut raw_a = vec![0u8; 1 + std::mem::size_of::<JoyCaps2A>() + CANARY.len()];
            raw_a[1 + std::mem::size_of::<JoyCaps2A>()..].copy_from_slice(&CANARY);
            assert_eq!(
                joyGetDevCapsA(
                    0,
                    raw_a.as_mut_ptr().add(1) as *mut JoyCapsA,
                    std::mem::size_of::<JoyCaps2A>() as u32,
                ),
                JOYERR_NOERROR
            );
            assert_eq!(&raw_a[1 + std::mem::size_of::<JoyCaps2A>()..], &CANARY);
            let ca = (raw_a.as_ptr().add(1) as *const JoyCaps2A).read_unaligned();
            assert_eq!({ ca.base.w_mid }, 0x045E);
            assert_eq!({ ca.base.w_pid }, 0x028E);
            assert_eq!(crate::strings::from_ansi(ca.base.sz_pname.as_ptr()), "Xbox Test Controller");
            assert_eq!({ ca.base.w_num_axes }, 5);
            assert_eq!({ ca.base.w_num_buttons }, 11);
            assert_eq!(
                { ca.base.w_caps },
                JOYCAPS_HASZ | JOYCAPS_HASR | JOYCAPS_HASU | JOYCAPS_HASPOV | JOYCAPS_POV4DIR | JOYCAPS_POVCTS
            );
            assert_eq!({ ca.base.w_vmax }, 0);
            assert_eq!(&ca.product_guid[10..16], b"PIDVID");

            let mut raw_w = vec![0u8; 1 + std::mem::size_of::<JoyCaps2W>() + CANARY.len()];
            raw_w[1 + std::mem::size_of::<JoyCaps2W>()..].copy_from_slice(&CANARY);
            assert_eq!(
                joyGetDevCapsW(
                    0,
                    raw_w.as_mut_ptr().add(1) as *mut JoyCapsW,
                    std::mem::size_of::<JoyCaps2W>() as u32,
                ),
                JOYERR_NOERROR
            );
            assert_eq!(&raw_w[1 + std::mem::size_of::<JoyCaps2W>()..], &CANARY);
            let cw = (raw_w.as_ptr().add(1) as *const JoyCaps2W).read_unaligned();
            let cw_pname = cw.base.sz_pname;
            assert_eq!(crate::strings::from_wide(cw_pname.as_ptr()), "Xbox Test Controller");

            // unicows::joyGetDevCapsW delegates to winmm::joyGetDevCapsW.
            let mut unicows_w: JoyCapsW = std::mem::zeroed();
            assert_eq!(
                crate::misc::unicows::joyGetDevCapsW(
                    0,
                    &mut unicows_w as *mut JoyCapsW as *mut u8,
                    std::mem::size_of::<JoyCapsW>() as u32,
                ),
                JOYERR_NOERROR
            );
            let unicows_pname = unicows_w.sz_pname;
            assert_eq!(crate::strings::from_wide(unicows_pname.as_ptr()), "Xbox Test Controller");

            // 2. Unaligned JOYINFO via joyGetPos.
            let mut raw_ji = vec![0u8; 1 + std::mem::size_of::<JoyInfo>() + CANARY.len()];
            raw_ji[1 + std::mem::size_of::<JoyInfo>()..].copy_from_slice(&CANARY);
            assert_eq!(joyGetPos(0, raw_ji.as_mut_ptr().add(1) as *mut JoyInfo), JOYERR_NOERROR);
            assert_eq!(&raw_ji[1 + std::mem::size_of::<JoyInfo>()..], &CANARY);
            let ji = (raw_ji.as_ptr().add(1) as *const JoyInfo).read_unaligned();
            assert_eq!({ ji.w_xpos }, 0);
            assert_eq!({ ji.w_ypos }, 0);
            assert_eq!({ ji.w_zpos }, 65_535);
            // A (bit 0) | X (bit 2) | START (bit 7)
            assert_eq!({ ji.w_buttons }, (1 << 0) | (1 << 2) | (1 << 7));

            // 3. Unaligned JOYINFOEX with JOY_RETURNALL | JOY_RETURNPOVCTS.
            let mut raw_ex = vec![0u8; 1 + std::mem::size_of::<JoyInfoEx>() + CANARY.len()];
            raw_ex[1 + std::mem::size_of::<JoyInfoEx>()..].copy_from_slice(&CANARY);
            let ex_ptr = raw_ex.as_mut_ptr().add(1) as *mut JoyInfoEx;
            ex_ptr.write_unaligned(JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: 0xFF | JOY_RETURNPOVCTS,
                ..Default::default()
            });
            assert_eq!(joyGetPosEx(0, ex_ptr), JOYERR_NOERROR);
            assert_eq!(&raw_ex[1 + std::mem::size_of::<JoyInfoEx>()..], &CANARY);
            let ex = ex_ptr.read_unaligned();
            assert_eq!({ ex.dw_xpos }, 0);
            assert_eq!({ ex.dw_ypos }, 0);
            assert_eq!({ ex.dw_zpos }, 65_535);
            assert_eq!({ ex.dw_rpos }, 65_535);
            assert_eq!({ ex.dw_upos }, 65_535);
            assert_eq!({ ex.dw_vpos }, 0);
            assert_eq!({ ex.dw_flags } & JOY_RETURNV, 0, "unsupported V axis flag must be cleared");
            assert_eq!({ ex.dw_pov }, 4_500); // UP + RIGHT = 45 degrees (continuous)
            assert_eq!({ ex.dw_buttons }, (1 << 0) | (1 << 2) | (1 << 7));
            assert_eq!({ ex.dw_button_number }, 3);

            // 3b. JOY_RETURNPOV without JOY_RETURNPOVCTS quantizes diagonal 4500 to a cardinal
            // direction (JOY_POVRIGHT = 9000), while JOY_RETURNPOVCTS preserves 4500.
            let mut pov_discrete = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNPOV,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut pov_discrete), JOYERR_NOERROR);
            assert_eq!({ pov_discrete.dw_flags }, JOY_RETURNPOV);
            assert_eq!({ pov_discrete.dw_pov }, 9_000);
            assert_eq!(quantize_pov_4dir(0), 0);
            assert_eq!(quantize_pov_4dir(4_500), 9_000);
            assert_eq!(quantize_pov_4dir(13_500), 18_000);
            assert_eq!(quantize_pov_4dir(22_500), 27_000);
            assert_eq!(quantize_pov_4dir(31_500), 0);
            assert_eq!(quantize_pov_4dir(JOY_POVCENTERED), JOY_POVCENTERED);

            // 4. Partial dwFlags: only X and buttons requested.
            let mut partial = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_RETURNBUTTONS,
                dw_ypos: 999,
                dw_pov: 999,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut partial), JOYERR_NOERROR);
            assert_eq!({ partial.dw_flags }, JOY_RETURNX | JOY_RETURNBUTTONS);
            assert_eq!({ partial.dw_xpos }, 0);
            assert_eq!({ partial.dw_ypos }, 0);
            assert_eq!({ partial.dw_pov }, 0);
            assert_eq!({ partial.dw_button_number }, 3);

            // 5. Deadzone vs raw data + centered POV.
            xinput1_4::backend_update(
                0,
                Gamepad {
                    thumb_lx: 800, // small deflection within deadzone
                    ..Default::default()
                },
            );
            let mut dz = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_RETURNPOV | JOY_USEDEADZONE,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut dz), JOYERR_NOERROR);
            assert_eq!({ dz.dw_xpos }, JOY_AXIS_CENTER);
            assert_eq!({ dz.dw_pov }, JOY_POVCENTERED);

            let mut raw_flag = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_USEDEADZONE | JOY_RETURNRAWDATA,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut raw_flag), JOYERR_NOERROR);
            assert_ne!({ raw_flag.dw_xpos }, JOY_AXIS_CENTER);

            // 6. Threshold roundtrip on connected joystick.
            let mut th = 999u32;
            assert_eq!(joyGetThreshold(0, &mut th), JOYERR_NOERROR);
            assert_eq!(th, 0);
            assert_eq!(joySetThreshold(0, 1234), JOYERR_NOERROR);
            assert_eq!(joyGetThreshold(0, &mut th), JOYERR_NOERROR);
            assert_eq!(th, 1234);
        }

        reset_test_joysticks();
    }

    #[test]
    fn winmm_joy_hid_dualsense_descriptor_state_and_xinput_dedup() {
        use crate::misc::hid::{self, DeviceDesc};
        use crate::misc::xinput1_4;
        reset_test_joysticks();

        // Register a real DualSense USB HID descriptor (6 axes X/Y/Z/Rz/Rx/Ry, 8-way hat, 15 buttons).
        let ds_id = 0x504C_0CE6u64;
        assert!(hid::device_added(DeviceDesc {
            id: ds_id,
            vendor_id: 0x054C,
            product_id: 0x0CE6,
            version: 0x0100,
            bluetooth: false,
            location: 0x100,
            manufacturer: Some("Sony Interactive Entertainment".into()),
            product: Some("DualSense Wireless Controller".into()),
            serial: None,
            report_descriptor: hid::parse::tests::dualsense_usb(),
            gc_supported: true,
        }));

        unsafe {
            // With no XInput slot 0 connected, DualSense HID occupies JOYSTICKID1 (slot 0).
            let mut caps: JoyCapsA = std::mem::zeroed();
            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!({ caps.w_mid }, 0x054C);
            assert_eq!({ caps.w_pid }, 0x0CE6);
            assert_eq!(
                crate::strings::from_ansi(caps.sz_pname.as_ptr()),
                "DualSense Wireless Controller"
            );
            assert_eq!({ caps.w_num_axes }, 6);
            assert_eq!({ caps.w_num_buttons }, 15);
            assert_eq!(
                { caps.w_caps },
                JOYCAPS_HASZ
                    | JOYCAPS_HASR
                    | JOYCAPS_HASU
                    | JOYCAPS_HASV
                    | JOYCAPS_HASPOV
                    | JOYCAPS_POV4DIR
                    | JOYCAPS_POVCTS
            );

            // Feed a DualSense USB input report (report_id = 0x01, 63 payload bytes):
            // byte 0..5 = X, Y, Z, Rz, Rx, Ry; byte 6 = vendor 0x20; byte 7 low nibble = hat (0..7, 8=neutral),
            // byte 7 high nibble + byte 8 + byte 9 bits = buttons 1..15.
            let mut payload = vec![0u8; 63];
            payload[0] = 0x00; // X -> 0
            payload[1] = 0xFF; // Y -> 65535
            payload[2] = 0xFF; // Z -> 65535
            payload[3] = 0x00; // Rz -> R = 0
            payload[4] = 0xFF; // Rx -> U = 65535
            payload[5] = 0xFF; // Ry -> V = 65535
            // Hat = 4 (South = 18000), buttons 1 (bit 4 of byte 7) and 5 (bit 0 of byte 8) pressed.
            payload[7] = 4 | (1 << 4);
            payload[8] = 1 << 0;
            hid::input_report(ds_id, 0x01, &payload);

            let mut ji = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: 0xFF,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut ji), JOYERR_NOERROR);
            assert_eq!({ ji.dw_xpos }, 0);
            assert_eq!({ ji.dw_ypos }, 65_535);
            assert_eq!({ ji.dw_zpos }, 65_535);
            assert_eq!({ ji.dw_rpos }, 0);
            assert_eq!({ ji.dw_upos }, 65_535);
            assert_eq!({ ji.dw_vpos }, 65_535);
            assert_eq!({ ji.dw_pov }, 18_000);
            assert_eq!({ ji.dw_buttons }, (1 << 0) | (1 << 4));
            assert_eq!({ ji.dw_button_number }, 2);
            assert_eq!({ ji.dw_flags }, 0xFF);

            // Hat value 8 (null state outside logical_min..=logical_max 0..=7) -> JOY_POVCENTERED.
            payload[7] = 8;
            payload[8] = 0;
            hid::input_report(ds_id, 0x01, &payload);
            ji.dw_flags = JOY_RETURNPOV | JOY_RETURNBUTTONS;
            assert_eq!(joyGetPosEx(0, &mut ji), JOYERR_NOERROR);
            assert_eq!({ ji.dw_pov }, JOY_POVCENTERED);
            assert_eq!({ ji.dw_buttons }, 0);
            assert_eq!({ ji.dw_button_number }, 0);

            // Connecting an XInput controller (with GCController vendorName "Microsoft") must NOT
            // displace the already-bound DualSense from ID 0; it takes free ID 1 instead.
            xinput1_4::backend_connect(
                0,
                xinput1_4::DeviceInfo {
                    name: "Microsoft".into(),
                    wireless: true,
                    rumble: true,
                    battery: None,
                },
            );
            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!({ caps.w_mid }, 0x054C);
            assert_eq!(
                joyGetDevCapsA(1, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "Microsoft");

            // Device-identity deduplication: adding the HID mirror of the non-Sony Xbox pad
            // (`gc_supported = true`) with a DIFFERENT product display string must NOT duplicate
            // it onto ID 2.
            let xbox_hid_id = 0x045E_0B12u64;
            assert!(hid::device_added(DeviceDesc {
                id: xbox_hid_id,
                vendor_id: 0x045E,
                product_id: 0x0B12,
                version: 0x0500,
                bluetooth: true,
                location: 0x200,
                manufacturer: Some("Microsoft".into()),
                product: Some("Xbox Series X Controller".into()),
                serial: None,
                report_descriptor: hid::parse::tests::dualsense_usb(),
                gc_supported: true,
            }));
            assert_eq!(
                joyGetDevCapsA(2, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_NODRIVER
            );

            // A generic non-GameController HID flight stick (`gc_supported = false`) is NOT
            // suppressed and receives ID 2.
            let stick_hid_id = 0x044F_B10Au64;
            assert!(hid::device_added(DeviceDesc {
                id: stick_hid_id,
                vendor_id: 0x044F,
                product_id: 0xB10A,
                version: 0x0100,
                bluetooth: false,
                location: 0x300,
                manufacturer: Some("Thrustmaster".into()),
                product: Some("T.16000M Flight Stick".into()),
                serial: None,
                report_descriptor: hid::parse::tests::dualsense_usb(),
                gc_supported: false,
            }));
            assert_eq!(
                joyGetDevCapsA(2, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!({ caps.w_mid }, 0x044F);
            assert_eq!(
                crate::strings::from_ansi(caps.sz_pname.as_ptr()),
                "T.16000M Flight Stick"
            );
        }

        reset_test_joysticks();
    }

    #[test]
    fn winmm_joy_preserves_ids_across_hotplug_and_capture() {
        use crate::misc::hid::{self, DeviceDesc};
        use crate::misc::xinput1_4::{self, DeviceInfo};
        use crate::user32::message::{PeekMessageW, PM_REMOVE};
        use crate::user32::MSG;

        reset_test_joysticks();

        let id_a = 0x444F_0001u64;
        let id_b = 0x444F_0002u64;
        assert!(hid::device_added(DeviceDesc {
            id: id_a,
            vendor_id: 0x044F,
            product_id: 0x0001,
            version: 0x0100,
            bluetooth: false,
            location: 0x101,
            manufacturer: Some("VendorA".into()),
            product: Some("HID Stick A".into()),
            serial: None,
            report_descriptor: hid::parse::tests::dualsense_usb(),
            gc_supported: false,
        }));
        assert!(hid::device_added(DeviceDesc {
            id: id_b,
            vendor_id: 0x044F,
            product_id: 0x0002,
            version: 0x0100,
            bluetooth: false,
            location: 0x102,
            manufacturer: Some("VendorB".into()),
            product: Some("HID Stick B".into()),
            serial: None,
            report_descriptor: hid::parse::tests::dualsense_usb(),
            gc_supported: false,
        }));

        let hwnd = make_joy_test_window("WinmmJoyHotplugWin");
        let drain_joy1 = |h: HWND| -> Vec<(u32, usize, isize)> {
            let mut out = Vec::new();
            let mut m = MSG::default();
            unsafe {
                while PeekMessageW(&mut m, h, MM_JOY1MOVE, MM_JOY1BUTTONUP, PM_REMOVE) != 0 {
                    out.push((m.message, m.wparam, m.lparam));
                }
            }
            out
        };

        unsafe {
            let mut caps: JoyCapsA = std::mem::zeroed();
            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "HID Stick A");
            assert_eq!(
                joyGetDevCapsA(1, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "HID Stick B");

            // Capture joystick ID 0 (HID Stick A).
            assert_eq!(joySetCapture(hwnd, 0, 10, FALSE), JOYERR_NOERROR);
            let deadline = Instant::now() + Duration::from_secs(2);
            while drain_joy1(hwnd).is_empty() {
                assert!(Instant::now() < deadline, "expected initial MM_JOY1MOVE for HID Stick A");
                std::thread::sleep(Duration::from_millis(5));
            }

            // Disconnect HID Stick A: ID 0 must report unplugged and HID Stick B must remain
            // pinned at ID 1 without shifting into ID 0.
            hid::device_removed(id_a);
            // Allow any poll tick that sampled HID Stick A prior to removal to settle before draining.
            std::thread::sleep(Duration::from_millis(25));
            let _ = drain_joy1(hwnd);

            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_NODRIVER
            );
            let mut ji = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_RETURNBUTTONS,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut ji), JOYERR_UNPLUGGED);

            assert_eq!(
                joyGetDevCapsA(1, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "HID Stick B");

            // Send live input on HID Stick B: polling ID 1 sees it, while ID 0's capture
            // receives ZERO MM_JOY1* messages.
            let mut payload = vec![0u8; 63];
            payload[0] = 0xFF; // X -> 65535
            payload[7] = 8 | (1 << 4); // neutral hat + button 1 pressed
            hid::input_report(id_b, 0x01, &payload);

            assert_eq!(joyGetPosEx(1, &mut ji), JOYERR_NOERROR);
            assert_eq!({ ji.dw_xpos }, 65_535);
            assert_eq!({ ji.dw_buttons }, 1);

            std::thread::sleep(Duration::from_millis(40));
            assert!(
                drain_joy1(hwnd).is_empty(),
                "HID Stick B input must never be delivered to ID 0's capture after HID Stick A unplugs"
            );

            // Connecting an XInput controller now claims free ID 0 while HID Stick B remains on ID 1.
            assert_eq!(joyReleaseCapture(0), JOYERR_NOERROR);
            xinput1_4::backend_connect(
                0,
                DeviceInfo {
                    name: "Xbox Controller".into(),
                    wireless: true,
                    rumble: true,
                    battery: None,
                },
            );
            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "Xbox Controller");
            assert_eq!(
                joyGetDevCapsA(1, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "HID Stick B");

            assert_eq!(crate::user32::window::DestroyWindow(hwnd), TRUE);
        }

        reset_test_joysticks();
    }

    #[test]
    fn winmm_joy_exposes_overflow_gc_supported_hid_controllers_beyond_four_xinput_slots() {
        use crate::misc::hid::{self, DeviceDesc};
        use crate::misc::xinput1_4::{self, DeviceInfo};

        reset_test_joysticks();

        // Fill all 4 XInput slots (slots 0..4), plus register 6 non-Sony `gc_supported` HID
        // controllers (first 4 mirrored by XInput, 5th and 6th overflow beyond the 4-slot cap).
        for slot in 0..xinput1_4::XUSER_MAX_COUNT {
            xinput1_4::backend_connect(
                slot,
                DeviceInfo {
                    name: format!("Microsoft Pad {slot}"),
                    wireless: true,
                    rumble: true,
                    battery: None,
                },
            );
        }
        for i in 0..6u64 {
            assert!(hid::device_added(DeviceDesc {
                id: 0x045E_1000 + i,
                vendor_id: 0x045E,
                product_id: 0x0B12,
                version: 0x0500,
                bluetooth: true,
                location: 0x400 + i as u32,
                manufacturer: Some("Microsoft".into()),
                product: Some(format!("Xbox HID Overflow {i}")),
                serial: None,
                report_descriptor: hid::parse::tests::dualsense_usb(),
                gc_supported: true,
            }));
        }

        unsafe {
            let mut caps: JoyCapsA = std::mem::zeroed();
            for slot in 0..4usize {
                assert_eq!(
                    joyGetDevCapsA(slot, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                    JOYERR_NOERROR
                );
                assert_eq!(
                    crate::strings::from_ansi(caps.sz_pname.as_ptr()),
                    format!("Microsoft Pad {slot}")
                );
            }
            // Controllers #5 and #6 have no XInput slot and remain readable via WinMM HID slots 4 and 5.
            assert_eq!(
                joyGetDevCapsA(4, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "Xbox HID Overflow 4");
            assert_eq!(
                joyGetDevCapsA(5, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "Xbox HID Overflow 5");
            assert_eq!(
                joyGetDevCapsA(6, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_NODRIVER
            );

            // Live input on the 5th controller is readable via joyGetPosEx(4, ...).
            let mut payload = vec![0u8; 63];
            payload[0] = 0x00; // X -> 0
            payload[7] = 8 | (1 << 5); // button 2 pressed
            hid::input_report(0x045E_1004, 0x01, &payload);
            let mut ji = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_RETURNBUTTONS,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(4, &mut ji), JOYERR_NOERROR);
            assert_eq!({ ji.dw_xpos }, 0);
            assert_eq!({ ji.dw_buttons }, 1 << 1);

            // Unplugging controller #5 frees ID 4 while keeping controller #6 pinned at ID 5.
            hid::device_removed(0x045E_1004);
            assert_eq!(
                joyGetDevCapsA(4, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                MMSYSERR_NODRIVER
            );
            assert_eq!(
                joyGetDevCapsA(5, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!(crate::strings::from_ansi(caps.sz_pname.as_ptr()), "Xbox HID Overflow 5");
        }

        reset_test_joysticks();
    }

    #[test]
    fn winmm_joy_set_capture_delivers_messages_respects_threshold_and_cleans_up_on_destroy() {
        use crate::misc::xinput1_4::{self, btn, DeviceInfo, Gamepad};
        use crate::user32::message::{PeekMessageW, PM_REMOVE};
        use crate::user32::MSG;

        reset_test_joysticks();

        // Connect JOYSTICKID1 (0), JOYSTICKID2 (1), and slot 2 (unsupported for MM_JOY* capture).
        for slot in 0..3 {
            xinput1_4::backend_connect(
                slot,
                DeviceInfo {
                    name: format!("CapturePad {slot}"),
                    wireless: false,
                    rumble: false,
                    battery: None,
                },
            );
        }

        let hwnd1 = make_joy_test_window("WinmmJoyCaptureWin1");
        let hwnd2 = make_joy_test_window("WinmmJoyCaptureWin2");

        let drain_joy_msgs = |hwnd: HWND| -> Vec<(u32, usize, isize)> {
            let mut out = Vec::new();
            let mut m = MSG::default();
            unsafe {
                while PeekMessageW(&mut m, hwnd, MM_JOY1MOVE, MM_JOY1BUTTONUP + 1, PM_REMOVE) != 0 {
                    out.push((m.message, m.wparam, m.lparam));
                }
            }
            out
        };

        let wait_for_msg = |hwnd: HWND, pred: &dyn Fn(&(u32, usize, isize)) -> bool| -> Option<(u32, usize, isize)> {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                for ev in drain_joy_msgs(hwnd) {
                    if pred(&ev) {
                        return Some(ev);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        };

        unsafe {
            // Slot 2 is connected, but Win32 only has MM_JOY1*/MM_JOY2* messages -> JOYERR_NOCANDO.
            assert_eq!(joySetCapture(hwnd1, 2, 15, FALSE), JOYERR_NOCANDO);

            // 1. Periodic capture (fChanged = FALSE) on JOYSTICKID1 posts MM_JOY1MOVE & MM_JOY1ZMOVE.
            assert_eq!(joySetCapture(hwnd1, 0, 10, FALSE), JOYERR_NOERROR);
            // Exclusive capture: second window gets JOYERR_NOCANDO.
            assert_eq!(joySetCapture(hwnd2, 0, 10, FALSE), JOYERR_NOCANDO);

            let mv = wait_for_msg(hwnd1, &|&(msg, _, _)| msg == MM_JOY1MOVE)
                .expect("expected periodic MM_JOY1MOVE");
            assert_eq!(mv.1, 0);
            assert_eq!((mv.2 as u32) & 0xFFFF, JOY_AXIS_CENTER);
            assert_eq!(((mv.2 as u32) >> 16) & 0xFFFF, JOY_AXIS_CENTER);
            assert_eq!(joyReleaseCapture(0), JOYERR_NOERROR);
            let _ = drain_joy_msgs(hwnd1);

            // 2. Threshold-gated capture (fChanged = TRUE) + button transitions.
            assert_eq!(joySetThreshold(0, 5_000), JOYERR_NOERROR);
            assert_eq!(joySetCapture(hwnd1, 0, 10, TRUE), JOYERR_NOERROR);

            // Small move <= threshold must not emit MM_JOY1MOVE.
            xinput1_4::backend_update(0, Gamepad { thumb_lx: 1_000, ..Default::default() });
            std::thread::sleep(Duration::from_millis(40));
            assert!(
                drain_joy_msgs(hwnd1).iter().all(|&(m, _, _)| m != MM_JOY1MOVE),
                "movement below threshold should not post MM_JOY1MOVE"
            );

            // Large move > threshold + Button 1 (A) + Button 2 (B) press.
            xinput1_4::backend_update(
                0,
                Gamepad {
                    buttons: btn::A | btn::B,
                    thumb_lx: 32_767, // -> 65535
                    thumb_ly: 32_767, // -> 0 (up)
                    ..Default::default()
                },
            );
            let mut got_down = None;
            let mut got_move = None;
            let deadline = Instant::now() + Duration::from_secs(2);
            while (got_down.is_none() || got_move.is_none()) && Instant::now() < deadline {
                for ev in drain_joy_msgs(hwnd1) {
                    if ev.0 == MM_JOY1BUTTONDOWN {
                        got_down = Some(ev);
                    } else if ev.0 == MM_JOY1MOVE {
                        got_move = Some(ev);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let down = got_down.expect("expected MM_JOY1BUTTONDOWN");
            // Both button 1 and 2 pressed & changed -> 0x0303.
            assert_eq!(down.1, 0x0303);
            let mv2 = got_move.expect("expected threshold-exceeding MM_JOY1MOVE");
            assert_eq!(mv2.1, 0x0003);
            assert_eq!((mv2.2 as u32) & 0xFFFF, 65_535);
            assert_eq!(((mv2.2 as u32) >> 16) & 0xFFFF, 0);

            // Release button 1 while holding button 2 -> MM_JOY1BUTTONUP with JOY_BUTTON2 | JOY_BUTTON1CHG (0x0102).
            xinput1_4::backend_update(
                0,
                Gamepad {
                    buttons: btn::B,
                    thumb_lx: 32_767,
                    thumb_ly: 32_767,
                    ..Default::default()
                },
            );
            let up = wait_for_msg(hwnd1, &|&(msg, _, _)| msg == MM_JOY1BUTTONUP)
                .expect("expected MM_JOY1BUTTONUP");
            assert_eq!(up.1, 0x0102);

            // 3. JOYSTICKID2 delivers MM_JOY2* messages.
            assert_eq!(joySetCapture(hwnd2, 1, 10, TRUE), JOYERR_NOERROR);
            xinput1_4::backend_update(1, Gamepad { buttons: btn::A, ..Default::default() });
            let j2 = wait_for_msg(hwnd2, &|&(msg, _, _)| msg == MM_JOY1BUTTONDOWN + 1)
                .expect("expected MM_JOY2BUTTONDOWN");
            assert_eq!(j2.1, 0x0101);
            assert_eq!(joyReleaseCapture(1), JOYERR_NOERROR);

            // 4. Destroying hwnd1 automatically releases JOYSTICKID1 capture so hwnd2 can capture it.
            assert_eq!(crate::user32::window::DestroyWindow(hwnd1), TRUE);
            assert_eq!(joySetCapture(hwnd2, 0, 10, TRUE), JOYERR_NOERROR);
            assert_eq!(joyReleaseCapture(0), JOYERR_NOERROR);
            assert_eq!(crate::user32::window::DestroyWindow(hwnd2), TRUE);
        }

        reset_test_joysticks();
    }

    #[test]
    fn winmm_joy_hid_maps_slider_dial_and_wheel_into_available_axes() {
        use crate::misc::hid::{self, DeviceDesc};
        reset_test_joysticks();

        // 1. Flight stick with X (0x30), Y (0x31), Slider throttle (0x36), and 4 buttons.
        let desc_slider: Vec<u8> = vec![
            0x05, 0x01, // Usage Page (Generic Desktop)
            0x09, 0x04, // Usage (Joystick)
            0xA1, 0x01, // Collection (Application)
            0x15, 0x00, //   Logical Minimum (0)
            0x26, 0xFF, 0x00, // Logical Maximum (255)
            0x75, 0x08, //   Report Size (8)
            0x95, 0x03, //   Report Count (3)
            0x09, 0x30, //   Usage (X)
            0x09, 0x31, //   Usage (Y)
            0x09, 0x36, //   Usage (Slider)
            0x81, 0x02, //   Input (Data, Var, Abs)
            0x05, 0x09, //   Usage Page (Button)
            0x19, 0x01, //   Usage Minimum (1)
            0x29, 0x04, //   Usage Maximum (4)
            0x15, 0x00, //   Logical Minimum (0)
            0x25, 0x01, //   Logical Maximum (1)
            0x75, 0x01, //   Report Size (1)
            0x95, 0x04, //   Report Count (4)
            0x81, 0x02, //   Input (Data, Var, Abs)
            0x75, 0x04, //   Report Size (4)
            0x95, 0x01, //   Report Count (1)
            0x81, 0x01, //   Input (Const)
            0xC0, // End Collection
        ];

        // 2. Multi-axis controller with X (0x30), Y (0x31), Wheel (0x38), Slider (0x36), Dial (0x37).
        let desc_wheel_slider_dial: Vec<u8> = vec![
            0x05, 0x01, // Usage Page (Generic Desktop)
            0x09, 0x04, // Usage (Joystick)
            0xA1, 0x01, // Collection (Application)
            0x15, 0x00, //   Logical Minimum (0)
            0x26, 0xFF, 0x00, // Logical Maximum (255)
            0x75, 0x08, //   Report Size (8)
            0x95, 0x05, //   Report Count (5)
            0x09, 0x30, //   Usage (X)
            0x09, 0x31, //   Usage (Y)
            0x09, 0x38, //   Usage (Wheel) -> Z
            0x09, 0x36, //   Usage (Slider) -> U
            0x09, 0x37, //   Usage (Dial) -> V
            0x81, 0x02, //   Input (Data, Var, Abs)
            0xC0, // End Collection
        ];

        let stick_id = 0x511D_0001u64;
        let wheel_id = 0x511D_0002u64;
        assert!(hid::device_added(DeviceDesc {
            id: stick_id,
            vendor_id: 0x046D,
            product_id: 0xC215,
            version: 0x0100,
            bluetooth: false,
            location: 0x501,
            manufacturer: Some("TestFlight".into()),
            product: Some("Slider Flight Stick".into()),
            serial: None,
            report_descriptor: desc_slider,
            gc_supported: false,
        }));
        assert!(hid::device_added(DeviceDesc {
            id: wheel_id,
            vendor_id: 0x046D,
            product_id: 0xC216,
            version: 0x0100,
            bluetooth: false,
            location: 0x502,
            manufacturer: Some("TestFlight".into()),
            product: Some("Wheel Slider Dial Stick".into()),
            serial: None,
            report_descriptor: desc_wheel_slider_dial,
            gc_supported: false,
        }));

        unsafe {
            // Stick 0: Slider maps into Z -> 3 axes, JOYCAPS_HASZ set.
            let mut caps: JoyCapsA = std::mem::zeroed();
            assert_eq!(
                joyGetDevCapsA(0, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!({ caps.w_num_axes }, 3);
            assert_eq!({ caps.w_num_buttons }, 4);
            assert_eq!({ caps.w_caps }, JOYCAPS_HASZ);

            // Report: X=0, Y=255, Slider=255, buttons=0b0101 (buttons 1 and 3).
            hid::input_report(stick_id, 0, &[0x00, 0xFF, 0xFF, 0x05]);
            let mut ji = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX | JOY_RETURNY | JOY_RETURNZ | JOY_RETURNBUTTONS,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(0, &mut ji), JOYERR_NOERROR);
            assert_eq!({ ji.dw_flags }, JOY_RETURNX | JOY_RETURNY | JOY_RETURNZ | JOY_RETURNBUTTONS);
            assert_eq!({ ji.dw_xpos }, 0);
            assert_eq!({ ji.dw_ypos }, 65_535);
            assert_eq!({ ji.dw_zpos }, 65_535);
            assert_eq!({ ji.dw_buttons }, 0x05);
            assert_eq!({ ji.dw_button_number }, 2);

            // Stick 1: Wheel -> Z, Slider -> U, Dial -> V -> 5 axes, HASZ | HASU | HASV.
            assert_eq!(
                joyGetDevCapsA(1, &mut caps, std::mem::size_of::<JoyCapsA>() as u32),
                JOYERR_NOERROR
            );
            assert_eq!({ caps.w_num_axes }, 5);
            assert_eq!({ caps.w_caps }, JOYCAPS_HASZ | JOYCAPS_HASU | JOYCAPS_HASV);

            // Report: X=0, Y=255, Wheel=255 (Z), Slider=0 (U), Dial=255 (V).
            hid::input_report(wheel_id, 0, &[0x00, 0xFF, 0xFF, 0x00, 0xFF]);
            let mut ji2 = JoyInfoEx {
                dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                dw_flags: JOY_RETURNX
                    | JOY_RETURNY
                    | JOY_RETURNZ
                    | JOY_RETURNU
                    | JOY_RETURNV
                    | JOY_RETURNR,
                ..Default::default()
            };
            assert_eq!(joyGetPosEx(1, &mut ji2), JOYERR_NOERROR);
            assert_eq!(
                { ji2.dw_flags },
                JOY_RETURNX | JOY_RETURNY | JOY_RETURNZ | JOY_RETURNU | JOY_RETURNV
            );
            assert_eq!({ ji2.dw_xpos }, 0);
            assert_eq!({ ji2.dw_ypos }, 65_535);
            assert_eq!({ ji2.dw_zpos }, 65_535);
            assert_eq!({ ji2.dw_upos }, 0);
            assert_eq!({ ji2.dw_vpos }, 65_535);
        }

        reset_test_joysticks();
    }
}
