// Adapted from Wine 12.0-rc2 dlls/winmm/{lolvldrv.c,winmm.c,winmm.spec,
// tests/midi.c}, dlls/midimap/midimap.c, include/{mmsystem.h,mmddk.h}.
// Copyright 1993 Martin Ayotte,
// 1998-2002 Eric Pouech, 1998 Luiz Otavio L. Zorzella, 2010 Jörg Höhle,
// and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later
//! AUX, mixer and MIDI adapters for installable Win64 multimedia drivers.
//!
//! A Drivers32 registration selects a guest PE module. DriverProc owns its
//! lifetime. Its auxMessage, mxdMessage, midMessage and modMessage entries advertise
//! the actual devices and own I/O, header queues, timestamps and notifications.
//! There is no implicit host MIDI port or synthesizer.

use super::{
    drivers, mm_copy_caps, mm_put_name, mm_writable, wave_mapper, MmCallback, CALLBACK_TYPEMASK, MMSYSERR_BADDEVICEID,
    MMSYSERR_HANDLEBUSY, MMSYSERR_INVALFLAG, MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM, MMSYSERR_NODRIVER,
    MMSYSERR_NOMEM, MMSYSERR_NOTSUPPORTED,
};
use crate::strings::to_wide_z;
use crate::thread::defer_lock;
use crate::types::HANDLE;
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DRVM_INIT: u32 = 100;
const DRVM_EXIT: u32 = 101;
const DRVM_INIT_EX: u32 = 104;
const AUXDM_GETNUMDEVS: u32 = 3;
const AUXDM_GETDEVCAPS: u32 = 4;
const AUXDM_GETVOLUME: u32 = 5;
const AUXDM_SETVOLUME: u32 = 6;
const MODM_GETNUMDEVS: u32 = 1;
const MODM_GETDEVCAPS: u32 = 2;
const MODM_OPEN: u32 = 3;
const MODM_CLOSE: u32 = 4;
const MODM_PREPARE: u32 = 5;
const MODM_UNPREPARE: u32 = 6;
const MODM_DATA: u32 = 7;
const MODM_LONGDATA: u32 = 8;
const MODM_RESET: u32 = 9;
const MODM_GETVOLUME: u32 = 10;
const MODM_SETVOLUME: u32 = 11;
const MODM_CACHEPATCHES: u32 = 12;
const MODM_CACHEDRUMPATCHES: u32 = 13;
// Native stream messages from the Windows DDK mmddk.h and the Microsoft
// Learn "Audio Device Messages for MIDI" driver contract.
const MODM_STRMDATA: u32 = 14;
const MODM_GETPOS: u32 = 17;
const MODM_PAUSE: u32 = 18;
const MODM_RESTART: u32 = 19;
const MODM_STOP: u32 = 20;
const MODM_PROPERTIES: u32 = 21;
const MIDM_GETNUMDEVS: u32 = 53;
const MIDM_GETDEVCAPS: u32 = 54;
const MIDM_OPEN: u32 = 55;
const MIDM_CLOSE: u32 = 56;
const MIDM_PREPARE: u32 = 57;
const MIDM_UNPREPARE: u32 = 58;
const MIDM_ADDBUFFER: u32 = 59;
const MIDM_START: u32 = 60;
const MIDM_STOP: u32 = 61;
const MIDM_RESET: u32 = 62;
const MXDM_GETNUMDEVS: u32 = 1;
const MXDM_GETDEVCAPS: u32 = 2;
const MXDM_OPEN: u32 = 3;
const MXDM_CLOSE: u32 = 4;
const MXDM_GETLINEINFO: u32 = 5;
const MXDM_GETLINECONTROLS: u32 = 6;
const MXDM_GETCONTROLDETAILS: u32 = 7;
const MXDM_SETCONTROLDETAILS: u32 = 8;
const MXDM_USER: u32 = 0x4000;
const MIDI_IO_COOKED: u32 = 2;
const MIDI_IO_STATUS: u32 = 0x20;
const MIDICAPS_STREAM: u32 = 8;
const MIDIERR_UNPREPARED: u32 = 64;
const MIDIERR_STILLPLAYING: u32 = 65;
const MIDIERR_NOTREADY: u32 = 67;
const MIDIERR_NODEVICE: u32 = 68;
const MHDR_PREPARED: u32 = 2;
const MHDR_INQUEUE: u32 = 4;
const MIM_DATA: u32 = 0x3c3;
const MIM_MOREDATA: u32 = 0x3cc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Aux,
    Mixer,
    In,
    Out,
}

impl Kind {
    fn entry(self) -> &'static str {
        match self {
            Self::Aux => "auxMessage",
            Self::Mixer => "mxdMessage",
            Self::In => "midMessage",
            Self::Out => "modMessage",
        }
    }

    fn count_msg(self) -> u32 {
        match self {
            Self::Aux => AUXDM_GETNUMDEVS,
            Self::Mixer => MXDM_GETNUMDEVS,
            Self::In => MIDM_GETNUMDEVS,
            Self::Out => MODM_GETNUMDEVS,
        }
    }

    fn caps(self) -> (u32, usize) {
        // All four records begin with two WORDs, a DWORD and WCHAR[32].
        match self {
            Self::Aux => (AUXDM_GETDEVCAPS, 80),
            Self::Mixer => (MXDM_GETDEVCAPS, 80),
            Self::In => (MIDM_GETDEVCAPS, 76),
            Self::Out => (MODM_GETDEVCAPS, 84),
        }
    }
}

struct Driver {
    handle: usize,
    module: usize,
}

impl Drop for Driver {
    fn drop(&mut self) {
        // A private alias has no application to retry a busy CloseDriver.
        // Defer teardown if its last reference dies inside a driver call.
        drivers::release_driver(self.handle as HANDLE, || {});
    }
}

struct Interface {
    driver: Arc<Driver>,
    entry: usize,
    count: u32,
}

impl Interface {
    unsafe fn send(&self, id: u32, msg: u32, user: usize, p1: usize, p2: usize) -> u32 {
        // A driver learns its own HDRVR at DRV_OPEN. Protect against a
        // concurrent (or reentrant) CloseDriver during every guest call.
        drivers::with_driver_module(self.driver.handle as HANDLE, |module| {
            if module != self.driver.module {
                return MMSYSERR_NODRIVER;
            }
            crate::call_guest8(
                self.entry,
                id as u64,
                msg as u64,
                user as u64,
                p1 as u64,
                p2 as u64,
                0,
                0,
                0,
            ) as u32
        })
        .unwrap_or(MMSYSERR_NODRIVER)
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        unsafe {
            self.send(0, DRVM_EXIT, 0, 0, 0);
        }
    }
}

#[derive(Clone)]
struct Device {
    interface: Arc<Interface>,
    id: u32,
}

impl Device {
    unsafe fn send(&self, msg: u32, user: usize, p1: usize, p2: usize) -> u32 {
        self.interface.send(self.id, msg, user, p1, p2)
    }
}

#[derive(Clone, Default)]
struct Group {
    parts: Vec<Arc<Interface>>,
    count: u32,
    mapper: Option<Arc<Interface>>,
}

impl Group {
    fn get(&self, id: usize) -> Option<Device> {
        if wave_mapper(id) {
            return Some(Device {
                interface: self.mapper.clone()?,
                id: u32::MAX,
            });
        }
        let mut local = u32::try_from(id).ok()?;
        for part in &self.parts {
            if local < part.count {
                return Some(Device {
                    interface: part.clone(),
                    id: local,
                });
            }
            local -= part.count;
        }
        None
    }

    unsafe fn register(&mut self, driver: Arc<Driver>, entry: usize, kind: Kind, mapper: bool) {
        // A distinct midimapper alias may point to the same PE module as
        // a physical port. It has a separate HDRVR and receives mapper IDs.
        if mapper && self.mapper.is_some() || !mapper && self.parts.iter().any(|p| p.driver.module == driver.module) {
            return;
        }
        let mut interface = Interface {
            driver,
            entry,
            count: 0,
        };
        let init = interface.send(0, DRVM_INIT, 0, 0, 0);
        // DRVM_INIT is optional on legacy non-PnP drivers.
        if !matches!(init, 0 | MMSYSERR_NOTSUPPORTED) {
            return;
        }
        let count = interface.send(0, kind.count_msg(), 0, 0, 0);
        // A driver reports errors in the high word of GETNUMDEVS.
        if count >> 16 != 0 {
            return;
        }
        if mapper {
            self.mapper = Some(Arc::new(interface));
        } else if count != 0 && self.count + count <= u16::MAX as u32 {
            interface.count = count;
            self.count += count;
            self.parts.push(Arc::new(interface));
        }
    }
}

// Default MIDI_MAPPER routing when there is no installable mapper driver.
// Consult the virtual HKCU MIDIMap key used by Wine's mapper. A single-port
// route can be dispatched directly. A channel scheme requires a real mapper.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum MidiMap {
    #[default]
    First,
    Port(u32),
    Scheme,
}

impl MidiMap {
    unsafe fn read(output: &Group) -> Self {
        use crate::advapi32::RegGetValueW;
        let user = 0x8000_0001usize as HANDLE;
        let key = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Multimedia\MIDIMap");
        let string_value = |name: &str| {
            let mut buf = [0u16; 256];
            let mut bytes = std::mem::size_of_val(&buf) as u32;
            if RegGetValueW(
                user,
                key.as_ptr(),
                to_wide_z(name).as_ptr(),
                2,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            ) != 0
            {
                return None;
            }
            let units = buf.get(..bytes as usize / 2)?;
            let len = units.iter().position(|&v| v == 0).unwrap_or(units.len());
            String::from_utf16(&units[..len]).ok().filter(|s| !s.is_empty())
        };
        if let Some(name) = string_value("szPname") {
            return Self::find(output, &name);
        }
        let mut scheme = 0u32;
        let mut size = 4;
        if RegGetValueW(
            user,
            key.as_ptr(),
            to_wide_z("UseScheme").as_ptr(),
            16,
            null_mut(),
            std::ptr::addr_of_mut!(scheme).cast(),
            &mut size,
        ) == 0
            && scheme != 0
        {
            return Self::Scheme;
        }
        string_value("CurrentInstrument").map_or(Self::First, |s| Self::find(output, &s))
    }

    unsafe fn find(output: &Group, name: &str) -> Self {
        for index in 0..output.count {
            let Some(dev) = output.get(index as usize) else {
                continue;
            };
            let mut caps = [0u16; 42];
            if dev.send(
                MODM_GETDEVCAPS,
                0,
                caps.as_mut_ptr() as usize,
                std::mem::size_of_val(&caps),
            ) == 0
            {
                let product = &caps[4..36];
                if product.iter().copied().take_while(|&u| u != 0).eq(name.encode_utf16()) {
                    return Self::Port(index);
                }
            }
        }
        // Legacy MIDIMap also accepts "#<decimal port>". Unknown names
        // fall back to the first registered output as in MIDIMAP_FindPort.
        name.strip_prefix('#')
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n < output.count)
            .map_or(Self::First, Self::Port)
    }

    fn id(self, output: &Group) -> Option<u32> {
        match self {
            Self::First => (output.count != 0).then_some(0),
            Self::Port(id) => (id < output.count).then_some(id),
            Self::Scheme => None,
        }
    }
}

#[derive(Default, Clone)]
struct Catalog {
    aux: Group,
    mixer: Group,
    input: Group,
    output: Group,
    map: MidiMap,
}

impl Catalog {
    fn group(&self, kind: Kind) -> &Group {
        match kind {
            Kind::Aux => &self.aux,
            Kind::Mixer => &self.mixer,
            Kind::In => &self.input,
            Kind::Out => &self.output,
        }
    }

