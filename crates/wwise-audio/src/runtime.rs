//! Realtime Wwise 2022.1 SoundEngine runtime (`docs/AUDIO.md` §7 & §8 Milestone A8).
//!
//! [`NativeSoundEngine`] wraps [`Project`] + [`RendererState`] behind a thread-safe
//! command queue, bank manager, external source resolver, callback dispatcher,
//! output sink, and `AW2AKT01` trace replayer:
//!
//! * **Command Queue**: game threads call `post_event`, `set_rtpc_value`,
//!   `set_position`, `set_state`, `set_switch`, `execute_action_on_event`,
//!   `seek_on_event`, `stop_playing_id`, etc. without blocking on DSP; commands
//!   are drained in FIFO order at the start of [`NativeSoundEngine::render_audio`].
//! * **RTPC Ramping**: `SetRTPCValue(..., transition_ms, curve)` interpolates
//!   smoothly across audio frames using Wwise's exact curve evaluator
//!   (`engine::math::eval_curve_segment`).
//! * **Callbacks**: `AK_EndOfEvent` (`0x0001`), `AK_Duration` (`0x0008`), and
//!   `AK_MusicSync*` (`0x0100..=0x4000`) are synthesized with the exact Win64
//!   `AkEventCallbackInfo` (`0x18` bytes), `AkDurationCallbackInfo` (`0x30` bytes),
//!   and `AkMusicSyncCallbackInfo` (`0x48` bytes) layouts verified from Remedy's
//!   callback handlers (`0x1424c1620`, `0x1424c1500`), and can be delivered to
//!   either Win64 guest function pointers or native Rust closures.
//! * **External Sources**: `AkExternalSourceInfo` entries passed to `PostEvent`
//!   resolve dialogue `.wem` media by memory pointer, host file path, VFS path
//!   (`data_pc/audio/dialogue/script/locale/en/...`), or file ID.

mod api;
mod callbacks;
mod commands;
#[cfg(test)]
mod tests;
mod trace;

pub use callbacks::{
    AkDurationCallbackInfo, AkEventCallbackInfo, AkMusicSyncCallbackInfo, AkSegmentInfo, CallbackEvent,
    CallbackPayload, EventCallbackTarget, GlobalCallbackTarget, Win64EventCallback, Win64GlobalCallback,
};
pub use commands::parse_ak_world_transform;
pub use trace::TraceReplayReport;

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::bnk::hirc::{prop, ActionKind, HircBody};
use crate::data::AudioDataSource;
use crate::engine::math::{FRAME, RATE};
use crate::engine::params::GameState;
use crate::engine::project::{MediaSource, Project};
use crate::engine::render::{
    load_wem_media, normalize_external_path, ExternalSourceDesc, MediaAsset, RenderOptions, RendererState,
};
use crate::fnv1_32_lower;
use callbacks::{
    collect_duration_callbacks, collect_end_of_event_callbacks, collect_music_sync_callbacks, GlobalCallbackEntry,
    PlayingTracker,
};
use commands::{drain_commands, step_rtpc_ramps, Command, RtpcRamp, RtpcTarget};

// ---------------------------------------------------------------------------
// AKRESULT & AkCallbackType Constants
// ---------------------------------------------------------------------------

pub const AK_NOT_IMPLEMENTED: i32 = 0;
pub const AK_SUCCESS: i32 = 1;
pub const AK_FAIL: i32 = 2;
pub const AK_INVALID_PARAMETER: i32 = 31;
pub const AK_UNKNOWN_BANK_ID: i32 = 54;
pub const AK_BANK_READ_ERROR: i32 = 56;
pub const AK_FILE_NOT_FOUND: i32 = 66;
pub const AK_NOT_INITIALIZED: i32 = 102;

