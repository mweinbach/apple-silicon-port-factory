//! GPU- and OS-independent Metal 4 PSO recipe manifest (`records.p2m`) and parallel
//! cold-device prewarming, archive-only verification, and warm-cache hydration engine.
//!
//! Why this exists:
//! - Tier 1 (`dxil_metal::ShaderCache`, `.aw2s`) stores portable DXIL/DXBC → `.metallib` (AIR)
//!   bytecode that can be copied across Apple Silicon Macs.
//! - Tier 2 (`dxil_metal::pso_cache::PipelineCache`, `.mtl4a`) stores AGX GPU machine code that
//!   is strictly tied to one `(MTLDevice.name, macOS build)`. Moving a converted `.app` bundle
//!   to a new Mac or updating macOS creates a fresh empty device directory (`is_cold_device()`),
//!   and launching a newly packaged game `.app` on a Mac that already played another game brings
//!   an unseen bundled `PsoManifest` digest.
//! - This module records compact, portable D3D12/D3D11 PSO recipes using
//!   [`dxil_metal::pso_manifest`] so offline `cargo opsdb -- pso-prewarm`, `port-runner
//!   --prewarm-shaders`, and first-launch cold/unseen-manifest prewarming compile every recorded
//!   PSO in parallel across CPU cores directly into the local device's `MTL4Archive`, while
//!   warm launches optionally hydrate archives into memory in the background (`PORT_PSO_HYDRATE`).

mod mobile;
pub use mobile::{visit_mobile_stages, verify_mobile_stages};

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use dxil_metal::hash::hash128;
use dxil_metal::manifest::{ManifestEntry, ManifestKind};
use dxil_metal::pso_cache::{PipelineCache, PipelineCacheConfig};
pub use dxil_metal::pso_manifest::{
    PortableBlendDesc, PortableRtBlendDesc, PsoManifestEntry, PsoRecipe, RECORDS_FILE,
};
use dxil_metal::pso_manifest::{
    blob_path, compute_entries_digest, compute_keys_digest, encode_framed_payload, encode_recipe,
    manifest_dir_digest, parse_records, write_atomic_once,
};
use dxil_metal::root_signature::RootSignature;
use dxil_metal::{CompileRequest, ShaderPipeline};

use crate::mesh::{MeshDesc, MeshPipeline};
use crate::metal::pipeline::{ComputePipeline, GraphicsDesc, GraphicsPipeline};
use crate::rt::{link as ray_link, pipeline::StateObjectDesc, recipe::RayCapture};
use crate::state::{BlendDesc, DepthStencilState, RasterState, RenderTargetBlendDesc};

