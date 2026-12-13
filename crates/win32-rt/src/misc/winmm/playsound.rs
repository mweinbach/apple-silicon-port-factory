// Adapted from Wine 12.0-rc2 dlls/winmm/playsound.c and include/mmsystem.h.
// Copyright 1993 Martin Ayotte, 1998-2002 Eric Pouech.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! PlaySound shares one cancellable process-wide slot. Copy inputs before
//! handing them to a worker. Only the existing backend touches CoreAudio.

use super::{mmioClose, mmioOpenW, mmioRead, MMIO_ALLOCBUF};
use crate::audio::backend::{output_devices, OutputStream, StreamShared};
use crate::audio::format::{apply_matrix, channel_matrix, decode_pcm_buffer_f32, WaveFormat};
use crate::audio::ring::Ring;
use crate::kernel32::{file::SearchPathW, module, profile::GetProfileStringW};
use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::types::{BOOL, HANDLE, HMODULE};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const ASYNC: u32 = 0x0001;
const NODEFAULT: u32 = 0x0002;
const MEMORY: u32 = 0x0004;
const LOOP: u32 = 0x0008;
const NOSTOP: u32 = 0x0010;
const PURGE: u32 = 0x0040;
const APPLICATION: u32 = 0x0080;
const NOWAIT: u32 = 0x2000;
const ALIAS: u32 = 0x0001_0000;
const FILENAME: u32 = 0x0002_0000;
const RESOURCE: u32 = 0x0004_0004;
const ALIAS_ID: u32 = 0x0011_0000;
const SOURCES: u32 = RESOURCE | ALIAS_ID | FILENAME;
pub(super) const LEGACY_FLAGS: u32 = SOURCES | ASYNC | NODEFAULT | LOOP | NOSTOP;

struct Sound {
    fmt: WaveFormat,
    bytes: Vec<u8>,
    data: std::ops::Range<usize>,
}

fn dword(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize
}

fn parse_format(bytes: &[u8]) -> Option<WaveFormat> {
    if bytes.len() < 16 || bytes.len() == 17 {
        return None;
    }
    // PCM can use PCMWAVEFORMAT (16 bytes) with no cbSize. Keep sufficient
    // backing storage for the extensible parser even on malformed input.
    let mut fmt = [0u8; 40];
    let n = bytes.len().min(fmt.len());
    fmt[..n].copy_from_slice(&bytes[..n]);
    let cb = u16::from_le_bytes([fmt[16], fmt[17]]) as usize;
    if bytes.len() >= 18 && 18 + cb > bytes.len() {
        return None;
    }
    let parsed = unsafe { WaveFormat::from_ptr(fmt.as_ptr().cast()).ok()? };
    if parsed.extensible && bytes.len() < 40 {
        return None;
    }
    Some(parsed)
}

impl Sound {
    fn read(mut read_exact: impl FnMut(&mut [u8]) -> bool, extent: Option<usize>) -> Option<Self> {
        let mut header = [0u8; 12];
        if extent.is_some_and(|size| size < header.len())
            || !read_exact(&mut header)
            || &header[..4] != b"RIFF"
            || &header[8..] != b"WAVE"
        {
            return None;
        }
        let size = dword(&header[4..]).checked_add(8)?;
        if !(12..=i32::MAX as usize).contains(&size) || extent.is_some_and(|n| size > n) {
            return None;
        }
        // Do not preallocate from a guest-supplied length. A truncated file
        // or unreadable range fails at the first missing block.
        let mut bytes = header.to_vec();
        while bytes.len() < size {
            let start = bytes.len();
            let len = (size - start).min(64 * 1024);
            bytes.try_reserve(len).ok()?;
            bytes.resize(start + len, 0);
            if !read_exact(&mut bytes[start..]) {
                return None;
            }
        }
        let mut pos = 12;
        let mut format = None;
        let mut data = None;
        while pos < size {
            let chunk = bytes.get(pos..pos + 8)?;
            let len = dword(&chunk[4..]);
            let start = pos + 8;
            let end = start.checked_add(len)?;
            let payload = bytes.get(start..end)?;
            match &chunk[..4] {
                b"fmt " if format.is_none() => format = Some(parse_format(payload)?),
                b"data" if data.is_none() => data = Some(start..end),
                _ => {}
            }
            pos = end + (len & 1);
        }
        let fmt = format?;
        let data = data?;
        if data.is_empty() || data.len() % fmt.block_align as usize != 0 {
            return None;
        }
        Some(Self { fmt, bytes, data })
    }

