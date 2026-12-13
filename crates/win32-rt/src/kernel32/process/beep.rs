//! Synchronous session audio for Beep. See Microsoft Learn, Beep (utilapiset.h).
//! The guest waits alertably. The audio owner never calls guest code.

use crate::audio::backend::{self, Backend, DeviceInfo, OutputStream, StreamShared};
use crate::audio::ring::Ring;
use crate::handles::{self, Event, KObject, WaitResult};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

// 96 kHz gives every Win32 frequency a representable source signal and
// every DWORD millisecond duration an exact, integral frame count.
const RATE: u32 = 96_000;
const FRAMES_PER_MS: u64 = (RATE / 1_000) as u64;
const POLL: Duration = Duration::from_millis(2);
const STALL: Duration = Duration::from_secs(5);

struct Tone {
    hz: u32,
    frames: u64,
    sent: u64,
}

impl Tone {
    fn new(hz: u32, ms: u32) -> Result<Self, u32> {
        if !(37..=32_767).contains(&hz) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(Self {
            hz,
            frames: u64::from(ms) * FRAMES_PER_MS,
            sent: 0,
        })
    }

    // One producer. The consumer can only increase the initially observed
    // free space. Bound the work per refill even if consumption is concurrent.
    fn fill(&mut self, ring: &Ring) -> Result<(), u32> {
        let mut room = ring.free();
        let mut pcm = [0.0f32; 1024];
        while room != 0 && self.sent < self.frames {
            let n = (self.frames - self.sent).min(room.min(pcm.len() / 2) as u64) as usize;
            let data = &mut pcm[..2 * n];
            for (i, pair) in data.chunks_exact_mut(2).enumerate() {
                let frame = self.sent + i as u64;
                // Modular arithmetic avoids drift at long durations. Limit
                // peaks and taper the first and last millisecond to avoid clicks.
                let phase = frame * u64::from(self.hz) % u64::from(RATE);
                let angle = std::f64::consts::TAU * phase as f64 / f64::from(RATE);
                let ramp = frame.min(self.frames - frame - 1).min(FRAMES_PER_MS);
                pair.fill(angle.sin() as f32 * (0.0625 * ramp as f32 / FRAMES_PER_MS as f32));
            }
            if ring.push(data) != n {
                return Err(err::ERROR_GEN_FAILURE);
            }
            room -= n;
            self.sent += n as u64;
        }
        Ok(())
    }
}

fn render(
    dev: &DeviceInfo,
    mut tone: Tone,
    caller_exited: impl Fn() -> bool,
) -> Result<Backend, u32> {
    if dev.channels == 0 || dev.rate <= tone.hz * 2 {
        // A device below Nyquist cannot reproduce this tone.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if caller_exited() {
        return Err(err::ERROR_GEN_FAILURE);
    }
    if tone.frames == 0 {
        return Ok(backend::backend());
    }
    let shared = StreamShared::new(Ring::new(16_384, 2));
    let mut stream = OutputStream::open_preserving_device_period(dev, RATE, 2, shared.clone())
        .map_err(|e| {
            log::warn!("kernel32!Beep could not open output: {e}");
            err::ERROR_GEN_FAILURE
        })?;

    // The render callback pulls ahead of the physical output. Queue a
    // final period of silence, including the advertised device latency,
    // so dropping the stream does not clip the last slice.
    let latency = u64::from(dev.latency_frames.max(stream.io_frames));
    let mut tail = (latency * u64::from(RATE)).div_ceil(u64::from(dev.rate));
    if tail > u64::from(RATE) * STALL.as_secs() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let target = tone.frames + tail;
    let fill = |tone: &mut Tone, tail: &mut u64| -> Result<(), u32> {
        tone.fill(&shared.ring)?;
        if tone.sent == tone.frames {
            let n = shared.ring.free().min(*tail as usize);
            *tail -= shared.ring.push_silence(n) as u64;
        }
        Ok(())
    };
    fill(&mut tone, &mut tail)?;
    if caller_exited() {
        return Err(err::ERROR_GEN_FAILURE);
    }
    stream.start().map_err(|e| {
        log::warn!("kernel32!Beep could not start output: {e}");
        err::ERROR_GEN_FAILURE
    })?;
    let mut consumed = 0;
    let mut progress = Instant::now();
    loop {
        if shared.invalid.load(Ordering::Acquire) || caller_exited() {
            return Err(err::ERROR_GEN_FAILURE);
        }
        let now = shared.ring.consumed() as u64;
        if now == target {
            return Ok(stream.kind);
        }
        if now != consumed {
            consumed = now;
            progress = Instant::now();
        } else if progress.elapsed() > STALL {
            return Err(err::ERROR_TIMEOUT);
        }
        fill(&mut tone, &mut tail)?;
        std::thread::sleep(POLL);
    }
}

// A guest APC may reenter Beep or exit its thread. Keep the endpoint on
// an independent worker that can drain or drop it in either case. No
// device, stream or global wait lock spans APC dispatch.
fn wait_for_tone(
    work: impl FnOnce() -> Result<Backend, u32> + Send + 'static,
) -> Result<Backend, u32> {
    struct Completion(Arc<Event>);
    impl Drop for Completion {
        fn drop(&mut self) {
            self.0
                .set_with_context(crate::wait_trace::SignalContext::audio());
        }
    }

    let done = Arc::new(Event::new(true, false, None));
    let notify = Completion(done.clone());
    let worker = std::thread::Builder::new()
        .name("kernel32-beep".into())
        .spawn(move || {
            let _notify = notify;
            work()
        })
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let waits: [Arc<dyn KObject>; 1] = [done];
    loop {
        match handles::wait_for_duration(&waits, false, None, true) {
            WaitResult::Object(0) => break,
            WaitResult::IoCompletion => continue,
            WaitResult::Failed(error) => return Err(error),
            _ => return Err(err::ERROR_GEN_FAILURE),
        }
    }
    worker.join().map_err(|_| err::ERROR_GEN_FAILURE)?
}

