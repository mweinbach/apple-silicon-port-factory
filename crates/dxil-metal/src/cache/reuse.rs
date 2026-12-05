//! Share build work only after an exact miss and the linked group's decision.
//! A build can supply several independently keyed, checksummed artifacts. The
//! index lives in one pipeline (one target, approval set and negotiated build).
//! It names an artifact we actually made, never a speculative disk cache key.

use super::*;
use crate::{native, NativeTranslation, ShaderProducer};
use std::collections::VecDeque;

#[cfg(test)]
mod tests;

const MAX_ENTRIES: usize = 8192;
const MAX_PROBE_BYTES: u64 = 64 << 20;
const MAX_INDEX_BYTES: u64 = 4 << 20;

type Output<T> = Result<Arc<T>, Error>;
type Flight<T> = Arc<OnceLock<Output<T>>>;

// Bound completed entries by both count and payload. Running jobs live only
// until completion. Never hold a shared lock while importing, waiting for a
// worker, or reading/writing an artifact. R can be much smaller than T.
struct Memo<T, R> {
    limit: u64,
    state: Mutex<State<T, R>>,
}

struct State<T, R> {
    running: HashMap<u128, Flight<T>>,
    ready: HashMap<u128, Result<R, Error>>,
    fifo: VecDeque<(u128, u64)>,
    bytes: u64,
}

impl<T, R> Default for State<T, R> {
    fn default() -> Self {
        Self {
            running: HashMap::new(),
            ready: HashMap::new(),
            fifo: VecDeque::new(),
            bytes: 0,
        }
    }
}

impl<T, R> State<T, R> {
    fn owns(&self, key: u128, cell: &Flight<T>) -> bool {
        self.running.get(&key).is_some_and(|c| Arc::ptr_eq(c, cell))
    }

    fn remember(&mut self, key: u128, saved: Option<(Result<R, Error>, u64)>, limit: u64) {
        // Replacement only occurs when we could no longer recall a library.
        if self.ready.remove(&key).is_some() {
            let i = self.fifo.iter().position(|(k, _)| *k == key).unwrap();
            self.bytes -= self.fifo.remove(i).unwrap().1;
        }
        let Some((saved, size)) = saved.filter(|(_, n)| *n <= limit && limit != 0) else {
            return;
        };
        while self.ready.len() >= MAX_ENTRIES || self.bytes + size > limit {
            let (old, size) = self.fifo.pop_front().unwrap();
            self.ready.remove(&old);
            self.bytes -= size;
        }
        self.fifo.push_back((key, size));
        self.bytes += size;
        self.ready.insert(key, saved);
    }
}

// Detach before waking waiters, including on unwind. An immediate retry of a
// transient failure must start fresh. clear_memory can detach a job earlier.
struct Running<'a, T, R> {
    state: &'a Mutex<State<T, R>>,
    key: u128,
    cell: &'a Flight<T>,
}

impl<T, R> Drop for Running<'_, T, R> {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        if state.owns(self.key, self.cell) {
            state.running.remove(&self.key);
        }
    }
}

impl<T, R: Clone> Memo<T, R> {
    fn new(limit: u64) -> Self {
        Self {
            limit,
            state: Mutex::default(),
        }
    }

    fn ready(&self, key: u128) -> Option<Result<R, Error>> {
        self.state.lock().unwrap().ready.get(&key).cloned()
    }

