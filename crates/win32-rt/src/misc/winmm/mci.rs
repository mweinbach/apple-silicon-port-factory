// Adapted from Wine 12.0-rc2 dlls/winmm/{mci.c,winmm_res.rc,tests/mci.c},
// dlls/mciwave/mciwave.c and include/{mmsystem.h,mmddk.h}.
// Copyright 1994 Martin Ayotte, 1998-2000, 2005 Eric Pouech, 1998 Luiz Otavio L. Zorzella,
// 2000 Francois Jacques, 2006 Jan Zerebecki, 2009 Jörg Höhle and the Wine project.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! MCI waveaudio and configured driver dispatch. The text and binary command interfaces
//! share one alias namespace, timebase, seek position and driver lifetime.
//! PCM and float playback use the same WaveOut path as direct API calls.
//! Recording and file mutation remain unsupported.

mod installable;
mod params;
mod playback;
mod system;

use params::{Encoding, Params};

use super::{
    mciDriverNotify, mmioAscend, mmioClose, mmioDescend, mmioOpenW, mmioRead, mmioSeek, MmckInfo, FOURCC_RIFF,
    MMIO_ALLOCBUF, MMIO_FINDCHUNK, MMIO_SEEK_END, MMIO_SEEK_SET,
};
use crate::audio::format::{WaveFormat, WAVEFORMATEX, WAVE_FORMAT_PCM};
use crate::strings::to_wide_z;
use crate::types::{BOOL, FALSE, HANDLE, HMODULE, HWND, TRUE};
use crate::user32::{input, message, MSG};
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, Weak};

type MciResult<T> = Result<T, u32>;

const INVALID_ID: u32 = 257;
const BAD_KEYWORD: u32 = 259;
const BAD_COMMAND: u32 = 261;
const HARDWARE: u32 = 262;
const INVALID_NAME: u32 = 263;
const OUT_OF_MEMORY: u32 = 264;
const DEVICE_OPEN: u32 = 265;
const MISSING_COMMAND: u32 = 267;
const OVERFLOW: u32 = 268;
const MISSING_STRING: u32 = 269;
const BAD_INTEGER: u32 = 270;
const MISSING_PARAMETER: u32 = 273;
const UNSUPPORTED: u32 = 274;
const FILE_NOT_FOUND: u32 = 275;
const CANNOT_USE_ALL: u32 = 279;
const EXTENSION_NOT_FOUND: u32 = 281;
const OUT_OF_RANGE: u32 = 282;
const INCOMPATIBLE: u32 = 284;
const TYPE_REQUIRED: u32 = 287;
const DUPLICATE_ALIAS: u32 = 289;
const BAD_CONSTANT: u32 = 290;
const MISSING_DEVICE: u32 = 292;
const BAD_TIME_FORMAT: u32 = 293;
const MISSING_QUOTE: u32 = 294;
const DUPLICATE_FLAGS: u32 = 295;
const INVALID_FILE: u32 = 296;
const NULL_BLOCK: u32 = 297;
const NEW_REQUIRES_ALIAS: u32 = 299;
const NOTIFY_AUTO_OPEN: u32 = 300;
const NONAPPLICABLE: u32 = 302;
const EXTRA_CHARS: u32 = 305;
const NOT_INSTALLED: u32 = 306;

const ALL: u32 = u32::MAX;
const WAVE_AUDIO: u32 = 522;
const MODE_STOP: u32 = 525;
const MODE_PLAY: u32 = 526;
const MODE_PAUSE: u32 = 529;
const MILLISECONDS: u32 = 0;
const BYTES: u32 = 8;
const SAMPLES: u32 = 9;
const DEVICE_TYPES: [&str; 11] = [
    "vcr",
    "videodisc",
    "overlay",
    "cdaudio",
    "dat",
    "scanner",
    "animation",
    "digitalvideo",
    "other",
    "waveaudio",
    "sequencer",
];

const OPEN: u32 = 0x803;
const CLOSE: u32 = 0x804;
const PLAY: u32 = 0x806;
const SEEK: u32 = 0x807;
const STOP: u32 = 0x808;
const PAUSE: u32 = 0x809;
const CUE: u32 = 0x830;
const RESUME: u32 = 0x855;
const INFO: u32 = 0x80a;
const CAPS: u32 = 0x80b;
const SET: u32 = 0x80d;
const SYSINFO: u32 = 0x810;
const BREAK: u32 = 0x811;
const SOUND: u32 = 0x812;
const STATUS: u32 = 0x814;
const NOTIFY: u32 = 1;
const WAIT: u32 = 2;
const FROM: u32 = 4;
const TO: u32 = 8;
const TRACK: u32 = 0x10;
const SHAREABLE: u32 = 0x100;
const ELEMENT: u32 = 0x200;
const ALIAS: u32 = 0x400;
const ELEMENT_ID: u32 = 0x800;
const TYPE_ID: u32 = 0x1000;
const TYPE: u32 = 0x2000;
const ITEM: u32 = 0x100;
const START: u32 = 0x200;
const SEEK_START: u32 = 0x100;
const SEEK_END: u32 = 0x200;
const TIME_FORMAT: u32 = 0x400;
const AUDIO: u32 = 0x800;
const AUDIO_ON: u32 = 0x2000;
const AUDIO_OFF: u32 = 0x4000;
const WAVE_INPUT: u32 = 0x0040_0000;
const WAVE_OUTPUT: u32 = 0x0080_0000;
const ANY_OUTPUT: u32 = 0x0800_0000;
const PRODUCT: u32 = 0x100;
const FILE: u32 = 0x200;
const QUANTITY: u32 = 0x100;
const OPEN_ONLY: u32 = 0x200;
const NAME: u32 = 0x400;
const INSTALLNAME: u32 = 0x800;

struct Stream(usize);

impl Drop for Stream {
    fn drop(&mut self) {
        // An installed MMIO procedure can call back into MCI. Never drop an
        // open stream while holding DEVICES.
        unsafe { mmioClose(self.0, 0) };
    }
}

struct Wave {
    stream: Option<Arc<Stream>>,
    playback: Option<Arc<playback::Playback>>,
    header: [u8; 40],
    data_offset: u32,
    output: u32,
    volume: u32,
    format: WAVEFORMATEX,
    length: u32,
    position: u32,
    time_format: u32,
}

impl Wave {
    fn open(file: &str) -> MciResult<Self> {
        // mciwave initializes a device without a file to mono 8-bit PCM.
        let mut wave = Self {
            stream: None,
            playback: None,
            header: [0; 40],
            data_offset: 0,
            output: super::WAVE_MAPPER,
            volume: u32::MAX,
            format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM,
                nChannels: 1,
                nSamplesPerSec: 11025,
                nAvgBytesPerSec: 11025,
                nBlockAlign: 1,
                wBitsPerSample: 8,
                cbSize: 0,
            },
            length: 0,
            position: 0,
            time_format: MILLISECONDS,
        };
        if file.is_empty() {
            return Ok(wave);
        }

        const MMIO_DENYWRITE: u32 = 0x20;
        let name = to_wide_z(file);
        unsafe {
            let h = mmioOpenW(name.as_ptr(), null_mut(), MMIO_ALLOCBUF | MMIO_DENYWRITE);
            if h == 0 {
                return Err(FILE_NOT_FOUND);
            }
            wave.stream = Some(Arc::new(Stream(h)));
            let size = mmioSeek(h, 0, MMIO_SEEK_END);
            let mut riff = MmckInfo::default();
            let mut fmt = MmckInfo { ckid: u32::from_le_bytes(*b"fmt "), ..Default::default() };
            let mut data = MmckInfo { ckid: u32::from_le_bytes(*b"data"), ..Default::default() };
            if size < 12
                || mmioSeek(h, 0, MMIO_SEEK_SET) != 0
                || mmioDescend(h, &mut riff, null(), 0) != 0
                || riff.ckid != FOURCC_RIFF
                || riff.fcc_type != u32::from_le_bytes(*b"WAVE")
                || riff.cksize > size as u32 - 8
                || mmioDescend(h, &mut fmt, &riff, MMIO_FINDCHUNK) != 0
                || fmt.cksize < 16
                || fmt.cksize == 17
            {
                return Err(INVALID_FILE);
            }

            // Read only the fixed format header, even for very large chunks.
            // Zero-fill cbSize on the 16-byte PCMWAVEFORMAT variant.
            let mut header = [0u8; 40];
            let n = fmt.cksize.min(header.len() as u32) as i32;
            if mmioRead(h, header.as_mut_ptr(), n) != n
                || mmioAscend(h, &mut fmt, 0) != 0
                || mmioDescend(h, &mut data, &riff, MMIO_FINDCHUNK) != 0
            {
                return Err(INVALID_FILE);
            }
            let p = header.as_ptr().cast::<WAVEFORMATEX>();
            let f = p.read_unaligned();
            if (fmt.cksize >= 18 && 18 + f.cbSize as u32 > fmt.cksize)
                || f.nBlockAlign == 0
                || f.nAvgBytesPerSec == 0
                || f.nSamplesPerSec == 0
                || f.nSamplesPerSec.checked_mul(f.nBlockAlign as u32) != Some(f.nAvgBytesPerSec)
                || data.cksize % f.nBlockAlign as u32 != 0
            {
                return Err(INVALID_FILE);
            }
            WaveFormat::from_ptr(p).map_err(|_| UNSUPPORTED)?;
            wave.format = f;
            wave.header = header;
            wave.data_offset = data.dw_data_offset;
            wave.length = data.cksize;
        }
        Ok(wave)
    }

    fn time(&self, bytes: u32) -> u32 {
        let rate = self.format.nAvgBytesPerSec as u64;
        match self.time_format {
            BYTES => bytes,
            SAMPLES => bytes / self.format.nBlockAlign as u32,
            _ => ((bytes as u64 * 1000 + rate / 2) / rate) as u32,
        }
    }

    fn current_position(&self) -> u32 {
        self.playback.as_ref().map_or(self.position, |p| p.position())
    }

    fn bytes(&self, target: SeekTo) -> MciResult<u32> {
        let end = self.length as u64;
        let block = self.format.nBlockAlign as u64;
        let bytes = match target {
            SeekTo::Start => 0,
            SeekTo::End => end,
            SeekTo::Time(t) => match self.time_format {
                BYTES => t as u64,
                SAMPLES => t as u64 * block,
                _ => {
                    let b = (t as u64 * self.format.nAvgBytesPerSec as u64 + 500) / 1000;
                    if b > end && t == self.time(self.length) {
                        end
                    } else {
                        b
                    }
                }
            },
        };
        if bytes > end {
            return Err(OUT_OF_RANGE);
        }
        Ok((bytes / block * block) as u32)
    }

    fn status(&self, item: u32, start: bool, track: Option<u32>) -> MciResult<Reply> {
        if track.is_some_and(|t| t != 1) {
            return Err(OUT_OF_RANGE);
        }
        let f = self.format;
        Ok(match item {
            1 | 2 if self.stream.is_none() => return Err(UNSUPPORTED),
            1 => Reply::Number(self.time(self.length)),
            2 => Reply::Number(if start { 0 } else { self.time(self.current_position()) }),
            3 | 8 => Reply::Number(1), // Number of tracks, current track.
            4 => match self.playback.as_ref().map(|p| p.mode()) {
                Some(MODE_PLAY) => Reply::Named(MODE_PLAY, "playing"),
                Some(MODE_PAUSE) => Reply::Named(MODE_PAUSE, "paused"),
                _ => Reply::Named(MODE_STOP, "stopped"),
            },
            5 | 7 => Reply::boolean(true), // Media present, ready.
            6 => Reply::Named(
                self.time_format,
                match self.time_format {
                    SAMPLES => "samples",
                    BYTES => "bytes",
                    _ => "milliseconds",
                },
            ),
            0x4001 if f.wFormatTag == WAVE_FORMAT_PCM => Reply::Named(1, "pcm"),
            0x4001 => Reply::Number(f.wFormatTag as u32),
            0x4002 => Reply::Number(f.nChannels as u32),
            0x4003 => Reply::Number(f.nSamplesPerSec),
            0x4004 => Reply::Number(f.nAvgBytesPerSec),
            0x4005 => Reply::Number(f.nBlockAlign as u32),
            0x4006 => Reply::Number(f.wBitsPerSample as u32),
            WAVE_OUTPUT if self.output == super::WAVE_MAPPER => Reply::Named(u16::MAX as u32, "mapper"),
            WAVE_OUTPUT => Reply::Number(self.output),
            _ => return Err(UNSUPPORTED),
        })
    }
}

fn output_name(id: u32) -> MciResult<Reply> {
    // WAVEOUTCAPSW.szPname is a 32-unit field at offset 8.
    let mut caps = [0u16; 42];
    if unsafe { super::waveOutGetDevCapsW(id as usize, caps.as_mut_ptr().cast(), 84) } != 0 {
        return Err(DEVICE_OPEN);
    }
    let field = &caps[4..36];
    let len = field.iter().position(|&unit| unit == 0).unwrap_or(field.len());
    Ok(Reply::Text(String::from_utf16_lossy(&field[..len])))
}

fn capability(item: u32) -> MciResult<Reply> {
    Ok(match item {
        2 | 5 | 6 | 8 => Reply::boolean(true), // Audio, files, compound device, playback.
        4 => Reply::Named(WAVE_AUDIO, "waveaudio"),
        // This driver cannot record, display video, eject or save.
        1 | 3 | 7 | 9 => Reply::boolean(false),
        0x4001 => Reply::Number(0),
        0x4002 => Reply::Number(unsafe { super::waveOutGetNumDevs() }),
        _ => return Err(BAD_COMMAND),
    })
}

enum Backend {
    Wave(Wave),
    Installed(installable::Driver),
}

