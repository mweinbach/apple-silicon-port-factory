// Adapted from Wine 12.0-rc2 dlls/mciwave/mciwave.c and dlls/winmm/tests/mci.c.
// Copyright 1994 Martin Ayotte, 1999,2000,2005 Eric Pouech, 2000 Francois Jacques,
// 2009 Jörg Höhle and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later
//! MCI waveaudio transport. Only the output worker owns the MMIO cursor,
//! submitted audio buffers and private WaveOut handle. The command thread
//! can pause, resume or interrupt playback, including from a yield callback.

use super::super::{
    waveOutClose, waveOutGetPosition, waveOutOpen, waveOutPause, waveOutPrepareHeader, waveOutReset, waveOutRestart,
    waveOutSetVolume, waveOutUnprepareHeader, waveOutWrite, with_mmio, WaveHeader, WAVERR_STILLPLAYING,
    WAVE_HEADER_SIZE,
};
use super::*;
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
use std::cell::UnsafeCell;
use std::sync::Condvar;
use std::time::Duration;

const FILE_READ: u32 = 348;
const CALLBACK_EVENT: u32 = 0x50000;
const SUCCESSFUL: u32 = 1;
const SUPERSEDED: u32 = 2;
const ABORTED: u32 = 4;
const FAILURE: u32 = 8;
const TICK_MS: u32 = 16;

struct Source {
    file: Arc<Stream>,
    header: [u8; 40],
    offset: u32,
    output: u32,
    volume: u32,
    start: u32,
    end: u32,
    capacity: usize,
}

impl Source {
    fn new(wave: &Wave, from: Option<u32>, to: Option<u32>) -> MciResult<Self> {
        let file = wave.stream.clone().ok_or(FILE_NOT_FOUND)?;
        if from.zip(to).is_some_and(|(begin, end)| begin > end) {
            return Err(OUT_OF_RANGE);
        }
        let start = match from {
            Some(t) => wave.bytes(SeekTo::Time(t))?,
            None => wave.current_position(),
        };
        let end = match to {
            Some(t) => wave.bytes(SeekTo::Time(t))?,
            None => wave.length,
        };
        if end < start {
            return Err(OUT_OF_RANGE);
        }
        // About a third of a second per buffer as in mciwave. Bound memory
        // even for very large sample rates, and only submit complete frames.
        let block = wave.format.nBlockAlign as u32;
        let bytes = (wave.format.nAvgBytesPerSec / 3).clamp(block, 1024 * 1024).min((end - start).max(block));
        Ok(Self {
            file,
            header: wave.header,
            offset: wave.data_offset,
            output: wave.output,
            volume: wave.volume,
            start,
            end,
            capacity: (bytes / block * block) as usize,
        })
    }
}

// WaveOut mutates the pinned header asynchronously. Never inspect its flags
// directly. A successful Unprepare is the hand-off back to this worker.
struct Buffer {
    header: Box<UnsafeCell<WaveHeader>>,
    data: Vec<u8>,
    prepared: bool,
}

impl Buffer {
    fn new(bytes: usize) -> Self {
        let mut data = vec![0u8; bytes];
        let header = WaveHeader {
            data: data.as_mut_ptr() as usize,
            bytes: 0,
            recorded: 0,
            user: 0,
            flags: 0,
            loops: 0,
            next: 0,
            reserved: 0,
        };
        Self { header: Box::new(UnsafeCell::new(header)), data, prepared: false }
    }

    fn reclaim(&mut self, h: usize) -> MciResult<bool> {
        if !self.prepared {
            return Ok(true);
        }
        match unsafe { waveOutUnprepareHeader(h, self.header.get().cast(), WAVE_HEADER_SIZE as u32) } {
            0 => {
                self.prepared = false;
                Ok(true)
            }
            WAVERR_STILLPLAYING => Ok(false),
            _ => Err(HARDWARE),
        }
    }

    fn submit(&mut self, h: usize, file: &Stream, remaining: u32) -> MciResult<u32> {
        let len = remaining.min(self.data.len() as u32);
        let header = self.header.get();
        unsafe {
            if mmioRead(file.0, self.data.as_mut_ptr(), len as i32) != len as i32 {
                return Err(FILE_READ);
            }
            (*header).bytes = len;
            if waveOutPrepareHeader(h, header.cast(), WAVE_HEADER_SIZE as u32) != 0 {
                return Err(HARDWARE);
            }
            self.prepared = true;
            if waveOutWrite(h, header.cast(), WAVE_HEADER_SIZE as u32) != 0 {
                return Err(HARDWARE);
            }
        }
        Ok(len)
    }
}