std::thread_local! {
    static IN_PREWARM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct PrewarmGuard;

impl PrewarmGuard {
    fn enter() -> Self {
        IN_PREWARM.with(|c| c.set(true));
        Self
    }
}

impl Drop for PrewarmGuard {
    fn drop(&mut self) {
        IN_PREWARM.with(|c| c.set(false));
    }
}

pub(crate) fn is_prewarming() -> bool {
    IN_PREWARM.with(|c| c.get())
}

fn blend_to_portable(b: BlendDesc) -> PortableBlendDesc {
    let mut rts = [PortableRtBlendDesc::default(); 8];
    for (dst, src) in rts.iter_mut().zip(b.RenderTarget.iter()) {
        *dst = PortableRtBlendDesc {
            blend_enable: src.BlendEnable,
            logic_op_enable: src.LogicOpEnable,
            src_blend: src.SrcBlend,
            dest_blend: src.DestBlend,
            blend_op: src.BlendOp,
            src_blend_alpha: src.SrcBlendAlpha,
            dest_blend_alpha: src.DestBlendAlpha,
            blend_op_alpha: src.BlendOpAlpha,
            logic_op: src.LogicOp,
            render_target_write_mask: src.RenderTargetWriteMask,
        };
    }
    PortableBlendDesc {
        alpha_to_coverage_enable: b.AlphaToCoverageEnable,
        independent_blend_enable: b.IndependentBlendEnable,
        render_target: rts,
    }
}

/// Check a resolved ray graph against its original, content-addressed blobs using
/// the replay reader. This neither starts a converter nor links a pipeline.
pub fn validate_ray_state_inputs(
    state: &dxil_metal::pso_manifest::RayStateRecipe,
    read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    restore_ray_state_inputs(state, read_blob).map(drop)
}

/// Restore a verified portable ray graph for native translation or live linking.
/// Root signatures remain deferred. No compiler or device is opened.
pub fn restore_ray_state_inputs(
    state: &dxil_metal::pso_manifest::RayStateRecipe,
    read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<crate::rt::pipeline::StateObjectDesc, String> {
    crate::rt::recipe::restore(state, |hash| {
        let bytes = read_blob(hash)?;
        if hash128(&bytes) != hash {
            return Err(format!("DXR blob {hash:032x} hash mismatch"));
        }
        Ok(bytes)
    })
}

/// Reconstruct the renderer blend description for offline inspection or replay.
pub fn blend_from_portable(b: PortableBlendDesc) -> BlendDesc {
    let mut rts = [RenderTargetBlendDesc::default(); 8];
    for (dst, src) in rts.iter_mut().zip(b.render_target.iter()) {
        *dst = RenderTargetBlendDesc {
            BlendEnable: src.blend_enable,
            LogicOpEnable: src.logic_op_enable,
            SrcBlend: src.src_blend,
            DestBlend: src.dest_blend,
            BlendOp: src.blend_op,
            SrcBlendAlpha: src.src_blend_alpha,
            DestBlendAlpha: src.dest_blend_alpha,
            BlendOpAlpha: src.blend_op_alpha,
            LogicOp: src.logic_op,
            RenderTargetWriteMask: src.render_target_write_mask,
        };
    }
    BlendDesc {
        AlphaToCoverageEnable: b.alpha_to_coverage_enable,
        IndependentBlendEnable: b.independent_blend_enable,
        RenderTarget: rts,
    }
}

/// Process-wide cache mapping `RootSignature::hash()` to its canonical RTS0 blob `hash128`,
/// used by opt-in profiler attribution to compute portable `PsoManifest` recipe keys without
/// touching disk or repeating `to_rts0()` allocations.
fn cached_rs_blob_hash(rs: &RootSignature) -> u128 {
    static CACHE: OnceLock<RwLock<HashMap<u128, u128>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let canonical = rs.hash();
    if let Some(&h) = map.read().unwrap().get(&canonical) {
        return h;
    }
    let h = hash128(&rs.desc().to_rts0());
    map.write().unwrap().insert(canonical, h);
    h
}

/// Pure portable `PsoManifest` recipe key (`hash128(encode_recipe(...))`) for a compute PSO.
pub(crate) fn compute_recipe_key(
    rs: &RootSignature,
    cs_dxil: &[u8],
    pin_tg: bool,
    immut_opt: bool,
) -> u128 {
    let recipe = PsoRecipe::Compute {
        rs_hash: cached_rs_blob_hash(rs),
        cs_hash: hash128(cs_dxil),
        pin_tg,
        immut_opt,
    };
    hash128(&encode_recipe(&recipe))
}

/// Pure portable `PsoManifest` recipe key for a graphics PSO.
pub(crate) fn graphics_recipe_key(
    rs: &RootSignature,
    d: &GraphicsDesc,
    lazy_icb: bool,
    with_icb: bool,
    immut_opt: bool,
    pso_opt_v2: bool,
) -> u128 {
    let recipe = PsoRecipe::Graphics {
        rs_hash: cached_rs_blob_hash(rs),
        vs_hash: hash128(d.vs),
        ps_hash: d.ps.map(hash128),
        blend: blend_to_portable(d.blend),
        sample_mask: d.sample_mask,
        input_layout: d.input_layout.clone(),
        strip_cut: d.strip_cut,
        topology_type: d.topology_type,
        rtv_formats: d.rtv_formats.clone(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count,
        lazy_icb,
        with_icb,
        immut_opt,
        pso_opt_v2,
    };
    hash128(&encode_recipe(&recipe))
}

/// Pure portable `PsoManifest` recipe key for a mesh PSO.
pub(crate) fn mesh_recipe_key(
    rs: &RootSignature,
    d: &MeshDesc,
    with_icb: bool,
    immut_opt: bool,
    pso_opt_v2: bool,
) -> u128 {
    let recipe = PsoRecipe::Mesh {
        rs_hash: cached_rs_blob_hash(rs),
        as_hash: d.amplification.map(hash128),
        ms_hash: hash128(d.mesh),
        ps_hash: d.pixel.map(hash128),
        blend: blend_to_portable(d.blend),
        sample_mask: d.sample_mask,
        rtv_formats: d.rtv_formats.clone(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count,
        with_icb,
        immut_opt,
        pso_opt_v2,
    };
    hash128(&encode_recipe(&recipe))
}

/// Pure portable `PsoManifest` recipe key for a geometry-emulated graphics PSO.
pub(crate) fn geometry_recipe_key(
    rs: &RootSignature,
    d: &GraphicsDesc,
    gs_dxil: &[u8],
    immut_opt: bool,
    pso_opt_v2: bool,
) -> u128 {
    let recipe = PsoRecipe::Geometry {
        rs_hash: cached_rs_blob_hash(rs),
        vs_hash: hash128(d.vs),
        gs_hash: hash128(gs_dxil),
        ps_hash: d.ps.map(hash128),
        blend: blend_to_portable(d.blend),
        sample_mask: d.sample_mask,
        input_layout: d.input_layout.clone(),
        strip_cut: d.strip_cut,
        topology_type: d.topology_type,
        rtv_formats: d.rtv_formats.clone(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count,
        immut_opt,
        pso_opt_v2,
    };
    hash128(&encode_recipe(&recipe))
}

/// Pure portable `PsoManifest` recipe key for a tessellation-emulated graphics PSO.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tessellation_recipe_key(
    rs: &RootSignature,
    d: &GraphicsDesc,
    hs_dxil: &[u8],
    ds_dxil: &[u8],
    gs_dxil: Option<&[u8]>,
    immut_opt: bool,
    pso_opt_v2: bool,
) -> u128 {
    let recipe = PsoRecipe::Tessellation {
        rs_hash: cached_rs_blob_hash(rs),
        vs_hash: hash128(d.vs),
        hs_hash: hash128(hs_dxil),
        ds_hash: hash128(ds_dxil),
        gs_hash: gs_dxil.map(hash128),
        ps_hash: d.ps.map(hash128),
        blend: blend_to_portable(d.blend),
        sample_mask: d.sample_mask,
        input_layout: d.input_layout.clone(),
        strip_cut: d.strip_cut,
        topology_type: d.topology_type,
        rtv_formats: d.rtv_formats.clone(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count,
        immut_opt,
        pso_opt_v2,
    };
    hash128(&encode_recipe(&recipe))
}

// ---------------------------------------------------------------------------
// Writer (runtime recording) + Reader (new-device prewarming)
// ---------------------------------------------------------------------------

/// Append-only, deduplicated writer for GPU/OS-independent PSO recipes.
pub struct PsoManifestWriter {
    dir: PathBuf,
    fallback_dirs: Vec<PathBuf>,
    file: Mutex<File>,
    seen: RwLock<HashSet<u128>>,
    /// Content digest of `dir/records.p2m` at open (`0` if empty/new).
    initial_own_digest: u128,
    /// Exact set of unique recipe keys present in `dir/records.p2m` (initial + appended by this
    /// writer), used to verify whether clean-exit archive flush can safely advance
    /// `prewarmed_manifests.txt` without a coverage scan on the next launch.
    own_keys: Mutex<HashSet<u128>>,
    appended_in_session: AtomicUsize,
    recorded_with_nonzero_tbuf: AtomicBool,
    /// In-memory set of blob hashes already persisted under `blobs/`, eliminating `stat()`
    /// syscalls on warm runs and shared root signatures/shaders.
    stored_blobs: Mutex<HashSet<u128>>,
    /// Maps `RootSignature::hash()` (canonical O(1) hash) to its RTS0 blob `hash128`, avoiding
    /// repeated `to_rts0()` allocations on every PSO creation.
    rs_hash_cache: RwLock<HashMap<u128, u128>>,
    /// Maps lazy graphics and mesh ICB PSO keys (`base_key`) to their ready-to-record
    /// `with_icb: true` recipes (whose blobs were already persisted when the primary
    /// PSO was created), so first-demand `icb_pso()` calls can append the ICB
    /// recipe in O(1) without retaining raw DXIL buffers on the pipeline.
    pending_icb: Mutex<HashMap<u128, PsoRecipe>>,
}

impl PsoManifestWriter {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, String> {
        Self::open_with_fallbacks(dir, Vec::new())
    }

    /// Opens the writable manifest at `dir`, pre-seeding its deduplication set (`seen`) with
    /// recipe keys already shipped in read-only `fallback_dirs` (e.g. a bundled `.app`
    /// `PsoManifest`). This avoids rewriting megabytes of already-bundled shader blobs on
    /// Frame 0 of warm launches while keeping `dir` self-contained for any newly discovered PSOs.
    pub fn open_with_fallbacks(
        dir: impl Into<PathBuf>,
        fallback_dirs: Vec<PathBuf>,
    ) -> Result<Self, String> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(RECORDS_FILE);
        let existing = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let (entries, clean) = parse_records(&existing);
        if !clean {
            log::warn!(
                target: "d3d",
                "pso manifest {}: ignoring torn tail after {} record(s)",
                path.display(),
                entries.len()
            );
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut seen = HashSet::with_capacity(entries.len());
        let mut own_keys = HashSet::with_capacity(entries.len());
        let mut stored_blobs = HashSet::new();
        for e in &entries {
            seen.insert(e.key);
            own_keys.insert(e.key);
            e.recipe.visit_blob_hashes(|h| {
                stored_blobs.insert(h);
            });
        }
        let initial_own_digest = compute_entries_digest(&entries);
        let mut active_fallbacks = Vec::new();
        for fb in fallback_dirs {
            if fb == dir {
                continue;
            }
            if let Ok(m) = PsoManifest::load(&fb) {
                seen.reserve(m.entries.len());
                for e in &m.entries {
                    seen.insert(e.key);
                }
                active_fallbacks.push(fb);
            }
        }
        Ok(Self {
            dir,
            fallback_dirs: active_fallbacks,
            file: Mutex::new(file),
            seen: RwLock::new(seen),
            initial_own_digest,
            own_keys: Mutex::new(own_keys),
            appended_in_session: AtomicUsize::new(0),
            recorded_with_nonzero_tbuf: AtomicBool::new(false),
            stored_blobs: Mutex::new(stored_blobs),
            rs_hash_cache: RwLock::new(HashMap::new()),
            pending_icb: Mutex::new(HashMap::new()),
        })
    }

    /// `PORT_PSO_MANIFEST` / `AW2_PSO_MANIFEST` = dir or `off`/`0`/empty to disable.
    /// Default: `<pso cache root>/pso_manifest` when disk PSO caching is enabled.
    pub fn from_env() -> Option<Self> {
        if dxil_metal::precompiled::active().is_some() {
            return None;
        }
        let dir = match std::env::var_os("PORT_PSO_MANIFEST")
            .or_else(|| std::env::var_os("AW2_PSO_MANIFEST"))
        {
            Some(v) if v.is_empty() || v == "0" || v == "off" => return None,
            Some(v) => PathBuf::from(v),
            None => PipelineCacheConfig::from_env().dir?.join("pso_manifest"),
        };
        match Self::open_with_fallbacks(&dir, PsoManifest::discover_fallback_dirs()) {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn!(target: "d3d", "pso manifest disabled: {e}");
                None
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.seen.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn ensure_blob_with_hash(&self, h: u128, bytes: &[u8]) -> Result<(), String> {
        if self.stored_blobs.lock().unwrap().contains(&h) {
            return Ok(());
        }
        write_atomic_once(&blob_path(&self.dir, h), bytes)?;
        self.stored_blobs.lock().unwrap().insert(h);
        Ok(())
    }

    fn ensure_blob_from_fallbacks(&self, h: u128) -> Result<(), String> {
        if self.stored_blobs.lock().unwrap().contains(&h) {
            return Ok(());
        }
        let dst = blob_path(&self.dir, h);
        if dst.is_file() {
            self.stored_blobs.lock().unwrap().insert(h);
            return Ok(());
        }
        for fb in &self.fallback_dirs {
            let src = blob_path(fb, h);
            if let Ok(bytes) = std::fs::read(&src) {
                if hash128(&bytes) == h {
                    write_atomic_once(&dst, &bytes)?;
                    self.stored_blobs.lock().unwrap().insert(h);
                    return Ok(());
                }
            }
        }
        Err(format!("missing blob {:032x} in {} and fallback manifests", h, self.dir.display()))
    }

    fn resolve_rs_hash(&self, rs: &RootSignature) -> u128 {
        let canonical = rs.hash();
        if let Some(&blob_h) = self.rs_hash_cache.read().unwrap().get(&canonical) {
            return blob_h;
        }
        let rs_blob = rs.desc().to_rts0();
        let blob_h = hash128(&rs_blob);
        self.rs_hash_cache.write().unwrap().insert(canonical, blob_h);
        blob_h
    }

    fn ensure_rs_blob(&self, rs: &RootSignature, rs_hash: u128) -> Result<(), String> {
        if self.stored_blobs.lock().unwrap().contains(&rs_hash) {
            return Ok(());
        }
        let rs_blob = rs.desc().to_rts0();
        self.ensure_blob_with_hash(rs_hash, &rs_blob)
    }

    /// Fast-path deduplication: checks `seen` BEFORE writing root-signature or shader blobs to
    /// disk, so warm runs (including bundled fallback manifests) do zero `stat()`/`write()`
    /// syscalls and zero `to_rts0()` allocations per PSO.
    fn record_recipe_with_blobs(
        &self,
        rs: &RootSignature,
        rs_hash: u128,
        recipe: PsoRecipe,
        blobs: &[(u128, &[u8])],
    ) -> Result<bool, String> {
        let payload = encode_recipe(&recipe);
        let key = hash128(&payload);
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        self.ensure_rs_blob(rs, rs_hash)?;
        for &(h, bytes) in blobs {
            self.ensure_blob_with_hash(h, bytes)?;
        }
        self.append_encoded_record(key, &payload)
    }

    fn record_recipe_with_fallback_blobs(&self, recipe: PsoRecipe) -> Result<bool, String> {
        let payload = encode_recipe(&recipe);
        let key = hash128(&payload);
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        let mut hashes = Vec::new();
        recipe.visit_blob_hashes(|h| hashes.push(h));
        for h in hashes {
            self.ensure_blob_from_fallbacks(h)?;
        }
        self.append_encoded_record(key, &payload)
    }

    fn append_encoded_record(&self, key: u128, payload: &[u8]) -> Result<bool, String> {
        let rec = encode_framed_payload(payload);
        let mut seen = self.seen.write().unwrap();
        if !seen.insert(key) {
            return Ok(false);
        }
        self.file
            .lock()
            .unwrap()
            .write_all(&rec)
            .map_err(|e| format!("{}: {e}", self.dir.join(RECORDS_FILE).display()))?;
        if crate::metal::views::active_sw_typed_masks() != (0, 0) {
            self.recorded_with_nonzero_tbuf.store(true, Ordering::Release);
        }
        self.own_keys.lock().unwrap().insert(key);
        self.appended_in_session.fetch_add(1, Ordering::AcqRel);
        Ok(true)
    }

    pub(crate) fn record_sm13(
        &self,
        key: u128,
        payload: &[u8],
        stages: [(u128, &[u8]); 2],
    ) -> Result<bool, String> {
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        for (hash, bytes) in stages {
            self.ensure_blob_with_hash(hash, bytes)?;
        }
        self.append_encoded_record(key, payload)
    }

    /// Record a successfully linked GL program with its original source bytes.
    pub fn record_opengl(
        &self,
        stages: &[(&dxil_metal::CompiledShader, &str)],
    ) -> Result<bool, String> {
        let state = dxil_metal::pso_manifest::OpenGlRecipe::from_compiled(stages)?;
        let payload = encode_recipe(&PsoRecipe::OpenGl { state: Box::new(state) });
        let key = hash128(&payload);
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        for (_, source) in stages {
            let bytes = source.as_bytes();
            self.ensure_blob_with_hash(hash128(bytes), bytes)?;
        }
        self.append_encoded_record(key, &payload)
    }

    /// Record a successfully linked native Vulkan pipeline with its original SPIR-V blobs.
    pub fn record_vulkan(
        &self,
        state: &dxil_metal::pso_manifest::VulkanRecipe,
        blobs: &[(u128, &[u8])],
    ) -> Result<bool, String> {
        let payload = encode_recipe(&PsoRecipe::Vulkan {
            state: Box::new(state.clone()),
        });
        let key = hash128(&payload);
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        for &(hash, bytes) in blobs {
            self.ensure_blob_with_hash(hash, bytes)?;
        }
        self.append_encoded_record(key, &payload)
    }

    /// Record a resolved executable state, including all local roots and linked libraries.
    pub fn record_raytracing(&self, desc: &StateObjectDesc) -> Result<bool, String> {
        self.record_ray_capture(&RayCapture::new(desc)?)
    }

    pub(crate) fn record_ray_capture(&self, capture: &RayCapture) -> Result<bool, String> {
        if self.seen.read().unwrap().contains(&capture.key) {
            return Ok(false);
        }
        for (&hash, bytes) in &capture.blobs {
            self.ensure_blob_with_hash(hash, bytes)?;
        }
        self.append_encoded_record(capture.key, &capture.payload)
    }

    pub fn record_compute(
        &self,
        rs: &RootSignature,
        cs_dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<bool, String> {
        let rs_hash = self.resolve_rs_hash(rs);
        let cs_hash = hash128(cs_dxil);
        self.record_recipe_with_blobs(
            rs,
            rs_hash,
            PsoRecipe::Compute { rs_hash, cs_hash, pin_tg, immut_opt },
            &[(cs_hash, cs_dxil)],
        )
    }

    pub fn record_graphics(
        &self,
        rs: &RootSignature,
        d: &GraphicsDesc,
        lazy_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<bool, String> {
        self.record_graphics_with_icb(rs, d, lazy_icb, !lazy_icb, immut_opt, pso_opt_v2, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_graphics_with_icb(
        &self,
        rs: &RootSignature,
        d: &GraphicsDesc,
        lazy_icb: bool,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
        icb_key: Option<u128>,
    ) -> Result<bool, String> {
        let rs_hash = self.resolve_rs_hash(rs);
        let vs_hash = hash128(d.vs);
        let ps_hash = d.ps.map(hash128);
        let recipe = PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            blend: blend_to_portable(d.blend),
            sample_mask: d.sample_mask,
            input_layout: d.input_layout.clone(),
            strip_cut: d.strip_cut,
            topology_type: d.topology_type,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count,
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
        };
        if lazy_icb && !with_icb {
            if let Some(k) = icb_key {
                let mut icb_recipe = recipe.clone();
                if let PsoRecipe::Graphics { with_icb: ref mut flag, .. } = icb_recipe {
                    *flag = true;
                }
                self.pending_icb.lock().unwrap().insert(k, icb_recipe);
            }
        }
        let mut blobs: Vec<(u128, &[u8])> = Vec::with_capacity(2);
        blobs.push((vs_hash, d.vs));
        if let (Some(h), Some(b)) = (ps_hash, d.ps) {
            blobs.push((h, b));
        }
        self.record_recipe_with_blobs(rs, rs_hash, recipe, &blobs)
    }

    /// Record the `with_icb = true` variant of a previously registered lazy-ICB graphics
    /// pipeline when `GraphicsPipeline::icb_pso()` is demanded at runtime.
    pub fn record_graphics_icb_by_key(&self, icb_key: u128) -> Result<bool, String> {
        self.record_pending_icb(icb_key)
    }

    fn record_pending_icb(&self, icb_key: u128) -> Result<bool, String> {
        let recipe = self.pending_icb.lock().unwrap().remove(&icb_key);
        let Some(recipe) = recipe else {
            return Ok(false);
        };
        self.record_recipe_with_fallback_blobs(recipe)
    }

    pub fn record_mesh(
        &self,
        rs: &RootSignature,
        d: &MeshDesc,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<bool, String> {
        self.record_mesh_with_icb(rs, d, false, immut_opt, pso_opt_v2)
    }

    pub fn record_mesh_with_icb(
        &self,
        rs: &RootSignature,
        d: &MeshDesc,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<bool, String> {
        self.record_mesh_request(rs, d, with_icb, immut_opt, pso_opt_v2, None)
    }

    fn record_mesh_request(
        &self,
        rs: &RootSignature,
        d: &MeshDesc,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
        icb_key: Option<u128>,
    ) -> Result<bool, String> {
        let rs_hash = self.resolve_rs_hash(rs);
        let as_hash = d.amplification.map(hash128);
        let ms_hash = hash128(d.mesh);
        let ps_hash = d.pixel.map(hash128);
        let mut blobs: Vec<(u128, &[u8])> = Vec::with_capacity(3);
        if let (Some(h), Some(b)) = (as_hash, d.amplification) {
            blobs.push((h, b));
        }
        blobs.push((ms_hash, d.mesh));
        if let (Some(h), Some(b)) = (ps_hash, d.pixel) {
            blobs.push((h, b));
        }
        let mut recipe = PsoRecipe::Mesh {
            rs_hash,
            as_hash,
            ms_hash,
            ps_hash,
            blend: blend_to_portable(d.blend),
            sample_mask: d.sample_mask,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count,
            with_icb,
            immut_opt,
            pso_opt_v2,
        };
        let recorded = self.record_recipe_with_blobs(rs, rs_hash, recipe.clone(), &blobs)?;
        if let Some(key) = icb_key {
            if let PsoRecipe::Mesh { with_icb, .. } = &mut recipe {
                *with_icb = true;
            }
            self.pending_icb.lock().unwrap().insert(key, recipe);
        }
        Ok(recorded)
    }

    pub fn record_geometry(
        &self,
        rs: &RootSignature,
        d: &GraphicsDesc,
        gs_dxil: &[u8],
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<bool, String> {
        let rs_hash = self.resolve_rs_hash(rs);
        let vs_hash = hash128(d.vs);
        let gs_hash = hash128(gs_dxil);
        let ps_hash = d.ps.map(hash128);
        let mut blobs: Vec<(u128, &[u8])> = Vec::with_capacity(3);
        blobs.push((vs_hash, d.vs));
        blobs.push((gs_hash, gs_dxil));
        if let (Some(h), Some(b)) = (ps_hash, d.ps) {
            blobs.push((h, b));
        }
        self.record_recipe_with_blobs(
            rs,
            rs_hash,
            PsoRecipe::Geometry {
                rs_hash,
                vs_hash,
                gs_hash,
                ps_hash,
                blend: blend_to_portable(d.blend),
                sample_mask: d.sample_mask,
                input_layout: d.input_layout.clone(),
                strip_cut: d.strip_cut,
                topology_type: d.topology_type,
                rtv_formats: d.rtv_formats.clone(),
                dsv_format: d.dsv_format,
                sample_count: d.sample_count,
                immut_opt,
                pso_opt_v2,
            },
            &blobs,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_tessellation(
        &self,
        rs: &RootSignature,
        d: &GraphicsDesc,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<bool, String> {
        let rs_hash = self.resolve_rs_hash(rs);
        let vs_hash = hash128(d.vs);
        let hs_hash = hash128(hs_dxil);
        let ds_hash = hash128(ds_dxil);
        let gs_hash = gs_dxil.map(hash128);
        let ps_hash = d.ps.map(hash128);
        let mut blobs: Vec<(u128, &[u8])> = Vec::with_capacity(5);
        blobs.push((vs_hash, d.vs));
        blobs.push((hs_hash, hs_dxil));
        blobs.push((ds_hash, ds_dxil));
        if let (Some(h), Some(b)) = (gs_hash, gs_dxil) {
            blobs.push((h, b));
        }
        if let (Some(h), Some(b)) = (ps_hash, d.ps) {
            blobs.push((h, b));
        }
        self.record_recipe_with_blobs(
            rs,
            rs_hash,
            PsoRecipe::Tessellation {
                rs_hash,
                vs_hash,
                hs_hash,
                ds_hash,
                gs_hash,
                ps_hash,
                blend: blend_to_portable(d.blend),
                sample_mask: d.sample_mask,
                input_layout: d.input_layout.clone(),
                strip_cut: d.strip_cut,
                topology_type: d.topology_type,
                rtv_formats: d.rtv_formats.clone(),
                dsv_format: d.dsv_format,
                sample_count: d.sample_count,
                immut_opt,
                pso_opt_v2,
            },
            &blobs,
        )
    }
}

/// Scopes default writable `PORT_PSO_MANIFEST` and `PORT_SHADER_MANIFEST` per game
/// (`<pso_cache>/pso_manifests/<sanitized_id>` and `<shader_cache>/manifests/<sanitized_id>`)
/// when a `game.toml` `[app] id` is present and neither env var was explicitly overridden.
static AUTO_SCOPED_PSO_MANIFEST: AtomicBool = AtomicBool::new(false);
static AUTO_SCOPED_SHADER_MANIFEST: AtomicBool = AtomicBool::new(false);

pub fn scope_default_manifests_for_app_id(app_id: &str) {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return;
    }
    if std::env::var_os("PORT_PSO_MANIFEST").is_none()
        && std::env::var_os("AW2_PSO_MANIFEST").is_none()
    {
        if let Some(pso_root) = PipelineCacheConfig::from_env().dir {
            let per_game = dxil_metal::pso_manifest::per_game_manifest_dir(&pso_root, trimmed);
            std::env::set_var("PORT_PSO_MANIFEST", &per_game);
            std::env::set_var("AW2_PSO_MANIFEST", &per_game);
            AUTO_SCOPED_PSO_MANIFEST.store(true, Ordering::Relaxed);
        }
    } else {
        AUTO_SCOPED_PSO_MANIFEST.store(false, Ordering::Relaxed);
    }
    if std::env::var_os("PORT_SHADER_MANIFEST").is_none()
        && std::env::var_os("AW2_SHADER_MANIFEST").is_none()
    {
        if let Some(shader_root) = dxil_metal::CacheConfig::from_env().disk_dir {
            let per_game =
                dxil_metal::pso_manifest::per_game_shader_manifest_dir(&shader_root, trimmed);
            std::env::set_var("PORT_SHADER_MANIFEST", &per_game);
            std::env::set_var("AW2_SHADER_MANIFEST", &per_game);
            AUTO_SCOPED_SHADER_MANIFEST.store(true, Ordering::Relaxed);
        }
    } else {
        AUTO_SCOPED_SHADER_MANIFEST.store(false, Ordering::Relaxed);
    }
}

static GLOBAL_WRITER: OnceLock<Option<PsoManifestWriter>> = OnceLock::new();

/// Process-wide PSO manifest writer (returns `None` when disabled or unwritable).
pub fn global_writer() -> Option<&'static PsoManifestWriter> {
    GLOBAL_WRITER.get_or_init(PsoManifestWriter::from_env).as_ref()
}

// A portable recipe digest deliberately excludes compiler choices. In a shared
// development PSO cache a warm marker must also name the exact pf2 tool set.
// Keep MSC's existing ledger and the portable capture digest byte-compatible.
fn ledger_key(digest: u128, namespace: &str) -> u128 {
    if digest == 0 || dxil_metal::CompilerPolicy::from_namespace(namespace).is_none() {
        return digest;
    }
    let mut h = dxil_metal::hash::KeyHasher::new("port-factory/prewarmed/v2");
    h.bytes(namespace.as_bytes()).u128(digest);
    h.finish()
}

fn active_ledger_key(digest: u128) -> Result<u128, dxil_metal::Error> {
    let namespace = match dxil_metal::precompiled::active() {
        Some(bundle) => bundle.namespace.as_str(),
        // The default MSC ledger predates namespaces. Preserve its warm
        // fast path without starting a compiler just to read the marker.
        None if dxil_metal::CompilerPolicy::from_env()? == dxil_metal::CompilerPolicy::Msc
            && std::env::var_os("PORT_SHADER_FINGERPRINT").is_none()
            && std::env::var_os("AW2_SHADER_FINGERPRINT").is_none() =>
        {
            return Ok(digest)
        }
        None => ShaderPipeline::global()?.converter_fingerprint(),
    };
    Ok(ledger_key(digest, namespace))
}

fn is_prewarmed(cache: &PipelineCache, digest: u128) -> bool {
    active_ledger_key(digest).is_ok_and(|key| cache.is_manifest_prewarmed(key))
}

fn mark_prewarmed(cache: &PipelineCache, digest: u128) -> Result<(), dxil_metal::Error> {
    cache.mark_manifest_prewarmed(active_ledger_key(digest)?)
}

/// Called after a clean final [`PipelineCache::flush`] at process exit: if the writable manifest
/// started either empty or already prewarmed on this device, appended new recipes whose Metal
/// pipelines were built and just durably flushed (with default `(0, 0)` typed-buffer masks), and
/// suffered no concurrent external appends, advances `prewarmed_manifests.txt` to the new digest
/// so the next launch hits the <1 ms warm fast path without rescanning.
pub(crate) fn note_session_flushed(cache: &PipelineCache) {
    let Some(Some(w)) = GLOBAL_WRITER.get() else {
        return;
    };
    if w.appended_in_session.load(Ordering::Acquire) == 0
        || w.recorded_with_nonzero_tbuf.load(Ordering::Acquire)
    {
        return;
    }
    if w.initial_own_digest != 0 && !is_prewarmed(cache, w.initial_own_digest) {
        return;
    }
    let expected_digest = {
        let keys = w.own_keys.lock().unwrap();
        compute_keys_digest(keys.iter().copied())
    };
    if expected_digest == 0 || is_prewarmed(cache, expected_digest) {
        return;
    }
    if manifest_dir_digest(w.dir()).ok() == Some(expected_digest) {
        if let Err(e) = mark_prewarmed(cache, expected_digest) {
            log::warn!(target: "d3d", "pso manifest: advance prewarmed ledger on exit failed: {e}");
        }
    }
}

pub(crate) fn note_compute(rs: &RootSignature, cs_dxil: &[u8], pin_tg: bool, immut_opt: bool) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) = w.record_compute(rs, cs_dxil, pin_tg, immut_opt) {
            log::warn!(target: "d3d", "pso manifest compute record failed: {e}");
        }
    }
}

pub(crate) fn note_graphics(
    rs: &RootSignature,
    d: &GraphicsDesc,
    lazy_icb: bool,
    immut_opt: bool,
    pso_opt_v2: bool,
    icb_key: Option<u128>,
) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) =
            w.record_graphics_with_icb(rs, d, lazy_icb, !lazy_icb, immut_opt, pso_opt_v2, icb_key)
        {
            log::warn!(target: "d3d", "pso manifest graphics record failed: {e}");
        }
    }
}

pub(crate) fn note_graphics_icb(icb_key: u128) {
    note_lazy_icb(icb_key);
}

pub(crate) fn note_lazy_icb(icb_key: u128) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) = w.record_pending_icb(icb_key) {
            log::warn!(target: "d3d", "pso manifest ICB record failed: {e}");
        }
    }
}

pub(crate) fn note_mesh(
    rs: &RootSignature,
    d: &MeshDesc,
    immut_opt: bool,
    pso_opt_v2: bool,
    icb_key: Option<u128>,
) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) = w.record_mesh_request(rs, d, false, immut_opt, pso_opt_v2, icb_key) {
            log::warn!(target: "d3d", "pso manifest mesh record failed: {e}");
        }
    }
}

pub(crate) fn note_geometry(
    rs: &RootSignature,
    d: &GraphicsDesc,
    gs_dxil: &[u8],
    immut_opt: bool,
    pso_opt_v2: bool,
) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) = w.record_geometry(rs, d, gs_dxil, immut_opt, pso_opt_v2) {
            log::warn!(target: "d3d", "pso manifest geometry record failed: {e}");
        }
    }
}

pub(crate) fn note_tessellation(
    rs: &RootSignature,
    d: &GraphicsDesc,
    hs_dxil: &[u8],
    ds_dxil: &[u8],
    gs_dxil: Option<&[u8]>,
    immut_opt: bool,
    pso_opt_v2: bool,
) {
    if is_prewarming() {
        return;
    }
    if let Some(w) = global_writer() {
        if let Err(e) =
            w.record_tessellation(rs, d, hs_dxil, ds_dxil, gs_dxil, immut_opt, pso_opt_v2)
        {
            log::warn!(target: "d3d", "pso manifest tessellation record failed: {e}");
        }
    }
}

/// Loaded PSO manifest directory (read-only).
pub struct PsoManifest {
    dir: PathBuf,
    pub entries: Vec<PsoManifestEntry>,
}