    unsafe fn attach(&mut self, handle: HANDLE, class: Class, resolve: impl Fn(usize, &str) -> Option<usize>) {
        if handle.is_null() {
            return;
        }
        let module = drivers::GetDriverModuleHandle(handle) as usize;
        let driver = Arc::new(Driver {
            handle: handle as usize,
            module,
        });
        if module == 0 {
            return;
        }
        for (kind, group, matches) in [
            (Kind::Aux, &mut self.aux, class == Class::Aux),
            (Kind::Mixer, &mut self.mixer, class == Class::Mixer),
            (Kind::In, &mut self.input, matches!(class, Class::Midi | Class::Mapper)),
            (
                Kind::Out,
                &mut self.output,
                matches!(class, Class::Midi | Class::Mapper),
            ),
        ] {
            if !matches {
                continue;
            }
            if let Some(entry) = resolve(module, kind.entry()).filter(|&p| p != 0) {
                group.register(driver.clone(), entry, kind, class == Class::Mapper);
            }
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
enum Class {
    Aux,
    Mixer,
    Midi,
    Mapper,
}

fn registration(name: &[u16]) -> Option<(Class, u32, String)> {
    let name = String::from_utf16(name).ok()?.to_ascii_lowercase();
    if name == "midimapper" {
        return Some((Class::Mapper, 0, name));
    }
    let (class, suffix) = match name.strip_prefix("aux") {
        Some(s) => (Class::Aux, s),
        None => match name.strip_prefix("mixer") {
            Some(s) => (Class::Mixer, s),
            None => (Class::Midi, name.strip_prefix("midi")?),
        },
    };
    if !suffix.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let index = if suffix.is_empty() { 0 } else { suffix.parse().ok()? };
    Some((class, index, name))
}

unsafe fn registrations() -> BTreeSet<(Class, u32, String)> {
    use crate::advapi32::{RegCloseKey, RegEnumValueW, RegOpenKeyExW};
    let mut names = BTreeSet::new();
    let key = to_wide_z(r"Software\Microsoft\Windows NT\CurrentVersion\Drivers32");
    let mut handle = null_mut();
    if RegOpenKeyExW(0x8000_0002usize as HANDLE, key.as_ptr(), 0, 1, &mut handle) == 0 {
        let mut buf = [0u16; 64];
        for idx in 0..u32::MAX {
            let mut size = buf.len() as u32;
            match RegEnumValueW(
                handle,
                idx,
                buf.as_mut_ptr(),
                &mut size,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            ) {
                0 => names.extend(registration(&buf[..size as usize])),
                234 => continue, // ERROR_MORE_DATA, too long to name a device
                _ => break,
            }
        }
        RegCloseKey(handle);
    }
    let mut buf = vec![0u16; 32768];
    let n = crate::kernel32::profile::GetPrivateProfileStringW(
        to_wide_z("Drivers32").as_ptr(),
        null(),
        null(),
        buf.as_mut_ptr(),
        buf.len() as u32,
        to_wide_z("SYSTEM.INI").as_ptr(),
    ) as usize;
    if n < buf.len() - 2 {
        names.extend(buf[..n].split(|&v| v == 0).filter_map(registration));
    }
    names
}

static CATALOG: Mutex<Option<Arc<Catalog>>> = Mutex::new(None);

unsafe fn devices() -> Arc<Catalog> {
    {
        let mut slot = defer_lock(&CATALOG);
        if let Some(current) = slot.as_ref() {
            return current.clone();
        }
        if crate::try_loader().is_none() {
            return Arc::default();
        }
        // Publish immutable snapshots for reentrant enumeration from
        // DriverProc and the mapper. Never hold a lock across a PE call.
        *slot = Some(Arc::default());
    }
    let section = to_wide_z("Drivers32");
    let mut catalog = Catalog::default();
    for (class, _, name) in registrations() {
        let handle = drivers::OpenDriver(to_wide_z(&name).as_ptr(), section.as_ptr(), 0);
        catalog.attach(handle, class, |module, name| {
            let loader = crate::try_loader()?;
            let entry = loader.get_proc_address(module, crate::ProcName::Name(name))?;
            loader.is_guest_pe_code(entry).then_some(entry)
        });
        let previous = defer_lock(&CATALOG).replace(Arc::new(catalog.clone()));
        drop(previous);
    }
    if catalog.output.count > 0 {
        catalog.map = MidiMap::read(&catalog.output);
    }
    let result = Arc::new(catalog);
    let previous = defer_lock(&CATALOG).replace(result.clone());
    drop(previous);
    result
}

// MIDIOPENDESC and MIDIHDR use pack(1). In the Windows DDK the final
// MIDIOPENSTRMID contains a DWORD stream ID and a UINT device ID.
#[repr(C, packed)]
struct OpenDesc {
    handle: usize,
    callback: usize,
    instance: usize,
    devnode: usize,
    ids: u32,
    stream_id: u32,
    device_id: u32,
}

#[repr(C, packed)]
struct MidiHeader {
    data: usize,
    len: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    next: usize,
    reserved: usize,
    offset: u32,
    extra: [usize; 8],
}

const LEGACY_HEADER: usize = std::mem::offset_of!(MidiHeader, offset);
const HEADER_SIZE: usize = std::mem::size_of::<MidiHeader>();
const _: () = assert!(std::mem::size_of::<OpenDesc>() == 44);
const _: () = assert!(std::mem::offset_of!(OpenDesc, ids) == 32);
const _: () = assert!(LEGACY_HEADER == 44 && HEADER_SIZE == 112);

#[repr(C, packed)]
struct MixerOpenDesc {
    handle: usize,
    reserved: usize,
    callback: usize,
    instance: usize,
    devnode: usize,
}
const _: () = assert!(std::mem::size_of::<MixerOpenDesc>() == 40);

enum Descriptor {
    Midi(OpenDesc),
    Mixer(MixerOpenDesc),
}

impl Descriptor {
    fn address(&self) -> usize {
        match self {
            Self::Midi(d) => d as *const OpenDesc as usize,
            Self::Mixer(d) => d as *const MixerOpenDesc as usize,
        }
    }
}

struct Port {
    kind: Kind,
    stream: bool,
    id: u32,
    device: Device,
    // The descriptor remains at a stable address until the driver closes.
    desc: Descriptor,
    callback: MmCallback,
    user: AtomicUsize,
}

impl Port {
    unsafe fn send(&self, msg: u32, p1: usize, p2: usize) -> u32 {
        self.device.send(msg, self.user.load(Ordering::Acquire), p1, p2)
    }
}

struct Slot {
    port: Arc<Port>,
    active: bool,
    thru: Option<usize>,
}

static PORTS: Mutex<BTreeMap<usize, Slot>> = Mutex::new(BTreeMap::new());

fn active_port(handle: HANDLE, kind: Kind) -> Result<Arc<Port>, u32> {
    let ports = defer_lock(&PORTS);
    let Some(slot) = ports.get(&(handle as usize)).filter(|s| s.port.kind == kind) else {
        return Err(MMSYSERR_INVALHANDLE);
    };
    if !slot.active {
        return Err(MMSYSERR_HANDLEBUSY);
    }
    Ok(slot.port.clone())
}

fn with_port(handle: HANDLE, kind: Kind, f: impl FnOnce(&Port) -> u32) -> u32 {
    match active_port(handle, kind) {
        Ok(port) => f(&port),
        Err(err) => err,
    }
}

unsafe fn lookup_device(kind: Kind, id: usize) -> Option<Device> {
    let local = if kind == Kind::Mixer {
        id.checked_sub(super::mixer_wave_count() as usize)?
    } else {
        id
    };
    let catalog = devices();
    let group = catalog.group(kind);
    if kind == Kind::Out && wave_mapper(local) && group.mapper.is_none() {
        return group.get(catalog.map.id(group)? as usize);
    }
    group.get(local)
}

unsafe fn with_device(kind: Kind, id: usize, invalid: u32, f: impl FnOnce(&Device, usize) -> u32) -> u32 {
    // GetDevCaps and volume methods accept either a device ID or an open
    // MIDI handle. Keep a reference for the entire call on a live handle.
    if kind != Kind::Aux && id > u16::MAX as usize && !wave_mapper(id) {
        let ret = with_port(id as HANDLE, kind, |p| f(&p.device, p.user.load(Ordering::Acquire)));
        return if ret == MMSYSERR_INVALHANDLE { invalid } else { ret };
    }
    let Some(device) = lookup_device(kind, id) else {
        return invalid;
    };
    f(&device, 0)
}

unsafe fn get_caps(kind: Kind, id: usize, dst: *mut u8, size: u32, wide: bool) -> u32 {
    if dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    with_device(kind, id, MMSYSERR_BADDEVICEID, |dev, user| {
        let (msg, n) = kind.caps();
        let mut caps = [0u8; 84];
        let ret = dev.send(msg, user, caps.as_mut_ptr() as usize, n);
        if ret != 0 {
            return ret;
        }
        if wide {
            return mm_copy_caps(dst, size, &caps[..n]);
        }
        let name = caps[8..72]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .take_while(|&c| c != 0)
            .collect::<Vec<_>>();
        mm_put_name(&mut caps[8..40], &String::from_utf16_lossy(&name), false);
        caps.copy_within(72..n, 40);
        mm_copy_caps(dst, size, &caps[..n - 32])
    })
}

unsafe fn get_volume(kind: Kind, id: usize, dst: *mut u32) -> u32 {
    with_device(kind, id, MMSYSERR_INVALHANDLE, |dev, user| {
        if !mm_writable(dst, 4) {
            return MMSYSERR_INVALPARAM;
        }
        let msg = if kind == Kind::Aux {
            AUXDM_GETVOLUME
        } else {
            MODM_GETVOLUME
        };
        let mut volume = 0u32;
        let ret = dev.send(msg, user, std::ptr::addr_of_mut!(volume) as usize, 0);
        if ret == 0 {
            dst.write_unaligned(volume);
        }
        ret
    })
}

unsafe fn set_volume(kind: Kind, id: usize, volume: u32) -> u32 {
    with_device(kind, id, MMSYSERR_INVALHANDLE, |dev, user| {
        let msg = if kind == Kind::Aux {
            AUXDM_SETVOLUME
        } else {
            MODM_SETVOLUME
        };
        dev.send(msg, user, volume as usize, 0)
    })
}

unsafe fn get_id(handle: HANDLE, kind: Kind, dst: *mut u32) -> u32 {
    if !mm_writable(dst, 4) {
        return MMSYSERR_INVALPARAM;
    }
    // A driver can send MOM_OPEN or MIM_OPEN from inside its OPEN dispatch.
    let ports = defer_lock(&PORTS);
    let Some(slot) = ports.get(&(handle as usize)).filter(|s| s.port.kind == kind) else {
        return MMSYSERR_INVALHANDLE;
    };
    dst.write_unaligned(slot.port.id);
    0
}

unsafe extern "win64" fn input_callback(handle: HANDLE, msg: u32, _instance: usize, p1: usize, p2: usize) {
    let (port, target) = {
        let ports = defer_lock(&PORTS);
        let Some(slot) = ports.get(&(handle as usize)).filter(|s| s.port.kind == Kind::In) else {
            return;
        };
        (slot.port.clone(), slot.thru)
    };
    if matches!(msg, MIM_DATA | MIM_MOREDATA) {
        if let Some(output) = target {
            midiOutShortMsg(output as HANDLE, p1 as u32);
        }
    }
    // Preserve the driver's timestamp and the application's dwInstance even
    // when the application requested no callback (MIDI thru still operates).
    let callback = &port.callback;
    if let Some(event) = &callback.event {
        event.set();
    } else if callback.kind != 0 && callback.callback != 0 {
        super::DriverCallback(callback.callback, callback.kind, handle, msg, callback.instance, p1, p2);
    }
}

unsafe fn open(
    out: *mut HANDLE,
    id: u32,
    callback: usize,
    instance: usize,
    flags: u32,
    kind: Kind,
    stream: bool,
) -> u32 {
    if !mm_writable(out, 8) {
        return MMSYSERR_INVALPARAM;
    }
    out.write_unaligned(null_mut());
    let input = kind == Kind::In;
    let allowed = CALLBACK_TYPEMASK | if input { MIDI_IO_STATUS } else { 0 };
    if flags & !allowed != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let client = match MmCallback::new(
        (flags & CALLBACK_TYPEMASK) >> 16,
        callback,
        instance,
        kind == Kind::Mixer,
    ) {
        Ok(cb) => cb,
        Err(e) => return e,
    };
    let Some(device) = lookup_device(kind, id as usize) else {
        if kind == Kind::Out && wave_mapper(id as usize) {
            if devices().map == MidiMap::Scheme {
                log::warn!(
                    "winmm.dll!midiOutOpen/midiStreamOpen MIDIMap channel scheme requires an installed midimapper"
                );
                return MMSYSERR_NOTSUPPORTED;
            }
            return MIDIERR_NODEVICE;
        }
        return MMSYSERR_BADDEVICEID;
    };
    if stream {
        // Direct DDK streaming requires a driver that implements the cooked
        // messages. Don't promise timers or playback for a raw-only driver.
        let mut caps = [0u8; 84];
        let ret = device.send(MODM_GETDEVCAPS, 0, caps.as_mut_ptr() as usize, caps.len());
        if ret != 0 {
            return ret;
        }
        if caps[80] & MIDICAPS_STREAM as u8 == 0 {
            log::warn!("winmm.dll!midiStreamOpen device {id} lacks native MIDICAPS_STREAM support");
            return MMSYSERR_NOTSUPPORTED;
        }
    }
    let Some(handle) = super::next_mm_handle() else {
        return MMSYSERR_NOMEM;
    };
    let (msg, driver_callback, driver_flags) = if input {
        // MIDI thru needs short events independently of the client's callback
        // convention. Register the internal Win64 thunk before giving it to PE code.
        let thunk = input_callback as *const () as usize;
        crate::register_native_va(thunk as u64, thunk);
        crate::debug_assert_guest_callable(thunk, "winmm::midiInOpen");
        (MIDM_OPEN, thunk, (flags & !CALLBACK_TYPEMASK) | 0x0003_0000)
    } else if kind == Kind::Mixer {
        (MXDM_OPEN, callback, flags)
    } else {
        (MODM_OPEN, callback, flags | if stream { MIDI_IO_COOKED } else { 0 })
    };
    let desc = if kind == Kind::Mixer {
        Descriptor::Mixer(MixerOpenDesc {
            handle,
            reserved: 0,
            callback,
            instance,
            devnode: 0,
        })
    } else {
        Descriptor::Midi(OpenDesc {
            handle,
            callback: driver_callback,
            instance,
            devnode: 0,
            ids: u32::from(stream),
            stream_id: 0,
            device_id: if stream { device.id } else { 0 },
        })
    };
    let port = Arc::new(Port {
        kind,
        stream,
        id,
        device,
        desc,
        callback: client,
        user: AtomicUsize::new(0),
    });
    defer_lock(&PORTS).insert(
        handle,
        Slot {
            port: port.clone(),
            active: false,
            thru: None,
        },
    );
    let mut user = 0usize;
    let ret = port.device.send(
        msg,
        std::ptr::addr_of_mut!(user) as usize,
        port.desc.address(),
        driver_flags as usize,
    );
    if ret != 0 {
        let removed = defer_lock(&PORTS).remove(&handle);
        drop(removed);
        return ret;
    }
    port.user.store(user, Ordering::Release);
    if let Some(slot) = defer_lock(&PORTS).get_mut(&handle) {
        slot.active = true;
    }
    out.write_unaligned(handle as HANDLE);
    0
}

unsafe fn close(handle: HANDLE, kind: Kind, stream: bool) -> u32 {
    let handle = handle as usize;
    let port = {
        let mut ports = defer_lock(&PORTS);
        let Some(slot) = ports
            .get_mut(&handle)
            .filter(|s| s.port.kind == kind && s.port.stream == stream)
        else {
            return MMSYSERR_INVALHANDLE;
        };
        if !slot.active || Arc::strong_count(&slot.port) != 1 {
            return MMSYSERR_HANDLEBUSY;
        }
        slot.active = false;
        slot.port.clone()
    };
    let mut ret = if stream { port.send(MODM_STOP, 0, 0) } else { 0 };
    if ret == 0 {
        let msg = match kind {
            Kind::In => MIDM_CLOSE,
            Kind::Out => MODM_CLOSE,
            Kind::Mixer => MXDM_CLOSE,
            Kind::Aux => return MMSYSERR_INVALHANDLE,
        };
        ret = port.send(msg, 0, 0);
    }
    let mut ports = defer_lock(&PORTS);
    if ret == 0 {
        ports.remove(&handle);
        for slot in ports.values_mut().filter(|s| s.thru == Some(handle)) {
            slot.thru = None;
        }
    } else if let Some(slot) = ports.get_mut(&handle) {
        // A busy driver may still own buffers. Keep the port available for
        // reset, unprepare, and a subsequent close.
        slot.active = true;
    }
    ret
}

fn connect(input: HANDLE, output: HANDLE, reserved: *mut std::ffi::c_void, add: bool) -> u32 {
    if !reserved.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut ports = defer_lock(&PORTS);
    let output = output as usize;
    if !ports.get(&output).is_some_and(|s| s.active && s.port.kind == Kind::Out) {
        return MMSYSERR_INVALHANDLE;
    }
    let Some(source) = ports.get_mut(&(input as usize)).filter(|s| s.active) else {
        return MMSYSERR_INVALHANDLE;
    };
    if source.port.kind == Kind::Mixer {
        return MMSYSERR_INVALHANDLE;
    }
    if source.port.kind != Kind::In {
        let api = if add { "midiConnect" } else { "midiDisconnect" };
        log::warn!("winmm.dll!{api} unsupported MIDI thru output as source");
        return MMSYSERR_NOTSUPPORTED;
    }
    if add {
        if source.thru.is_some() {
            return MIDIERR_NOTREADY;
        }
        source.thru = Some(output);
    } else {
        if source.thru != Some(output) {
            return MMSYSERR_INVALHANDLE;
        }
        source.thru = None;
    }
    0
}

unsafe fn valid_stream(data: *const u8, size: usize) -> bool {
    // A short MIDIEVENT is three DWORDs. Long events add their payload,
    // rounded up to a DWORD boundary. The caller checked readability.
    let mut offset = 0;
    while offset < size {
        if size - offset < 12 {
            return false;
        }
        let event = data.add(offset + 8).cast::<u32>().read_unaligned();
        offset += 12;
        if event & 0x8000_0000 != 0 {
            offset += ((event as usize & 0x00ff_ffff) + 3) & !3;
        }
    }
    offset == size
}

unsafe fn header(handle: HANDLE, kind: Kind, msg: u32, hdr: *mut u8, size: u32) -> u32 {
    with_port(handle, kind, |port| {
        if msg == MODM_STRMDATA && !port.stream {
            return MMSYSERR_INVALHANDLE;
        }
        if (size as usize) < LEGACY_HEADER || !mm_writable(hdr, (size as usize).min(HEADER_SIZE)) {
            return MMSYSERR_INVALPARAM;
        }
        let flags = hdr.add(24).cast::<u32>().read_unaligned();
        let prepared = flags & MHDR_PREPARED != 0;
        let prepare = matches!(msg, MIDM_PREPARE | MODM_PREPARE);
        let unprepare = matches!(msg, MIDM_UNPREPARE | MODM_UNPREPARE);
        if (prepare && prepared) || (unprepare && !prepared) {
            return 0;
        }
        if !prepare {
            if !prepared {
                return MIDIERR_UNPREPARED;
            }
            if flags & MHDR_INQUEUE != 0 {
                return MIDIERR_STILLPLAYING;
            }
        }
        if !unprepare {
            let data = hdr.cast::<usize>().read_unaligned();
            let len = hdr.add(8).cast::<u32>().read_unaligned() as usize;
            if data == 0
                || (port.stream && len >= 65536)
                || crate::kernel32::memory::inaccessible(data, len, kind == Kind::In).is_some()
            {
                return MMSYSERR_INVALPARAM;
            }
            if msg == MODM_STRMDATA {
                let used = hdr.add(12).cast::<u32>().read_unaligned() as usize;
                if used > len || !valid_stream(data as *const u8, used) {
                    return MMSYSERR_INVALPARAM;
                }
            }
        }
        // The driver owns the caller's actual header and updates MHDR_*
        // until unprepare. Propagate unsupported preparation rather than
        // marking a buffer prepared without having pinned the memory.
        let result = port.send(msg, hdr as usize, size as usize);
        if result == MMSYSERR_NOTSUPPORTED && (prepare || unprepare) {
            let api = match msg {
                MIDM_PREPARE => "midiInPrepareHeader",
                MIDM_UNPREPARE => "midiInUnprepareHeader",
                MODM_PREPARE => "midiOutPrepareHeader",
                _ => "midiOutUnprepareHeader",
            };
            log::warn!("winmm.dll!{api} device {} needs a page-lock fallback", port.id);
        }
        result
    })
}

// Windows intercepts DRV_QUERYDEVICEINTERFACE[SIZE] on IDs, including
// MIDI input and output. Drivers32 has no PnP interface registration:
// report zero required bytes and an empty UTF-16 string, never a PE path.
unsafe fn legacy_interface(msg: u32, p1: usize, p2: usize) -> u32 {
    if msg == 0x80d {
        if !mm_writable(p1 as *mut u32, 4) {
            return MMSYSERR_INVALPARAM;
        }
        (p1 as *mut u32).write_unaligned(0);
    } else {
        if p2 < 2 || !mm_writable(p1 as *mut u16, 2) {
            return MMSYSERR_INVALPARAM;
        }
        (p1 as *mut u16).write_unaligned(0);
    }
    0
}

unsafe fn message(handle: HANDLE, kind: Kind, msg: u32, p1: usize, p2: usize) -> u32 {
    let id = handle as usize;
    let api = if kind == Kind::In {
        "midiInMessage"
    } else {
        "midiOutMessage"
    };
    if id <= u16::MAX as usize || wave_mapper(id) {
        if kind == Kind::Out && wave_mapper(id) && msg == 0x2015 {
            let catalog = devices();
            return super::mm_preferred(catalog.map.id(&catalog.output), p1, p2);
        }
        let Some(device) = lookup_device(kind, id) else {
            return MMSYSERR_INVALHANDLE;
        };
        return match msg {
            0x80c | 0x80d => legacy_interface(msg, p1, p2),
            0x805 if wave_mapper(id) => MMSYSERR_BADDEVICEID,
            0x805 => 0,
            0x811 | 0x812 if kind == Kind::Out => device.send(msg, 0, p1, p2),
            _ if kind == Kind::In => MMSYSERR_INVALHANDLE,
            _ => super::mm_unhandled_message(api, msg),
        };
    }
    with_port(handle, kind, |port| {
        if matches!(msg, DRVM_INIT..=DRVM_INIT_EX | 0x805 | 0x80c | 0x80d | 0x2015)
            || kind == Kind::In && matches!(msg, MIDM_OPEN | MIDM_CLOSE)
            || kind == Kind::Out && matches!(msg, MODM_OPEN | MODM_CLOSE)
        {
            return super::mm_unhandled_message(api, msg);
        }
        port.send(msg, p1, p2)
    })
}

unsafe fn cache(handle: HANDLE, msg: u32, bank: u32, array: *mut u16, flags: u32) -> u32 {
    with_port(handle, Kind::Out, |port| {
        if !(1..=4).contains(&flags) {
            return MMSYSERR_INVALFLAG;
        }
        if bank > u16::MAX as u32 || !mm_writable(array, 128 * 2) {
            return MMSYSERR_INVALPARAM;
        }
        // PATCHARRAY and KEYARRAY are 128 WORDs. The DDK message packs
        // the operation in LOWORD and bank or drum patch in HIWORD.
        port.send(msg, array as usize, ((bank << 16) | flags) as usize)
    })
}

unsafe fn stream_message(handle: HANDLE, msg: u32, p1: usize, p2: usize) -> u32 {
    with_port(handle, Kind::Out, |port| {
        if !port.stream {
            return MMSYSERR_INVALHANDLE;
        }
        match msg {
            MODM_GETPOS if p2 != 12 || !mm_writable(p1 as *mut u8, 12) => {
                return MMSYSERR_INVALPARAM;
            }
            MODM_PROPERTIES => {
                let action = p2 & 0xc000_0000;
                let property = p2 & 0x3fff_ffff;
                if !matches!(action, 0x4000_0000 | 0x8000_0000)
                    || !matches!(property, 1 | 2)
                    || p1 == 0
                    || crate::kernel32::memory::inaccessible(p1, 8, action == 0x4000_0000).is_some()
                    || (p1 as *const u32).read_unaligned() != 8
                {
                    return MMSYSERR_INVALPARAM;
                }
            }
            _ => {}
        }
        port.send(msg, p1, p2)
    })
}

pub unsafe extern "win64" fn auxGetNumDevs() -> u32 {
    devices().aux.count
}
pub unsafe extern "win64" fn auxGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::Aux, id, dst, size, false)
}
pub unsafe extern "win64" fn auxGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::Aux, id, dst, size, true)
}
pub unsafe extern "win64" fn auxGetVolume(id: u32, out: *mut u32) -> u32 {
    get_volume(Kind::Aux, id as usize, out)
}
pub unsafe extern "win64" fn auxSetVolume(id: u32, volume: u32) -> u32 {
    set_volume(Kind::Aux, id as usize, volume)
}
pub unsafe extern "win64" fn auxOutMessage(id: u32, msg: u32, p1: usize, p2: usize) -> u32 {
    with_device(Kind::Aux, id as usize, MMSYSERR_INVALHANDLE, |dev, user| {
        if matches!(msg, DRVM_INIT..=DRVM_INIT_EX | 0x805) {
            return super::mm_unhandled_message("auxOutMessage", msg);
        }
        dev.send(msg, user, p1, p2)
    })
}