struct Device {
    id: u32,
    creator: u32,
    auto_close: bool,
    alias: String,
    key: String,
    file: String,
    backend: Backend,
    driver_data: usize,
    yield_state: system::Yield,
}

impl Device {
    fn new(alias: &str, file: &str, backend: Backend) -> Self {
        Self {
            id: 0,
            creator: crate::teb::thread_id(),
            auto_close: false,
            alias: alias.into(),
            key: alias.to_lowercase(),
            file: file.into(),
            backend,
            driver_data: 0,
            yield_state: system::Yield::default(),
        }
    }

    fn active(&self) -> Option<Arc<playback::Playback>> {
        match &self.backend {
            Backend::Wave(wave) => wave.playback.clone(),
            Backend::Installed(_) => None,
        }
    }

    fn wave_mut(&mut self) -> MciResult<&mut Wave> {
        match &mut self.backend {
            Backend::Wave(wave) => Ok(wave),
            Backend::Installed(_) => Err(INVALID_ID),
        }
    }

    fn device_type(&self) -> u32 {
        match &self.backend {
            Backend::Wave(_) => WAVE_AUDIO,
            Backend::Installed(driver) => driver.kind,
        }
    }

    fn install_name(&self) -> &str {
        match &self.backend {
            Backend::Wave(_) => "WAVEAUDIO",
            Backend::Installed(driver) => &driver.name,
        }
    }
}

#[derive(Default)]
struct Open {
    kind: Option<String>,
    type_id: Option<usize>,
    element_id: Option<u32>,
    file: Option<String>,
    alias: Option<String>,
    shareable: bool,
}

impl Open {
    fn named(name: &str) -> Self {
        let mut open = Self::default();
        if let Some((kind, file)) = name.split_once('!') {
            open.kind = Some(kind.into());
            open.file = Some(file.into());
        } else if DEVICE_TYPES.iter().any(|s| s.eq_ignore_ascii_case(name)) {
            open.kind = Some(name.into());
        } else {
            open.file = Some(name.into());
        }
        open
    }

    fn infer_type(mut self, text: bool) -> Self {
        if self.kind.is_some() || self.element_id.is_some() {
            return self;
        }
        let Some(name) = self.file.as_deref().filter(|name| !name.is_empty()) else { return self };
        let leaf = name.rsplit(['/', '\\', ':']).next().unwrap_or("");
        if let Some((_, extension)) = leaf.rsplit_once('.') {
            if !extension.is_empty() && !extension.eq_ignore_ascii_case("wav") {
                self.kind = super::drivers::registry_value(extension, "MCI Extensions").filter(|s| !s.is_empty());
            }
        } else if text && name == leaf && super::drivers::configured_driver(name, "MCI").is_some() {
            // A configured type can be opened by its installation name.
            // It is never interpreted as a module path.
            self.kind = self.file.take();
        }
        self
    }

    fn prepare(self, text: bool, publish: bool) -> MciResult<Device> {
        if self.element_id.is_some() {
            return Err(BAD_KEYWORD); // Numeric elements are driver-defined, never waveaudio files.
        }
        let file = self.file.as_deref().unwrap_or("");
        if let Some(kind) = self.kind.as_deref() {
            if kind.eq_ignore_ascii_case("all") {
                return Err(CANNOT_USE_ALL);
            }
            if !kind.eq_ignore_ascii_case("waveaudio") {
                return Err(if text { INVALID_NAME } else { NOT_INSTALLED });
            }
        } else if self.file.is_none() {
            return Err(INVALID_NAME);
        } else if !file.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("wav")) {
            return Err(if text && !file.contains('.') { INVALID_NAME } else { EXTENSION_NOT_FOUND });
        }
        if self.shareable {
            return Err(UNSUPPORTED);
        }
        let alias = self.alias.as_deref().or(self.file.as_deref()).unwrap_or("WAVEAUDIO");
        if alias.is_empty() {
            return Err(NEW_REQUIRES_ALIAS);
        }
        // Duplicate aliases take precedence over file errors. MMIO may enter
        // guest code, so check again when publishing the opened device.
        if publish && DEVICES.lock().unwrap().by_name(alias) != 0 {
            return Err(if self.alias.is_some() { DUPLICATE_ALIAS } else { DEVICE_OPEN });
        }
        Ok(Device::new(alias, file, Backend::Wave(Wave::open(file)?)))
    }
}

// Keep insertion order for MCI_SYSINFO_NAME and reuse the lowest available
// device ID after a close. Zero and the legacy 16-bit ALL sentinel are reserved.
struct Devices {
    open: Vec<Device>,
    free: BTreeSet<u32>,
    // A rejected installable open can still have a DRV_CLOSE pending.
    // Keep only its ID and opaque driver data until the final callback.
    retiring: BTreeMap<u32, usize>,
}

static DEVICES: Mutex<Devices> =
    Mutex::new(Devices { open: Vec::new(), free: BTreeSet::new(), retiring: BTreeMap::new() });

impl Devices {
    fn find(&mut self, id: u32) -> Option<&mut Device> {
        self.open.iter_mut().find(|d| d.id == id)
    }

    fn driver_data(&mut self, id: u32) -> Option<&mut usize> {
        self.open.iter_mut().find(|d| d.id == id).map(|d| &mut d.driver_data).or_else(|| self.retiring.get_mut(&id))
    }

    fn remove_idle_auto(&mut self, id: u32) -> Option<Device> {
        let i = self.open.iter().position(|d| d.id == id && d.auto_close && d.active().is_none())?;
        self.free.insert(id);
        Some(self.open.remove(i))
    }

    fn by_name(&self, name: &str) -> u32 {
        if name.eq_ignore_ascii_case("all") {
            return ALL;
        }
        let key = name.to_lowercase();
        self.open.iter().find(|d| d.key == key).map_or(0, |d| d.id)
    }
}

fn open_device(open: Open, text: bool, auto_close: bool, common: u32, callback: Option<HWND>) -> MciResult<Reply> {
    let open = open.infer_type(text);
    if !auto_close
        && open
            .kind
            .as_ref()
            .is_some_and(|kind| !kind.eq_ignore_ascii_case("waveaudio") && !kind.eq_ignore_ascii_case("all"))
    {
        return installable::open(open, text, common, callback);
    }
    let duplicate = if open.alias.is_some() { DUPLICATE_ALIAS } else { DEVICE_OPEN };
    let mut device = open.prepare(text, true)?;
    device.auto_close = auto_close;
    publish(device, duplicate).map(Reply::Opened)
}

fn publish(mut device: Device, duplicate: u32) -> MciResult<u32> {
    let mut registry = DEVICES.lock().unwrap();
    if registry.by_name(&device.alias) != 0 {
        return Err(duplicate);
    }
    let id = registry.free.pop_first().unwrap_or((registry.open.len() + registry.retiring.len()) as u32 + 1);
    if id >= u16::MAX as u32 {
        return Err(OUT_OF_MEMORY);
    }
    device.id = id;
    registry.open.push(device);
    Ok(id)
}

// An open callback can invalidate a previously writable guest buffer.
// Roll back the device if either interface cannot deliver its ID.
fn deliver_open(id: u32, written: MciResult<()>) -> MciResult<()> {
    if written.is_err() {
        let _ = close_device(id, 0, None);
    }
    written
}

fn close_device(id: u32, common: u32, callback: Option<HWND>) -> MciResult<Reply> {
    let owner = crate::teb::thread_id();
    let mut removed = Vec::new();
    let drivers;
    {
        let mut registry = DEVICES.lock().unwrap();
        if id != ALL && registry.find(id).ok_or(INVALID_ID)?.creator != owner {
            return Err(INVALID_NAME);
        }
        drivers = installable::closing(&mut registry, id, owner)?;
        let Devices { open, free, .. } = &mut *registry;
        for device in open.extract_if(.., |d| {
            d.creator == owner && (d.id == id || id == ALL) && matches!(d.backend, Backend::Wave(_))
        }) {
            free.insert(device.id);
            removed.push(device);
        }
    }
    // Abort in-flight commands before sending CLOSE notifications. Wait and
    // release retained MMIO handles after unlocking, including for CLOSE ALL.
    let mut result = Ok(());
    for device in &removed {
        if let Some(playback) = device.active() {
            result = result.and(playback.stop());
        }
    }
    for driver in drivers {
        result = result.and(driver.close(common, callback));
    }
    result?;
    Ok(Reply::Closed(removed.iter().rev().map(|d| d.id).collect()))
}

fn standard_type(name: &str) -> Option<u32> {
    DEVICE_TYPES.iter().position(|s| s.eq_ignore_ascii_case(name)).map(|index| index as u32 + 513)
}

fn installed_names(configured: Vec<String>, kind: Option<u32>, registry: &Devices) -> Vec<String> {
    let mut seen = BTreeSet::new();
    std::iter::once("waveaudio".to_owned())
        .chain(configured)
        .filter(|name| {
            if name.trim().is_empty() || name.eq_ignore_ascii_case("all") || !seen.insert(name.to_uppercase()) {
                return false;
            }
            let Some(kind) = kind else { return true };
            // Private aliases have no known device type until DRV_OPEN has
            // returned it. Standard installation names can have a numeric suffix.
            let ty = registry
                .open
                .iter()
                .find(|d| d.install_name().eq_ignore_ascii_case(name))
                .map(Device::device_type)
                .or_else(|| standard_type(name.trim_end_matches(|c: char| c.is_ascii_digit())));
            ty == Some(kind)
        })
        .collect()
}

fn sysinfo(id: u32, kind: u32, flags: u32, number: u32) -> MciResult<Reply> {
    if matches!(flags, QUANTITY | NAME) {
        let names = super::drivers::configured_names("MCI");
        let names = installed_names(names, (id != ALL).then_some(kind), &DEVICES.lock().unwrap());
        return match flags {
            QUANTITY => Ok(Reply::Number(names.len() as u32)),
            _ if number != 0 => names.into_iter().nth(number as usize - 1).map(Reply::Text).ok_or(OUT_OF_RANGE),
            _ => Err(OUT_OF_RANGE),
        };
    }
    let registry = DEVICES.lock().unwrap();
    let open = flags & OPEN_ONLY != 0;
    let mut devices = registry.open.iter().rev().filter(|d| id == ALL || d.device_type() == kind);
    match flags & !OPEN_ONLY {
        QUANTITY if open => Ok(Reply::Number(devices.count() as u32)),
        NAME if open && number != 0 => {
            let d = devices.nth(number as usize - 1).ok_or(OUT_OF_RANGE)?;
            Ok(Reply::Text(d.alias.clone()))
        }
        NAME => Err(OUT_OF_RANGE),
        INSTALLNAME if id == ALL => Err(CANNOT_USE_ALL),
        INSTALLNAME => registry
            .open
            .iter()
            .find(|d| d.id == id)
            .map(|d| Reply::Text(d.install_name().to_owned()))
            .ok_or(INVALID_NAME),
        _ => Err(BAD_KEYWORD),
    }
}

enum SeekTo {
    Start,
    End,
    Time(u32),
}

// MCI_WAVE_SET_PARMS has four WORD fields followed by reserved WORDs
// (Mciapi.h), even though the older Wine header models those pairs as UINT.
// Keep the name, flag, offset and active byte count together for both ABIs.
const FORMAT_FIELDS: [(&str, u32, usize, usize); 6] = [
    ("format tag", 0x0001_0000, 24, 2),
    ("channels", 0x0002_0000, 28, 2),
    ("samplespersec", 0x0004_0000, 32, 4),
    ("bytespersec", 0x0008_0000, 36, 4),
    ("alignment", 0x0010_0000, 40, 2),
    ("bitspersample", 0x0020_0000, 44, 2),
];
const FORMAT_MASK: u32 = 0x003f_0000;

#[derive(Default)]
struct Settings {
    time_format: Option<u32>,
    output: Option<u32>,
    any_output: bool,
    audio: Option<(u32, bool)>,
    format: [Option<u32>; FORMAT_FIELDS.len()],
}

impl Settings {
    // Validate the entire request before changing state or interrupting
    // playback. Enumeration can call into the audio backend, outside DEVICES.
    fn validate(&self) -> MciResult<()> {
        if self.output.is_some() && self.any_output {
            return Err(INCOMPATIBLE);
        }
        if self.time_format.is_some_and(|fmt| !matches!(fmt, MILLISECONDS | BYTES | SAMPLES)) {
            return Err(BAD_TIME_FORMAT);
        }
        if self.audio.is_some_and(|(channel, _)| channel > 2)
            || self.output.is_some_and(|id| id >= unsafe { super::waveOutGetNumDevs() })
        {
            return Err(OUT_OF_RANGE);
        }
        Ok(())
    }