    fn memory(mut addr: u64, extent: Option<usize>) -> Option<Self> {
        Self::read(
            |dest| {
                let Some(next) = addr.checked_add(dest.len() as u64) else {
                    return false;
                };
                let ok = crate::crash::safe_read(addr, dest);
                addr = next;
                ok
            },
            extent,
        )
    }

    unsafe fn file(name: &str) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        let wide = to_wide_z(name);
        let mut handle = mmioOpenW(wide.as_ptr(), null_mut(), MMIO_ALLOCBUF);
        if handle == 0 {
            let mut found = vec![0u16; 32768];
            let n = SearchPathW(
                null(),
                wide.as_ptr(),
                to_wide_z(".wav").as_ptr(),
                found.len() as u32,
                found.as_mut_ptr(),
                null_mut(),
            ) as usize;
            if n == 0 || n >= found.len() {
                return None;
            }
            handle = mmioOpenW(found.as_ptr(), null_mut(), MMIO_ALLOCBUF);
            if handle == 0 {
                return None;
            }
        }
        let sound = Self::read(
            |mut dest| {
                while !dest.is_empty() {
                    let n = mmioRead(handle, dest.as_mut_ptr(), dest.len() as i32);
                    if n <= 0 || n as usize > dest.len() {
                        return false;
                    }
                    dest = &mut dest[n as usize..];
                }
                true
            },
            None,
        );
        mmioClose(handle, 0);
        sound
    }

    unsafe fn resource(name: *const u8, module: HMODULE, wide: bool) -> Option<Self> {
        if module.is_null() && crate::try_loader().is_none() {
            return None;
        }
        let resource = if wide {
            module::FindResourceW(module, name.cast(), to_wide_z("WAVE").as_ptr())
        } else {
            module::FindResourceA(module, name, b"WAVE\0".as_ptr())
        };
        if resource.is_null() {
            return None;
        }
        let len = module::SizeofResource(module, resource) as usize;
        let loaded = module::LoadResource(module, resource);
        if loaded.is_null() {
            return None;
        }
        let data = module::LockResource(loaded);
        let result = Self::memory(data as u64, Some(len));
        module::FreeResource(loaded);
        result
    }
}

fn alias_id(id: usize) -> Option<&'static str> {
    let [name, kind] = u16::try_from(id).ok()?.to_le_bytes();
    if name != b'S' {
        return None;
    }
    Some(match kind {
        b'*' => "SystemAsterisk",
        b'D' => "SystemDefault",
        b'!' => "SystemExclamation",
        b'E' => "SystemExit",
        b'H' => "SystemHand",
        b'?' => "SystemQuestion",
        b'S' => "SystemStart",
        b'W' => "SystemWelcome",
        _ => return None,
    })
}

unsafe fn ini_sound(name: &str) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let n = GetProfileStringW(
        to_wide_z("Sounds").as_ptr(),
        to_wide_z(name).as_ptr(),
        to_wide_z("").as_ptr(),
        buf.as_mut_ptr(),
        buf.len() as u32,
    ) as usize;
    if n == 0 || n >= buf.len() - 1 {
        return None;
    }
    let value = String::from_utf16_lossy(&buf[..n]);
    let name = value.split(',').next()?.trim().trim_matches('"');
    (!name.is_empty()).then(|| name.to_owned())
}

unsafe fn scheme_sound(app: &str, name: &str) -> Option<String> {
    let hkcu = 0x8000_0001usize as HANDLE;
    let mut buf = vec![0u16; 32768];
    for scheme in [".Default", ".Current"] {
        let key = to_wide_z(&format!(r"AppEvents\Schemes\Apps\{app}\{name}\{scheme}"));
        let mut bytes = (buf.len() * 2) as u32;
        // RegGetValue expands REG_EXPAND_SZ before applying RRF_RT_REG_SZ.
        if crate::advapi32::RegGetValueW(
            hkcu,
            key.as_ptr(),
            null(),
            2,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        ) != 0
        {
            continue;
        }
        let units = buf.get(..bytes as usize / 2)?;
        let n = units.iter().position(|u| *u == 0).unwrap_or(units.len());
        return (n != 0).then(|| String::from_utf16_lossy(&units[..n]));
    }
    None
}