pub const AK_END_OF_EVENT: u32 = 0x0001;
pub const AK_END_OF_DYNAMIC_SEQUENCE_ITEM: u32 = 0x0002;
pub const AK_MARKER: u32 = 0x0004;
pub const AK_DURATION: u32 = 0x0008;
pub const AK_SPEAKER_VOLUME_MATRIX: u32 = 0x0010;
pub const AK_STARVATION: u32 = 0x0020;
pub const AK_MUSIC_PLAYLIST_SELECT: u32 = 0x0040;
pub const AK_MUSIC_PLAY_STARTED: u32 = 0x0080;
pub const AK_MUSIC_SYNC_BEAT: u32 = 0x0100;
pub const AK_MUSIC_SYNC_BAR: u32 = 0x0200;
pub const AK_MUSIC_SYNC_ENTRY: u32 = 0x0400;
pub const AK_MUSIC_SYNC_EXIT: u32 = 0x0800;
pub const AK_MUSIC_SYNC_GRID: u32 = 0x1000;
pub const AK_MUSIC_SYNC_USER_CUE: u32 = 0x2000;
pub const AK_MUSIC_SYNC_POINT: u32 = 0x4000;
pub const AK_MUSIC_SYNC_ALL: u32 = 0x7f00;
pub const AK_MIDI_EVENT: u32 = 0x10000;
pub const AK_CALLBACK_BITS: u32 = 0xfffff;
pub const AK_ENABLE_GET_SOURCE_PLAY_POSITION: u32 = 0x100000;
pub const AK_ENABLE_GET_MUSIC_PLAY_POSITION: u32 = 0x200000;
pub const AK_ENABLE_GET_SOURCE_STREAM_BUFFERING: u32 = 0x400000;

/// `AkGlobalCallbackLocation_BeginRender` (`1 << 4`).
pub const LOC_BEGIN_RENDER: u32 = 0x10;
/// `AkGlobalCallbackLocation_EndRender` (`1 << 5`).
pub const LOC_END_RENDER: u32 = 0x20;

// ---------------------------------------------------------------------------
// Audio Sink Trait
// ---------------------------------------------------------------------------

/// Consumer of interleaved float32 output frames produced by [`NativeSoundEngine::render_audio`].
pub trait AudioSink: Send + Sync {
    fn push_samples(&self, samples: &[f32], channels: usize, sample_rate: u32);
}

/// Maximum number of recent [`CallbackEvent`]s retained in [`NativeSoundEngine::callback_history`].
pub const MAX_CALLBACK_HISTORY: usize = 1024;

const MAX_EXT_PCM_CACHE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ExtPcmKey {
    HostFile {
        path: String,
        len: u64,
        modified: Option<std::time::SystemTime>,
    },
    Vfs(String),
}

#[derive(Default)]
struct ExtPcmCache {
    order: VecDeque<ExtPcmKey>,
    entries: HashMap<ExtPcmKey, MediaAsset>,
}

impl ExtPcmCache {
    fn get(&self, key: &ExtPcmKey) -> Option<MediaAsset> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: ExtPcmKey, pcm: MediaAsset) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.entries.entry(key.clone()) {
            e.insert(pcm);
            return;
        }
        if self.order.len() >= MAX_EXT_PCM_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, pcm);
    }
}

enum PendingMediaDecode {
    Bytes(u32, Vec<u8>),
    Stream(u32, String),
}

struct CaptureState {
    path: PathBuf,
    samples: Vec<f32>,
}

struct EngineInner {
    project: Project,
    renderer: RendererState,
    commands: VecDeque<Command>,
    rtpc_ramps: HashMap<(u32, RtpcTarget), RtpcRamp>,
    playing: HashMap<u32, PlayingTracker>,
    global_callbacks: Vec<GlobalCallbackEntry>,
    callback_history: VecDeque<CallbackEvent>,
    callbacks_fired_total: usize,
    sink: Option<Arc<dyn AudioSink>>,
    capture: Option<CaptureState>,
    language: String,
    panning_rule: i32,
    #[allow(dead_code)]
    output_volume: f32,
}

// ---------------------------------------------------------------------------
// NativeSoundEngine
// ---------------------------------------------------------------------------