    fn format_for(&self, wave: &Wave) -> MciResult<Option<WAVEFORMATEX>> {
        if self.format.iter().all(Option::is_none) {
            return Ok(None);
        }
        // File-backed data must retain its original RIFF format. An empty
        // device can store PCM preferences independently of recording support.
        if wave.stream.is_some() {
            return Err(NONAPPLICABLE);
        }
        let [tag, channels, rate, bytes, align, bits] = self.format;
        if tag.is_some_and(|t| t != WAVE_FORMAT_PCM as u32) {
            return Err(OUT_OF_RANGE);
        }
        let narrow = |value| u16::try_from(value).map_err(|_| OUT_OF_RANGE);
        let channels = narrow(channels.unwrap_or(wave.format.nChannels as u32))?;
        let bits = narrow(bits.unwrap_or(wave.format.wBitsPerSample as u32))?;
        let rate = rate.unwrap_or(wave.format.nSamplesPerSec);
        let block = u32::from(channels) * u32::from(bits) / 8;
        let average = rate.checked_mul(block).ok_or(OUT_OF_RANGE)?;
        // Recompute dependent fields when omitted, and reject inconsistent
        // explicit formats before committing any part of a compound SET.
        if align.is_some_and(|n| n != block) || bytes.is_some_and(|n| n != average) {
            return Err(OUT_OF_RANGE);
        }
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: average,
            nBlockAlign: narrow(block)?,
            wBitsPerSample: bits,
            cbSize: 0,
        };
        // The fixed PCM tag consumes only the WAVEFORMATEX prefix.
        unsafe { WaveFormat::from_ptr(&format) }.map_err(|_| OUT_OF_RANGE)?;
        Ok(Some(format))
    }

    fn selected_output(&self, current: u32) -> u32 {
        self.output.unwrap_or(if self.any_output { super::WAVE_MAPPER } else { current })
    }

    fn channel_volume(&self, current: u32) -> u32 {
        let Some((channel, enabled)) = self.audio else { return current };
        let mask = match channel {
            1 => 0x0000_ffff, // MCI_SET_AUDIO_LEFT
            2 => 0xffff_0000, // MCI_SET_AUDIO_RIGHT
            _ => u32::MAX,    // MCI_SET_AUDIO_ALL
        };
        if enabled {
            current | mask
        } else {
            current & !mask
        }
    }

    fn apply(self, wave: &mut Wave, format: Option<WAVEFORMATEX>) {
        if let Some(format) = format {
            wave.format = format;
        }
        wave.output = self.selected_output(wave.output);
        wave.volume = self.channel_volume(wave.volume);
        if let Some(fmt) = self.time_format {
            wave.time_format = fmt;
        }
    }
}

enum Operation {
    Status { item: u32, start: bool, track: Option<u32> },
    Capability(u32),
    Set(Settings),
    Cue(u32),
    Seek(SeekTo),
    Play { from: Option<u32>, to: Option<u32> },
    Pause(bool),
    Stop,
    Info(u32),
    Driver(DriverCommand),
    Unsupported,
}

enum Reply {
    Empty,
    Deferred,
    Opened(u32),
    Closed(Vec<u32>),
    Number(u32),
    Named(u32, &'static str),
    Text(String),
}

impl Reply {
    fn boolean(value: bool) -> Self {
        Self::Named(value as u32, if value { "true" } else { "false" })
    }

    fn notify(&self, id: u32, callback: HWND, system: bool) {
        let send = |target| unsafe {
            mciDriverNotify(callback, target, 1);
        };
        match self {
            Self::Opened(opened) => {
                if !installable::contains(*opened) {
                    send(*opened);
                }
            }
            Self::Closed(ids) => ids.iter().copied().for_each(send),
            Self::Deferred => {}
            _ if system => send(id),
            _ if installable::contains(id) => {} // The driver owns MCI_NOTIFY.
            _ => {
                let active = DEVICES.lock().unwrap().find(id).and_then(|d| d.active());
                if let Some(active) = active {
                    active.supersede();
                }
                send(id);
            }
        }
    }
}

impl Device {
    fn run(&mut self, operation: Operation) -> MciResult<Reply> {
        match operation {
            Operation::Status { item, start, track } => self.wave_mut()?.status(item, start, track),
            Operation::Capability(item) => capability(item),
            // An auto-opened immediate command has no published device.
            Operation::Set(settings) => {
                settings.validate()?;
                let wave = self.wave_mut()?;
                let format = settings.format_for(wave)?;
                settings.apply(wave, format);
                Ok(Reply::Empty)
            }
            Operation::Info(WAVE_OUTPUT) => output_name(self.wave_mut()?.output),
            Operation::Seek(target) => {
                let wave = self.wave_mut()?;
                wave.position = wave.bytes(target)?;
                Ok(Reply::Empty)
            }
            Operation::Info(FILE) if self.file.is_empty() => Err(NONAPPLICABLE),
            Operation::Info(FILE) => Ok(Reply::Text(self.file.clone())),
            Operation::Info(PRODUCT) => Ok(Reply::Text("Port Factory waveaudio".into())),
            Operation::Info(_) => Err(BAD_KEYWORD),
            Operation::Stop => Ok(Reply::Empty),
            Operation::Pause(_) => Err(NONAPPLICABLE),
            Operation::Play { .. } | Operation::Cue(_) | Operation::Driver(_) | Operation::Unsupported => {
                Err(UNSUPPORTED)
            }
        }
    }
}

fn run(id: u32, op: Operation, wait: bool, callback: Option<HWND>) -> MciResult<Reply> {
    if id == ALL {
        return Err(CANNOT_USE_ALL);
    }
    let owner = crate::teb::thread_id();
    let mut registry = DEVICES.lock().unwrap();
    let device = registry.find(id).ok_or(INVALID_ID)?;
    if device.creator != owner {
        return Err(INVALID_NAME);
    }
    if let Backend::Installed(driver) = &device.backend {
        if driver.kind != WAVE_AUDIO && matches!(&op, Operation::Set(s) if s.format.iter().any(Option::is_some)) {
            return Err(UNSUPPORTED);
        }
        drop(registry);
        return installable::text_command(id, op, wait, callback);
    }
    let auto_close = device.auto_close;
    if auto_close && callback.is_some() {
        return Err(NOTIFY_AUTO_OPEN);
    }
    match op {
        Operation::Info(WAVE_OUTPUT) => {
            let output = device.wave_mut()?.output;
            drop(registry);
            output_name(output)
        }
        Operation::Set(settings) => {
            let wave = device.wave_mut()?;
            let format = settings.format_for(wave)?;
            let (active, output, volume) = (wave.playback.clone(), wave.output, wave.volume);
            drop(registry);
            settings.validate()?;
            if let Some(active) = active {
                if output != settings.selected_output(output) {
                    active.stop()?;
                } else if volume != settings.channel_volume(volume) {
                    active.set_volume(settings.channel_volume(volume))?;
                }
            }
            let mut devices = DEVICES.lock().unwrap();
            if let Some(device) = devices.find(id).filter(|d| d.creator == owner) {
                settings.apply(device.wave_mut()?, format);
            } else if !auto_close {
                return Err(INVALID_ID);
            }
            Ok(Reply::Empty)
        }
        Operation::Cue(WAVE_INPUT) => Err(UNSUPPORTED),
        Operation::Cue(_) => {
            if device.active().is_some() || auto_close {
                return Err(NONAPPLICABLE);
            }
            drop(registry);
            playback::start(id, None, None, true, wait, callback)
        }
        Operation::Play { from, to } => {
            drop(registry);
            let result = playback::start(id, from, to, false, wait, callback);
            if auto_close && !matches!(result, Ok(Reply::Deferred)) {
                let removed = DEVICES.lock().unwrap().remove_idle_auto(id);
                drop(removed);
            }
            result
        }
        Operation::Pause(pause) => {
            let active = device.active().ok_or(NONAPPLICABLE)?;
            drop(registry);
            active.pause(pause)
        }
        Operation::Stop | Operation::Seek(_) => {
            let seeking = matches!(op, Operation::Seek(_));
            let active = device.active();
            let reply = device.run(op)?;
            if seeking {
                // An explicit seek supersedes any final position reported by
                // the worker. A stop preserves its last rendered position.
                device.wave_mut()?.playback = None;
            }
            drop(registry);
            if let Some(active) = active {
                active.stop()?;
            }
            if auto_close {
                let removed = DEVICES.lock().unwrap().remove_idle_auto(id);
                drop(removed);
            }
            Ok(reply)
        }
        Operation::Capability(item) => {
            drop(registry);
            capability(item)
        }
        _ => device.run(op),
    }
}

pub unsafe extern "win64" fn mciGetDeviceIDA(name: *const u8) -> u32 {
    let Ok(name) = Encoding::Ansi.read(name as usize) else { return 0 };
    DEVICES.lock().unwrap().by_name(&name)
}

pub unsafe extern "win64" fn mciGetDeviceIDW(name: *const u16) -> u32 {
    let Ok(name) = Encoding::Wide.read(name as usize) else { return 0 };
    DEVICES.lock().unwrap().by_name(&name)
}

pub unsafe extern "win64" fn mciGetDeviceIDFromElementIDA(element: u32, kind: *const u8) -> u32 {
    Encoding::Ansi.read(kind as usize).map_or(0, |name| installable::by_element(element, &name))
}

pub unsafe extern "win64" fn mciGetDeviceIDFromElementIDW(element: u32, kind: *const u16) -> u32 {
    Encoding::Wide.read(kind as usize).map_or(0, |name| installable::by_element(element, &name))
}

pub unsafe extern "win64" fn mciGetCreatorTask(id: u32) -> HANDLE {
    DEVICES.lock().unwrap().find(id).map_or(null_mut(), |d| d.creator as usize as HANDLE)
}

pub unsafe extern "win64" fn mciSetDriverData(id: u32, data: usize) -> BOOL {
    let mut registry = DEVICES.lock().unwrap();
    let Some(slot) = registry.driver_data(id) else {
        return FALSE;
    };
    *slot = data;
    TRUE
}

pub unsafe extern "win64" fn mciGetDriverData(id: u32) -> usize {
    DEVICES.lock().unwrap().driver_data(id).copied().unwrap_or(0)
}

fn pump_sent_messages() {
    unsafe {
        let mut msg = MSG::default();
        message::PeekMessageW(&mut msg, null_mut(), 0, 0, message::PM_REMOVE | (message::QS_SENDMESSAGE << 16));
    }
}

pub unsafe extern "win64" fn mciSetYieldProc(id: u32, proc: usize, data: u32) -> BOOL {
    let mut registry = DEVICES.lock().unwrap();
    let Some(device) = registry.find(id) else {
        return FALSE;
    };
    device.yield_state.set_proc(proc, data);
    TRUE
}

pub unsafe extern "win64" fn mciGetYieldProc(id: u32, data: *mut u32) -> usize {
    system::get_yield(id, data)
}

pub unsafe extern "win64" fn mciDriverYield(id: u32) -> u32 {
    system::driver_yield(id)
}

unsafe fn send_command(id: u32, msg: u32, flags: usize, param: usize, enc: Encoding) -> MciResult<()> {
    let id = if id as u16 == u16::MAX { ALL } else { id };
    let notify = flags & NOTIFY as usize != 0;
    let wait = flags & WAIT as usize != 0;
    let common = flags as u32 & (NOTIFY | WAIT);
    let installed = if matches!(msg, OPEN | CLOSE | SYSINFO | BREAK | SOUND) {
        false
    } else {
        if id == ALL {
            return Err(CANNOT_USE_ALL);
        }
        let mut devices = DEVICES.lock().unwrap();
        matches!(devices.find(id).ok_or(INVALID_ID)?.backend, Backend::Installed(_))
    };
    if installed && installable::private_message(msg) {
        // The two DWORD_PTRs of a private command have driver-defined meaning.
        return installable::private(id, msg, flags, param);
    }
    // An installable driver's SET may use unrelated device-specific fields.
    // Validate the common prefix and forward its original parameter pointer.
    let snapshot_flags = if installed && msg == SET { common } else { flags as u32 };
    let mut raw = params::snapshot(id, msg, snapshot_flags, param)?;
    let p = Params(raw.as_mut_ptr());
    if installed {
        return installable::command(id, msg, flags, param, enc, &p);
    }
    let flags = u32::try_from(flags).map_err(|_| BAD_KEYWORD)? & !(NOTIFY | WAIT);
    let callback: Option<HWND> = (notify && param > u16::MAX as usize).then(|| p.read(0));
    let reply = match msg {
        OPEN => open_device(p.open(flags, enc)?, false, false, common, callback)?,
        BREAK => system::break_command(id, flags, &p)?,
        SOUND => system::sound_command(flags, &p, enc, wait, super::PlaySoundW)?,
        CLOSE if flags == 0 => close_device(id, common, callback)?,
        CLOSE => return Err(BAD_KEYWORD),
        SYSINFO => {
            let kind = if id == ALL || flags & INSTALLNAME != 0 { 0 } else { p.read(24) };
            let number = if flags & NAME != 0 { p.read(20) } else { 0 };
            sysinfo(id, kind, flags, number)?
        }
        _ => run(id, p.operation(msg, flags)?, wait, callback)?,
    };
    match &reply {
        Reply::Opened(device) => deliver_open(*device, params::write_result(param, msg, *device as usize))?,
        Reply::Number(n) if msg == SYSINFO => {
            // QUANTITY is a binary DWORD even for the wide API.
            let dst = p.read::<*mut u32>(8);
            if dst.is_null() || p.read::<u32>(16) < 4 {
                return Err(OVERFLOW);
            }
            params::write_guest(dst as usize, &n.to_le_bytes())?;
        }
        Reply::Number(n) | Reply::Named(n, _) => params::write_result(param, msg, *n as usize)?,
        Reply::Text(value) => {
            let dst = p.read::<*mut u8>(8);
            let cap = p.read::<u32>(16);
            if dst.is_null() && msg == INFO {
                return Err(NULL_BLOCK);
            }
            if cap == 0 || dst.is_null() {
                return Err(OVERFLOW);
            }
            enc.output(dst, cap, value, msg == SYSINFO)?;
        }
        Reply::Closed(_) | Reply::Empty | Reply::Deferred => {}
    }
    if let Some(hwnd) = callback {
        reply.notify(id, hwnd, matches!(msg, SYSINFO | BREAK | SOUND));
    }
    Ok(())
}

unsafe fn command_result(api: &str, id: u32, msg: u32, flags: usize, param: usize, enc: Encoding) -> u32 {
    let code = send_command(id, msg, flags, param, enc).err().unwrap_or(0);
    if code == UNSUPPORTED {
        if installable::private_message(msg) {
            // Both parameters of driver-private commands may be pointers.
            log::warn!("winmm.dll!{api} unsupported private MCI command {msg:#x}");
        } else {
            log::warn!("winmm.dll!{api} unsupported MCI command {msg:#x} on device {id} with flags {flags:#x}");
        }
    }
    code
}

pub unsafe extern "win64" fn mciSendCommandA(id: u32, msg: u32, flags: usize, param: usize) -> u32 {
    command_result("mciSendCommandA", id, msg, flags, param, Encoding::Ansi)
}

pub unsafe extern "win64" fn mciSendCommandW(id: u32, msg: u32, flags: usize, param: usize) -> u32 {
    command_result("mciSendCommandW", id, msg, flags, param, Encoding::Wide)
}

// Tokenize before case folding. Preserve the original spelling of filenames,
// including a quoted device!filename or alias containing spaces.
fn words(mut command: &str) -> MciResult<Vec<&str>> {
    let mut out = Vec::new();
    loop {
        command = command.trim_start();
        if command.is_empty() {
            return Ok(out);
        }
        if let Some(rest) = command.strip_prefix('"') {
            let (word, tail) = rest.split_once('"').ok_or(MISSING_QUOTE)?;
            if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                return Err(EXTRA_CHARS);
            }
            out.push(word);
            command = tail;
        } else {
            let end = command.find(char::is_whitespace).unwrap_or(command.len());
            out.push(&command[..end]);
            command = &command[end..];
        }
    }
}