    // Return whether somebody else did the work. A failed recall (e.g. an
    // evicted or damaged library) is a fresh build, including for the counters.
    fn get(
        &self,
        key: u128,
        recall: impl FnOnce(R) -> Option<Arc<T>>,
        keep: impl FnOnce(&Arc<T>) -> (R, u64),
        build: impl FnOnce() -> Output<T>,
    ) -> (Output<T>, bool) {
        let cell = self
            .state
            .lock()
            .unwrap()
            .running
            .entry(key)
            .or_default()
            .clone();
        let mut built = false;
        let result = cell
            .get_or_init(|| {
                let _running = Running {
                    state: &self.state,
                    key,
                    cell: &cell,
                };
                match self.ready(key) {
                    Some(Ok(saved)) => {
                        if let Some(value) = recall(saved) {
                            return Ok(value);
                        }
                    }
                    Some(Err(e)) => return Err(e),
                    None => (),
                }
                built = true;
                let value = build();
                let saved = match &value {
                    Ok(v) => {
                        let (saved, size) = keep(v);
                        Some((Ok(saved), size))
                    }
                    Err(e) if is_deterministic(e) => {
                        Some((Err(e.clone()), e.to_string().len() as u64))
                    }
                    Err(_) => None,
                };
                let mut state = self.state.lock().unwrap();
                if state.owns(key, &cell) {
                    state.remember(key, saved, self.limit);
                }
                value
            })
            .clone();
        (result, !built)
    }
}

// A worker needs only the admission result. Only local builds can consume
// checked source directly, so keep the potentially large translation there.
type Probe = Option<Box<NativeTranslation>>;

pub(super) struct Reuse {
    probes: Memo<Probe, Arc<Probe>>,
    // Keep only an exact key and its provenance. The normal cache owns all
    // library bytes and can spill them to disk under its existing memory cap.
    stages: Memo<CompiledShader, (u128, ShaderProducer)>,
}

impl Reuse {
    pub(super) fn clear(&self) {
        *self.probes.state.lock().unwrap() = State::default();
        *self.stages.state.lock().unwrap() = State::default();
    }
}

impl ShaderCache {
    fn reuse(&self) -> &Reuse {
        // The configured memory limit applies to metallibs. Even a disk-only
        // builder can retain bounded source checks and the keys of its files.
        self.reuse.get_or_init(|| Reuse {
            probes: Memo::new(MAX_PROBE_BYTES),
            stages: Memo::new(MAX_INDEX_BYTES),
        })
    }

    fn recall_build(&self, (key, producer): (u128, ShaderProducer)) -> Option<Arc<CompiledShader>> {
        // This is an internal source for a new artifact. Do not count it as
        // an exact hit, search a fallback namespace, or consult negative files.
        let memory = self.memory.read().unwrap().get(&key).cloned();
        memory
            .or_else(|| {
                self.read_disk(&self.entry_path(key)?, |b| decode_entry(b, key))
                    .map(Arc::new)
            })
            .filter(|s| s.producer == producer)
    }

    pub(super) fn build_shared(
        &self,
        key: u128,
        work: u128,
        compile: impl FnOnce() -> Result<CompiledShader, Error>,
    ) -> Output<CompiledShader> {
        let (result, reused) = self.reuse().stages.get(
            work,
            |saved| self.recall_build(saved),
            |s| {
                (
                    (s.key, s.producer),
                    std::mem::size_of::<(u128, ShaderProducer)>() as u64,
                )
            },
            || {
                let s = self.compile_and_store(key, compile)?;
                // Make the original discoverable before releasing waiters.
                self.insert_memory(key, &s);
                Ok(s)
            },
        );
        if reused {
            match &result {
                Ok(_) => {
                    self.counters.stage_reuses.fetch_add(1, Relaxed);
                }
                Err(e) if is_deterministic(e) => {
                    self.counters.negative_hits.fetch_add(1, Relaxed);
                }
                Err(_) => (),
            }
        }
        let s = result?;
        if s.key == key {
            Ok(s)
        } else {
            Ok(self.store(key, (*s).clone()))
        }
    }
}

// The historical artifact hash spells some option sentinels like None.
// Include the lossless wire options too when deciding to skip actual work.
fn request_key(req: &CompileRequest<'_>, fingerprint: &str) -> u128 {
    let mut options = Writer::default();
    wire::put_options(&mut options, req.options);
    KeyHasher::new("mixed build request")
        .u128(req.cache_key(fingerprint))
        .bytes(&options.buf)
        .finish()
}