/// Thread-safe Wwise 2022.1 SoundEngine replacement.
pub struct NativeSoundEngine {
    inner: Mutex<EngineInner>,
    /// Immutable copy of the audio data source so `post_event` and `render_audio` can read and
    /// decode `.wem` media outside `inner`.
    game: Option<Arc<dyn AudioDataSource>>,
    /// Bounded decoded-PCM cache for external sources (never acquired while holding `inner`).
    ext_pcm_cache: Mutex<ExtPcmCache>,
    initialized: AtomicBool,
    music_initialized: AtomicBool,
    next_playing_id: AtomicU32,
    frames_rendered: AtomicU32,
}

impl Default for NativeSoundEngine {
    fn default() -> Self {
        Self::new(RenderOptions {
            bus_fx: true,
            ..RenderOptions::default()
        })
    }
}

impl NativeSoundEngine {
    /// Construct a new `NativeSoundEngine` with the given [`RenderOptions`], attaching
    /// the default audio data source if one is enabled/available.
    pub fn new(opts: RenderOptions) -> Self {
        Self::with_source(opts, crate::data::default_source())
    }

    /// Construct a new `NativeSoundEngine` backed by an explicit [`crate::data::AudioDataSource`].
    pub fn with_source(opts: RenderOptions, game: Option<Arc<dyn crate::data::AudioDataSource>>) -> Self {
        let project = Project::new(game.clone());
        let gs = GameState::default();
        let renderer = RendererState::new(gs, opts);
        Self {
            inner: Mutex::new(EngineInner {
                project,
                renderer,
                commands: VecDeque::new(),
                rtpc_ramps: HashMap::new(),
                playing: HashMap::new(),
                global_callbacks: Vec::new(),
                callback_history: VecDeque::new(),
                callbacks_fired_total: 0,
                sink: None,
                capture: None,
                language: "en(US)".to_string(),
                panning_rule: 0,
                output_volume: 1.0,
            }),
            game,
            ext_pcm_cache: Mutex::new(ExtPcmCache::default()),
            initialized: AtomicBool::new(true),
            music_initialized: AtomicBool::new(false),
            next_playing_id: AtomicU32::new(1),
            frames_rendered: AtomicU32::new(0),
        }
    }

    // --- Lifecycle ---

    pub fn init(&self) -> i32 {
        self.initialized.store(true, Ordering::Release);
        AK_SUCCESS
    }

    pub fn term(&self) {
        let _ = self.stop_output_capture();
        let mut g = self.inner.lock().unwrap();
        g.commands.clear();
        g.playing.clear();
        g.rtpc_ramps.clear();
        self.initialized.store(false, Ordering::Release);
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized.load(Ordering::Acquire)
    }

    pub fn music_init(&self) -> i32 {
        self.music_initialized.store(true, Ordering::Release);
        AK_SUCCESS
    }

    pub fn music_term(&self) {
        self.music_initialized.store(false, Ordering::Release);
    }

    pub fn frames_rendered(&self) -> u32 {
        self.frames_rendered.load(Ordering::Relaxed)
    }

    pub fn sample_tick(&self) -> u64 {
        self.frames_rendered() as u64 * FRAME as u64
    }

    pub fn set_random_seed(&self, seed: u32) {
        let mut g = self.inner.lock().unwrap();
        let EngineInner { project, renderer, .. } = &mut *g;
        renderer.with_project(project, |r| r.set_random_seed(seed));
    }

    pub fn set_output_sink(&self, sink: Option<Arc<dyn AudioSink>>) {
        self.inner.lock().unwrap().sink = sink;
    }

    pub fn has_output_sink(&self) -> bool {
        self.inner.lock().unwrap().sink.is_some()
    }

    pub fn get_id_from_string(&self, name: &str) -> u32 {
        fnv1_32_lower(name)
    }

    pub fn set_current_language(&self, lang: &str) -> i32 {
        let mut g = self.inner.lock().unwrap();
        g.language = lang.to_string();
        AK_SUCCESS
    }