pub unsafe extern "win64" fn midiInGetNumDevs() -> u32 {
    devices().input.count
}
pub unsafe extern "win64" fn midiInGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::In, id, dst, size, false)
}
pub unsafe extern "win64" fn midiInGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::In, id, dst, size, true)
}
pub unsafe extern "win64" fn midiInOpen(
    out: *mut HANDLE,
    id: u32,
    callback: usize,
    instance: usize,
    flags: u32,
) -> u32 {
    open(out, id, callback, instance, flags, Kind::In, false)
}
pub unsafe extern "win64" fn midiInClose(handle: HANDLE) -> u32 {
    close(handle, Kind::In, false)
}
pub unsafe extern "win64" fn midiInGetID(handle: HANDLE, id: *mut u32) -> u32 {
    get_id(handle, Kind::In, id)
}
pub unsafe extern "win64" fn midiInPrepareHeader(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::In, MIDM_PREPARE, hdr, size)
}
pub unsafe extern "win64" fn midiInUnprepareHeader(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::In, MIDM_UNPREPARE, hdr, size)
}
pub unsafe extern "win64" fn midiInAddBuffer(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::In, MIDM_ADDBUFFER, hdr, size)
}
pub unsafe extern "win64" fn midiInStart(handle: HANDLE) -> u32 {
    with_port(handle, Kind::In, |port| port.send(MIDM_START, 0, 0))
}
pub unsafe extern "win64" fn midiInStop(handle: HANDLE) -> u32 {
    with_port(handle, Kind::In, |port| port.send(MIDM_STOP, 0, 0))
}
pub unsafe extern "win64" fn midiInReset(handle: HANDLE) -> u32 {
    with_port(handle, Kind::In, |port| port.send(MIDM_RESET, 0, 0))
}
pub unsafe extern "win64" fn midiInMessage(handle: HANDLE, msg: u32, p1: usize, p2: usize) -> u32 {
    message(handle, Kind::In, msg, p1, p2)
}

pub unsafe extern "win64" fn midiOutGetNumDevs() -> u32 {
    devices().output.count
}
pub unsafe extern "win64" fn midiOutGetDevCapsA(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::Out, id, dst, size, false)
}
pub unsafe extern "win64" fn midiOutGetDevCapsW(id: usize, dst: *mut u8, size: u32) -> u32 {
    get_caps(Kind::Out, id, dst, size, true)
}
pub unsafe extern "win64" fn midiOutOpen(
    out: *mut HANDLE,
    id: u32,
    callback: usize,
    instance: usize,
    flags: u32,
) -> u32 {
    open(out, id, callback, instance, flags, Kind::Out, false)
}
pub unsafe extern "win64" fn midiOutClose(handle: HANDLE) -> u32 {
    close(handle, Kind::Out, false)
}
pub unsafe extern "win64" fn midiOutGetID(handle: HANDLE, id: *mut u32) -> u32 {
    get_id(handle, Kind::Out, id)
}
pub unsafe extern "win64" fn midiOutGetVolume(handle: HANDLE, out: *mut u32) -> u32 {
    get_volume(Kind::Out, handle as usize, out)
}
pub unsafe extern "win64" fn midiOutSetVolume(handle: HANDLE, volume: u32) -> u32 {
    set_volume(Kind::Out, handle as usize, volume)
}
pub unsafe extern "win64" fn midiOutPrepareHeader(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::Out, MODM_PREPARE, hdr, size)
}
pub unsafe extern "win64" fn midiOutUnprepareHeader(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::Out, MODM_UNPREPARE, hdr, size)
}
pub unsafe extern "win64" fn midiOutShortMsg(handle: HANDLE, data: u32) -> u32 {
    with_port(handle, Kind::Out, |port| port.send(MODM_DATA, data as usize, 0))
}
pub unsafe extern "win64" fn midiOutLongMsg(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::Out, MODM_LONGDATA, hdr, size)
}
pub unsafe extern "win64" fn midiOutReset(handle: HANDLE) -> u32 {
    with_port(handle, Kind::Out, |port| port.send(MODM_RESET, 0, 0))
}
pub unsafe extern "win64" fn midiOutCachePatches(handle: HANDLE, bank: u32, patches: *mut u16, flags: u32) -> u32 {
    cache(handle, MODM_CACHEPATCHES, bank, patches, flags)
}
pub unsafe extern "win64" fn midiOutCacheDrumPatches(handle: HANDLE, patch: u32, keys: *mut u16, flags: u32) -> u32 {
    cache(handle, MODM_CACHEDRUMPATCHES, patch, keys, flags)
}
pub unsafe extern "win64" fn midiOutMessage(handle: HANDLE, msg: u32, p1: usize, p2: usize) -> u32 {
    message(handle, Kind::Out, msg, p1, p2)
}

