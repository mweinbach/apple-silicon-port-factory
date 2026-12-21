//! Asynchronous debug & control captures of presented frames
//! (`PORT_PRESENT_CAPTURE` / `AW2_PRESENT_CAPTURE` and `PORT_CONTROL_DIR` `shot`).
//!
//! `PORT_PRESENT_CAPTURE=out/frame` (alias `AW2_PRESENT_CAPTURE`) with
//! `PORT_PRESENT_CAPTURE_AT=1,30,120` (alias `AW2_PRESENT_CAPTURE_AT`, default
//! `1`; supports comma-separated frame numbers and `start..end` / `start..=end` /
//! `start-end` ranges) writes `out/frame_<n>.png` with the back buffer contents
//! of those presents, read back on the GPU timeline (independent of window
//! visibility and Screen Recording permission).
//!
//! ## Asynchronous Pipeline & Completion Contract
//!
//! During `Present`, the presenting thread only validates/reserves bounded
//! capture capacity and encodes the GPU `copyFromTexture -> MTLBuffer` command
//! into the swapchain's command buffer. GPU timeline waiting, pixel conversion
//! (`to_rgb8`), zlib PNG encoding, and atomic disk I/O all execute on a lazy
//! background worker thread (`port-capture`) running at `QOS_CLASS_UTILITY` so
//! taking a screenshot does not stall frame presentation.
//!
//! * **Bounded memory & work**: both pre-present pending requests and in-flight
//!   GPU/encode/I/O jobs + readback bytes are capped (`CaptureLimits`). When
//!   full, new requests are dropped immediately without blocking `Present` and
//!   report `CaptureStatus::Dropped` (plus counters and warnings).
//! * **Resource lifetime**: accepted Metal captures retain the readback
//!   `MTLBuffer` (kept resident in `Device::residency`), the source backbuffer
//!   `Resource`, and the submitting `Queue` until GPU completion. If GPU wait
//!   times out, residency removal is deferred on the queue rather than freeing
//!   in-use GPU memory.
//! * **Explicit completion contract**:
//!   - [`request_next`] returns a [`CaptureHandle`] whose [`CaptureHandle::wait`]
//!     / [`CaptureHandle::wait_timeout`] blocks until that capture reaches a
//!     terminal state (`Completed`, `Dropped`, or `Failed`).
//!   - [`drain`] / [`drain_timeout`] waits for all currently accepted captures
//!     without shutting down the worker.
//!   - [`shutdown_and_drain`] (wired into clean process exit hooks) drains all
//!     accepted captures, drops any unsubmitted pending requests cleanly, and
//!     joins the background worker thread before exit.

use super::queue::Queue;
use super::resource::Resource;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLBuffer, MTLPixelFormat};
use std::collections::VecDeque;
use std::io::Write;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Default maximum pre-present on-demand requests queued ahead of upcoming frames.
pub const DEFAULT_MAX_PENDING_REQUESTS: usize = 8;
/// Default maximum accepted captures simultaneously in flight (GPU copy + encode + I/O).
/// Sized to hold multiple consecutive 4× MFG frames (`gen0..gen2` + real) without drops.
#[cfg(not(target_os = "ios"))]
pub const DEFAULT_MAX_IN_FLIGHT_JOBS: usize = 16;
#[cfg(target_os = "ios")]
pub const DEFAULT_MAX_IN_FLIGHT_JOBS: usize = 8;
/// Default maximum total readback bytes held by accepted in-flight captures.
#[cfg(not(target_os = "ios"))]
pub const DEFAULT_MAX_IN_FLIGHT_BYTES: usize = 256 << 20;
#[cfg(target_os = "ios")]
pub const DEFAULT_MAX_IN_FLIGHT_BYTES: usize = 128 << 20;
/// Default per-job timeout waiting for GPU timeline completion on the worker thread.
pub const DEFAULT_GPU_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default drain budget during clean process shutdown.
pub const DEFAULT_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(15);

/// Capacity bounds for the asynchronous capture pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureLimits {
    pub max_pending_requests: usize,
    pub max_in_flight_jobs: usize,
    pub max_in_flight_bytes: usize,
}

impl Default for CaptureLimits {
    fn default() -> Self {
        Self {
            max_pending_requests: DEFAULT_MAX_PENDING_REQUESTS,
            max_in_flight_jobs: DEFAULT_MAX_IN_FLIGHT_JOBS,
            max_in_flight_bytes: DEFAULT_MAX_IN_FLIGHT_BYTES,
        }
    }
}

/// Observable lifecycle state of a single capture request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureStatus {
    /// Queued and waiting for the next presented frame.
    Pending,
    /// GPU copy encoded & submitted for `frame`; waiting/converting/writing off-thread.
    InFlight {
        frame: u64,
        width: u32,
        height: u32,
        bytes: usize,
    },
    /// PNG written atomically to `path` for `frame`.
    Completed {
        frame: u64,
        width: u32,
        height: u32,
        path: String,
    },
    /// Rejected or dropped because the pending queue or in-flight work/memory limit
    /// was full, or because shutdown began before the capture frame presented.
    Dropped { reason: String },
    /// Failed during capture allocation, GPU readback/wait, pixel conversion, or file I/O.
    Failed { frame: Option<u64>, reason: String },
}

impl CaptureStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Dropped { .. } | Self::Failed { .. }
        )
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InFlight { .. } => "in_flight",
            Self::Completed { .. } => "completed",
            Self::Dropped { .. } => "dropped",
            Self::Failed { .. } => "failed",
        }
    }

    pub fn error_reason(&self) -> Option<&str> {
        match self {
            Self::Dropped { reason } | Self::Failed { reason, .. } => Some(reason.as_str()),
            _ => None,
        }
    }
}

/// Completion handle returned by [`request_next`] for callers that want to
/// observe or wait for an individual capture's outcome.
#[derive(Clone, Debug)]
pub struct CaptureHandle {
    id: u64,
    path: String,
    state: Arc<(Mutex<CaptureStatus>, Condvar)>,
}

impl CaptureHandle {
    fn new(id: u64, path: String, initial: CaptureStatus) -> Self {
        Self {
            id,
            path,
            state: Arc::new((Mutex::new(initial), Condvar::new())),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn status(&self) -> CaptureStatus {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Block until this capture reaches a terminal state (`Completed`, `Dropped`, or `Failed`).
    pub fn wait(&self) -> CaptureStatus {
        let mut g = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        while !g.is_terminal() {
            g = self.state.1.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        g.clone()
    }

    /// Block up to `timeout` until this capture reaches a terminal state.
    /// Returns `None` if the timeout expires while still `Pending` or `InFlight`.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<CaptureStatus> {
        let deadline = Instant::now() + timeout;
        let mut g = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        while !g.is_terminal() {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return None;
            };
            let (ng, res) = self
                .state
                .1
                .wait_timeout(g, rem)
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
            if res.timed_out() && !g.is_terminal() {
                return None;
            }
        }
        Some(g.clone())
    }

    fn set_status(&self, status: CaptureStatus) {
        let mut g = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *g = status;
        self.state.1.notify_all();
    }
}

/// Snapshot of capture pipeline state and counters (used by `live_ctl`, diagnostics, and tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureStats {
    pub state_seq: u64,
    pub pending: usize,
    pub in_flight_jobs: usize,
    pub in_flight_bytes: usize,
    pub max_pending_requests: usize,
    pub max_in_flight_jobs: usize,
    pub max_in_flight_bytes: usize,
    pub accepted: u64,
    pub completed: u64,
    pub dropped: u64,
    pub failed: u64,
    pub last_id: u64,
    pub last_frame: u64,
    pub last_status: &'static str,
    pub last_path: String,
    pub last_error: String,
}

type PngWriterFn = dyn Fn(&str, u32, u32, &[u8]) -> std::io::Result<()> + Send + Sync;

/// Wrapper sending a retained `MTLBuffer` to the capture worker thread.
pub(crate) struct SendBuf(pub(crate) Retained<ProtocolObject<dyn MTLBuffer>>);
unsafe impl Send for SendBuf {}
unsafe impl Sync for SendBuf {}

/// RAII guard that removes a readback `MTLBuffer` from `Device::residency` when dropped.
pub(crate) struct ResidentBufGuard(Option<SendBuf>);

impl ResidentBufGuard {
    pub(crate) fn new(buf: Retained<ProtocolObject<dyn MTLBuffer>>) -> Self {
        Self(Some(SendBuf(buf)))
    }

    pub(crate) fn buffer(&self) -> Option<&ProtocolObject<dyn MTLBuffer>> {
        self.0.as_ref().map(|b| &*b.0)
    }
}

impl Drop for ResidentBufGuard {
    fn drop(&mut self) {
        if let Some(b) = self.0.take() {
            if let Some(d) = super::device() {
                d.remove_resident(ProtocolObject::from_ref(&*b.0));
            }
        }
    }
}

struct QueuedRequest {
    id: u64,
    path: String,
    handle: CaptureHandle,
}

/// A pending capture request claimed by a `Present` call for a specific frame.
///
/// Dropping a `PendingCaptureRequest` without reserving/failing/dropping it
/// marks the associated [`CaptureHandle`] as `Failed` so callers never hang.
pub struct PendingCaptureRequest {
    id: u64,
    path: String,
    handle: CaptureHandle,
    mgr: Arc<CaptureManager>,
    settled: bool,
}

impl PendingCaptureRequest {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn handle(&self) -> CaptureHandle {
        self.handle.clone()
    }