impl PsoManifest {
    /// Discovers read-only bundled/fallback PSO manifest directories (`PORT_PSO_MANIFEST_FALLBACK`,
    /// `<PORT_SHADER_CACHE_FALLBACK>/pso/pso_manifest`, and app-bundle `Resources/ShaderCache`).
    pub fn discover_fallback_dirs() -> Vec<PathBuf> {
        if let Some(bundle) = dxil_metal::precompiled::active() {
            return (bundle.recipes != 0)
                .then(|| bundle.root.join(dxil_metal::precompiled::RECIPES))
                .into_iter()
                .collect();
        }
        let mut out = Vec::new();
        let mut push_if_valid = |d: PathBuf| {
            if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
                out.push(d);
            }
        };
        if let Some(v) = std::env::var_os("PORT_PSO_MANIFEST_FALLBACK").filter(|v| !v.is_empty()) {
            push_if_valid(PathBuf::from(v));
        }
        if let Some(v) = std::env::var_os("PORT_SHADER_CACHE_FALLBACK").filter(|v| !v.is_empty()) {
            let disabled = v.to_str().is_some_and(|s| {
                let t = s.trim();
                t == "0" || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("none")
            });
            if disabled {
                return out;
            }
            push_if_valid(PathBuf::from(v).join("pso/pso_manifest"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                push_if_valid(parent.join("ShaderCache/pso/pso_manifest"));
                push_if_valid(parent.join("../Resources/ShaderCache/pso/pso_manifest"));
            }
        }
        out
    }

    /// Discovers existing PSO manifest directories in priority order: writable user manifest(s)
    /// (`PORT_PSO_MANIFEST` / `AW2_PSO_MANIFEST`, or `<pso cache>/pso_manifest` + per-game
    /// `<pso cache>/pso_manifests/<id>`) plus any read-only bundled fallback directories.
    pub fn discover_dirs() -> Vec<PathBuf> {
        if dxil_metal::precompiled::active().is_some() {
            return Self::discover_fallback_dirs();
        }
        let mut out = Vec::new();
        let mut push_if_valid = |d: PathBuf| {
            if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
                out.push(d);
            }
        };
        match std::env::var_os("PORT_PSO_MANIFEST")
            .or_else(|| std::env::var_os("AW2_PSO_MANIFEST"))
        {
            Some(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => {
                return out;
            }
            Some(v) => push_if_valid(PathBuf::from(v)),
            None => {
                if let Some(d) = PipelineCacheConfig::from_env().dir {
                    push_if_valid(d.join("pso_manifest"));
                    if let Ok(rd) = std::fs::read_dir(d.join("pso_manifests")) {
                        let mut subs: Vec<PathBuf> = rd
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.is_dir())
                            .collect();
                        subs.sort();
                        for sub in subs {
                            push_if_valid(sub);
                        }
                    }
                }
            }
        }
        for fb in Self::discover_fallback_dirs() {
            push_if_valid(fb);
        }
        out
    }

    pub fn load(dir: impl Into<PathBuf>) -> Result<Self, String> {
        Self::load_records(dir.into(), false)
    }

    fn load_records(dir: PathBuf, strict: bool) -> Result<Self, String> {
        let path = dir.join(RECORDS_FILE);
        let (entries, clean) = if strict {
            let m = dxil_metal::pso_manifest::PortablePsoManifest::load(&dir)?;
            (m.entries, m.clean_tail)
        } else {
            let b = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            parse_records(&b)
        };
        if !clean {
            if strict {
                return Err(format!(
                    "{}: invalid or incomplete recipe after {} record(s)",
                    path.display(), entries.len()
                ));
            }
            log::warn!(
                target: "d3d",
                "pso manifest {}: ignoring torn tail after {} record(s)",
                path.display(),
                entries.len()
            );
        }
        Ok(Self { dir, entries })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn content_digest(&self) -> u128 {
        compute_entries_digest(&self.entries)
    }

    pub fn read_blob(&self, hash: u128) -> Result<Vec<u8>, String> {
        if ShaderPipeline::requires_precompiled() {
            return dxil_metal::pso_manifest::PortablePsoManifest::read_blob_in(&self.dir, hash);
        }
        let p = blob_path(&self.dir, hash);
        let b = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        if hash128(&b) != hash {
            return Err(format!("{}: blob hash mismatch", p.display()));
        }
        Ok(b)
    }
}

// ---------------------------------------------------------------------------
// Parallel cold-device / unseen-manifest prewarmer + archive-only verifier
// ---------------------------------------------------------------------------

/// Progress update emitted during [`prewarm_for_current_device_with_progress`].
#[derive(Debug, Clone)]
pub struct PrewarmProgress {
    pub stage: &'static str,
    pub done: usize,
    pub total: usize,
    pub device_identity: String,
}

/// Discovers PSO manifest directories eligible for automatic warm-launch selective repair:
/// the active writable manifest (`PORT_PSO_MANIFEST` / `AW2_PSO_MANIFEST`, which
/// `scope_default_manifests_for_app_id` scopes per game when a `game.toml` `[app] id` is set,
/// or the unscoped default `<pso cache>/pso_manifest`) plus all read-only bundled fallback
/// directories. When `PORT_PSO_MANIFEST` is unset, unrelated per-game `<pso cache>/pso_manifests/*`
/// directories are intentionally excluded so raw `--pe` runs do not prewarm other titles.
pub(crate) fn discover_warm_launch_pso_dirs() -> Vec<PathBuf> {
    if dxil_metal::precompiled::active().is_some() {
        return PsoManifest::discover_dirs();
    }
    let mut out = Vec::new();
    let mut push_if_valid = |d: PathBuf| {
        if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
            out.push(d);
        }
    };
    match std::env::var_os("PORT_PSO_MANIFEST")
        .or_else(|| std::env::var_os("AW2_PSO_MANIFEST"))
    {
        Some(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => {
            return out;
        }
        Some(v) => push_if_valid(PathBuf::from(v)),
        None => {
            if let Some(d) = PipelineCacheConfig::from_env().dir {
                push_if_valid(d.join("pso_manifest"));
            }
        }
    }
    for fb in PsoManifest::discover_fallback_dirs() {
        push_if_valid(fb);
    }
    out
}

fn unseen_pso_dirs_with_digests(
    cache: &PipelineCache,
    candidate_dirs: &[PathBuf],
) -> Result<Vec<(PathBuf, u128)>, String> {
    let mut unseen = Vec::new();
    for dir in candidate_dirs {
        let m = match dxil_metal::pso_manifest::PortablePsoManifest::load(dir) {
            Ok(m) => m,
            Err(e) if ShaderPipeline::requires_precompiled() => return Err(e),
            Err(_) => continue,
        };
        if !m.clean_tail && ShaderPipeline::requires_precompiled() {
            return Err(format!("{}: torn or corrupt PSO manifest", dir.display()));
        }
        let d = m.content_digest();
        // The same input manifest can produce different specialized ray links
        // or SM1–3 libraries. A live draw's archive cannot cover a portable pair.
        let links_covered = || m.entries.iter().all(|entry| match &entry.recipe {
            PsoRecipe::Raytracing { state } => {
                ray_link::warm_link_covered(cache, state, entry.key, |h| m.read_blob(h))
            }
            PsoRecipe::Sm13 { state } => super::sm13::expected_key(state, entry.key, |h| m.read_blob(h))
                .is_ok_and(|key| cache.has_indexed_render_key(key)),
            PsoRecipe::OpenGl { state } => expected_opengl_key(state, |h| m.read_blob(h))
                .is_ok_and(|key| match key {
                    ExpectedCacheKey::Compute(k) => cache.has_indexed_compute_key(k),
                    ExpectedCacheKey::Render(k) => cache.has_indexed_render_key(k),
                }),
            PsoRecipe::Vulkan { state } => expected_vulkan_key(state, |h| m.read_blob(h))
                .is_ok_and(|key| match key {
                    ExpectedCacheKey::Compute(k) => cache.has_indexed_compute_key(k),
                    ExpectedCacheKey::Render(k) => cache.has_indexed_render_key(k),
                }),
            _ => true,
        });
        if d != 0 && (!is_prewarmed(cache, d) || !links_covered()) {
            unseen.push((dir.clone(), d));
        }
    }
    Ok(unseen)
}

mod keys;
pub use keys::{sealed_recipe_keys, RecipeKeys};

/// Key namespace and value for one expected device pipeline.
/// Equality includes the namespace, even when both hashes are identical.
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
pub enum ExpectedCacheKey {
    Compute(u128),
    Render(u128),
}

struct SelectiveRepairPlan {
    manifests: Vec<PsoManifest>,
    total_items: usize,
    already_covered: usize,
    missing_items: Vec<(usize, PsoManifestEntry)>,
}

struct CachedRepairPlan {
    cache_ptr: usize,
    unseen: Vec<(PathBuf, u128)>,
    archives_loaded: usize,
    indexed_keys: usize,
    plan: SelectiveRepairPlan,
}

static CACHED_REPAIR_PLAN: Mutex<Option<CachedRepairPlan>> = Mutex::new(None);

fn expected_opengl_key(
    state: &dxil_metal::pso_manifest::OpenGlRecipe,
    read: impl FnMut(u128) -> Result<Vec<u8>, String>,
) -> Result<ExpectedCacheKey, String> {
    let shaders = dxil_metal::cache::run_cache_only(|| {
        let pipe = ShaderPipeline::opengl_global().map_err(|e| e.to_string())?;
        state.compile(pipe, read)
    })?;
    let key = super::opengl::pipeline_key(&shaders.iter().map(AsRef::as_ref).collect::<Vec<_>>());
    Ok(if state.is_compute() {
        ExpectedCacheKey::Compute(key)
    } else {
        ExpectedCacheKey::Render(key)
    })
}

/// Callbacks registered by `vulkan-metal` so `PsoRecipe::Vulkan` participates in
/// the unified `PipelineCache` (`MTL4Archive`) without a circular dependency on `vulkan-metal`.
#[derive(Clone, Copy)]
pub struct VulkanPsoHooks {
    pub expected_key: fn(
        &dxil_metal::pso_manifest::VulkanRecipe,
        &[&dxil_metal::CompiledShader],
    ) -> Result<ExpectedCacheKey, String>,
    pub replay: fn(
        &PipelineCache,
        &dxil_metal::pso_manifest::VulkanRecipe,
        &[&dxil_metal::CompiledShader],
    ) -> Result<(), String>,
}

static VULKAN_PSO_HOOKS: std::sync::OnceLock<VulkanPsoHooks> = std::sync::OnceLock::new();

pub fn register_vulkan_pso_hooks(hooks: VulkanPsoHooks) {
    let _ = VULKAN_PSO_HOOKS.set(hooks);
}

fn vulkan_pso_hooks() -> Result<VulkanPsoHooks, String> {
    VULKAN_PSO_HOOKS
        .get()
        .copied()
        .ok_or_else(|| "vulkan-metal PSO hooks are not registered".to_string())
}

fn expected_vulkan_key(
    state: &dxil_metal::pso_manifest::VulkanRecipe,
    read: impl FnMut(u128) -> Result<Vec<u8>, String>,
) -> Result<ExpectedCacheKey, String> {
    let hooks = vulkan_pso_hooks()?;
    let shaders = dxil_metal::cache::run_cache_only(|| {
        let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
        state.compile(pipe, read)
    })?;
    let stages: Vec<_> = shaders.iter().map(AsRef::as_ref).collect();
    (hooks.expected_key)(state, &stages)
}

fn expected_keys_for_recipe(
    m: &PsoManifest,
    entry: &PsoManifestEntry,
    load_rs: &impl Fn(&PsoManifest, u128) -> Result<Arc<RootSignature>, String>,
) -> Result<Vec<ExpectedCacheKey>, String> {
    match &entry.recipe {
        PsoRecipe::Sm13 { state } => {
            let key = super::sm13::expected_key(state, entry.key, |h| m.read_blob(h))?;
            Ok(vec![ExpectedCacheKey::Render(key)])
        }
        PsoRecipe::OpenGl { state } => Ok(vec![expected_opengl_key(state, |h| m.read_blob(h))?]),
        PsoRecipe::Vulkan { state } => Ok(vec![expected_vulkan_key(state, |h| m.read_blob(h))?]),
        PsoRecipe::Raytracing { state } => {
            let key = ray_link::expected_key(state, entry.key, |h| m.read_blob(h))?;
            Ok(vec![ExpectedCacheKey::Compute(key)])
        }
        PsoRecipe::Compute { rs_hash, cs_hash, pin_tg, immut_opt } => {
            let rs = load_rs(m, *rs_hash)?;
            let dxil = m.read_blob(*cs_hash)?;
            let keys = ComputePipeline::expected_cache_keys(&rs, &dxil, *pin_tg, *immut_opt)?;
            Ok(keys.into_iter().map(ExpectedCacheKey::Compute).collect())
        }
        PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => {
            let rs = load_rs(m, *rs_hash)?;
            let vs = m.read_blob(*vs_hash)?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            let keys = GraphicsPipeline::expected_cache_keys(
                &rs,
                &gd,
                *lazy_icb,
                *with_icb,
                *immut_opt,
                opt_v2,
            )?;
            Ok(keys.into_iter().map(ExpectedCacheKey::Render).collect())
        }
        PsoRecipe::Mesh {
            rs_hash,
            as_hash,
            ms_hash,
            ps_hash,
            blend,
            sample_mask,
            rtv_formats,
            dsv_format,
            sample_count,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => {
            let rs = load_rs(m, *rs_hash)?;
            let as_b = as_hash.map(|h| m.read_blob(h)).transpose()?;
            let ms_b = m.read_blob(*ms_hash)?;
            let ps_b = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let md = MeshDesc {
                amplification: as_b.as_deref(),
                mesh: &ms_b,
                pixel: ps_b.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            MeshPipeline::expected_cache_keys(&rs, &md, *with_icb, *immut_opt, opt_v2)
        }
        PsoRecipe::Geometry {
            rs_hash,
            vs_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => {
            let rs = load_rs(m, *rs_hash)?;
            let vs = m.read_blob(*vs_hash)?;
            let gs = m.read_blob(*gs_hash)?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            let key = GraphicsPipeline::expected_geometry_cache_key(
                &rs,
                &gd,
                &gs,
                *immut_opt,
                opt_v2,
            )?;
            Ok(vec![ExpectedCacheKey::Render(key)])
        }
        PsoRecipe::Tessellation {
            rs_hash,
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => {
            let rs = load_rs(m, *rs_hash)?;
            let vs = m.read_blob(*vs_hash)?;
            let hs = m.read_blob(*hs_hash)?;
            let ds = m.read_blob(*ds_hash)?;
            let gs = gs_hash.map(|h| m.read_blob(h)).transpose()?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            let key = GraphicsPipeline::expected_tessellation_cache_key(
                &rs,
                &gd,
                &hs,
                &ds,
                gs.as_deref(),
                *immut_opt,
                opt_v2,
            )?;
            Ok(vec![ExpectedCacheKey::Render(key)])
        }
    }
}

/// Inspects which unique recipes across `manifest_dirs` are already covered by verified archive
/// indexes in `cache` (pure Rust + Tier-1 cache-only lookup; zero `MTLLibrary`, `MTL4Archive`,
/// or `MTL4Compiler` calls). Recipes with any missing Tier-1 entry, missing archive key, or
/// error are placed in `missing_items` in deterministic manifest order.
fn inspect_manifest_coverage(
    cache: &PipelineCache,
    manifest_dirs: &[PathBuf],
    jobs: usize,
) -> Result<SelectiveRepairPlan, String> {
    let (manifests, items) = load_prewarm_manifests(manifest_dirs)?;
    let total_items = items.len();
    if items.is_empty() || cache.indexed_key_count() == 0 {
        return Ok(SelectiveRepairPlan {
            manifests,
            total_items,
            already_covered: 0,
            missing_items: items,
        });
    }
    let shader_pipe = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    let rs_cache: Mutex<HashMap<u128, Arc<RootSignature>>> = Mutex::new(HashMap::new());
    let load_rs = |m: &PsoManifest, rs_hash: u128| -> Result<Arc<RootSignature>, String> {
        if let Some(rs) = rs_cache.lock().unwrap().get(&rs_hash) {
            return Ok(rs.clone());
        }
        let blob = m.read_blob(rs_hash)?;
        let rs = shader_pipe
            .root_signature(&blob)
            .map_err(|e| format!("root signature {rs_hash:032x}: {e}"))?;
        rs_cache.lock().unwrap().insert(rs_hash, rs.clone());
        Ok(rs)
    };

    let covered_flags: Vec<AtomicBool> = (0..total_items).map(|_| AtomicBool::new(false)).collect();
    let next_idx = AtomicUsize::new(0);
    let worker_count = jobs.max(1).min(total_items);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let _guard = PrewarmGuard::enter();
                dxil_metal::cache::run_cache_only(|| loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((m_idx, entry)) = items.get(i) else {
                        break;
                    };
                    let m = &manifests[*m_idx];
                    if let Ok(keys) = expected_keys_for_recipe(m, entry, &load_rs) {
                        let all_indexed = !keys.is_empty()
                            && keys.iter().all(|k| match *k {
                                ExpectedCacheKey::Compute(k) => cache.has_indexed_compute_key(k),
                                ExpectedCacheKey::Render(k) => cache.has_indexed_render_key(k),
                            });
                        if all_indexed {
                            covered_flags[i].store(true, Ordering::Relaxed);
                        }
                    }
                });
            });
        }
    });

    let mut already_covered = 0usize;
    let mut missing_items = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        if covered_flags[i].load(Ordering::Relaxed) {
            already_covered += 1;
        } else {
            missing_items.push(item);
        }
    }
    Ok(SelectiveRepairPlan { manifests, total_items, already_covered, missing_items })
}

fn mark_manifests_prewarmed(cache: &PipelineCache, manifests: &[PsoManifest]) {
    for m in manifests {
        let digest = m.content_digest();
        if digest != 0 {
            if let Err(e) = mark_prewarmed(cache, digest) {
                log::warn!(target: "d3d", "pso prewarm: mark ledger failed: {e}");
            }
        }
    }
}