fn probe_key(req: &CompileRequest<'_>, fingerprint: &str) -> u128 {
    // The importer checks stage expectations even before some declines.
    // Do not share a failed check with a different stage expectation.
    KeyHasher::new("mixed native check")
        .u128(request_key(req, fingerprint))
        .u32(req.expected_stage.map_or(u32::MAX, ShaderStage::to_raw))
        .u32(u32::from(req.entry_point.is_some()))
        .bytes(req.entry_point.unwrap_or_default().as_bytes())
        .finish()
}

fn probe_bytes(t: &NativeTranslation) -> u64 {
    let mut reflection = Writer::default();
    wire::put_reflection(&mut reflection, &t.reflection);
    let bindings = match &t.bindings {
        native::NativeBindings::Dxil(v) => std::mem::size_of_val(v.as_slice()),
        native::NativeBindings::Dxbc(v) => std::mem::size_of_val(v.as_slice()),
        // Other frontends have their own caches. Never retain an unbudgeted payload.
        _ => return u64::MAX,
    };
    let groups =
        t.group_refinements.capacity() * std::mem::size_of::<crate::native_dxil::GroupRefinement>();
    (t.msl.capacity() + t.source_entry.capacity() + reflection.buf.len() + bindings + groups) as u64
}

impl ShaderPipeline {
    /// Whole-state DXR work needs local tools even on a worker-backed host.
    /// Only retain a successful match. Never hold this lock during compilation.
    pub(crate) fn matching_local_compiler(&self) -> Result<Arc<DirectCompiler>, Error> {
        if build_disabled() || matches!(self.backend, Backend::CacheOnly) {
            return Err(Error::Load(
                "cache-only execution forbids local compilation".into(),
            ));
        }
        let checked = |c: Arc<DirectCompiler>| {
            if c.fingerprint() != self.fingerprint {
                return Err(Error::Load(format!(
                    "DXR local generator {} does not match selected producer {}",
                    c.fingerprint(),
                    self.fingerprint
                )));
            }
            Ok(c)
        };
        if let Backend::InProcess(c) = &self.backend {
            return checked(c.clone());
        }
        let mut local = self.local_compiler.lock().unwrap();
        if let Some(c) = local.as_ref() {
            return Ok(c.clone());
        }
        // Discovery can also return InvalidInput (e.g. a stale selection).
        // Such host setup errors must never become permanent recipe failures.
        let compiler = DirectCompiler::open(self.policy)
            .map_err(|e| Error::Load(format!("DXR local compiler setup: {e}")))?;
        let c = checked(Arc::new(compiler))?;
        log::info!(target: "shaders", "linked DXR uses the matching local compiler {}", self.fingerprint);
        *local = Some(c.clone());
        Ok(c)
    }

    // The generated reference dispatch kernel depends on the complete
    // configuration, but has no exported shader inputs. Native DXR links
    // depend on the whole state and never enter this table.
    pub(super) fn reference_dispatch_work(&self, base: &CompileOptions) -> u128 {
        let mut w = Writer::default();
        wire::put_options(&mut w, base);
        KeyHasher::new("mixed reference dispatch build")
            .bytes(self.fingerprint.as_bytes())
            .bytes(&w.buf)
            .finish()
    }

    pub(super) fn check_native(&self, req: &CompileRequest<'_>) -> Result<(), Error> {
        let (result, hit) = self.cache.reuse().probes.get(
            probe_key(req, &self.fingerprint),
            Some,
            |t| (t.clone(), t.as_deref().map_or(1, probe_bytes)),
            || {
                let t = native::translate_for_dispatch(req)?;
                Ok(Arc::new(
                    matches!(self.backend, Backend::InProcess(_)).then(|| Box::new(t)),
                ))
            },
        );
        let c = &self.cache.counters;
        let counter = if hit {
            &c.native_probe_hits
        } else {
            &c.native_probes
        };
        counter.fetch_add(1, Relaxed);
        result.map(drop)
    }