struct Output {
    handle: usize,
    event: usize,
    buffers: [Buffer; 2],
    next: usize,
    left: u32,
}

impl Output {
    fn open(source: &Source) -> MciResult<Self> {
        // Custom MMIO procedures may be guest functions and reenter MCI.
        // Playback workers do not dispatch any guest code.
        let disk = with_mmio(source.file.0, |_| false, |s| s.file.is_some() && s.proc.is_none());
        if !disk {
            return Err(UNSUPPORTED);
        }
        let offset = source.offset.checked_add(source.start).and_then(|v| i32::try_from(v).ok()).ok_or(FILE_READ)?;
        unsafe {
            if mmioSeek(source.file.0, offset, MMIO_SEEK_SET) != offset {
                return Err(FILE_READ);
            }
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            if event.is_null() {
                return Err(OUT_OF_MEMORY);
            }
            let mut handle = 0;
            if waveOutOpen(&mut handle, source.output, source.header.as_ptr(), event as usize, 0, CALLBACK_EVENT) != 0 {
                CloseHandle(event);
                return Err(DEVICE_OPEN);
            }
            let output = Self {
                handle,
                event: event as usize,
                buffers: std::array::from_fn(|_| Buffer::new(source.capacity)),
                next: 0,
                left: source.end - source.start,
            };
            // Volume on a private HWAVEOUT applies to this stream alone.
            if source.volume != u32::MAX && waveOutSetVolume(handle, source.volume) != 0 {
                return Err(HARDWARE);
            }
            Ok(output)
        }
    }

    // Submit and reclaim in order. Auto-reset completion events may coalesce,
    // so always drain both slots before waiting again.
    fn fill(&mut self, source: &Source) -> MciResult<()> {
        while self.left != 0 && self.buffers[self.next].reclaim(self.handle)? {
            self.left -= self.buffers[self.next].submit(self.handle, &source.file, self.left)?;
            self.next ^= 1;
        }
        Ok(())
    }

    fn render(&mut self, source: &Source, playback: &Playback) -> MciResult<()> {
        loop {
            if playback.progress()? {
                return Ok(());
            }
            self.fill(source)?;
            if self.left == 0
                && playback.mode() != MODE_PAUSE
                && self.buffers[0].reclaim(self.handle)?
                && self.buffers[1].reclaim(self.handle)?
            {
                // A reset or endpoint loss can also return all buffers.
                // Require the final frame to have actually been consumed.
                if !playback.progress()? && playback.position() != source.end {
                    return Err(HARDWARE);
                }
                return Ok(());
            }
            let timeout = if playback.mode() == MODE_PAUSE { u32::MAX } else { TICK_MS };
            if unsafe { WaitForSingleObject(self.event as HANDLE, timeout) } == u32::MAX {
                return Err(HARDWARE);
            }
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // Reset returns every buffer, including on endpoint loss. Release
        // the callback event only after WaveOut's CLOSE dispatch is drained.
        unsafe {
            waveOutReset(self.handle);
            for buffer in &mut self.buffers {
                let _ = buffer.reclaim(self.handle);
            }
            waveOutClose(self.handle);
            CloseHandle(self.event as HANDLE);
        }
    }
}

struct State {
    position: u32,
    mode: u32,
    callback: Option<usize>,
    cancelled: bool,
    cued: bool,
    done: Option<MciResult<()>>,
}

pub(super) struct Playback {
    id: u32,
    creator: u32,
    start: u32,
    end: u32,
    handle: usize,
    event: usize,
    state: Mutex<State>,
    finished: Condvar,
}

impl Playback {
    pub(super) fn mode(&self) -> u32 {
        self.state.lock().unwrap().mode
    }

    pub(super) fn position(&self) -> u32 {
        self.state.lock().unwrap().position
    }

    fn progress(&self) -> MciResult<bool> {
        let mut state = self.state.lock().unwrap();
        state.position = self.output_position()?;
        Ok(state.cancelled)
    }

    fn output_position(&self) -> MciResult<u32> {
        let mut time = [4u32, 0, 0]; // MMTIME, TIME_BYTES
        if unsafe { waveOutGetPosition(self.handle, time.as_mut_ptr().cast(), 12) } != 0 {
            return Err(HARDWARE);
        }
        Ok(self.start.saturating_add(time[1]).min(self.end))
    }

