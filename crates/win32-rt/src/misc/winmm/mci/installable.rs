// Adapted from Wine 12.0-rc2 dlls/winmm/{mci.c,driver.c}, dlls/mciwave/mciwave.c
// and include/{mmsystem.h,mmddk.h}. Copyright 1994 Martin Ayotte,
// 1998 Marcus Meissner, 1998-2000,2005 Eric Pouech, 1998 Luiz Otavio L. Zorzella,
// 2000 Francois Jacques, 2006 Jan Zerebecki, 2009 Jörg Höhle and the Wine project.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Dispatch explicitly configured MCI drivers through the runtime PE loader.
//! Numeric elements are opaque DWORDs. Only a driver that accepts the open
//! defines such an element, never a guessed file handle or RIFF resource.
//! See Microsoft Learn MCI_OPEN and mciGetDeviceIDFromElementID (dd757157).

use super::super::drivers;
use super::*;

const OPEN_DRIVER: u32 = 0x801;
const CLOSE_DRIVER: u32 = 0x802;
const USER_MESSAGES: u32 = 0xc00;
const MCI_LAST: u32 = 0x17ff;
const DEVICE_LOCKED: u32 = 288;
const DRIVER_INTERNAL: u32 = 272;
const RESOURCE_RETURNED: u32 = 0x10000;
const RESOURCE_DRIVER: u32 = 0x100000;

#[derive(PartialEq, Eq)]
enum Phase {
    Opening,
    Open,
    Closing,
    Releasing,
}

pub(super) struct Driver {
    pub(super) name: String,
    pub(super) kind: u32,
    pub(super) table: Weak<ResourceTable>,
    element: Option<u32>,
    phase: Phase,
    handle: usize,
    calls: usize,
}

fn driver(device: &mut Device) -> MciResult<&mut Driver> {
    match &mut device.backend {
        Backend::Installed(driver) => Ok(driver),
        Backend::Wave(_) => Err(INVALID_ID),
    }
}

pub(super) fn contains(id: u32) -> bool {
    DEVICES.lock().unwrap().find(id).is_some_and(|d| matches!(d.backend, Backend::Installed(_)))
}

pub(super) fn by_element(element: u32, kind: &str) -> u32 {
    let kind = kind.to_uppercase();
    DEVICES
        .lock()
        .unwrap()
        .open
        .iter()
        .find_map(|d| match &d.backend {
            Backend::Installed(driver)
                if driver.phase == Phase::Open && driver.element == Some(element) && driver.name == kind =>
            {
                Some(d.id)
            }
            _ => None,
        })
        .unwrap_or(0)
}

// These structures use byte packing in mmddk.h and mmsystem.h. DriverProc
// can inspect MCI state by ID even during DRV_OPEN and DRV_CLOSE.
#[repr(C, packed)]
struct OpenDriverParams {
    id: u32,
    params: usize,
    table: u32,
    kind: u32,
}

#[repr(C, packed)]
struct OpenParams {
    callback: usize,
    id: u32,
    kind: usize,
    element: usize,
    alias: usize,
}

const _: () = assert!(std::mem::size_of::<OpenDriverParams>() == 20);
const _: () = assert!(std::mem::size_of::<OpenParams>() == 36);

pub(super) fn open(open: Open, text: bool, common: u32, callback: Option<HWND>) -> MciResult<Reply> {
    open_with(open, text, common, callback, |name, p| unsafe {
        // Explicit section lookup only. Never treat an arbitrary text command
        // or media filename as the path of a driver DLL.
        drivers::OpenDriver(name, to_wide_z("MCI").as_ptr(), p)
    })
}