    /// Reject this request as dropped (e.g. capacity limit reached).
    pub fn drop_request(mut self, frame: Option<u64>, reason: impl Into<String>) {
        self.settled = true;
        self.mgr
            .record_dropped(self.id, frame.unwrap_or(0), &self.path, &self.handle, reason.into());
    }

    /// Fail this request before GPU/worker handoff (e.g. unsupported format or read error).
    pub fn fail(mut self, frame: Option<u64>, reason: impl Into<String>) {
        self.settled = true;
        self.mgr
            .record_failed(self.id, frame, &self.path, &self.handle, reason.into());
    }

    fn disarm(mut self) -> (u64, String, CaptureHandle, Arc<CaptureManager>) {
        self.settled = true;
        (
            self.id,
            std::mem::take(&mut self.path),
            self.handle.clone(),
            Arc::clone(&self.mgr),
        )
    }
}

impl Drop for PendingCaptureRequest {
    fn drop(&mut self) {
        if !self.settled {
            self.settled = true;
            self.mgr.record_failed(
                self.id,
                None,
                &self.path,
                &self.handle,
                "capture request abandoned before submission".to_string(),
            );
        }
    }
}

/// Bounded in-flight capacity reservation acquired prior to allocating a readback buffer.
///
/// Dropping a `CaptureReservation` without calling `submit_*` automatically
/// releases the reserved job slot and byte budget and marks the handle `Failed`.
pub(crate) struct CaptureReservation {
    id: u64,
    frame: u64,
    width: u32,
    height: u32,
    bytes: usize,
    path: String,
    handle: CaptureHandle,
    mgr: Arc<CaptureManager>,
    submitted: bool,
}

impl CaptureReservation {
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn fail(mut self, reason: impl Into<String>) {
        self.submitted = true;
        self.mgr.release_unsubmitted_reservation(
            self.id,
            self.frame,
            self.bytes,
            &self.path,
            &self.handle,
            reason.into(),
        );
    }

    pub(crate) fn submit_metal(
        mut self,
        queue: Arc<Queue>,
        signal_value: u64,
        buf: ResidentBufGuard,
        src_keep: Option<Arc<Resource>>,
        bytes_per_row: usize,
        pixel_format: MTLPixelFormat,
    ) {
        self.submitted = true;
        let wait_timeout = self.mgr.gpu_wait_timeout;
        let job = CaptureJob {
            id: self.id,
            frame: self.frame,
            width: self.width,
            height: self.height,
            bytes: self.bytes,
            path: std::mem::take(&mut self.path),
            handle: self.handle.clone(),
            source: CaptureSource::Metal {
                queue,
                signal_value,
                buf,
                src_keep,
                bytes_per_row,
                pixel_format,
                wait_timeout,
            },
        };
        self.mgr.enqueue_reserved_job(job);
    }

    fn submit_source(mut self, source: CaptureSource) {
        self.submitted = true;
        let job = CaptureJob {
            id: self.id,
            frame: self.frame,
            width: self.width,
            height: self.height,
            bytes: self.bytes,
            path: std::mem::take(&mut self.path),
            handle: self.handle.clone(),
            source,
        };
        self.mgr.enqueue_reserved_job(job);
    }
}

impl Drop for CaptureReservation {
    fn drop(&mut self) {
        if !self.submitted {
            self.submitted = true;
            self.mgr.release_unsubmitted_reservation(
                self.id,
                self.frame,
                self.bytes,
                &self.path,
                &self.handle,
                "capture aborted before GPU submission".to_string(),
            );
        }
    }
}

enum CaptureSource {
    Metal {
        queue: Arc<Queue>,
        signal_value: u64,
        buf: ResidentBufGuard,
        src_keep: Option<Arc<Resource>>,
        bytes_per_row: usize,
        pixel_format: MTLPixelFormat,
        wait_timeout: Duration,
    },
    RawBytes {
        data: Vec<u8>,
        bytes_per_row: usize,
        pixel_format: MTLPixelFormat,
    },
    Rgb8 {
        rgb: Vec<u8>,
    },
    #[cfg(test)]
    CustomReader(Box<dyn FnOnce() -> Result<(u32, u32, Vec<u8>), String> + Send>),
}

struct CaptureJob {
    id: u64,
    frame: u64,
    width: u32,
    height: u32,
    bytes: usize,
    path: String,
    handle: CaptureHandle,
    source: CaptureSource,
}

struct ManagerInner {
    pending: VecDeque<QueuedRequest>,
    jobs: VecDeque<CaptureJob>,
    active_job: bool,
    in_flight_jobs: usize,
    in_flight_bytes: usize,
    shutdown: bool,
    accepted: u64,
    completed: u64,
    dropped: u64,
    failed: u64,
    last_id: u64,
    last_frame: u64,
    last_status: &'static str,
    last_path: String,
    last_error: String,
}

impl Default for ManagerInner {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            jobs: VecDeque::new(),
            active_job: false,
            in_flight_jobs: 0,
            in_flight_bytes: 0,
            shutdown: false,
            accepted: 0,
            completed: 0,
            dropped: 0,
            failed: 0,
            last_id: 0,
            last_frame: 0,
            last_status: "idle",
            last_path: String::new(),
            last_error: String::new(),
        }
    }
}

/// Bounded asynchronous backbuffer capture coordinator with a lazy background worker.
pub struct CaptureManager {
    limits: CaptureLimits,
    gpu_wait_timeout: Duration,
    next_id: AtomicU64,
    pending_count: AtomicUsize,
    state_seq: AtomicU64,
    inner: Mutex<ManagerInner>,
    work_cv: Condvar,
    drain_cv: Condvar,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    writer: Arc<PngWriterFn>,
}

impl CaptureManager {
    pub fn new(limits: CaptureLimits) -> Arc<Self> {
        Self::with_options(limits, DEFAULT_GPU_WAIT_TIMEOUT, Arc::new(write_png))
    }

    pub fn with_options(
        limits: CaptureLimits,
        gpu_wait_timeout: Duration,
        writer: Arc<PngWriterFn>,
    ) -> Arc<Self> {
        Arc::new(Self {
            limits,
            gpu_wait_timeout,
            next_id: AtomicU64::new(1),
            pending_count: AtomicUsize::new(0),
            state_seq: AtomicU64::new(0),
            inner: Mutex::new(ManagerInner::default()),
            work_cv: Condvar::new(),
            drain_cv: Condvar::new(),
            worker: Mutex::new(None),
            writer,
        })
    }

    #[inline]
    pub fn limits(&self) -> CaptureLimits {
        self.limits
    }

    #[inline]
    pub fn state_seq(&self) -> u64 {
        self.state_seq.load(Ordering::Acquire)
    }

    #[inline]
    pub fn has_pending(&self) -> bool {
        self.pending_count.load(Ordering::Acquire) > 0
    }

    /// Snapshot current capture pipeline counters and latest status.
    pub fn stats(&self) -> CaptureStats {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        CaptureStats {
            state_seq: self.state_seq.load(Ordering::Acquire),
            pending: g.pending.len(),
            in_flight_jobs: g.in_flight_jobs,
            in_flight_bytes: g.in_flight_bytes,
            max_pending_requests: self.limits.max_pending_requests,
            max_in_flight_jobs: self.limits.max_in_flight_jobs,
            max_in_flight_bytes: self.limits.max_in_flight_bytes,
            accepted: g.accepted,
            completed: g.completed,
            dropped: g.dropped,
            failed: g.failed,
            last_id: g.last_id,
            last_frame: g.last_frame,
            last_status: g.last_status,
            last_path: g.last_path.clone(),
            last_error: g.last_error.clone(),
        }
    }