/// Evaluates the warm-launch predicate against an explicit `PipelineCache` and `manifest_dirs`.
///
/// - On a cold device (`cache.is_cold_device()`), returns `true` whenever `manifest_dirs` is
///   non-empty.
/// - On an already populated device:
///   - Unsealed pf2 builds first resolve the actual compiler namespace.
///   - Known manifest digests can skip ordinary recipes. Ray links still check their exact
///     shader dependencies and archive index, probing an unindexed archive without compilation.
///   - Otherwise inspects recipe coverage via pure-Rust key derivation against `cache`'s
///     verified archive indexes:
///     - If 0 recipes are missing, marks those manifest digests prewarmed and returns `false`.
///     - If >= 1 recipe is missing, caches the selective repair plan and returns `true`.
pub fn warm_launch_prewarm_needed_in_cache(
    cache: &PipelineCache,
    manifest_dirs: &[PathBuf],
    only_if_cold: bool,
    jobs: usize,
) -> bool {
    if manifest_dirs.is_empty() {
        return false;
    }
    if !only_if_cold || cache.is_cold_device() {
        return true;
    }
    // Surface failures in the fallible prewarm pass instead of reporting warm.
    let Ok(unseen) = unseen_pso_dirs_with_digests(cache, manifest_dirs) else {
        return true;
    };
    if unseen.is_empty() {
        return false;
    }
    let unseen_dirs: Vec<PathBuf> = unseen.iter().map(|(d, _)| d.clone()).collect();
    let Ok(plan) = inspect_manifest_coverage(cache, &unseen_dirs, jobs) else {
        return true;
    };
    if plan.missing_items.is_empty() {
        mark_manifests_prewarmed(cache, &plan.manifests);
        log::info!(
            target: "d3d",
            "pso prewarm: verified {}/{} recipe(s) already indexed across {} manifest(s); marked prewarmed",
            plan.already_covered,
            plan.total_items,
            plan.manifests.len()
        );
        return false;
    }
    log::info!(
        target: "d3d",
        "pso prewarm: detected {}/{} missing recipe(s) across {} unseen manifest(s) on populated device; scheduling selective repair",
        plan.missing_items.len(),
        plan.total_items,
        plan.manifests.len()
    );
    *CACHED_REPAIR_PLAN.lock().unwrap() = Some(CachedRepairPlan {
        cache_ptr: cache as *const PipelineCache as usize,
        unseen,
        archives_loaded: cache.loaded_archive_count(),
        indexed_keys: cache.indexed_key_count(),
        plan,
    });
    true
}

/// Returns `Some(device_identity)` if manifests exist and prewarming or selective coverage repair
/// should run for `(only_if_cold)`. Uses recorded manifest digests and exact ray coverage for
/// fully warm titles, while inspecting unseen or changed writable and
/// bundled manifests on already populated devices so missing recipes are selectively repaired
/// before gameplay without popping up a progress window when 0 recipes are missing.
pub fn prewarm_needed(only_if_cold: bool) -> Option<String> {
    let pso_dirs = PsoManifest::discover_dirs();
    let shader_dirs = dxil_metal::manifest::Manifest::discover_dirs();
    if pso_dirs.is_empty() && shader_dirs.is_empty() {
        return None;
    }
    let cache = crate::metal::pipeline::pso_cache().ok()?;
    if only_if_cold && !cache.is_cold_device() {
        let warm_dirs = discover_warm_launch_pso_dirs();
        if !warm_launch_prewarm_needed_in_cache(cache, &warm_dirs, true, default_prewarm_jobs()) {
            return None;
        }
    }
    Some(cache.device_identity_str().to_string())
}

/// Strict archive-only verification report returned by [`verify_cache_hits_in_dir`] and
/// [`verify_cache_hits_for_current_device`].
#[derive(Debug, Clone, Default)]
pub struct PsoVerifyReport {
    pub device_identity: String,
    pub archives_loaded: usize,
    pub indexed_keys: usize,
    pub pso_total: usize,
    pub pso_hits: usize,
    pub pso_misses: usize,
    pub archive_hits: u64,
    pub memory_hits: u64,
    pub compiles: u64,
    pub tier1_total: usize,
    pub tier1_hits: usize,
    pub tier1_misses: usize,
    pub tier1_compiles: u64,
    pub elapsed_ms: u64,
}

impl PsoVerifyReport {
    pub fn passed(&self) -> bool {
        self.pso_misses == 0
            && self.compiles == 0
            && self.tier1_misses == 0
            && self.tier1_compiles == 0
    }
}

/// Summary returned by [`prewarm_for_current_device`] and [`prewarm_into_cache`].
#[derive(Debug, Clone, Default)]
pub struct PrewarmReport {
    pub device_identity: String,
    pub was_cold_device: bool,
    pub skipped_warm: bool,
    pub manifests_processed: usize,
    pub tier1_total: usize,
    pub tier1_compiled: usize,
    pub tier1_failed: usize,
    pub tier1_cache_hits: usize,
    pub tier1_new_compiles: usize,
    pub tier1_stage_reuses: usize,
    pub tier1_native_probes: usize,
    pub tier1_native_probe_hits: usize,
    pub pso_total: usize,
    pub pso_compiled: usize,
    pub pso_failed: usize,
    pub pso_archive_hits: usize,
    pub pso_memory_hits: usize,
    pub pso_new_compiles: usize,
    pub pso_indexed_skips: usize,
    pub archive_written: Option<PathBuf>,
    pub elapsed_ms: u64,
    pub verified: Option<PsoVerifyReport>,
}

impl PrewarmReport {
    fn record_shader_work(&mut self, before: dxil_metal::CacheStats, after: dxil_metal::CacheStats) {
        self.tier1_cache_hits = (after.memory_hits.saturating_sub(before.memory_hits)
            + after.disk_hits.saturating_sub(before.disk_hits)) as usize;
        self.tier1_new_compiles = after.compiles.saturating_sub(before.compiles) as usize;
        self.tier1_stage_reuses = after.stage_reuses.saturating_sub(before.stage_reuses) as usize;
        self.tier1_native_probes = after.native_probes.saturating_sub(before.native_probes) as usize;
        self.tier1_native_probe_hits = after.native_probe_hits.saturating_sub(before.native_probe_hits) as usize;
    }
}

fn default_prewarm_jobs() -> usize {
    std::env::var("PORT_PREWARM_SHADER_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map_or(4, |n| n.get().clamp(1, 8))
        })
}

// Borrow manifest data until the scoped workers join. Keep the first
// occurrence of each request, including its manifest's blob store. Equal
// bytecode hashes are a scheduling hint only. Every request still imports
// its own root signatures, options and bindings.
fn stage_prewarm_order<'a>(
    manifests: impl IntoIterator<Item = &'a [ManifestEntry]>,
    group_sources: bool,
) -> Vec<(usize, &'a ManifestEntry)> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for (index, manifest) in manifests.into_iter().enumerate() {
        for entry in manifest {
            if seen.insert(entry.key) {
                entries.push((index, entry));
            }
        }
    }
    if group_sources {
        // Keep related inputs close in the bounded MSL index. Other
        // frontends stay in their original positions and order.
        for run in entries.split_mut(|(_, e)| e.kind != ManifestKind::Direct3D) {
            run.sort_by_key(|(_, e)| e.dxil_hash);
        }
    }
    entries
}

fn replay_portable_stage(
    pipe: &ShaderPipeline,
    manifest: &dxil_metal::manifest::Manifest,
    entry: &dxil_metal::manifest::ManifestEntry,
) -> Result<(), String> {
    let bytes = manifest.input(entry).map_err(|e| e.to_string())?;
    let shader = entry.compile_portable(pipe, &bytes).map_err(|e| e.to_string())?;
    if matches!(entry.kind, dxil_metal::manifest::ManifestKind::Sm13 { .. }) {
        super::sm13::replay_stage(&shader)?;
    }
    Ok(())
}

fn replay_one_recipe(
    cache: &PipelineCache,
    m: &PsoManifest,
    entry: &PsoManifestEntry,
    load_rs: &impl Fn(&PsoManifest, u128) -> Result<Arc<RootSignature>, String>,
) -> Result<(), String> {
    match &entry.recipe {
        PsoRecipe::Sm13 { state } => super::sm13::replay(cache, state, entry.key, |h| m.read_blob(h)),
        PsoRecipe::OpenGl { state } => {
            let pipe = ShaderPipeline::opengl_global().map_err(|e| e.to_string())?;
            let shaders = state.compile(pipe, |h| m.read_blob(h))?;
            let stages = shaders.iter().map(AsRef::as_ref).collect::<Vec<_>>();
            super::opengl::Program::link_prepared(cache, state, &stages).map(|_| ())
        }
        PsoRecipe::Vulkan { state } => {
            let hooks = vulkan_pso_hooks()?;
            let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
            let shaders = state.compile(pipe, |h| m.read_blob(h))?;
            let stages = shaders.iter().map(AsRef::as_ref).collect::<Vec<_>>();
            (hooks.replay)(cache, state, &stages)
        }
        PsoRecipe::Raytracing { state } => ray_link::replay(cache, state, entry.key, |h| m.read_blob(h)),
        PsoRecipe::Compute { rs_hash, cs_hash, pin_tg, immut_opt } => {
            load_rs(m, *rs_hash)
                .and_then(|rs| m.read_blob(*cs_hash).map(|b| (rs, b)))
                .and_then(|(rs, dxil)| {
                    ComputePipeline::new_in_cache(
                        cache,
                        rs,
                        &dxil,
                        "prewarm_cs",
                        *pin_tg,
                        *immut_opt,
                    )
                    .and_then(|pso| pso.prewarm_coalesce_in_cache(cache))
                })
        }
        PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => load_rs(m, *rs_hash).and_then(|rs| {
            let vs = m.read_blob(*vs_hash)?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            let gp = GraphicsPipeline::new_in_cache(
                cache,
                rs,
                &gd,
                "prewarm_gfx",
                *lazy_icb,
                *immut_opt,
                opt_v2,
            )?;
            if *with_icb {
                gp.prewarm_icb_in_cache(cache)?;
            }
            Ok(())
        }),
        PsoRecipe::Mesh {
            rs_hash,
            as_hash,
            ms_hash,
            ps_hash,
            blend,
            sample_mask,
            rtv_formats,
            dsv_format,
            sample_count,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => load_rs(m, *rs_hash).and_then(|rs| {
            let as_b = as_hash.map(|h| m.read_blob(h)).transpose()?;
            let ms_b = m.read_blob(*ms_hash)?;
            let ps_b = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let md = MeshDesc {
                amplification: as_b.as_deref(),
                mesh: &ms_b,
                pixel: ps_b.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            let pipeline = MeshPipeline::new_in_cache(
                cache, rs, &md, "prewarm_mesh", *immut_opt, opt_v2,
            )?;
            if *with_icb {
                pipeline.prewarm_icb_in_cache(cache)?;
            }
            Ok(())
        }),
        PsoRecipe::Geometry {
            rs_hash,
            vs_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => load_rs(m, *rs_hash).and_then(|rs| {
            let vs = m.read_blob(*vs_hash)?;
            let gs = m.read_blob(*gs_hash)?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            GraphicsPipeline::new_geometry_in_cache(
                cache,
                rs,
                &gd,
                &gs,
                "prewarm_gs",
                *immut_opt,
                opt_v2,
            )
            .map(|_| ())
        }),
        PsoRecipe::Tessellation {
            rs_hash,
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => load_rs(m, *rs_hash).and_then(|rs| {
            let vs = m.read_blob(*vs_hash)?;
            let hs = m.read_blob(*hs_hash)?;
            let ds = m.read_blob(*ds_hash)?;
            let gs = gs_hash.map(|h| m.read_blob(h)).transpose()?;
            let ps = ps_hash.map(|h| m.read_blob(h)).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let opt_v2 = *pso_opt_v2 || super::pipeline::shader_pso_opt_v2();
            GraphicsPipeline::new_tessellation_in_cache(
                cache,
                rs,
                &gd,
                &hs,
                &ds,
                gs.as_deref(),
                "prewarm_tess",
                *immut_opt,
                opt_v2,
            )
            .map(|_| ())
        }),
    }
}

fn load_and_dedup_manifests(
    manifest_dirs: &[PathBuf],
) -> (Vec<PsoManifest>, Vec<(usize, PsoManifestEntry)>) {
    let mut manifests = Vec::new();
    for dir in manifest_dirs {
        match PsoManifest::load(dir) {
            Ok(m) => manifests.push(m),
            Err(e) => log::warn!(target: "d3d", "pso manifest: skip {}: {e}", dir.display()),
        }
    }
    dedup_loaded_manifests(manifests)
}

// Development logs may be actively appended to. A player must never accept a
// valid prefix of a damaged capture as evidence of complete preparation.
fn load_prewarm_manifests(
    dirs: &[PathBuf],
) -> Result<(Vec<PsoManifest>, Vec<(usize, PsoManifestEntry)>), String> {
    if !dirs.is_empty() && ShaderPipeline::requires_precompiled() {
        load_and_dedup_manifests_strict(dirs)
    } else {
        Ok(load_and_dedup_manifests(dirs))
    }
}

fn load_and_dedup_manifests_strict(
    manifest_dirs: &[PathBuf],
) -> Result<(Vec<PsoManifest>, Vec<(usize, PsoManifestEntry)>), String> {
    if manifest_dirs.is_empty() {
        return Err("pso verify: no PSO manifest directories found to verify".to_string());
    }
    let mut manifests = Vec::with_capacity(manifest_dirs.len());
    for dir in manifest_dirs {
        let m = PsoManifest::load_records(dir.clone(), true)
            .map_err(|e| format!("pso verify: failed to load manifest {}: {e}", dir.display()))?;
        manifests.push(m);
    }
    Ok(dedup_loaded_manifests(manifests))
}

fn dedup_loaded_manifests(
    manifests: Vec<PsoManifest>,
) -> (Vec<PsoManifest>, Vec<(usize, PsoManifestEntry)>) {
    let mut seen = HashSet::new();
    let mut items: Vec<(usize, PsoManifestEntry)> = Vec::new();
    for (m_idx, m) in manifests.iter().enumerate() {
        for e in &m.entries {
            if seen.insert(e.key) {
                items.push((m_idx, e.clone()));
            }
        }
    }
    (manifests, items)
}

fn take_matching_cached_plan(
    cache: &PipelineCache,
    unseen: &[(PathBuf, u128)],
) -> Option<SelectiveRepairPlan> {
    let mut slot = CACHED_REPAIR_PLAN.lock().unwrap();
    let cached = slot.as_ref()?;
    let matches = cached.cache_ptr == (cache as *const PipelineCache as usize)
        && cached.unseen == unseen
        && cached.archives_loaded == cache.loaded_archive_count()
        && cached.indexed_keys == cache.indexed_key_count();
    if matches {
        slot.take().map(|c| c.plan)
    } else {
        None
    }
}

fn execute_prewarm_plan(
    cache: &PipelineCache,
    plan: SelectiveRepairPlan,
    jobs: usize,
    on_progress: impl Fn(PrewarmProgress) + Send + Sync,
) -> Result<PrewarmReport, String> {
    let t0 = Instant::now();
    let mut report = PrewarmReport {
        device_identity: cache.device_identity_str().to_string(),
        was_cold_device: cache.is_cold_device(),
        manifests_processed: plan.manifests.len(),
        pso_total: plan.total_items,
        pso_indexed_skips: plan.already_covered,
        ..Default::default()
    };

    if plan.total_items == 0 {
        report.elapsed_ms = t0.elapsed().as_millis() as u64;
        return Ok(report);
    }

    if plan.missing_items.is_empty() {
        report.pso_compiled = plan.already_covered;
        mark_manifests_prewarmed(cache, &plan.manifests);
        report.elapsed_ms = t0.elapsed().as_millis() as u64;
        return Ok(report);
    }

    let shader_pipe = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    let t1_before = shader_pipe.stats();
    let pso_before = cache.stats();

    let rs_cache: Mutex<HashMap<u128, Arc<RootSignature>>> = Mutex::new(HashMap::new());
    let failed_keys: Mutex<HashSet<u128>> = Mutex::new(HashSet::new());
    let next_idx = AtomicUsize::new(0);
    let ok_count = AtomicUsize::new(0);
    let fail_count = AtomicUsize::new(0);
    let finished_count = AtomicUsize::new(0);
    let work_items = plan.missing_items.len();
    let dev_id = report.device_identity.clone();
    on_progress(PrewarmProgress {
        stage: "Metal 4 PSOs",
        done: 0,
        total: work_items,
        device_identity: dev_id.clone(),
    });
    let worker_count = jobs.max(1).min(work_items);

    let load_rs = |m: &PsoManifest, rs_hash: u128| -> Result<Arc<RootSignature>, String> {
        if let Some(rs) = rs_cache.lock().unwrap().get(&rs_hash) {
            return Ok(rs.clone());
        }
        let blob = m.read_blob(rs_hash)?;
        let rs = shader_pipe
            .root_signature(&blob)
            .map_err(|e| format!("root signature {rs_hash:032x}: {e}"))?;
        rs_cache.lock().unwrap().insert(rs_hash, rs.clone());
        Ok(rs)
    };

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let _guard = PrewarmGuard::enter();
                loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((m_idx, entry)) = plan.missing_items.get(i) else {
                        break;
                    };
                    let m = &plan.manifests[*m_idx];
                    match replay_one_recipe(cache, m, entry, &load_rs) {
                        Ok(()) => {
                            ok_count.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => {
                            fail_count.fetch_add(1, Ordering::Relaxed);
                            failed_keys.lock().unwrap().insert(entry.key);
                            log::warn!(
                                target: "d3d",
                                "pso prewarm: recipe {:032x} failed: {e}",
                                entry.key
                            );
                        }
                    }
                    let done = finished_count.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(PrewarmProgress {
                        stage: "Metal 4 PSOs",
                        done,
                        total: work_items,
                        device_identity: dev_id.clone(),
                    });
                }
            });
        }
    });

    let pso_after = cache.stats();
    let t1_after = shader_pipe.stats();
    let replayed_ok = ok_count.load(Ordering::Relaxed);

    report.pso_compiled = plan.already_covered + replayed_ok;
    report.pso_failed = fail_count.load(Ordering::Relaxed);
    report.pso_archive_hits = pso_after.archive_hits.saturating_sub(pso_before.archive_hits) as usize;
    report.pso_memory_hits = pso_after.memory_hits.saturating_sub(pso_before.memory_hits) as usize;
    report.pso_new_compiles = pso_after.compiles.saturating_sub(pso_before.compiles) as usize;
    report.record_shader_work(t1_before, t1_after);

    // Explicit prewarm promises a reusable archive. A successful link in
    // this process cannot satisfy that promise when publication fails.
    if replayed_ok > 0 {
        report.archive_written = cache.flush().map_err(|e| format!("PSO prewarm archive flush failed: {e}"))?;
    }
    let failed = failed_keys.lock().unwrap();
    for m in &plan.manifests {
        let digest = m.content_digest();
        if digest == 0 {
            continue;
        }
        let manifest_failures = m.entries.iter().filter(|e| failed.contains(&e.key)).count();
        if manifest_failures == 0 {
            if let Err(e) = mark_prewarmed(cache, digest) {
                log::warn!(target: "d3d", "pso prewarm: mark ledger failed: {e}");
            }
        } else {
            log::warn!(
                target: "d3d",
                "pso prewarm: skipping prewarmed ledger for {} ({manifest_failures} failed recipe(s)); will retry on next launch",
                m.dir().display()
            );
        }
    }
    report.elapsed_ms = t0.elapsed().as_millis() as u64;
    Ok(report)
}