fn open_with(
    open: Open,
    text: bool,
    common: u32,
    callback: Option<HWND>,
    create: impl FnOnce(*const u16, isize) -> HANDLE,
) -> MciResult<Reply> {
    let name = open.kind.as_deref().ok_or(TYPE_REQUIRED)?;
    if name.is_empty() || name.trim() != name {
        return Err(INVALID_NAME);
    }
    let alias = open.alias.as_deref().or(open.file.as_deref()).unwrap_or(name);
    if alias.is_empty() {
        return Err(NEW_REQUIRES_ALIAS);
    }
    let backend = Backend::Installed(Driver {
        name: name.to_uppercase(),
        kind: 0,
        table: Weak::new(),
        element: open.element_id,
        phase: Phase::Opening,
        handle: 0,
        calls: 0,
    });
    let device = Device::new(alias, open.file.as_deref().unwrap_or(""), backend);
    let id = publish(device, if open.alias.is_some() { DUPLICATE_ALIAS } else { DEVICE_OPEN })?;
    let mut params = OpenDriverParams { id, params: 0, table: NO_TABLE, kind: 0 };
    let name = to_wide_z(name);
    let handle = create(name.as_ptr(), std::ptr::addr_of_mut!(params) as isize);
    if handle.is_null() {
        retire(id);
        return Err(if text { INVALID_NAME } else { NOT_INSTALLED });
    }
    let table = specific_table(params.table & 0xffff);
    let file = open.file.as_deref().map(to_wide_z);
    let alias = open.alias.as_deref().map(to_wide_z);
    let mut flags = common | TYPE;
    if open.shareable {
        flags |= SHAREABLE;
    }
    if alias.is_some() {
        flags |= ALIAS;
    }
    let kind = if let Some(kind) = open.type_id {
        flags |= TYPE_ID;
        kind
    } else {
        name.as_ptr() as usize
    };
    let element = if let Some(value) = open.element_id {
        flags |= ELEMENT | ELEMENT_ID;
        value as usize
    } else if let Some(file) = &file {
        flags |= ELEMENT;
        file.as_ptr() as usize
    } else {
        0
    };
    let mut message = OpenParams {
        callback: callback.unwrap_or(null_mut()) as usize,
        id,
        kind,
        element,
        alias: alias.as_ref().map_or(0, |a| a.as_ptr() as usize),
    };
    let result = if params.kind == 0 {
        Err(DRIVER_INTERNAL)
    } else {
        unsafe { send(handle, OPEN_DRIVER, flags as usize, std::ptr::addr_of_mut!(message) as usize) }
    };
    if let Err(error) = result {
        // A rejected open has no published handle for a caller to close.
        // Keep the MCI ID and driver data reserved through DRV_CLOSE.
        {
            let mut registry = DEVICES.lock().unwrap();
            if let Some(index) = registry.open.iter().position(|d| d.id == id) {
                let device = registry.open.remove(index);
                registry.retiring.insert(id, device.driver_data);
            }
        }
        drivers::release_driver(handle, move || {
            let mut registry = DEVICES.lock().unwrap();
            if registry.retiring.remove(&id).is_some() {
                registry.free.insert(id);
            }
        });
        return Err(error);
    }
    let mut registry = DEVICES.lock().unwrap();
    let d = driver(registry.find(id).ok_or(INVALID_ID)?)?;
    d.kind = params.kind;
    d.table = table;
    d.handle = handle as usize;
    d.phase = Phase::Open;
    Ok(Reply::Opened(id))
}

fn retire(id: u32) {
    let removed = {
        let mut registry = DEVICES.lock().unwrap();
        let Some(index) = registry.open.iter().position(|d| d.id == id) else { return };
        registry.free.insert(id);
        registry.open.remove(index)
    };
    drop(removed);
}

unsafe fn send(handle: HANDLE, msg: u32, flags: usize, param: usize) -> MciResult<u32> {
    let ret = drivers::send_checked(handle, msg, flags as isize, param as isize).ok_or(INVALID_ID)? as u32;
    let code = ret & 0xffff;
    if code == 0 {
        Ok(ret)
    } else {
        Err(code)
    }
}

pub(super) struct Closing {
    id: u32,
    handle: usize,
    release_only: bool,
}

pub(super) fn closing(registry: &mut Devices, id: u32, owner: u32) -> MciResult<Vec<Closing>> {
    let selected = |d: &Device| d.creator == owner && (d.id == id || id == ALL);
    let mut list = Vec::new();
    // Validate all participants before changing any phase. An MCI_CLOSE
    // from a driver callback must not invalidate the active command.
    for d in registry.open.iter().rev().filter(|d| selected(d)) {
        if let Backend::Installed(driver) = &d.backend {
            if driver.calls != 0 || !matches!(driver.phase, Phase::Open | Phase::Releasing) {
                return Err(DEVICE_LOCKED);
            }
            list.push(Closing { id: d.id, handle: driver.handle, release_only: driver.phase == Phase::Releasing });
        }
    }
    for d in registry.open.iter_mut().filter(|d| selected(d)) {
        if let Backend::Installed(driver) = &mut d.backend {
            driver.phase = Phase::Closing;
        }
    }
    Ok(list)
}