pub unsafe extern "win64" fn midiConnect(input: HANDLE, output: HANDLE, reserved: *mut std::ffi::c_void) -> u32 {
    connect(input, output, reserved, true)
}
pub unsafe extern "win64" fn midiDisconnect(input: HANDLE, output: HANDLE, reserved: *mut std::ffi::c_void) -> u32 {
    connect(input, output, reserved, false)
}

pub unsafe extern "win64" fn midiStreamOpen(
    out: *mut HANDLE,
    id: *mut u32,
    count: u32,
    callback: usize,
    instance: usize,
    flags: u32,
) -> u32 {
    if count != 1 || id.is_null() || crate::kernel32::memory::inaccessible(id as usize, 4, false).is_some() {
        return MMSYSERR_INVALPARAM;
    }
    open(out, id.read_unaligned(), callback, instance, flags, Kind::Out, true)
}
pub unsafe extern "win64" fn midiStreamClose(handle: HANDLE) -> u32 {
    close(handle, Kind::Out, true)
}
pub unsafe extern "win64" fn midiStreamOut(handle: HANDLE, hdr: *mut u8, size: u32) -> u32 {
    header(handle, Kind::Out, MODM_STRMDATA, hdr, size)
}
pub unsafe extern "win64" fn midiStreamPause(handle: HANDLE) -> u32 {
    stream_message(handle, MODM_PAUSE, 0, 0)
}
pub unsafe extern "win64" fn midiStreamRestart(handle: HANDLE) -> u32 {
    stream_message(handle, MODM_RESTART, 0, 0)
}
pub unsafe extern "win64" fn midiStreamStop(handle: HANDLE) -> u32 {
    stream_message(handle, MODM_STOP, 0, 0)
}
pub unsafe extern "win64" fn midiStreamPosition(handle: HANDLE, time: *mut u8, size: u32) -> u32 {
    stream_message(handle, MODM_GETPOS, time as usize, size as usize)
}
pub unsafe extern "win64" fn midiStreamProperty(handle: HANDLE, prop: *mut u8, flags: u32) -> u32 {
    stream_message(handle, MODM_PROPERTIES, prop as usize, flags as usize)
}

// Installable mixers follow the software endpoint mixers in the public ID
// space. The per-driver index remains zero-based in every mxdMessage call.
pub(super) unsafe fn mixer_count() -> u32 {
    devices().mixer.count
}

pub(super) unsafe fn mixer_caps(id: usize, dst: *mut u8, size: u32, wide: bool) -> u32 {
    get_caps(Kind::Mixer, id, dst, size, wide)
}

pub(super) unsafe fn mixer_open(out: *mut usize, id: u32, callback: usize, instance: usize, flags: u32) -> u32 {
    let mut selected = id;
    let class = flags & super::MIXER_OBJECT_MASK;
    if class != 0 || id > u16::MAX as u32 {
        let status = mixer_id(id as usize, &mut selected, class);
        if status != 0 {
            return status;
        }
    }
    open(
        out.cast(),
        selected,
        callback,
        instance,
        flags & CALLBACK_TYPEMASK,
        Kind::Mixer,
        false,
    )
}

pub(super) unsafe fn mixer_close(handle: usize) -> u32 {
    close(handle as HANDLE, Kind::Mixer, false)
}

// Resolve non-wave objects by asking each registered mixer for the actual
// target line. Sharing a PE module or a product name does not imply that a
// mixer controls a particular device. No catalog lock crosses a driver call.
unsafe fn target_mixer(object: usize, class: u32) -> Result<(u32, Device), u32> {
    let kind = match class {
        0x3000_0000 | 0xb000_0000 => Kind::Out,
        0x4000_0000 | 0xc000_0000 => Kind::In,
        0x5000_0000 => Kind::Aux,
        0x1000_0000 | 0x2000_0000 => return Err(MMSYSERR_BADDEVICEID),
        0x9000_0000 | 0xa000_0000 => return Err(MMSYSERR_INVALHANDLE),
        _ => return Err(MMSYSERR_INVALFLAG),
    };
    let port = if class & super::MIXER_OBJECT_HMIXER != 0 {
        Some(active_port(object as HANDLE, kind)?)
    } else {
        None
    };
    let catalog = devices();
    let group = catalog.group(kind);
    let (source, user, id) = if let Some(p) = &port {
        let mut offset = 0;
        let Some(id) = group.parts.iter().find_map(|part| {
            let base = offset;
            offset += part.count;
            Arc::ptr_eq(&p.device.interface, part).then(|| base + p.device.id)
        }) else {
            return Err(MMSYSERR_NODRIVER);
        };
        (p.device.clone(), p.user.load(Ordering::Acquire), id)
    } else {
        if object >= group.count as usize {
            return Err(MMSYSERR_BADDEVICEID);
        }
        (group.get(object).ok_or(MMSYSERR_BADDEVICEID)?, 0, object as u32)
    };
    if catalog.mixer.count == 0 {
        return Err(MMSYSERR_NODRIVER);
    }
    let (msg, size) = kind.caps();
    let mut caps = [0u8; 84];
    let status = source.send(msg, user, caps.as_mut_ptr() as usize, size);
    if status != 0 {
        return Err(status);
    }

    // MIXER_OBJECTF_MIDIOUT, MIDIIN and AUX use the corresponding target
    // type in bits 28..30. Require the returned device ID as well, since
    // more than one port may have identical manufacturer and product data.
    let target = (class >> 28) & 7;
    let mut key = [0u8; 284];
    key[..4].copy_from_slice(&284u32.to_le_bytes());
    key[204..208].copy_from_slice(&target.to_le_bytes());
    key[208..212].copy_from_slice(&u32::MAX.to_le_bytes());
    key[212..].copy_from_slice(&caps[..72]);
    let mut mixer = super::mixer_wave_count();
    for interface in &catalog.mixer.parts {
        for local in 0..interface.count {
            let mut line = key;
            let status = interface.send(local, MXDM_GETLINEINFO, 0, line.as_mut_ptr() as usize, 4);
            if status == 0
                && line[204..208] == key[204..208]
                && line[208..212] == id.to_le_bytes()
                && super::same_mixer_target(&line[212..], &caps[..72], true)
            {
                return Ok((
                    mixer,
                    Device {
                        interface: interface.clone(),
                        id: local,
                    },
                ));
            }
            mixer += 1;
        }
    }
    Err(MMSYSERR_NODRIVER)
}

pub(super) unsafe fn mixer_id(object: usize, dst: *mut u32, flags: u32) -> u32 {
    if flags == super::MIXER_OBJECT_HMIXER || flags == 0 && object > u16::MAX as usize {
        return get_id(object as HANDLE, Kind::Mixer, dst);
    }
    let selected = if flags == 0 {
        lookup_device(Kind::Mixer, object)
            .map(|_| object as u32)
            .ok_or(MMSYSERR_BADDEVICEID)
    } else {
        target_mixer(object, flags).map(|(id, _)| id)
    };
    match selected {
        Ok(id) => {
            dst.write_unaligned(id);
            0
        }
        Err(error) => {
            if error == MMSYSERR_NODRIVER {
                dst.write_unaligned(u32::MAX);
            }
            error
        }
    }
}

pub(super) unsafe fn mixer_message(id: usize, msg: u32, p1: usize, p2: usize) -> u32 {
    // mixerMessage takes an ID cast to HMIXER, never an open HMIXER.
    if defer_lock(&PORTS).get(&id).is_some_and(|s| s.port.kind == Kind::Mixer)
        || super::MIXER_HANDLES.lock().unwrap().contains_key(&id)
    {
        return MMSYSERR_NOTSUPPORTED;
    }
    let endpoint = id < super::mixer_wave_count() as usize;
    let driver = if endpoint { None } else { lookup_device(Kind::Mixer, id) };
    if !endpoint && driver.is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    match msg {
        0x80c | 0x80d if endpoint => {
            let Some(device) = super::mixer_device(id, 0) else {
                return MMSYSERR_INVALHANDLE;
            };
            super::mm_endpoint_interface(Some((device.wave_id as usize, &device.endpoint)), msg, p1, p2)
        }
        0x80c | 0x80d => legacy_interface(msg, p1, p2),
        // No devnode or mixer mapper in the virtual device catalog.
        0x802 | 0x805 => super::mm_unhandled_message("mixerMessage", msg),
        MXDM_USER.. => driver.map_or_else(
            || super::mm_unhandled_message("mixerMessage", msg),
            |d| d.send(msg, 0, p1, p2),
        ),
        _ => MMSYSERR_INVALPARAM,
    }
}

unsafe fn call_mixer(object: usize, msg: u32, request: *mut u8, flags: u32) -> u32 {
    let query = (flags & 0xf) as usize;
    match flags & super::MIXER_OBJECT_MASK {
        super::MIXER_OBJECT_HMIXER => with_port(object as HANDLE, Kind::Mixer, |port| {
            port.send(msg, request as usize, query)
        }),
        0 => with_device(Kind::Mixer, object, MMSYSERR_INVALHANDLE, |dev, user| {
            dev.send(msg, user, request as usize, query)
        }),
        class => match target_mixer(object, class) {
            Ok((_, device)) => device.send(msg, 0, request as usize, query),
            Err(error) => error,
        },
    }
}

fn ansi_name(dst: &mut [u8], src: &[u8]) {
    let units = src
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&c| c != 0)
        .collect::<Vec<_>>();
    mm_put_name(dst, &String::from_utf16_lossy(&units), false);
}

pub(super) unsafe fn mixer_line(object: usize, dst: *mut u8, flags: u32, wide: bool) -> u32 {
    // The public wrapper has already checked cbStruct and accessibility.
    if wide {
        return call_mixer(object, MXDM_GETLINEINFO, dst, flags);
    }
    let mut line = [0u8; 284];
    line[..4].copy_from_slice(&284u32.to_le_bytes());
    std::ptr::copy_nonoverlapping(dst.add(4), line.as_mut_ptr().add(4), 40);
    if flags & 0xf == 4 {
        // MIXER_GETLINEINFOF_TARGETTYPE includes a product name on input.
        std::ptr::copy_nonoverlapping(dst.add(124), line.as_mut_ptr().add(204), 16);
        let name = std::slice::from_raw_parts(dst.add(140), 32);
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let Ok(units) = crate::kernel32::string::mb_to_wide(0, 0, &name[..n]) else {
            return MMSYSERR_INVALPARAM;
        };
        mm_put_name(&mut line[220..], &String::from_utf16_lossy(&units), true);
    }
    let ret = call_mixer(object, MXDM_GETLINEINFO, line.as_mut_ptr(), flags);
    if ret != 0 {
        return ret;
    }
    let data = std::slice::from_raw_parts_mut(dst, 172);
    data[4..44].copy_from_slice(&line[4..44]);
    ansi_name(&mut data[44..60], &line[44..76]);
    ansi_name(&mut data[60..124], &line[76..204]);
    data[124..140].copy_from_slice(&line[204..220]);
    ansi_name(&mut data[140..172], &line[220..]);
    0
}

fn array_size(count: usize, stride: usize, row: usize) -> Option<usize> {
    if stride < row {
        return None;
    }
    count.checked_sub(1)?.checked_mul(stride)?.checked_add(row)
}