/// Prewarms missing (or all, when compacting) unique PSO recipes from `manifest_dirs` in parallel
/// into `cache` and flushes `cache` to disk when any PSO compiled.
pub fn prewarm_into_cache(
    cache: &PipelineCache,
    manifest_dirs: &[PathBuf],
    jobs: usize,
) -> Result<PrewarmReport, String> {
    prewarm_into_cache_with_progress(cache, manifest_dirs, jobs, |_| {})
}

pub fn prewarm_into_cache_with_progress(
    cache: &PipelineCache,
    manifest_dirs: &[PathBuf],
    jobs: usize,
    on_progress: impl Fn(PrewarmProgress) + Send + Sync,
) -> Result<PrewarmReport, String> {
    let plan = if !cache.is_compacting() && cache.indexed_key_count() > 0 {
        inspect_manifest_coverage(cache, manifest_dirs, jobs)?
    } else {
        let (manifests, items) = load_prewarm_manifests(manifest_dirs)?;
        let total_items = items.len();
        SelectiveRepairPlan {
            manifests,
            total_items,
            already_covered: 0,
            missing_items: items,
        }
    };
    execute_prewarm_plan(cache, plan, jobs, on_progress)
}

/// Executes warm-launch selective repair (`only_if_cold = true`) or full prewarm
/// (`only_if_cold = false`) against an explicit `PipelineCache` and `manifest_dirs`.
pub fn prewarm_selective_into_cache_with_progress(
    cache: &PipelineCache,
    manifest_dirs: &[PathBuf],
    jobs: usize,
    only_if_cold: bool,
    on_progress: impl Fn(PrewarmProgress) + Send + Sync,
) -> Result<PrewarmReport, String> {
    let t0 = Instant::now();
    if manifest_dirs.is_empty() {
        return Ok(PrewarmReport {
            device_identity: cache.device_identity_str().to_string(),
            was_cold_device: cache.is_cold_device(),
            skipped_warm: only_if_cold && !cache.is_cold_device(),
            elapsed_ms: t0.elapsed().as_millis() as u64,
            ..Default::default()
        });
    }
    if only_if_cold && !cache.is_cold_device() {
        let unseen = unseen_pso_dirs_with_digests(cache, manifest_dirs)?;
        if unseen.is_empty() {
            return Ok(PrewarmReport {
                device_identity: cache.device_identity_str().to_string(),
                was_cold_device: false,
                skipped_warm: true,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                ..Default::default()
            });
        }
        let unseen_dirs: Vec<PathBuf> = unseen.iter().map(|(d, _)| d.clone()).collect();
        let plan = match take_matching_cached_plan(cache, &unseen) {
            Some(p) => p,
            None => inspect_manifest_coverage(cache, &unseen_dirs, jobs)?,
        };
        if plan.missing_items.is_empty() {
            mark_manifests_prewarmed(cache, &plan.manifests);
            return Ok(PrewarmReport {
                device_identity: cache.device_identity_str().to_string(),
                was_cold_device: false,
                skipped_warm: true,
                manifests_processed: plan.manifests.len(),
                pso_total: plan.total_items,
                pso_compiled: plan.already_covered,
                pso_indexed_skips: plan.already_covered,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                ..Default::default()
            });
        }
        return execute_prewarm_plan(cache, plan, jobs, on_progress);
    }
    prewarm_into_cache_with_progress(cache, manifest_dirs, jobs, on_progress)
}

/// Validates that every recipe in `manifest_dirs` hits `MTL4Archive` (and Tier-1 `.aw2s` cache)
/// cleanly on a fresh [`PipelineCache`] opened against `pso_cache_dir`, with zero `MTL4Compiler`
/// compiles and zero Metal Shader Converter compiles.
pub fn verify_cache_hits_in_dir(
    pso_cache_dir: &Path,
    manifest_dirs: &[PathBuf],
    jobs: usize,
) -> Result<PsoVerifyReport, String> {
    verify_cache_hits_in_dir_with_shaders(pso_cache_dir, manifest_dirs, &[], jobs)
}

/// Validates that every PSO recipe in `manifest_dirs` hits `MTL4Archive` + persisted Tier-1
/// `.aw2s` cache AND every standalone Tier-1 shader entry in `shader_manifest_dirs` (such as
/// individually captured exports) hits persisted `.aw2s`
/// cache on disk, with zero `MTL4Compiler` and zero Metal Shader Converter compiles.
pub fn verify_cache_hits_in_dir_with_shaders(
    pso_cache_dir: &Path,
    manifest_dirs: &[PathBuf],
    shader_manifest_dirs: &[PathBuf],
    jobs: usize,
) -> Result<PsoVerifyReport, String> {
    let t0 = Instant::now();
    let dev = crate::metal::device().ok_or_else(|| "no Metal 4 device available".to_string())?;
    let cfg = PipelineCacheConfig {
        dir: Some(pso_cache_dir.to_path_buf()),
        max_archives: 256,
        flush_on_drop: false,
    };
    let fresh_cache = PipelineCache::open(&dev.dev, &cfg).map_err(|e| format!("pso cache: {e}"))?;
    let mut report = PsoVerifyReport {
        device_identity: fresh_cache.device_identity_str().to_string(),
        archives_loaded: fresh_cache.loaded_archive_count(),
        indexed_keys: fresh_cache.indexed_key_count(),
        ..Default::default()
    };

    let (manifests, items) = if manifest_dirs.is_empty() && !shader_manifest_dirs.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        load_and_dedup_manifests_strict(manifest_dirs)?
    };
    report.pso_total = items.len();

    let mut shader_manifests = Vec::with_capacity(shader_manifest_dirs.len());
    for d in shader_manifest_dirs {
        let m = dxil_metal::manifest::Manifest::load_strict(d)
            .map_err(|e| format!("shader verify: failed to load manifest {}: {e}", d.display()))?;
        shader_manifests.push(m);
    }
    let mut seen_t1 = HashSet::new();
    let mut t1_entries = Vec::new();
    for (mi, m) in shader_manifests.iter().enumerate() {
        for e in &m.entries {
            if seen_t1.insert(e.key) {
                t1_entries.push((mi, e.clone()));
            }
        }
    }
    report.tier1_total = t1_entries.len();

    if items.is_empty() && t1_entries.is_empty() {
        return Err(
            "pso verify: loaded PSO/shader manifest(s) contain 0 recipes to verify".to_string(),
        );
    }

    let shader_pipe = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    let t1_compiles_before = shader_pipe.stats().compiles;
    // Evict any in-memory Tier-1 shader entries populated by an earlier pass in this process
    // (such as `--prewarm-shaders --verify-pso-cache`) so verification validates persisted `.aw2s`
    // files on disk rather than accepting preceding in-memory hits.
    shader_pipe.cache().clear_memory();
    let rs_cache: Mutex<HashMap<u128, Arc<RootSignature>>> = Mutex::new(HashMap::new());
    let hit_count = AtomicUsize::new(0);
    let miss_count = AtomicUsize::new(0);

    if !items.is_empty() {
        let next_idx = AtomicUsize::new(0);
        let worker_count = jobs.max(1).min(items.len());
        let load_rs = |m: &PsoManifest, rs_hash: u128| -> Result<Arc<RootSignature>, String> {
            if let Some(rs) = rs_cache.lock().unwrap().get(&rs_hash) {
                return Ok(rs.clone());
            }
            let blob = m.read_blob(rs_hash)?;
            let rs = shader_pipe
                .root_signature(&blob)
                .map_err(|e| format!("root signature {rs_hash:032x}: {e}"))?;
            rs_cache.lock().unwrap().insert(rs_hash, rs.clone());
            Ok(rs)
        };

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    let _guard = PrewarmGuard::enter();
                    dxil_metal::cache::run_cache_only(|| {
                        dxil_metal::pso_cache::run_archive_only(|| loop {
                            let i = next_idx.fetch_add(1, Ordering::Relaxed);
                            let Some((m_idx, entry)) = items.get(i) else {
                                break;
                            };
                            let m = &manifests[*m_idx];
                            match replay_one_recipe(&fresh_cache, m, entry, &load_rs) {
                                Ok(()) => {
                                    hit_count.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(e) => {
                                    miss_count.fetch_add(1, Ordering::Relaxed);
                                    log::warn!(
                                        target: "d3d",
                                        "pso verify: recipe {:032x} missed cache: {e}",
                                        entry.key
                                    );
                                }
                            }
                        })
                    });
                });
            }
        });
    }

    let t1_hit_count = AtomicUsize::new(0);
    let t1_miss_count = AtomicUsize::new(0);
    if !t1_entries.is_empty() {
        // Clear memory again so standalone Tier-1 entries are validated strictly from disk even
        // if a preceding step populated memory.
        shader_pipe.cache().clear_memory();
        let next_t1 = AtomicUsize::new(0);
        let t1_workers = jobs.max(1).min(t1_entries.len());
        let t1_rs_cache: Mutex<HashMap<u128, Arc<RootSignature>>> = Mutex::new(HashMap::new());
        let load_t1_rs =
            |m: &dxil_metal::manifest::Manifest, h: u128| -> Result<Arc<RootSignature>, String> {
                if let Some(rs) = t1_rs_cache.lock().unwrap().get(&h) {
                    return Ok(rs.clone());
                }
                let b = m.root_signature_blob(h).map_err(|err| format!("{err}"))?;
                let rs = shader_pipe
                    .root_signature(&b)
                    .map_err(|err| format!("{err}"))?;
                t1_rs_cache.lock().unwrap().insert(h, rs.clone());
                Ok(rs)
            };

        std::thread::scope(|scope| {
            for _ in 0..t1_workers {
                scope.spawn(|| {
                    dxil_metal::cache::run_cache_only(|| loop {
                        let i = next_t1.fetch_add(1, Ordering::Relaxed);
                        let Some((mi, e)) = t1_entries.get(i) else {
                            break;
                        };
                        let m = &shader_manifests[*mi];
                        let r = (|| -> Result<(), String> {
                            if e.kind != dxil_metal::manifest::ManifestKind::Direct3D {
                                return replay_portable_stage(shader_pipe, m, e);
                            }
                            let dxil = m.dxil(e).map_err(|err| format!("{err}"))?;
                            let rs = e
                                .root_signature
                                .map(|h| load_t1_rs(m, h))
                                .transpose()?;
                            let lrs = e
                                .local_root_signature
                                .map(|h| load_t1_rs(m, h))
                                .transpose()?;
                            let req = CompileRequest {
                                dxil: &dxil,
                                entry_point: e.entry_point.as_deref(),
                                expected_stage: e.expected_stage,
                                root_signature: rs.as_deref(),
                                local_root_signature: lrs.as_deref(),
                                options: &e.options,
                            };
                            shader_pipe
                                .compile(&req)
                                .map(|_| ())
                                .map_err(|err| format!("{err}"))
                        })();
                        match r {
                            Ok(()) => {
                                t1_hit_count.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(err) => {
                                t1_miss_count.fetch_add(1, Ordering::Relaxed);
                                log::warn!(
                                    target: "shaders",
                                    "tier-1 verify: entry {:032x} missed disk cache: {err}",
                                    e.key
                                );
                            }
                        }
                    });
                });
            }
        });
    }

    let st = fresh_cache.stats();
    report.pso_hits = hit_count.load(Ordering::Relaxed);
    report.pso_misses = miss_count.load(Ordering::Relaxed);
    report.archive_hits = st.archive_hits;
    report.memory_hits = st.memory_hits;
    report.compiles = st.compiles;
    report.tier1_hits = t1_hit_count.load(Ordering::Relaxed);
    report.tier1_misses = t1_miss_count.load(Ordering::Relaxed);
    report.tier1_compiles = shader_pipe
        .stats()
        .compiles
        .saturating_sub(t1_compiles_before);
    report.elapsed_ms = t0.elapsed().as_millis() as u64;
    Ok(report)
}

/// Validates cache hits against the current environment's `PORT_PSO_CACHE` directory and
/// discovered (or explicitly provided) PSO manifests, plus any discovered Tier-1 shader manifests.
pub fn verify_cache_hits_for_current_device(
    manifest_dirs: Option<&[PathBuf]>,
    jobs: Option<usize>,
) -> Result<PsoVerifyReport, String> {
    let pso_dir = PipelineCacheConfig::from_env()
        .dir
        .ok_or_else(|| "PSO disk cache is disabled (PORT_PSO_CACHE=0)".to_string())?;
    let mut owned_dirs;
    let dirs = match manifest_dirs {
        Some(d) => d,
        None => {
            owned_dirs = PsoManifest::discover_dirs();
            if dxil_metal::precompiled::active().is_none()
                && !AUTO_SCOPED_PSO_MANIFEST.load(Ordering::Relaxed)
            {
                if let Some(explicit_pm) = std::env::var_os("PORT_PSO_MANIFEST")
                    .or_else(|| std::env::var_os("AW2_PSO_MANIFEST"))
                    .filter(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("off"))
                {
                    let p = PathBuf::from(explicit_pm);
                    if !owned_dirs.contains(&p) {
                        owned_dirs.insert(0, p);
                    }
                }
            }
            &owned_dirs
        }
    };
    let mut shader_dirs = dxil_metal::manifest::Manifest::discover_dirs();
    if dxil_metal::precompiled::active().is_none()
        && !AUTO_SCOPED_SHADER_MANIFEST.load(Ordering::Relaxed)
    {
        if let Some(explicit_sm) = std::env::var_os("PORT_SHADER_MANIFEST")
            .or_else(|| std::env::var_os("AW2_SHADER_MANIFEST"))
            .filter(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("off"))
        {
            let p = PathBuf::from(explicit_sm);
            if !shader_dirs.contains(&p) {
                shader_dirs.insert(0, p);
            }
        }
    }
    let jobs = jobs.filter(|&n| n > 0).unwrap_or_else(default_prewarm_jobs);
    verify_cache_hits_in_dir_with_shaders(&pso_dir, dirs, &shader_dirs, jobs)
}

/// Prewarms any missing Tier-1 `.metallib` shaders (from recorded `dxil-metal` manifests) and
/// Tier-2 Metal 4 `MTL4Archive` PSOs (from recorded `pso_manifest` recipes) for the current
/// `(MTLDevice, macOS build)`.
///
/// When `only_if_cold` is `true`, skip recipe replay if no manifests exist or
/// all inputs are already warm for this device and compiler.
pub fn prewarm_for_current_device(
    jobs: Option<usize>,
    only_if_cold: bool,
) -> Result<PrewarmReport, String> {
    prewarm_for_current_device_dirs_with_progress(None, jobs, only_if_cold, |_| {})
}

/// Like [`prewarm_for_current_device`], prewarming an explicit slice of PSO manifest directories
/// when `manifest_dirs` is `Some` (otherwise discovering default + fallback manifests).
pub fn prewarm_for_current_device_dirs(
    manifest_dirs: Option<&[PathBuf]>,
    jobs: Option<usize>,
    only_if_cold: bool,
) -> Result<PrewarmReport, String> {
    prewarm_for_current_device_dirs_with_progress(manifest_dirs, jobs, only_if_cold, |_| {})
}

/// Like [`prewarm_for_current_device`], emitting live progress callbacks suitable for a native
/// macOS first-launch progress UI or CLI status line.
pub fn prewarm_for_current_device_with_progress(
    jobs: Option<usize>,
    only_if_cold: bool,
    on_progress: impl Fn(PrewarmProgress) + Send + Sync,
) -> Result<PrewarmReport, String> {
    // Normal first launch must populate the same dispatch variants as explicit
    // --prewarm-shaders, even if gameplay never uses some of them.
    if dxil_metal::precompiled::active()
        .and_then(|b| b.utility_path())
        .is_some()
    {
        let count = crate::metal::clear::prewarm_compute_variants()?;
        // Selective recipe replay can skip every game pipeline and its flush.
        crate::metal::pipeline::pso_cache()?
            .flush()
            .map_err(|e| e.to_string())?;
        log::info!(target: "d3d", "prepared {count} bundled Metal utility pipelines");
    }
    prewarm_for_current_device_dirs_with_progress(None, jobs, only_if_cold, on_progress)
}