impl Closing {
    pub(super) fn close(self, common: u32, callback: Option<HWND>) -> MciResult<()> {
        let h = self.handle as HANDLE;
        let mut hwnd = callback.unwrap_or(null_mut()) as usize;
        let result = if self.release_only {
            Ok(0)
        } else {
            unsafe { send(h, CLOSE_DRIVER, common as usize, std::ptr::addr_of_mut!(hwnd) as usize) }
        };
        // A separate outstanding driver message can delay the final release.
        // Keep the ID for a retry without sending MCI_CLOSE_DRIVER twice.
        if unsafe { drivers::CloseDriver(h, 0, 0) == 0 && drivers::GetDriverFlags(h) != 0 } {
            let mut registry = DEVICES.lock().unwrap();
            driver(registry.find(self.id).ok_or(INVALID_ID)?)?.phase = Phase::Releasing;
            return Err(DEVICE_LOCKED);
        }
        retire(self.id);
        result.map(|_| ())
    }
}

struct Call {
    id: u32,
    handle: usize,
}

impl Call {
    fn begin(id: u32) -> MciResult<Self> {
        let owner = crate::teb::thread_id();
        let mut registry = DEVICES.lock().unwrap();
        let device = registry.find(id).ok_or(INVALID_ID)?;
        if device.creator != owner {
            return Err(INVALID_NAME);
        }
        let d = driver(device)?;
        if d.phase != Phase::Open {
            return Err(DEVICE_LOCKED);
        }
        d.calls += 1;
        Ok(Self { id, handle: d.handle })
    }

    unsafe fn dispatch(&self, msg: u32, flags: usize, param: usize) -> MciResult<u32> {
        send(self.handle as HANDLE, msg, flags, param)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut registry = DEVICES.lock().unwrap();
        if let Some(d) = registry.find(self.id).and_then(|d| driver(d).ok()) {
            d.calls -= 1;
        }
    }
}

pub(super) fn private_message(msg: u32) -> bool {
    (USER_MESSAGES..=MCI_LAST).contains(&msg)
}

pub(super) unsafe fn private(id: u32, msg: u32, flags: usize, param: usize) -> MciResult<()> {
    Call::begin(id)?.dispatch(msg, flags, param).map(|_| ())
}

pub(super) unsafe fn command(
    id: u32,
    msg: u32,
    flags: usize,
    param: usize,
    enc: Encoding,
    p: &Params,
) -> MciResult<()> {
    let call = Call::begin(id)?;
    match msg {
        INFO if matches!(enc, Encoding::Ansi) => {
            if !matches!(flags as u32 & !(NOTIFY | WAIT), FILE | PRODUCT | WAVE_OUTPUT | WAVE_INPUT) {
                return Err(UNSUPPORTED);
            }
            let dst: *mut u8 = p.read(8);
            let cap: u32 = p.read(16);
            if dst.is_null() {
                return Err(NULL_BLOCK);
            }
            if cap == 0 {
                return Err(OVERFLOW);
            }
            let callback = if flags & NOTIFY as usize != 0 { p.read(0) } else { 0 };
            let text = call.info(flags, callback, cap)?;
            return enc.output(dst, cap, &text, false);
        }
        STATUS | CAPS | INFO | SET | PLAY | CUE | SEEK | STOP | PAUSE | RESUME => {}
        _ => return Err(UNSUPPORTED),
    }
    let result = call.dispatch(msg, flags, param)?;
    if result & RESOURCE_RETURNED != 0 && matches!(msg, STATUS | CAPS) {
        // The upper half of the low DWORD is a string resource only for the
        // text command path. The binary interfaces expose the value instead.
        params::clean_driver_result(param, msg)?;
    }
    Ok(())
}

impl Call {
    unsafe fn info(&self, flags: usize, callback: usize, capacity: u32) -> MciResult<String> {
        let mut buffer = vec![0u16; capacity.min(65536) as usize];
        let mut raw = [0u8; 20];
        let p = Params(raw.as_mut_ptr());
        p.write(0, callback);
        p.write(8, buffer.as_mut_ptr());
        p.write(16, buffer.len() as u32);
        self.dispatch(INFO, flags, p.0 as usize)?;
        let n = buffer.iter().position(|&c| c == 0).ok_or(OVERFLOW)?;
        Ok(String::from_utf16_lossy(&buffer[..n]))
    }