unsafe fn translated_array(
    object: usize,
    msg: u32,
    flags: u32,
    request: *mut u8,
    count: usize,
    stride: usize,
    array: *mut u8,
) -> u32 {
    // Only line controls and GETCONTROLDETAILSF_LISTTEXT differ by charset.
    let controls = msg == MXDM_GETLINECONTROLS;
    let (offset, ansi_size, wide_size) = if controls { (16, 148, 228usize) } else { (20, 72, 136) };
    let Some(needed) = array_size(count, stride, ansi_size) else {
        return MMSYSERR_INVALPARAM;
    };
    if !mm_writable(array, needed) {
        return MMSYSERR_INVALPARAM;
    }
    let mut header = [0u8; 32];
    std::ptr::copy_nonoverlapping(request, header.as_mut_ptr(), offset + 12);
    let Some(bytes) = count.checked_mul(wide_size) else {
        return MMSYSERR_INVALPARAM;
    };
    let mut staging = Vec::<u8>::new();
    if staging.try_reserve_exact(bytes).is_err() {
        return MMSYSERR_NOMEM;
    }
    staging.resize(bytes, 0);
    header[..4].copy_from_slice(&((offset + 12) as u32).to_le_bytes());
    header[offset..offset + 4].copy_from_slice(&(wide_size as u32).to_le_bytes());
    header[offset + 4..offset + 12].copy_from_slice(&(staging.as_mut_ptr() as usize).to_le_bytes());
    let ret = call_mixer(object, msg, header.as_mut_ptr(), flags);
    if ret != 0 {
        return ret;
    }
    let returned = if controls {
        let returned = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        if returned > count {
            return MMSYSERR_INVALPARAM;
        }
        if mm_writable(request, 16) {
            std::ptr::copy_nonoverlapping(header.as_ptr().add(4), request.add(4), 12);
        }
        returned
    } else {
        count
    };
    for (i, src) in staging.chunks_exact(wide_size).take(returned).enumerate() {
        let dst = std::slice::from_raw_parts_mut(array.add(i * stride), ansi_size);
        if controls {
            dst[..4].copy_from_slice(&148u32.to_le_bytes());
            dst[4..20].copy_from_slice(&src[4..20]);
            ansi_name(&mut dst[20..36], &src[20..52]);
            ansi_name(&mut dst[36..100], &src[52..180]);
            dst[100..].copy_from_slice(&src[180..]);
        } else {
            dst[..8].copy_from_slice(&src[..8]);
            ansi_name(&mut dst[8..], &src[8..]);
        }
    }
    0
}

pub(super) unsafe fn mixer_controls(object: usize, request: *mut u8, flags: u32, wide: bool) -> u32 {
    let count = request.add(12).cast::<u32>().read_unaligned() as usize;
    let stride = request.add(16).cast::<u32>().read_unaligned() as usize;
    let array = request.add(20).cast::<*mut u8>().read_unaligned();
    if flags & 0xf != 0 && count != 1 {
        return MMSYSERR_INVALPARAM;
    }
    if !wide {
        return translated_array(object, MXDM_GETLINECONTROLS, flags, request, count, stride, array);
    }
    if !array_size(count, stride, 228).is_some_and(|n| mm_writable(array, n)) || !mm_writable(request, 28) {
        return MMSYSERR_INVALPARAM;
    }
    call_mixer(object, MXDM_GETLINECONTROLS, request, flags)
}