fn play(hz: u32, ms: u32) -> Result<(), u32> {
    let tone = Tone::new(hz, ms)?;
    if crate::process::trusted_host_headless()
        || backend::use_null_in_headless_mode()
        || backend::backend() == Backend::Null
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let caller = crate::thread::current_thread_object();
    let kind = wait_for_tone(move || {
        let dev = backend::output_devices_preserving_session()
            .map_err(|e| {
                log::warn!("kernel32!Beep could not query the session output: {e}");
                err::ERROR_NOT_SUPPORTED
            })?
            .into_iter()
            .next()
            .filter(|d| d.id != 0)
            .ok_or(err::ERROR_NOT_SUPPORTED)?;
        render(&dev, tone, || {
            caller.as_ref().is_some_and(|t| t.exit_code().is_some())
        })
    })?;
    match kind {
        Backend::CoreAudio => Ok(()),
        Backend::Null => Err(err::ERROR_NOT_SUPPORTED),
    }
}

pub(super) unsafe fn beep(hz: u32, ms: u32) -> BOOL {
    match play(hz, ms) {
        Ok(()) => TRUE,
        Err(error) => {
            if error != err::ERROR_INVALID_PARAMETER {
                log::warn!("kernel32!Beep({hz}, {ms}) could not play a tone, error {error}");
            }
            super::set_err(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn exact_stereo_phase_across_wraps_and_millisecond_bounds() {
        let mut tone = Tone::new(1000, 7).unwrap();
        let ring = Ring::new(47, 2);
        let mut samples = Vec::new();
        let mut block = [0.0; 62];
        while tone.sent < tone.frames || !ring.is_empty() {
            tone.fill(&ring).unwrap();
            let n = ring.pop_into(&mut block);
            assert!(n != 0);
            for pair in block[..n * 2].chunks_exact(2) {
                assert_eq!(pair[0], pair[1]);
                assert!(pair[0].abs() <= 0.0625);
                samples.push(pair[0]);
            }
        }
        assert_eq!(samples.len(), 672);
        assert_eq!((samples[0], samples[671]), (0.0, 0.0));
        assert_eq!(samples[120], 0.0625);
        assert_eq!(samples[168], -0.0625);
        assert_eq!(&samples[96..192], &samples[192..288]);
        assert_eq!(Tone::new(37, 0).unwrap().frames, 0);
        let mut longest = Tone::new(32767, u32::MAX).unwrap();
        assert_eq!(longest.frames, 412_316_860_320);
        longest.sent = longest.frames - 1;
        longest.fill(&ring).unwrap();
        assert_eq!(ring.len(), 1);
    }

    #[test]
    fn invalid_frequencies_and_disabled_output_fail_before_open() {
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        backend::force_output_devices(Some(vec![]));
        let previous = crate::teb::last_error();
        let ptr = crate::lookup("kernel32.dll", "Beep").unwrap();
        let call: unsafe extern "win64" fn(u32, u32) -> BOOL = unsafe { std::mem::transmute(ptr) };
        for hz in [0, 36, 32768, u32::MAX] {
            assert_eq!(unsafe { call(hz, u32::MAX) }, FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        for hz in [37, 440, 32767] {
            assert_eq!(unsafe { call(hz, 10) }, FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
        crate::teb::set_last_error(previous);
    }

    #[test]
    fn isolated_null_sink_drains_and_wait_dispatches_an_apc() {
        static APC: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn callback(value: usize) {
            APC.store(value, Ordering::Release);
        }
        let _guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        backend::force_output_devices(Some(vec![backend::null_device()]));
        let current = crate::thread::ensure_current_thread_object();
        APC.store(0, Ordering::Release);
        crate::thread::queue_apc(&current, callback, 93);
        let start = Instant::now();
        let result = wait_for_tone(|| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while APC.load(Ordering::Acquire) == 0 {
                if Instant::now() > deadline {
                    return Err(err::ERROR_TIMEOUT);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            render(&backend::null_device(), Tone::new(440, 12)?, || false)
        });
        assert_eq!(result, Ok(Backend::Null));
        assert!(start.elapsed() >= Duration::from_millis(12));
        assert_eq!(APC.load(Ordering::Acquire), 93);
        // Simulate the calling guest exiting after the stream has started.
        // Keep the requested duration short even if cancellation regresses.
        let checks = std::cell::Cell::new(0);
        assert_eq!(
            render(
                &backend::null_device(),
                Tone::new(440, 200).unwrap(),
                || {
                    checks.set(checks.get() + 1);
                    checks.get() >= 5
                }
            ),
            Err(err::ERROR_GEN_FAILURE)
        );
        assert_eq!(
            render(
                &backend::null_device(),
                Tone::new(32767, 12).unwrap(),
                || false
            ),
            Err(err::ERROR_NOT_SUPPORTED)
        );
    }
}