    /// Queue an on-demand capture request for the next presented frame.
    ///
    /// Never blocks `Present` or the caller. If the pending queue is full or the
    /// manager has shut down, the returned [`CaptureHandle`] is already in
    /// `CaptureStatus::Dropped` and `stats().dropped` is incremented.
    pub fn request_next(self: &Arc<Self>, path: impl Into<String>) -> CaptureHandle {
        let path = path.into();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.shutdown {
            let reason = "capture manager shut down".to_string();
            g.dropped += 1;
            g.last_id = id;
            g.last_frame = 0;
            g.last_status = "dropped";
            g.last_path = path.clone();
            g.last_error = reason.clone();
            self.state_seq.fetch_add(1, Ordering::Release);
            drop(g);
            log::warn!(target: "d3d", "capture #{id} ({path}) dropped: {reason}");
            return CaptureHandle::new(id, path, CaptureStatus::Dropped { reason });
        }
        if self.limits.max_pending_requests == 0 || g.pending.len() >= self.limits.max_pending_requests {
            let reason = format!(
                "pending capture queue full ({}/{})",
                g.pending.len(),
                self.limits.max_pending_requests
            );
            g.dropped += 1;
            g.last_id = id;
            g.last_frame = 0;
            g.last_status = "dropped";
            g.last_path = path.clone();
            g.last_error = reason.clone();
            self.state_seq.fetch_add(1, Ordering::Release);
            drop(g);
            log::warn!(target: "d3d", "capture #{id} ({path}) dropped: {reason}");
            return CaptureHandle::new(id, path, CaptureStatus::Dropped { reason });
        }
        let handle = CaptureHandle::new(id, path.clone(), CaptureStatus::Pending);
        g.pending.push_back(QueuedRequest {
            id,
            path: path.clone(),
            handle: handle.clone(),
        });
        self.pending_count.store(g.pending.len(), Ordering::Release);
        g.last_id = id;
        g.last_status = "pending";
        g.last_path = path;
        g.last_error.clear();
        self.state_seq.fetch_add(1, Ordering::Release);
        handle
    }

    /// Pop the next queued on-demand capture request, if any.
    pub fn take_pending_request(self: &Arc<Self>) -> Option<PendingCaptureRequest> {
        if !self.has_pending() {
            return None;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let req = g.pending.pop_front()?;
        self.pending_count.store(g.pending.len(), Ordering::Release);
        Some(PendingCaptureRequest {
            id: req.id,
            path: req.path,
            handle: req.handle,
            mgr: Arc::clone(self),
            settled: false,
        })
    }

    /// Create an ad-hoc request for a scheduled (`PORT_PRESENT_CAPTURE_AT`) frame.
    pub fn create_scheduled_request(self: &Arc<Self>, path: String) -> PendingCaptureRequest {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = CaptureHandle::new(id, path.clone(), CaptureStatus::Pending);
        PendingCaptureRequest {
            id,
            path,
            handle,
            mgr: Arc::clone(self),
            settled: false,
        }
    }

    /// Attempt to reserve in-flight job and byte capacity for `req`.
    ///
    /// Returns `None` without blocking if the manager is shut down or the
    /// in-flight job count / byte limit would be exceeded; in that case `req`'s
    /// handle transitions immediately to `CaptureStatus::Dropped`.
    pub(crate) fn try_reserve(
        self: &Arc<Self>,
        req: PendingCaptureRequest,
        frame: u64,
        width: u32,
        height: u32,
        bytes: usize,
    ) -> Option<CaptureReservation> {
        let (id, path, handle, mgr) = req.disarm();
        let drop_reason = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.shutdown {
                Some("capture manager shut down".to_string())
            } else if self.limits.max_in_flight_jobs == 0
                || g.in_flight_jobs >= self.limits.max_in_flight_jobs
            {
                Some(format!(
                    "in-flight capture queue full ({}/{} jobs)",
                    g.in_flight_jobs, self.limits.max_in_flight_jobs
                ))
            } else if bytes > self.limits.max_in_flight_bytes {
                Some(format!(
                    "capture buffer ({bytes} bytes) exceeds max_in_flight_bytes ({})",
                    self.limits.max_in_flight_bytes
                ))
            } else if g.in_flight_bytes.saturating_add(bytes) > self.limits.max_in_flight_bytes {
                Some(format!(
                    "in-flight capture memory limit reached ({} + {} > {} bytes)",
                    g.in_flight_bytes, bytes, self.limits.max_in_flight_bytes
                ))
            } else {
                g.in_flight_jobs += 1;
                g.in_flight_bytes += bytes;
                None
            }
        };
        if let Some(reason) = drop_reason {
            self.record_dropped(id, frame, &path, &handle, reason);
            return None;
        }
        Some(CaptureReservation {
            id,
            frame,
            width,
            height,
            bytes,
            path,
            handle,
            mgr,
            submitted: false,
        })
    }

    /// Submit pre-converted RGB8 pixels (e.g. Vulkan capture readback or tests)
    /// to run PNG encoding and disk I/O off the presenting thread under the same
    /// bounded limits, completion contract, and shutdown drain.
    ///
    /// Returns `true` when accepted into the background writer, `false` if dropped/failed.
    pub fn submit_rgb8(
        self: &Arc<Self>,
        req: PendingCaptureRequest,
        frame: u64,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    ) -> bool {
        let Some(expected) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(3))
        else {
            req.fail(Some(frame), format!("invalid RGB8 capture dimensions {width}x{height}"));
            return false;
        };
        if width == 0 || height == 0 || rgb.len() < expected {
            req.fail(
                Some(frame),
                format!(
                    "RGB8 buffer too small for {width}x{height}: got {} bytes, need {expected}",
                    rgb.len()
                ),
            );
            return false;
        }
        let bytes = rgb.len();
        let Some(res) = self.try_reserve(req, frame, width, height, bytes) else {
            return false;
        };
        res.submit_source(CaptureSource::Rgb8 { rgb });
        true
    }

    /// Submit raw packed pixels for off-thread format conversion, PNG encoding, and I/O.
    pub fn submit_raw_bytes(
        self: &Arc<Self>,
        req: PendingCaptureRequest,
        frame: u64,
        width: u32,
        height: u32,
        bytes_per_row: usize,
        pixel_format: MTLPixelFormat,
        data: Vec<u8>,
    ) -> bool {
        let bytes = data.len();
        let Some(res) = self.try_reserve(req, frame, width, height, bytes) else {
            return false;
        };
        res.submit_source(CaptureSource::RawBytes {
            data,
            bytes_per_row,
            pixel_format,
        });
        true
    }

    #[cfg(test)]
    pub(crate) fn submit_custom_reader(
        self: &Arc<Self>,
        req: PendingCaptureRequest,
        frame: u64,
        width: u32,
        height: u32,
        bytes: usize,
        reader: Box<dyn FnOnce() -> Result<(u32, u32, Vec<u8>), String> + Send>,
    ) -> bool {
        let Some(res) = self.try_reserve(req, frame, width, height, bytes) else {
            return false;
        };
        res.submit_source(CaptureSource::CustomReader(reader));
        true
    }

    fn enqueue_reserved_job(self: &Arc<Self>, job: CaptureJob) {
        if let Err(err) = self.ensure_worker_started() {
            self.release_unsubmitted_reservation(
                job.id,
                job.frame,
                job.bytes,
                &job.path,
                &job.handle,
                format!("failed to start capture worker thread: {err}"),
            );
            return;
        }
        // The worker can finish as soon as it sees the job in the queue.
        job.handle.set_status(CaptureStatus::InFlight {
            frame: job.frame,
            width: job.width,
            height: job.height,
            bytes: job.bytes,
        });
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.accepted += 1;
            g.last_id = job.id;
            g.last_frame = job.frame;
            g.last_status = "in_flight";
            g.last_path = job.path.clone();
            g.last_error.clear();
            g.jobs.push_back(job);
            self.state_seq.fetch_add(1, Ordering::Release);
            self.work_cv.notify_one();
        }
        #[cfg(test)]
        if let Some(handle) = tests::FINISH_BEFORE_SUBMIT_RETURNS.take() {
            // Let the worker finish while the submitter is paused after unlocking the queue.
            assert!(handle.wait_timeout(Duration::from_secs(5)).is_some());
        }
    }

    fn release_unsubmitted_reservation(
        &self,
        id: u64,
        frame: u64,
        bytes: usize,
        path: &str,
        handle: &CaptureHandle,
        reason: String,
    ) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.in_flight_jobs = g.in_flight_jobs.saturating_sub(1);
            g.in_flight_bytes = g.in_flight_bytes.saturating_sub(bytes);
            g.failed += 1;
            g.last_id = id;
            g.last_frame = frame;
            g.last_status = "failed";
            g.last_path = path.to_string();
            g.last_error = reason.clone();
            self.state_seq.fetch_add(1, Ordering::Release);
            if g.in_flight_jobs == 0 && !g.active_job && g.jobs.is_empty() {
                self.drain_cv.notify_all();
                if g.shutdown {
                    self.work_cv.notify_all();
                }
            }
        }
        log::warn!(target: "d3d", "present #{frame}: capture #{id} ({path}) failed: {reason}");
        handle.set_status(CaptureStatus::Failed {
            frame: Some(frame),
            reason,
        });
    }

    fn record_dropped(
        &self,
        id: u64,
        frame: u64,
        path: &str,
        handle: &CaptureHandle,
        reason: String,
    ) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.dropped += 1;
            g.last_id = id;
            g.last_frame = frame;
            g.last_status = "dropped";
            g.last_path = path.to_string();
            g.last_error = reason.clone();
            self.state_seq.fetch_add(1, Ordering::Release);
        }
        if frame > 0 {
            log::warn!(target: "d3d", "present #{frame}: capture #{id} ({path}) dropped: {reason}");
        } else {
            log::warn!(target: "d3d", "capture #{id} ({path}) dropped: {reason}");
        }
        handle.set_status(CaptureStatus::Dropped { reason });
    }

    fn record_failed(
        &self,
        id: u64,
        frame: Option<u64>,
        path: &str,
        handle: &CaptureHandle,
        reason: String,
    ) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.failed += 1;
            g.last_id = id;
            g.last_frame = frame.unwrap_or(0);
            g.last_status = "failed";
            g.last_path = path.to_string();
            g.last_error = reason.clone();
            self.state_seq.fetch_add(1, Ordering::Release);
        }
        match frame {
            Some(n) => log::warn!(target: "d3d", "present #{n}: capture #{id} ({path}) failed: {reason}"),
            None => log::warn!(target: "d3d", "capture #{id} ({path}) failed: {reason}"),
        }
        handle.set_status(CaptureStatus::Failed { frame, reason });
    }

    fn finish_job(
        &self,
        id: u64,
        frame: u64,
        width: u32,
        height: u32,
        bytes: usize,
        path: String,
        handle: CaptureHandle,
        outcome: Result<(), String>,
    ) {
        let status = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.active_job = false;
            g.in_flight_jobs = g.in_flight_jobs.saturating_sub(1);
            g.in_flight_bytes = g.in_flight_bytes.saturating_sub(bytes);
            g.last_id = id;
            g.last_frame = frame;
            g.last_path = path.clone();
            let status = match outcome {
                Ok(()) => {
                    g.completed += 1;
                    g.last_status = "completed";
                    g.last_error.clear();
                    CaptureStatus::Completed {
                        frame,
                        width,
                        height,
                        path,
                    }
                }
                Err(reason) => {
                    g.failed += 1;
                    g.last_status = "failed";
                    g.last_error = reason.clone();
                    CaptureStatus::Failed {
                        frame: Some(frame),
                        reason,
                    }
                }
            };
            self.state_seq.fetch_add(1, Ordering::Release);
            if g.in_flight_jobs == 0 && !g.active_job && g.jobs.is_empty() {
                self.drain_cv.notify_all();
                if g.shutdown {
                    self.work_cv.notify_all();
                }
            }
            status
        };
        handle.set_status(status);
    }

    fn ensure_worker_started(self: &Arc<Self>) -> Result<(), String> {
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_some() {
            return Ok(());
        }
        let mgr = Arc::clone(self);
        match std::thread::Builder::new()
            .name("port-capture".into())
            .spawn(move || worker_loop(mgr))
        {
            Ok(h) => {
                *w = Some(h);
                Ok(())
            }
            Err(e) => {
                log::error!(target: "d3d", "failed to spawn port-capture worker thread: {e}");
                Err(e.to_string())
            }
        }
    }

    /// Wait until all currently accepted captures complete (without shutting down the worker).
    /// Returns `true` if drained within `timeout`, `false` if timed out.
    pub fn drain_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while g.in_flight_jobs > 0 || g.active_job || !g.jobs.is_empty() {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (ng, res) = self
                .drain_cv
                .wait_timeout(g, rem)
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
            if res.timed_out() && (g.in_flight_jobs > 0 || g.active_job || !g.jobs.is_empty()) {
                return false;
            }
        }
        true
    }

    /// Wait indefinitely until all currently accepted captures finish.
    pub fn drain(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while g.in_flight_jobs > 0 || g.active_job || !g.jobs.is_empty() {
            g = self.drain_cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Stop accepting new captures, drop any unsubmitted pending requests cleanly,
    /// wait up to `timeout` for all accepted captures to finish writing, and join
    /// the background worker thread when drained.
    ///
    /// Returns `true` if all accepted captures finished cleanly within `timeout`.
    pub fn shutdown_and_drain(&self, timeout: Duration) -> bool {
        let dropped_pending: Vec<QueuedRequest> = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.shutdown = true;
            let drained: Vec<QueuedRequest> = g.pending.drain(..).collect();
            self.pending_count.store(0, Ordering::Release);
            if !drained.is_empty() {
                g.dropped += drained.len() as u64;
                if let Some(last) = drained.last() {
                    g.last_id = last.id;
                    g.last_frame = 0;
                    g.last_status = "dropped";
                    g.last_path = last.path.clone();
                    g.last_error = "process shutting down before capture frame presented".to_string();
                }
                self.state_seq.fetch_add(1, Ordering::Release);
            }
            self.work_cv.notify_all();
            drained
        };

        for req in dropped_pending {
            log::warn!(
                target: "d3d",
                "capture #{} ({}) dropped: process shutting down before capture frame presented",
                req.id,
                req.path
            );
            req.handle.set_status(CaptureStatus::Dropped {
                reason: "process shutting down before capture frame presented".to_string(),
            });
        }

        let drained = self.drain_timeout(timeout);
        if drained {
            let handle = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(h) = handle {
                if h.thread().id() != std::thread::current().id() {
                    let _ = h.join();
                }
            }
        } else {
            let st = self.stats();
            log::warn!(
                target: "d3d",
                "capture shutdown drain timed out after {:?} ({} in-flight job(s), {} bytes remaining)",
                timeout,
                st.in_flight_jobs,
                st.in_flight_bytes,
            );
        }
        drained
    }
}