// MCI command numbers may be signed DWORDs or up to four colon-separated
// bytes, low byte first. Empty fields mean zero, but at least one digit is
// required. Validate before narrowing or shifting.
fn dword(word: &str) -> MciResult<u32> {
    if !word.contains(':') {
        let digits = word.strip_prefix('-').unwrap_or(word);
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BAD_INTEGER);
        }
        let n = digits.parse::<u32>().map_err(|_| BAD_INTEGER)?;
        return Ok(if word.starts_with('-') { n.wrapping_neg() } else { n });
    }
    if !word.bytes().any(|b| b.is_ascii_digit()) {
        return Err(BAD_INTEGER);
    }
    let mut result = 0;
    for (i, part) in word.split(':').enumerate() {
        if i >= 4 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BAD_INTEGER);
        }
        if !part.is_empty() {
            let n = part.parse::<u8>().map_err(|_| BAD_INTEGER)?;
            result |= (n as u32) << (8 * i);
        }
    }
    Ok(result)
}

fn flag(flags: &mut u32, bit: u32) -> MciResult<()> {
    if *flags & bit != 0 {
        return Err(DUPLICATE_FLAGS);
    }
    *flags |= bit;
    Ok(())
}

fn text_open(name: &str, args: &[&str], flags: &mut u32) -> MciResult<Open> {
    if name.eq_ignore_ascii_case("all") {
        return Err(CANNOT_USE_ALL);
    }
    let new = name.eq_ignore_ascii_case("new");
    let mut open = if new { Open { file: Some(String::new()), ..Default::default() } } else { Open::named(name) };
    let mut it = args.iter().copied();
    while let Some(key) = it.next() {
        let slot = match key.to_ascii_lowercase().as_str() {
            "type" => &mut open.kind,
            "element" => &mut open.file,
            "alias" => &mut open.alias,
            "shareable" => {
                flag(flags, SHAREABLE)?;
                open.shareable = true;
                continue;
            }
            "wait" => {
                flag(flags, WAIT)?;
                continue;
            }
            "notify" => {
                flag(flags, NOTIFY)?;
                continue;
            }
            _ => return Err(BAD_KEYWORD),
        };
        if slot.is_some() {
            return Err(DUPLICATE_FLAGS);
        }
        *slot = Some(it.next().ok_or(MISSING_STRING)?.into());
    }
    if new && open.alias.is_none() {
        return Err(NEW_REQUIRES_ALIAS);
    }
    if new && open.kind.is_none() {
        return Err(MISSING_DEVICE);
    }
    Ok(open)
}

fn text_sysinfo(name: &str, id: u32, args: &[&str]) -> MciResult<(u32, Reply)> {
    let mut flags = 0;
    let mut number = 0;
    let mut it = args.iter().copied();
    while let Some(key) = it.next() {
        match key {
            "open" => flag(&mut flags, OPEN_ONLY)?,
            "quantity" => flag(&mut flags, QUANTITY)?,
            "installname" => flag(&mut flags, INSTALLNAME)?,
            "name" => {
                flag(&mut flags, NAME)?;
                number = dword(it.next().ok_or(BAD_INTEGER)?)?;
            }
            _ => return Err(BAD_KEYWORD),
        }
    }
    let (target, kind) = if id == ALL || flags & INSTALLNAME != 0 {
        (id, 0)
    } else {
        let kind = standard_type(name)
            .or_else(|| {
                DEVICES
                    .lock()
                    .unwrap()
                    .open
                    .iter()
                    .find(|d| d.install_name().eq_ignore_ascii_case(name))
                    .map(Device::device_type)
            })
            .ok_or(TYPE_REQUIRED)?;
        (0, kind)
    };
    Ok((target, sysinfo(target, kind, flags, number)?))
}

fn text_status(mut args: &[&str]) -> MciResult<Operation> {
    let mut result = None;
    let mut track = None;
    let mut start = false;
    while !args.is_empty() {
        let (item, n) = match args {
            ["start", rest @ ..] => {
                if start {
                    return Err(DUPLICATE_FLAGS);
                }
                start = true;
                args = rest;
                continue;
            }
            ["track", rest @ ..] => {
                if track.is_some() {
                    return Err(DUPLICATE_FLAGS);
                }
                track = Some(dword(rest.first().ok_or(BAD_INTEGER)?)?);
                args = &rest[1..];
                continue;
            }
            ["length", ..] => (1, 1),
            ["position", ..] => (2, 1),
            ["number", "of", "tracks", ..] => (3, 3),
            ["mode", ..] => (4, 1),
            ["media", "present", ..] => (5, 2),
            ["time", "format", ..] => (6, 2),
            ["ready", ..] => (7, 1),
            ["current", "track", ..] => (8, 2),
            ["format", "tag", ..] => (0x4001, 2),
            ["channels", ..] => (0x4002, 1),
            ["samplespersec", ..] => (0x4003, 1),
            ["bytespersec", ..] => (0x4004, 1),
            ["alignment", ..] => (0x4005, 1),
            ["bitspersample", ..] => (0x4006, 1),
            ["output", ..] => (WAVE_OUTPUT, 1),
            ["level" | "input", ..] => return Err(UNSUPPORTED),
            _ => (dword(args[0]).map_err(|_| BAD_CONSTANT)?, 1),
        };
        if result.replace(item).is_some() {
            return Err(INCOMPATIBLE);
        }
        args = &args[n..];
    }
    Ok(Operation::Status { item: result.ok_or(MISSING_PARAMETER)?, track, start })
}

fn text_set(mut args: &[&str]) -> MciResult<Operation> {
    let mut settings = Settings::default();
    if args.is_empty() {
        return Err(MISSING_PARAMETER);
    }
    while !args.is_empty() {
        if let Some((index, rest)) =
            FORMAT_FIELDS.iter().enumerate().find_map(|(i, &(name, ..))| prefix(args, name).map(|rest| (i, rest)))
        {
            let value = match (index, *rest.first().ok_or(BAD_INTEGER)?) {
                (0, "pcm") => WAVE_FORMAT_PCM as u32,
                (0, tag) => dword(tag).map_err(|_| BAD_CONSTANT)?,
                (_, n) => dword(n)?,
            };
            if settings.format[index].replace(value).is_some() {
                return Err(DUPLICATE_FLAGS);
            }
            args = &rest[1..];
            continue;
        }
        match args {
            ["time", "format", fmt, tail @ ..] => {
                if settings.time_format.is_some() {
                    return Err(INCOMPATIBLE);
                }
                settings.time_format = Some(match *fmt {
                    "milliseconds" | "ms" => MILLISECONDS,
                    "bytes" => BYTES,
                    "samples" => SAMPLES,
                    n => dword(n).map_err(|_| BAD_CONSTANT)?,
                });
                args = tail;
            }
            ["output", rest @ ..] => {
                if settings.any_output {
                    return Err(INCOMPATIBLE);
                }
                if settings.output.replace(dword(rest.first().ok_or(BAD_INTEGER)?)?).is_some() {
                    return Err(DUPLICATE_FLAGS);
                }
                args = &rest[1..];
            }
            ["any", "output", tail @ ..] => {
                if settings.output.is_some() {
                    return Err(INCOMPATIBLE);
                }
                if settings.any_output {
                    return Err(DUPLICATE_FLAGS);
                }
                settings.any_output = true;
                args = tail;
            }
            ["audio", channel, state, tail @ ..] => {
                let channel = match *channel {
                    "all" => 0,
                    "left" => 1,
                    "right" => 2,
                    n => dword(n).map_err(|_| BAD_CONSTANT)?,
                };
                let enabled = match *state {
                    "on" => true,
                    "off" => false,
                    _ => return Err(BAD_KEYWORD),
                };
                if settings.audio.replace((channel, enabled)).is_some() {
                    return Err(INCOMPATIBLE);
                }
                args = tail;
            }
            ["audio", ..] => return Err(BAD_INTEGER),
            ["video" | "input", ..] | ["any", "input", ..] => return Err(UNSUPPORTED),
            _ => return Err(BAD_KEYWORD),
        }
    }
    Ok(Operation::Set(settings))
}

fn text_play(mut args: &[&str]) -> MciResult<Operation> {
    let mut from = None;
    let mut to = None;
    while let [key, tail @ ..] = args {
        let field = match *key {
            "from" => &mut from,
            "to" => &mut to,
            _ => return Err(BAD_KEYWORD),
        };
        let value = dword(tail.first().ok_or(BAD_INTEGER)?)?;
        if field.replace(value).is_some() {
            return Err(DUPLICATE_FLAGS);
        }
        args = &tail[1..];
    }
    Ok(Operation::Play { from, to })
}

fn text_operation(verb: &str, args: &[&str]) -> MciResult<Operation> {
    Ok(match verb {
        "status" => return text_status(args),
        "capability" => Operation::Capability(match args {
            ["can", "record"] => 1,
            ["has", "audio"] => 2,
            ["has", "video"] => 3,
            ["device", "type"] => 4,
            ["uses", "files"] => 5,
            ["compound", "device"] => 6,
            ["can", "eject"] => 7,
            ["can", "play"] => 8,
            ["can", "save"] => 9,
            ["inputs"] => 0x4001,
            ["outputs"] => 0x4002,
            [n] => dword(n).map_err(|_| BAD_CONSTANT)?,
            _ => return Err(BAD_COMMAND),
        }),
        "info" => Operation::Info(match args {
            ["product"] => PRODUCT,
            ["file"] => FILE,
            ["output"] => WAVE_OUTPUT,
            ["input"] => return Err(UNSUPPORTED),
            _ => return Err(BAD_KEYWORD),
        }),
        "seek" => Operation::Seek(match args {
            ["to", "start"] => SeekTo::Start,
            ["to", "end"] => SeekTo::End,
            ["to", n] => SeekTo::Time(dword(n)?),
            ["to"] => return Err(BAD_INTEGER),
            [] => return Err(MISSING_PARAMETER),
            _ => return Err(INCOMPATIBLE),
        }),
        "set" => return text_set(args),
        "cue" => Operation::Cue(match args {
            [] => 0,
            ["output"] => WAVE_OUTPUT,
            ["input"] => WAVE_INPUT,
            ["input", "output"] | ["output", "input"] => return Err(INCOMPATIBLE),
            _ => return Err(BAD_KEYWORD),
        }),
        "play" => return text_play(args),
        "stop" | "pause" | "resume" if !args.is_empty() => return Err(BAD_KEYWORD),
        "stop" => Operation::Stop,
        "pause" | "resume" => Operation::Pause(verb == "pause"),
        "record" | "save" | "delete" | "load" => Operation::Unsupported,
        _ => return Err(BAD_COMMAND),
    })
}

// WinMM keeps 20 command table slots. Slot zero is the core grammar.
// Resource records are UTF-16Z followed immediately by a DWORD and a WORD.
// Retain parsed values, never pointers into a caller-owned PE mapping.
const NO_TABLE: u32 = 0xffff;
static TABLES: Mutex<[Option<Arc<ResourceTable>>; 19]> = Mutex::new([const { None }; 19]);

fn specific_table(index: u32) -> Weak<ResourceTable> {
    let tables = TABLES.lock().unwrap();
    index.checked_sub(1).and_then(|i| tables.get(i as usize)?.as_ref()).map_or_else(Weak::new, Arc::downgrade)
}

struct ResourceTable {
    kind: u32,
    verbs: BTreeMap<String, ResourceVerb>,
}

struct ResourceVerb {
    msg: u32,
    result: Option<u32>,
    options: Vec<ResourceOption>,
}

enum ResourceOption {
    Flag(String, u32),
    Integer(String, u32),
    Constant(String, u32, Vec<(String, u32)>),
    Other,
}