unsafe fn profile(name: &str, flags: u32) -> Option<Sound> {
    if let Some(file) = ini_sound(name).or_else(|| {
        if flags & NODEFAULT == 0 {
            ini_sound("Default")
        } else {
            None
        }
    }) {
        if let Some(sound) = Sound::file(&file) {
            return Some(sound);
        }
    }
    let app = if flags & APPLICATION != 0 {
        crate::try_loader()?;
        let mut buf = vec![0u16; 32768];
        let n = module::GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let exe = String::from_utf16_lossy(&buf[..n]);
        let name = exe.rsplit(['\\', '/']).next()?;
        name.rsplit_once('.').map_or(name, |p| p.0).to_owned()
    } else {
        ".Default".to_owned()
    };
    Sound::file(&scheme_sound(&app, name)?)
}

unsafe fn resolve(name: *const u8, module: HMODULE, flags: u32, wide: bool) -> Option<Sound> {
    let kind = flags & SOURCES;
    if kind == RESOURCE {
        return Sound::resource(name, module, wide);
    }
    if kind == MEMORY {
        return Sound::memory(name as u64, None);
    }
    let name = if kind == ALIAS_ID {
        alias_id(name as usize)?.to_owned()
    } else {
        if name as usize <= 0xffff
            || !matches!(kind, 0 | ALIAS | FILENAME) && kind != (ALIAS | FILENAME)
        {
            return None;
        }
        if wide {
            from_wide(name.cast())
        } else {
            from_ansi(name)
        }
    };
    if name.is_empty() {
        return None;
    }
    if kind & ALIAS != 0 {
        profile(&name, flags).or_else(|| Sound::file(&name))
    } else if kind == FILENAME {
        Sound::file(&name)
    } else {
        profile(&name, flags | NODEFAULT)
            .or_else(|| Sound::file(&name))
            .or_else(|| {
                if flags & NODEFAULT == 0 {
                    profile(&name, flags)
                } else {
                    None
                }
            })
    }
}

#[derive(Default)]
struct Status {
    started: bool,
    cancel: bool,
    done: bool,
}

#[derive(Default)]
struct Playback {
    status: Mutex<Status>,
    changed: Condvar,
}

static CURRENT: Mutex<Option<Arc<Playback>>> = Mutex::new(None);