fn prewarm_for_current_device_dirs_with_progress(
    explicit_pso_dirs: Option<&[PathBuf]>,
    jobs: Option<usize>,
    only_if_cold: bool,
    on_progress: impl Fn(PrewarmProgress) + Send + Sync,
) -> Result<PrewarmReport, String> {
    let t0 = Instant::now();
    let all_pso_dirs = match explicit_pso_dirs {
        Some(dirs) => dirs.to_vec(),
        None => PsoManifest::discover_dirs(),
    };
    let shader_dirs = dxil_metal::manifest::Manifest::discover_dirs();
    if all_pso_dirs.is_empty() && shader_dirs.is_empty() {
        return Ok(PrewarmReport {
            skipped_warm: only_if_cold,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            ..Default::default()
        });
    }

    let cache = crate::metal::pipeline::pso_cache()?;
    let was_cold = cache.is_cold_device();
    let jobs = jobs.filter(|&n| n > 0).unwrap_or_else(default_prewarm_jobs);
    if only_if_cold && !was_cold {
        let candidate_dirs = match explicit_pso_dirs {
            Some(dirs) => dirs.to_vec(),
            None => discover_warm_launch_pso_dirs(),
        };
        let report = prewarm_selective_into_cache_with_progress(
            cache,
            &candidate_dirs,
            jobs,
            true,
            &on_progress,
        )?;
        if !report.skipped_warm {
            log::info!(
                target: "d3d",
                "shader/PSO selective repair done for {} in {} ms: pso {}/{} (indexed_skips={}, arch_hits={}, mem_hits={}, new={}, failed={}), archive={:?}",
                report.device_identity,
                report.elapsed_ms,
                report.pso_compiled,
                report.pso_total,
                report.pso_indexed_skips,
                report.pso_archive_hits,
                report.pso_memory_hits,
                report.pso_new_compiles,
                report.pso_failed,
                report.archive_written
            );
        }
        return Ok(report);
    }
    let (pso_dirs, run_shader_dirs) = (all_pso_dirs, shader_dirs);
    log::info!(
        target: "d3d",
        "shader/PSO prewarm starting for {} (cold_device={}, shader_manifests={}, pso_manifests={}, threads={})",
        cache.device_identity_str(),
        was_cold,
        run_shader_dirs.len(),
        pso_dirs.len(),
        jobs
    );

    let pipe = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    let t1_start = pipe.stats();

    // 1. Tier-1 DXIL -> .metallib prewarm (skipped instantly for already-cached entries).
    let mut tier1_total = 0usize;
    let tier1_ok = AtomicUsize::new(0);
    let tier1_fail = AtomicUsize::new(0);
    if !run_shader_dirs.is_empty() {
        let mut manifests = Vec::new();
        for d in &run_shader_dirs {
            if ShaderPipeline::requires_precompiled() {
                manifests.push(
                    dxil_metal::manifest::Manifest::load_strict(d).map_err(|e| e.to_string())?,
                );
            } else if let Ok(m) = dxil_metal::manifest::Manifest::load(d) {
                manifests.push(m);
            }
        }
        let entries = stage_prewarm_order(
            manifests.iter().map(|m| m.entries.as_slice()),
            pipe.msl_reuse_stats().is_some(),
        );
        tier1_total = entries.len();
        if !entries.is_empty() {
            let next_i = AtomicUsize::new(0);
            let tier1_done = AtomicUsize::new(0);
            let dev_id = cache.device_identity_str().to_string();
            on_progress(PrewarmProgress {
                stage: "Shader Libraries",
                done: 0,
                total: tier1_total,
                device_identity: dev_id.clone(),
            });
            let workers = jobs.min(entries.len());
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| loop {
                        let i = next_i.fetch_add(1, Ordering::Relaxed);
                        let Some(&(mi, e)) = entries.get(i) else { break };
                        let m = &manifests[mi];
                        let r = (|| -> Result<(), String> {
                            if e.kind != dxil_metal::manifest::ManifestKind::Direct3D {
                                return replay_portable_stage(pipe, m, e);
                            }
                            let dxil = m.dxil(e).map_err(|err| format!("{err}"))?;
                            let rs = e
                                .root_signature
                                .map(|h| {
                                    let b = m.root_signature_blob(h).map_err(|err| format!("{err}"))?;
                                    pipe.root_signature(&b).map_err(|err| format!("{err}"))
                                })
                                .transpose()?;
                            let lrs = e
                                .local_root_signature
                                .map(|h| {
                                    let b = m.root_signature_blob(h).map_err(|err| format!("{err}"))?;
                                    pipe.root_signature(&b).map_err(|err| format!("{err}"))
                                })
                                .transpose()?;
                            let req = CompileRequest {
                                dxil: &dxil,
                                entry_point: e.entry_point.as_deref(),
                                expected_stage: e.expected_stage,
                                root_signature: rs.as_deref(),
                                local_root_signature: lrs.as_deref(),
                                options: &e.options,
                            };
                            pipe.compile(&req).map(|_| ()).map_err(|err| format!("{err}"))
                        })();
                        match r {
                            Ok(()) => {
                                tier1_ok.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(err) => {
                                tier1_fail.fetch_add(1, Ordering::Relaxed);
                                log::warn!(target: "shaders", "tier-1 prewarm {:032x}: {err}", e.key);
                            }
                        }
                        let done = tier1_done.fetch_add(1, Ordering::Relaxed) + 1;
                        on_progress(PrewarmProgress {
                            stage: "Shader Libraries",
                            done,
                            total: tier1_total,
                            device_identity: dev_id.clone(),
                        });
                    });
                }
            });
        }
    }

    // 2. Tier-2 Metal 4 GPU PSO prewarm into the current device's MTL4Archive.
    let mut report = prewarm_into_cache_with_progress(cache, &pso_dirs, jobs, &on_progress)?;
    let t1_end = pipe.stats();
    report.tier1_total = tier1_total;
    report.tier1_compiled = tier1_ok.load(Ordering::Relaxed);
    report.tier1_failed = tier1_fail.load(Ordering::Relaxed);
    report.record_shader_work(t1_start, t1_end);
    report.elapsed_ms = t0.elapsed().as_millis() as u64;

    log::info!(
        target: "d3d",
        "shader/PSO prewarm done for {} in {} ms: tier1 {}/{} (hits={}, new={}, reused={}, failed={}), pso {}/{} (indexed_skips={}, arch_hits={}, mem_hits={}, new={}, failed={}), archive={:?}",
        report.device_identity,
        report.elapsed_ms,
        report.tier1_compiled,
        report.tier1_total,
        report.tier1_cache_hits,
        report.tier1_new_compiles,
        report.tier1_stage_reuses,
        report.tier1_failed,
        report.pso_compiled,
        report.pso_total,
        report.pso_indexed_skips,
        report.pso_archive_hits,
        report.pso_memory_hits,
        report.pso_new_compiles,
        report.pso_failed,
        report.archive_written
    );
    Ok(report)
}

// Warm archive loading runs beside the game. Keep its smaller automatic
// budget and respect an explicit request to use fewer prewarm workers.
fn hydration_workers(cores: usize, budget: usize, recipes: usize) -> usize {
    (cores / 2).clamp(1, 4).min(budget.max(1)).min(recipes)
}

fn pso_hydrate_enabled() -> bool {
    let default_on = !cfg!(target_os = "ios");
    match std::env::var("PORT_PSO_HYDRATE") {
        Ok(v) if !v.trim().is_empty() => {
            !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")
        }
        _ => default_on,
    }
}

/// Returns `true` when `cache` is safe and useful to warm via background archive-only hydration.
/// Skips cold/empty caches and compacting sessions (`> max_archives`), where pipelines must flow
/// through `MTL4Compiler` + `setLookupArchives` so the compacting serializer captures them before
/// old archives are removed on final flush.
fn should_hydrate_cache(cache: &PipelineCache) -> bool {
    !cache.is_cold_device() && cache.loaded_archive_count() > 0 && !cache.is_compacting()
}