impl ResourceTable {
    fn parse(kind: u32, mut data: &[u8]) -> Option<Self> {
        let mut verbs = BTreeMap::new();
        let mut current: Option<(String, ResourceVerb)> = None;
        let mut in_constant = false;
        while data.len() >= 8 {
            let n = data.chunks_exact(2).position(|pair| pair == [0, 0])? * 2;
            let units = data[..n].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>();
            let name = String::from_utf16(&units).ok()?.trim().to_ascii_lowercase();
            let flags = u32::from_le_bytes(data.get(n + 2..n + 6)?.try_into().ok()?);
            let entry = u16::from_le_bytes(data.get(n + 6..n + 8)?.try_into().ok()?);
            data = &data[n + 8..];
            let terminator = name.is_empty() && flags == 0;
            match entry {
                0 if current.is_none() && !name.is_empty() && flags != 0 => {
                    current = Some((name, ResourceVerb { msg: flags, result: None, options: Vec::new() }));
                }
                3 if terminator && !in_constant => {
                    let (key, verb) = current.take()?;
                    if verbs.insert(key, verb).is_some() {
                        return None;
                    }
                }
                6 if terminator && current.is_none() && !verbs.is_empty() => {
                    return Some(Self { kind, verbs });
                }
                _ => {
                    let (_, verb) = current.as_mut()?;
                    match entry {
                        4 if name.is_empty() && verb.options.is_empty() && verb.result.is_none() => {
                            verb.result = Some(flags);
                        }
                        8 if !in_constant => {
                            in_constant = true;
                            verb.options.push(ResourceOption::Constant(name, flags, Vec::new()));
                        }
                        9 if terminator && in_constant => in_constant = false,
                        2 | 10..=13 if in_constant && !name.is_empty() => {
                            let ResourceOption::Constant(_, _, choices) = verb.options.last_mut()? else {
                                return None;
                            };
                            choices.push((name, flags));
                        }
                        5 if !in_constant && !name.is_empty() => verb.options.push(ResourceOption::Flag(name, flags)),
                        2 if !name.is_empty() => verb.options.push(ResourceOption::Integer(name, flags)),
                        // Know their wire format, but never reinterpret pointer/string
                        // or rectangle arguments as untrusted pointer-sized integers.
                        1 if !in_constant => verb.options.push(ResourceOption::Other),
                        7 | 10..=13 if !in_constant && !name.is_empty() => verb.options.push(ResourceOption::Other),
                        _ => return None,
                    }
                }
            }
        }
        None
    }
}

fn prefix<'a, 's>(mut args: &'a [&'s str], key: &str) -> Option<&'a [&'s str]> {
    for token in key.split_whitespace() {
        if *args.first()? != token {
            return None;
        }
        args = &args[1..];
    }
    Some(args)
}

// The WinMM string parser uses a 16-DWORD command buffer. The first
// DWORD_PTR holds the callback. Return values precede option fields,
// whose offsets follow declaration order even if the caller omits them.
struct DriverCommand {
    msg: u32,
    flags: u32,
    result: Option<u32>,
    bytes: [u8; 64],
}

impl ResourceVerb {
    fn driver_command(&self) -> MciResult<(DriverCommand, Vec<usize>)> {
        let mut offset = match self.result {
            None => 8,
            Some(2) => 12,  // MCI_INTEGER
            Some(13) => 16, // MCI_INTEGER64
            _ => return Err(UNSUPPORTED),
        };
        let command = DriverCommand { msg: self.msg, flags: 0, result: self.result, bytes: [0; 64] };
        let mut offsets = Vec::new();
        for option in &self.options {
            offsets.push(offset);
            match option {
                ResourceOption::Flag(_, bit) if *bit != 0 => {}
                ResourceOption::Integer(_, bit) | ResourceOption::Constant(_, bit, _)
                    if *bit != 0 && bit & (WAIT | NOTIFY) == 0 =>
                {
                    offset += 4;
                    if offset > command.bytes.len() {
                        return Err(OVERFLOW);
                    }
                }
                // An unknown pointer, string or RECT changes the layout of
                // every following field. Do not dispatch a partial layout.
                _ => return Err(UNSUPPORTED),
            }
        }
        Ok((command, offsets))
    }

    fn operation(&self, mut args: &[&str], common: &mut u32) -> MciResult<Operation> {
        let mut custom = match (self.msg, self.result) {
            (STATUS, Some(2 | 13)) | (CAPS, Some(2)) | (SET | SEEK | CUE, None) | (INFO, Some(1)) => None,
            (msg, _) if installable::private_message(msg) => Some(self.driver_command()?),
            _ => return Err(UNSUPPORTED),
        };
        let mut bits = 0u32;
        let mut item = None;
        let mut track = None;
        while !args.is_empty() {
            let mut matched = None;
            for (index, arg) in self.options.iter().enumerate() {
                let (rest, bit, value) = match arg {
                    ResourceOption::Flag(key, bit) => {
                        let Some(rest) = prefix(args, key) else {
                            continue;
                        };
                        (rest, *bit, None)
                    }
                    ResourceOption::Integer(key, bit) => {
                        let Some(rest) = prefix(args, key) else {
                            continue;
                        };
                        let number = dword(rest.first().ok_or(BAD_INTEGER)?)?;
                        (&rest[1..], *bit, Some(number))
                    }
                    ResourceOption::Constant(key, bit, values) => {
                        let Some(rest) = prefix(args, key) else {
                            continue;
                        };
                        let choice =
                            values.iter().find_map(|(label, value)| prefix(rest, label).map(|tail| (tail, *value)));
                        if let Some((tail, value)) = choice {
                            (tail, *bit, Some(value))
                        } else if let Some(value) = rest.first().and_then(|s| dword(s).ok()) {
                            (&rest[1..], *bit, Some(value))
                        } else {
                            continue;
                        }
                    }
                    ResourceOption::Other => continue,
                };
                matched = Some((index, rest, bit, value));
                break;
            }
            let (index, rest, bit, value) = matched.ok_or(BAD_KEYWORD)?;
            args = rest;
            if matches!(bit, NOTIFY | WAIT) && value.is_none() {
                flag(common, bit)?;
                continue;
            }
            flag(&mut bits, bit)?;
            if let Some((command, offsets)) = &mut custom {
                if let Some(value) = value {
                    let offset = offsets[index];
                    command.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
            } else if bit == TRACK {
                track = value;
            } else if let Some(value) = value {
                if item.replace(value).is_some() {
                    return Err(INCOMPATIBLE);
                }
            }
        }
        if let Some((mut command, _)) = custom {
            if bits & (WAIT | NOTIFY) != 0 {
                return Err(BAD_KEYWORD);
            }
            command.flags = bits;
            return Ok(Operation::Driver(command));
        }
        let value = || item.ok_or(MISSING_PARAMETER);
        Ok(match self.msg {
            STATUS if bits & ITEM != 0 && bits & !(ITEM | START | TRACK) == 0 => {
                Operation::Status { item: value()?, start: bits & START != 0, track }
            }
            CAPS if bits == ITEM => Operation::Capability(value()?),
            SET if bits == TIME_FORMAT => {
                Operation::Set(Settings { time_format: Some(value()?), ..Settings::default() })
            }
            SET if bits == WAVE_OUTPUT => Operation::Set(Settings { output: Some(value()?), ..Settings::default() }),
            SET if bits == ANY_OUTPUT => Operation::Set(Settings { any_output: true, ..Settings::default() }),
            CUE if matches!(bits, 0 | WAVE_OUTPUT | WAVE_INPUT) => Operation::Cue(bits),
            SEEK if bits == TO => Operation::Seek(SeekTo::Time(value()?)),
            SEEK if bits == SEEK_START => Operation::Seek(SeekTo::Start),
            SEEK if bits == SEEK_END => Operation::Seek(SeekTo::End),
            INFO if matches!(bits, FILE | PRODUCT | WAVE_OUTPUT) => Operation::Info(bits),
            _ if bits == 0 => return Err(MISSING_PARAMETER),
            _ => return Err(UNSUPPORTED),
        })
    }
}

fn resource_operation(id: u32, verb: &str, args: &[&str], flags: &mut u32) -> Option<MciResult<Operation>> {
    if matches!(id, 0 | ALL) {
        return None;
    }
    let (kind, specific) = {
        let mut devices = DEVICES.lock().unwrap();
        let device = devices.find(id)?;
        match &device.backend {
            Backend::Wave(_) => (WAVE_AUDIO, None),
            Backend::Installed(driver) => (driver.kind, driver.table.upgrade()),
        }
    };
    // A released slot may be reused for a completely different driver.
    // Match the original table by identity and parse outside both locks.
    let table = {
        let tables = TABLES.lock().unwrap();
        specific
            .filter(|t| t.verbs.contains_key(verb) && tables.iter().flatten().any(|v| Arc::ptr_eq(v, t)))
            .or_else(|| tables.iter().flatten().find(|t| t.kind == kind).cloned())?
    };
    Some(table.verbs.get(verb)?.operation(args, flags))
}

pub unsafe extern "win64" fn mciLoadCommandResource(module: HMODULE, name: *const u16, kind: u32) -> u32 {
    // Copy RT_RCDATA while the image is pinned. An arbitrary resource may
    // be much larger than a command vocabulary, so limit the parser budget.
    let Some(bytes) = crate::kernel32::module::resource_bytes(module, 10, name as usize, true, 1024 * 1024) else {
        return NO_TABLE;
    };
    let Some(table) = ResourceTable::parse(kind, &bytes) else {
        return NO_TABLE;
    };
    register_table(table)
}

fn register_table(table: ResourceTable) -> u32 {
    let mut tables = TABLES.lock().unwrap();
    let Some(i) = tables.iter().position(Option::is_none) else {
        return NO_TABLE;
    };
    tables[i] = Some(Arc::new(table));
    i as u32 + 1
}

pub unsafe extern "win64" fn mciFreeCommandResource(index: u32) -> BOOL {
    let Some(i) = index.checked_sub(1) else {
        return FALSE;
    };
    TABLES.lock().unwrap().get_mut(i as usize).and_then(Option::take).is_some() as BOOL
}

unsafe fn send_string(api: &str, command: usize, dst: *mut u8, cap: u32, hwnd: HWND, enc: Encoding) -> MciResult<()> {
    let input = enc.read(command);
    if !dst.is_null() && cap > 0 {
        enc.output(dst, cap, "", false)?;
    }
    let input = input?;
    let words = words(&input)?;
    if let [verb, args @ ..] = words.as_slice() {
        if verb.eq_ignore_ascii_case("sound") {
            return system::sound_text(args, hwnd, super::PlaySoundW);
        }
    }
    let [verb, name, args @ ..] = words.as_slice() else {
        return Err(if words.is_empty() { MISSING_COMMAND } else { MISSING_DEVICE });
    };
    let verb = verb.to_ascii_lowercase();
    let result = dispatch_text(&verb, name, args, dst, cap, hwnd, enc);
    if result == Err(UNSUPPORTED) {
        // Report the requested operation, never guest paths, aliases or data.
        let mode = match verb.as_str() {
            "open" if args.iter().any(|arg| arg.eq_ignore_ascii_case("shareable")) => "open shareable",
            "open" => "open format",
            "set" => "set device parameters",
            "status" | "capability" | "info" => verb.as_str(),
            "play" => "playback source",
            "record" | "save" | "cue" | "delete" | "load" => verb.as_str(),
            _ => "driver command",
        };
        log::warn!("winmm.dll!{api} unsupported MCI {mode}");
    }
    result
}

unsafe fn dispatch_text(
    verb: &str,
    name: &str,
    args: &[&str],
    dst: *mut u8,
    cap: u32,
    hwnd: HWND,
    enc: Encoding,
) -> MciResult<()> {
    let mut flags = 0;
    let mut id = DEVICES.lock().unwrap().by_name(name);
    let reply = if verb == "open" {
        let open = text_open(name, args, &mut flags)?;
        open_device(open, true, false, flags & (NOTIFY | WAIT), (flags & NOTIFY != 0).then_some(hwnd))?
    } else {
        let lower = args.iter().map(|word| word.to_ascii_lowercase()).collect::<Vec<_>>();
        let mut args = Vec::new();
        for word in &lower {
            match word.as_str() {
                "notify" => flag(&mut flags, NOTIFY)?,
                "wait" => flag(&mut flags, WAIT)?,
                s => args.push(s),
            }
        }
        match verb {
            "break" => system::break_text(id, &args)?,
            "close" if id == 0 => return Err(INVALID_NAME),
            "close" if !args.is_empty() => return Err(BAD_KEYWORD),
            "close" => close_device(id, flags, (flags & NOTIFY != 0).then_some(hwnd))?,
            "sysinfo" => {
                let (target, reply) = text_sysinfo(name, id, &args)?;
                id = target;
                reply
            }
            _ => {
                let op =
                    resource_operation(id, verb, &args, &mut flags).unwrap_or_else(|| text_operation(verb, &args))?;
                if id != 0 {
                    run(id, op, flags & WAIT != 0, (flags & NOTIFY != 0).then_some(hwnd))?
                } else {
                    // Immediate string operations may auto-open. A private
                    // device is sufficient and leaves no persistent alias.
                    if flags & NOTIFY != 0 {
                        return Err(NOTIFY_AUTO_OPEN);
                    }
                    if matches!(op, Operation::Play { .. }) {
                        let Reply::Opened(opened) = open_device(Open::named(name), true, true, 0, None)? else {
                            return Err(INVALID_ID);
                        };
                        run(opened, op, flags & WAIT != 0, None)?
                    } else {
                        Open::named(name).infer_type(true).prepare(true, false)?.run(op)?
                    }
                }
            }
        }
    };
    if verb == "sysinfo" && (dst.is_null() || cap == 0 || (matches!(reply, Reply::Number(_)) && cap < 4)) {
        return Err(OVERFLOW);
    }
    if matches!(reply, Reply::Text(_)) && verb == "info" {
        if dst.is_null() {
            return Err(NULL_BLOCK);
        }
        if cap == 0 {
            return Err(OVERFLOW);
        }
    }
    if !dst.is_null() && cap > 0 {
        match &reply {
            Reply::Opened(n) => deliver_open(*n, enc.output(dst, cap, &n.to_string(), false))?,
            Reply::Number(n) => enc.output(dst, cap, &n.to_string(), false)?,
            Reply::Named(_, text) => enc.output(dst, cap, text, false)?,
            Reply::Text(text) => enc.output(dst, cap, text, verb == "sysinfo")?,
            Reply::Empty | Reply::Closed(_) | Reply::Deferred => {}
        }
    }
    if flags & NOTIFY != 0 {
        reply.notify(id, hwnd, matches!(verb, "sysinfo" | "break"));
    }
    Ok(())
}

pub unsafe extern "win64" fn mciSendStringA(command: *const u8, dst: *mut u8, cap: u32, hwnd: HWND) -> u32 {
    send_string("mciSendStringA", command as usize, dst, cap, hwnd, Encoding::Ansi).err().unwrap_or(0)
}

pub unsafe extern "win64" fn mciSendStringW(command: *const u16, dst: *mut u16, cap: u32, hwnd: HWND) -> u32 {
    send_string("mciSendStringW", command as usize, dst.cast(), cap, hwnd, Encoding::Wide).err().unwrap_or(0)
}

pub unsafe extern "win64" fn mciExecute(command: *const u8) -> BOOL {
    let mut result = [0u8; 256];
    // Do not open a modal error dialog from the runtime. Preserve failure
    // reporting to the caller even when executing an unsupported verb.
    send_string("mciExecute", command as usize, result.as_mut_ptr(), result.len() as u32, null_mut(), Encoding::Ansi)
        .is_ok() as BOOL
}

// Temporary audio fixtures use private, exclusively created roots. Record
// only files created here, so unwinding cannot remove unrelated contents.
#[cfg(test)]
pub(super) struct TestDirectory {
    root: std::path::PathBuf,
    files: Vec<std::path::PathBuf>,
}

#[cfg(test)]
impl TestDirectory {
    pub(super) fn new() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("winmm-{}-{stamp}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self { root, files: Vec::new() }
    }