impl Playback {
    fn claim(next: Option<Arc<Self>>, no_stop: bool) -> bool {
        loop {
            let prev = {
                let mut slot = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
                let Some(prev) = slot.as_ref() else {
                    *slot = next;
                    return true;
                };
                if no_stop {
                    return false;
                }
                Arc::clone(prev)
            };
            let mut state = prev.status.lock().unwrap_or_else(|e| e.into_inner());
            state.cancel = true;
            prev.changed.notify_all();
            while !state.done {
                state = prev.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn finish(self: &Arc<Self>) {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_some_and(|p| Arc::ptr_eq(self, p)) {
            *current = None;
        }
        drop(current);
        self.status.lock().unwrap_or_else(|e| e.into_inner()).done = true;
        self.changed.notify_all();
    }

    fn render(&self, sound: Sound, looping: bool) -> bool {
        let Some(dev) = output_devices().into_iter().next() else {
            return false;
        };
        let shared = StreamShared::new(Ring::new(8192, 2));
        let Ok(mut stream) = OutputStream::open(
            &dev,
            sound.fmt.rate,
            2,
            shared.clone(),
            dev.io_frames.max(1),
        ) else {
            return false;
        };
        let mut cursor = Cursor::new(sound, looping);
        cursor.fill(&shared.ring);
        if self.status.lock().unwrap_or_else(|e| e.into_inner()).cancel || stream.start().is_err() {
            return false;
        }
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .started = true;
        self.changed.notify_all();
        let mut consumed = 0;
        let mut last_progress = Instant::now();
        loop {
            if shared.invalid.load(Ordering::Acquire) {
                return false;
            }
            if !looping && cursor.at_end() && shared.ring.is_empty() {
                return true;
            }
            let now = shared.ring.consumed();
            if now != consumed {
                consumed = now;
                last_progress = Instant::now();
            } else if last_progress.elapsed() > Duration::from_secs(5) {
                // A disconnected or wedged endpoint must not strand a synchronous caller.
                return false;
            }
            cursor.fill(&shared.ring);
            let state = self.status.lock().unwrap_or_else(|e| e.into_inner());
            if state.cancel {
                return true;
            }
            let (state, _) = self
                .changed
                .wait_timeout(state, Duration::from_millis(3))
                .unwrap_or_else(|e| e.into_inner());
            if state.cancel {
                return true;
            }
        }
    }
}

struct Cursor {
    sound: Sound,
    looping: bool,
    offset: usize,
    matrix: Vec<f32>,
    pcm: Vec<f32>,
    stereo: Vec<f32>,
}

impl Cursor {
    fn new(sound: Sound, looping: bool) -> Self {
        let matrix = channel_matrix(sound.fmt.channels, sound.fmt.mask, 2, 3);
        Self {
            sound,
            looping,
            offset: 0,
            matrix,
            pcm: Vec::new(),
            stereo: Vec::new(),
        }
    }

    fn at_end(&self) -> bool {
        self.offset == self.sound.data.len()
    }

    fn fill(&mut self, ring: &Ring) {
        let raw = &self.sound.bytes[self.sound.data.clone()];
        let align = self.sound.fmt.block_align as usize;
        let mut free = ring.free();
        while free != 0 {
            if self.at_end() {
                if !self.looping {
                    break;
                }
                self.offset = 0;
            }
            let n = ((raw.len() - self.offset) / align).min(free);
            let chunk = &raw[self.offset..self.offset + n * align];
            decode_pcm_buffer_f32(self.sound.fmt.sample, chunk, &mut self.pcm);
            apply_matrix(
                &self.matrix,
                self.sound.fmt.channels as usize,
                2,
                &self.pcm,
                &mut self.stereo,
            );
            // Duplicate a short, complete loop in batches rather than decoding
            // the same one-frame sample thousands of times per device quantum.
            if self.looping && self.offset == 0 && n * align == raw.len() {
                let target = free / n * n * 2;
                while self.stereo.len() < target {
                    let extra = self.stereo.len().min(target - self.stereo.len());
                    self.stereo.extend_from_within(..extra);
                }
            }
            let pushed = ring.push(&self.stereo);
            if pushed == 0 {
                break;
            }
            self.offset += n * align;
            free -= pushed;
        }
    }
}

pub(super) unsafe fn play(name: *const u8, module: HMODULE, flags: u32, wide: bool) -> BOOL {
    let no_stop = flags & NOSTOP != 0;
    if name.is_null() || flags & PURGE != 0 {
        return Playback::claim(None, no_stop) as BOOL;
    }
    if flags & !(LEGACY_FLAGS | APPLICATION | NOWAIT) != 0
        || flags & (LOOP | ASYNC) == LOOP
        || (no_stop && CURRENT.lock().unwrap_or_else(|e| e.into_inner()).is_some())
    {
        return 0;
    }
    // MMIO may call a guest-supplied I/O procedure. No playback lock is
    // held, and no guest pointer survives beyond this resolution step.
    let Some(sound) = resolve(name, module, flags, wide) else {
        return 0;
    };
    let player = Arc::new(Playback::default());
    if !Playback::claim(Some(player.clone()), no_stop) {
        return 0;
    }
    if flags & ASYNC == 0 {
        let ok = player.render(sound, false);
        player.finish();
        return ok as BOOL;
    }
    let worker = player.clone();
    if std::thread::Builder::new()
        .name("winmm-play-sound".into())
        .spawn(move || {
            worker.render(sound, flags & LOOP != 0);
            worker.finish();
        })
        .is_err()
    {
        player.finish();
        return 0;
    }
    // Don't report async success if the endpoint could not open or start.
    let mut state = player.status.lock().unwrap_or_else(|e| e.into_inner());
    while !state.started && !state.done {
        state = player
            .changed
            .wait(state)
            .unwrap_or_else(|e| e.into_inner());
    }
    state.started as BOOL
}

#[cfg(test)]
mod tests {
    use super::super::{sndPlaySoundA, sndPlaySoundW, PlaySoundA, PlaySoundW};
    use super::*;
    use crate::audio::backend::{self, Backend};

    fn wave() -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0!\0fmt \x10\0\0\0".to_vec();
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&48000u32.to_le_bytes());
        wav.extend_from_slice(&96000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data\x04\0\0\0\x00\x40\x00\xc0");
        let size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&size.to_le_bytes());
        wav
    }

    #[test]
    fn riff_reader_validates_bounds_and_looping_preserves_phase() {
        let bytes = wave();
        let sound = Sound::memory(bytes.as_ptr() as u64, Some(bytes.len())).unwrap();
        let mut cursor = Cursor::new(sound, true);
        let ring = Ring::new(5, 2);
        let mut pcm = [0.0f32; 10];
        cursor.fill(&ring);
        assert_eq!(ring.pop_into(&mut pcm), 5);
        assert_eq!(pcm, [0.5, 0.5, -0.5, -0.5, 0.5, 0.5, -0.5, -0.5, 0.5, 0.5]);
        cursor.fill(&ring);
        assert_eq!(ring.pop_into(&mut pcm), 5);
        assert_eq!(
            pcm,
            [-0.5, -0.5, 0.5, 0.5, -0.5, -0.5, 0.5, 0.5, -0.5, -0.5]
        );
        for len in 0..bytes.len() {
            assert!(Sound::memory(bytes.as_ptr() as u64, Some(len)).is_none());
        }
        for (index, value) in [(0, b'X'), (8, b'X'), (30, 2), (42, 1), (50, 3), (50, 10)] {
            let mut bad = bytes.clone();
            bad[index] = value;
            assert!(
                Sound::memory(bad.as_ptr() as u64, Some(bad.len())).is_none(),
                "byte {index}"
            );
        }
        assert!(Sound::memory(1, None).is_none());
        assert!(parse_format(&[0; 17]).is_none());
    }

    #[test]
    fn unaligned_memory_sync_async_nostop_and_cancel_use_null_output() {
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        let mut bytes = vec![0xee];
        bytes.extend_from_slice(&wave());
        let ptr = bytes[1..].as_ptr();
        unsafe {
            assert_eq!(PlaySoundA(ptr, null_mut(), MEMORY), 1);
            assert_eq!(sndPlaySoundW(ptr.cast(), MEMORY | ASYNC | LOOP), 1);
            bytes.fill(0xff); // worker owns a copy
            assert_eq!(PlaySoundA(null(), null_mut(), NOSTOP), 0);
            assert_eq!(sndPlaySoundA(ptr, MEMORY | NOSTOP), 0);
            assert_eq!(PlaySoundW(null(), null_mut(), 0), 1);
            assert!(CURRENT.lock().unwrap().is_none());
            assert_eq!(PlaySoundA(ptr, null_mut(), MEMORY), 0);
            assert_eq!(PlaySoundA(ptr, null_mut(), MEMORY | LOOP), 0);
            assert_eq!(PlaySoundA(1usize as *const u8, null_mut(), ALIAS_ID), 0);
            assert_eq!(PlaySoundA(1usize as *const u8, null_mut(), 0x0020_0000), 0);
            assert_eq!(PlaySoundA(1usize as *const u8, null_mut(), PURGE), 1);
            assert_eq!(sndPlaySoundW(null(), 0), 1);
        }
    }

    #[test]
    fn endpoint_open_failure_never_reports_async_success() {
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        backend::force_output_devices(Some(vec![]));
        let bytes = wave();
        unsafe {
            assert_eq!(PlaySoundA(bytes.as_ptr(), null_mut(), MEMORY | ASYNC), 0);
            assert_eq!(PlaySoundW(bytes.as_ptr().cast(), null_mut(), MEMORY), 0);
        }
        assert!(CURRENT.lock().unwrap().is_none());
    }

    #[test]
    fn virtual_files_and_registry_aliases_use_the_ansi_and_wide_exports() {
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        let mut tmp = super::super::mci::TestDirectory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\PlaySound", tmp.root());
        tmp.write("tone.wav", &wave());
        let file = to_wide_z(r"M:\PlaySound\tone.wav");
        let alias = format!("PortFactorySoundTest{}", std::process::id());
        let event = format!(r"AppEvents\Schemes\Apps\.Default\{alias}");
        let key = to_wide_z(&format!(r"{event}\.Current"));
        let mut opened = null_mut();
        let user = 0x8000_0001usize as HANDLE;
        unsafe {
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    user,
                    key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut opened,
                    null_mut()
                ),
                0
            );
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    opened,
                    null(),
                    0,
                    1,
                    file.as_ptr().cast(),
                    (file.len() * 2) as u32
                ),
                0
            );
            assert_eq!(crate::advapi32::RegCloseKey(opened), 0);
            assert_eq!(
                PlaySoundW(file.as_ptr(), null_mut(), FILENAME | NODEFAULT),
                1
            );
            assert_eq!(
                sndPlaySoundA(b"M:\\PlaySound\\tone.wav\0".as_ptr(), FILENAME),
                1
            );
            assert_eq!(
                PlaySoundW(to_wide_z(&alias).as_ptr(), null_mut(), ALIAS | NODEFAULT),
                1
            );
            assert_eq!(
                crate::advapi32::RegDeleteTreeW(user, to_wide_z(&event).as_ptr()),
                0
            );
            assert_eq!(
                PlaySoundW(to_wide_z(&alias).as_ptr(), null_mut(), ALIAS | NODEFAULT),
                0
            );
            assert_eq!(
                alias_id(u16::from_le_bytes(*b"S!") as usize),
                Some("SystemExclamation")
            );
            assert_eq!(
                alias_id(u16::from_le_bytes(*b"S?") as usize),
                Some("SystemQuestion")
            );
            assert_eq!(alias_id(0x1234), None);
        }
    }

    #[test]
    fn integer_wave_resource_honors_sizeofresource() {
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        let wave = wave();
        let mut image = [0u32; 256];
        image[0] = 0x5a4d;
        image[0x3c / 4] = 0x80;
        image[0x80 / 4] = 0x4550;
        image[(0x80 + 20) / 4] = 0xf0; // SizeOfOptionalHeader
        image[0x98 / 4] = 0x20b; // PE32+
        image[(0x98 + 56) / 4] = (image.len() * 4) as u32; // SizeOfImage
        image[(0x98 + 108) / 4] = 16;
        image[(0x98 + 128) / 4] = 0x200;
        image[(0x98 + 132) / 4] = 0x100;
        // Type "WAVE", integer name 7, US English, then IMAGE_RESOURCE_DATA_ENTRY.
        let root = 0x200 / 4;
        image[root + 3] = 1;
        image[root + 4] = 0x8000_0080;
        image[root + 5] = 0x8000_0020;
        image[root + 11] = 1 << 16;
        image[root + 12] = 7;
        image[root + 13] = 0x8000_0040;
        image[root + 19] = 1 << 16;
        image[root + 20] = 0x409;
        image[root + 21] = 0x60;
        image[root + 24] = 0x300;
        image[root + 25] = wave.len() as u32;
        let module = image.as_mut_ptr().cast();
        unsafe {
            let name = [4u16, 87, 65, 86, 69];
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                image.as_mut_ptr().add(root + 32).cast(),
                name.len(),
            );
            std::ptr::copy_nonoverlapping(
                wave.as_ptr(),
                image.as_mut_ptr().add(0x300 / 4).cast(),
                wave.len(),
            );
            assert_eq!(PlaySoundW(7usize as *const u16, module, RESOURCE), 1);
            assert_eq!(PlaySoundA(b"#7\0".as_ptr(), module, RESOURCE), 1);
            assert_eq!(PlaySoundA(8usize as *const u8, module, RESOURCE), 0);
            image[root + 25] -= 1;
            assert_eq!(PlaySoundA(7usize as *const u8, image.as_mut_ptr().cast(), RESOURCE), 0);
        }
    }
}