    pub fn current_language(&self) -> String {
        self.inner.lock().unwrap().language.clone()
    }

    pub fn set_panning_rule(&self, rule: i32, _output_id: u64) -> i32 {
        self.inner.lock().unwrap().panning_rule = rule;
        AK_SUCCESS
    }

    pub fn panning_rule(&self, _output_id: u64) -> i32 {
        self.inner.lock().unwrap().panning_rule
    }

    pub fn set_output_volume(&self, _output_id: u64, volume: f32) -> i32 {
        self.inner.lock().unwrap().output_volume = volume;
        AK_SUCCESS
    }

    // --- Bank Management ---

    /// Load a SoundBank from raw bytes (`LoadBankMemoryCopy` / `LoadBankMemoryView`).
    /// Returns the bank's `dwSoundBankID` from its `BKHD` header.
    pub fn load_bank_bytes(&self, label: impl Into<String>, bytes: Vec<u8>) -> Result<u32, String> {
        let mut g = self.inner.lock().unwrap();
        let bi = g.project.load_bank_bytes(label.into(), bytes)?;
        let bank_id = g.project.banks[bi].id;
        let EngineInner { project, renderer, .. } = &mut *g;
        renderer.with_project(project, |r| {
            r.invalidate_bus_order();
        });
        Ok(bank_id)
    }

    /// Load a SoundBank by name or host/VFS path.
    pub fn load_bank_name(&self, spec: &str) -> Result<u32, String> {
        let mut g = self.inner.lock().unwrap();
        let id = g.project.load_bank_with_id(spec)?;
        let EngineInner { project, renderer, .. } = &mut *g;
        renderer.with_project(project, |r| {
            r.invalidate_bus_order();
        });
        Ok(id)
    }

    /// Unload a previously loaded SoundBank by its `dwSoundBankID`.
    pub fn unload_bank(&self, bank_id: u32) -> bool {
        let mut g = self.inner.lock().unwrap();
        let unloaded = g.project.unload_bank(bank_id);
        if unloaded {
            let EngineInner { project, renderer, .. } = &mut *g;
            renderer.with_project(project, |r| {
                r.invalidate_bus_order();
            });
        }
        unloaded
    }

    /// Unload all banks (`AK::SoundEngine::ClearBanks`).
    pub fn clear_banks(&self) -> i32 {
        let mut g = self.inner.lock().unwrap();
        let bank_ids: Vec<u32> = g.project.banks.iter().map(|b| b.id).collect();
        for id in bank_ids {
            let _ = g.project.unload_bank(id);
        }
        let EngineInner { project, renderer, .. } = &mut *g;
        renderer.with_project(project, |r| {
            r.invalidate_bus_order();
        });
        AK_SUCCESS
    }

    // --- Output Capture ---

    pub fn start_output_capture(&self, path: impl AsRef<Path>) -> i32 {
        let mut g = self.inner.lock().unwrap();
        g.capture = Some(CaptureState {
            path: path.as_ref().to_path_buf(),
            samples: Vec::new(),
        });
        AK_SUCCESS
    }

    pub fn stop_output_capture(&self) -> Result<(), String> {
        let (cap, channels, sample_rate) = {
            let mut g = self.inner.lock().unwrap();
            let ch = g.renderer.opts.out_channels as u16;
            let sr = RATE;
            (g.capture.take(), ch, sr)
        };
        let Some(cap) = cap else {
            return Ok(());
        };
        if let Some(parent) = cap.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let f16 = File::create(&cap.path).map_err(|e| format!("{}: {e}", cap.path.display()))?;
        crate::wav::write_wav(BufWriter::new(f16), channels, sample_rate, &cap.samples, false)
            .map_err(|e| format!("{}: {e}", cap.path.display()))?;
        let f32_path = cap.path.with_extension("f32.wav");
        let ff32 = File::create(&f32_path).map_err(|e| format!("{}: {e}", f32_path.display()))?;
        crate::wav::write_wav(BufWriter::new(ff32), channels, sample_rate, &cap.samples, true)
            .map_err(|e| format!("{}: {e}", f32_path.display()))?;
        Ok(())
    }