    pub(super) fn set_volume(&self, volume: u32) -> MciResult<()> {
        let state = self.state.lock().unwrap();
        // A finished worker has already released its endpoint. The caller
        // still commits the new channel mask for subsequent playback.
        if state.mode != MODE_STOP && !state.cancelled && unsafe { waveOutSetVolume(self.handle, volume) } != 0 {
            return Err(HARDWARE);
        }
        Ok(())
    }

    pub(super) fn pause(&self, pause: bool) -> MciResult<Reply> {
        let mut state = self.state.lock().unwrap();
        if state.mode == MODE_STOP || state.cancelled || state.cued {
            return Err(NONAPPLICABLE);
        }
        let target = if pause { MODE_PAUSE } else { MODE_PLAY };
        if state.mode != target {
            let result = unsafe {
                if pause {
                    waveOutPause(self.handle)
                } else {
                    waveOutRestart(self.handle)
                }
            };
            if result != 0 {
                return Err(HARDWARE);
            }
            state.mode = target;
            unsafe { SetEvent(self.event as HANDLE) };
            if pause {
                state.position = self.output_position()?;
            }
        }
        Ok(Reply::Empty)
    }

    fn play_paused(&self, wait: bool, callback: Option<HWND>) -> MciResult<Reply> {
        if callback.is_some_and(|hwnd| hwnd.is_null()) {
            let _ = message::current_queue();
        }
        let (old, status) = {
            let mut state = self.state.lock().unwrap();
            if state.mode != MODE_PAUSE || state.cancelled {
                return Err(NONAPPLICABLE);
            }
            if unsafe { waveOutRestart(self.handle) } != 0 {
                return Err(HARDWARE);
            }
            // PLAY replaces an outstanding cue. A new PLAY NOTIFY on a
            // paused stream supersedes its previous completion callback.
            let old = if state.cued || callback.is_some() { state.callback.take() } else { None };
            let status = if state.cued { ABORTED } else { SUPERSEDED };
            (old, status)
        };
        // Keep completion gated by MODE_PAUSE until the previous notification
        // has been posted, even for a stream already cued at end of file.
        if let Some(callback) = old {
            self.post(callback, status);
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.mode == MODE_STOP {
                return Err(HARDWARE);
            }
            state.cued = false;
            state.mode = MODE_PLAY;
            if let Some(callback) = callback {
                state.callback = Some(callback as usize);
            }
            unsafe { SetEvent(self.event as HANDLE) };
        }
        if wait {
            self.wait()?;
        }
        Ok(Reply::Deferred)
    }

    fn post(&self, callback: usize, status: u32) {
        unsafe {
            if callback == 0 {
                // A null HWND targets the calling thread, not the output worker.
                message::PostThreadMessageW(self.creator, 0x3b9, status as usize, self.id as isize);
            } else {
                mciDriverNotify(callback as HWND, self.id, status);
            }
        }
    }

    pub(super) fn supersede(&self) {
        let callback = self.state.lock().unwrap().callback.take();
        if let Some(callback) = callback {
            self.post(callback, SUPERSEDED);
        }
    }

    pub(super) fn stop(&self) -> MciResult<()> {
        let mut state = self.state.lock().unwrap();
        if state.mode != MODE_STOP {
            state.cancelled = true;
            unsafe { SetEvent(self.event as HANDLE) };
        }
        loop {
            if let Some(result) = state.done {
                return result;
            }
            state = self.finished.wait(state).unwrap();
        }
    }

    fn wait(&self) -> MciResult<()> {
        loop {
            let state = self.state.lock().unwrap();
            if let Some(result) = state.done {
                return result;
            }
            let (state, timeout) = self.finished.wait_timeout(state, Duration::from_millis(TICK_MS.into())).unwrap();
            let yield_now = timeout.timed_out() && state.mode != MODE_STOP;
            drop(state);
            // Yield callbacks can close, seek or replace this very playback.
            if yield_now && unsafe { mciDriverYield(self.id) } != 0 {
                // Interrupt the wait. Playback can continue on its worker
                // unless the yield callback already stopped or closed it.
                return Ok(());
            }
        }
    }