    fn render(&self, result: u32, data: usize) -> MciResult<Reply> {
        let value = data as u32;
        let resource = (value >> 16) as usize;
        let [a, b, c, d] = value.to_le_bytes();
        match result {
            0 | 0x80000 => Ok(Reply::Text((data as isize).to_string())),
            0x20000 => Ok(Reply::Text(format!("{a:02}:{b:02}:{c:02}"))),
            0x40000 => Ok(Reply::Text(format!("{a:02}:{b:02}:{c:02}:{d:02}"))),
            RESOURCE_RETURNED => {
                let word = match resource {
                    513..=523 => DEVICE_TYPES[resource - 513],
                    524..=532 => {
                        ["not ready", "stopped", "playing", "recording", "seeking", "paused", "open", "false", "true"]
                            [resource - 524]
                    }
                    533..=543 => [
                        "milliseconds",
                        "hms",
                        "msf",
                        "frames",
                        "smpte 24",
                        "smpte 25",
                        "smpte 30",
                        "smpte 30 drop",
                        "bytes",
                        "samples",
                        "tmsf",
                    ][resource - 533],
                    1152 => "pcm",
                    1153 => "mapper",
                    _ => return Err(UNSUPPORTED),
                };
                Ok(Reply::Named(value & 0xffff, word))
            }
            bits if bits == (RESOURCE_RETURNED | RESOURCE_DRIVER) => {
                drivers::with_driver_module(self.handle as HANDLE, |module| {
                    let mut text = vec![0u16; 65536];
                    let n = unsafe {
                        crate::user32::misc::LoadStringW(
                            module as HMODULE,
                            resource as u32,
                            text.as_mut_ptr(),
                            text.len() as i32,
                        )
                    };
                    if n <= 0 {
                        Err(DRIVER_INTERNAL)
                    } else {
                        Ok(Reply::Text(String::from_utf16_lossy(&text[..n as usize])))
                    }
                })
                .ok_or(INVALID_ID)?
            }
            _ => Err(UNSUPPORTED),
        }
    }
}