    // --- Global Callbacks ---

    pub fn register_global_callback_rust(
        &self,
        location_mask: u32,
        cookie: u64,
        cb: Arc<dyn Fn(u32, u64) + Send + Sync>,
    ) -> i32 {
        self.inner.lock().unwrap().global_callbacks.push(GlobalCallbackEntry {
            callback: GlobalCallbackTarget::Rust(cb),
            location_mask,
            cookie,
        });
        AK_SUCCESS
    }

    pub fn register_global_callback_win64(
        &self,
        cb: Win64GlobalCallback,
        location_mask: u32,
        cookie: u64,
    ) -> i32 {
        self.inner.lock().unwrap().global_callbacks.push(GlobalCallbackEntry {
            callback: GlobalCallbackTarget::Win64(cb),
            location_mask,
            cookie,
        });
        AK_SUCCESS
    }

    pub fn unregister_global_callback_win64(&self, cb: Win64GlobalCallback, location_mask: u32) -> i32 {
        let mut g = self.inner.lock().unwrap();
        let target = cb as usize;
        for entry in &mut g.global_callbacks {
            if let GlobalCallbackTarget::Win64(f) = entry.callback {
                if f as usize == target {
                    entry.location_mask &= !location_mask;
                }
            }
        }
        g.global_callbacks.retain(|e| e.location_mask != 0);
        AK_SUCCESS
    }

    pub fn cancel_event_callback(&self, playing_id: u32) {
        let mut g = self.inner.lock().unwrap();
        if let Some(t) = g.playing.get_mut(&playing_id) {
            t.callback = None;
            t.flags &= !AK_CALLBACK_BITS;
        }
        for cmd in &mut g.commands {
            if let Command::PostEvent {
                playing_id: pid,
                callback,
                flags,
                ..
            } = cmd
            {
                if *pid == playing_id {
                    *callback = None;
                    *flags &= !AK_CALLBACK_BITS;
                }
            }
        }
    }

    pub fn cancel_event_callback_cookie(&self, cookie: u64) {
        let mut g = self.inner.lock().unwrap();
        for t in g.playing.values_mut() {
            if t.cookie == cookie {
                t.callback = None;
                t.flags &= !AK_CALLBACK_BITS;
            }
        }
        for cmd in &mut g.commands {
            if let Command::PostEvent {
                cookie: c,
                callback,
                flags,
                ..
            } = cmd
            {
                if *c == cookie {
                    *callback = None;
                    *flags &= !AK_CALLBACK_BITS;
                }
            }
        }
    }

    pub fn cancel_event_callback_game_object(&self, game_obj_id: u64) {
        let mut g = self.inner.lock().unwrap();
        for t in g.playing.values_mut() {
            if t.game_obj_id == game_obj_id {
                t.callback = None;
                t.flags &= !AK_CALLBACK_BITS;
            }
        }
        for cmd in &mut g.commands {
            if let Command::PostEvent {
                game_obj_id: obj,
                callback,
                flags,
                ..
            } = cmd
            {
                if *obj == game_obj_id {
                    *callback = None;
                    *flags &= !AK_CALLBACK_BITS;
                }
            }
        }
    }

    /// Snapshot of the most recent callbacks fired (capped at [`MAX_CALLBACK_HISTORY`],
    /// chronological order; useful for tests & diagnostics).
    pub fn callback_history(&self) -> Vec<CallbackEvent> {
        self.inner.lock().unwrap().callback_history.iter().cloned().collect()
    }

    /// Total number of event callbacks fired since engine creation (including entries evicted
    /// from the bounded [`Self::callback_history`] ring).
    pub fn callbacks_fired_total(&self) -> usize {
        self.inner.lock().unwrap().callbacks_fired_total
    }