    pub(super) fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub(super) fn write(&mut self, name: &str, data: &[u8]) {
        use std::io::Write;
        assert_eq!(std::path::Path::new(name).file_name(), Some(std::ffi::OsStr::new(name)));
        let path = self.root.join(name);
        let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&path).unwrap();
        self.files.push(path);
        file.write_all(data).unwrap();
    }
}

#[cfg(test)]
impl Drop for TestDirectory {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
        let cleanup = std::fs::remove_dir(&self.root);
        if !std::thread::panicking() {
            cleanup.unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, write_wide_buf};

    // These tests share the process-wide MCI namespace and the WinMM queue.
    pub(super) static SERIAL: Mutex<()> = Mutex::new(());

    fn text(command: &str) -> (u32, String) {
        let command = format!("{command}\0");
        let mut result = [0xcdu8; 128];
        unsafe {
            let code = mciSendStringA(command.as_ptr(), result.as_mut_ptr(), result.len() as u32, null_mut());
            let n = result.iter().position(|&b| b == 0).unwrap();
            (code, String::from_utf8_lossy(&result[..n]).into())
        }
    }

    pub(super) fn ok(command: &str) -> String {
        let (code, result) = text(command);
        assert_eq!(code, 0, "{command}");
        result
    }

    #[test]
    fn registered_addresses_have_the_win64_signatures() {
        macro_rules! registered {
            ($symbol:ident, $ty:ty) => {{
                let typed: $ty = $symbol;
                assert_eq!(crate::lookup("winmm.dll", stringify!($symbol)), Some(typed as *const ()));
            }};
        }
        type Command = unsafe extern "win64" fn(u32, u32, usize, usize) -> u32;
        registered!(mciSendCommandA, Command);
        registered!(mciSendCommandW, Command);
        registered!(mciSendStringA, unsafe extern "win64" fn(*const u8, *mut u8, u32, HWND) -> u32);
        registered!(mciSendStringW, unsafe extern "win64" fn(*const u16, *mut u16, u32, HWND) -> u32);
        registered!(mciExecute, unsafe extern "win64" fn(*const u8) -> BOOL);
        registered!(mciGetDeviceIDA, unsafe extern "win64" fn(*const u8) -> u32);
        registered!(mciGetDeviceIDW, unsafe extern "win64" fn(*const u16) -> u32);
        registered!(mciGetDeviceIDFromElementIDA, unsafe extern "win64" fn(u32, *const u8) -> u32);
        registered!(mciGetDeviceIDFromElementIDW, unsafe extern "win64" fn(u32, *const u16) -> u32);
        registered!(mciGetCreatorTask, unsafe extern "win64" fn(u32) -> HANDLE);
        registered!(mciGetDriverData, unsafe extern "win64" fn(u32) -> usize);
        registered!(mciSetDriverData, unsafe extern "win64" fn(u32, usize) -> BOOL);
        registered!(mciGetYieldProc, unsafe extern "win64" fn(u32, *mut u32) -> usize);
        registered!(mciSetYieldProc, unsafe extern "win64" fn(u32, usize, u32) -> BOOL);
        registered!(mciLoadCommandResource, unsafe extern "win64" fn(HMODULE, *const u16, u32) -> u32);
        registered!(mciFreeCommandResource, unsafe extern "win64" fn(u32) -> BOOL);
        registered!(mciDriverYield, unsafe extern "win64" fn(u32) -> u32);
    }