pub(super) fn text_command(id: u32, op: Operation, wait: bool, callback: Option<HWND>) -> MciResult<Reply> {
    let call = Call::begin(id)?;
    let mut raw = [0u8; 64];
    let p = Params(raw.as_mut_ptr());
    let mut flags = if wait { WAIT } else { 0 };
    if callback.is_some() {
        flags |= NOTIFY;
    }
    let hwnd = callback.unwrap_or(null_mut()) as usize;
    unsafe {
        p.write(0, hwnd);
        let msg = match op {
            Operation::Status { item, start, track } => {
                flags |= ITEM;
                if start {
                    flags |= START;
                }
                p.write(16, item);
                if let Some(track) = track {
                    flags |= TRACK;
                    p.write(20, track);
                }
                STATUS
            }
            Operation::Capability(item) => {
                flags |= ITEM;
                p.write(12, item);
                CAPS
            }
            Operation::Set(settings) => {
                if let Some(fmt) = settings.time_format {
                    flags |= TIME_FORMAT;
                    p.write(8, fmt);
                }
                if let Some((channel, enabled)) = settings.audio {
                    flags |= AUDIO | if enabled { AUDIO_ON } else { AUDIO_OFF };
                    p.write(12, channel);
                }
                if let Some(device) = settings.output {
                    flags |= WAVE_OUTPUT;
                    p.write(20, device);
                }
                if settings.any_output {
                    flags |= ANY_OUTPUT;
                }
                for ((_, bit, offset, width), value) in FORMAT_FIELDS.into_iter().zip(settings.format) {
                    if let Some(value) = value {
                        flags |= bit;
                        if width == 2 {
                            p.write(offset, u16::try_from(value).map_err(|_| OUT_OF_RANGE)?);
                        } else {
                            p.write(offset, value);
                        }
                    }
                }
                SET
            }
            Operation::Cue(direction) => {
                flags |= direction;
                CUE
            }
            Operation::Seek(target) => {
                flags |= match target {
                    SeekTo::Start => SEEK_START,
                    SeekTo::End => SEEK_END,
                    SeekTo::Time(t) => {
                        p.write(8, t);
                        TO
                    }
                };
                SEEK
            }
            Operation::Play { from, to } => {
                if let Some(t) = from {
                    p.write(8, t);
                    flags |= FROM;
                }
                if let Some(t) = to {
                    p.write(12, t);
                    flags |= TO;
                }
                PLAY
            }
            Operation::Stop => STOP,
            Operation::Pause(true) => PAUSE,
            Operation::Pause(false) => RESUME,
            Operation::Info(item) => return call.info((flags | item) as usize, hwnd, 65536).map(Reply::Text),
            Operation::Driver(mut command) => {
                let params = Params(command.bytes.as_mut_ptr());
                params.write(0, hwnd);
                let result = call.dispatch(command.msg, (flags | command.flags) as usize, params.0 as usize)?;
                return match command.result {
                    None => Ok(Reply::Deferred),
                    Some(2) => call.render(result, params.read::<i32>(8) as isize as usize),
                    Some(13) => call.render(result, params.read(8)),
                    _ => Err(UNSUPPORTED),
                };
            }
            Operation::Unsupported => return Err(UNSUPPORTED),
        };
        let result = call.dispatch(msg, flags as usize, p.0 as usize)?;
        match msg {
            STATUS => call.render(result, p.read(8)),
            CAPS => call.render(result, p.read::<i32>(8) as isize as usize),
            _ => Ok(Reply::Deferred),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ok, SERIAL};
    use super::*;
    use crate::strings::{from_ansi, from_wide, write_wide_buf};
    use std::cell::RefCell;

    const MODULE: usize = 0x2_0030_0000;
    const MARKER: usize = 0x1_2233_4455;
    const ELEMENT_NUMBER: u32 = 0xf123_0042;
    const OTHER: u32 = 521;
    const CALCULATE: u32 = USER_MESSAGES + 1;
    const EXTEND: u32 = USER_MESSAGES + 2;

    #[derive(Default)]
    struct Trace {
        id: u32,
        driver: usize,
        kind: String,
        alias: String,
        element: usize,
        flags: u32,
        data: usize,
        nested_close: u32,
        private: (usize, usize),
        calculations: Vec<(u32, i32, i32, i32)>,
        settings: (usize, u32, u32),
        cue: usize,
        closes: usize,
        mci_closes: usize,
        table: Option<u32>,
    }

    thread_local! {
        static TRACE: RefCell<Trace> = RefCell::default();
    }

    unsafe extern "win64" fn fixture(id: usize, handle: HANDLE, msg: u32, a: isize, b: isize) -> isize {
        let params = Params(b as *mut u8);
        match msg {
            3 if b == 0 => u32::MAX as isize, // DRV_OPEN, shared driver session.
            3 => {
                let id: u32 = params.read(0);
                params.write(12, TRACE.with_borrow(|trace| trace.table).unwrap_or(NO_TABLE));
                params.write(16, OTHER);
                mciSetDriverData(id, MARKER);
                id as isize
            }
            4 => {
                TRACE.with_borrow_mut(|trace| trace.closes += 1);
                1
            }
            OPEN_DRIVER => {
                let element: usize = params.read(20);
                let data = mciGetDriverData(id as u32);
                let kind = from_wide(params.read(12));
                let alias = from_wide(params.read(28));
                TRACE.with_borrow_mut(|trace| {
                    trace.id = params.read(8);
                    trace.driver = handle as usize;
                    trace.flags = a as u32;
                    trace.element = element;
                    trace.kind = kind;
                    trace.alias = alias;
                    trace.data = data;
                });
                if element == ELEMENT_NUMBER as usize {
                    0
                } else {
                    FILE_NOT_FOUND as isize
                }
            }
            CUE => {
                TRACE.with_borrow_mut(|trace| trace.cue = a as usize);
                0
            }
            SET => {
                TRACE.with_borrow_mut(|trace| trace.settings = (a as usize, params.read(8), params.read(20)));
                0
            }
            STATUS => {
                let nested = mciSendCommandW(id as u32, CLOSE, 0, 0);
                TRACE.with_borrow_mut(|trace| trace.nested_close = nested);
                match params.read::<u32>(16) {
                    4 => {
                        params.write(8, ((MODE_STOP << 16) | MODE_STOP) as usize);
                        RESOURCE_RETURNED as isize
                    }
                    2 => {
                        params.write(8, 0x030201usize);
                        0x20000
                    }
                    WAVE_OUTPUT => {
                        params.write(8, ((1153 << 16) | 0xffff) as usize);
                        RESOURCE_RETURNED as isize
                    }
                    _ => UNSUPPORTED as isize,
                }
            }
            CAPS => {
                params.write(8, (OTHER << 16) | OTHER);
                RESOURCE_RETURNED as isize
            }
            INFO => {
                write_wide_buf("MCI Δ", params.read(8), params.read::<u32>(16) as usize);
                0
            }
            CALCULATE => {
                let (first, second, scale): (i32, i32, i32) = (params.read(12), params.read(16), params.read(20));
                TRACE.with_borrow_mut(|t| t.calculations.push((a as u32, first, second, scale)));
                let sign = if a & 0x400 != 0 { -1 } else { 1 };
                params.write(8, (first + second) * scale.max(1) * sign);
                if a as u32 & NOTIFY != 0 {
                    mciDriverNotify(params.read(0), id as u32, 1);
                }
                0x80000
            }
            EXTEND => {
                params.write(8, 0x1_0000_0000usize | params.read::<u32>(16) as usize);
                0
            }
            USER_MESSAGES => {
                TRACE.with_borrow_mut(|t| t.private = (a as usize, b as usize));
                (0x1234_0000 | OUT_OF_RANGE) as isize
            }
            CLOSE_DRIVER => {
                TRACE.with_borrow_mut(|trace| trace.mci_closes += 1);
                mciSetDriverData(id as u32, 0);
                0
            }
            _ => 1, // DRV_LOAD / ENABLE / DISABLE / FREE.
        }
    }

    unsafe fn open_fixture_with(element: u32, create: impl FnOnce(*const u16, isize) -> HANDLE) -> MciResult<u32> {
        let mut raw = [0u8; 37];
        let p = Params(raw.as_mut_ptr().add(1));
        let flags = TYPE | ALIAS | ELEMENT | ELEMENT_ID;
        p.write(12, b"Fixture\0".as_ptr());
        p.write(20, element as usize);
        p.write(28, b"external\0".as_ptr());
        let open = p.open(flags, Encoding::Ansi)?;
        let reply = open_with(open, false, WAIT, None, create)?;
        let Reply::Opened(id) = reply else { return Err(INVALID_ID) };
        Ok(id)
    }

    unsafe fn open_fixture(element: u32) -> MciResult<u32> {
        open_fixture_with(element, |_, p| drivers::open_test_driver(MODULE, fixture as *const () as usize, p))
    }

    #[test]
    fn rejected_open_defers_driver_and_device_retirement_until_last_callback() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            TRACE.take();
            let h = drivers::open_test_driver(MODULE, fixture as *const () as usize, 0);
            assert!(!h.is_null());
            let mut id = 0;
            drivers::with_driver_module(h, |_| {
                let result = open_fixture_with(17, |_, p| {
                    let params = Params(p as *mut u8);
                    id = params.read(0);
                    params.write(16, OTHER);
                    assert_eq!(mciSetDriverData(id, MARKER), TRUE);
                    h
                });
                assert_eq!(result, Err(FILE_NOT_FOUND));
                assert_eq!(mciGetDriverData(id), MARKER);
                assert_eq!(mciSetDriverData(id, MARKER + 1), TRUE);
                assert_eq!(mciGetDriverData(id), MARKER + 1);
                assert_eq!(mciGetDeviceIDA(b"external\0".as_ptr()), 0);
                assert_eq!(ok("sysinfo all quantity open"), "0");
                assert_ne!(ok("open waveaudio alias external").parse::<u32>().unwrap(), id);
                ok("close all");
                assert_eq!(drivers::CloseDriver(h, 0, 0), 0);
                assert_eq!(drivers::with_driver_module(h, |_| 1), None);
                assert_eq!(TRACE.with_borrow(|t| t.closes), 0);
            })
            .unwrap();
            assert_eq!(TRACE.take().closes, 1);
            assert_eq!(drivers::GetDriverFlags(h), 0);
            assert_eq!(mciGetDriverData(id), 0);
            assert_eq!(mciGetDeviceIDA(b"external\0".as_ptr()), 0);
            assert_eq!(open_fixture(ELEMENT_NUMBER), Ok(id));
            assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), 0);
            TRACE.take();
        }
    }

    #[test]
    fn element_ids_follow_driver_acceptance_and_lifetime() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            TRACE.take();
            assert_eq!(open_fixture(17), Err(FILE_NOT_FOUND));
            let rejected = TRACE.take();
            assert_eq!(rejected.closes, 2);
            assert_eq!(mciGetDriverData(rejected.id), 0);
            assert_eq!(mciGetDeviceIDFromElementIDA(17, b"fixture\0".as_ptr()), 0);
            assert_eq!(mciGetDeviceIDA(b"external\0".as_ptr()), 0);

            let id = open_fixture(ELEMENT_NUMBER).unwrap();
            assert_eq!(id, rejected.id);
            let trace = TRACE.take();
            assert_eq!(trace.id, id);
            assert_eq!(trace.element, ELEMENT_NUMBER as usize);
            assert_eq!(trace.data, MARKER);
            assert_eq!(trace.kind, "Fixture");
            let names = installed_names(vec!["Fixture".into()], Some(OTHER), &DEVICES.lock().unwrap());
            assert_eq!(names, ["Fixture"]);
            assert_eq!(trace.alias, "external");
            assert_eq!(trace.flags, TYPE | ALIAS | ELEMENT | ELEMENT_ID | WAIT);
            let mut name = [0xcdu8; 18];
            let wide = name.as_mut_ptr().add(1).cast::<u16>();
            write_wide_buf("FIXTURE", wide, 8);
            assert_eq!(mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, wide), id);
            assert_eq!(mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, b"fixture\0".as_ptr()), id);
            assert_eq!(mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, b"external\0".as_ptr()), 0);
            assert_eq!(mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, null()), 0);
            assert_eq!(mciGetDeviceIDFromElementIDW(17, wide), 0);
            assert_eq!(ok("sysinfo waveaudio quantity open"), "0");
            assert_eq!(ok("sysinfo other quantity open"), "1");
            assert_eq!(ok("sysinfo fixture quantity open"), "1");
            assert_eq!(ok("sysinfo external installname"), "FIXTURE");
            assert_eq!(ok("status external mode"), "stopped");
            assert_eq!(ok("status external position"), "01:02:03");
            assert_eq!(ok("status external output"), "mapper");
            ok("set external time format bytes output 35 wait");
            ok("cue external output wait");
            assert_eq!(ok("capability external device type"), "other");
            assert_eq!(ok("info external product"), "MCI Δ");

            let mut raw = [0xcdu8; 26];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(16, 4u32);
            assert_eq!(mciSendCommandW(id, STATUS, ITEM as usize, p.0 as usize), 0);
            assert_eq!(p.read::<usize>(8), MODE_STOP as usize);
            p.write(12, 4u32);
            assert_eq!(mciSendCommandA(id, CAPS, ITEM as usize, p.0 as usize), 0);
            assert_eq!((p.read::<u32>(8), p.read::<u32>(12)), (OTHER, 4));
            let mut result = [0xcdu8; 8];
            p.write(8, result.as_mut_ptr());
            p.write(16, result.len() as u32);
            assert_eq!(mciSendCommandA(id, INFO, PRODUCT as usize, p.0 as usize), 0);
            assert_eq!(from_ansi(result.as_ptr()), "MCI Δ");
            assert_eq!((raw[0], raw[25], result[7]), (0xcd, 0xcd, 0xcd));
            assert_eq!(mciSendCommandA(id, USER_MESSAGES, 1, 3), OUT_OF_RANGE);
            let args = (0x1_ffff_0000, 0x2_3344_5566);
            assert_eq!(mciSendCommandW(id, USER_MESSAGES, args.0, args.1), OUT_OF_RANGE);
            assert_eq!(mciSendCommandA(id, CLOSE, 0, 0), 0);
            assert_eq!(mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, wide), 0);
            assert_eq!(drivers::GetDriverFlags(trace.driver as HANDLE), 0);
            let last = TRACE.take();
            assert_eq!(last.closes, 2);
            assert_eq!(last.settings, ((WAIT | TIME_FORMAT | WAVE_OUTPUT) as usize, BYTES, 35));
            assert_eq!(last.cue, (WAIT | WAVE_OUTPUT) as usize);
            assert_eq!(last.nested_close, DEVICE_LOCKED);
            assert_eq!(last.private, args);
        }
    }

    #[test]
    fn numeric_private_verbs_obey_declared_offsets_and_result_widths() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut bytes = Vec::new();
        let mut entry = |name: &str, value: u32, tag: u16| {
            bytes.extend(to_wide_z(name).into_iter().flat_map(u16::to_le_bytes));
            bytes.extend(value.to_le_bytes());
            bytes.extend(tag.to_le_bytes());
        };
        entry("calculate", CALCULATE, 0);
        entry("", 2, 4);
        entry("first", 0x100, 2);
        entry("negate", 0x400, 5);
        entry("second", 0x200, 2);
        entry("scale", 0x800, 8);
        entry("one", 1, 2);
        entry("two", 2, 2);
        entry("", 0, 9);
        entry("", 0, 3);
        entry("extend", EXTEND, 0);
        entry("", 13, 4);
        entry("value", 0x100, 2);
        entry("", 0, 3);
        entry("pointer", EXTEND, 0);
        entry("window", 0x100, 10);
        entry("", 0, 3);
        entry("oversized", EXTEND, 0);
        entry("", 13, 4);
        for index in 0..13 {
            entry(&format!("arg{index}"), 4 << index, 2);
        }
        entry("", 0, 3);
        entry("", 0, 6);
        let table = register_table(ResourceTable::parse(0, &bytes).unwrap());
        assert_ne!(table, NO_TABLE);
        TRACE.take();
        TRACE.with_borrow_mut(|trace| trace.table = Some(table));
        unsafe {
            let id = open_fixture(ELEMENT_NUMBER).unwrap();
            assert_eq!(ok("calculate external second 4 scale two first 1 negate wait"), "-10");
            assert_eq!(ok("calculate external second 7 notify"), "7");
            assert_eq!(super::super::tests::next_notification(id), Some(1));
            assert_eq!(super::super::tests::next_notification(id), None);
            assert_eq!(ok("extend external value 23"), "4294967319");
            for (command, error) in [
                ("calculate external first", BAD_INTEGER),
                ("calculate external first 1 first 2", DUPLICATE_FLAGS),
                ("calculate external unknown", BAD_KEYWORD),
                ("pointer external window 99", UNSUPPORTED),
                ("oversized external arg0 1", OVERFLOW),
            ] {
                assert_eq!(mciSendStringW(to_wide_z(command).as_ptr(), null_mut(), 0, null_mut()), error);
            }
            assert_eq!(TRACE.take().calculations, [(0xf00 | WAIT, 1, 4, 2), (0x200 | NOTIFY, 0, 7, 0)]);
            assert_eq!(mciFreeCommandResource(table), TRUE);
            assert!(resource_operation(id, "calculate", &["second", "7"], &mut 0).is_none());
            assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), 0);
            TRACE.take();
        }
    }

    #[test]
    fn custom_table_identity_and_busy_close_retry_are_lifetime_scoped() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let add_table = || {
            register_table(ResourceTable {
                kind: 0,
                verbs: BTreeMap::from([(
                    "inspect".into(),
                    ResourceVerb {
                        msg: STATUS,
                        result: Some(13),
                        options: vec![ResourceOption::Constant("".into(), ITEM, vec![("state".into(), 4)])],
                    },
                )]),
            })
        };
        unsafe {
            TRACE.take();
            let table = add_table();
            assert_ne!(table, NO_TABLE);
            TRACE.with_borrow_mut(|trace| trace.table = Some(table));
            let id = open_fixture(ELEMENT_NUMBER).unwrap();
            let handle = TRACE.with_borrow(|trace| trace.driver as HANDLE);
            assert_eq!(ok("inspect external state"), "stopped");
            assert_eq!(mciFreeCommandResource(table), TRUE);
            assert_eq!(add_table(), table);
            assert!(resource_operation(id, "inspect", &["state"], &mut 0).is_none());
            assert_eq!(mciFreeCommandResource(table), TRUE);

            drivers::with_driver_module(handle, |_| {
                assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), DEVICE_LOCKED);
                assert_eq!(mciSendCommandA(id, USER_MESSAGES, 1, 2), DEVICE_LOCKED);
                assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), DEVICE_LOCKED);
                assert_eq!(mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, b"fixture\0".as_ptr()), 0);
            })
            .unwrap();
            assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), 0);
            assert_eq!(drivers::GetDriverFlags(handle), 0);
            assert_eq!(mciGetDeviceIDA(b"external\0".as_ptr()), 0);
            let trace = TRACE.take();
            assert_eq!((trace.mci_closes, trace.closes), (1, 2));
        }
    }

    #[test]
    fn waveaudio_rejects_element_numbers_without_dereferencing_them() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut raw = [0u8; 36];
            let p = Params(raw.as_mut_ptr());
            p.write(12, WAVE_AUDIO as usize);
            p.write(20, ELEMENT_NUMBER as usize);
            let flags = TYPE | TYPE_ID | ELEMENT | ELEMENT_ID;
            assert_eq!(mciSendCommandW(0, OPEN, flags as usize, p.0 as usize), BAD_KEYWORD);
            assert_eq!(mciSendCommandW(0, OPEN, (flags & !ELEMENT) as usize, p.0 as usize), INCOMPATIBLE);
            assert_eq!(mciSendCommandW(0, OPEN, (ELEMENT | ELEMENT_ID) as usize, p.0 as usize), TYPE_REQUIRED);
            assert_eq!(mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, b"waveaudio\0".as_ptr()), 0);
            assert_eq!(mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, null()), 0);
        }
    }
}