fn worker_loop(mgr: Arc<CaptureManager>) {
    #[cfg(target_vendor = "apple")]
    unsafe {
        // Keep CPU pixel conversion, zlib compression, and file I/O off latency-critical
        // P-cores while still completing promptly during gameplay and clean shutdown.
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }

    loop {
        let job = {
            let mut g = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = g.jobs.pop_front() {
                    g.active_job = true;
                    break Some(job);
                }
                if g.shutdown && g.in_flight_jobs == 0 {
                    break None;
                }
                g = mgr.work_cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(job) = job else {
            break;
        };
        objc2::rc::autoreleasepool(|_| process_job(&mgr, job));
    }
}

fn process_job(mgr: &CaptureManager, job: CaptureJob) {
    let CaptureJob {
        id,
        frame,
        width,
        height,
        bytes,
        path,
        handle,
        source,
    } = job;

    let mut pf_label: Option<MTLPixelFormat> = None;

    let rgb_result: Result<(u32, u32, Vec<u8>), String> = match source {
        CaptureSource::Metal {
            queue,
            signal_value,
            buf,
            src_keep,
            bytes_per_row,
            pixel_format,
            wait_timeout,
        } => {
            pf_label = Some(pixel_format);
            let timeout_ms = wait_timeout.as_millis().clamp(1, u64::MAX as u128) as u64;
            if !queue.timeline.wait_cpu(signal_value, timeout_ms) {
                // GPU readback has not completed yet: do NOT read `buf` or remove it from
                // residency immediately; defer release on the queue so Metal never sees a
                // use-after-free if the GPU finishes late.
                queue.defer_release(Box::new((buf, src_keep)));
                Err(format!(
                    "GPU readback timed out after {} ms waiting for timeline value {signal_value}",
                    timeout_ms
                ))
            } else {
                // GPU copy finished: release the source backbuffer and queue reference
                // immediately before pixel conversion and PNG encoding.
                drop(src_keep);
                drop(queue);
                if let Some(raw_buf) = buf.buffer() {
                    let needed = bytes_per_row.saturating_mul(height as usize);
                    if raw_buf.length() < needed {
                        Err(format!(
                            "readback buffer too small: got {} bytes, need {needed}",
                            raw_buf.length()
                        ))
                    } else {
                        let data = unsafe {
                            std::slice::from_raw_parts(
                                raw_buf.contents().as_ptr() as *const u8,
                                needed,
                            )
                        };
                        let conv = to_rgb8(
                            pixel_format,
                            data,
                            width as usize,
                            height as usize,
                            bytes_per_row,
                        );
                        // Remove buffer from residency and release GPU shared memory BEFORE
                        // zlib compression and disk I/O.
                        drop(buf);
                        conv.map(|rgb| (width, height, rgb))
                            .ok_or_else(|| format!("capture of {pixel_format:?} not supported"))
                    }
                } else {
                    Err("readback buffer missing".to_string())
                }
            }
        }
        CaptureSource::RawBytes {
            data,
            bytes_per_row,
            pixel_format,
        } => {
            pf_label = Some(pixel_format);
            to_rgb8(
                pixel_format,
                &data,
                width as usize,
                height as usize,
                bytes_per_row,
            )
            .map(|rgb| (width, height, rgb))
            .ok_or_else(|| format!("capture of {pixel_format:?} not supported"))
        }
        CaptureSource::Rgb8 { rgb } => Ok((width, height, rgb)),
        #[cfg(test)]
        CaptureSource::CustomReader(reader) => reader(),
    };

    let (out_w, out_h, outcome) = match rgb_result {
        Ok((out_w, out_h, rgb)) => match (mgr.writer)(&path, out_w, out_h, &rgb) {
            Ok(()) => {
                if let Some(pf) = pf_label {
                    log::info!(
                        target: "d3d",
                        "present #{frame}: captured back buffer ({pf:?} {out_w}x{out_h}) -> {path}"
                    );
                } else {
                    log::info!(
                        target: "d3d",
                        "present #{frame}: captured back buffer ({out_w}x{out_h}) -> {path}"
                    );
                }
                (out_w, out_h, Ok(()))
            }
            Err(e) => {
                let msg = format!("writing {path}: {e}");
                log::warn!(target: "d3d", "present #{frame}: {msg}");
                (out_w, out_h, Err(msg))
            }
        },
        Err(reason) => {
            log::warn!(target: "d3d", "present #{frame}: capture #{id} ({path}) failed: {reason}");
            (width, height, Err(reason))
        }
    };

    mgr.finish_job(id, frame, out_w, out_h, bytes, path, handle, outcome);
}

fn limits_from_env() -> CaptureLimits {
    let mut lim = CaptureLimits::default();
    if let Some(raw) = super::env_canonical_or_alias(
        "PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT",
        "AW2_PRESENT_CAPTURE_MAX_IN_FLIGHT",
    ) {
        if let Ok(n) = raw.trim().parse::<usize>() {
            let jobs = n.clamp(1, 128);
            lim.max_in_flight_jobs = jobs;
            let scaled = jobs.saturating_mul(16 << 20).min(1 << 30);
            lim.max_in_flight_bytes = lim.max_in_flight_bytes.max(scaled);
        }
    }
    lim
}

/// Process-wide capture manager singleton.
pub fn global() -> &'static Arc<CaptureManager> {
    static MGR: OnceLock<Arc<CaptureManager>> = OnceLock::new();
    MGR.get_or_init(|| CaptureManager::new(limits_from_env()))
}