    pub(super) fn build_mixed(
        &self,
        key: u128,
        req: &CompileRequest<'_>,
        route: Route,
    ) -> Output<CompiledShader> {
        let route = if route == Route::Default {
            let (selected, target) = match &self.backend {
                Backend::InProcess(c) => (c.selection.is_some(), c.target()),
                Backend::Helper(c) => (c.selection.is_some(), c.mixed_target),
                Backend::CacheOnly => unreachable!(),
            };
            native::mixed_default(req, selected, target.expect("mixed compiler target"))?
        } else {
            route
        };
        // The native color projection distinguishes portable groups, but
        // MSC ignores it. Drop only that field after choosing reference work.
        // In particular the integer target mask still affects MSC output.
        let reference =
            (route == Route::Reference && req.options.native_fragment.is_some()).then(|| {
                CompileOptions {
                    native_fragment: None,
                    ..req.options.clone()
                }
            });
        let req = &CompileRequest {
            options: reference.as_ref().unwrap_or(req.options),
            ..*req
        };
        // Only exploratory compute retains Default. Its automatic decision
        // must never be borrowed for either forced route. MSC resolves an
        // implicit entry exactly like the artifact key. Native import also
        // validates an explicit spelling against the module's own metadata.
        let work = KeyHasher::new("mixed stage build")
            .u32(route as u32)
            .u128(request_key(req, &self.fingerprint))
            .bytes(if route == Route::Reference {
                b""
            } else {
                req.entry_point.unwrap_or_default().as_bytes()
            })
            .finish();
        let inner = CompileRequest {
            expected_stage: None,
            ..*req
        };
        self.cache.build_shared(key, work, || {
            let shader = match &self.backend {
                Backend::InProcess(c) => c.compile_with(&inner, route, || {
                    // Only a successful checked import can replace the ordinary
                    // stage-independent build. Expectations stay per caller.
                    let checked = self
                        .cache
                        .reuse()
                        .probes
                        .ready(probe_key(req, &self.fingerprint))
                        .and_then(Result::ok);
                    match checked.as_deref().and_then(Option::as_deref) {
                        Some(t) => Ok(t.clone()),
                        None => native::translate_for_dispatch(&inner),
                    }
                }),
                // The worker independently imports the original once per build.
                Backend::Helper(c) => c.compile_routed(&inner, key, route),
                Backend::CacheOnly => unreachable!(),
            }?;
            // Mixed policy alone admits either ABI. Check the actual reply
            // before it can seed another group, including typed access data.
            provenance::check(req.dxil, &shader)?;
            let compatible = match route {
                Route::Native => shader.producer.is_native(),
                Route::Reference => shader.producer == ShaderProducer::Msc,
                Route::Default => self.policy.accepts(shader.producer),
            };
            if !compatible {
                return Err(Error::Io(format!(
                    "mixed {route:?} build returned incompatible producer {} for {key:032x}",
                    shader.producer.as_str()
                )));
            }
            Ok(shader)
        })
    }

    pub(super) fn stage_in_work(
        &self,
        vertex: &CompiledShader,
        layout: &[InputElement],
        options: &CompileOptions,
    ) -> u128 {
        // These are the actual inputs to MSC synthesis (also sent to the
        // helper). A different vertex artifact key still gets its own file.
        let mut w = Writer::default();
        w.u8(vertex.producer as u8)
            .u32(vertex.stage.to_raw())
            .str(&vertex.reflection.json);
        wire::put_input_layout(&mut w, layout);
        wire::put_options(&mut w, options);
        KeyHasher::new("mixed stage-in build")
            .bytes(self.fingerprint.as_bytes())
            .bytes(&w.buf)
            .finish()
    }
}