    fn run(self: Arc<Self>, mut output: Output, source: Source) {
        let result = output.render(&source, &self);
        let (position, callback, status) = {
            let mut state = self.state.lock().unwrap();
            state.mode = MODE_STOP;
            let status = if state.cancelled {
                ABORTED
            } else if result.is_err() {
                FAILURE
            } else {
                state.position = self.end;
                SUCCESSFUL
            };
            (state.position, state.callback.take(), status)
        };
        drop(output);
        drop(source);
        // Do not hold either the control mutex or the registry across device
        // teardown, notifications, or destruction of the retained MMIO file.
        let removed = {
            let mut registry = DEVICES.lock().unwrap();
            if let Some(wave) = registry
                .find(self.id)
                .and_then(|d| d.wave_mut().ok())
                .filter(|wave| wave.playback.as_ref().is_some_and(|active| Arc::ptr_eq(active, &self)))
            {
                wave.playback = None;
                wave.position = position;
                registry.remove_idle_auto(self.id)
            } else {
                None
            }
        };
        drop(removed);
        if let Some(callback) = callback {
            self.post(callback, status);
        }
        self.state.lock().unwrap().done = Some(result);
        self.finished.notify_all();
    }
}

pub(super) fn start(
    id: u32,
    from: Option<u32>,
    to: Option<u32>,
    cue: bool,
    wait: bool,
    callback: Option<HWND>,
) -> MciResult<Reply> {
    let creator = crate::teb::thread_id();
    let (old, mut source) = {
        let mut registry = DEVICES.lock().unwrap();
        let wave = registry.find(id).filter(|d| d.creator == creator).ok_or(INVALID_ID)?.wave_mut()?;
        if from.is_none() && to.is_none() {
            if let Some(active) = wave.playback.clone().filter(|p| p.mode() == MODE_PAUSE) {
                drop(registry);
                return active.play_paused(wait, callback);
            }
        }
        let source = Source::new(wave, from, to)?;
        (wave.playback.take(), source)
    };
    if let Some(old) = old {
        let result = old.stop();
        let position = old.position();
        DEVICES.lock().unwrap().find(id).ok_or(INVALID_ID)?.wave_mut()?.position = position;
        result?;
        if from.is_none() {
            // Account for samples rendered while the old output was stopping.
            source.start = position;
            if source.start > source.end {
                return Err(OUT_OF_RANGE);
            }
        }
    }
    if source.start == source.end && !cue {
        DEVICES.lock().unwrap().find(id).ok_or(INVALID_ID)?.wave_mut()?.position = source.start;
        return Ok(Reply::Empty);
    }
    let mut output = Output::open(&source)?;
    if cue {
        // Pre-read and queue the actual frames while the device is paused.
        // A successful CUE WAIT guarantees readiness without advancing time.
        if unsafe { waveOutPause(output.handle) } != 0 {
            return Err(HARDWARE);
        }
        output.fill(&source)?;
    }
    if callback.is_some_and(|hwnd| hwnd.is_null()) {
        let _ = message::current_queue();
    }
    let playback = Arc::new(Playback {
        id,
        creator,
        start: source.start,
        end: source.end,
        handle: output.handle,
        event: output.event,
        state: Mutex::new(State {
            position: source.start,
            mode: if cue { MODE_PAUSE } else { MODE_PLAY },
            cued: cue,
            callback: callback.map(|hwnd| hwnd as usize),
            cancelled: false,
            done: None,
        }),
        finished: Condvar::new(),
    });
    {
        let mut registry = DEVICES.lock().unwrap();
        let wave = registry
            .find(id)
            .and_then(|d| d.wave_mut().ok())
            .filter(|wave| wave.stream.as_ref().is_some_and(|file| Arc::ptr_eq(file, &source.file)))
            .ok_or(INVALID_ID)?;
        wave.position = source.start;
        wave.playback = Some(playback.clone());
    }
    let worker = playback.clone();
    if std::thread::Builder::new().name("MCI waveaudio".into()).spawn(move || worker.run(output, source)).is_err() {
        DEVICES.lock().unwrap().find(id).ok_or(INVALID_ID)?.wave_mut()?.playback = None;
        return Err(OUT_OF_MEMORY);
    }
    if wait && !cue {
        playback.wait()?;
    }
    // The worker owns the completion notification even for MCI_WAIT.
    Ok(Reply::Deferred)
}

#[cfg(test)]
pub(super) fn stream_volume(id: u32) -> u32 {
    let active = DEVICES.lock().unwrap().find(id).and_then(|d| d.active()).unwrap();
    let state = active.state.lock().unwrap();
    assert_ne!(state.mode, MODE_STOP);
    let mut value = 0;
    assert_eq!(unsafe { super::super::waveOutGetVolume(active.handle, &mut value) }, 0);
    value
}