/// Request an on-demand PNG capture of the next presented back buffer to `path`.
///
/// Non-blocking during `Present`. Callers that need the written file immediately
/// should call [`CaptureHandle::wait`] / [`CaptureHandle::wait_timeout`] on the
/// returned handle or [`drain`].
pub fn request_next(path: impl Into<String>) -> CaptureHandle {
    global().request_next(path)
}

/// True if an on-demand frame capture is waiting for the next present.
#[inline]
pub fn has_pending() -> bool {
    global().has_pending()
}

/// Consume the pending on-demand capture destination path, if any.
///
/// Prefer [`take_request_for_frame`] when participating in the full async
/// completion contract.
pub fn take_pending() -> Option<String> {
    let req = global().take_pending_request()?;
    let (_, path, _, _) = req.disarm();
    Some(path)
}

/// Monotonic sequence bumped whenever capture status/counters change.
#[inline]
pub fn state_seq() -> u64 {
    global().state_seq()
}

/// Snapshot process-wide capture pipeline counters and latest status.
pub fn stats() -> CaptureStats {
    global().stats()
}

/// Wait until all accepted process-wide captures finish writing (without shutting
/// down the worker thread).
pub fn drain() {
    global().drain();
}

/// Wait up to `timeout` for all accepted process-wide captures to finish writing.
pub fn drain_timeout(timeout: Duration) -> bool {
    global().drain_timeout(timeout)
}

/// Shut down the process-wide capture manager and drain all accepted captures up
/// to `timeout` (intended for clean process shutdown exit hooks).
pub fn shutdown_and_drain(timeout: Duration) -> bool {
    global().shutdown_and_drain(timeout)
}

/// Parsed `PORT_PRESENT_CAPTURE` / `PORT_PRESENT_CAPTURE_AT` schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureSchedule {
    pub base: String,
    pub ranges: Vec<RangeInclusive<u64>>,
}

impl CaptureSchedule {
    #[inline]
    pub fn matches(&self, frame: u64) -> bool {
        self.ranges.iter().any(|r| r.contains(&frame))
    }

    pub fn path_for(&self, frame: u64) -> String {
        format!("{}_{frame}.png", self.base)
    }

    pub fn path_for_suffix(&self, frame: u64, suffix: &str) -> String {
        format!("{}_{frame}_{suffix}.png", self.base)
    }
}

/// Parse a comma-separated frame list supporting single frames (`1,30,120`),
/// half-open ranges (`10..15`), and inclusive ranges (`10..=15`, `10-15`).
pub fn parse_frame_schedule(spec: &str) -> Vec<RangeInclusive<u64>> {
    let mut out = Vec::new();
    for raw in spec.split(',') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some((a, b)) = tok.split_once("..=") {
            if let (Ok(lo), Ok(hi)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                if lo <= hi {
                    out.push(lo..=hi);
                }
            }
        } else if let Some((a, b)) = tok.split_once("..") {
            if let (Ok(lo), Ok(hi)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                if lo < hi {
                    out.push(lo..=(hi - 1));
                }
            }
        } else if let Some((a, b)) = tok.split_once('-') {
            if let (Ok(lo), Ok(hi)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                if lo <= hi {
                    out.push(lo..=hi);
                }
            }
        } else if let Ok(n) = tok.parse::<u64>() {
            out.push(n..=n);
        }
    }
    out
}

fn schedule_from_env() -> Option<CaptureSchedule> {
    let base = super::env_canonical_or_alias("PORT_PRESENT_CAPTURE", "AW2_PRESENT_CAPTURE")?;
    let at = super::env_canonical_or_alias("PORT_PRESENT_CAPTURE_AT", "AW2_PRESENT_CAPTURE_AT")
        .unwrap_or_else(|| "1".into());
    let ranges = parse_frame_schedule(&at);
    Some(CaptureSchedule { base, ranges })
}

/// Configured `PORT_PRESENT_CAPTURE` / `AW2_PRESENT_CAPTURE` schedule, cached once.
pub fn schedule() -> Option<&'static CaptureSchedule> {
    static C: OnceLock<Option<CaptureSchedule>> = OnceLock::new();
    C.get_or_init(schedule_from_env).as_ref()
}

/// Fast lock-free check for whether present `frame` has either an on-demand
/// request or a scheduled `PORT_PRESENT_CAPTURE_AT` match.
#[inline]
pub fn is_due_for_frame(frame: u64) -> bool {
    if global().has_pending() {
        return true;
    }
    schedule().is_some_and(|s| s.matches(frame))
}

/// Create a scheduled capture request for an auxiliary (e.g. frame-generated)
/// image presented ahead of real present `frame`, without consuming any pending
/// on-demand capture request reserved for the real backbuffer.
pub fn take_aux_request_for_frame(frame: u64, suffix: &str) -> Option<PendingCaptureRequest> {
    let sched = schedule()?;
    if sched.matches(frame) {
        return Some(global().create_scheduled_request(sched.path_for_suffix(frame, suffix)));
    }
    None
}

/// Claim the pending on-demand request (preferred) or create a scheduled request
/// for present `frame` on the process-wide capture manager.
pub fn take_request_for_frame(frame: u64) -> Option<PendingCaptureRequest> {
    let mgr = global();
    if let Some(req) = mgr.take_pending_request() {
        return Some(req);
    }
    let sched = schedule()?;
    if sched.matches(frame) {
        return Some(mgr.create_scheduled_request(sched.path_for(frame)));
    }
    None
}

/// Submit pre-converted RGB8 pixels on the process-wide capture manager.
pub fn submit_rgb8(
    req: PendingCaptureRequest,
    frame: u64,
    width: u32,
    height: u32,
    rgb: Vec<u8>,
) -> bool {
    global().submit_rgb8(req, frame, width, height, rgb)
}

/// Bytes per pixel for supported backbuffer capture formats.
pub fn bytes_per_pixel(fmt: MTLPixelFormat) -> Option<usize> {
    match fmt {
        MTLPixelFormat::RGBA8Unorm
        | MTLPixelFormat::RGBA8Unorm_sRGB
        | MTLPixelFormat::BGRA8Unorm
        | MTLPixelFormat::BGRA8Unorm_sRGB
        | MTLPixelFormat::RGB10A2Unorm => Some(4),
        MTLPixelFormat::RGBA16Float => Some(8),
        _ => None,
    }
}