    #[test]
    fn packed_open_status_caps_and_notifications_share_string_state() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut raw = [0xcdu8; 38];
        let mut alias = [0u8; 17];
        unsafe {
            let wide = alias.as_mut_ptr().add(1).cast::<u16>();
            write_wide_buf("Töne", wide, 8);
            let p = raw.as_mut_ptr().add(1);
            p.cast::<usize>().write_unaligned(0);
            p.add(12).cast::<usize>().write_unaligned(WAVE_AUDIO as usize);
            p.add(28).cast::<usize>().write_unaligned(wide as usize);
            let flags = (TYPE | TYPE_ID | ALIAS | NOTIFY) as usize;
            assert_eq!(mciSendCommandW(0, OPEN, flags, p as usize), 0);
            let id = p.add(8).cast::<u32>().read_unaligned();
            assert_ne!(id, 0);
            assert_eq!(mciGetDeviceIDW(wide), id);
            assert_eq!(mciGetDeviceIDA("tÖNE\0".as_ptr()), id);
            assert_eq!(mciGetCreatorTask(id) as usize, crate::teb::thread_id() as usize);
            assert_eq!(p.add(12).cast::<usize>().read_unaligned(), WAVE_AUDIO as usize);
            assert_eq!((raw[0], raw[37]), (0xcd, 0xcd));
            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, null_mut(), 0x3b9, 0x3b9, message::PM_REMOVE), TRUE);
            assert_eq!((msg.wparam, msg.lparam), (1, id as isize));

            p.add(8).cast::<usize>().write_unaligned(usize::MAX);
            p.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(mciSendCommandA(id, STATUS, ITEM as usize, p as usize), 0);
            assert_eq!(p.add(8).cast::<usize>().read_unaligned(), MODE_STOP as usize);
            p.add(12).cast::<u32>().write_unaligned(4);
            assert_eq!(mciSendCommandW(id, CAPS, ITEM as usize, p as usize), 0);
            assert_eq!(p.add(8).cast::<u32>().read_unaligned(), WAVE_AUDIO);
            assert_eq!(p.add(12).cast::<u32>().read_unaligned(), 4);
            assert_eq!(ok("status TÖNE 4"), "stopped");
            assert_eq!(ok("capability töne can play"), "true");
            assert_eq!(text("open bad.wav alias töne").0, DUPLICATE_ALIAS);
            assert_eq!(text("info töne file").0, NONAPPLICABLE);
            assert_eq!(ok("sysinfo all name 1 open"), "Töne");
            assert_eq!(
                std::thread::spawn(move || {
                    let owner = mciGetCreatorTask(id) as usize;
                    (owner, mciSendCommandW(id, CLOSE, 0, 0), text("status töne mode").0)
                })
                .join()
                .unwrap(),
                (crate::teb::thread_id() as usize, INVALID_NAME, INVALID_NAME)
            );
            assert_eq!(mciSendCommandW(id, STATUS, ITEM as usize, 0), NULL_BLOCK);
            assert_eq!(mciSendCommandW(id, STATUS, 0, p as usize), MISSING_PARAMETER);
            assert_eq!(mciSendCommandA(id, PLAY, WAIT as usize, 0), NULL_BLOCK);
            assert_eq!(mciSendCommandA(id, PLAY, WAIT as usize, p as usize), FILE_NOT_FOUND);
            assert_eq!(mciSendCommandA(id, STOP, 0, 0), 0);
            assert_eq!(mciSendCommandA(id, PAUSE, 0, 0), NONAPPLICABLE);
            assert_eq!(mciSendCommandA(id, RESUME, 0, 0), NONAPPLICABLE);
            assert_eq!(mciSendCommandW(id, SEEK, (SEEK_START | SEEK_END) as usize, p as usize), INCOMPATIBLE);
            assert_eq!(mciSendCommandA(id, CLOSE, 0, 0), 0);
            assert_eq!(mciSendCommandW(id, CLOSE, 0, 0), INVALID_ID);
            assert_eq!(mciGetDeviceIDW(wide), 0);
            assert!(mciGetCreatorTask(id).is_null());
        }
    }

    #[test]
    fn guest_snapshots_validate_unreadable_pointers_bounds_and_overlapping_strings() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let bad = usize::MAX;
            assert_eq!(mciGetDeviceIDW(bad as *const u16), 0);
            assert_eq!(mciGetDeviceIDFromElementIDA(1, bad as *const u8), 0);
            assert_eq!(mciSendCommandA(0, OPEN, TYPE as usize, bad), NULL_BLOCK);
            assert_eq!(mciSendStringW(bad as *const u16, null_mut(), 0, null_mut()), NULL_BLOCK);
            let command = b"open waveaudio alias ignored\0";
            assert_eq!(mciSendStringA(command.as_ptr(), bad as *mut u8, 1, null_mut()), NULL_BLOCK);
            assert_eq!(mciSendStringA(vec![b'x'; 32768].as_ptr(), null_mut(), 0, null_mut()), OVERFLOW);
            let mut raw = [0xcdu8; 38];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(12, WAVE_AUDIO as usize);
            p.write(28, bad);
            assert_eq!(mciSendCommandW(0, OPEN, (TYPE | TYPE_ID | ALIAS) as usize, p.0 as usize), NULL_BLOCK);
            assert_eq!(p.read::<u32>(8), 0xcdcd_cdcd);
            assert_eq!(ok("sysinfo all quantity open"), "0");
            // Model the destination becoming inaccessible during OPEN,
            // after the initial probe but before the returned ID is copied.
            let provisional = ok("open waveaudio alias rollback").parse::<u32>().unwrap();
            let write = Encoding::Ansi.output(bad as *mut u8, 16, &provisional.to_string(), false);
            assert_eq!(deliver_open(provisional, write), Err(NULL_BLOCK));
            assert_eq!(mciGetDeviceIDA(b"rollback\0".as_ptr()), 0);
            let id = ok("open waveaudio alias checked").parse::<u32>().unwrap();
            assert_eq!(id, provisional);
            assert_eq!(mciGetYieldProc(id, bad as *mut u32), 0);
            assert_eq!(mciSendCommandW(id, STATUS, ITEM as usize, bad), NULL_BLOCK);
            p.write(8, bad);
            p.write(16, 20u32);
            assert_eq!(mciSendCommandA(id, INFO, PRODUCT as usize, p.0 as usize), NULL_BLOCK);
            assert_eq!(mciSendCommandA(ALL, SYSINFO, QUANTITY as usize, p.0 as usize), NULL_BLOCK);
            assert_eq!((raw[0], raw[37]), (0xcd, 0xcd));

            let mut cmd = to_wide_z("status checked mode");
            assert_eq!(mciSendStringW(cmd.as_ptr(), cmd.as_mut_ptr(), cmd.len() as u32, null_mut()), 0);
            assert_eq!(from_wide(cmd.as_ptr()), "stopped");
            let mut out = [0xcdu8; 10];
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(Encoding::Wide.output(dst, 3, "A🎵", false), Ok(()));
            assert_eq!(&out[..6], &[0xcd, b'A', 0, 0, 0, 0xcd]);
            out.fill(0xcd);
            assert_eq!(Encoding::Ansi.output(dst, 5, "A🎵", false), Ok(()));
            assert_eq!(&out[..4], &[0xcd, b'A', 0, 0xcd]);
            assert_eq!(Encoding::Wide.output(dst, 3, "A🎵", true), Err(OVERFLOW));
            assert_eq!(&out[..4], &[0xcd, b'A', 0, 0xcd]);
            ok("close checked");
        }
    }

    #[test]
    fn driver_data_and_yield_reentrancy_are_scoped_to_an_open_device() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe extern "win64" fn custom(id: u32, data: u32) -> u32 {
            let old = mciGetDriverData(id) as u32;
            mciSetYieldProc(id, 0, 0);
            old ^ data
        }
        let id = ok("open new type waveaudio alias testyield").parse().unwrap();
        unsafe {
            let ptr = custom as *const () as usize;
            let mut buf = [0xcdu8; 6];
            let data = buf.as_mut_ptr().add(1).cast::<u32>();
            let default = mciGetYieldProc(id, data);
            assert_ne!(default, 0);
            assert_eq!(data.read_unaligned(), 3);
            assert_eq!(mciSetDriverData(id, 0x1_0000_0123), TRUE);
            assert_eq!(mciGetDriverData(id), 0x1_0000_0123);
            assert_eq!(mciSetYieldProc(id, ptr, 0x8000_0000), TRUE);
            assert_eq!(mciGetYieldProc(id, data), ptr);
            assert_eq!(data.read_unaligned(), 0x8000_0000);
            assert_eq!((buf[0], buf[5]), (0xcd, 0xcd));
            assert_eq!(mciDriverYield(id), 0x8000_0123);
            assert_eq!(mciGetYieldProc(id, data), 0);
            assert_eq!(data.read_unaligned(), 0x8000_0000);
            assert_eq!(mciExecute(b"close testyield\0".as_ptr()), TRUE);
            assert_eq!(mciExecute(b"close testyield\0".as_ptr()), FALSE);
            assert_eq!(mciGetDriverData(id), 0);
            assert_eq!(mciSetDriverData(id, 1), FALSE);
            assert_eq!(mciSetYieldProc(id, ptr, 0), FALSE);
            assert_eq!(mciGetYieldProc(id, null_mut()), 0);
            assert_eq!(mciDriverYield(id), 0);
        }
    }

    #[test]
    fn installed_names_merge_aliases_and_only_count_known_device_types() {
        let registry = Devices { open: Vec::new(), free: BTreeSet::new(), retiring: BTreeMap::new() };
        let names = || {
            ["WAVEAUDIO", "WaveAudio1", "Sequencer2", "Private", "PRIvate", "ALL", "", " "]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(installed_names(names(), None, &registry), ["waveaudio", "WaveAudio1", "Sequencer2", "Private"]);
        assert_eq!(installed_names(names(), Some(WAVE_AUDIO), &registry), ["waveaudio", "WaveAudio1"]);
        assert_eq!(installed_names(names(), Some(523), &registry), ["Sequencer2"]);
        assert!(installed_names(names(), Some(521), &registry).is_empty());
    }

    #[test]
    fn parser_validation_sysinfo_bounds_and_close_all() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for (command, error) in [
            ("", MISSING_COMMAND),
            ("open", MISSING_DEVICE),
            ("open \"missing", MISSING_QUOTE),
            ("open \"waveaudio\"junk", EXTRA_CHARS),
            ("open new type waveaudio", NEW_REQUIRES_ALIAS),
            ("open all", CANNOT_USE_ALL),
            ("open waveaudio shareable", UNSUPPORTED),
            ("open waveaudio alias", MISSING_STRING),
            ("open waveaudio wait wait", DUPLICATE_FLAGS),
            ("status all mode", CANNOT_USE_ALL),
            ("sysinfo alias quantity", TYPE_REQUIRED),
            ("status waveaudio length length", INCOMPATIBLE),
            ("status waveaudio track", BAD_INTEGER),
            ("status waveaudio unknown", BAD_CONSTANT),
            ("seek waveaudio to -1", OUT_OF_RANGE),
            ("seek waveaudio to -1:0", BAD_INTEGER),
            ("seek waveaudio to 1:256", BAD_INTEGER),
            ("seek waveaudio to ::", BAD_INTEGER),
            ("seek waveaudio to 0:0:0:0:", BAD_INTEGER),
            ("status waveaudio mode notify", NOTIFY_AUTO_OPEN),
        ] {
            assert_eq!(text(command), (error, String::new()), "{command}");
        }
        assert_eq!(ok("sysinfo all quantity open"), "0");
        let id = ok("open waveaudio alias first");
        assert_ne!(ok("OPEN waveaudio alias \"second alias\""), id);
        assert_eq!(ok("sysinfo waveaudio name 1 open"), "second alias");
        assert_eq!(ok("sysinfo first installname"), "WAVEAUDIO");
        assert_eq!(ok("sysinfo all open quantity"), "2");
        unsafe {
            let mut out = [0xabu8; 6];
            let mut p = [0u8; 29];
            let params = p.as_mut_ptr().add(1);
            params.add(8).cast::<usize>().write_unaligned(out.as_mut_ptr().add(1) as usize);
            params.add(16).cast::<u32>().write_unaligned(4);
            params.add(20).cast::<u32>().write_unaligned(1);
            assert_eq!(mciSendCommandA(ALL, SYSINFO, (NAME | OPEN_ONLY) as usize, params as usize), OVERFLOW);
            assert_eq!(out, [0xab; 6]);
            assert_eq!(mciSendCommandW(ALL, SYSINFO, (QUANTITY | OPEN_ONLY) as usize, params as usize), 0);
            assert_eq!(out, [0xab, 2, 0, 0, 0, 0xab]);
            assert_eq!(mciGetDeviceIDA(b"ALL\0".as_ptr()), ALL);
            assert_eq!(mciGetDeviceIDW(null()), 0);
            assert_eq!(mciSendCommandW(0, OPEN, 0, 0), NULL_BLOCK);
            assert_eq!(mciSendStringA(null(), out.as_mut_ptr(), 6, null_mut()), NULL_BLOCK);
            assert_eq!(out[0], 0);
            assert_eq!(mciSendCommandA(ALL, CLOSE, WAIT as usize, 0), 0);
            assert_eq!(mciSendCommandA(ALL, CLOSE, NOTIFY as usize, 0), 0);
        }
        assert_eq!(ok("sysinfo all quantity open"), "0");
        assert_eq!(ok("open waveaudio alias fresh"), id);
        ok("close fresh");
    }

    #[test]
    fn empty_device_wave_parameters_are_checked_and_applied_atomically() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let id = ok("open new type waveaudio alias parameters").parse::<u32>().unwrap();
        assert_eq!(ok("status parameters samplespersec"), "11025");
        assert_eq!(ok("capability parameters can record"), "false");
        ok("set parameters format tag pcm bytespersec 22050 alignment 2 samplespersec 11025 channels 1 bitspersample 16");
        assert_eq!(ok("status parameters bytespersec"), "22050");
        assert_eq!(ok("status parameters bitspersample"), "16");
        ok("set parameters channels 2");
        assert_eq!(ok("status parameters alignment"), "4");
        assert_eq!(ok("status parameters bytespersec"), "44100");
        for (args, error) in [
            ("channels", BAD_INTEGER),
            ("channels 1 channels 2", DUPLICATE_FLAGS),
            ("channels 0", OUT_OF_RANGE),
            ("channels 65537", OUT_OF_RANGE),
            ("bitspersample 4", OUT_OF_RANGE),
            ("samplespersec 0", OUT_OF_RANGE),
            ("samplespersec 4294967295", OUT_OF_RANGE),
            ("format tag 3", OUT_OF_RANGE),
            ("format tag x", BAD_CONSTANT),
            ("channels 1 alignment 4", OUT_OF_RANGE),
            ("time format samples channels 1 bytespersec 100", OUT_OF_RANGE),
        ] {
            assert_eq!(text(&format!("set parameters {args} notify")).0, error, "{args}");
            assert_eq!(next_notification(id), None);
        }
        assert_eq!(ok("status parameters channels"), "2");
        assert_eq!(ok("status parameters time format"), "milliseconds");
        // Unaligned Win64 request with poisoned reserved WORDs and guard
        // bytes on both sides of MCI_WAVE_SET_PARMS.
        unsafe {
            let mut raw = [0xcdu8; 50];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(0, 0usize);
            p.write(24, 1u16);
            p.write(28, 2u16);
            p.write(32, 48000u32);
            p.write(36, 288000u32);
            p.write(40, 6u16);
            p.write(44, 24u16);
            let before = raw;
            assert_eq!(mciSendCommandW(id, SET, (NOTIFY | FORMAT_MASK) as usize, p.0 as usize), 0);
            assert_eq!(next_notification(id), Some(1));
            assert_eq!(raw, before);
            for (i, value) in ["pcm", "2", "48000", "288000", "6", "24"].iter().enumerate() {
                assert_eq!(ok(&format!("status parameters {}", FORMAT_FIELDS[i].0)), *value);
            }
            p.write(36, 1234u32);
            assert_eq!(mciSendCommandA(id, SET, FORMAT_MASK as usize, p.0 as usize), OUT_OF_RANGE);
            assert_eq!(ok("status parameters bytespersec"), "288000");
        }
        ok("close parameters");
    }

    #[test]
    fn riff_metadata_time_formats_seek_and_malformed_file_rejection() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut dir = TestDirectory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\Mci", dir.root());
        // PCM 8000 Hz, two channels, 16-bit, 1000 frames. Exercise an odd
        // chunk and its pad before the format chunk.
        let mut wav = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0x\0fmt \x10\0\0\0".to_vec();
        wav.extend_from_slice(b"\x01\0\x02\0\x40\x1f\0\0\0\x7d\0\0\x04\0\x10\0data\xa0\x0f\0\0");
        wav.resize(wav.len() + 4000, 0);
        let len = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&len.to_le_bytes());
        dir.write("Tone 1.wav", &wav);
        dir.write("short.wav", &wav[..wav.len() - 1]);
        assert_eq!(text(r"open M:\Mci\absent.wav alias bad").0, FILE_NOT_FOUND);
        assert_eq!(text(r"open M:\Mci\short.wav alias bad").0, INVALID_FILE);
        assert_eq!(ok(r#"status "M:\Mci\Tone 1.wav" length"#), "125");
        assert_eq!(ok("sysinfo all quantity open"), "0");
        let id = ok(r#"open "M:\Mci\Tone 1.wav" type waveaudio alias tone"#).parse::<u32>().unwrap();
        assert_eq!(ok("info tone file"), r"M:\Mci\Tone 1.wav");
        assert_eq!(ok("status tone bytespersec"), "32000");
        assert_eq!(text("set tone channels 1 time format samples").0, NONAPPLICABLE);
        assert_eq!(ok("status tone time format"), "milliseconds");
        assert_eq!(ok("status tone channels"), "2");
        assert_eq!(ok("status tone format tag"), "pcm");
        assert_eq!(ok("status tone track 1 length"), "125");
        assert_eq!(text("status tone length track 2").0, OUT_OF_RANGE);
        ok("set tone time format bytes");
        ok("seek tone to 11");
        assert_eq!(ok("status tone position"), "8");
        ok("seek tone to 8:0::");
        assert_eq!(text("seek tone to 4001").0, OUT_OF_RANGE);
        assert_eq!(ok("status tone position"), "8");
        assert_eq!(ok("status tone position start"), "0");
        unsafe {
            let mut params = [0u8; 17];
            let p = params.as_mut_ptr().add(1);
            p.add(8).cast::<u32>().write_unaligned(SAMPLES);
            assert_eq!(mciSendCommandW(id, SET, TIME_FORMAT as usize, p as usize), 0);
            p.add(8).cast::<u32>().write_unaligned(99);
            assert_eq!(mciSendCommandA(id, SET, TIME_FORMAT as usize, p as usize), BAD_TIME_FORMAT);
            assert_eq!(ok("status tone length"), "1000");
            assert_eq!(ok("status tone position"), "2");
            assert_eq!(mciSendCommandA(id, SEEK, SEEK_END as usize, p as usize), 0);
            assert_eq!(ok("status tone position"), "1000");
            let command = to_wide_z("status tone time format");
            let mut buf = [0xcdu8; 18];
            let odd = buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(mciSendStringW(command.as_ptr(), odd, 8, null_mut()), 0);
            assert_eq!(from_wide(odd), "samples");
            assert_eq!((buf[0], buf[17]), (0xcd, 0xcd));
        }
        ok("seek tone to start");
        assert_eq!(ok("status tone position"), "0");
        assert_eq!(text("play tone from 10 to 9").0, OUT_OF_RANGE);
        assert_eq!(text("play tone from 1001").0, OUT_OF_RANGE);
        assert_eq!(text("play tone from").0, BAD_INTEGER);
        assert_eq!(text("play tone from 1 from 2").0, DUPLICATE_FLAGS);
        ok("play tone from 5 to 5 wait");
        assert_eq!(ok("status tone position"), "5");
        // Unsupported writes must leave the file, playback cursor and
        // parameter block intact. A failed command never sends success.
        assert_eq!(text("record tone notify"), (UNSUPPORTED, String::new()));
        unsafe {
            let mut raw = [0xcdu8; 18];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<usize>().write_unaligned(0);
            let original = raw;
            assert_eq!(mciSendCommandA(id, 0x80f, (WAIT | NOTIFY) as usize, p as usize), UNSUPPORTED);
            assert_eq!(raw, original);
            let mut output = [0xabcdu16; 4];
            let save = to_wide_z(r"save tone M:\Mci\new.wav notify");
            assert_eq!(mciSendStringW(save.as_ptr(), output.as_mut_ptr(), 4, null_mut()), UNSUPPORTED);
            assert_eq!(output, [0, 0xabcd, 0xabcd, 0xabcd]);
            assert_eq!(mciExecute(b"delete tone\0".as_ptr()), FALSE);
            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, null_mut(), 0x3b9, 0x3b9, message::PM_REMOVE), FALSE);
        }
        assert!(!dir.root().join("new.wav").exists());
        assert_eq!(ok("status tone position"), "5");
        ok("close tone");
        assert_eq!(std::fs::read(dir.root().join("Tone 1.wav")).unwrap(), wav);
    }

    fn silent_wave(dir: &mut TestDirectory) -> Vec<u8> {
        let size = 320_000u32; // Ten seconds of silent PCM, 8 kHz stereo, 16 bits.
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x40\x1f\0\0\0\x7d\0\0\x04\0\x10\0data".to_vec();
        wav.extend_from_slice(&size.to_le_bytes());
        wav.resize(wav.len() + size as usize, 0);
        wav[4..8].copy_from_slice(&(size + 36).to_le_bytes());
        dir.write("silent.wav", &wav);
        wav
    }

    pub(super) fn next_notification(id: u32) -> Option<usize> {
        let mut msg = MSG::default();
        if unsafe { message::PeekMessageW(&mut msg, null_mut(), 0x3b9, 0x3b9, message::PM_REMOVE) } == FALSE {
            return None;
        }
        assert_eq!(msg.lparam, id as isize);
        Some(msg.wparam)
    }

    #[test]
    fn selected_output_and_cue_hold_frames_until_play_or_cancellation() {
        use crate::audio::backend;
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _audio = crate::audio::audio_test_lock();
        backend::force_backend(Some(backend::Backend::Null));
        backend::force_output_devices(Some(Vec::new()));
        let mut dir = TestDirectory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\Mci", dir.root());
        silent_wave(&mut dir);
        let id = ok(r"open M:\Mci\silent.wav alias cuefile").parse::<u32>().unwrap();
        assert_eq!(ok("status cuefile output"), "mapper");
        assert_eq!(text("info cuefile output").0, DEVICE_OPEN);
        assert_eq!(text("set cuefile output 0").0, OUT_OF_RANGE);
        assert_eq!(text("cue cuefile output notify").0, DEVICE_OPEN);
        assert_eq!(text("cue cuefile input").0, UNSUPPORTED);
        assert_eq!(text("cue cuefile input output").0, INCOMPATIBLE);
        assert_eq!(next_notification(id), None);
        backend::force_output_devices(Some(vec![backend::null_device()]));
        assert_eq!(text("set cuefile output").0, BAD_INTEGER);
        assert_eq!(text("set cuefile output 0 any output").0, INCOMPATIBLE);
        assert_eq!(text("set cuefile output 0 output 0").0, DUPLICATE_FLAGS);
        assert_eq!(text("set cuefile output 1 time format samples").0, OUT_OF_RANGE);
        assert_eq!(ok("status cuefile time format"), "milliseconds");
        unsafe {
            assert_eq!(mciSetYieldProc(id, 0, 0), TRUE);
            let mut raw = [0xcdu8; 50];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(0, 0usize);
            p.write(16, WAVE_OUTPUT);
            assert_eq!(mciSendCommandW(id, STATUS, ITEM as usize, p.0 as usize), 0);
            assert_eq!(p.read::<usize>(8), u16::MAX as usize);
            p.write(8, SAMPLES);
            p.write(20, 0u32);
            assert_eq!(mciSendCommandA(id, SET, (WAVE_OUTPUT | ANY_OUTPUT) as usize, p.0 as usize), INCOMPATIBLE);
            assert_eq!(mciSendCommandW(id, SET, (WAVE_OUTPUT | TIME_FORMAT) as usize, p.0 as usize), 0);
            assert_eq!(ok("status cuefile time format"), "samples");
            assert_eq!(ok("status cuefile output"), "0");
            assert!(!ok("info cuefile output").is_empty());
            assert_eq!(mciSendCommandA(id, STATUS, ITEM as usize, p.0 as usize), 0);
            assert_eq!(p.read::<usize>(8), 0);
            assert_eq!((raw[0], raw[49]), (0xcd, 0xcd));
            ok("seek cuefile to 800");
            let mut endpoint = 0;
            assert_eq!(super::super::waveOutGetVolume(0, &mut endpoint), 0);
            ok("set cuefile audio left off");
            assert_eq!(mciSendCommandW(id, CUE, (WAVE_OUTPUT | WAIT | NOTIFY) as usize, p.0 as usize), 0);
            assert_eq!(playback::stream_volume(id), 0xffff_0000);
            ok("set cuefile audio right off");
            assert_eq!(playback::stream_volume(id), 0);
            p.write(12, 1u32);
            assert_eq!(mciSendCommandA(id, SET, AUDIO as usize, p.0 as usize), BAD_INTEGER);
            assert_eq!(mciSendCommandA(id, SET, (AUDIO | AUDIO_OFF | AUDIO_ON) as usize, p.0 as usize), INCOMPATIBLE);
            assert_eq!(mciSendCommandW(id, SET, (AUDIO | AUDIO_ON) as usize, p.0 as usize), 0);
            assert_eq!(text("set cuefile audio 3 off").0, OUT_OF_RANGE);
            assert_eq!(playback::stream_volume(id), 0xffff);
            ok("set cuefile audio all on");
            assert_eq!(playback::stream_volume(id), u32::MAX);
            let mut current = 0;
            assert_eq!(super::super::waveOutGetVolume(0, &mut current), 0);
            assert_eq!(current, endpoint);
        }
        assert_eq!(ok("status cuefile mode"), "paused");
        assert_eq!(text("pause cuefile").0, NONAPPLICABLE);
        assert_eq!(text("cue cuefile output notify").0, NONAPPLICABLE);
        assert_eq!(text("set cuefile output -1").0, OUT_OF_RANGE);
        ok("set cuefile output 0 time format milliseconds");
        assert_eq!(ok("status cuefile position"), "100");
        assert_eq!(ok("status cuefile mode"), "paused");
        assert_eq!(next_notification(id), None);
        ok("set cuefile any output notify");
        assert_eq!(next_notification(id), Some(4)); // CUE aborted by endpoint change.
        assert_eq!(next_notification(id), Some(1)); // SET complete.
        assert_eq!(ok("status cuefile output"), "mapper");
        assert_eq!(ok("status cuefile mode"), "stopped");
        ok("cue cuefile notify");
        ok("play cuefile from 0 to 0 notify wait");
        assert_eq!(next_notification(id), Some(4));
        assert_eq!(next_notification(id), Some(1));
        ok("seek cuefile to 9900");
        ok("cue cuefile output wait notify");
        ok("play cuefile notify wait");
        assert_eq!(next_notification(id), Some(4));
        assert_eq!(next_notification(id), Some(1));
        assert_eq!(ok("status cuefile position"), "10000");
        assert_eq!(ok("status cuefile mode"), "stopped");
        ok("play cuefile from 0 notify");
        ok("pause cuefile");
        ok("play cuefile notify");
        ok("stop cuefile");
        assert_eq!(next_notification(id), Some(2)); // Second PLAY superseded the first.
        assert_eq!(next_notification(id), Some(4)); // Then STOP aborted that PLAY.
        ok("close cuefile");
        assert_eq!(next_notification(id), None);
    }

    #[test]
    fn playback_ranges_controls_notifications_and_auto_close_on_null_backend() {
        use crate::audio::backend;
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _audio = crate::audio::audio_test_lock();
        backend::force_backend(Some(backend::Backend::Null));
        backend::force_output_devices(Some(Vec::new()));
        let mut dir = TestDirectory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\Mci", dir.root());
        let wav = silent_wave(&mut dir);

        let id = ok(r"open M:\Mci\silent.wav alias quiet").parse::<u32>().unwrap();
        let notification = |status| assert_eq!(next_notification(id), Some(status));
        assert_eq!(ok("capability quiet outputs"), "0");
        assert_eq!(text("play quiet from 500").0, DEVICE_OPEN);
        assert_eq!(ok("status quiet mode"), "stopped");
        assert_eq!(ok("status quiet position"), "0");
        backend::force_output_devices(Some(vec![backend::null_device()]));
        assert_eq!(ok("capability quiet outputs"), "1");
        unsafe {
            assert_eq!(mciSetYieldProc(id, 0, 0), TRUE);
            let mut params = [0xcdu8; 18];
            let p = params.as_mut_ptr().add(1);
            p.cast::<usize>().write_unaligned(0);
            p.add(8).cast::<u32>().write_unaligned(20);
            // Cross two full MMIO blocks and drain a short final block.
            p.add(12).cast::<u32>().write_unaligned(780);
            assert_eq!(mciSendCommandW(id, PLAY, (FROM | TO | NOTIFY | WAIT) as usize, p as usize), 0);
            assert_eq!((params[0], params[17]), (0xcd, 0xcd));
            notification(1);
            assert_eq!(ok("status quiet position"), "780");
            assert_eq!(ok("status quiet mode"), "stopped");

            ok("play quiet notify");
            assert_eq!(mciSendCommandW(id, PAUSE, 0, 0), 0);
            assert_eq!(ok("status quiet mode notify"), "paused");
            notification(2); // Superseded playback.
            notification(1); // Immediate status result.
            ok("resume quiet");
            assert_eq!(ok("status quiet mode"), "playing");
            ok("pause quiet");
            ok("play quiet"); // Resume by a rangeless PLAY.
            assert_eq!(mciSendCommandA(id, STOP, WAIT as usize, 0), 0);
            assert_eq!(ok("status quiet mode"), "stopped");
            assert_eq!(text("resume quiet").0, NONAPPLICABLE);

            ok("play quiet from 200 notify");
            ok("seek quiet to 300 notify");
            notification(4);
            notification(1);
            assert_eq!(ok("status quiet position"), "300");

            unsafe extern "win64" fn interrupt_wait(_: u32, _: u32) -> u32 {
                1
            }
            assert_eq!(mciSetYieldProc(id, interrupt_wait as *const () as usize, 0), TRUE);
            ok("play quiet wait notify");
            assert_eq!(ok("status quiet mode"), "playing");
            assert_eq!(next_notification(id), None);
            ok("stop quiet");
            notification(4);
            unsafe extern "win64" fn close_from_yield(id: u32, _: u32) -> u32 {
                mciSendCommandW(id, CLOSE, 0, 0);
                1
            }
            assert_eq!(mciSetYieldProc(id, close_from_yield as *const () as usize, 0), TRUE);
            ok("play quiet wait notify");
            notification(4);
            assert!(mciGetCreatorTask(id).is_null());
        }
        assert_eq!(text(r"play M:\Mci\silent.wav notify").0, NOTIFY_AUTO_OPEN);
        ok(r"play M:\Mci\silent.wav");
        assert_eq!(ok("sysinfo waveaudio quantity open"), "1");
        assert_eq!(text(r"status M:\Mci\silent.wav mode notify").0, NOTIFY_AUTO_OPEN);
        ok(r"stop M:\Mci\silent.wav wait");
        assert_eq!(ok("sysinfo waveaudio quantity open"), "0");
        ok(r"play M:\Mci\silent.wav from 9950 wait");
        assert_eq!(ok("sysinfo waveaudio quantity open"), "0");
        assert_eq!(std::fs::read(dir.root().join("silent.wav")).unwrap(), wav);
    }

    #[test]
    fn resource_verbs_are_owned_validated_and_removed_with_the_table() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut bytes = Vec::new();
        for (word, flags, entry) in [
            ("inspect", STATUS, 0u16),
            ("", 13, 4),
            ("", ITEM, 8),
            ("state", 4, 2),
            ("sample rate", 0x4003, 2),
            ("", 0, 9),
            ("", 0, 3),
            ("uses", CAPS, 0),
            ("", 2, 4),
            ("has", ITEM, 8),
            ("files", 5, 2),
            ("", 0, 9),
            ("", 0, 3),
            ("units", SET, 0),
            ("time", TIME_FORMAT, 8),
            ("frames", SAMPLES, 2),
            ("", 0, 9),
            ("", 0, 3),
            ("move", SEEK, 0),
            ("origin", SEEK_START, 5),
            ("count", TO, 2),
            ("", 0, 3),
            ("mystery", 0x4711, 0),
            ("", 0, 3),
            ("", 0, 6),
        ] {
            for unit in to_wide_z(word) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&flags.to_le_bytes());
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        for n in 0..bytes.len() {
            assert!(ResourceTable::parse(WAVE_AUDIO, &bytes[..n]).is_none());
        }
        // Minimal mapped PE resource tree. RT_RCDATA, ID 7, language 0409.
        let mut image = [0u32; 512];
        image[0] = 0x5a4d;
        image[0x3c / 4] = 0x80;
        image[0x80 / 4] = 0x4550;
        image[(0x80 + 20) / 4] = 0xf0; // SizeOfOptionalHeader
        image[0x98 / 4] = 0x20b; // PE32+
        image[(0x98 + 56) / 4] = (image.len() * 4) as u32; // SizeOfImage
        image[(0x98 + 108) / 4] = 16;
        image[(0x98 + 128) / 4] = 0x200;
        image[(0x98 + 132) / 4] = 0x100;
        let r = 0x200 / 4;
        image[r + 3] = 1 << 16;
        image[r + 4] = 10;
        image[r + 5] = 0x8000_0020;
        image[r + 11] = 1 << 16;
        image[r + 12] = 7;
        image[r + 13] = 0x8000_0040;
        image[r + 19] = 1 << 16;
        image[r + 20] = 0x409;
        image[r + 21] = 0x60;
        image[r + 24] = 0x301;
        image[r + 25] = bytes.len() as u32;
        let base = image.as_mut_ptr();
        let module = base.cast();
        let name = 7usize as *const u16;
        unsafe {
            let data = base.cast::<u8>().add(0x301);
            assert!(0x301 + bytes.len() <= std::mem::size_of::<[u32; 512]>());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            assert_eq!(mciLoadCommandResource(module, 8usize as *const u16, WAVE_AUDIO), NO_TABLE);
            let table = mciLoadCommandResource(module, name, WAVE_AUDIO);
            assert!((1..20).contains(&table));
            base.add(r + 25).write_unaligned(bytes.len() as u32 - 1);
            assert_eq!(mciLoadCommandResource(module, name, WAVE_AUDIO), NO_TABLE);
            std::ptr::write_bytes(data, 0, bytes.len());
            ok("open waveaudio alias rsrc");
            assert_eq!(ok("inspect rsrc state"), "stopped");
            assert_eq!(ok("inspect rsrc sample rate"), "11025");
            assert_eq!(ok("uses rsrc has files"), "true");
            ok("units rsrc time frames");
            assert_eq!(ok("status rsrc time format"), "samples");
            ok("move rsrc origin");
            assert_eq!(text("move rsrc count 1").0, OUT_OF_RANGE);
            assert_eq!(text("mystery rsrc").0, UNSUPPORTED);
            assert_eq!(mciFreeCommandResource(0), FALSE);
            assert_eq!(mciFreeCommandResource(NO_TABLE), FALSE);
            assert_eq!(mciFreeCommandResource(table), TRUE);
            assert_eq!(mciFreeCommandResource(table), FALSE);
            assert_eq!(text("inspect rsrc state").0, BAD_COMMAND);
            ok("close rsrc");
        }
    }
}