pub(super) unsafe fn mixer_details(object: usize, request: *mut u8, flags: u32, set: bool, wide: bool) -> u32 {
    let msg = if set {
        MXDM_SETCONTROLDETAILS
    } else {
        MXDM_GETCONTROLDETAILS
    };
    let stride = request.add(20).cast::<u32>().read_unaligned() as usize;
    let array = request.add(24).cast::<*mut u8>().read_unaligned();
    let special = flags & 1 != 0;
    let count = if special && set {
        1 // MIXER_SETCONTROLDETAILSF_CUSTOM uses the union as hwndOwner
    } else {
        let channels = request.add(8).cast::<u32>().read_unaligned() as usize;
        let multiple = request.add(12).cast::<u32>().read_unaligned() as usize;
        if special && multiple == 0 {
            return MMSYSERR_INVALPARAM;
        }
        let Some(n) = channels.max(1).checked_mul(multiple.max(1)) else {
            return MMSYSERR_INVALPARAM;
        };
        n
    };
    if special && !set && !wide {
        return translated_array(object, msg, flags, request, count, stride, array);
    }
    let Some(n) = count.checked_mul(stride) else {
        return MMSYSERR_INVALPARAM;
    };
    if n == 0
        || (special && !set && stride < 136)
        || array.is_null()
        || crate::kernel32::memory::inaccessible(array as usize, n, !set || special).is_some()
    {
        return MMSYSERR_INVALPARAM;
    }
    call_mixer(object, msg, request, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{LazyLock, MutexGuard};

    const AUX_MODULE: usize = 0x3_0010_0000;
    const MIDI_MODULE: usize = 0x3_0020_0000;
    const DRIVER_INSTANCE: usize = 0x3_1234_5678;
    const APP_INSTANCE: usize = 0x4_4321_8765;
    const TEST_MESSAGE: u32 = 0x4071;
    const TEST_REPLY: u32 = 0xfeed_beef;
    const MIM_LONGDATA: u32 = 0x3c4;
    const MOM_DONE: u32 = 0x3c9;
    const MIDI_DATA: u32 = 0x007f_4591;

    #[derive(Clone, Copy, Default)]
    struct Client {
        handle: usize,
        callback: usize,
        flags: u32,
        instance: usize,
    }

    impl Client {
        unsafe fn open(desc: usize, user: usize, flags: usize) -> Self {
            let d = (desc as *const OpenDesc).read_unaligned();
            (user as *mut usize).write_unaligned(DRIVER_INSTANCE);
            Self {
                handle: d.handle,
                callback: d.callback,
                flags: flags as u32,
                instance: d.instance,
            }
        }

        unsafe fn notify(self, msg: u32, data: usize, timestamp: usize) {
            super::super::DriverCallback(
                self.callback,
                self.flags >> 16,
                self.handle as HANDLE,
                msg,
                self.instance,
                data,
                timestamp,
            );
        }
    }

    #[derive(Default)]
    struct Trace {
        lifecycle: Vec<(usize, u32)>,
        messages: Vec<(u32, u32, usize, usize, usize)>,
        notifications: Vec<(usize, u32, usize, usize, usize)>,
        input: Client,
        output: Client,
        aux_volume: u32,
        midi_volume: u32,
        input_header: usize,
        stream_header: usize,
        stream_open: (u32, u32, u32),
        tempo: u32,
        ticks: u32,
        notes: Vec<u32>,
        driver_handle: usize,
        self_close: isize,
        busy: u32,
        fail_open: bool,
        fail_prepare: bool,
    }

    static TRACE: LazyLock<Mutex<Trace>> = LazyLock::new(|| Mutex::new(Trace::default()));
    static SERIAL: Mutex<()> = Mutex::new(());

    // Test-only in-memory modules go through the real DriverProc lifecycle,
    // with the same call_guest8 bridge as PE drivers. No device is touched.
    unsafe extern "win64" fn driver(_id: usize, drv: HANDLE, msg: u32, _p1: isize, _p2: isize) -> isize {
        let base = drivers::GetDriverModuleHandle(drv) as usize;
        defer_lock(&TRACE).lifecycle.push((base, msg));
        1
    }

    unsafe extern "win64" fn app(handle: HANDLE, msg: u32, instance: usize, data: usize, time: usize) {
        defer_lock(&TRACE)
            .notifications
            .push((handle as usize, msg, instance, data, time));
    }

    unsafe fn caps(dst: usize, size: usize, name: &str, support: u32) -> u32 {
        if !matches!(size, 76 | 80 | 84) {
            return MMSYSERR_INVALPARAM;
        }
        let mut bytes = [0u8; 84];
        bytes[..4].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&0x0001_0004u32.to_le_bytes());
        mm_put_name(&mut bytes[8..72], name, true);
        if size > 76 {
            bytes[72..74].copy_from_slice(&2u16.to_le_bytes());
        }
        bytes[size - 4..size].copy_from_slice(&support.to_le_bytes());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, size);
        0
    }

    unsafe extern "win64" fn aux(id: u32, msg: u32, user: usize, p1: usize, p2: usize) -> u32 {
        defer_lock(&TRACE).messages.push((id, msg, user, p1, p2));
        match msg {
            DRVM_INIT | DRVM_EXIT => 0,
            AUXDM_GETNUMDEVS => 1,
            AUXDM_GETDEVCAPS => caps(p1, p2, "Line", 3),
            AUXDM_GETVOLUME => {
                (p1 as *mut u32).write_unaligned(defer_lock(&TRACE).aux_volume);
                0
            }
            AUXDM_SETVOLUME => {
                defer_lock(&TRACE).aux_volume = p1 as u32;
                0
            }
            TEST_MESSAGE => TEST_REPLY,
            _ => MMSYSERR_NOTSUPPORTED,
        }
    }

    unsafe fn flags(address: usize, value: u32) {
        ((address + 24) as *mut u32).write_unaligned(value);
    }

    unsafe extern "win64" fn midi(id: u32, msg: u32, user: usize, p1: usize, p2: usize) -> u32 {
        defer_lock(&TRACE).messages.push((id, msg, user, p1, p2));
        match msg {
            DRVM_INIT | DRVM_EXIT => {}
            MIDM_GETNUMDEVS => return 1,
            MODM_GETNUMDEVS => return 2,
            MIDM_GETDEVCAPS => return caps(p1, p2, "Source", 0),
            MODM_GETDEVCAPS => return caps(p1, p2, "Synth", if id == 0 { 15 } else { 7 }),
            MIDM_OPEN | MODM_OPEN => {
                if defer_lock(&TRACE).fail_open {
                    return 4; // MMSYSERR_ALLOCATED
                }
                let client = Client::open(p1, user, p2);
                if msg == MIDM_OPEN {
                    defer_lock(&TRACE).input = client;
                    client.notify(0x3c1, 0, 0);
                } else {
                    let desc = (p1 as *const OpenDesc).read_unaligned();
                    {
                        let mut t = defer_lock(&TRACE);
                        t.output = client;
                        t.stream_open = (desc.ids, desc.stream_id, desc.device_id);
                        t.tempo = 500_000;
                    }
                    client.notify(0x3c7, 0, 0);
                }
            }
            MODM_GETVOLUME => (p1 as *mut u32).write_unaligned(defer_lock(&TRACE).midi_volume),
            MODM_SETVOLUME => defer_lock(&TRACE).midi_volume = p1 as u32,
            _ if user != DRIVER_INSTANCE => return MMSYSERR_INVALHANDLE,
            MIDM_CLOSE => {
                if defer_lock(&TRACE).input_header != 0 {
                    return MIDIERR_STILLPLAYING;
                }
                let client = defer_lock(&TRACE).input;
                client.notify(0x3c2, 0, 0);
            }
            MODM_CLOSE => {
                let client = defer_lock(&TRACE).output;
                client.notify(0x3c8, 0, 0);
            }
            MIDM_PREPARE | MODM_PREPARE if defer_lock(&TRACE).fail_prepare => return MMSYSERR_NOTSUPPORTED,
            MIDM_PREPARE | MODM_PREPARE => flags(p1, 2),
            MIDM_UNPREPARE | MODM_UNPREPARE => flags(p1, ((p1 + 24) as *const u32).read_unaligned() & !2),
            MIDM_ADDBUFFER => {
                flags(p1, 6);
                defer_lock(&TRACE).input_header = p1;
            }
            MIDM_START => {
                let client = defer_lock(&TRACE).input;
                client.notify(MIM_DATA, MIDI_DATA as usize, 27);
            }
            MIDM_STOP | MODM_RESET | MODM_PAUSE => {}
            MIDM_RESET => {
                let (client, hdr) = {
                    let mut t = defer_lock(&TRACE);
                    (t.input, std::mem::take(&mut t.input_header))
                };
                if hdr != 0 {
                    flags(hdr, 3);
                    client.notify(MIM_LONGDATA, hdr, 85);
                }
            }
            MODM_DATA => defer_lock(&TRACE).notes.push(p1 as u32),
            MODM_LONGDATA => {
                flags(p1, 3);
                let client = defer_lock(&TRACE).output;
                client.notify(MOM_DONE, p1, 0);
            }
            MODM_CACHEPATCHES | MODM_CACHEDRUMPATCHES => {
                (p1 as *mut u16).add(127).write_unaligned((p2 >> 16) as u16);
                if p2 & 0xffff == 2 {
                    return MMSYSERR_NOMEM;
                }
            }
            MODM_STRMDATA => {
                flags(p1, 14);
                defer_lock(&TRACE).stream_header = p1;
            }
            MODM_RESTART | MODM_STOP => {
                let (client, hdr) = {
                    let mut t = defer_lock(&TRACE);
                    (t.output, std::mem::take(&mut t.stream_header))
                };
                if hdr != 0 {
                    let data = (hdr as *const usize).read_unaligned();
                    defer_lock(&TRACE).ticks = (data as *const u32).read_unaligned();
                    flags(hdr, 11);
                    client.notify(MOM_DONE, hdr, 0);
                }
                if msg == MODM_STOP {
                    defer_lock(&TRACE).ticks = 0;
                }
            }
            MODM_GETPOS => ((p1 + 4) as *mut u32).write_unaligned(defer_lock(&TRACE).ticks),
            MODM_PROPERTIES => match p2 {
                0x4000_0002 => ((p1 + 4) as *mut u32).write_unaligned(defer_lock(&TRACE).tempo),
                0x8000_0002 => defer_lock(&TRACE).tempo = ((p1 + 4) as *const u32).read_unaligned(),
                _ => return MMSYSERR_NOTSUPPORTED,
            },
            TEST_MESSAGE if p2 == 0 => return TEST_REPLY,
            TEST_MESSAGE => {
                let (driver, client) = {
                    let t = defer_lock(&TRACE);
                    (t.driver_handle, t.output)
                };
                let cannot_release = drivers::CloseDriver(driver as HANDLE, 0, 0);
                let busy = midiOutClose(client.handle as HANDLE);
                let mut t = defer_lock(&TRACE);
                t.self_close = cannot_release;
                t.busy = busy;
                return TEST_REPLY;
            }
            _ => return MMSYSERR_NOTSUPPORTED,
        }
        0
    }

    struct Fixture {
        previous: Option<Arc<Catalog>>,
        _serial: MutexGuard<'static, ()>,
    }

    impl Fixture {
        unsafe fn install(available: bool) -> Self {
            let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            *defer_lock(&TRACE) = Trace::default();
            let mut catalog = Catalog::default();
            if available {
                for (base, class) in [(AUX_MODULE, Class::Aux), (MIDI_MODULE, Class::Midi)] {
                    let handle = drivers::open_test_driver(base, driver as *const () as usize, 0);
                    assert!(!handle.is_null());
                    defer_lock(&TRACE).driver_handle = handle as usize;
                    catalog.attach(handle, class, |module, name| match (module, name) {
                        (AUX_MODULE, "auxMessage") => Some(aux as *const () as usize),
                        (MIDI_MODULE, "midMessage" | "modMessage") => Some(midi as *const () as usize),
                        _ => None,
                    });
                }
            }
            let previous = defer_lock(&CATALOG).replace(Arc::new(catalog));
            Self {
                previous,
                _serial: guard,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let old = std::mem::replace(&mut *defer_lock(&CATALOG), self.previous.take());
            drop(old);
        }
    }

    unsafe fn init_header(bytes: &mut [u8; 114], data: &mut [u8]) -> *mut u8 {
        let hdr = bytes.as_mut_ptr().add(1);
        std::ptr::write_bytes(hdr, 0, HEADER_SIZE);
        hdr.cast::<usize>().write_unaligned(data.as_mut_ptr() as usize);
        hdr.add(8).cast::<u32>().write_unaligned(data.len() as u32);
        hdr.add(16).cast::<usize>().write_unaligned(APP_INSTANCE);
        hdr
    }

    #[test]
    fn empty_catalog_rejects_missing_devices_and_unknown_aliases() {
        unsafe {
            let _fixture = Fixture::install(false);
            let mut handle = usize::MAX as HANDLE;
            let mut caps = [0xabu8; 84];
            assert_eq!(auxGetNumDevs(), 0);
            assert_eq!(midiInGetNumDevs(), 0);
            assert_eq!(midiOutGetNumDevs(), 0);
            assert_eq!(auxGetDevCapsW(0, caps.as_mut_ptr(), 80), MMSYSERR_BADDEVICEID);
            assert_eq!(midiInGetDevCapsW(0, caps.as_mut_ptr(), 76), MMSYSERR_BADDEVICEID);
            assert_eq!(midiOutGetDevCapsA(0, caps.as_mut_ptr(), 52), MMSYSERR_BADDEVICEID);
            assert_eq!(caps, [0xab; 84]);
            assert_eq!(midiInOpen(&mut handle, 0, 0, 0, 0), MMSYSERR_BADDEVICEID);
            assert!(handle.is_null());
            assert_eq!(midiOutOpen(&mut handle, u32::MAX, 0, 0, 0), MIDIERR_NODEVICE);
            assert_eq!(midiOutOpen(&mut handle, 0, 0, 0, 1), MMSYSERR_INVALFLAG);
            assert_eq!(midiOutOpen(null_mut(), 0, 0, 0, 0), MMSYSERR_INVALPARAM);
            assert_eq!(auxSetVolume(0, 0), MMSYSERR_INVALHANDLE);
            assert_eq!(midiInAddBuffer(null_mut(), null_mut(), 0), MMSYSERR_INVALHANDLE);
            assert_eq!(midiOutReset(null_mut()), MMSYSERR_INVALHANDLE);
            let alias = |name: &str| registration(&name.encode_utf16().collect::<Vec<_>>());
            assert_eq!(alias("MIDI17"), Some((Class::Midi, 17, "midi17".to_owned())));
            assert_eq!(alias("AUX"), Some((Class::Aux, 0, "aux".to_owned())));
            assert_eq!(alias("midimapper").unwrap().0, Class::Mapper);
            for invalid in ["", "wave", "midi.exe", "midi-1", "midimap", "aux/0", "aux+2"] {
                assert!(alias(invalid).is_none());
            }
        }
    }

    #[test]
    fn driver_catalog_release_waits_for_active_module_pin() {
        unsafe {
            let fixture = Fixture::install(true);
            let handle = defer_lock(&TRACE).driver_handle as HANDLE;
            let pinned = drivers::with_driver_module(handle, |module| {
                assert_eq!(module, MIDI_MODULE);
                drop(fixture);
                assert!(!defer_lock(&TRACE).lifecycle.contains(&(MIDI_MODULE, 4)));
                assert!(drivers::with_driver_module(handle, |_| ()).is_none());
            });
            assert_eq!(pinned, Some(()));
            assert!(drivers::GetDriverModuleHandle(handle).is_null());
            let lifecycle = defer_lock(&TRACE)
                .lifecycle
                .iter()
                .filter(|(m, _)| *m == MIDI_MODULE)
                .map(|&(_, msg)| msg)
                .collect::<Vec<_>>();
            assert_eq!(lifecycle, [1, 2, 3, 4, 5, 6]);
        }
    }

    #[test]
    fn driver_aux_and_midi_caps_preserve_sizes_and_use_enumerated_interfaces() {
        unsafe {
            let fixture = Fixture::install(true);
            assert_eq!(auxGetNumDevs(), 1);
            assert_eq!(midiInGetNumDevs(), 1);
            assert_eq!(midiOutGetNumDevs(), 2);
            type Caps = unsafe extern "win64" fn(usize, *mut u8, u32) -> u32;
            let cases: [(Caps, usize, bool, u8, u8); 6] = [
                (auxGetDevCapsA, 48, false, b'L', 3),
                (auxGetDevCapsW, 80, true, b'L', 3),
                (midiInGetDevCapsA, 44, false, b'S', 0),
                (midiInGetDevCapsW, 76, true, b'S', 0),
                (midiOutGetDevCapsA, 52, false, b'S', 15),
                (midiOutGetDevCapsW, 84, true, b'S', 15),
            ];
            for (call, size, wide, first, support) in cases {
                let mut dst = [0xabu8; 86];
                let ptr = dst.as_mut_ptr().add(1);
                assert_eq!(call(0, ptr, 4), 0);
                assert_eq!(ptr.cast::<u32>().read_unaligned(), 0x1122_3344);
                assert!(dst[5..].iter().all(|&v| v == 0xab));
                assert_eq!(call(0, ptr, 255), 0);
                assert_eq!(dst[0], 0xab);
                assert_eq!(dst[9], first);
                assert_eq!(dst[10] == 0, wide);
                assert_eq!(dst[size - 3], support);
                assert!(dst[size + 1..].iter().all(|&v| v == 0xab));
                assert_eq!(call(2, ptr, 255), MMSYSERR_BADDEVICEID);
            }
            let mut vol = [0xceu8; 6];
            let out = vol.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(auxSetVolume(0, 0x0bbb_0aaa), 0);
            assert_eq!(auxGetVolume(0, out), 0);
            assert_eq!(out.read_unaligned(), 0x0bbb_0aaa);
            assert_eq!((vol[0], vol[5]), (0xce, 0xce));
            assert_eq!(auxGetVolume(0, null_mut()), MMSYSERR_INVALPARAM);
            assert_eq!(auxOutMessage(0, TEST_MESSAGE, APP_INSTANCE, usize::MAX), TEST_REPLY);
            assert_eq!(auxOutMessage(0, DRVM_EXIT, 0, 0), MMSYSERR_NOTSUPPORTED);
            let hdrvr = defer_lock(&TRACE).driver_handle as HANDLE;
            drop(fixture);
            assert!(drivers::GetDriverModuleHandle(hdrvr).is_null());
            let trace = defer_lock(&TRACE);
            for base in [AUX_MODULE, MIDI_MODULE] {
                let msgs = trace
                    .lifecycle
                    .iter()
                    .filter(|&&(module, _)| module == base)
                    .map(|&(_, msg)| msg)
                    .collect::<Vec<_>>();
                assert_eq!(msgs, [1, 2, 3, 4, 5, 6]);
            }
            assert_eq!(trace.messages.iter().filter(|m| m.1 == DRVM_INIT).count(), 3);
            assert_eq!(trace.messages.iter().filter(|m| m.1 == DRVM_EXIT).count(), 3);
            assert!(trace.messages.contains(&(0, TEST_MESSAGE, 0, APP_INSTANCE, usize::MAX)));
        }
    }

    #[test]
    fn driver_system_queries_and_preferred_midi_mapper_are_device_specific() {
        unsafe {
            let _fixture = Fixture::install(true);
            let mut bytes = [0xccu8; 10];
            let ptr = bytes.as_mut_ptr().add(1).cast::<u32>();
            let flags = ptr.add(1);
            let mapper = usize::MAX as HANDLE;
            let before = defer_lock(&TRACE).messages.len();
            for call in [
                midiInMessage as unsafe extern "win64" fn(HANDLE, u32, usize, usize) -> u32,
                midiOutMessage,
            ] {
                bytes.fill(0xcc);
                assert_eq!(call(null_mut(), 0x805, 0, 0), 0);
                assert_eq!(call(null_mut(), 0x80d, 0, 0), MMSYSERR_INVALPARAM);
                assert_eq!(call(null_mut(), 0x80d, ptr as usize, 0), 0);
                assert_eq!(ptr.read_unaligned(), 0);
                ptr.write_unaligned(u32::MAX);
                assert_eq!(call(null_mut(), 0x80c, ptr as usize, 1), MMSYSERR_INVALPARAM);
                assert_eq!(ptr.read_unaligned(), u32::MAX);
                assert_eq!(call(null_mut(), 0x80c, ptr as usize, 2), 0);
                assert_eq!(ptr.read_unaligned(), 0xffff_0000);
                assert_eq!(call(3usize as HANDLE, 0x80d, ptr as usize, 0), MMSYSERR_INVALHANDLE);
                assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            }
            assert_eq!(midiOutMessage(mapper, 0x2015, ptr as usize, flags as usize), 0);
            assert_eq!((ptr.read_unaligned(), flags.read_unaligned()), (0, 0));
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            assert_eq!(defer_lock(&TRACE).messages.len(), before);

            let catalog = devices();
            assert_eq!(MidiMap::find(&catalog.output, "Synth"), MidiMap::Port(0));
            assert_eq!(MidiMap::find(&catalog.output, "#1"), MidiMap::Port(1));
            assert_eq!(MidiMap::find(&catalog.output, "#2"), MidiMap::First);
            let choose = |map| Arc::make_mut(defer_lock(&CATALOG).as_mut().unwrap()).map = map;
            choose(MidiMap::Port(1));
            assert_eq!(midiOutMessage(mapper, 0x2015, ptr as usize, flags as usize), 0);
            assert_eq!((ptr.read_unaligned(), flags.read_unaligned()), (1, 0));
            let mut handle = null_mut();
            assert_eq!(midiOutOpen(&mut handle, u32::MAX, 0, 0, 0), 0);
            choose(MidiMap::First); // Open ports stay on their original device.
            assert_eq!(
                midiOutMessage(handle, 0x2015, ptr as usize, flags as usize),
                MMSYSERR_NOTSUPPORTED
            );
            assert_eq!(ptr.read_unaligned(), 1);
            assert_eq!(midiOutGetID(handle, ptr), 0);
            assert_eq!(ptr.read_unaligned(), u32::MAX);
            assert_eq!(midiOutShortMsg(handle, MIDI_DATA), 0);
            assert!(defer_lock(&TRACE)
                .messages
                .contains(&(1, MODM_DATA, DRIVER_INSTANCE, MIDI_DATA as usize, 0)));
            assert_eq!(midiOutClose(handle), 0);
            choose(MidiMap::Scheme);
            assert_eq!(midiOutOpen(&mut handle, u32::MAX, 0, 0, 0), MMSYSERR_NOTSUPPORTED);
            assert!(handle.is_null());

            // A registered mapper takes precedence over direct fallback.
            let driver = drivers::open_test_driver(MIDI_MODULE, driver as *const () as usize, 0);
            let mut next = (*devices()).clone();
            next.attach(driver, Class::Mapper, |_, name| {
                (name == "modMessage").then_some(midi as *const () as usize)
            });
            let old = defer_lock(&CATALOG).replace(Arc::new(next));
            drop(old);
            assert_eq!(midiOutOpen(&mut handle, u32::MAX, 0, 0, 0), 0);
            assert_eq!(midiOutShortMsg(handle, MIDI_DATA), 0);
            assert!(defer_lock(&TRACE).messages.contains(&(
                u32::MAX,
                MODM_DATA,
                DRIVER_INSTANCE,
                MIDI_DATA as usize,
                0
            )));
            assert_eq!(midiOutClose(handle), 0);
        }
    }

    #[test]
    fn driver_output_messages_patch_cache_and_reentrant_close() {
        unsafe {
            let _fixture = Fixture::install(true);
            let mut raw = [0xacu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            defer_lock(&TRACE).fail_open = true;
            assert_eq!(midiOutOpen(out, 1, 0, 0, 0), 4);
            assert!(out.read_unaligned().is_null());
            defer_lock(&TRACE).fail_open = false;
            assert_eq!(midiOutOpen(out, 1, app as *const () as usize, APP_INSTANCE, 0x30000), 0);
            let h = out.read_unaligned();
            assert_eq!((raw[0], raw[9]), (0xac, 0xac));
            let mut id = 90;
            assert_eq!(midiOutGetID(h, &mut id), 0);
            assert_eq!(id, 1);
            assert_eq!(midiInGetID(h, &mut id), MMSYSERR_INVALHANDLE);
            assert_eq!(midiInClose(h), MMSYSERR_INVALHANDLE);
            assert_eq!(midiStreamPause(h), MMSYSERR_INVALHANDLE);
            let mut caps = [0u8; 84];
            assert_eq!(
                midiInGetDevCapsA(h as usize, caps.as_mut_ptr(), 44),
                MMSYSERR_BADDEVICEID
            );
            assert_eq!(midiOutGetDevCapsW(h as usize, caps.as_mut_ptr(), 84), 0);
            assert_eq!(caps[80], 7);
            let mut volume = 0;
            assert_eq!(midiOutSetVolume(h, 0x8888_cccc), 0);
            assert_eq!(midiOutGetVolume(1usize as HANDLE, &mut volume), 0);
            assert_eq!(volume, 0x8888_cccc);
            assert_eq!(midiOutGetVolume(h, null_mut()), MMSYSERR_INVALPARAM);
            assert_eq!(midiOutMessage(h, MODM_CLOSE, 0, 0), MMSYSERR_NOTSUPPORTED);
            assert_eq!(midiOutMessage(h, TEST_MESSAGE, usize::MAX, APP_INSTANCE), TEST_REPLY);
            {
                let trace = defer_lock(&TRACE);
                assert_eq!(trace.busy, MMSYSERR_HANDLEBUSY);
                assert_eq!(trace.self_close, 0);
                assert!(trace
                    .messages
                    .contains(&(1, TEST_MESSAGE, DRIVER_INSTANCE, usize::MAX, APP_INSTANCE)));
            }
            assert_eq!(midiOutShortMsg(h, MIDI_DATA), 0);
            let mut bytes = [0xceu8; 114];
            let mut data = [0xf0, 0x7e, 0, 0xf7];
            let hdr = init_header(&mut bytes, &mut data);
            assert_eq!(midiOutLongMsg(h, hdr, 112), MIDIERR_UNPREPARED);
            assert_eq!(midiOutPrepareHeader(h, hdr, 43), MMSYSERR_INVALPARAM);
            defer_lock(&TRACE).fail_prepare = true;
            let saved = bytes;
            assert_eq!(midiOutPrepareHeader(h, hdr, 44), MMSYSERR_NOTSUPPORTED);
            assert_eq!(bytes, saved);
            assert_eq!(midiOutLongMsg(h, hdr, 112), MIDIERR_UNPREPARED);
            defer_lock(&TRACE).fail_prepare = false;
            assert_eq!(midiOutPrepareHeader(h, hdr, 44), 0);
            assert_eq!(midiOutLongMsg(h, hdr, 112), 0);
            assert_eq!(bytes[25], 3);
            assert_eq!(midiOutUnprepareHeader(h, hdr, 112), 0);
            assert_eq!(bytes[25], 1);
            assert_eq!(hdr.add(16).cast::<usize>().read_unaligned(), APP_INSTANCE);
            assert_eq!((bytes[0], bytes[113]), (0xce, 0xce));
            let mut array = [0xddu8; 258];
            let patches = array.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(midiOutCachePatches(h, 0, patches, 5), MMSYSERR_INVALFLAG);
            assert_eq!(midiOutCacheDrumPatches(h, 0, null_mut(), 3), MMSYSERR_INVALPARAM);
            assert_eq!(midiOutCachePatches(h, 0x98a1, patches, 2), MMSYSERR_NOMEM);
            assert_eq!(patches.add(127).read_unaligned(), 0x98a1);
            assert_eq!(midiOutCacheDrumPatches(h, 0x31, patches, 3), 0);
            assert_eq!(patches.add(127).read_unaligned(), 0x31);
            assert_eq!((array[0], array[257]), (0xdd, 0xdd));
            assert_eq!(midiOutReset(h), 0);
            assert_eq!(midiOutClose(h), 0);
            assert_eq!(midiOutClose(h), MMSYSERR_INVALHANDLE);
            assert_eq!(midiOutMessage(h, TEST_MESSAGE, 0, 0), MMSYSERR_INVALHANDLE);
            let trace = defer_lock(&TRACE);
            assert_eq!(trace.notes, [MIDI_DATA]);
            assert_eq!(
                trace.notifications,
                [
                    (h as usize, 0x3c7, APP_INSTANCE, 0, 0),
                    (h as usize, MOM_DONE, APP_INSTANCE, hdr as usize, 0),
                    (h as usize, 0x3c8, APP_INSTANCE, 0, 0),
                ]
            );
        }
    }

    #[test]
    fn driver_input_queue_timestamp_and_thru_survive_failed_close() {
        unsafe {
            let _fixture = Fixture::install(true);
            let mut input = null_mut();
            let mut output = null_mut();
            assert_eq!(
                midiInOpen(&mut input, 0, app as *const () as usize, APP_INSTANCE, 0x30020),
                0
            );
            assert_eq!(midiOutOpen(&mut output, 1, 0, 0, 0), 0);
            let mut id = 18;
            assert_eq!(midiInGetID(input, &mut id), 0);
            assert_eq!(id, 0);
            assert_eq!(midiInMessage(input, MIDM_OPEN, 0, 0), MMSYSERR_NOTSUPPORTED);
            assert_eq!(midiInMessage(input, TEST_MESSAGE, usize::MAX, 0), TEST_REPLY);
            assert_eq!(midiConnect(output, output, null_mut()), MMSYSERR_NOTSUPPORTED);
            assert_eq!(midiDisconnect(output, output, null_mut()), MMSYSERR_NOTSUPPORTED);
            assert_eq!(midiConnect(input, null_mut(), null_mut()), MMSYSERR_INVALHANDLE);
            assert_eq!(midiConnect(input, output, null_mut()), 0);
            assert_eq!(midiConnect(input, output, null_mut()), MIDIERR_NOTREADY);
            let mut bytes = [0xceu8; 114];
            let mut data = [0; 128];
            let hdr = init_header(&mut bytes, &mut data);
            assert_eq!(midiInAddBuffer(input, hdr, 112), MIDIERR_UNPREPARED);
            assert_eq!(midiInPrepareHeader(input, hdr, 44), 0);
            assert_eq!(midiInAddBuffer(input, hdr, 112), 0);
            assert_eq!(midiInAddBuffer(input, hdr, 112), MIDIERR_STILLPLAYING);
            assert_eq!(midiInUnprepareHeader(input, hdr, 112), MIDIERR_STILLPLAYING);
            assert_eq!(midiInStart(input), 0);
            assert_eq!(midiInStop(input), 0);
            assert_eq!(midiDisconnect(input, output, null_mut()), 0);
            assert_eq!(midiInStart(input), 0);
            assert_eq!(midiInClose(input), MIDIERR_STILLPLAYING);
            assert_eq!(midiInReset(input), 0);
            assert_eq!(bytes[25], 3);
            assert_eq!(midiInUnprepareHeader(input, hdr, 44), 0);
            assert_eq!(bytes[25], 1);
            assert_eq!(midiInClose(input), 0);
            assert_eq!(midiOutClose(output), 0);
            assert_eq!(midiInStart(input), MMSYSERR_INVALHANDLE);
            let trace = defer_lock(&TRACE);
            assert_eq!(trace.notes, [MIDI_DATA]);
            assert_eq!(
                trace.notifications,
                [
                    (input as usize, 0x3c1, APP_INSTANCE, 0, 0),
                    (input as usize, MIM_DATA, APP_INSTANCE, MIDI_DATA as usize, 27),
                    (input as usize, MIM_DATA, APP_INSTANCE, MIDI_DATA as usize, 27),
                    (input as usize, MIM_LONGDATA, APP_INSTANCE, hdr as usize, 85),
                    (input as usize, 0x3c2, APP_INSTANCE, 0, 0),
                ]
            );
            assert_eq!(trace.input.flags, 0x30020);
        }
    }

    #[test]
    fn driver_cooked_stream_checks_event_extents_and_reports_real_ticks() {
        unsafe {
            let _fixture = Fixture::install(true);
            let mut stream = null_mut();
            let mut id = 1;
            assert_eq!(midiStreamOpen(&mut stream, &mut id, 2, 0, 0, 0), MMSYSERR_INVALPARAM);
            assert_eq!(midiStreamOpen(&mut stream, &mut id, 1, 0, 0, 0), MMSYSERR_NOTSUPPORTED);
            assert!(stream.is_null());
            id = 0;
            assert_eq!(
                midiStreamOpen(
                    &mut stream,
                    &mut id,
                    1,
                    app as *const () as usize,
                    APP_INSTANCE,
                    0x30000
                ),
                0
            );
            assert_eq!(midiOutClose(stream), MMSYSERR_INVALHANDLE);
            assert_eq!(defer_lock(&TRACE).stream_open, (1, 0, 0));
            assert_eq!(defer_lock(&TRACE).output.flags, 0x30002);
            let mut raw = [0xddu8; 14];
            let prop = raw.as_mut_ptr().add(1);
            prop.cast::<u32>().write_unaligned(7);
            assert_eq!(midiStreamProperty(stream, prop, 0x4000_0002), MMSYSERR_INVALPARAM);
            prop.cast::<u32>().write_unaligned(8);
            assert_eq!(midiStreamProperty(stream, prop, 0xc000_0002), MMSYSERR_INVALPARAM);
            assert_eq!(midiStreamProperty(stream, prop, 0x4000_0002), 0);
            assert_eq!(prop.add(4).cast::<u32>().read_unaligned(), 500_000);
            prop.add(4).cast::<u32>().write_unaligned(425_000);
            assert_eq!(midiStreamProperty(stream, prop, 0x8000_0002), 0);
            assert_eq!(defer_lock(&TRACE).tempo, 425_000);
            let mut bytes = [0xceu8; 114];
            let mut data = [0u8; 16];
            data[0..4].copy_from_slice(&77u32.to_le_bytes());
            data[8..12].copy_from_slice(&0x8000_0003u32.to_le_bytes());
            data[12..15].copy_from_slice(&[0xf0, 0, 0xf7]);
            let hdr = init_header(&mut bytes, &mut data);
            let used = hdr.add(12).cast::<u32>();
            used.write_unaligned(12);
            assert_eq!(midiStreamOut(stream, hdr, 112), MIDIERR_UNPREPARED);
            assert_eq!(midiOutPrepareHeader(stream, hdr, 112), 0);
            for bad in [8, 12, 15, 17] {
                used.write_unaligned(bad);
                assert_eq!(midiStreamOut(stream, hdr, 112), MMSYSERR_INVALPARAM);
            }
            used.write_unaligned(16);
            assert_eq!(midiStreamOut(stream, hdr, 44), 0);
            assert_eq!(midiStreamOut(stream, hdr, 44), MIDIERR_STILLPLAYING);
            assert_eq!(midiStreamPause(stream), 0);
            assert_eq!(midiStreamRestart(stream), 0);
            assert_eq!(bytes[25], 11);
            prop.cast::<u32>().write_unaligned(32);
            assert_eq!(midiStreamPosition(stream, prop, 8), MMSYSERR_INVALPARAM);
            assert_eq!(midiStreamPosition(stream, prop, 12), 0);
            assert_eq!(prop.add(4).cast::<u32>().read_unaligned(), 77);
            assert_eq!(midiStreamStop(stream), 0);
            assert_eq!(midiStreamPosition(stream, prop, 12), 0);
            assert_eq!(prop.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!((raw[0], raw[13]), (0xdd, 0xdd));
            assert_eq!(midiOutUnprepareHeader(stream, hdr, 112), 0);
            assert_eq!(midiStreamClose(stream), 0);
            assert_eq!(midiStreamRestart(stream), MMSYSERR_INVALHANDLE);
            let trace = defer_lock(&TRACE);
            assert!(trace
                .notifications
                .contains(&(stream as usize, MOM_DONE, APP_INSTANCE, hdr as usize, 0)));
            assert!(trace.messages.iter().any(|m| m.1 == MODM_PAUSE));
        }
    }

    #[test]
    fn typed_exports_resolve() {
        macro_rules! check {
            (($($t:ty),*) => $($name:ident),+ $(,)?) => {
                {
                    type Entry = unsafe extern "win64" fn($($t),*) -> u32;
                    $(
                        let function: Entry = $name;
                        assert_eq!(crate::lookup("winmm.dll", stringify!($name)), Some(function as *const ()));
                    )+
                }
            };
        }
        check!(() => auxGetNumDevs, midiInGetNumDevs, midiOutGetNumDevs);
        check!((usize, *mut u8, u32) => auxGetDevCapsA, auxGetDevCapsW, midiInGetDevCapsA, midiInGetDevCapsW,
            midiOutGetDevCapsA, midiOutGetDevCapsW);
        check!((u32, *mut u32) => auxGetVolume);
        check!((u32, u32) => auxSetVolume);
        check!((u32, u32, usize, usize) => auxOutMessage);
        check!((*mut HANDLE, u32, usize, usize, u32) => midiInOpen, midiOutOpen);
        check!((HANDLE) => midiInClose, midiInStart, midiInStop, midiInReset, midiOutClose, midiOutReset,
            midiStreamClose, midiStreamPause, midiStreamRestart, midiStreamStop);
        check!((HANDLE, *mut u32) => midiInGetID, midiOutGetID, midiOutGetVolume);
        check!((HANDLE, u32) => midiOutShortMsg, midiOutSetVolume);
        check!((HANDLE, *mut u8, u32) => midiInPrepareHeader, midiInUnprepareHeader, midiInAddBuffer,
            midiOutPrepareHeader, midiOutUnprepareHeader, midiOutLongMsg, midiStreamOut, midiStreamPosition,
            midiStreamProperty);
        check!((HANDLE, u32, usize, usize) => midiInMessage, midiOutMessage);
        check!((HANDLE, u32, *mut u16, u32) => midiOutCachePatches, midiOutCacheDrumPatches);
        check!((HANDLE, HANDLE, *mut std::ffi::c_void) => midiConnect, midiDisconnect);
        check!((*mut HANDLE, *mut u32, u32, usize, usize, u32) => midiStreamOpen);
    }

    unsafe extern "win64" fn mxd(id: u32, msg: u32, user: usize, p1: usize, p2: usize) -> u32 {
        defer_lock(&TRACE).messages.push((id, msg, user, p1, p2));
        let ptr = p1 as *mut u8;
        let read = |offset| ptr.add(offset).cast::<u32>().read_unaligned();
        let write = |offset, value| ptr.add(offset).cast::<u32>().write_unaligned(value);
        match msg {
            DRVM_INIT | DRVM_EXIT => 0,
            MXDM_GETNUMDEVS => 1,
            MXDM_GETDEVCAPS => {
                let ret = caps(p1, p2, "Panel", 1);
                if ret == 0 {
                    write(72, 0);
                }
                ret
            }
            MXDM_OPEN => {
                let desc = ptr.cast::<MixerOpenDesc>().read_unaligned();
                if desc.handle == 0 || desc.instance != APP_INSTANCE || desc.reserved != 0 {
                    return MMSYSERR_INVALPARAM;
                }
                (user as *mut usize).write_unaligned(DRIVER_INSTANCE);
                0
            }
            TEST_MESSAGE if user == 0 && p1 == APP_INSTANCE && p2 == usize::MAX => TEST_REPLY,
            _ if user != DRIVER_INSTANCE
                && (user != 0 || !matches!(msg, MXDM_GETLINEINFO..=MXDM_SETCONTROLDETAILS)) =>
            {
                MMSYSERR_INVALHANDLE
            }
            MXDM_GETLINEINFO if read(0) == 284 && p2 == 4 => {
                let (id, name) = match read(204) {
                    3 => (1, "Synth"), // two ports share this name, only #1 has a mixer
                    4 => (0, "Source"),
                    5 => (0, "Line"),
                    _ => return super::super::MIXERR_INVALLINE,
                };
                if read(212) != 0x1122_3344
                    || read(216) != 0x0001_0004
                    || crate::strings::from_wide(ptr.add(220).cast()) != name
                {
                    return super::super::MIXERR_INVALLINE;
                }
                write(12, 503);
                write(208, id);
                0
            }
            MXDM_GETLINEINFO if read(0) == 284 => {
                write(12, 503);
                write(40, 1);
                let line = std::slice::from_raw_parts_mut(ptr, 284);
                mm_put_name(&mut line[44..76], "Short", true);
                mm_put_name(&mut line[76..204], "Signal", true);
                mm_put_name(&mut line[220..], "Product", true);
                0
            }
            MXDM_GETLINECONTROLS if read(0) == 28 && read(12) == 1 && read(16) == 228 => {
                let array = ptr.add(20).cast::<*mut u8>().read_unaligned();
                let row = std::slice::from_raw_parts_mut(array, 228);
                row.fill(0);
                row[0..4].copy_from_slice(&228u32.to_le_bytes());
                row[4..8].copy_from_slice(&36u32.to_le_bytes());
                mm_put_name(&mut row[20..52], "One", true);
                mm_put_name(&mut row[52..180], "Pick", true);
                row[184..188].copy_from_slice(&1023u32.to_le_bytes());
                0
            }
            MXDM_GETCONTROLDETAILS | MXDM_SETCONTROLDETAILS if read(0) == 32 => {
                let value = ptr.add(24).cast::<*mut u8>().read_unaligned();
                if msg == MXDM_SETCONTROLDETAILS {
                    defer_lock(&TRACE).aux_volume = value.cast::<u32>().read_unaligned();
                } else if p2 == 0 {
                    value.cast::<u32>().write_unaligned(defer_lock(&TRACE).aux_volume);
                } else if read(20) == 136 {
                    let text = std::slice::from_raw_parts_mut(value, 136);
                    text[0..4].copy_from_slice(&503u32.to_le_bytes());
                    mm_put_name(&mut text[8..], "First", true);
                } else {
                    return MMSYSERR_INVALPARAM;
                }
                0
            }
            MXDM_CLOSE => 0,
            _ => MMSYSERR_NOTSUPPORTED,
        }
    }

    unsafe fn install_mixer() {
        let mixer = drivers::open_test_driver(0x3_0030_0000, driver as *const () as usize, 0);
        let mut catalog = (*devices()).clone();
        catalog.attach(mixer, Class::Mixer, |_, name| {
            (name == "mxdMessage").then_some(mxd as *const () as usize)
        });
        let previous = defer_lock(&CATALOG).replace(Arc::new(catalog));
        drop(previous);
    }

    #[test]
    fn driver_mixer_resolves_aux_and_midi_targets_by_caps_and_actual_id() {
        let _audio = crate::audio::audio_test_lock();
        crate::audio::backend::force_backend(Some(crate::audio::backend::Backend::Null));
        crate::audio::backend::force_output_devices(Some(vec![crate::audio::backend::null_device()]));
        crate::audio::backend::force_input_devices(Some(vec![crate::audio::backend::null_capture_device()]));
        unsafe {
            let _fixture = Fixture::install(true);
            let mut bytes = [0xcdu8; 286];
            let ptr = bytes.as_mut_ptr().add(1);
            let out = ptr.cast::<u32>();
            assert_eq!(super::super::mixerGetID(0, out, 0x5000_0000), MMSYSERR_NODRIVER);
            assert_eq!(out.read_unaligned(), u32::MAX);
            assert_eq!((bytes[0], bytes[5]), (0xcd, 0xcd));
            let mut input = null_mut();
            let mut output = null_mut();
            assert_eq!(midiInOpen(&mut input, 0, 0, 0, 0), 0);
            assert_eq!(midiOutOpen(&mut output, 1, 0, 0, 0), 0);
            install_mixer();
            assert_eq!(super::super::mixerGetID(0, out, 0x3000_0000), MMSYSERR_NODRIVER);
            assert_eq!(out.read_unaligned(), u32::MAX);
            out.write_unaligned(42);
            assert_eq!(super::super::mixerGetID(9, out, 0x3000_0000), MMSYSERR_BADDEVICEID);
            assert_eq!(
                super::super::mixerGetID(input as usize, out, 0xb000_0000),
                MMSYSERR_INVALHANDLE
            );
            assert_eq!(super::super::mixerGetID(0, out, 0xd000_0000), MMSYSERR_INVALFLAG);
            assert_eq!(out.read_unaligned(), 42);
            for (object, class) in [
                (1usize, 0x3000_0000),
                (0, 0x4000_0000),
                (0, 0x5000_0000),
                (output as usize, 0xb000_0000),
                (input as usize, 0xc000_0000),
            ] {
                assert_eq!(super::super::mixerGetID(object, out, class), 0);
                assert_eq!(out.read_unaligned(), 2);
                let mut handle = 0;
                assert_eq!(
                    super::super::mixerOpen(&mut handle, object.try_into().unwrap(), 0, APP_INSTANCE, class),
                    0
                );
                assert_eq!(super::super::mixerGetID(handle, out, 0x8000_0000), 0);
                assert_eq!(out.read_unaligned(), 2);
                assert_eq!(super::super::mixerClose(handle), 0);
                out.write_unaligned(284);
                assert_eq!(super::super::mixerGetLineInfoW(object, ptr, class), 0);
                assert_eq!(ptr.add(12).cast::<u32>().read_unaligned(), 503);
                assert_eq!((bytes[0], bytes[285]), (0xcd, 0xcd));
            }
            // The same mixer can be addressed through each source class.
            // Object flags are consumed by winmm before MXDM_* reaches the driver.
            let mut row = [0xaau8; 230];
            let data = row.as_mut_ptr().add(1);
            let word = |offset| ptr.add(offset).cast::<u32>();
            ptr.write_bytes(0, 32);
            word(0).write_unaligned(28);
            word(4).write_unaligned(503);
            word(12).write_unaligned(1);
            word(16).write_unaligned(228);
            ptr.add(20).cast::<*mut u8>().write_unaligned(data);
            assert_eq!(
                super::super::mixerGetLineControlsW(output as usize, ptr, 0xb000_0000),
                0
            );
            assert_eq!(data.add(4).cast::<u32>().read_unaligned(), 36);
            assert_eq!((row[0], row[229]), (0xaa, 0xaa));
            ptr.write_bytes(0, 32);
            word(0).write_unaligned(32);
            word(4).write_unaligned(36);
            word(8).write_unaligned(1);
            word(20).write_unaligned(4);
            ptr.add(24).cast::<*mut u8>().write_unaligned(data);
            data.cast::<u32>().write_unaligned(571);
            assert_eq!(super::super::mixerSetControlDetails(0, ptr, 0x5000_0000), 0);
            data.cast::<u32>().write_unaligned(0);
            assert_eq!(
                super::super::mixerGetControlDetailsW(input as usize, ptr, 0xc000_0000),
                0
            );
            assert_eq!(data.cast::<u32>().read_unaligned(), 571);
            assert_eq!(midiOutClose(output), 0);
            assert_eq!(midiInClose(input), 0);
            data.cast::<u32>().write_unaligned(951);
            assert_eq!(
                super::super::mixerGetControlDetailsW(input as usize, ptr, 0xc000_0000),
                MMSYSERR_INVALHANDLE
            );
            assert_eq!(data.cast::<u32>().read_unaligned(), 951);
            assert_eq!(
                super::super::mixerGetID(output as usize, out, 0xb000_0000),
                MMSYSERR_INVALHANDLE
            );
            assert_eq!(
                super::super::mixerGetID(input as usize, out, 0xc000_0000),
                MMSYSERR_INVALHANDLE
            );
        }
    }

    #[test]
    fn driver_mixer_handles_custom_messages_and_translates_ansi_arrays() {
        let _audio = crate::audio::audio_test_lock();
        crate::audio::backend::force_backend(Some(crate::audio::backend::Backend::Null));
        crate::audio::backend::force_output_devices(Some(vec![crate::audio::backend::null_device()]));
        crate::audio::backend::force_input_devices(Some(vec![crate::audio::backend::null_capture_device()]));
        unsafe {
            let _fixture = Fixture::install(false);
            install_mixer();
            assert_eq!(super::super::mixerGetNumDevs(), 3);
            assert_eq!(
                super::super::mixerMessage(2, TEST_MESSAGE, APP_INSTANCE, usize::MAX),
                TEST_REPLY
            );
            assert_eq!(super::super::mixerMessage(2, MXDM_OPEN, 0, 0), MMSYSERR_INVALPARAM);
            assert_eq!(super::super::mixerMessage(3, TEST_MESSAGE, 0, 0), MMSYSERR_INVALHANDLE);
            let mut bytes = [0xcdu8; 286];
            let ptr = bytes.as_mut_ptr().add(1);
            let word = |offset| ptr.add(offset).cast::<u32>();
            assert_eq!(super::super::mixerGetDevCapsA(2, ptr, 48), 0);
            assert_eq!(&bytes[9..15], b"Panel\0");
            assert_eq!(word(44).read_unaligned(), 1);
            let mut h = 0;
            assert_eq!(super::super::mixerOpen(&mut h, 2, 0, APP_INSTANCE, 0), 0);
            assert_eq!(super::super::mixerMessage(h, TEST_MESSAGE, 0, 0), MMSYSERR_NOTSUPPORTED);
            let mut id = 0;
            assert_eq!(super::super::mixerGetID(h, &mut id, 0x8000_0000), 0);
            assert_eq!(id, 2);
            word(0).write_unaligned(172);
            assert_eq!(super::super::mixerGetLineInfoA(h, ptr, 0), 0);
            assert_eq!(word(12).read_unaligned(), 503);
            assert_eq!(&bytes[45..51], b"Short\0");
            assert_eq!(&bytes[61..68], b"Signal\0");
            assert_eq!(&bytes[141..149], b"Product\0");
            assert_eq!(bytes[173], 0xcd);
            word(0).write_unaligned(284);
            assert_eq!(super::super::mixerGetLineInfoW(h, ptr, 0x8000_0000), 0);
            assert_eq!(ptr.add(44).cast::<u16>().read_unaligned(), b'S' as u16);
            let mut array = [0xaau8; 230];
            let data = array.as_mut_ptr().add(1);
            word(0).write_unaligned(28);
            word(4).write_unaligned(503);
            word(12).write_unaligned(1);
            word(16).write_unaligned(148);
            ptr.add(20).cast::<*mut u8>().write_unaligned(data);
            assert_eq!(super::super::mixerGetLineControlsA(h, ptr, 0), 0);
            assert_eq!(data.cast::<u32>().read_unaligned(), 148);
            assert_eq!(&array[21..25], b"One\0");
            assert_eq!(&array[37..42], b"Pick\0");
            assert_eq!(data.add(104).cast::<u32>().read_unaligned(), 1023);
            assert_eq!(array[149], 0xaa);
            word(16).write_unaligned(228);
            assert_eq!(super::super::mixerGetLineControlsW(h, ptr, 0), 0);
            assert_eq!(data.cast::<u32>().read_unaligned(), 228);
            assert_eq!(array[229], 0xaa);
            word(0).write_unaligned(32);
            word(4).write_unaligned(36);
            word(8).write_unaligned(1);
            word(12).write_unaligned(0);
            word(20).write_unaligned(4);
            ptr.add(24).cast::<*mut u8>().write_unaligned(data);
            data.cast::<u32>().write_unaligned(427);
            assert_eq!(super::super::mixerSetControlDetails(h, ptr, 0), 0);
            data.cast::<u32>().write_unaligned(0);
            assert_eq!(super::super::mixerGetControlDetailsW(h, ptr, 0), 0);
            assert_eq!(data.cast::<u32>().read_unaligned(), 427);
            word(12).write_unaligned(1);
            word(20).write_unaligned(72);
            assert_eq!(super::super::mixerGetControlDetailsA(h, ptr, 1), 0);
            assert_eq!(&array[9..15], b"First\0");
            assert_eq!(data.cast::<u32>().read_unaligned(), 503);
            assert_eq!(super::super::mixerClose(h), 0);
            assert_eq!(super::super::mixerClose(h), MMSYSERR_INVALHANDLE);
        }
    }
}