fn half(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f32;
    s * match e {
        0 => m * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Tightly packed texels (`bytes_per_row` stride) → 8-bit RGB.
pub fn to_rgb8(
    fmt: MTLPixelFormat,
    data: &[u8],
    w: usize,
    h: usize,
    bytes_per_row: usize,
) -> Option<Vec<u8>> {
    let bpp = bytes_per_pixel(fmt)?;
    let row_bytes = w.checked_mul(bpp)?;
    if bytes_per_row < row_bytes {
        return None;
    }
    if h > 0 {
        let required = bytes_per_row
            .checked_mul(h - 1)?
            .checked_add(row_bytes)?;
        if data.len() < required {
            return None;
        }
    }
    let out_len = w.checked_mul(h)?.checked_mul(3)?;
    let mut out = Vec::with_capacity(out_len);
    let q = |f: f32| (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for y in 0..h {
        let row = &data[y * bytes_per_row..];
        for x in 0..w {
            match fmt {
                MTLPixelFormat::RGB10A2Unorm => {
                    let v = u32::from_le_bytes(row[x * 4..x * 4 + 4].try_into().unwrap());
                    let r10 = v & 0x3ff;
                    let g10 = (v >> 10) & 0x3ff;
                    let b10 = (v >> 20) & 0x3ff;
                    out.extend_from_slice(&[
                        ((r10 * 255 + 511) / 1023) as u8,
                        ((g10 * 255 + 511) / 1023) as u8,
                        ((b10 * 255 + 511) / 1023) as u8,
                    ]);
                }
                MTLPixelFormat::BGRA8Unorm | MTLPixelFormat::BGRA8Unorm_sRGB => {
                    out.extend_from_slice(&[row[x * 4 + 2], row[x * 4 + 1], row[x * 4]])
                }
                MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::RGBA8Unorm_sRGB => {
                    out.extend_from_slice(&row[x * 4..x * 4 + 3])
                }
                MTLPixelFormat::RGBA16Float => {
                    let c = |i: usize| {
                        half(u16::from_le_bytes([
                            row[x * 8 + 2 * i],
                            row[x * 8 + 2 * i + 1],
                        ]))
                    };
                    out.extend_from_slice(&[q(c(0)), q(c(1)), q(c(2))]);
                }
                _ => return None,
            }
        }
    }
    Some(out)
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut c = ty.to_vec();
    c.extend_from_slice(data);
    out.extend_from_slice(&c);
    out.extend_from_slice(&crc32(&c).to_be_bytes());
}

/// LSB-first bit writer for deflate.
#[allow(dead_code)]
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

#[allow(dead_code)]
impl Bits {
    fn put(&mut self, v: u32, len: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += len;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// Huffman codes are sent MSB first.
    fn code(&mut self, c: u32, len: u32) {
        self.put(c.reverse_bits() >> (32 - len), len);
    }
    fn lit(&mut self, s: u32) {
        match s {
            0..=143 => self.code(0x30 + s, 8),
            144..=255 => self.code(0x190 + s - 144, 9),
            256..=279 => self.code(s - 256, 7),
            _ => self.code(0xC0 + s - 280, 8),
        }
    }
    /// Match of `len` (3..=258) at distance 1.
    fn run(&mut self, len: u32) {
        const BASE: [u32; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const EXTRA: [u32; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        let i = BASE.iter().rposition(|&b| b <= len).unwrap();
        self.lit(257 + i as u32);
        self.put(len - BASE[i], EXTRA[i]);
        self.code(0, 5); // distance code 0 = distance 1
    }
}

/// Single fixed-Huffman block; byte runs become distance-1 matches.
#[allow(dead_code)]
fn deflate_rle(raw: &[u8]) -> Vec<u8> {
    let mut b = Bits {
        out: Vec::new(),
        acc: 0,
        n: 0,
    };
    b.put(1, 1); // BFINAL
    b.put(1, 2); // fixed Huffman
    let mut i = 0;
    while i < raw.len() {
        let v = raw[i];
        b.lit(v as u32);
        let mut j = i + 1;
        while j < raw.len() && raw[j] == v {
            j += 1;
        }
        let mut rem = (j - i - 1) as u32;
        while rem >= 3 {
            let l = rem.min(258);
            b.run(l);
            rem -= l;
        }
        for _ in 0..rem {
            b.lit(v as u32);
        }
        i = j;
    }
    b.lit(256);
    b.put(0, 7); // flush
    b.out
}

#[link(name = "z")]
unsafe extern "C" {
    fn compress2(
        dest: *mut u8,
        dest_len: *mut std::ffi::c_ulong,
        source: *const u8,
        source_len: std::ffi::c_ulong,
        level: std::ffi::c_int,
    ) -> std::ffi::c_int;
    #[cfg(test)]
    fn uncompress(
        dest: *mut u8,
        dest_len: *mut std::ffi::c_ulong,
        source: *const u8,
        source_len: std::ffi::c_ulong,
    ) -> std::ffi::c_int;
}

/// Minimal PNG encoder (8-bit RGB, Up filter, zlib deflate).
pub fn png_rgb8(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let stride = w as usize * 3;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for y in 0..h as usize {
        let row = &rgb[y * stride..(y + 1) * stride];
        if y == 0 {
            raw.push(0);
            raw.extend_from_slice(row);
        } else {
            let prev = &rgb[(y - 1) * stride..y * stride];
            raw.push(2);
            raw.extend(row.iter().zip(prev).map(|(a, b)| a.wrapping_sub(*b)));
        }
    }
    let bound = raw.len() + (raw.len() >> 12) + (raw.len() >> 14) + (raw.len() >> 25) + 13;
    let mut z = vec![0u8; bound];
    let mut z_len = bound as std::ffi::c_ulong;
    let rc = unsafe {
        compress2(
            z.as_mut_ptr(),
            &mut z_len,
            raw.as_ptr(),
            raw.len() as std::ffi::c_ulong,
            6,
        )
    };
    if rc == 0 {
        z.truncate(z_len as usize);
    } else {
        z.clear();
        z.extend_from_slice(&[0x78, 0x01]);
        z.extend_from_slice(&deflate_rle(&raw));
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Encode `rgb` as a PNG and atomically rename it into `path` (cleaning up any
/// temporary file on write or rename failure).
pub fn write_png(path: &str, w: u32, h: u32, rgb: &[u8]) -> std::io::Result<()> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "PNG dimensions overflow"))?;
    if w == 0 || h == 0 || rgb.len() < expected {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid RGB8 buffer for {w}x{h} PNG (got {} bytes, need {expected})", rgb.len()),
        ));
    }
    let encoded = png_rgb8(w, h, &rgb[..expected]);
    if let Some(dir) = std::path::Path::new(path).parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = format!("{path}.{}.{seq}.tmp", std::process::id());
    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&encoded)?;
        f.flush()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res
}

/// Decode an 8-bit RGB PNG produced by [`png_rgb8`] back into `(width, height, rgb)`
/// for end-to-end pixel verification in tests.
#[cfg(test)]
pub(crate) fn decode_rgb8_png(png: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("missing PNG signature".into());
    }
    let mut pos = 8usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut idat = Vec::new();
    let mut saw_ihdr = false;
    let mut saw_iend = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let ty = &png[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| "chunk length overflow".to_string())?;
        if data_end + 4 > png.len() {
            return Err("truncated PNG chunk".into());
        }
        let data = &png[data_start..data_end];
        let stored_crc = u32::from_be_bytes(png[data_end..data_end + 4].try_into().unwrap());
        let computed_crc = crc32(&png[pos + 4..data_end]);
        if stored_crc != computed_crc {
            return Err(format!("PNG chunk {ty:?} CRC mismatch"));
        }
        match ty {
            b"IHDR" => {
                if data.len() != 13 {
                    return Err("bad IHDR length".into());
                }
                w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                if data[8] != 8 || data[9] != 2 {
                    return Err(format!("unsupported PNG depth={} color={}", data[8], data[9]));
                }
                saw_ihdr = true;
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        pos = data_end + 4;
    }
    if !saw_ihdr || !saw_iend || w == 0 || h == 0 {
        return Err("incomplete PNG".into());
    }
    let stride = (w as usize) * 3;
    let raw_len = (stride + 1) * (h as usize);
    let mut raw = vec![0u8; raw_len];
    let mut dest_len = raw_len as std::ffi::c_ulong;
    let rc = unsafe {
        uncompress(
            raw.as_mut_ptr(),
            &mut dest_len,
            idat.as_ptr(),
            idat.len() as std::ffi::c_ulong,
        )
    };
    if rc != 0 || dest_len as usize != raw_len {
        return Err(format!("zlib uncompress failed (rc={rc}, len={dest_len}/{raw_len})"));
    }
    let mut rgb = vec![0u8; stride * (h as usize)];
    for y in 0..(h as usize) {
        let filter = raw[y * (stride + 1)];
        let src = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        match filter {
            0 => rgb[y * stride..(y + 1) * stride].copy_from_slice(src),
            2 => {
                for x in 0..stride {
                    let up = if y == 0 { 0 } else { rgb[(y - 1) * stride + x] };
                    rgb[y * stride + x] = src[x].wrapping_add(up);
                }
            }
            _ => return Err(format!("unsupported PNG filter {filter}")),
        }
    }
    Ok((w, h, rgb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    std::thread_local! {
        pub(super) static FINISH_BEFORE_SUBMIT_RETURNS: std::cell::Cell<Option<CaptureHandle>> =
            const { std::cell::Cell::new(None) };
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(prefix: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "d3d12_capture_{prefix}_{}_{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn crc_and_png_roundtrip_decode() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        let input = vec![255, 0, 0, 0, 255, 0, 10, 20, 30, 40, 50, 60];
        let p = png_rgb8(2, 2, &input);
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        let (w, h, decoded) = decode_rgb8_png(&p).expect("decode PNG");
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, input);
    }

    /// `AW2_PNG_SELFTEST=<path>` writes a test image for checking with an
    /// external decoder.
    #[test]
    fn png_selftest_file() {
        let Ok(path) = std::env::var("AW2_PNG_SELFTEST") else {
            return;
        };
        let (w, h) = (300usize, 200usize);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let p = &mut rgb[(y * w + x) * 3..][..3];
                p.copy_from_slice(&if y < 100 {
                    [10, 20, 30]
                } else {
                    [x as u8, y as u8, (x ^ y) as u8]
                });
            }
        }
        write_png(&path, w as u32, h as u32, &rgb).unwrap();
    }

    #[test]
    fn rgb10a2_conversion_and_bounds_check() {
        let v: u32 = 0x3ff | (0x200 << 10) | (0 << 20) | (3 << 30);
        let rgb = to_rgb8(MTLPixelFormat::RGB10A2Unorm, &v.to_le_bytes(), 1, 1, 4).unwrap();
        assert_eq!(rgb, vec![255, 128, 0]);
        // Truncated buffer or unsupported format must fail cleanly instead of panicking.
        assert!(to_rgb8(MTLPixelFormat::RGBA8Unorm, &[1, 2], 1, 1, 4).is_none());
        assert!(to_rgb8(MTLPixelFormat::R8Unorm, &[1, 2, 3, 4], 1, 1, 4).is_none());
    }

    #[test]
    fn frame_schedule_parses_indices_ranges_and_canonical_env_precedence() {
        let ranges = parse_frame_schedule("1, 30, 100..103, 200..=202, 300-301, bad, 50..40");
        let sched = CaptureSchedule {
            base: "out/f".into(),
            ranges,
        };
        assert!(sched.matches(1));
        assert!(!sched.matches(2));
        assert!(sched.matches(30));
        assert!(sched.matches(100));
        assert!(sched.matches(102));
        assert!(!sched.matches(103));
        assert!(sched.matches(200));
        assert!(sched.matches(202));
        assert!(!sched.matches(203));
        assert!(sched.matches(300));
        assert!(sched.matches(301));
        assert!(!sched.matches(302));
        assert_eq!(sched.path_for(30), "out/f_30.png");

        let _lock = super::super::env_test_lock();
        let prev = (
            std::env::var_os("PORT_PRESENT_CAPTURE"),
            std::env::var_os("AW2_PRESENT_CAPTURE"),
            std::env::var_os("PORT_PRESENT_CAPTURE_AT"),
            std::env::var_os("AW2_PRESENT_CAPTURE_AT"),
        );
        struct Restore(
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
        );
        impl Drop for Restore {
            fn drop(&mut self) {
                for (k, v) in [
                    ("PORT_PRESENT_CAPTURE", &self.0),
                    ("AW2_PRESENT_CAPTURE", &self.1),
                    ("PORT_PRESENT_CAPTURE_AT", &self.2),
                    ("AW2_PRESENT_CAPTURE_AT", &self.3),
                ] {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
        let _restore = Restore(prev.0, prev.1, prev.2, prev.3);

        std::env::remove_var("PORT_PRESENT_CAPTURE");
        std::env::remove_var("AW2_PRESENT_CAPTURE");
        std::env::remove_var("PORT_PRESENT_CAPTURE_AT");
        std::env::remove_var("AW2_PRESENT_CAPTURE_AT");
        assert!(schedule_from_env().is_none());

        std::env::set_var("AW2_PRESENT_CAPTURE", "legacy/cap");
        std::env::set_var("AW2_PRESENT_CAPTURE_AT", "5,10..12");
        let s1 = schedule_from_env().unwrap();
        assert_eq!(s1.base, "legacy/cap");
        assert!(s1.matches(5) && s1.matches(10) && s1.matches(11) && !s1.matches(12));

        std::env::set_var("PORT_PRESENT_CAPTURE", "canon/cap");
        std::env::set_var("PORT_PRESENT_CAPTURE_AT", "7");
        let s2 = schedule_from_env().unwrap();
        assert_eq!(s2.base, "canon/cap");
        assert!(s2.matches(7) && !s2.matches(5));

        let prev_m = (
            std::env::var_os("PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT"),
            std::env::var_os("AW2_PRESENT_CAPTURE_MAX_IN_FLIGHT"),
        );
        struct RestoreM(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for RestoreM {
            fn drop(&mut self) {
                for (k, v) in [
                    ("PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT", &self.0),
                    ("AW2_PRESENT_CAPTURE_MAX_IN_FLIGHT", &self.1),
                ] {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
        let _rm = RestoreM(prev_m.0, prev_m.1);
        std::env::remove_var("PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT");
        std::env::remove_var("AW2_PRESENT_CAPTURE_MAX_IN_FLIGHT");
        let def = limits_from_env();
        assert_eq!(def.max_in_flight_jobs, DEFAULT_MAX_IN_FLIGHT_JOBS);
        #[cfg(not(target_os = "ios"))]
        assert!(def.max_in_flight_jobs >= 16);
        std::env::set_var("PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT", "32");
        let big = limits_from_env();
        assert_eq!(big.max_in_flight_jobs, 32);
        assert_eq!(big.max_in_flight_bytes, 32 * (16 << 20));
        std::env::set_var("PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT", "999");
        let capped = limits_from_env();
        assert_eq!(capped.max_in_flight_jobs, 128);
        assert_eq!(capped.max_in_flight_bytes, 1 << 30);
    }

    #[test]
    fn worker_finishing_before_submit_returns_keeps_its_terminal_status() {
        let dir = TempDir::new("finish_before_submit");
        let mgr = CaptureManager::new(CaptureLimits::default());
        let timeout = Duration::from_secs(5);
        let mut handles = Vec::new();
        // The first write succeeds. The second targets a directory so the writer fails.
        for (frame, path) in [(1, dir.path().join("ok.png")), (2, dir.path().to_owned())] {
            let handle = mgr.request_next(path.to_string_lossy().into_owned());
            let req = mgr.take_pending_request().unwrap();
            FINISH_BEFORE_SUBMIT_RETURNS.set(Some(handle.clone()));
            assert!(mgr.submit_rgb8(req, frame, 1, 1, vec![1, 2, 3]));
            handles.push(handle);
        }
        assert!(mgr.shutdown_and_drain(timeout));
        assert!(matches!(
            handles[0].wait_timeout(Duration::ZERO),
            Some(CaptureStatus::Completed { frame: 1, .. })
        ));
        assert!(matches!(
            handles[1].wait_timeout(Duration::ZERO),
            Some(CaptureStatus::Failed { frame: Some(2), .. })
        ));
        for handle in handles {
            assert_eq!(handle.wait(), handle.status());
        }
    }

    #[test]
    fn repeated_requests_slow_writer_and_bounded_drops_never_block_caller() {
        let dir = TempDir::new("slow_writer");
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_w = Arc::clone(&gate);

        let writer: Arc<PngWriterFn> = Arc::new(move |path, w, h, rgb| {
            let _ = entered_tx.send(path.to_string());
            let (lock, cv) = &*gate_w;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            write_png(path, w, h, rgb)
        });

        let limits = CaptureLimits {
            max_pending_requests: 2,
            max_in_flight_jobs: 2,
            max_in_flight_bytes: 32, // 2x2 RGBA8 = 16 bytes -> fits at most 2 jobs
        };
        let mgr = CaptureManager::with_options(limits, Duration::from_secs(2), writer);

        // 1. Pending queue bound: 2 accepted, 3rd dropped immediately without clobbering 1 & 2.
        let p1 = dir.path().join("f1.png").to_string_lossy().into_owned();
        let p2 = dir.path().join("f2.png").to_string_lossy().into_owned();
        let p_drop_pending = dir.path().join("f_drop_pending.png").to_string_lossy().into_owned();
        let h1 = mgr.request_next(p1.clone());
        let h2 = mgr.request_next(p2.clone());
        let h_drop_pending = mgr.request_next(p_drop_pending.clone());
        assert_eq!(h1.status(), CaptureStatus::Pending);
        assert_eq!(h2.status(), CaptureStatus::Pending);
        assert!(matches!(h_drop_pending.status(), CaptureStatus::Dropped { .. }));
        assert_eq!(mgr.stats().dropped, 1);

        // 2. Submit f1 (red) and f2 (green) while writer is blocked.
        let req1 = mgr.take_pending_request().expect("req1");
        let req2 = mgr.take_pending_request().expect("req2");
        assert!(mgr.take_pending_request().is_none());

        let red_rgba = [255u8, 0, 0, 255].repeat(4);
        let green_rgba = [0u8, 255, 0, 255].repeat(4);
        let blue_rgba = [0u8, 0, 255, 255].repeat(4);

        let t0 = Instant::now();
        assert!(mgr.submit_raw_bytes(req1, 1, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, red_rgba));
        assert!(mgr.submit_raw_bytes(req2, 2, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, green_rgba));
        assert!(t0.elapsed() < Duration::from_millis(50), "submit must not block on slow writer");

        // Wait until worker is actively blocked inside writer for f1.
        let entered = entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker entered writer for f1");
        assert_eq!(entered, p1);

        // 3. In-flight queue is full (2/2 jobs, 32/32 bytes): 3rd submission drops immediately.
        let p3 = dir.path().join("f3_drop.png").to_string_lossy().into_owned();
        let h3 = mgr.request_next(p3.clone());
        let req3 = mgr.take_pending_request().expect("req3");
        let t_drop = Instant::now();
        assert!(!mgr.submit_raw_bytes(req3, 3, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, blue_rgba.clone()));
        assert!(t_drop.elapsed() < Duration::from_millis(50));
        assert!(matches!(h3.wait_timeout(Duration::from_millis(100)), Some(CaptureStatus::Dropped { .. })));
        assert_eq!(mgr.stats().dropped, 2);

        // 4. Release the slow writer and verify f1 and f2 complete with exact pixels.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            h1.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed {
                frame: 1,
                width: 2,
                height: 2,
                path: p1.clone()
            })
        );
        assert_eq!(
            h2.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed {
                frame: 2,
                width: 2,
                height: 2,
                path: p2.clone()
            })
        );
        assert!(mgr.drain_timeout(Duration::from_secs(2)));

        let (w1, ht1, px1) = decode_rgb8_png(&std::fs::read(&p1).unwrap()).unwrap();
        assert_eq!((w1, ht1), (2, 2));
        assert_eq!(px1, [255, 0, 0].repeat(4));

        let (w2, ht2, px2) = decode_rgb8_png(&std::fs::read(&p2).unwrap()).unwrap();
        assert_eq!((w2, ht2), (2, 2));
        assert_eq!(px2, [0, 255, 0].repeat(4));

        // 5. After drain, capacity is restored: new capture (blue) succeeds cleanly.
        let p4 = dir.path().join("f4_ok.png").to_string_lossy().into_owned();
        let h4 = mgr.request_next(p4.clone());
        let req4 = mgr.take_pending_request().expect("req4");
        assert!(mgr.submit_raw_bytes(req4, 4, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, blue_rgba));
        assert!(matches!(
            h4.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed { frame: 4, .. })
        ));
        let (_, _, px4) = decode_rgb8_png(&std::fs::read(&p4).unwrap()).unwrap();
        assert_eq!(px4, [0, 0, 255].repeat(4));

        let st = mgr.stats();
        assert_eq!(st.in_flight_jobs, 0);
        assert_eq!(st.in_flight_bytes, 0);
        assert_eq!(st.accepted, 3);
        assert_eq!(st.completed, 3);
        assert_eq!(st.dropped, 2);
        assert_eq!(st.failed, 0);
        assert!(mgr.shutdown_and_drain(Duration::from_secs(2)));
    }

    #[test]
    fn byte_limit_drops_oversized_and_excess_memory_captures() {
        let dir = TempDir::new("byte_limit");
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_w = Arc::clone(&gate);
        let writer: Arc<PngWriterFn> = Arc::new(move |path, w, h, rgb| {
            let _ = entered_tx.send(());
            let (lock, cv) = &*gate_w;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            write_png(path, w, h, rgb)
        });
        let mgr = CaptureManager::with_options(
            CaptureLimits {
                max_pending_requests: 8,
                max_in_flight_jobs: 8,
                max_in_flight_bytes: 20, // enough for one 2x2 RGBA8 (16 B), not two (32 B)
            },
            Duration::from_secs(2),
            writer,
        );

        // Oversized single frame (3x2 RGBA8 = 24 B > 20 B) drops cleanly.
        let h_big = mgr.request_next(dir.path().join("big.png").to_string_lossy().into_owned());
        let req_big = mgr.take_pending_request().unwrap();
        assert!(!mgr.submit_raw_bytes(req_big, 1, 3, 2, 12, MTLPixelFormat::RGBA8Unorm, vec![0; 24]));
        assert!(matches!(h_big.status(), CaptureStatus::Dropped { .. }));

        // First 16 B capture accepted; second 16 B capture exceeds 20 B budget and drops.
        let h1 = mgr.request_next(dir.path().join("ok1.png").to_string_lossy().into_owned());
        let req1 = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_raw_bytes(req1, 2, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, vec![128; 16]));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let h2 = mgr.request_next(dir.path().join("drop2.png").to_string_lossy().into_owned());
        let req2 = mgr.take_pending_request().unwrap();
        assert!(!mgr.submit_raw_bytes(req2, 3, 2, 2, 8, MTLPixelFormat::RGBA8Unorm, vec![64; 16]));
        assert!(matches!(h2.status(), CaptureStatus::Dropped { .. }));

        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(matches!(h1.wait_timeout(Duration::from_secs(2)), Some(CaptureStatus::Completed { .. })));
        assert!(mgr.shutdown_and_drain(Duration::from_secs(2)));
    }

    #[test]
    fn shutdown_drains_accepted_captures_and_drops_unsubmitted_pending_requests() {
        let dir = TempDir::new("shutdown");
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let writer: Arc<PngWriterFn> = Arc::new(move |path, w, h, rgb| {
            let _ = entered_tx.send(());
            std::thread::sleep(Duration::from_millis(80));
            write_png(path, w, h, rgb)
        });
        let mgr = CaptureManager::with_options(
            CaptureLimits::default(),
            Duration::from_secs(2),
            writer,
        );

        let p_acc = dir.path().join("accepted.png").to_string_lossy().into_owned();
        let h_acc = mgr.request_next(p_acc.clone());
        let req_acc = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_rgb8(req_acc, 10, 2, 2, [12, 34, 56].repeat(4)));

        // Also queue an unsubmitted pending request (no subsequent Present before shutdown).
        let h_unsub = mgr.request_next(dir.path().join("never_presented.png").to_string_lossy().into_owned());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Clean shutdown must wait for `accepted.png` to finish writing and unblock `h_unsub`.
        assert!(mgr.shutdown_and_drain(Duration::from_secs(5)));
        assert!(std::path::Path::new(&p_acc).is_file(), "accepted capture must finish on clean shutdown");
        let (_, _, px) = decode_rgb8_png(&std::fs::read(&p_acc).unwrap()).unwrap();
        assert_eq!(px, [12, 34, 56].repeat(4));
        assert!(matches!(h_acc.status(), CaptureStatus::Completed { frame: 10, .. }));
        assert!(matches!(h_unsub.status(), CaptureStatus::Dropped { .. }));

        // Requests after shutdown are rejected immediately.
        let h_after = mgr.request_next(dir.path().join("after.png").to_string_lossy().into_owned());
        assert!(matches!(h_after.status(), CaptureStatus::Dropped { .. }));
    }

    #[test]
    fn read_failure_and_write_failure_report_errors_clean_up_and_keep_worker_healthy() {
        let dir = TempDir::new("rw_fail");
        let mgr = CaptureManager::new(CaptureLimits::default());

        // 1. Read failure via custom reader error.
        let h_read_err = mgr.request_next(dir.path().join("read_err.png").to_string_lossy().into_owned());
        let req = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_custom_reader(
            req,
            1,
            2,
            2,
            16,
            Box::new(|| Err("simulated GPU readback fault".to_string())),
        ));
        match h_read_err.wait_timeout(Duration::from_secs(5)) {
            Some(CaptureStatus::Failed { frame: Some(1), reason }) => {
                assert!(reason.contains("simulated GPU readback fault"), "got {reason}");
            }
            other => panic!("expected Failed on read error, got {other:?}"),
        }

        // 2. Unsupported pixel format failure.
        let h_fmt_err = mgr.request_next(dir.path().join("fmt_err.png").to_string_lossy().into_owned());
        let req = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_raw_bytes(req, 2, 2, 2, 4, MTLPixelFormat::R8Unorm, vec![0; 8]));
        assert!(matches!(
            h_fmt_err.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Failed { frame: Some(2), .. })
        ));

        // 3. Write failure: target path is an existing directory (atomic rename must fail and clean .tmp).
        let blocked_dir = dir.path().join("is_a_directory.png");
        std::fs::create_dir_all(&blocked_dir).unwrap();
        let h_write_err = mgr.request_next(blocked_dir.to_string_lossy().into_owned());
        let req = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_rgb8(req, 3, 2, 2, [9, 8, 7].repeat(4)));
        assert!(matches!(
            h_write_err.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Failed { frame: Some(3), .. })
        ));
        // Confirm no lingering .tmp file was left behind in `dir`.
        let leftover_tmps: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "write failure leaked temp files: {leftover_tmps:?}");

        // 4. Subsequent valid capture still succeeds cleanly and accounts zero leaked budget.
        let ok_path = dir.path().join("recovered.png").to_string_lossy().into_owned();
        let h_ok = mgr.request_next(ok_path.clone());
        let req = mgr.take_pending_request().unwrap();
        assert!(mgr.submit_rgb8(req, 4, 2, 2, [11, 22, 33].repeat(4)));
        assert!(matches!(
            h_ok.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed { frame: 4, .. })
        ));
        let (_, _, px) = decode_rgb8_png(&std::fs::read(&ok_path).unwrap()).unwrap();
        assert_eq!(px, [11, 22, 33].repeat(4));

        let st = mgr.stats();
        assert_eq!(st.in_flight_jobs, 0);
        assert_eq!(st.in_flight_bytes, 0);
        assert_eq!(st.failed, 3);
        assert_eq!(st.completed, 1);
        assert!(mgr.shutdown_and_drain(Duration::from_secs(2)));
    }
}