    fn load_cached_host_ext(&self, file_path: &str) -> Option<MediaAsset> {
        let meta = std::fs::metadata(file_path).ok()?;
        let key = ExtPcmKey::HostFile {
            path: file_path.to_string(),
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        if let Some(pcm) = self.ext_pcm_cache.lock().unwrap().get(&key) {
            return Some(pcm);
        }
        let bytes = std::fs::read(file_path).ok()?;
        let pcm = load_wem_media(bytes).ok()?;
        self.ext_pcm_cache.lock().unwrap().insert(key, pcm.clone());
        Some(pcm)
    }

    fn load_cached_vfs_ext(&self, ga: &dyn AudioDataSource, vpath: &str) -> Option<MediaAsset> {
        let key = ExtPcmKey::Vfs(vpath.to_string());
        if let Some(pcm) = self.ext_pcm_cache.lock().unwrap().get(&key) {
            return Some(pcm);
        }
        let bytes = ga.read(vpath).ok()?;
        let pcm = load_wem_media(bytes).ok()?;
        self.ext_pcm_cache.lock().unwrap().insert(key, pcm.clone());
        Some(pcm)
    }

    /// Resolve and decode `external_sources` outside `self.inner` (with bounded media caching).
    /// Entries that fail to resolve/decode stay `None` so `load_source_pcm` reports the exact
    /// original note/error when the action executes.
    pub(super) fn predecode_external_sources(
        &self,
        external_sources: &mut [ExternalSourceDesc],
    ) -> Vec<Option<MediaAsset>> {
        let mut out = Vec::with_capacity(external_sources.len());
        for ext in external_sources.iter_mut() {
            let decoded = if let Some(b) = &ext.bytes {
                load_wem_media(b.clone()).ok()
            } else {
                let mut found = None;
                if let Some(raw_path) = &ext.path {
                    let trimmed = raw_path.trim().trim_matches('\0');
                    if !trimmed.is_empty() {
                        if Path::new(trimmed).is_file() {
                            found = self.load_cached_host_ext(trimmed);
                        }
                        if found.is_none() {
                            let norm = normalize_external_path(trimmed);
                            if Path::new(&norm).is_file() {
                                found = self.load_cached_host_ext(&norm);
                            }
                            if found.is_none() {
                                if let Some(ga) = self.game.as_deref() {
                                    for vpath in ga.external_candidates(&norm) {
                                        if let Some(pcm) = self.load_cached_vfs_ext(ga, &vpath) {
                                            found = Some(pcm);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if found.is_none() && ext.file_id != 0 {
                    if let Some(ga) = self.game.as_deref() {
                        let vpath = ga.media_vpath(ext.file_id);
                        found = self.load_cached_vfs_ext(ga, &vpath);
                    }
                }
                found
            };
            if decoded.is_some() {
                // Avoid retaining/cloning raw compressed bytes once decoded PCM is attached.
                ext.bytes = None;
            }
            out.push(decoded);
        }
        out
    }

    fn collect_uncached_due_media(g: &EngineInner) -> Vec<PendingMediaDecode> {
        let mut out = Vec::new();
        let mut queued_ids: Vec<u32> = Vec::new();
        let f1 = g.renderer.now() + FRAME as u64;
        let mut consider_action = |action_id: u32, check_delay: bool| {
            let Some(ao) = g.project.action(action_id) else { return };
            let HircBody::Action(act) = &ao.body else { return };
            if act.kind != ActionKind::Play {
                return;
            }
            if check_delay && act.props.get_raw(prop::DELAY_TIME).unwrap_or(0) as i32 > 0 {
                return;
            }
            let Some(no) = g.project.node(act.target_id) else { return };
            let HircBody::Sound(s) = &no.body else { return };
            if s.source.plugin_id == 0x0008_0001 || s.source.plugin_type() != 1 {
                return;
            }
            let sid = s.source.source_id;
            if g.renderer.has_cached_media(sid) || queued_ids.contains(&sid) {
                return;
            }
            let Some(loc) = g.project.locate_media(&s.source) else { return };
            queued_ids.push(sid);
            match loc {
                MediaSource::Bank { .. } => {
                    if let Ok(bytes) = g.project.read_media(&loc) {
                        out.push(PendingMediaDecode::Bytes(sid, bytes));
                    }
                }
                MediaSource::Stream(vpath) => {
                    out.push(PendingMediaDecode::Stream(sid, vpath));
                }
            }
        };
        for cmd in &g.commands {
            if let Command::PostEvent { event_id, .. } = cmd {
                if let Some(eo) = g.project.event(*event_id) {
                    if let HircBody::Event(ev) = &eo.body {
                        for &aid in &ev.actions {
                            consider_action(aid, true);
                        }
                    }
                }
            }
        }
        for aid in g.renderer.due_pending_actions(f1) {
            consider_action(aid, false);
        }
        out
    }

    // --- Frame Rendering, Command Drain, RTPC Ramping & Callback Dispatch ---

    fn render_audio_into(&self, frame_samples: &mut Vec<f32>) -> Result<(), String> {
        let mut pending_global_begin: Vec<(GlobalCallbackTarget, u64)> = Vec::new();
        let mut pending_global_end: Vec<(GlobalCallbackTarget, u64)> = Vec::new();
        let mut pending_events: Vec<(Option<EventCallbackTarget>, CallbackEvent)> = Vec::new();
        let mut sink_out: Option<(Arc<dyn AudioSink>, usize, u32)> = None;

        frame_samples.clear();
        {
            let mut g = self.inner.lock().unwrap();
            // Decode any uncached direct-Sound .wem media due this frame outside `self.inner` so
            // game-thread API calls are not blocked by VFS/disk I/O or Vorbis decoding.
            let to_decode = Self::collect_uncached_due_media(&g);
            if !to_decode.is_empty() {
                drop(g);
                let mut decoded = Vec::with_capacity(to_decode.len());
                for item in to_decode {
                    match item {
                        PendingMediaDecode::Bytes(sid, bytes) => {
                            if let Ok(media) = load_wem_media(bytes) {
                                decoded.push((sid, media));
                            }
                        }
                        PendingMediaDecode::Stream(sid, vpath) => {
                            if let Some(ga) = self.game.as_deref() {
                                if let Ok(bytes) = ga.read(&vpath) {
                                    if let Ok(media) = load_wem_media(bytes) {
                                        decoded.push((sid, media));
                                    }
                                }
                            }
                        }
                    }
                }
                g = self.inner.lock().unwrap();
                for (sid, media) in decoded {
                    g.renderer.insert_media_if_absent(sid, media);
                }
            }

            for gc in &g.global_callbacks {
                if (gc.location_mask & LOC_BEGIN_RENDER) != 0 {
                    pending_global_begin.push((gc.callback.clone(), gc.cookie));
                }
                if (gc.location_mask & LOC_END_RENDER) != 0 {
                    pending_global_end.push((gc.callback.clone(), gc.cookie));
                }
            }

            let EngineInner {
                project,
                renderer,
                commands,
                rtpc_ramps,
                playing,
                callback_history,
                callbacks_fired_total,
                sink,
                capture,
                ..
            } = &mut *g;

            renderer.with_project(project, |r| -> Result<(), String> {
                // 1. Drain queued commands in FIFO order.
                drain_commands(r, commands, rtpc_ramps, playing)?;

                // 2. Step active RTPC ramps for the current sample timestamp.
                step_rtpc_ramps(r, rtpc_ramps);

                // 3. Render one quantum frame (which executes due Pending actions and starts voices).
                r.render_frame(frame_samples)?;

                // 4. Fire AK_Duration callbacks for voices that became active this frame.
                collect_duration_callbacks(r, playing, &mut pending_events);

                // 5. Check music sync crossings and end-of-event transitions.
                collect_music_sync_callbacks(r, playing, &mut pending_events);
                collect_end_of_event_callbacks(r, playing, &mut pending_events);

                // 6. Prune finished voices now that callbacks have inspected them.
                r.prune_done_voices();

                Ok(())
            })?;

            for (_, ev) in &pending_events {
                if callback_history.len() == MAX_CALLBACK_HISTORY {
                    callback_history.pop_front();
                }
                callback_history.push_back(ev.clone());
                *callbacks_fired_total += 1;
            }

            if let Some(cap) = capture.as_mut() {
                cap.samples.extend_from_slice(frame_samples);
            }
            if let Some(s) = sink.as_ref() {
                sink_out = Some((s.clone(), renderer.opts.out_channels, RATE));
            }
        }

        self.frames_rendered.fetch_add(1, Ordering::Relaxed);

        // Fire BeginRender callbacks outside the engine mutex so guest callbacks
        // can re-enter `AK::SoundEngine::*` without deadlocking!
        for (cb, cookie) in pending_global_begin {
            match cb {
                GlobalCallbackTarget::Rust(f) => f(LOC_BEGIN_RENDER, cookie),
                GlobalCallbackTarget::Win64(f) => unsafe {
                    f(std::ptr::null_mut(), LOC_BEGIN_RENDER, cookie as *mut c_void);
                },
            }
        }

        // Push rendered audio to output sink.
        if let Some((sink, ch, sr)) = sink_out {
            sink.push_samples(frame_samples, ch, sr);
        }

        // Fire event callbacks outside the lock.
        for (target, ev) in pending_events {
            if let Some(cb) = target {
                cb.invoke(&ev);
            }
        }

        // Fire EndRender callbacks outside the lock.
        for (cb, cookie) in pending_global_end {
            match cb {
                GlobalCallbackTarget::Rust(f) => f(LOC_END_RENDER, cookie),
                GlobalCallbackTarget::Win64(f) => unsafe {
                    f(std::ptr::null_mut(), LOC_END_RENDER, cookie as *mut c_void);
                },
            }
        }

        Ok(())
    }

    /// Drain queued commands, step RTPC ramps, render one audio frame (`FRAME` = 512
    /// samples per channel at 48 kHz), push to output sink / capture WAV, and dispatch
    /// global + event callbacks.
    pub fn render_audio(&self, _allow_sync: bool) -> Result<Vec<f32>, String> {
        let mut frame_samples = Vec::with_capacity(FRAME * 2);
        self.render_audio_into(&mut frame_samples)?;
        Ok(frame_samples)
    }

    /// Render `count` consecutive audio frames and concatenate their interleaved samples.
    pub fn render_frames(&self, count: usize) -> Result<Vec<f32>, String> {
        let mut all = Vec::with_capacity(count * FRAME * 2);
        let mut frame_buf = Vec::with_capacity(FRAME * 2);
        for _ in 0..count {
            self.render_audio_into(&mut frame_buf)?;
            all.extend_from_slice(&frame_buf);
        }
        Ok(all)
    }

    /// Return all Event ShortIDs currently registered across loaded SoundBanks.
    pub fn loaded_event_ids(&self) -> Vec<u32> {
        self.inner.lock().unwrap().project.events()
    }

    /// Mix 512-sample stereo frames (`FRAME * 2` floats per quantum) into `out` via [`Self::render_audio`],
    /// returning the number of stereo frames (samples per channel) written.
    pub fn mix_stereo_interleaved(&self, out: &mut [f32]) -> Result<usize, String> {
        let mut written = 0usize;
        let mut frame = Vec::with_capacity(FRAME * 2);
        while written + FRAME * 2 <= out.len() {
            self.render_audio_into(&mut frame)?;
            let n = frame.len().min(FRAME * 2);
            out[written..written + n].copy_from_slice(&frame[..n]);
            out[written + n..written + FRAME * 2].fill(0.0);
            written += FRAME * 2;
        }
        Ok(written / 2)
    }
}