/// Spawns a non-blocking background archive-only hydration pass on warm launches
/// (`PORT_PSO_HYDRATE`, default enabled on macOS, disabled on iOS).
///
/// While the game initializes assets, workers read already-cached `.aw2s` metallibs and
/// `.mtl4a` pipeline binaries into `ShaderCache` memory, `MTLLibrary` cache, and
/// `PipelineCache` memory so bursts of `CreateGraphicsPipelineState` / `CreateComputePipelineState`
/// calls on early frames hit in-memory dedup in microseconds instead of stalling synchronously
/// on `MTL4Archive` deserialization. Runs strictly inside `run_cache_only` + `run_archive_only`
/// so it never spawns shader conversions or `MTL4Compiler` jobs.
pub fn hydrate_warm_cache_background() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !pso_hydrate_enabled() {
        return;
    }
    let Ok(cache) = crate::metal::pipeline::pso_cache() else {
        return;
    };
    if !should_hydrate_cache(cache) {
        return;
    }
    let pso_dirs = PsoManifest::discover_dirs();
    if pso_dirs.is_empty() {
        return;
    }
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("port-pso-hydrate".into())
        .spawn(move || {
            let t0 = Instant::now();
            let (manifests, items) = load_and_dedup_manifests(&pso_dirs);
            if items.is_empty() {
                return;
            }
            let Ok(shader_pipe) = ShaderPipeline::global() else {
                return;
            };
            let before = cache.stats();
            let rs_cache: Mutex<HashMap<u128, Arc<RootSignature>>> = Mutex::new(HashMap::new());
            let next_idx = AtomicUsize::new(0);
            let ok_count = AtomicUsize::new(0);
            let skip_count = AtomicUsize::new(0);
            let workers = hydration_workers(
                std::thread::available_parallelism().map_or(4, |n| n.get()),
                default_prewarm_jobs(),
                items.len(),
            );

            let load_rs = |m: &PsoManifest, rs_hash: u128| -> Result<Arc<RootSignature>, String> {
                if let Some(rs) = rs_cache.lock().unwrap().get(&rs_hash) {
                    return Ok(rs.clone());
                }
                let blob = m.read_blob(rs_hash)?;
                let rs = shader_pipe
                    .root_signature(&blob)
                    .map_err(|e| format!("root signature {rs_hash:032x}: {e}"))?;
                rs_cache.lock().unwrap().insert(rs_hash, rs.clone());
                Ok(rs)
            };

            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        let _guard = PrewarmGuard::enter();
                        dxil_metal::cache::run_cache_only(|| {
                            dxil_metal::pso_cache::run_archive_only(|| loop {
                                let i = next_idx.fetch_add(1, Ordering::Relaxed);
                                let Some((m_idx, entry)) = items.get(i) else {
                                    break;
                                };
                                let m = &manifests[*m_idx];
                                match replay_one_recipe(cache, m, entry, &load_rs) {
                                    Ok(()) => {
                                        ok_count.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(_) => {
                                        skip_count.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            })
                        });
                    });
                }
            });

            let after = cache.stats();
            log::info!(
                target: "d3d",
                "pso hydrate: warmed {}/{} PSO recipe(s) in {} ms (archive_hits={}, memory_hits={}, skipped={}, threads={})",
                ok_count.load(Ordering::Relaxed),
                items.len(),
                t0.elapsed().as_millis(),
                after.archive_hits.saturating_sub(before.archive_hits),
                after.memory_hits.saturating_sub(before.memory_hits),
                skip_count.load(Ordering::Relaxed),
                workers
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::root_signature::{
        flags as rs_flags, DescriptorRange, DescriptorRangeType, RootDescriptor, RootDescriptorKind,
        RootParameter, RootParameterKind, RootSignatureDesc, RootSignatureVersion,
    };
    use dxil_metal::InputElement;

    #[test]
    fn hydration_caps_workers_without_raising_the_automatic_limit() {
        assert_eq!(hydration_workers(32, 2, 6000), 2);
        assert_eq!(hydration_workers(32, 64, 6000), 4);
        assert_eq!(hydration_workers(1, 8, 8), 1);
        assert_eq!(hydration_workers(16, 8, 1), 1);
        assert_eq!(hydration_workers(16, 8, 0), 0);
        for cores in 1..=64 {
            let old = (cores / 2).clamp(1, 4);
            assert_eq!(hydration_workers(cores, cores.min(8), 64), old);
        }
    }

    #[test]
    fn stage_prewarm_groups_related_sources_without_coalescing_requests() {
        let direct = |key, dxil_hash| ManifestEntry {
            kind: ManifestKind::Direct3D,
            key,
            dxil_hash,
            root_signature: Some(key),
            local_root_signature: None,
            entry_point: None,
            expected_stage: None,
            options: Default::default(),
        };
        let first = [direct(1, 40), direct(2, 12), direct(3, 40)];
        let other = ManifestEntry {
            kind: ManifestKind::OpenGl { optimize: false },
            ..direct(4, 1)
        };
        let second = [
            direct(1, 40),
            direct(5, 12),
            other,
            direct(6, 40),
            direct(7, 12),
        ];
        let sources = [first.as_slice(), second.as_slice()];
        let schedule = |group| {
            stage_prewarm_order(sources, group)
                .into_iter()
                .map(|(mi, e)| (mi, e.key))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            schedule(false),
            [(0, 1), (0, 2), (0, 3), (1, 5), (1, 4), (1, 6), (1, 7)]
        );
        assert_eq!(
            schedule(true),
            [(0, 2), (1, 5), (0, 1), (0, 3), (1, 4), (1, 7), (1, 6)]
        );
    }

    #[test]
    fn prewarmed_ledger_separates_tool_sets_without_changing_msc_digests() {
        let native = format!("pf2-native-{:032x}", 1);
        let mixed = format!("pf2-mixed-{:032x}", 1);
        let other = format!("pf2-native-{:032x}", 2);
        assert_eq!(ledger_key(0, &mixed), 0);
        assert_eq!(ledger_key(23, "ir4-test"), 23);
        let key = ledger_key(23, &native);
        assert_ne!(key, 23);
        assert_ne!(key, ledger_key(23, &mixed));
        assert_ne!(key, ledger_key(23, &other));
        assert_ne!(key, ledger_key(24, &native));
    }

    const CS_FIXTURE: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");

    /// Replay selected original graphics recipes without writing to the source manifest.
    /// See NATIVE_GRAPHICS.md for the private shader directory and selection arguments.
    #[test]
    #[ignore = "requires a local capture, selected keys and a Metal 4 device"]
    fn captured_graphics_links_and_archive_keys() {
        let _guard = PrewarmGuard::enter();
        let m =
            PsoManifest::load(std::env::var_os("PORT_TEST_GRAPHICS_MANIFEST").unwrap()).unwrap();
        let selection = std::env::var("PORT_TEST_GRAPHICS_KEYS").unwrap();
        let entries: Vec<_> = selection
            .split(',')
            .map(|key| {
                let key = u128::from_str_radix(key.trim(), 16).unwrap();
                m.entries
                    .iter()
                    .find(|e| {
                        e.key == key && matches!(
                            e.recipe, PsoRecipe::Graphics { .. } | PsoRecipe::Mesh { .. }
                        )
                    })
                    .unwrap_or_else(|| panic!("missing graphics recipe {key:032x}"))
            })
            .collect();
        let dev = crate::metal::device().expect("Metal 4 device");
        let shaders = ShaderPipeline::global().unwrap();
        let load_rs = |m: &PsoManifest, h| {
            shaders.root_signature(&m.read_blob(h)?).map_err(|e| e.to_string())
        };
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "pf-captured-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        let cfg =
            PipelineCacheConfig { dir: Some(dir.clone()), max_archives: 16, flush_on_drop: false };
        let cold = PipelineCache::open(&dev.dev, &cfg).unwrap();
        for entry in &entries {
            replay_one_recipe(&cold, &m, entry, &load_rs)
                .unwrap_or_else(|e| panic!("graphics {:032x}: {e}", entry.key));
        }
        cold.flush().unwrap().expect("fresh device archive");
        drop(cold);

        let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let mut keys = std::collections::HashSet::new();
        dxil_metal::cache::run_cache_only(|| {
            dxil_metal::pso_cache::run_archive_only(|| {
                for entry in &entries {
                    for expected in expected_keys_for_recipe(&m, entry, &load_rs).unwrap() {
                        let indexed = match expected {
                            ExpectedCacheKey::Compute(k) => warm.has_indexed_compute_key(k),
                            ExpectedCacheKey::Render(k) => warm.has_indexed_render_key(k),
                        };
                        assert!(indexed, "missing predicted device key {expected:032x?}");
                        eprintln!("recipe {:032x} archive {expected:032x?}", entry.key);
                        keys.insert(expected);
                    }
                    replay_one_recipe(&warm, &m, entry, &load_rs).unwrap();
                }
            })
        });
        assert_eq!(warm.stats().compiles, 0);
        assert_eq!(warm.stats().archive_hits as usize, keys.len());
        assert!(!keys.is_empty());
        eprintln!(
            "{:?}: {} graphics recipes linked, {} distinct archive hits, zero recompiles",
            shaders.policy(),
            entries.len(),
            keys.len()
        );
        drop(warm);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn fixed_cs_dxil() -> Vec<u8> {
        let mut b = CS_FIXTURE.to_vec();
        let size = u32::from_le_bytes(b[24..28].try_into().unwrap()) as usize;
        let sum = dxil_metal::hash::dxbc_checksum(&b[20..size]);
        b[4..20].copy_from_slice(&sum);
        b
    }

    fn cs_root_signature() -> Arc<RootSignature> {
        let range = |rt, reg, n| DescriptorRange {
            range_type: rt,
            num_descriptors: n,
            base_shader_register: reg,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        RootSignature::new(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![
                RootParameter {
                    kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Srv, 0, 1)]),
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::Descriptor(
                        RootDescriptorKind::Uav,
                        RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                    ),
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, 0, 2)]),
                    visibility: 0,
                },
            ],
            static_samplers: vec![],
            flags: 0,
        })
        .unwrap()
    }

    #[test]
    fn pso_manifest_roundtrip_dedup_and_torn_tail() {
        let dir = std::env::temp_dir().join(format!("d3d12_pso_manifest_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        });
        let cs_bytes = b"DXBC-fake-compute";
        let vs_bytes = b"DXBC-fake-vertex";
        let ps_bytes = b"DXBC-fake-pixel";
        let ms_bytes = b"DXBC-fake-mesh";

        {
            let w = PsoManifestWriter::open(&dir).unwrap();
            assert!(w.record_compute(&rs, cs_bytes, true, true).unwrap());
            assert!(!w.record_compute(&rs, cs_bytes, true, true).unwrap(), "duplicate must dedupe");

            let gd = GraphicsDesc {
                vs: vs_bytes,
                ps: Some(ps_bytes),
                blend: BlendDesc::default(),
                sample_mask: u32::MAX,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                input_layout: vec![InputElement {
                    semantic_name: "POSITION".into(),
                    semantic_index: 0,
                    format: 6,
                    input_slot: 0,
                    aligned_byte_offset: 0,
                    input_slot_class: 0,
                    instance_data_step_rate: 0,
                }],
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![28, 10],
                dsv_format: 40,
                sample_count: 1,
            };
            assert!(w.record_graphics_with_icb(&rs, &gd, true, false, true, false, Some(0x9999)).unwrap());
            assert!(!w.record_graphics(&rs, &gd, true, true, false).unwrap());
            // Demanding the ICB variant by key appends the distinct `with_icb = true` recipe.
            assert!(w.record_graphics_icb_by_key(0x9999).unwrap());
            assert!(!w.record_graphics_icb_by_key(0x9999).unwrap(), "second ICB demand must dedupe");

            let md = MeshDesc {
                amplification: None,
                mesh: ms_bytes,
                pixel: Some(ps_bytes),
                blend: BlendDesc::default(),
                sample_mask: u32::MAX,
                raster: RasterState::default(),
                depth_stencil: DepthStencilState::default(),
                rtv_formats: vec![28],
                dsv_format: 40,
                sample_count: 1,
            };
            assert!(w.record_mesh_request(&rs, &md, false, true, false, Some(0x8888)).unwrap());
            assert!(w.record_pending_icb(0x8888).unwrap());
            assert!(!w.record_pending_icb(0x8888).unwrap());
            assert!(!w.record_mesh_with_icb(&rs, &md, true, true, false).unwrap());
            assert!(w.record_geometry(&rs, &gd, b"DXBC-fake-geom", true, false).unwrap());
            assert!(
                w.record_tessellation(&rs, &gd, b"DXBC-fake-hull", b"DXBC-fake-domain", Some(b"DXBC-fake-geom"), true, false)
                    .unwrap()
            );
            assert_eq!(w.len(), 7);
        }

        // Append a torn tail and confirm reload ignores it cleanly.
        {
            let mut f = OpenOptions::new().append(true).open(dir.join(RECORDS_FILE)).unwrap();
            f.write_all(&[0x44, 0x00, 0x00, 0x00, 0xde, 0xad]).unwrap();
        }
        let m = PsoManifest::load(&dir).unwrap();
        assert_eq!(m.entries.len(), 7);
        assert!(m.entries.iter().any(|e| matches!(e.recipe, PsoRecipe::Graphics { lazy_icb: true, with_icb: true, .. })));
        assert!(m.entries.iter().any(|e| matches!(e.recipe, PsoRecipe::Mesh { with_icb: true, .. })));
        assert!(m.entries.iter().any(|e| matches!(e.recipe, PsoRecipe::Geometry { .. })));
        assert!(m.entries.iter().any(|e| matches!(e.recipe, PsoRecipe::Tessellation { gs_hash: Some(_), .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simulated_new_device_prewarm_populates_cold_mtl4_archive_and_verifies() {
        let Some(dev) = crate::metal::device() else {
            eprintln!("skipping: no Metal 4 device");
            return;
        };
        if !dxil_metal::converter_available() {
            eprintln!("skipping: Metal Shader Converter not installed");
            return;
        }
        let root = std::env::temp_dir().join(format!("d3d12_cold_device_prewarm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let manifest_dir = root.join("pso_manifest");
        let new_device_pso_dir = root.join("new_device_pso");

        let rs = cs_root_signature();
        let dxil = fixed_cs_dxil();

        // Device A records the portable PSO recipe.
        let writer = PsoManifestWriter::open(&manifest_dir).unwrap();
        assert!(writer.record_compute(&rs, &dxil, true, true).unwrap());
        drop(writer);
        let manifest_digest = manifest_dir_digest(&manifest_dir).unwrap();
        assert_ne!(manifest_digest, 0);

        // Make the archive destination unusable after opening it. The
        // device can still link the recipe, but the caller must see the
        // publication error and the manifest must remain eligible for retry.
        let blocked_dir = root.join("blocked");
        let blocked = PipelineCache::open(&dev.dev, &PipelineCacheConfig {
            dir: Some(blocked_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        }).unwrap();
        std::fs::rename(&blocked_dir, root.join("moved")).unwrap();
        std::fs::write(&blocked_dir, b"not a directory").unwrap();
        let error = prewarm_into_cache(&blocked, std::slice::from_ref(&manifest_dir), 2).unwrap_err();
        assert!(error.contains("archive flush failed"), "{error}");
        assert!(!blocked.is_manifest_prewarmed(manifest_digest));
        drop(blocked);

        // Device B starts completely cold (0 archives for this GPU/OS directory).
        let cfg = PipelineCacheConfig {
            dir: Some(new_device_pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cold_cache = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(cold_cache.is_cold_device(), "Device B must start cold");

        // Prewarm in parallel directly into Device B's cold PipelineCache.
        let rep = prewarm_into_cache(&cold_cache, std::slice::from_ref(&manifest_dir), 2).unwrap();
        assert!(rep.was_cold_device);
        assert_eq!(rep.pso_total, 1);
        assert_eq!(rep.pso_compiled, 1);
        assert_eq!(rep.pso_new_compiles, 1);
        assert_eq!(rep.pso_failed, 0);
        assert!(rep.archive_written.as_ref().is_some_and(|p| p.is_file()));
        assert!(cold_cache.is_manifest_prewarmed(manifest_digest));
        drop(cold_cache);

        // Strict archive-only verification on a brand-new PipelineCache proves 100% archive hits.
        let ver = verify_cache_hits_in_dir(
            &new_device_pso_dir,
            std::slice::from_ref(&manifest_dir),
            2,
        )
        .unwrap();
        assert!(ver.passed(), "expected strict archive-only verification to pass: {ver:?}");
        assert_eq!((ver.pso_total, ver.pso_hits, ver.pso_misses, ver.compiles), (1, 1, 0, 0));
        assert_eq!(ver.archive_hits, 1);

        // Next launch on Device B: warm! Rebuilding the exact same ComputePipeline hits the archive with 0 compiles.
        let warm_cache = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(!warm_cache.is_cold_device(), "Device B must now be warm after prewarm");
        assert!(warm_cache.is_manifest_prewarmed(manifest_digest));
        let _pso = ComputePipeline::new_in_cache(&warm_cache, rs, &dxil, "verify_warm", true, true).unwrap();
        let st = warm_cache.stats();
        assert_eq!((st.archives_loaded, st.archive_hits, st.compiles), (1, 1, 0), "{st:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prewarm_compiles_with_icb_graphics_variant_for_zero_gameplay_compiles() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let vs_dxil: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
        let root = std::env::temp_dir().join(format!("d3d12_icb_prewarm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let manifest_dir = root.join("pso_manifest");
        let pso_dir = root.join("pso_cache");

        let rs = RootSignature::new(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        })
        .unwrap();
        let gd = GraphicsDesc {
            vs: vs_dxil,
            ps: None,
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![],
            dsv_format: 40,
            sample_count: 1,
        };

        let writer = PsoManifestWriter::open(&manifest_dir).unwrap();
        assert!(writer.record_graphics_with_icb(&rs, &gd, true, true, true, false, None).unwrap());
        drop(writer);

        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cold = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let rep = prewarm_into_cache(&cold, std::slice::from_ref(&manifest_dir), 1).unwrap();
        assert_eq!(rep.pso_compiled, 1);
        assert_eq!(rep.pso_failed, 0);
        // Both primary (non-ICB) and ICB variants compiled into the archive!
        assert_eq!(cold.stats().compiles, 2);
        drop(cold);

        // Strict archive-only verification confirms both primary + ICB hit with 0 compiles!
        let ver = verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&manifest_dir), 1).unwrap();
        assert!(ver.passed(), "{ver:?}");
        assert_eq!((ver.archive_hits, ver.compiles), (2, 0));

        // Warm launch: both primary GraphicsPipeline AND prewarm_icb_in_cache hit with 0 compiles!
        let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let gp = GraphicsPipeline::new_in_cache(&warm, rs, &gd, "warm_gfx", true, true, false).unwrap();
        gp.prewarm_icb_in_cache(&warm).unwrap();
        let st = warm.stats();
        assert_eq!((st.archive_hits, st.compiles), (2, 0), "{st:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fallback_manifest_dedupes_writes_and_copies_blobs_on_lazy_icb() {
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_manifest_fallback_dedupe_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let fallback_dir = root.join("fallback");
        let writable_dir = root.join("writable");

        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        });
        let cs_bytes = b"DXBC-fallback-compute";
        let vs_bytes = b"DXBC-fallback-vertex";
        let ps_bytes = b"DXBC-fallback-pixel";
        let gd = GraphicsDesc {
            vs: vs_bytes,
            ps: Some(ps_bytes),
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![28],
            dsv_format: 40,
            sample_count: 1,
        };

        {
            let fb = PsoManifestWriter::open(&fallback_dir).unwrap();
            assert!(fb.record_compute(&rs, cs_bytes, true, true).unwrap());
            assert!(fb.record_graphics_with_icb(&rs, &gd, true, false, true, false, None).unwrap());
        }

        {
            let w = PsoManifestWriter::open_with_fallbacks(
                &writable_dir,
                vec![fallback_dir.clone()],
            )
            .unwrap();
            assert!(
                !w.record_compute(&rs, cs_bytes, true, true).unwrap(),
                "already-bundled compute recipe must dedupe"
            );
            assert!(
                !w.record_graphics_with_icb(&rs, &gd, true, false, true, false, Some(0x1234))
                    .unwrap(),
                "already-bundled base graphics recipe must dedupe"
            );
            assert!(
                !writable_dir.join("blobs").exists(),
                "warm bundled hits must not copy blobs into writable manifest"
            );
            // First-demand lazy ICB upgrade must copy referenced blobs from fallback into
            // writable_dir so the writable manifest stays self-contained.
            assert!(w.record_graphics_icb_by_key(0x1234).unwrap());
        }

        let loaded = PsoManifest::load(&writable_dir).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        match &loaded.entries[0].recipe {
            PsoRecipe::Graphics { rs_hash, vs_hash, ps_hash, with_icb: true, .. } => {
                assert!(!loaded.read_blob(*rs_hash).unwrap().is_empty());
                assert_eq!(loaded.read_blob(*vs_hash).unwrap(), vs_bytes);
                assert_eq!(loaded.read_blob(ps_hash.unwrap()).unwrap(), ps_bytes);
            }
            other => panic!("unexpected recipe: {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn partial_failure_does_not_mark_manifest_prewarmed_while_clean_sibling_is_marked() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_manifest_partial_fail_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let clean_dir = root.join("clean_manifest");
        let broken_dir = root.join("broken_manifest");
        let pso_dir = root.join("pso_cache");

        let rs = cs_root_signature();
        let dxil = fixed_cs_dxil();

        // Clean manifest: 1 valid compute recipe.
        {
            let w = PsoManifestWriter::open(&clean_dir).unwrap();
            assert!(w.record_compute(&rs, &dxil, true, true).unwrap());
        }
        // Broken manifest: 1 valid compute recipe + 1 recipe whose DXIL blob is deleted.
        let bad_dxil = b"DXBC-intentionally-missing-blob";
        {
            let w = PsoManifestWriter::open(&broken_dir).unwrap();
            assert!(w.record_compute(&rs, &dxil, true, true).unwrap());
            assert!(w.record_compute(&rs, bad_dxil, true, true).unwrap());
        }
        let _ = std::fs::remove_file(blob_path(&broken_dir, hash128(bad_dxil)));

        let clean_digest = manifest_dir_digest(&clean_dir).unwrap();
        let broken_digest = manifest_dir_digest(&broken_dir).unwrap();
        assert_ne!(clean_digest, 0);
        assert_ne!(broken_digest, 0);
        assert_ne!(clean_digest, broken_digest);

        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cache = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let rep = prewarm_into_cache(&cache, &[clean_dir.clone(), broken_dir.clone()], 2).unwrap();
        assert_eq!(rep.pso_compiled, 1);
        assert_eq!(rep.pso_failed, 1);
        assert!(
            cache.is_manifest_prewarmed(clean_digest),
            "manifest with 0 failures must be marked prewarmed"
        );
        assert!(
            !cache.is_manifest_prewarmed(broken_digest),
            "manifest with failed recipe must NOT be marked prewarmed"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn strict_verify_fails_on_missing_or_unreadable_manifest() {
        let Some(_dev) = crate::metal::device() else {
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_verify_missing_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let pso_dir = root.join("pso_cache");
        let missing_dir = root.join("does_not_exist");
        let empty_dir = root.join("empty_manifest");
        std::fs::create_dir_all(&empty_dir).unwrap();
        std::fs::write(empty_dir.join(RECORDS_FILE), b"").unwrap();

        // Missing manifest directory must return Err (never vacuous PASS).
        let err_missing = verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&missing_dir), 1)
            .expect_err("missing manifest must fail strict verification");
        assert!(err_missing.contains("failed to load manifest"), "{err_missing}");

        // Empty manifest list must return Err.
        let err_none = verify_cache_hits_in_dir(&pso_dir, &[], 1)
            .expect_err("empty manifest list must fail strict verification");
        assert!(err_none.contains("no PSO manifest"), "{err_none}");

        // Manifest with 0 recipes must return Err.
        let err_empty = verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&empty_dir), 1)
            .expect_err("zero-recipe manifest must fail strict verification");
        assert!(err_empty.contains("0 recipes"), "{err_empty}");

        // Mix of valid + missing manifest must also fail rather than silently skipping.
        let valid_dir = root.join("valid_manifest");
        let rs = cs_root_signature();
        let w = PsoManifestWriter::open(&valid_dir).unwrap();
        assert!(w.record_compute(&rs, b"DXBC-fake", true, true).unwrap());
        drop(w);
        let err_mixed = verify_cache_hits_in_dir(&pso_dir, &[valid_dir, missing_dir], 1)
            .expect_err("missing sibling manifest must fail strict verification");
        assert!(err_mixed.contains("failed to load manifest"), "{err_mixed}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hydrate_skips_cold_and_compacting_caches_but_allows_warm_cache() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_hydrate_compacting_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        // Cold cache: 0 archives -> must skip hydration.
        let cfg_warm = PipelineCacheConfig {
            dir: Some(root.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cold = PipelineCache::open(&dev.dev, &cfg_warm).unwrap();
        assert!(!should_hydrate_cache(&cold));

        // Produce 2 distinct `.mtl4a` archives so `max_archives: 1` triggers compaction.
        let lib1 = cold
            .library_from_source(
                "hyd1",
                "kernel void k_hyd1(device uint *out [[buffer(0)]]) { out[0] = 1; }",
            )
            .unwrap();
        let _p1 = cold.compute_pipeline_from_function(Some(0xa1), &lib1, "k_hyd1").unwrap();
        assert!(cold.flush_incremental().unwrap().is_some());
        let lib2 = cold
            .library_from_source(
                "hyd2",
                "kernel void k_hyd2(device uint *out [[buffer(0)]]) { out[0] = 2; }",
            )
            .unwrap();
        let _p2 = cold.compute_pipeline_from_function(Some(0xa2), &lib2, "k_hyd2").unwrap();
        assert!(cold.flush_incremental().unwrap().is_some());
        drop(cold);

        // Warm non-compacting cache (2 archives <= 16) -> hydration enabled.
        let warm = PipelineCache::open(&dev.dev, &cfg_warm).unwrap();
        assert_eq!(warm.loaded_archive_count(), 2);
        assert!(!warm.is_compacting());
        assert!(should_hydrate_cache(&warm));
        drop(warm);

        // Compacting cache (2 archives > 1) -> hydration MUST be skipped so pipelines flow
        // through the compacting serializer before original archives are deleted.
        let cfg_compact = PipelineCacheConfig {
            dir: Some(root.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let compacting = PipelineCache::open(&dev.dev, &cfg_compact).unwrap();
        assert!(compacting.is_compacting());
        assert!(!should_hydrate_cache(&compacting));
        drop(compacting);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn verify_rejects_missing_persisted_tier1_entry_even_when_warm_in_memory() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_verify_disk_t1_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let manifest_dir = root.join("pso_manifest");
        let pso_dir = root.join("pso_cache");

        let rs = cs_root_signature();
        let dxil = fixed_cs_dxil();
        let writer = PsoManifestWriter::open(&manifest_dir).unwrap();
        assert!(writer.record_compute(&rs, &dxil, true, true).unwrap());
        drop(writer);

        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cold = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let rep = prewarm_into_cache(&cold, std::slice::from_ref(&manifest_dir), 1).unwrap();
        assert_eq!((rep.pso_compiled, rep.pso_failed), (1, 0));
        drop(cold);

        // Locate the persisted Tier-1 `.aw2s` entry written by prewarm and temporarily remove it
        // from disk while it is still warm in `ShaderPipeline::global()` memory.
        let shader_pipe = ShaderPipeline::global().unwrap();
        let opts = dxil_metal::CompileOptions::default();
        let req = CompileRequest::new(&dxil, Some(&rs), &opts)
            .stage(dxil_metal::ShaderStage::Compute);
        let key = req.cache_key(shader_pipe.converter_fingerprint());
        let entry_path = shader_pipe.cache().entry_path(key);
        let saved = entry_path.as_ref().and_then(|p| std::fs::read(p).ok());
        if let (Some(p), Some(bytes)) = (entry_path, saved) {
            let _ = std::fs::remove_file(&p);
            // If a sibling fallback copy exists on this host, we cannot simulate a missing file
            // without touching unrelated dirs; only assert miss when no fallback copy shadows it.
            let verify_res =
                verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&manifest_dir), 1).unwrap();
            let _ = std::fs::write(&p, &bytes);
            if !shader_pipe.cache().has_fallback_entry(key) {
                assert!(
                    !verify_res.passed(),
                    "verification must fail when Tier-1 `.aw2s` is missing from disk even if previously warm in memory: {verify_res:?}"
                );
                assert_eq!(verify_res.pso_misses, 1);
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn verify_rejects_missing_standalone_tier1_shader_manifest_entry() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "d3d12_pso_verify_standalone_t1_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let pso_manifest_dir = root.join("pso_manifest");
        let shader_manifest_dir = root.join("shader_manifest");
        let pso_dir = root.join("pso_cache");

        let rs = cs_root_signature();
        let dxil = fixed_cs_dxil();
        let writer = PsoManifestWriter::open(&pso_manifest_dir).unwrap();
        assert!(writer.record_compute(&rs, &dxil, true, true).unwrap());
        drop(writer);

        // Record a standalone Tier-1 shader request with a renamed Metal function name so its
        // `.aw2s` key is NOT referenced by the PSO recipe above (mirrors RT export visible fns).
        let mut standalone_opts = dxil_metal::CompileOptions::default();
        standalone_opts.metal_function_name = Some("standalone_t1_verify_fn".into());
        let standalone_req = CompileRequest::new(&dxil, Some(&rs), &standalone_opts)
            .stage(dxil_metal::ShaderStage::Compute);
        let sm_writer = dxil_metal::manifest::ManifestWriter::open(&shader_manifest_dir).unwrap();
        assert!(sm_writer.record(&standalone_req).unwrap());
        drop(sm_writer);

        // Prewarm the PSO AND compile the standalone Tier-1 shader into the host ShaderCache.
        let shader_pipe = ShaderPipeline::global().unwrap();
        let _ = shader_pipe.compile(&standalone_req).unwrap();
        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let cold = PipelineCache::open(&dev.dev, &cfg).unwrap();
        let rep = prewarm_into_cache(&cold, std::slice::from_ref(&pso_manifest_dir), 1).unwrap();
        assert_eq!((rep.pso_compiled, rep.pso_failed), (1, 0));
        drop(cold);

        // Warm check: both the PSO recipe and the standalone Tier-1 shader hit on disk.
        let pass_res = verify_cache_hits_in_dir_with_shaders(
            &pso_dir,
            std::slice::from_ref(&pso_manifest_dir),
            std::slice::from_ref(&shader_manifest_dir),
            1,
        )
        .unwrap();
        assert!(pass_res.passed(), "warm verification must pass: {pass_res:?}");
        assert_eq!((pass_res.pso_hits, pass_res.pso_misses), (1, 0));
        assert_eq!((pass_res.tier1_total, pass_res.tier1_hits, pass_res.tier1_misses), (1, 1, 0));

        // Delete ONLY the standalone Tier-1 `.aw2s` file while keeping the PSO archive and PSO's
        // own `.aw2s` file intact; verification must fail with `tier1_misses == 1`.
        let standalone_key = standalone_req.cache_key(shader_pipe.converter_fingerprint());
        let entry_path = shader_pipe.cache().entry_path(standalone_key);
        let saved = entry_path.as_ref().and_then(|p| std::fs::read(p).ok());
        if let (Some(p), Some(bytes)) = (entry_path, saved) {
            let _ = std::fs::remove_file(&p);
            let fail_res = verify_cache_hits_in_dir_with_shaders(
                &pso_dir,
                std::slice::from_ref(&pso_manifest_dir),
                std::slice::from_ref(&shader_manifest_dir),
                1,
            )
            .unwrap();
            let _ = std::fs::write(&p, &bytes);
            if !shader_pipe.cache().has_fallback_entry(standalone_key) {
                assert!(
                    !fail_res.passed(),
                    "verification must fail when standalone Tier-1 `.aw2s` is missing: {fail_res:?}"
                );
                assert_eq!((fail_res.pso_hits, fail_res.pso_misses), (1, 0));
                assert_eq!((fail_res.tier1_total, fail_res.tier1_hits, fail_res.tier1_misses), (1, 0, 1));
            }
        }

        // Explicitly requested missing Tier-1 shader manifest must fail strictly instead of being
        // silently skipped during discovery.
        let missing_sm = root.join("nonexistent_shader_manifest");
        let err = verify_cache_hits_in_dir_with_shaders(
            &pso_dir,
            std::slice::from_ref(&pso_manifest_dir),
            std::slice::from_ref(&missing_sm),
            1,
        )
        .expect_err("missing explicit Tier-1 shader manifest must error");
        assert!(
            err.contains("shader verify: failed to load manifest"),
            "unexpected error: {err}"
        );

        // Auto-scoped nonexistent per-game default PSO manifest must NOT block shader-only
        // verification when the user passed an explicit valid Tier-1 shader manifest.
        let prev_pso_cache = std::env::var_os("PORT_PSO_CACHE");
        let prev_pso_m = std::env::var_os("PORT_PSO_MANIFEST");
        let prev_aw2_pso_m = std::env::var_os("AW2_PSO_MANIFEST");
        let prev_sm = std::env::var_os("PORT_SHADER_MANIFEST");
        let prev_aw2_sm = std::env::var_os("AW2_SHADER_MANIFEST");
        let prev_auto_pso = AUTO_SCOPED_PSO_MANIFEST.load(Ordering::Relaxed);
        let prev_auto_sm = AUTO_SCOPED_SHADER_MANIFEST.load(Ordering::Relaxed);

        std::env::set_var("PORT_PSO_CACHE", &pso_dir);
        std::env::remove_var("PORT_PSO_MANIFEST");
        std::env::remove_var("AW2_PSO_MANIFEST");
        std::env::set_var("PORT_SHADER_MANIFEST", &shader_manifest_dir);
        std::env::remove_var("AW2_SHADER_MANIFEST");
        scope_default_manifests_for_app_id("shader-only-game");
        assert!(AUTO_SCOPED_PSO_MANIFEST.load(Ordering::Relaxed));
        assert!(!AUTO_SCOPED_SHADER_MANIFEST.load(Ordering::Relaxed));

        let shader_only_res = verify_cache_hits_for_current_device(None, Some(1));

        AUTO_SCOPED_PSO_MANIFEST.store(prev_auto_pso, Ordering::Relaxed);
        AUTO_SCOPED_SHADER_MANIFEST.store(prev_auto_sm, Ordering::Relaxed);
        for (k, v) in [
            ("PORT_PSO_CACHE", prev_pso_cache),
            ("PORT_PSO_MANIFEST", prev_pso_m),
            ("AW2_PSO_MANIFEST", prev_aw2_pso_m),
            ("PORT_SHADER_MANIFEST", prev_sm),
            ("AW2_SHADER_MANIFEST", prev_aw2_sm),
        ] {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }

        let shader_only_res = shader_only_res
            .expect("shader-only verify must succeed when auto-scoped PSO manifest is absent");
        assert!(shader_only_res.passed(), "{shader_only_res:?}");
        assert_eq!((shader_only_res.pso_total, shader_only_res.tier1_total, shader_only_res.tier1_hits), (0, 1, 1));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_launch_detects_and_selectively_repairs_missing_writable_recipes_without_recompiling_warm_ones() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let vs_dxil: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
        let root = std::env::temp_dir().join(format!(
            "d3d12_warm_selective_repair_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let writable_dir = root.join("writable_manifest");
        let pso_dir = root.join("pso_cache");

        let cs_rs = cs_root_signature();
        let cs_dxil = fixed_cs_dxil();
        let gfx_rs = RootSignature::new(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        })
        .unwrap();
        let gd = GraphicsDesc {
            vs: vs_dxil,
            ps: None,
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![],
            dsv_format: 40,
            sample_count: 1,
        };

        // Writable manifest contains BOTH compute recipe A and graphics+ICB recipe B.
        {
            let w = PsoManifestWriter::open(&writable_dir).unwrap();
            assert!(w.record_compute(&cs_rs, &cs_dxil, true, true).unwrap());
            assert!(w.record_graphics_with_icb(&gfx_rs, &gd, true, true, true, false, None).unwrap());
        }
        let manifest_digest = manifest_dir_digest(&writable_dir).unwrap();
        assert_ne!(manifest_digest, 0);

        // Populate device cache with ONLY compute recipe A (simulating a populated device whose
        // archives lag behind the writable manifest).
        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        {
            let seed = PipelineCache::open(&dev.dev, &cfg).unwrap();
            let _ = ComputePipeline::new_in_cache(&seed, cs_rs.clone(), &cs_dxil, "seed_cs", true, true).unwrap();
            assert!(seed.flush().unwrap().is_some());
        }

        // Populated device launch (`only_if_cold = true`): must detect the 1 missing graphics
        // recipe while skipping the already-indexed compute recipe.
        let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(!warm.is_cold_device());
        assert!(!warm.is_manifest_prewarmed(manifest_digest));
        assert!(
            warm_launch_prewarm_needed_in_cache(&warm, std::slice::from_ref(&writable_dir), true, 2),
            "populated device with missing writable recipe must request selective repair"
        );
        assert_eq!(warm.archive_probes(), 0, "coverage check must not probe MTL4Archives");
        assert_eq!(warm.stats().compiles, 0, "coverage check must not compile");

        let observed_totals = Mutex::new(Vec::new());
        let rep = prewarm_selective_into_cache_with_progress(
            &warm,
            std::slice::from_ref(&writable_dir),
            2,
            true,
            |p| observed_totals.lock().unwrap().push(p.total),
        )
        .unwrap();
        assert!(!rep.was_cold_device);
        assert!(!rep.skipped_warm);
        assert_eq!(rep.pso_total, 2);
        assert_eq!(rep.pso_indexed_skips, 1, "already-indexed compute recipe must be skipped");
        assert_eq!(rep.pso_compiled, 2);
        assert_eq!(rep.pso_failed, 0);
        // Only graphics primary + graphics ICB (2 Metal PSOs) compiled; compute was skipped!
        assert_eq!(rep.pso_new_compiles, 2);
        assert_eq!(warm.archive_probes(), 0, "already-indexed compute recipe must not be probed");
        assert!(rep.archive_written.as_ref().is_some_and(|p| p.is_file()));
        assert!(
            observed_totals.lock().unwrap().iter().all(|&t| t == 1),
            "progress bar total should reflect only the 1 missing recipe"
        );
        assert!(warm.is_manifest_prewarmed(manifest_digest));
        drop(warm);

        // Next warm launch: fully warm fast skip!
        let warm2 = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(warm2.is_manifest_prewarmed(manifest_digest));
        assert!(
            !warm_launch_prewarm_needed_in_cache(&warm2, std::slice::from_ref(&writable_dir), true, 2),
            "fully warm title must skip prewarm immediately"
        );
        let rep2 = prewarm_selective_into_cache_with_progress(
            &warm2,
            std::slice::from_ref(&writable_dir),
            2,
            true,
            |_| panic!("fully warm launch must not emit progress callbacks"),
        )
        .unwrap();
        assert!(rep2.skipped_warm);
        assert_eq!((rep2.pso_new_compiles, warm2.archive_probes()), (0, 0));
        drop(warm2);

        // Strict archive-only verification in a fresh cache proves 100% coverage.
        let ver = verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&writable_dir), 2).unwrap();
        assert!(ver.passed(), "{ver:?}");
        assert_eq!((ver.pso_total, ver.pso_hits, ver.pso_misses, ver.compiles), (2, 2, 0, 0));
        assert_eq!(ver.archive_hits, 3, "compute + graphics primary + graphics ICB");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_launch_skips_progress_and_marks_ledger_when_unseen_writable_manifest_is_already_covered() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let vs_dxil: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
        let root = std::env::temp_dir().join(format!(
            "d3d12_warm_already_covered_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let writable_dir = root.join("writable_manifest");
        let pso_dir = root.join("pso_cache");

        let cs_rs = cs_root_signature();
        let cs_dxil = fixed_cs_dxil();
        let gfx_rs = RootSignature::new(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        })
        .unwrap();
        let gd = GraphicsDesc {
            vs: vs_dxil,
            ps: None,
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![],
            dsv_format: 40,
            sample_count: 1,
        };

        {
            let w = PsoManifestWriter::open(&writable_dir).unwrap();
            assert!(w.record_compute(&cs_rs, &cs_dxil, true, true).unwrap());
            assert!(w.record_graphics_with_icb(&gfx_rs, &gd, true, false, true, false, None).unwrap());
        }
        let manifest_digest = manifest_dir_digest(&writable_dir).unwrap();

        // Populate device cache with BOTH recipes directly, WITHOUT marking prewarmed_manifests.txt.
        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        {
            let seed = PipelineCache::open(&dev.dev, &cfg).unwrap();
            let _ = ComputePipeline::new_in_cache(&seed, cs_rs.clone(), &cs_dxil, "cov_cs", true, true).unwrap();
            let _ = GraphicsPipeline::new_in_cache(&seed, gfx_rs.clone(), &gd, "cov_gfx", true, true, false).unwrap();
            assert!(seed.flush().unwrap().is_some());
        }

        // Launch on populated device with unseen digest whose recipes are ALREADY 100% indexed:
        // must return `false` (no progress window!), perform 0 compiles & 0 archive probes, and
        // record the digest in `prewarmed_manifests.txt` so subsequent launches skip in <1 ms.
        let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(!warm.is_manifest_prewarmed(manifest_digest));
        assert!(
            !warm_launch_prewarm_needed_in_cache(&warm, std::slice::from_ref(&writable_dir), true, 2),
            "already-covered unseen manifest must not trigger prewarm UI"
        );
        assert_eq!((warm.stats().compiles, warm.archive_probes()), (0, 0));
        assert!(
            warm.is_manifest_prewarmed(manifest_digest),
            "verified 100% covered manifest must be recorded in prewarmed_manifests.txt"
        );
        drop(warm);

        let warm_again = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(warm_again.is_manifest_prewarmed(manifest_digest));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_launch_selective_repair_preserves_other_game_shards_under_compaction() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let vs_dxil: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
        let root = std::env::temp_dir().join(format!(
            "d3d12_warm_repair_compaction_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let game_a_manifest = root.join("game_a_manifest");
        let pso_dir = root.join("pso_cache");

        let cs_rs = cs_root_signature();
        let cs_dxil = fixed_cs_dxil();
        let gfx_rs = RootSignature::new(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        })
        .unwrap();
        let gd = GraphicsDesc {
            vs: vs_dxil,
            ps: None,
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![],
            dsv_format: 40,
            sample_count: 1,
        };

        // Game A writable manifest has compute (present) + graphics (missing).
        {
            let w = PsoManifestWriter::open(&game_a_manifest).unwrap();
            assert!(w.record_compute(&cs_rs, &cs_dxil, true, true).unwrap());
            assert!(w.record_graphics_with_icb(&gfx_rs, &gd, true, false, true, false, None).unwrap());
        }

        // Seed 2 shards: Shard 1 holds Game B's pipeline, Shard 2 holds Game A's compute pipeline.
        let cfg_seed = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };
        {
            let seed = PipelineCache::open(&dev.dev, &cfg_seed).unwrap();
            let lib_b = seed
                .library_from_source(
                    "game_b",
                    "kernel void k_game_b(device uint *o [[buffer(0)]]) { o[0] = 77; }",
                )
                .unwrap();
            let _ = seed.compute_pipeline_from_function(Some(0xBEEF_B001), &lib_b, "k_game_b").unwrap();
            assert!(seed.flush_incremental().unwrap().is_some());
            let _ = ComputePipeline::new_in_cache(&seed, cs_rs.clone(), &cs_dxil, "a_cs", true, true).unwrap();
            assert!(seed.flush_incremental().unwrap().is_some());
        }

        // Open with max_archives = 1 (compacting!) and run warm-launch selective repair for Game A.
        let cfg_compact = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let cache = PipelineCache::open(&dev.dev, &cfg_compact).unwrap();
        assert!(cache.is_compacting());
        assert!(warm_launch_prewarm_needed_in_cache(
            &cache,
            std::slice::from_ref(&game_a_manifest),
            true,
            2
        ));
        let rep = prewarm_selective_into_cache_with_progress(
            &cache,
            std::slice::from_ref(&game_a_manifest),
            2,
            true,
            |_| {},
        )
        .unwrap();
        assert_eq!((rep.pso_total, rep.pso_indexed_skips, rep.pso_compiled, rep.pso_failed), (2, 1, 2, 0));
        assert_eq!(rep.pso_new_compiles, 1, "only the missing graphics pipeline should compile");
        assert!(
            !cache.is_compacting() && should_hydrate_cache(&cache),
            "after lossless compaction flush, cache must transition to non-compacting so hydration can run"
        );
        drop(cache);

        // Reopen at max_archives = 1: must NOT re-compact, Game A is warm, and Game B survived!
        let reopen = PipelineCache::open(&dev.dev, &cfg_compact).unwrap();
        assert!(!reopen.is_compacting());
        assert!(!warm_launch_prewarm_needed_in_cache(
            &reopen,
            std::slice::from_ref(&game_a_manifest),
            true,
            2
        ));
        let lib_b = reopen
            .library_from_source(
                "game_b",
                "kernel void k_game_b(device uint *o [[buffer(0)]]) { o[0] = 77; }",
            )
            .unwrap();
        dxil_metal::pso_cache::run_archive_only(|| {
            reopen.compute_pipeline_from_function(Some(0xBEEF_B001), &lib_b, "k_game_b")
        })
        .expect("Game B pipeline must survive Game A selective repair + compaction");
        assert_eq!((reopen.stats().archive_hits, reopen.stats().compiles), (1, 0));
        drop(reopen);

        // Strict verification of Game A's full manifest passes 100%.
        let ver = verify_cache_hits_in_dir(&pso_dir, std::slice::from_ref(&game_a_manifest), 2).unwrap();
        assert!(ver.passed(), "{ver:?}");
        assert_eq!((ver.pso_total, ver.pso_hits, ver.pso_misses, ver.compiles), (2, 2, 0, 0));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_launch_broken_recipe_skips_covered_siblings_and_leaves_ledger_unmarked() {
        let Some(dev) = crate::metal::device() else {
            return;
        };
        if !dxil_metal::converter_available() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "d3d12_warm_broken_recipe_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let manifest_dir = root.join("broken_writable");
        let pso_dir = root.join("pso_cache");

        let cs_rs = cs_root_signature();
        let cs_dxil = fixed_cs_dxil();
        let bad_dxil = b"DXBC-missing-for-selective-repair";
        {
            let w = PsoManifestWriter::open(&manifest_dir).unwrap();
            assert!(w.record_compute(&cs_rs, &cs_dxil, true, true).unwrap());
            assert!(w.record_compute(&cs_rs, bad_dxil, true, true).unwrap());
        }
        let _ = std::fs::remove_file(blob_path(&manifest_dir, hash128(bad_dxil)));
        let digest = manifest_dir_digest(&manifest_dir).unwrap();

        let cfg = PipelineCacheConfig {
            dir: Some(pso_dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        {
            let seed = PipelineCache::open(&dev.dev, &cfg).unwrap();
            let _ = ComputePipeline::new_in_cache(&seed, cs_rs.clone(), &cs_dxil, "ok_cs", true, true).unwrap();
            assert!(seed.flush().unwrap().is_some());
        }

        let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
        assert!(warm_launch_prewarm_needed_in_cache(
            &warm,
            std::slice::from_ref(&manifest_dir),
            true,
            2
        ));
        let rep = prewarm_selective_into_cache_with_progress(
            &warm,
            std::slice::from_ref(&manifest_dir),
            2,
            true,
            |_| {},
        )
        .unwrap();
        assert_eq!((rep.pso_total, rep.pso_indexed_skips, rep.pso_compiled, rep.pso_failed), (2, 1, 1, 1));
        assert_eq!((rep.pso_new_compiles, warm.archive_probes()), (0, 0));
        assert!(!warm.is_manifest_prewarmed(digest));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn discover_warm_launch_pso_dirs_respects_per_game_scoping() {
        let root = std::env::temp_dir().join(format!(
            "d3d12_warm_discover_scope_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let pso_dir = root.join("pso");
        let shared_dir = pso_dir.join("pso_manifest");
        let game_a_dir = pso_dir.join("pso_manifests/game-a");
        let game_b_dir = pso_dir.join("pso_manifests/game-b");
        for d in [&shared_dir, &game_a_dir, &game_b_dir] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join(RECORDS_FILE), b"").unwrap();
        }

        let prev_pso_cache = std::env::var_os("PORT_PSO_CACHE");
        let prev_pso_m = std::env::var_os("PORT_PSO_MANIFEST");
        let prev_aw2_pso_m = std::env::var_os("AW2_PSO_MANIFEST");
        let prev_fb = std::env::var_os("PORT_PSO_MANIFEST_FALLBACK");
        let prev_sc_fb = std::env::var_os("PORT_SHADER_CACHE_FALLBACK");
        let prev_auto = AUTO_SCOPED_PSO_MANIFEST.load(Ordering::Relaxed);

        std::env::set_var("PORT_PSO_CACHE", &pso_dir);
        std::env::remove_var("PORT_PSO_MANIFEST");
        std::env::remove_var("AW2_PSO_MANIFEST");
        std::env::remove_var("PORT_PSO_MANIFEST_FALLBACK");
        std::env::set_var("PORT_SHADER_CACHE_FALLBACK", "0");

        // Unscoped launch: includes legacy shared `pso_manifest`, excludes per-game subdirs.
        let unscoped = discover_warm_launch_pso_dirs();
        assert_eq!(unscoped, vec![shared_dir.clone()]);

        // Scoped to game-a: includes ONLY game-a, excludes game-b and legacy shared dir.
        scope_default_manifests_for_app_id("game-a");
        let scoped = discover_warm_launch_pso_dirs();
        assert_eq!(scoped, vec![game_a_dir.clone()]);

        AUTO_SCOPED_PSO_MANIFEST.store(prev_auto, Ordering::Relaxed);
        for (k, v) in [
            ("PORT_PSO_CACHE", prev_pso_cache),
            ("PORT_PSO_MANIFEST", prev_pso_m),
            ("AW2_PSO_MANIFEST", prev_aw2_pso_m),
            ("PORT_PSO_MANIFEST_FALLBACK", prev_fb),
            ("PORT_SHADER_CACHE_FALLBACK", prev_sc_fb),
        ] {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
