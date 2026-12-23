//! Generic CUDA fatbin / PTX compute runtime on Metal 4.
//!
//! Backs `NvAPI_D3D12_CreateCubinComputeShader*`,
//! `NvAPI_D3D12_DestroyCubinComputeShader`, `NvAPI_D3D12_LaunchCubinShader`,
//! `NvAPI_D3D12_GetCudaTextureObject`, and `NvAPI_D3D12_GetCudaSurfaceObject`
//! without embedding any proprietary shader code or external tools.
//!
//! At shader creation time, the PTX payload is extracted from the caller's
//! fatbin (or standalone PTX buffer) by [`fatbin`], translated to MSL 4.0 by
//! [`ptx`], compiled with `MTLMathMode::Safe` + `Precise` floating-point
//! functions, and cached in memory (keyed by content hash, entry name, and
//! threadgroup size).

pub mod fatbin;
pub mod ptx;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::binding::{MtlArgumentTable, UploadRing};
use super::pipeline::{compute_pipeline_from_function_tg, MtlComputePipeline};
use super::resource::MtlBuffer;

/// Bump whenever `ptx.rs` codegen changes so on-disk PSO archives stay fresh.
pub(crate) const TRANSLATOR_VERSION: &str = "v21";

const MAX_TEX_SLOTS: usize = 8192;
const MAX_SURF_SLOTS: usize = 4096;
/// Number of striped 32-bit device locks backing emulated 64-bit `atom`/`red`
/// `min`/`max` (Metal has no signed 64-bit or value-returning 64-bit atomics).
/// Must be a power of two.
const ATOM_LOCK_COUNT: usize = 262_144;
const PARAM_ALIGN: usize = 256;
/// Maximum total `device` scratch bytes allocated for a single dispatch whose
/// shared memory spilled beyond Apple Silicon's 32 KiB on-chip `threadgroup` SRAM.
pub const MAX_SPILLED_SMEM_POOL_BYTES: usize = 256 << 20;

/// Handle returned to callers of `create_shader` (maps to `NVDX_ObjectHandle`).
pub type CubinHandle = u64;

/// Compiled, dispatch-ready Metal compute pipeline for a single CUDA kernel.
pub struct CompiledCubin {
    pub entry_name: String,
    pub block: [u32; 3],
    pub param_bytes: usize,
    pub shared_bytes: usize,
    pub dyn_shared_offset: usize,
    pub uses_threadgroup_param: bool,
    pub uses_device_shared: bool,
    pub uses_smem_info: bool,
    pub uses_nax_mma: bool,
    pub mma_tg_bytes: usize,
    pub local_bytes: usize,
    pub arch: u32,
    _ro_globals: Option<Retained<MtlBuffer>>,
    ro_globals_va: u64,
    pending: Mutex<Option<(String, String, String)>>, // (msl, msl_name, label) freed once compiled
    pso: OnceLock<Result<Retained<MtlComputePipeline>, String>>,
}
unsafe impl Send for CompiledCubin {}
unsafe impl Sync for CompiledCubin {}

impl CompiledCubin {
    /// Ensure the Metal compute pipeline state is compiled (lazy on first launch
    /// so eagerly registered but unused DLL shader variants are never compiled).
    pub fn pipeline(&self) -> Result<&MtlComputePipeline, String> {
        self.pso
            .get_or_init(|| {
                let (msl, msl_name, label) = self
                    .pending
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or_else(|| format!("cubin: missing MSL for {}", self.entry_name))?;
                let t0 = std::time::Instant::now();
                let lib = compile_msl(&msl, &label)?;
                let pso = compute_pipeline_from_function_tg(&lib, &msl_name, Some(self.block))
                    .map_err(|e| format!("cubin: PSO {label}: {e}"))?;
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if ms >= 250.0 {
                    log::info!(
                        target: "d3d",
                        "cubin: compiled {label} in {ms:.0} ms (params={}B, smem={}B, nax={}, mma_tg={}B)",
                        self.param_bytes,
                        self.shared_bytes,
                        self.uses_nax_mma,
                        self.mma_tg_bytes,
                    );
                } else {
                    log::debug!(
                        target: "d3d",
                        "cubin: compiled {label} in {ms:.0} ms (params={}B, smem={}B, nax={}, mma_tg={}B)",
                        self.param_bytes,
                        self.shared_bytes,
                        self.uses_nax_mma,
                        self.mma_tg_bytes,
                    );
                }
                Ok(pso)
            })
            .as_deref()
            .map_err(Clone::clone)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaObjTableHeader {
    tex_va: u64,
    surf_va: u64,
    atom_locks_va: u64,
    tex_cap: u32,
    surf_cap: u32,
    atom_lock_mask: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaTexSlot {
    tex_id: u64,
    utex_id: u64,
    smp_id: u64,
    valid: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaSurfSlot {
    rw_id: u64,
    urw_id: u64,
    valid: u32,
    fmt: u32,
}

const _: () = assert!(std::mem::size_of::<CudaObjTableHeader>() == 40);
const _: () = assert!(std::mem::size_of::<CudaTexSlot>() == 32);
const _: () = assert!(std::mem::size_of::<CudaSurfSlot>() == 24);

const HEADER_BYTES: usize = 64;
const TEX_OFFSET: usize = HEADER_BYTES;
const SURF_OFFSET: usize = TEX_OFFSET + MAX_TEX_SLOTS * std::mem::size_of::<CudaTexSlot>();
const TABLE_TOTAL_BYTES: usize = SURF_OFFSET + MAX_SURF_SLOTS * std::mem::size_of::<CudaSurfSlot>();

struct ObjTable {
    buf: Retained<MtlBuffer>,
    _atom_locks_buf: Retained<MtlBuffer>,
    gpu_va: u64,
    cpu: *mut u8,
    default_sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    default_sampler_id: u64,
    tex_map: HashMap<(u64, u64), u32>,
    tex_next: u32,
    surf_map: HashMap<u64, u32>,
    surf_next: u32,
}
unsafe impl Send for ObjTable {}
unsafe impl Sync for ObjTable {}

impl ObjTable {
    fn new() -> Result<Self, String> {
        let d = super::device().ok_or("cubin: no Metal device")?;
        let buf = d
            .dev
            .newBufferWithLength_options(TABLE_TOTAL_BYTES, MTLResourceOptions::StorageModeShared)
            .ok_or("cubin: failed to allocate object table buffer")?;
        buf.setLabel(Some(&NSString::from_str("port cubin object table")));
        let cpu = buf.contents().as_ptr() as *mut u8;
        unsafe {
            std::ptr::write_bytes(cpu, 0, TABLE_TOTAL_BYTES);
        }
        let atom_locks_bytes = ATOM_LOCK_COUNT * std::mem::size_of::<u32>();
        let atom_locks_buf = d
            .dev
            .newBufferWithLength_options(atom_locks_bytes, MTLResourceOptions::StorageModeShared)
            .ok_or("cubin: failed to allocate atomic64 lock buffer")?;
        atom_locks_buf.setLabel(Some(&NSString::from_str("port cubin atomic64 locks")));
        unsafe {
            std::ptr::write_bytes(atom_locks_buf.contents().as_ptr() as *mut u8, 0, atom_locks_bytes);
        }
        d.add_resident(ProtocolObject::from_ref(&*atom_locks_buf));

        let gpu_va = buf.gpuAddress();
        let hdr = CudaObjTableHeader {
            tex_va: gpu_va + TEX_OFFSET as u64,
            surf_va: gpu_va + SURF_OFFSET as u64,
            atom_locks_va: atom_locks_buf.gpuAddress(),
            tex_cap: MAX_TEX_SLOTS as u32,
            surf_cap: MAX_SURF_SLOTS as u32,
            atom_lock_mask: (ATOM_LOCK_COUNT - 1) as u32,
            _pad: 0,
        };
        unsafe {
            std::ptr::write_unaligned(cpu as *mut CudaObjTableHeader, hdr);
        }
        d.add_resident(ProtocolObject::from_ref(&*buf));

        let sdesc = MTLSamplerDescriptor::new();
        sdesc.setMinFilter(MTLSamplerMinMagFilter::Nearest);
        sdesc.setMagFilter(MTLSamplerMinMagFilter::Nearest);
        sdesc.setMipFilter(MTLSamplerMipFilter::Nearest);
        sdesc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sdesc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sdesc.setRAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sdesc.setSupportArgumentBuffers(true);
        let default_sampler = d
            .dev
            .newSamplerStateWithDescriptor(&sdesc)
            .ok_or("cubin: failed to create fallback sampler")?;
        let default_sampler_id: u64 =
            unsafe { std::mem::transmute::<MTLResourceID, u64>(default_sampler.gpuResourceID()) };

        Ok(Self {
            buf,
            _atom_locks_buf: atom_locks_buf,
            gpu_va,
            cpu,
            default_sampler,
            default_sampler_id,
            tex_map: HashMap::new(),
            tex_next: 1,
            surf_map: HashMap::new(),
            surf_next: 1,
        })
    }

    fn insert_tex(&mut self, tex_id: u64, smp_id: u64) -> Result<u32, String> {
        if tex_id == 0 {
            return Ok(0);
        }
        let smp = if smp_id != 0 { smp_id } else { self.default_sampler_id };
        if let Some(&idx) = self.tex_map.get(&(tex_id, smp)) {
            return Ok(idx);
        }
        if (self.tex_next as usize) >= MAX_TEX_SLOTS {
            return Err(format!(
                "cubin: CUDA texture object table exhausted ({MAX_TEX_SLOTS} slots)"
            ));
        }
        let idx = self.tex_next;
        self.tex_next += 1;
        let slot = CudaTexSlot { tex_id, utex_id: tex_id, smp_id: smp, valid: 1, pad: 0 };
        unsafe {
            let dst = self.cpu.add(TEX_OFFSET + (idx as usize) * std::mem::size_of::<CudaTexSlot>());
            std::ptr::write_unaligned(dst as *mut CudaTexSlot, slot);
        }
        self.tex_map.insert((tex_id, smp), idx);
        let _ = (&self.buf, &self.default_sampler);
        Ok(idx)
    }

    fn insert_surf(&mut self, rw_id: u64, fmt: u32) -> Result<u32, String> {
        if rw_id == 0 {
            return Ok(0);
        }
        if let Some(&idx) = self.surf_map.get(&rw_id) {
            if fmt != 0 {
                unsafe {
                    let dst = self.cpu.add(SURF_OFFSET + (idx as usize) * std::mem::size_of::<CudaSurfSlot>());
                    let mut cur = std::ptr::read_unaligned(dst as *const CudaSurfSlot);
                    if cur.fmt == 0 {
                        cur.fmt = fmt;
                        std::ptr::write_unaligned(dst as *mut CudaSurfSlot, cur);
                    }
                }
            }
            return Ok(idx);
        }
        if (self.surf_next as usize) >= MAX_SURF_SLOTS {
            return Err(format!(
                "cubin: CUDA surface object table exhausted ({MAX_SURF_SLOTS} slots)"
            ));
        }
        let idx = self.surf_next;
        self.surf_next += 1;
        let slot = CudaSurfSlot { rw_id, urw_id: rw_id, valid: 1, fmt };
        unsafe {
            let dst = self.cpu.add(SURF_OFFSET + (idx as usize) * std::mem::size_of::<CudaSurfSlot>());
            std::ptr::write_unaligned(dst as *mut CudaSurfSlot, slot);
        }
        self.surf_map.insert(rw_id, idx);
        Ok(idx)
    }
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct CacheKey {
    hash: u128,
    entry: String,
    block: [u32; 3],
    force_device_shared: bool,
    use_nax_mma: bool,
}

struct Runtime {
    pso_cache: HashMap<CacheKey, Arc<CompiledCubin>>,
    /// Maps each caller handle to `(compiled PSO, dyn_shared_bytes)` so multiple
    /// dynamic-shared-memory sizes share the same compiled PSO.
    handles: HashMap<CubinHandle, (Arc<CompiledCubin>, u32)>,
    next_handle: CubinHandle,
}

fn runtime() -> &'static Mutex<Runtime> {
    static RT: OnceLock<Mutex<Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        Mutex::new(Runtime {
            pso_cache: HashMap::new(),
            handles: HashMap::new(),
            next_handle: 0x4355_4200_0000_0001,
        })
    })
}

fn obj_table() -> Result<&'static Mutex<ObjTable>, String> {
    static TBL: OnceLock<Result<Mutex<ObjTable>, String>> = OnceLock::new();
    TBL.get_or_init(|| ObjTable::new().map(Mutex::new))
        .as_ref()
        .map_err(Clone::clone)
}

static LAUNCH_COUNT: AtomicU64 = AtomicU64::new(0);

/// Total cubin launches encoded since process start.
pub fn launch_count() -> u64 {
    LAUNCH_COUNT.load(Ordering::Relaxed)
}

/// Optional MSL dump directory (`PORT_CUBIN_DUMP_DIR`) for offline inspection.
fn dump_dir() -> Option<PathBuf> {
    std::env::var_os("PORT_CUBIN_DUMP_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Resolve whether `mma.sync.aligned.m16n8k16` FP16 ops should lower to Metal
/// Performance Primitives `mpp::tensor_ops::matmul2d`.
///
/// `auto` (default) enables it on `Apple9`+ Metal 4 GPUs: `Apple10`+ (M5 / A19 /
/// M6 / A20 Pro+) routes `matmul2d` to the per-core GPU Neural Accelerators, and
/// `Apple9` (M3 / M4 / A17 / A18) still gains ~1.1–1.4× on `nvngx_dlssg.dll` by
/// replacing per-MMA `simd_shuffle` transposes with fused wider `matmul2d` tiles
/// (at the cost of a one-time cold Metal compile). `Apple7–8` (M1 / M2 / A14–A16)
/// stay on `simdgroup_half8x8` unless forced with `PORT_CUBIN_NAX=1`.
pub fn nax_mma_enabled() -> bool {
    if let Ok(raw) = std::env::var("PORT_CUBIN_NAX") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" => return true,
            "0" | "false" | "off" | "no" => return false,
            _ => {}
        }
    }
    super::device().is_some_and(|d| d.apple_gpu_family >= 9 && d.metal4)
}

/// Compile MSL source into a Metal library with `Safe`/`Precise` IEEE math.
pub fn compile_msl(msl: &str, label: &str) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
    let d = super::device().ok_or("cubin: no Metal device")?;
    let try_ver = |ver: Option<MTLLanguageVersion>| -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
        let opts = MTLCompileOptions::new();
        if let Some(v) = ver {
            opts.setLanguageVersion(v);
        }
        opts.setMathMode(MTLMathMode::Safe);
        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
        d.dev
            .newLibraryWithSource_options_error(&NSString::from_str(msl), Some(&opts))
            .map_err(|e| format!("cubin: compile {label}: {e}"))
    };
    if d.has_neural_accelerators() || msl.contains("mpp::tensor_ops") {
        try_ver(Some(dxil_metal::pso_cache::LANGUAGE_VERSION_4_1))
            .or_else(|_| try_ver(Some(MTLLanguageVersion::Version4_0)))
            .or_else(|_| try_ver(None))
    } else {
        try_ver(Some(MTLLanguageVersion::Version4_0))
            .or_else(|_| try_ver(Some(dxil_metal::pso_cache::LANGUAGE_VERSION_4_1)))
            .or_else(|_| try_ver(None))
    }
}

/// Compile a single PTX entry (from a fatbin or plain PTX blob) without registering
/// a handle. Useful for offline inspection/validation.
pub fn compile_blob(
    blob: &[u8],
    entry_name: Option<&str>,
    block: [u32; 3],
) -> Result<(Arc<CompiledCubin>, ptx::TranslatedKernel), String> {
    let (compiled, tk) = translate_blob_with_opts(blob, entry_name, block, false, nax_mma_enabled())?;
    let _ = compiled.pipeline()?;
    Ok((compiled, tk))
}

fn translate_blob_with_opts(
    blob: &[u8],
    entry_name: Option<&str>,
    block: [u32; 3],
    force_device_shared: bool,
    use_nax_mma: bool,
) -> Result<(Arc<CompiledCubin>, ptx::TranslatedKernel), String> {
    let bx = block[0].max(1);
    let by = block[1].max(1);
    let bz = block[2].max(1);
    let norm_block = [bx, by, bz];
    let block_warps = (bx.saturating_mul(by).saturating_mul(bz)).div_ceil(32).max(1) as usize;
    let ptx_entry = fatbin::select_ptx(blob, entry_name)?;
    // If a multi-member fatbin holds sibling same-arch PTX units, make their
    // `.func` definitions available for cross-unit calls.
    let all_entries = fatbin::extract_ptx_entries(blob).unwrap_or_default();
    let siblings: Vec<&str> = if all_entries.len() > 1 {
        all_entries
            .iter()
            .filter(|e| e.arch == ptx_entry.arch && e.ptx != ptx_entry.ptx)
            .map(|e| e.ptx.as_str())
            .collect()
    } else {
        Vec::new()
    };
    let topts = ptx::TranslateOpts {
        force_device_shared,
        extra_func_ptx: &siblings,
        use_nax_mma,
        use_fp8_nax: use_nax_mma && super::device().is_some_and(|d| d.has_neural_accelerators()),
        block_warps,
    };
    let translated = ptx::translate_entry_with_opts(&ptx_entry.ptx, entry_name, &topts)?;
    if let Some(dir) = dump_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let h = fatbin::fnv1a_64(blob);
        let s_dev = if translated.uses_device_shared { "_devsmem" } else { "" };
        let s_nax = if translated.uses_nax_mma { "_nax" } else { "" };
        let fname = format!("{h:016x}_{}{s_dev}{s_nax}.metal", translated.entry_name);
        let _ = std::fs::write(dir.join(fname), &translated.msl);
    }
    let (ro_globals_buf, ro_globals_va) = if !translated.ro_global_bytes.is_empty() {
        let d = super::device().ok_or("cubin: no Metal device for read-only .global data")?;
        let len = align_up_16(translated.ro_global_bytes.len()).max(16);
        let buf = d
            .dev
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .ok_or("cubin: failed to allocate read-only .global buffer")?;
        unsafe {
            let dst = buf.contents().as_ptr() as *mut u8;
            std::ptr::write_bytes(dst, 0, len);
            std::ptr::copy_nonoverlapping(
                translated.ro_global_bytes.as_ptr(),
                dst,
                translated.ro_global_bytes.len(),
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let va = buf.gpuAddress();
        (Some(buf), va)
    } else {
        (None, 0)
    };
    let label = format!("{} (sm_{}, {}x{}x{})", translated.entry_name, ptx_entry.arch, bx, by, bz);
    let compiled = Arc::new(CompiledCubin {
        entry_name: translated.entry_name.clone(),
        block: norm_block,
        param_bytes: translated.param_bytes,
        shared_bytes: translated.shared_bytes,
        dyn_shared_offset: translated.dyn_shared_offset,
        uses_threadgroup_param: translated.uses_dynamic_shared,
        uses_device_shared: translated.uses_device_shared,
        uses_smem_info: translated.uses_smem_info,
        uses_nax_mma: translated.uses_nax_mma,
        mma_tg_bytes: translated.mma_tg_bytes,
        local_bytes: translated.local_bytes,
        arch: ptx_entry.arch,
        _ro_globals: ro_globals_buf,
        ro_globals_va,
        pending: Mutex::new(Some((translated.msl.clone(), translated.msl_name.clone(), label))),
        pso: OnceLock::new(),
    });
    Ok((compiled, translated))
}

#[inline]
fn align_up_16(v: usize) -> usize {
    (v + 15) & !15
}

fn get_or_compile_shader(
    blob: &[u8],
    entry_name: Option<&str>,
    name_key: &str,
    hash: u128,
    norm_block: [u32; 3],
    force_device_shared: bool,
    use_nax_mma: bool,
) -> Result<Arc<CompiledCubin>, String> {
    let key = CacheKey {
        hash,
        entry: name_key.to_string(),
        block: norm_block,
        force_device_shared,
        use_nax_mma,
    };
    if let Some(s) = runtime().lock().unwrap().pso_cache.get(&key).cloned() {
        return Ok(s);
    }
    let (compiled, _) =
        translate_blob_with_opts(blob, entry_name, norm_block, force_device_shared, use_nax_mma)?;
    if compiled.uses_device_shared {
        log::info!(
            target: "d3d",
            "cubin: {} (sm_{}, {}x{}x{}) spills .shared (static={}B, dyn_off={}B, nax={}, mma_tg={}B) to per-dispatch device scratch (>32 KiB SRAM)",
            compiled.entry_name,
            compiled.arch,
            norm_block[0],
            norm_block[1],
            norm_block[2],
            compiled.shared_bytes,
            compiled.dyn_shared_offset,
            compiled.uses_nax_mma,
            compiled.mma_tg_bytes,
        );
    } else {
        log::debug!(
            target: "d3d",
            "cubin: translated {} (sm_{}, block={}x{}x{}, params={}B, smem={}B, dyn_off={}B, lmem={}B, nax={}, mma_tg={}B)",
            compiled.entry_name,
            compiled.arch,
            norm_block[0],
            norm_block[1],
            norm_block[2],
            compiled.param_bytes,
            compiled.shared_bytes,
            compiled.dyn_shared_offset,
            compiled.local_bytes,
            compiled.uses_nax_mma,
            compiled.mma_tg_bytes,
        );
    }
    let mut rt = runtime().lock().unwrap();
    Ok(rt.pso_cache.entry(key).or_insert_with(|| compiled.clone()).clone())
}

/// Create (or fetch from cache) a cubin compute shader and return its handle.
pub fn create_shader(
    blob: &[u8],
    block: [u32; 3],
    entry_name: Option<&str>,
    dyn_shared_bytes: u32,
) -> Result<CubinHandle, String> {
    let max_tg = super::device()
        .map(|d| d.dev.maxThreadgroupMemoryLength())
        .unwrap_or(ptx::MAX_THREADGROUP_BYTES);
    if (dyn_shared_bytes as usize) > ptx::MAX_SPILLED_SMEM_PER_TG {
        return Err(format!(
            "cubin: dynamic shared memory {dyn_shared_bytes} B exceeds {} B per-threadgroup limit",
            ptx::MAX_SPILLED_SMEM_PER_TG
        ));
    }
    let norm_block = [block[0].max(1), block[1].max(1), block[2].max(1)];
    let name_key = entry_name.unwrap_or("").to_string();
    let hash = fatbin::fnv1a_128(blob, &format!("{TRANSLATOR_VERSION}:{name_key}"));
    let initial_spill = (dyn_shared_bytes as usize) > max_tg;
    let want_nax = nax_mma_enabled();
    let mut shader = get_or_compile_shader(
        blob,
        entry_name,
        &name_key,
        hash,
        norm_block,
        initial_spill,
        want_nax,
    )?;
    let base_smem = if shader.uses_threadgroup_param || shader.dyn_shared_offset > 0 {
        shader.dyn_shared_offset
    } else {
        align_up_16(shader.shared_bytes)
    };
    let total_smem = base_smem
        .checked_add(dyn_shared_bytes as usize)
        .map(align_up_16)
        .ok_or("cubin: threadgroup memory size overflow")?;
    if total_smem > ptx::MAX_SPILLED_SMEM_PER_TG {
        return Err(format!(
            "cubin: total shared memory {total_smem} B (static {base_smem} B + dynamic {dyn_shared_bytes} B) exceeds {} B per-threadgroup limit",
            ptx::MAX_SPILLED_SMEM_PER_TG
        ));
    }
    if !shader.uses_device_shared && total_smem > max_tg {
        shader = get_or_compile_shader(
            blob,
            entry_name,
            &name_key,
            hash,
            norm_block,
            true,
            want_nax,
        )?;
    } else if !shader.uses_device_shared
        && shader.uses_nax_mma
        && total_smem.saturating_add(shader.mma_tg_bytes) > max_tg
    {
        // Dynamic shared memory fits in on-chip SRAM without the NAX staging tile;
        // prefer keeping `.shared` in SRAM via `simdgroup_half8x8` over spilling it.
        shader = get_or_compile_shader(
            blob,
            entry_name,
            &name_key,
            hash,
            norm_block,
            false,
            false,
        )?;
    }
    let mut rt = runtime().lock().unwrap();
    let h = rt.next_handle;
    rt.next_handle = rt.next_handle.wrapping_add(1).max(1);
    rt.handles.insert(h, (shader, dyn_shared_bytes));
    Ok(h)
}

/// Look up a compiled shader by handle.
pub fn get_shader(handle: CubinHandle) -> Option<Arc<CompiledCubin>> {
    runtime().lock().unwrap().handles.get(&handle).map(|(s, _)| s.clone())
}

/// Look up a compiled shader and its creation-time dynamic shared memory size.
pub(crate) fn get_shader_with_dyn(handle: CubinHandle) -> Option<(Arc<CompiledCubin>, u32)> {
    runtime().lock().unwrap().handles.get(&handle).map(|(s, d)| (s.clone(), *d))
}

/// Release a previously created cubin shader handle (keeps compiled PSO cached).
pub fn destroy_shader(handle: CubinHandle) -> bool {
    runtime().lock().unwrap().handles.remove(&handle).is_some()
}

/// Register a `(texture MTLResourceID, sampler MTLResourceID)` pair and return
/// its 32-bit CUDA texture-object handle (1-based; 0 = invalid).
pub fn register_texture_id(tex_id: u64, smp_id: u64) -> Result<u32, String> {
    obj_table()?.lock().unwrap().insert_tex(tex_id, smp_id)
}

/// Register a UAV `MTLResourceID` and return its 32-bit CUDA surface-object handle.
pub fn register_surface_id(rw_id: u64) -> Result<u32, String> {
    register_surface_id_with_format(rw_id, 0)
}

/// Like [`register_surface_id`], recording the UAV's `DXGI_FORMAT` so raw
/// `sust.b.2d.b32` byte-addressed stores unpack packed 32-bit formats accurately.
pub fn register_surface_id_with_format(rw_id: u64, dxgi_fmt: u32) -> Result<u32, String> {
    obj_table()?.lock().unwrap().insert_surf(rw_id, dxgi_fmt)
}

/// Register a CUDA texture object from D3D12 CPU descriptor handles
/// (24-byte `DescriptorTableEntry` layout: SRV `texture_view_id` at `+8`,
/// sampler `gpu_va` (`MTLResourceID`) at `+0`).
///
/// # Safety
/// `srv_cpu` and (if non-zero) `smp_cpu` must point to live 24-byte descriptor
/// heap entries written by `resource_heap` / `sampler_heap`.
pub unsafe fn register_texture_from_cpu_handles(
    srv_cpu: usize,
    smp_cpu: usize,
) -> Result<u32, String> {
    if srv_cpu == 0 {
        return Ok(0);
    }
    let srv_bytes = std::ptr::read_unaligned(srv_cpu as *const [u8; 24]);
    let tex_id = u64::from_le_bytes(srv_bytes[8..16].try_into().unwrap());
    let smp_id = if smp_cpu != 0 {
        let smp_bytes = std::ptr::read_unaligned(smp_cpu as *const [u8; 24]);
        u64::from_le_bytes(smp_bytes[0..8].try_into().unwrap())
    } else {
        0
    };
    register_texture_id(tex_id, smp_id)
}

/// Register a CUDA surface object from a D3D12 UAV CPU descriptor handle.
///
/// # Safety
/// `uav_cpu` (if non-zero) must point to a live 24-byte descriptor heap entry.
pub unsafe fn register_surface_from_cpu_handle(uav_cpu: usize) -> Result<u32, String> {
    register_surface_from_cpu_handle_with_format(uav_cpu, 0)
}

/// Like [`register_surface_from_cpu_handle`], also recording the UAV's `DXGI_FORMAT`.
///
/// # Safety
/// Same requirements as [`register_surface_from_cpu_handle`].
pub unsafe fn register_surface_from_cpu_handle_with_format(
    uav_cpu: usize,
    dxgi_fmt: u32,
) -> Result<u32, String> {
    if uav_cpu == 0 {
        return Ok(0);
    }
    let uav_bytes = std::ptr::read_unaligned(uav_cpu as *const [u8; 24]);
    let rw_id = u64::from_le_bytes(uav_bytes[8..16].try_into().unwrap());
    register_surface_id_with_format(rw_id, dxgi_fmt)
}

/// Read the raw sampler `MTLResourceID` from a D3D12 sampler CPU descriptor handle.
///
/// # Safety
/// `smp_cpu` (if non-zero) must point to a live 24-byte sampler descriptor entry.
pub unsafe fn read_sampler_id_from_cpu_handle(smp_cpu: usize) -> u64 {
    if smp_cpu == 0 {
        return 0;
    }
    let smp_bytes = std::ptr::read_unaligned(smp_cpu as *const [u8; 24]);
    u64::from_le_bytes(smp_bytes[0..8].try_into().unwrap())
}

/// Read the raw texture `MTLResourceID` from a D3D12 SRV/UAV CPU descriptor handle.
///
/// # Safety
/// `desc_cpu` (if non-zero) must point to a live 24-byte resource descriptor entry.
pub unsafe fn read_texture_id_from_cpu_handle(desc_cpu: usize) -> u64 {
    if desc_cpu == 0 {
        return 0;
    }
    let bytes = std::ptr::read_unaligned(desc_cpu as *const [u8; 24]);
    u64::from_le_bytes(bytes[8..16].try_into().unwrap())
}

/// Allocate a 4-buffer Metal 4 argument table (`[params, obj_table, smem_info, smem_pool]`).
pub(crate) fn new_cubin_table(label: &str) -> Result<Retained<MtlArgumentTable>, String> {
    let d = super::device().ok_or("cubin: no Metal device")?;
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(4);
    desc.setMaxTextureBindCount(0);
    desc.setInitializeBindings(true);
    desc.setLabel(Some(&NSString::from_str(label)));
    d.dev
        .newArgumentTableWithDescriptor_error(&desc)
        .map_err(|e| format!("cubin: newArgumentTable: {e}"))
}

/// Encode a single cubin shader dispatch onto an active `MTL4ComputeCommandEncoder`.
pub(crate) fn encode_launch(
    enc: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
    table: &MtlArgumentTable,
    ring: &Mutex<UploadRing>,
    scratch: &Mutex<UploadRing>,
    shader: &CompiledCubin,
    dyn_shared_bytes: u32,
    grid: [u32; 3],
    params: &[u8],
) -> Result<(), String> {
    if grid[0] == 0 || grid[1] == 0 || grid[2] == 0 {
        return Ok(());
    }
    let obj_va = obj_table()?.lock().unwrap().gpu_va;
    let base_smem = if shader.uses_threadgroup_param || shader.dyn_shared_offset > 0 {
        shader.dyn_shared_offset
    } else {
        align_up_16(shader.shared_bytes)
    };
    let tg_stride = align_up_16(base_smem + dyn_shared_bytes as usize).max(16);
    let pad_len = params.len().max(shader.param_bytes).max(16);
    let (params_addr, smem_info_addr) = {
        let mut r = ring.lock().unwrap();
        let pa = if params.len() >= pad_len {
            r.upload(params, PARAM_ALIGN)?
        } else {
            let mut padded = vec![0u8; pad_len];
            padded[..params.len()].copy_from_slice(params);
            r.upload(&padded, PARAM_ALIGN)?
        };
        let ia = if shader.uses_smem_info {
            let mut info = [0u8; 16];
            info[0..4].copy_from_slice(&dyn_shared_bytes.to_le_bytes());
            info[4..8].copy_from_slice(&(tg_stride as u32).to_le_bytes());
            info[8..16].copy_from_slice(&shader.ro_globals_va.to_le_bytes());
            Some(r.upload(&info, 16)?)
        } else {
            None
        };
        (pa, ia)
    };
    // Lock `scratch` only after `ring` is released (they may alias on fallback).
    let smem_pool_addr = if shader.uses_device_shared {
        let num_tgs = (grid[0] as usize)
            .checked_mul(grid[1] as usize)
            .and_then(|v| v.checked_mul(grid[2] as usize))
            .ok_or("cubin: threadgroup count overflow for spilled shared memory")?;
        let pool_bytes = num_tgs
            .checked_mul(tg_stride)
            .ok_or("cubin: spilled shared memory pool size overflow")?;
        if pool_bytes > MAX_SPILLED_SMEM_POOL_BYTES {
            return Err(format!(
                "cubin: spilled shared memory pool {pool_bytes} B ({num_tgs} threadgroups x {tg_stride} B) exceeds {} B limit",
                MAX_SPILLED_SMEM_POOL_BYTES
            ));
        }
        let (va, _) = scratch.lock().unwrap().alloc(pool_bytes, 16)?;
        Some(va)
    } else {
        None
    };
    unsafe {
        table.setAddress_atIndex(params_addr, 0);
        table.setAddress_atIndex(obj_va, 1);
        if let Some(ia) = smem_info_addr {
            table.setAddress_atIndex(ia, 2);
        }
        if let Some(pa) = smem_pool_addr {
            table.setAddress_atIndex(pa, 3);
        }
    }
    if shader.uses_threadgroup_param {
        unsafe {
            enc.setThreadgroupMemoryLength_atIndex(tg_stride, 0);
        }
    }
    let pso = shader.pipeline()?;
    enc.setArgumentTable(Some(table));
    enc.setComputePipelineState(pso);
    enc.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize {
            width: grid[0] as usize,
            height: grid[1] as usize,
            depth: grid[2] as usize,
        },
        MTLSize {
            width: shader.block[0] as usize,
            height: shader.block[1] as usize,
            depth: shader.block[2] as usize,
        },
    );
    LAUNCH_COUNT.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// Options controlling [`audit_dll_with_options`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CubinAuditOptions {
    /// Compile each translated MSL kernel into a Metal library and compute PSO.
    pub compile: bool,
    /// Override NAX `matmul2d` emission (`None` uses [`nax_mma_enabled`]).
    pub nax: Option<bool>,
    /// Override FP8 NAX emission (`None` uses host neural-accelerator capability when `nax` is active).
    pub fp8_nax: Option<bool>,
}

/// Summary of scanning and optionally compiling every fatbin inside a PE image.
#[derive(Debug, Clone, Default)]
pub struct DllAuditReport {
    pub fatbins: usize,
    pub entries_total: usize,
    pub translated_ok: usize,
    pub compiled_ok: usize,
    pub nax_mma_entries: usize,
    pub use_nax_mma: bool,
    pub archs: std::collections::BTreeMap<u32, usize>,
    pub compressions: std::collections::BTreeMap<String, usize>,
    pub ptx_versions: std::collections::BTreeMap<String, usize>,
    pub failures: Vec<String>,
}

fn parse_ptx_version(ptx: &str) -> Option<String> {
    for line in ptx.lines().take(64) {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix(".version") {
            let ver = rest.split_whitespace().next()?;
            if !ver.is_empty() {
                return Some(ver.trim_end_matches(';').to_string());
            }
        }
    }
    None
}

/// Inspect (and optionally compile with Metal) every fatbin PTX entry in `dll_path`.
pub fn audit_dll(dll_path: &Path, compile: bool) -> Result<DllAuditReport, String> {
    audit_dll_with_options(
        dll_path,
        &CubinAuditOptions {
            compile,
            nax: None,
            fp8_nax: None,
        },
    )
}

/// Inspect (and optionally compile with Metal) every fatbin PTX entry in `dll_path`
/// with explicit NAX/compile options.
pub fn audit_dll_with_options(
    dll_path: &Path,
    opts: &CubinAuditOptions,
) -> Result<DllAuditReport, String> {
    let bytes = std::fs::read(dll_path)
        .map_err(|e| format!("read {}: {e}", dll_path.display()))?;
    let fbs = fatbin::scan_all_fatbins(&bytes);
    let use_nax_mma = opts.nax.unwrap_or_else(nax_mma_enabled);
    let use_fp8_nax = opts.fp8_nax.unwrap_or_else(|| {
        use_nax_mma && super::device().is_some_and(|d| d.has_neural_accelerators())
    });
    let mut rep = DllAuditReport {
        fatbins: fbs.len(),
        use_nax_mma,
        ..Default::default()
    };
    let mut to_compile: Vec<(String, String, String, [u32; 3])> = Vec::new();
    for (idx, (off, slice)) in fbs.iter().enumerate() {
        let cc = fatbin::count_ptx_compressions(slice);
        if cc.uncompressed > 0 {
            *rep.compressions.entry("uncompressed".into()).or_insert(0) += cc.uncompressed;
        }
        if cc.lz4 > 0 {
            *rep.compressions.entry("lz4".into()).or_insert(0) += cc.lz4;
        }
        if cc.zstd > 0 {
            *rep.compressions.entry("zstd".into()).or_insert(0) += cc.zstd;
        }
        let ptx_entries = match fatbin::extract_ptx_entries(slice) {
            Ok(v) => v,
            Err(e) => {
                rep.failures.push(format!("fb[{idx}]@{off:#x}: {e}"));
                continue;
            }
        };
        for pe in &ptx_entries {
            *rep.archs.entry(pe.arch).or_insert(0) += 1;
            if let Some(ver) = parse_ptx_version(&pe.ptx) {
                *rep.ptx_versions.entry(ver).or_insert(0) += 1;
            }
            let siblings: Vec<&str> = if ptx_entries.len() > 1 {
                ptx_entries
                    .iter()
                    .filter(|o| o.arch == pe.arch && !std::ptr::eq(*o, pe))
                    .map(|o| o.ptx.as_str())
                    .collect()
            } else {
                Vec::new()
            };
            let names = ptx::list_entries(&pe.ptx);
            for nm in names {
                rep.entries_total += 1;
                let mut topts = ptx::TranslateOpts {
                    force_device_shared: false,
                    extra_func_ptx: &siblings,
                    use_nax_mma,
                    use_fp8_nax: use_nax_mma && use_fp8_nax,
                    block_warps: 1,
                };
                match ptx::translate_entry_with_opts(&pe.ptx, Some(&nm), &topts).and_then(|tk| {
                    let block = tk.max_threads.unwrap_or([32, 1, 1]);
                    let block = [block[0].min(1024), block[1].min(1024), block[2].min(64)];
                    let warps = (block[0].saturating_mul(block[1]).saturating_mul(block[2]))
                        .div_ceil(32)
                        .max(1) as usize;
                    let tk = if warps > 1 && tk.uses_nax_mma {
                        topts.block_warps = warps;
                        ptx::translate_entry_with_opts(&pe.ptx, Some(&nm), &topts)?
                    } else {
                        tk
                    };
                    Ok((tk, block))
                }) {
                    Ok((tk, block)) => {
                        rep.translated_ok += 1;
                        if tk.uses_nax_mma {
                            rep.nax_mma_entries += 1;
                        }
                        if let Some(dir) = dump_dir() {
                            let _ = std::fs::create_dir_all(&dir);
                            let s_dev = if tk.uses_device_shared { "_devsmem" } else { "" };
                            let s_nax = if tk.uses_nax_mma { "_nax" } else { "" };
                            let fname = format!("fb{idx}_sm{}_{}{s_dev}{s_nax}.metal", pe.arch, tk.entry_name);
                            let _ = std::fs::write(dir.join(fname), &tk.msl);
                        }
                        if opts.compile {
                            let label = format!("fb[{idx}]@{off:#x}:sm_{}:{nm}", pe.arch);
                            to_compile.push((label, tk.msl, tk.msl_name, block));
                        }
                    }
                    Err(e) => {
                        rep.failures
                            .push(format!("fb[{idx}]@{off:#x}:sm_{}:{nm}: {e}", pe.arch));
                    }
                }
            }
        }
    }
    if opts.compile && !to_compile.is_empty() {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8))
            .unwrap_or(1)
            .min(to_compile.len());
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<(usize, Option<String>)>> =
            Mutex::new(Vec::with_capacity(to_compile.len()));
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= to_compile.len() {
                        break;
                    }
                    let (label, msl, msl_name, block) = &to_compile[i];
                    let err = compile_msl(msl, label)
                        .and_then(|lib| {
                            compute_pipeline_from_function_tg(&lib, msl_name, Some(*block))
                                .map_err(|e| format!("{label}: PSO: {e}"))
                        })
                        .err();
                    results.lock().unwrap().push((i, err));
                });
            }
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by_key(|(i, _)| *i);
        for (_, err) in results {
            match err {
                None => rep.compiled_ok += 1,
                Some(e) => rep.failures.push(e),
            }
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::cmdlist::{CommandAllocator, CommandList};
    use crate::metal::nr::numeric::{f16_bits, f16_to_f32};
    use crate::metal::queue::{ListType, Queue};

    fn run_ptx_buf(ptx: &str, entry: &str, grid: [u32; 3], block: [u32; 3], out_bytes: usize, extra_params: &[u8]) -> Vec<u8> {
        run_ptx_buf_smem(ptx, entry, grid, block, 0, out_bytes, extra_params)
    }

    fn run_ptx_buf_smem(
        ptx: &str,
        entry: &str,
        grid: [u32; 3],
        block: [u32; 3],
        dyn_shared_bytes: u32,
        out_bytes: usize,
        extra_params: &[u8],
    ) -> Vec<u8> {
        let h = create_shader(ptx.as_bytes(), block, Some(entry), dyn_shared_bytes).expect("create_shader");
        let d = crate::metal::device().expect("device");
        let buf = d
            .dev
            .newBufferWithLength_options(out_bytes.max(16), MTLResourceOptions::StorageModeShared)
            .expect("buf");
        unsafe { std::ptr::write_bytes(buf.contents().as_ptr() as *mut u8, 0, out_bytes.max(16)); }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let mut params = buf.gpuAddress().to_le_bytes().to_vec();
        params.extend_from_slice(extra_params);

        let q = Queue::new(ListType::Direct, "cubin test q").expect("q");
        let alloc = CommandAllocator::new(ListType::Direct).expect("alloc");
        let mut cl = CommandList::new(ListType::Direct).expect("cl");
        cl.begin(&alloc).expect("begin");
        cl.launch_cubin(h, grid, &params).expect("launch_cubin");
        cl.close().expect("close");
        q.execute_command_lists(&mut [&mut cl]);
        q.wait_idle();
        let mut out = vec![0u8; out_bytes];
        unsafe {
            std::ptr::copy_nonoverlapping(buf.contents().as_ptr() as *const u8, out.as_mut_ptr(), out_bytes);
        }
        destroy_shader(h);
        out
    }

    #[test]
    fn gpu_ptx_arith_loop_shfl_and_f16x2() {
        if crate::metal::device().is_none() {
            return;
        }
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_core(
    .param .u64 out_ptr,
    .param .u32 n_iters
) {
    .reg .pred %p<4>;
    .reg .b16 %rs<4>;
    .reg .b32 %r<16>;
    .reg .f32 %f<4>;
    .reg .b64 %rd<4>;
    .shared .align 4 .b32 sm[32];

    ld.param.u64 %rd0, [out_ptr];
    ld.param.u32 %r0, [n_iters];
    mov.u32 %r1, %tid.x;

    // Loop sum 1..=n_iters
    mov.u32 %r2, 0;
    mov.u32 %r3, 1;
LOOP:
    setp.gt.u32 %p0, %r3, %r0;
    @%p0 bra DONE_LOOP;
    add.s32 %r2, %r2, %r3;
    add.s32 %r3, %r3, 1;
    bra LOOP;
DONE_LOOP:
    // Shared memory write/read reverse lane
    mov.u32 %r4, sm;
    shl.b32 %r5, %r1, 2;
    add.s32 %r6, %r4, %r5;
    st.shared.u32 [%r6], %r1;
    bar.sync 0;
    sub.s32 %r7, 31, %r1;
    shl.b32 %r7, %r7, 2;
    add.s32 %r7, %r4, %r7;
    ld.shared.u32 %r8, [%r7];

    // shfl.sync.down within 32-lane warp by 1
    shfl.sync.down.b32 %r9|%p1, %r1, 1, 31, -1;
    selp.u32 %r10, %r9, 999, %p1;

    // bfi + cvt.rn.f16x2.f32 (d.lo = 2.0h, d.hi = 3.0h) + set.gt.f16x2
    mov.f32 %f0, 0f40400000; // 3.0
    mov.f32 %f1, 0f40000000; // 2.0
    { cvt.rn.f16x2.f32 %r11, %f0, %f1; }
    { mov.f32 %f2, 0f40200000; cvt.rn.f16x2.f32 %r12, %f2, %f2; set.gt.f16x2.f16x2 %r13, %r11, %r12; }

    // Write 4 u32s per lane
    shl.b32 %r14, %r1, 4;
    cvt.u64.u32 %rd1, %r14;
    add.s64 %rd2, %rd0, %rd1;
    st.global.u32 [%rd2], %r2;
    st.global.u32 [%rd2+4], %r8;
    st.global.u32 [%rd2+8], %r10;
    st.global.u32 [%rd2+12], %r13;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_core", [1, 1, 1], [32, 1, 1], 32 * 16, &10u32.to_le_bytes());
        let u32s: Vec<u32> = out.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        for lane in 0..32u32 {
            let base = (lane * 4) as usize;
            assert_eq!(u32s[base], 55, "lane {lane} loop sum");
            assert_eq!(u32s[base + 1], 31 - lane, "lane {lane} smem reverse");
            assert_eq!(u32s[base + 2], if lane < 31 { lane + 1 } else { 999 }, "lane {lane} shfl.down|p");
            // (2.0 > 2.5) = 0.0h, (3.0 > 2.5) = 1.0h -> lo=0.0h, hi=1.0h
            let lo = f16_to_f32((u32s[base + 3] & 0xffff) as u16);
            let hi = f16_to_f32((u32s[base + 3] >> 16) as u16);
            assert_eq!((lo, hi), (0.0, 1.0), "lane {lane} cvt.f16x2 + set.gt.f16x2");
        }
    }

    #[test]
    fn gpu_ptx_ldmatrix_and_mma_m16n8k16() {
        if crate::metal::device().is_none() {
            return;
        }
        let d = crate::metal::device().unwrap();
        // A[16, 16] row-major, B[16, 8] col-major (i.e. B_col[n, k] = B[k, n]).
        let mut a = vec![0u16; 16 * 16];
        let mut b = vec![0u16; 8 * 16];
        for r in 0..16 {
            for k in 0..16 {
                a[r * 16 + k] = f16_bits(((r as f32) * 0.25 - (k as f32) * 0.125) as f32);
            }
        }
        for n in 0..8 {
            for k in 0..16 {
                b[n * 16 + k] = f16_bits(((n as f32) * 0.5 + (k as f32) * 0.0625) as f32);
            }
        }
        let mk_buf = |data: &[u16]| {
            let len = data.len() * 2;
            let buf = d.dev.newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared).unwrap();
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, buf.contents().as_ptr() as *mut u8, len); }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            buf
        };
        let a_buf = mk_buf(&a);
        let b_buf = mk_buf(&b);
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_mma(
    .param .u64 out_ptr,
    .param .u64 a_ptr,
    .param .u64 b_ptr
) {
    .reg .b32 %r<24>;
    .reg .b64 %rd<10>;
    .shared .align 16 .b8 sm_a[512];
    .shared .align 16 .b8 sm_b[256];

    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;

    // Copy A (512B = 32 * 16B) and B (256B = 32 * 8B) to shared
    shl.b32 %r1, %r0, 4;
    cvt.u64.u32 %rd3, %r1;
    add.s64 %rd4, %rd1, %rd3;
    ld.global.v4.u32 {%r2, %r3, %r4, %r5}, [%rd4];
    mov.u32 %r6, sm_a;
    add.s32 %r6, %r6, %r1;
    st.shared.u32 [%r6], %r2;
    st.shared.u32 [%r6+4], %r3;
    st.shared.u32 [%r6+8], %r4;
    st.shared.u32 [%r6+12], %r5;

    shl.b32 %r7, %r0, 3;
    cvt.u64.u32 %rd5, %r7;
    add.s64 %rd6, %rd2, %rd5;
    ld.global.v2.u32 {%r8, %r9}, [%rd6];
    mov.u32 %r10, sm_b;
    add.s32 %r10, %r10, %r7;
    st.shared.u32 [%r10], %r8;
    st.shared.u32 [%r10+4], %r9;
    bar.sync 0;

    // ldmatrix.x4 for A (16x16 row-major, stride 32 bytes)
    // m=0: row 0..7, col 0..7 (lane 0..7)
    // m=1: row 8..15, col 0..7 (lane 8..15)
    // m=2: row 0..7, col 8..15 (lane 16..23)
    // m=3: row 8..15, col 8..15 (lane 24..31)
    and.b32 %r11, %r0, 15;
    shl.b32 %r11, %r11, 5; // row * 32
    and.b32 %r12, %r0, 16; // 0 or 16 bytes
    add.s32 %r11, %r11, %r12;
    mov.u32 %r13, sm_a;
    add.s32 %r11, %r11, %r13;
    ldmatrix.sync.aligned.x4.m8n8.shared::cta.b16 {%r14, %r15, %r16, %r17}, [%r11];

    // B: lane (g, t) gets b0 = B_col[g, 2t..2t+1], b1 = B_col[g, 2t+8..2t+9]
    shr.u32 %r18, %r0, 2;
    and.b32 %r19, %r0, 3;
    shl.b32 %r18, %r18, 5; // g * 32
    shl.b32 %r19, %r19, 2; // t * 4
    add.s32 %r18, %r18, %r19;
    mov.u32 %r20, sm_b;
    add.s32 %r18, %r18, %r20;
    ld.shared.u32 %r21, [%r18];
    ld.shared.u32 %r22, [%r18+16];

    mov.u32 %r23, 0;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r2, %r3}, {%r14, %r15, %r16, %r17}, {%r21, %r22}, {%r23, %r23};

    // Store D[g, 2t..2t+1] and D[g+8, 2t..2t+1] into out (16x8 row-major, stride 16B)
    shr.u32 %r18, %r0, 2;
    shl.b32 %r18, %r18, 4; // g * 16
    add.s32 %r18, %r18, %r19;
    cvt.u64.u32 %rd7, %r18;
    add.s64 %rd8, %rd0, %rd7;
    st.global.u32 [%rd8], %r2;
    st.global.u32 [%rd8+128], %r3;
    ret;
}
"#;
        let mut extra = Vec::new();
        extra.extend_from_slice(&a_buf.gpuAddress().to_le_bytes());
        extra.extend_from_slice(&b_buf.gpuAddress().to_le_bytes());
        let out = run_ptx_buf(ptx, "test_mma", [1, 1, 1], [32, 1, 1], 16 * 8 * 2, &extra);
        let got: Vec<u16> = out.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        for r in 0..16 {
            for n in 0..8 {
                let mut acc = 0.0f32;
                for k in 0..16 {
                    acc += f16_to_f32(a[r * 16 + k]) * f16_to_f32(b[n * 16 + k]);
                }
                let gv = f16_to_f32(got[r * 8 + n]);
                // At |acc| ~ 140, 1 FP16 ULP is 0.125; 16 sequential FP16 FMAs allow <= 0.25 drift vs FP32.
                let tol = (acc.abs() * 0.004).max(0.05);
                assert!(
                    (gv - acc).abs() <= tol,
                    "mma[{r},{n}]: got {gv}, expected {acc} (tol {tol})"
                );
            }
        }
    }

    #[test]
    fn gpu_ptx_atom_min_s64() {
        if crate::metal::device().is_none() {
            return;
        }
        let d = crate::metal::device().unwrap();
        let buf = d.dev.newBufferWithLength_options(16, MTLResourceOptions::StorageModeShared).unwrap();
        unsafe { std::ptr::write_unaligned(buf.contents().as_ptr() as *mut u64, 0x7fff_ffff_ffff_ffffu64); }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_atom(.param .u64 p) {
    .reg .b32 %r<4>;
    .reg .b64 %rd<4>;
    ld.param.u64 %rd0, [p];
    mov.u32 %r0, %tid.x;
    sub.s32 %r1, 100, %r0;
    cvt.u64.u32 %rd1, %r1;
    shl.b64 %rd1, %rd1, 32;
    cvt.u64.u32 %rd2, %r0;
    or.b64 %rd1, %rd1, %rd2;
    atom.global.min.s64 %rd3, [%rd0], %rd1;
    ret;
}
"#;
        let h = create_shader(ptx.as_bytes(), [32, 1, 1], Some("test_atom"), 0).unwrap();
        let q = Queue::new(ListType::Direct, "atom q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        cl.begin(&alloc).unwrap();
        cl.launch_cubin(h, [1, 1, 1], &buf.gpuAddress().to_le_bytes()).unwrap();
        cl.close().unwrap();
        q.execute_command_lists(&mut [&mut cl]);
        q.wait_idle();
        let got = unsafe { std::ptr::read_unaligned(buf.contents().as_ptr() as *const u64) };
        assert_eq!(got, ((100u64 - 31) << 32) | 31);
        destroy_shader(h);
    }

    #[test]
    fn gpu_ptx_tex_and_surf_roundtrip() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let td = MTLTextureDescriptor::new();
        td.setTextureType(MTLTextureType::Type2D);
        td.setPixelFormat(MTLPixelFormat::RGBA32Float);
        unsafe {
            td.setWidth(4);
            td.setHeight(4);
        }
        td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        td.setStorageMode(MTLStorageMode::Shared);
        let src_tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        let dst_tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        let mut init = [[0.0f32; 4]; 16];
        for y in 0..4 {
            for x in 0..4 {
                init[y * 4 + x] = [x as f32 + 0.5, y as f32 + 0.25, 0.75, 1.0];
            }
        }
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: 4, height: 4, depth: 1 },
        };
        unsafe {
            src_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                std::ptr::NonNull::new(init.as_ptr() as *mut std::ffi::c_void).unwrap(),
                4 * 16,
            );
            let dst_init = [[10.0f32, 20.0, 30.0, 40.0]; 16];
            dst_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                std::ptr::NonNull::new(dst_init.as_ptr() as *mut std::ffi::c_void).unwrap(),
                4 * 16,
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*src_tex));
        d.add_resident(ProtocolObject::from_ref(&*dst_tex));
        let sd = MTLSamplerDescriptor::new();
        sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setSupportArgumentBuffers(true);
        let smp = d.dev.newSamplerStateWithDescriptor(&sd).unwrap();
        let tex_id: u64 = unsafe { std::mem::transmute(src_tex.gpuResourceID()) };
        let smp_id: u64 = unsafe { std::mem::transmute(smp.gpuResourceID()) };
        let surf_id: u64 = unsafe { std::mem::transmute(dst_tex.gpuResourceID()) };
        let th = register_texture_id(tex_id, smp_id).unwrap() as u64;
        let sh = register_surface_id(surf_id).unwrap() as u64;

        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_ts(.param .u64 t, .param .u64 s) {
    .reg .b32 %r<8>;
    .reg .f32 %f<16>;
    .reg .b64 %rd<4>;
    ld.param.u64 %rd0, [t];
    ld.param.u64 %rd1, [s];
    mov.u32 %r0, %tid.x;
    mov.u32 %r1, %tid.y;
    tex.base.2d.v4.f32.s32 {%f0, %f1, %f2, %f3}, [%rd0, {%r0, %r1}];
    cvt.rn.f32.u32 %f4, %r0;
    add.ftz.f32 %f4, %f4, 0f3f000000;
    mul.ftz.f32 %f4, %f4, 0f3e800000; // (x+0.5)/4
    cvt.rn.f32.u32 %f5, %r1;
    add.ftz.f32 %f5, %f5, 0f3f000000;
    mul.ftz.f32 %f5, %f5, 0f3e800000;
    tex.level.2d.v4.f32.f32 {%f6, %f7, %f8, %f9}, [%rd0, {%f4, %f5}], 0f00000000;
    shl.b32 %r2, %r0, 4;
    suld.b.2d.v4.b32.zero {%r3, %r4, %r5, %r6}, [%rd1, {%r2, %r1}];
    mov.b32 %f10, %r3;
    mov.b32 %f11, %r4;
    add.ftz.f32 %f12, %f0, %f10;
    add.ftz.f32 %f13, %f7, %f11;
    sust.p.2d.v4.b32.clamp [%rd1, {%r0, %r1}], {%f12, %f13, %f2, %f8};
    ret;
}
"#;
        let h = create_shader(ptx.as_bytes(), [4, 4, 1], Some("test_ts"), 0).unwrap();
        let mut params = Vec::new();
        params.extend_from_slice(&th.to_le_bytes());
        params.extend_from_slice(&sh.to_le_bytes());
        let q = Queue::new(ListType::Direct, "ts q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        cl.begin(&alloc).unwrap();
        cl.launch_cubin(h, [1, 1, 1], &params).unwrap();
        cl.close().unwrap();
        q.execute_command_lists(&mut [&mut cl]);
        q.wait_idle();
        let mut out = [[0.0f32; 4]; 16];
        unsafe {
            dst_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                4 * 16,
                region,
                0,
            );
        }
        assert_eq!(out[2 * 4 + 3], [13.5, 22.25, 0.75, 0.75]);
        destroy_shader(h);

        // Out-of-bounds integer `tex.base.2d.v4.f32.s32` fetches must return zero (not clamp to edge).
        let oob_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_tex_oob(.param .u64 out_ptr, .param .u64 t) {
    .reg .u64 %rd<2>;
    .reg .f32 %f<12>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [t];
    tex.base.2d.v4.f32.s32 {%f0, %f1, %f2, %f3}, [%rd1, {0, 0}];
    tex.base.2d.v4.f32.s32 {%f4, %f5, %f6, %f7}, [%rd1, {-1, 0}];
    tex.base.2d.v4.f32.s32 {%f8, %f9, %f10, %f11}, [%rd1, {4, 0}];
    st.global.f32 [%rd0+0], %f3;
    st.global.f32 [%rd0+4], %f4;
    st.global.f32 [%rd0+8], %f7;
    st.global.f32 [%rd0+12], %f8;
    st.global.f32 [%rd0+16], %f11;
    ret;
}
"#;
        let oob_out = run_ptx_buf(oob_ptx, "test_tex_oob", [1, 1, 1], [1, 1, 1], 20, &th.to_le_bytes());
        let ov: Vec<f32> = oob_out.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_ne!(ov[0], 0.0, "in-bounds texel (0,0) alpha must be nonzero");
        assert_eq!(&ov[1..5], &[0.0, 0.0, 0.0, 0.0], "OOB integer tex fetch must return 0");
    }

    #[test]
    fn compiles_all_fatbin_kernels_in_supplied_dlssg_dll() {
        let Some(path) = std::env::var_os("PORT_DLSSG_DLL").filter(|v| !v.is_empty()) else {
            return;
        };
        let compile = crate::metal::device().is_some();
        let rep = audit_dll(Path::new(&path), compile).expect("audit_dll");
        eprintln!(
            "cubin audit: fatbins={} entries={} translated={}/{} compiled={}/{} failures={}",
            rep.fatbins,
            rep.entries_total,
            rep.translated_ok,
            rep.entries_total,
            rep.compiled_ok,
            rep.entries_total,
            rep.failures.len()
        );
        for f in rep.failures.iter().take(15) {
            eprintln!("  FAIL: {f}");
        }
        assert!(rep.fatbins > 0);
        assert_eq!(rep.failures.len(), 0, "first failure: {:?}", rep.failures.first());
    }

    #[test]
    fn gpu_ptx_dynamic_shared_memory_and_aliasing() {
        if crate::metal::device().is_none() {
            return;
        }
        // Combines static `.shared`, two aliasing `.extern .shared` arrays,
        // `%dynamic_smem_size`, and `%total_smem_size`.
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .shared .align 16 .b8 dyn_a[];
.extern .shared .align 16 .u32 dyn_b[];
.visible .entry test_dyn_smem(.param .u64 out_ptr) {
    .shared .align 4 .u32 stat[4];
    .reg .u32 %r<12>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    shl.b32 %r1, %r0, 2;
    // Write static[tid] = tid + 100
    add.u32 %r2, %r0, 100;
    mov.u32 %r3, stat;
    add.u32 %r3, %r3, %r1;
    st.shared.u32 [%r3], %r2;
    // Write dyn_a[tid] = tid * 7
    mul.lo.u32 %r4, %r0, 7;
    mov.u32 %r5, dyn_a;
    add.u32 %r5, %r5, %r1;
    st.shared.u32 [%r5], %r4;
    bar.sync 0;
    // Read reversed via dyn_b (must alias dyn_a) and add static[tid]
    sub.u32 %r6, 3, %r0;
    shl.b32 %r6, %r6, 2;
    mov.u32 %r7, dyn_b;
    add.u32 %r7, %r7, %r6;
    ld.shared.u32 %r8, [%r7];
    ld.shared.u32 %r9, [%r3];
    add.u32 %r8, %r8, %r9;
    cvt.u64.u32 %rd1, %r1;
    add.u64 %rd2, %rd0, %rd1;
    st.global.u32 [%rd2], %r8;
    // Lane 0 records (%dynamic_smem_size, %total_smem_size) at out[4..6]
    .reg .pred %p0;
    setp.eq.u32 %p0, %r0, 0;
    @!%p0 bra DONE;
    mov.u32 %r10, %dynamic_smem_size;
    mov.u32 %r11, %total_smem_size;
    st.global.u32 [%rd0+16], %r10;
    st.global.u32 [%rd0+20], %r11;
DONE:
    ret;
}
"#;
        for dyn_sz in [64u32, 256u32] {
            let bytes = run_ptx_buf_smem(ptx, "test_dyn_smem", [1, 1, 1], [4, 1, 1], dyn_sz, 24, &[]);
            let got: Vec<u32> = bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                .collect();
            assert_eq!(&got[..4], &[100 + 21, 101 + 14, 102 + 7, 103]);
            assert_eq!(got[4], dyn_sz);
            assert_eq!(got[5], 16 + dyn_sz);
        }
        // Dynamic shared memory exceeding 32 KiB spills cleanly to device scratch,
        // while absurd per-threadgroup sizes (> MAX_SPILLED_SMEM_PER_TG) fail honestly.
        let bytes_64k = run_ptx_buf_smem(ptx, "test_dyn_smem", [1, 1, 1], [4, 1, 1], 65536, 24, &[]);
        let got_64k: Vec<u32> = bytes_64k
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(&got_64k[..4], &[100 + 21, 101 + 14, 102 + 7, 103]);
        assert_eq!(got_64k[4], 65536);
        assert_eq!(got_64k[5], 16 + 65536);

        let err = create_shader(
            ptx.as_bytes(),
            [4, 1, 1],
            Some("test_dyn_smem"),
            (ptx::MAX_SPILLED_SMEM_PER_TG as u32) + 16,
        )
        .unwrap_err();
        assert!(err.contains("per-threadgroup limit"), "unexpected err: {err}");
    }

    #[test]
    fn gpu_ptx_func_calls_and_errors() {
        if crate::metal::device().is_none() {
            return;
        }
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .shared .align 16 .u32 dyn[];
.visible .func (.param .u32 _) fwd_decl(.param .u32 _);

.func (.reg .u32 %ro) double_reg(.reg .u32 %ri) {
    shl.b32 %ro, %ri, 1;
    ret;
}

.func (.param .u32 out_sum, .param .u32 out_diff) pair_op(.param .align 8 .b8 pair[8]) {
    .reg .u32 %a, %b, %s, %d;
    ld.param.u32 %a, [pair+0];
    ld.param.u32 %b, [pair+4];
    add.u32 %s, %a, %b;
    sub.u32 %d, %a, %b;
    st.param.u32 [out_sum+0], %s;
    st.param.u32 [out_diff+0], %d;
    ret;
}

.func (.param .u32 r) nested_and_shared(.param .u32 x) {
    .reg .u32 %v, %t, %off, %nbr, %d;
    ld.param.u32 %v, [x];
    mov.u32 %t, %tid.x;
    shl.b32 %off, %t, 2;
    add.u32 %off, %off, dyn;
    st.shared.u32 [%off], %v;
    bar.sync 0;
    xor.b32 %nbr, %t, 1;
    shl.b32 %nbr, %nbr, 2;
    add.u32 %nbr, %nbr, dyn;
    ld.shared.u32 %d, [%nbr];
    {
        .param .u32 p0;
        .param .u32 rv;
        st.param.u32 [p0], %d;
        call.uni (rv), double_reg, (p0);
        ld.param.u32 %d, [rv];
    }
    add.u32 %v, %v, %d;
    st.param.u32 [r], %v;
    ret;
}

.visible .entry test_funcs(.param .u64 out_ptr) {
    .reg .u32 %t, %x, %s, %d;
    .reg .pred %p;
    .reg .u64 %rd0, %rd1;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    add.u32 %x, %t, 10;
    {
        .param .u32 px;
        .param .u32 pr;
        st.param.u32 [px], %x;
        call.uni (pr), nested_and_shared, (px);
        ld.param.u32 %x, [pr];
    }
    // Aliased in/out param + discarded second return via `_`
    {
        .param .align 8 .b8 pp[8];
        .param .u32 rs;
        st.param.u32 [pp+0], %x;
        st.param.u32 [pp+4], 3;
        call.uni (rs, _), pair_op, (pp);
        ld.param.u32 %s, [rs];
    }
    // Predicated call only on odd lanes
    and.b32 %d, %t, 1;
    setp.ne.u32 %p, %d, 0;
    @%p call (%s), double_reg, (%s);
    shl.b32 %d, %t, 2;
    cvt.u64.u32 %rd1, %d;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], %s;
    ret;
}
"#;
        let bytes = run_ptx_buf_smem(ptx, "test_funcs", [1, 1, 1], [4, 1, 1], 64, 16, &[]);
        let got: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        // t=0: x=10, nbr=11 -> 10+22=32 -> +3=35 (even)
        // t=1: x=11, nbr=10 -> 11+20=31 -> +3=34 -> *2=68 (odd)
        // t=2: x=12, nbr=13 -> 12+26=38 -> +3=41 (even)
        // t=3: x=13, nbr=12 -> 13+24=37 -> +3=40 -> *2=80 (odd)
        assert_eq!(got, vec![35, 68, 41, 80]);

        // Unmatched indirect call (no address-taken `.func` matching signature) must fail honestly.
        let ind_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry e(.param .u64 fp) {
    .reg .u64 %rd0;
    ld.param.u64 %rd0, [fp];
    {
        proto: .callprototype _ ();
        call %rd0, (), proto;
    }
    ret;
}
"#;
        assert!(ptx::translate_entry(ind_ptx, Some("e")).unwrap_err().contains("no matching address-taken"));

        // Truly undefined external `.func` (not in module or libdevice) must fail honestly.
        let ext_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .func missing();
.visible .entry e() { call missing, (); ret; }
"#;
        assert!(ptx::translate_entry(ext_ptx, Some("e")).unwrap_err().contains("undefined"));
    }

    #[test]
    fn gpu_ptx_exit_inside_func() {
        if crate::metal::device().is_none() {
            return;
        }
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.func (.reg .u32 %ro) inner(.reg .u32 %t) {
    .reg .pred %p;
    and.b32 %ro, %t, 1;
    setp.ne.u32 %p, %ro, 0;
    @%p exit;
    add.u32 %ro, %t, 100;
    ret;
}
.func (.param .u32 r) outer(.param .u32 t, .param .u64 out_ptr) {
    .reg .u32 %t, %v, %off;
    .reg .u64 %rd0, %rd1;
    ld.param.u32 %t, [t];
    ld.param.u64 %rd0, [out_ptr];
    {
        call.uni (%v), inner, (%t);
    }
    // Odd lanes exited inside `inner` and must NOT write 777 or return.
    shl.b32 %off, %t, 2;
    cvt.u64.u32 %rd1, %off;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], 777;
    st.param.u32 [r], %v;
    ret;
}
.visible .entry test_exit(.param .u64 out_ptr) {
    .reg .u32 %t, %v, %off;
    .reg .u64 %rd0, %rd1;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    shl.b32 %off, %t, 2;
    cvt.u64.u32 %rd1, %off;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], 42;
    {
        .param .u32 pt;
        .param .u32 pr;
        .param .u64 po;
        st.param.u32 [pt], %t;
        st.param.u64 [po], %rd0;
        call.uni (pr), outer, (pt, po);
        ld.param.u32 %v, [pr];
    }
    st.global.u32 [%rd1], %v;
    ret;
}
"#;
        let bytes = run_ptx_buf(ptx, "test_exit", [1, 1, 1], [4, 1, 1], 16, &[]);
        let got: Vec<u32> = bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        // Even lanes complete and write 100+tid; odd lanes exit inside `inner` leaving 42.
        assert_eq!(got, vec![100, 42, 102, 42]);
    }

    #[test]
    fn gpu_ptx_indirect_calls_and_func_ptrs() {
        if crate::metal::device().is_none() {
            return;
        }
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .func (.param .s32 _) __nv_popc(.param .s32 _);
.func (.param .u32 r) add_ten(.param .u32 a) {
    .reg .u32 %x;
    ld.param.u32 %x, [a];
    add.u32 %x, %x, 10;
    st.param.u32 [r], %x;
    ret;
}
.func (.param .u32 r) mul_three(.param .u32 a) {
    .reg .u32 %x;
    ld.param.u32 %x, [a];
    mul.lo.u32 %x, %x, 3;
    st.param.u32 [r], %x;
    ret;
}
.visible .entry test_indirect(.param .u64 out_ptr) {
    .reg .u32 %t, %bit, %v;
    .reg .pred %p;
    .reg .u64 %rd0, %rd1, %fa, %fb, %fn, %slot;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    mov.u64 %fa, add_ten;
    mov.u64 %fb, mul_three;
    and.b32 %bit, %t, 1;
    setp.eq.u32 %p, %bit, 0;
    selp.u64 %fn, %fa, %fb, %p;
    // Also route lane 2 through a libdevice builtin function pointer and round-trip via global memory.
    setp.eq.u32 %p, %t, 2;
    mov.u64 %fa, __nv_popc;
    selp.u64 %fn, %fa, %fn, %p;
    shl.b32 %bit, %t, 3;
    cvt.u64.u32 %rd1, %bit;
    add.u64 %slot, %rd0, 32;
    add.u64 %slot, %slot, %rd1;
    st.global.u64 [%slot], %fn;
    ld.global.u64 %fn, [%slot];
    {
        .param .b32 pa;
        .param .b32 pr;
        st.param.b32 [pa], 7;
        proto_u1: .callprototype (.param .b32 _) _ (.param .b32 _);
        call (pr), %fn, (pa), proto_u1;
        ld.param.b32 %v, [pr];
    }
    shl.b32 %bit, %t, 2;
    cvt.u64.u32 %rd1, %bit;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], %v;
    ret;
}
"#;
        let bytes = run_ptx_buf(ptx, "test_indirect", [1, 1, 1], [4, 1, 1], 64, &[]);
        let got: Vec<u32> = bytes[..16].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        // t=0: add_ten(7)=17, t=1: mul_three(7)=21, t=2: popc(7)=3, t=3: mul_three(7)=21
        assert_eq!(got, vec![17, 21, 3, 21]);
    }

    #[test]
    fn gpu_ptx_recursive_direct_mutual_and_indirect() {
        if crate::metal::device().is_none() {
            return;
        }
        // Direct recursion `fib(0..15)` with `.param` inside inline blocks + stack overflow check.
        let fib_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.func (.param .u32 r) fib(.param .u32 n) {
    .reg .u32 %n, %a, %b, %m;
    .reg .pred %p;
    ld.param.u32 %n, [n];
    setp.le.u32 %p, %n, 1;
    @%p bra BASE;
    {
        .param .u32 pn;
        .param .u32 pr;
        sub.u32 %m, %n, 1;
        st.param.u32 [pn], %m;
        call (pr), fib, (pn);
        ld.param.u32 %a, [pr];
    }
    {
        .param .u32 pn;
        .param .u32 pr;
        sub.u32 %m, %n, 2;
        st.param.u32 [pn], %m;
        call (pr), fib, (pn);
        ld.param.u32 %b, [pr];
    }
    add.u32 %a, %a, %b;
    st.param.u32 [r], %a;
    ret;
BASE:
    st.param.u32 [r], %n;
    ret;
}
.visible .entry test_fib(.param .u64 out_ptr) {
    .reg .u32 %t, %v, %off;
    .reg .u64 %rd0, %rd1;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %t;
        call (pr), fib, (pn);
        ld.param.u32 %v, [pr];
    }
    shl.b32 %off, %t, 2;
    cvt.u64.u32 %rd1, %off;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], %v;
    ret;
}
"#;
        let bytes = run_ptx_buf(fib_ptx, "test_fib", [1, 1, 1], [12, 1, 1], 48, &[]);
        let got: Vec<u32> = bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(got, vec![0, 1, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89]);

        // Mutual recursion (`is_even` <-> `is_odd`) + indirect call into SCC + overflow termination.
        let mutual_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.func (.reg .u32 %ro) is_odd(.reg .u32 %n);
.func (.reg .u32 %ro) is_even(.reg .u32 %n) {
    .reg .pred %p;
    .reg .u32 %m;
    .reg .u64 %fp;
    setp.eq.u32 %p, %n, 0;
    @%p bra YES;
    sub.u32 %m, %n, 1;
    mov.u64 %fp, is_odd;
    {
        proto: .callprototype (.reg .u32 _) _ (.reg .u32 _);
        call (%ro), %fp, (%m), proto;
    }
    ret;
YES:
    mov.u32 %ro, 1;
    ret;
}
.func (.reg .u32 %ro) is_odd(.reg .u32 %n) {
    .reg .pred %p;
    .reg .u32 %m;
    setp.eq.u32 %p, %n, 0;
    @%p bra NO;
    sub.u32 %m, %n, 1;
    call (%ro), is_even, (%m);
    ret;
NO:
    mov.u32 %ro, 0;
    ret;
}
.visible .entry test_mutual(.param .u64 out_ptr) {
    .reg .u32 %t, %v, %off, %in;
    .reg .pred %p;
    .reg .u64 %rd0, %rd1;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    shl.b32 %off, %t, 2;
    cvt.u64.u32 %rd1, %off;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], 99;
    // Lane 5 intentionally overflows the recursion stack (depth 500) -> exits cleanly leaving 99.
    setp.eq.u32 %p, %t, 5;
    selp.u32 %in, 500, %t, %p;
    call (%v), is_even, (%in);
    st.global.u32 [%rd1], %v;
    ret;
}
"#;
        let mbytes = run_ptx_buf(mutual_ptx, "test_mutual", [1, 1, 1], [6, 1, 1], 24, &[]);
        let mgot: Vec<u32> = mbytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(mgot, vec![1, 0, 1, 0, 1, 99]);
    }

    #[test]
    fn gpu_ptx_spilled_shared_memory_over_32k_and_pool_cap() {
        if crate::metal::device().is_none() {
            return;
        }
        // 48 KiB static `.shared` across 2 threadgroups: verifies both exceed-32K
        // device spilling and strict per-threadgroup isolation across `bar.sync`.
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_big_smem(.param .u64 out_ptr) {
    .shared .align 16 .u32 big[12288]; // 48 KiB
    .reg .u32 %t, %b, %off, %val, %r;
    .reg .u64 %rd0, %rd1;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %t, %tid.x;
    mov.u32 %b, %ctaid.x;
    // Write near start (0..16) and near end (49136..49152) of the 48 KiB buffer.
    mul.lo.u32 %val, %b, 1000;
    add.u32 %val, %val, %t;
    shl.b32 %off, %t, 2;
    add.u32 %off, %off, big;
    st.shared.u32 [%off], %val;
    add.u32 %off, %off, 49136;
    add.u32 %val, %val, 500;
    st.shared.u32 [%off], %val;
    bar.sync 0;
    // Read reversed lane from near end + own lane from near start.
    sub.u32 %r, 3, %t;
    shl.b32 %r, %r, 2;
    add.u32 %r, %r, big;
    add.u32 %r, %r, 49136;
    ld.shared.u32 %val, [%r];
    shl.b32 %off, %b, 2;
    add.u32 %off, %off, %t;
    shl.b32 %off, %off, 2;
    cvt.u64.u32 %rd1, %off;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], %val;
    ret;
}
"#;
        let bytes = run_ptx_buf(ptx, "test_big_smem", [2, 1, 1], [4, 1, 1], 32, &[]);
        let got: Vec<u32> = bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(got, vec![503, 502, 501, 500, 1503, 1502, 1501, 1500]);

        // Huge grid exceeding MAX_SPILLED_SMEM_POOL_BYTES (256 MiB) must fail honestly.
        let h = create_shader(ptx.as_bytes(), [4, 1, 1], Some("test_big_smem"), 0).unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        cl.begin(&alloc).unwrap();
        let dummy = [0u8; 8];
        let err = cl.launch_cubin(h, [10_000, 1, 1], &dummy).unwrap_err();
        assert!(err.contains("exceeds"), "unexpected pool-cap err: {err}");
        cl.close().unwrap();
        destroy_shader(h);
    }

    #[test]
    fn gpu_ptx_libdevice_and_sibling_module() {
        if crate::metal::device().is_none() {
            return;
        }
        let main_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .func (.param .f32 _) __nv_fmaf(.param .f32 _, .param .f32 _, .param .f32 _);
.extern .func (.param .s32 _) __nv_ffs(.param .s32 _);
.extern .func (.param .u32 _) sibling_add(.param .u32 _);
.visible .entry test_bi(.param .u64 out_ptr) {
    .reg .u32 %r0, %r1;
    .reg .f32 %f0;
    .reg .u64 %rd0;
    ld.param.u64 %rd0, [out_ptr];
    {
        .param .f32 pa;
        .param .f32 pb;
        .param .f32 pc;
        .param .f32 pr;
        st.param.f32 [pa], 0f40400000;
        st.param.f32 [pb], 0f40800000;
        st.param.f32 [pc], 0f40a00000;
        call (pr), __nv_fmaf, (pa, pb, pc);
        ld.param.f32 %f0, [pr];
    }
    cvt.rni.u32.f32 %r0, %f0;
    {
        .param .s32 pa;
        .param .s32 pr;
        st.param.s32 [pa], 8; // bit 3 -> 1-based ffs = 4
        call (pr), __nv_ffs, (pa);
        ld.param.s32 %r1, [pr];
    }
    add.u32 %r0, %r0, %r1; // 17 + 4 = 21
    st.global.u32 [%rd0], %r0;
    ret;
}
.visible .entry test_sib(.param .u64 out_ptr) {
    .reg .u32 %r0;
    .reg .u64 %rd0;
    ld.param.u64 %rd0, [out_ptr];
    {
        .param .u32 pa;
        .param .u32 pr;
        st.param.u32 [pa], 20;
        call (pr), sibling_add, (pa);
        ld.param.u32 %r0, [pr];
    }
    st.global.u32 [%rd0], %r0;
    ret;
}
"#;
        let sib_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .func (.param .u32 r) sibling_add(.param .u32 a) {
    .reg .u32 %x;
    ld.param.u32 %x, [a];
    add.u32 %x, %x, 22;
    st.param.u32 [r], %x;
    ret;
}
"#;
        let bytes = run_ptx_buf(main_ptx, "test_bi", [1, 1, 1], [1, 1, 1], 4, &[]);
        assert_eq!(u32::from_le_bytes(bytes.try_into().unwrap()), 21);

        let tk = ptx::translate_entry_with_opts(
            main_ptx,
            Some("test_sib"),
            &ptx::TranslateOpts {
                extra_func_ptx: &[sib_ptx],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(tk.msl.contains("sibling_add"));
        let lib = compile_msl(&tk.msl, "test_sib").unwrap();
        assert!(lib.newFunctionWithName(&NSString::from_str(&tk.msl_name)).is_some());
    }

    #[test]
    fn gpu_ptx_nax_mma_fusion_and_sram_fallback() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let prev = std::env::var_os("PORT_CUBIN_NAX");
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_CUBIN_NAX", v),
                    None => std::env::remove_var("PORT_CUBIN_NAX"),
                }
            }
        }
        let _r = Restore(prev);

        std::env::remove_var("PORT_CUBIN_NAX");
        assert_eq!(nax_mma_enabled(), d.apple_gpu_family >= 9 && d.metal4);

        // Non-MMA kernel keeps an identical msl_name and does not pull in MPP headers.
        let plain = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry noop() { ret; }\n";
        let t0 = ptx::translate_entry_with_opts(plain, Some("noop"), &ptx::TranslateOpts::default()).unwrap();
        let t1 = ptx::translate_entry_with_opts(
            plain,
            Some("noop"),
            &ptx::TranslateOpts { use_nax_mma: true, block_warps: 4, ..Default::default() },
        )
        .unwrap();
        assert_eq!(t0.msl_name, t1.msl_name);
        assert!(!t1.uses_nax_mma && !t1.msl.contains("mpp::tensor_ops"));

        // 1) ShareN: 2x m16n8k16 sharing A with intervening pure ld.global -> 16x16x16 (<2, 1>).
        let mut a = vec![0u16; 16 * 16];
        let mut b = vec![0u16; 16 * 16]; // 16 rows (N) x 16 cols (K), col-major B
        for r in 0..16 {
            for k in 0..16 {
                a[r * 16 + k] = f16_bits((((r * 7 + k * 3) % 13) as f32 - 6.0) * 0.25);
            }
        }
        for n in 0..16 {
            for k in 0..16 {
                b[n * 16 + k] = f16_bits((((n * 5 + k * 11) % 11) as f32 - 5.0) * 0.25);
            }
        }
        let mk_u16 = |vals: &[u16]| {
            let buf = d
                .dev
                .newBufferWithLength_options(vals.len() * 2, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.contents().as_ptr() as *mut u8, bytes.len());
            }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            buf
        };
        let a_buf = mk_u16(&a);
        let b_buf = mk_u16(&b);
        let share_n_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_nax_sharen(.param .u64 out_ptr, .param .u64 a_ptr, .param .u64 b_ptr) {
    .reg .u32 %r<24>;
    .reg .u64 %rd<12>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;      // g = 0..7
    and.b32 %r2, %r0, 3;      // t = 0..3
    // Load A[16,16] row-major (stride 32B)
    shl.b32 %r3, %r1, 5;
    shl.b32 %r4, %r2, 2;
    add.u32 %r5, %r3, %r4;
    cvt.u64.u32 %rd3, %r5;
    add.u64 %rd4, %rd1, %rd3;
    ld.global.u32 %r6, [%rd4];
    ld.global.u32 %r7, [%rd4+256];
    ld.global.u32 %r8, [%rd4+16];
    ld.global.u32 %r9, [%rd4+272];
    // Load B0 (cols 0..7, stride 32B)
    add.u64 %rd5, %rd2, %rd3;
    ld.global.u32 %r10, [%rd5];
    ld.global.u32 %r11, [%rd5+16];
    mov.u32 %r12, 0;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r13,%r14}, {%r6,%r7,%r8,%r9}, {%r10,%r11}, {%r12,%r12};
    // Intervening pure loads for B1 (cols 8..15, +256B)
    ld.global.u32 %r15, [%rd5+256];
    ld.global.u32 %r16, [%rd5+272];
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r17,%r18}, {%r6,%r7,%r8,%r9}, {%r15,%r16}, {%r12,%r12};
    // Store D0 (cols 0..7) and D1 (cols 8..15) into out[16,16] row-major (stride 32B)
    add.u64 %rd6, %rd0, %rd3;
    st.global.u32 [%rd6], %r13;
    st.global.u32 [%rd6+256], %r14;
    st.global.u32 [%rd6+16], %r17;
    st.global.u32 [%rd6+272], %r18;
    ret;
}
"#;
        let tk_sn = ptx::translate_entry_with_opts(
            share_n_ptx,
            Some("test_nax_sharen"),
            &ptx::TranslateOpts { use_nax_mma: true, block_warps: 1, ..Default::default() },
        )
        .unwrap();
        assert!(tk_sn.uses_nax_mma);
        assert!(tk_sn.msl.contains("ptx_mma_nax_16_f16<2, 1>"), "expected ShareN <2,1> fusion");
        assert_eq!(tk_sn.mma_tg_bytes, 1536);

        let mut extra = Vec::new();
        extra.extend_from_slice(&a_buf.gpuAddress().to_le_bytes());
        extra.extend_from_slice(&b_buf.gpuAddress().to_le_bytes());
        std::env::set_var("PORT_CUBIN_NAX", "0");
        let out_sg = run_ptx_buf(share_n_ptx, "test_nax_sharen", [1, 1, 1], [32, 1, 1], 16 * 16 * 2, &extra);
        std::env::set_var("PORT_CUBIN_NAX", "1");
        let out_nax = run_ptx_buf(share_n_ptx, "test_nax_sharen", [1, 1, 1], [32, 1, 1], 16 * 16 * 2, &extra);
        let g_sg: Vec<u16> = out_sg.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        let g_nax: Vec<u16> = out_nax.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        for r in 0..16 {
            for n in 0..16 {
                let mut acc = 0.0f32;
                for k in 0..16 {
                    acc += f16_to_f32(a[r * 16 + k]) * f16_to_f32(b[n * 16 + k]);
                }
                let vn = f16_to_f32(g_nax[r * 16 + n]);
                let vs = f16_to_f32(g_sg[r * 16 + n]);
                let tol = (acc.abs() * 0.01).max(0.0625);
                assert!((vn - acc).abs() <= tol, "ShareN[{r},{n}]: nax={vn} sg={vs} ref={acc}");
            }
        }

        // 2) ChainK: 3x m16n8k16 chained D->C -> 16x8x48 (<1, 3>).
        let mut ak = vec![0u16; 16 * 48];
        let mut bk = vec![0u16; 8 * 48];
        for r in 0..16 {
            for k in 0..48 {
                ak[r * 48 + k] = f16_bits((((r * 3 + k * 7) % 11) as f32 - 5.0) * 0.125);
            }
        }
        for n in 0..8 {
            for k in 0..48 {
                bk[n * 48 + k] = f16_bits((((n * 9 + k * 5) % 13) as f32 - 6.0) * 0.125);
            }
        }
        let ak_buf = mk_u16(&ak);
        let bk_buf = mk_u16(&bk);
        let chain_k_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_nax_chaink(.param .u64 out_ptr, .param .u64 a_ptr, .param .u64 b_ptr) {
    .reg .u32 %r<40>;
    .reg .u64 %rd<12>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;      // g = 0..7
    and.b32 %r2, %r0, 3;      // t = 0..3
    // row stride = 48*2 = 96B; +8 rows = 768B
    mul.lo.u32 %r3, %r1, 96;
    shl.b32 %r4, %r2, 2;
    add.u32 %r5, %r3, %r4;
    cvt.u64.u32 %rd3, %r5;
    add.u64 %rd4, %rd1, %rd3;
    add.u64 %rd5, %rd2, %rd3;
    // Slice 0 (k=0..15)
    ld.global.u32 %r6, [%rd4];
    ld.global.u32 %r7, [%rd4+768];
    ld.global.u32 %r8, [%rd4+16];
    ld.global.u32 %r9, [%rd4+784];
    ld.global.u32 %r10, [%rd5];
    ld.global.u32 %r11, [%rd5+16];
    mov.u32 %r12, 0;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r13,%r14}, {%r6,%r7,%r8,%r9}, {%r10,%r11}, {%r12,%r12};
    // Slice 1 (k=16..31, +32B)
    ld.global.u32 %r16, [%rd4+32];
    ld.global.u32 %r17, [%rd4+800];
    ld.global.u32 %r18, [%rd4+48];
    ld.global.u32 %r19, [%rd4+816];
    ld.global.u32 %r20, [%rd5+32];
    ld.global.u32 %r21, [%rd5+48];
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r23,%r24}, {%r16,%r17,%r18,%r19}, {%r20,%r21}, {%r13,%r14};
    // Slice 2 (k=32..47, +64B)
    ld.global.u32 %r26, [%rd4+64];
    ld.global.u32 %r27, [%rd4+832];
    ld.global.u32 %r28, [%rd4+80];
    ld.global.u32 %r29, [%rd4+848];
    ld.global.u32 %r30, [%rd5+64];
    ld.global.u32 %r31, [%rd5+80];
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r33,%r34}, {%r26,%r27,%r28,%r29}, {%r30,%r31}, {%r23,%r24};
    // Store out[16,8] row-major (stride 16B)
    shl.b32 %r35, %r1, 4;
    add.u32 %r35, %r35, %r4;
    cvt.u64.u32 %rd6, %r35;
    add.u64 %rd6, %rd0, %rd6;
    st.global.u32 [%rd6], %r33;
    st.global.u32 [%rd6+128], %r34;
    ret;
}
"#;
        let tk_ck = ptx::translate_entry_with_opts(
            chain_k_ptx,
            Some("test_nax_chaink"),
            &ptx::TranslateOpts { use_nax_mma: true, block_warps: 2, ..Default::default() },
        )
        .unwrap();
        assert!(tk_ck.uses_nax_mma);
        assert!(tk_ck.msl.contains("ptx_mma_nax_16_f16<1, 3>"), "expected ChainK <1,3> fusion");
        assert_eq!(tk_ck.mma_tg_bytes, 2 * 2560);

        let mut extrak = Vec::new();
        extrak.extend_from_slice(&ak_buf.gpuAddress().to_le_bytes());
        extrak.extend_from_slice(&bk_buf.gpuAddress().to_le_bytes());
        let out_ck = run_ptx_buf(chain_k_ptx, "test_nax_chaink", [1, 1, 1], [32, 1, 1], 16 * 8 * 2, &extrak);
        let g_ck: Vec<u16> = out_ck.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        for r in 0..16 {
            for n in 0..8 {
                let mut acc = 0.0f32;
                for k in 0..48 {
                    acc += f16_to_f32(ak[r * 48 + k]) * f16_to_f32(bk[n * 48 + k]);
                }
                let vn = f16_to_f32(g_ck[r * 8 + n]);
                let tol = (acc.abs() * 0.02).max(0.125);
                assert!((vn - acc).abs() <= tol, "ChainK[{r},{n}]: nax={vn} ref={acc}");
            }
        }

        // 3) SRAM budget fallback: 28 KiB static .shared + 8 warps leaves 512 B/warp < 1024 B/warp
        // -> stays on simdgroup_half8x8 without spilling `.shared` to device memory.
        let tight_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_tight() {
    .shared .align 16 .b8 buf[28672];
    .reg .u32 %r<10>;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r0,%r1}, {%r2,%r3,%r4,%r5}, {%r6,%r7}, {%r8,%r9};
    ret;
}
"#;
        let tk_tight = ptx::translate_entry_with_opts(
            tight_ptx,
            Some("test_tight"),
            &ptx::TranslateOpts { use_nax_mma: true, block_warps: 8, ..Default::default() },
        )
        .unwrap();
        assert!(!tk_tight.uses_nax_mma && !tk_tight.uses_device_shared && tk_tight.mma_tg_bytes == 0);

        // 4) Dynamic .shared fitting in SRAM without NAX staging drops NAX instead of spilling.
        let dyn_mma_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .shared .align 16 .b8 dyn[];
.visible .entry test_dyn_mma() {
    .reg .u32 %r<10>;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r0,%r1}, {%r2,%r3,%r4,%r5}, {%r6,%r7}, {%r8,%r9};
    ret;
}
"#;
        let h_dyn = create_shader(dyn_mma_ptx.as_bytes(), [256, 1, 1], Some("test_dyn_mma"), 28 * 1024).unwrap();
        let sh_dyn = runtime().lock().unwrap().handles.get(&h_dyn).unwrap().0.clone();
        assert!(!sh_dyn.uses_nax_mma && !sh_dyn.uses_device_shared);
        destroy_shader(h_dyn);
    }

    #[test]
    fn gpu_ptx_dlss_sr_rr_opcodes_and_f64() {
        if crate::metal::device().is_none() {
            return;
        }
        let d = crate::metal::device().unwrap();
        // Module .const, .reg.b32 (no space), WARP_SZ, trap (false pred), popc, tanh,
        // vote.sync, prmt, dp2a, dp4a, cp.async, atom.shared.add.f32, set.equ.u32.f16x2,
        // cvt.*e4m3x2*, f64 (max.f64 on negative value + sqrt.f64 + add.f64 + setp.gt.f64).
        let src_vals: [u32; 4] = [10, 20, 30, 40];
        let src_buf = d
            .dev
            .newBufferWithLength_options(16, MTLResourceOptions::StorageModeShared)
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(src_vals.as_ptr() as *const u8, src_buf.contents().as_ptr() as *mut u8, 16);
        }
        d.add_resident(ProtocolObject::from_ref(&*src_buf));

        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.const .align 4 .u32 c_lut[4] = { 100, 200, 300, 400 };
.visible .entry test_ops(.param .u64 out_ptr, .param .u64 src_ptr) {
    .shared .align 16 .b8 smem[64];
    .reg .pred %p<4>;
    .reg.b32 %r<24>;
    .reg .b16 %rs<4>;
    .reg .f32 %f<12>;
    .reg .f64 %fd<8>;
    .reg .b64 %rd<6>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [src_ptr];
    mov.u32 %r0, %tid.x;
    // Initialize shared accumulator and cp.async 16 bytes on lane 0.
    setp.eq.u32 %p0, %r0, 0;
    mov.u32 %r1, 0;
    @%p0 st.shared.u32 [smem+16], %r1;
    @%p0 cp.async.cg.shared.global [smem], [%rd1], 16;
    cp.async.wait_all;
    bar.sync 0;
    // Each of 32 lanes atomically adds 0.5f -> 16.0f
    atom.shared.add.f32 %f0, [smem+16], 0f3f000000;
    bar.sync 0;
    // vote.sync: lanes with tid < 4 have %p1 = true -> ballot = 0xf, any = 1, all = 0
    setp.lt.u32 %p1, %r0, 4;
    vote.sync.ballot.b32 %r2, %p1, 0xffffffff;
    vote.sync.any.pred %p2, %p1, 0xffffffff;
    vote.sync.all.pred %p3, %p1, 0xffffffff;
    @%p3 trap;
    @!%p0 bra DONE;
    // out[0]: WARP_SZ (32)
    mov.u32 %r3, WARP_SZ;
    st.global.u32 [%rd0+0], %r3;
    // out[1]: c_lut[2] (300)
    mov.u64 %rd2, c_lut;
    ld.const.u32 %r4, [%rd2+8];
    st.global.u32 [%rd0+4], %r4;
    // out[2]: popc(0x0f0f00ff) = 16
    popc.b32 %r5, 0x0f0f00ff;
    st.global.u32 [%rd0+8], %r5;
    // out[3]: ballot (0xf)
    st.global.u32 [%rd0+12], %r2;
    // out[4]: any (1) | (all << 1) (0)
    selp.u32 %r6, 1, 0, %p2;
    st.global.u32 [%rd0+16], %r6;
    // out[5]: prmt.b32(0x11223344, 0x55667788, 0x7610) -> 0x55663344
    prmt.b32 %r7, 0x11223344, 0x55667788, 0x7610;
    st.global.u32 [%rd0+20], %r7;
    // out[6]: dp2a.lo.s32.s32(a={-2, 3}, b={4, 5, ...}, c=10) -> -8 + 15 + 10 = 17
    dp2a.lo.s32.s32 %r8, 0x0003fffe, 0x00000504, 10;
    st.global.u32 [%rd0+24], %r8;
    // out[7]: dp4a.s32.s32(a={1, -2, 3, -4}, b={2, 2, 2, 2}, c=100) -> 2-4+6-8+100 = 96
    dp4a.s32.s32 %r9, 0xfc03fe01, 0x02020202, 100;
    st.global.u32 [%rd0+28], %r9;
    // out[8]: cp.async smem[12] (40)
    ld.shared.u32 %r10, [smem+12];
    st.global.u32 [%rd0+32], %r10;
    // out[9]: atom.shared.add.f32 (16.0f -> 16)
    ld.shared.f32 %f1, [smem+16];
    cvt.rni.u32.f32 %r11, %f1;
    st.global.u32 [%rd0+36], %r11;
    // out[10]: set.equ.u32.f16x2({1.0, 2.0}, {1.0, 3.0}) -> 0x0000ffff
    set.equ.u32.f16x2 %r12, 0x40003c00, 0x42003c00;
    st.global.u32 [%rd0+40], %r12;
    // out[11]: tanh(0.0f) == 0.0f -> bits 0
    tanh.approx.f32 %f2, 0f00000000;
    mov.b32 %r13, %f2;
    st.global.u32 [%rd0+44], %r13;
    // out[12]: cvt e4m3x2 roundtrip on {1.5, -2.0} (0x3e00, 0xc000)
    cvt.rn.satfinite.e4m3x2.f16x2 %rs0, 0xc0003e00;
    cvt.rn.f16x2.e4m3x2 %r14, %rs0;
    st.global.u32 [%rd0+48], %r14;
    // out[13]: max.f64(-9.0, 4.0) -> 4.0, sqrt.f64 -> 2.0 (f32 bits 0x40000000)
    cvt.f64.f32 %fd0, 0fc1100000;
    cvt.f64.f32 %fd1, 0f40800000;
    max.f64 %fd2, %fd0, %fd1;
    sqrt.rn.f64 %fd3, %fd2;
    cvt.rn.f32.f64 %f3, %fd3;
    mov.b32 %r15, %f3;
    st.global.u32 [%rd0+52], %r15;
    // out[14]: abs.f64(-9.0) + 7.0 = 16.0 -> sqrt = 4.0 (0x40800000)
    abs.f64 %fd4, %fd0;
    cvt.f64.f32 %fd5, 0f40e00000;
    add.f64 %fd6, %fd4, %fd5;
    sqrt.rn.f64 %fd7, %fd6;
    cvt.rn.f32.f64 %f4, %fd7;
    mov.b32 %r16, %f4;
    st.global.u32 [%rd0+56], %r16;
DONE:
    ret;
}
"#;
        let extra = src_buf.gpuAddress().to_le_bytes();
        let out = run_ptx_buf(ptx, "test_ops", [1, 1, 1], [32, 1, 1], 15 * 4, &extra);
        let u: Vec<u32> = out.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(u[0], 32, "WARP_SZ");
        assert_eq!(u[1], 300, "ld.const");
        assert_eq!(u[2], 16, "popc");
        assert_eq!(u[3], 0xf, "vote.ballot");
        assert_eq!(u[4], 1, "vote.any");
        assert_eq!(u[5], 0x55663344, "prmt");
        assert_eq!(u[6], 17, "dp2a.lo");
        assert_eq!(u[7], 96, "dp4a");
        assert_eq!(u[8], 40, "cp.async");
        assert_eq!(u[9], 16, "atom.shared.add.f32");
        assert_eq!(u[10], 0x0000ffff, "set.equ.u32.f16x2");
        assert_eq!(u[11], 0, "tanh(0)");
        assert_eq!(u[12], 0xc0003e00, "e4m3x2 roundtrip");
        assert_eq!(u[13], 2.0f32.to_bits(), "max.f64(-9,4)+sqrt.f64");
        assert_eq!(u[14], 4.0f32.to_bits(), "abs.f64+add.f64+sqrt.f64");

        // Packed sust.b.2d.b32 with DXGI_FORMAT_R16G16_FLOAT (34) + tld4.r.2d
        let td = MTLTextureDescriptor::new();
        td.setTextureType(MTLTextureType::Type2D);
        td.setPixelFormat(MTLPixelFormat::RG16Float);
        unsafe { td.setWidth(2); td.setHeight(2); }
        td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        td.setStorageMode(MTLStorageMode::Shared);
        let tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        d.add_resident(ProtocolObject::from_ref(&*tex));
        let sd = MTLSamplerDescriptor::new();
        sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setSupportArgumentBuffers(true);
        let smp = d.dev.newSamplerStateWithDescriptor(&sd).unwrap();
        let tex_id: u64 = unsafe { std::mem::transmute(tex.gpuResourceID()) };
        let smp_id: u64 = unsafe { std::mem::transmute(smp.gpuResourceID()) };
        let th = register_texture_id(tex_id, smp_id).unwrap() as u64;
        let sh = register_surface_id_with_format(tex_id, 34).unwrap() as u64;

        let surf_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_sust(.param .u64 out_ptr, .param .u64 sh, .param .u64 th) {
    .reg .u32 %r<4>;
    .reg .f32 %f<4>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [sh];
    ld.param.u64 %rd2, [th];
    // Write {1.5h, -0.5h} = {0x3e00, 0xb800} to (0,0) and {2.0h, 0.25h} to (1,0)
    sust.b.2d.b32.trap [%rd1, {0, 0}], 0xb8003e00;
    sust.b.2d.b32.trap [%rd1, {4, 0}], 0x34004000;
    sust.b.2d.b32.trap [%rd1, {0, 1}], 0x3c004200;
    sust.b.2d.b32.trap [%rd1, {4, 1}], 0x3c004400;
    ret;
}
"#;
        let mut sx = Vec::new();
        sx.extend_from_slice(&sh.to_le_bytes());
        sx.extend_from_slice(&th.to_le_bytes());
        let _ = run_ptx_buf(surf_ptx, "test_sust", [1, 1, 1], [1, 1, 1], 16, &sx);
        let mut got = [0u16; 8];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: 2, height: 2, depth: 1 },
        };
        unsafe {
            tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(got.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                8,
                region,
                0,
            );
        }
        assert_eq!(got[0], 0x3e00, "sust R16G16F (0,0).r");
        assert_eq!(got[1], 0xb800, "sust R16G16F (0,0).g");
        assert_eq!(got[2], 0x4000, "sust R16G16F (1,0).r");
        assert_eq!(got[3], 0x3400, "sust R16G16F (1,0).g");

        // Packed sust.b.2d.b32 onto 2-byte DXGI_FORMAT_R16_FLOAT (54) writes 2 adjacent texels.
        let td16 = MTLTextureDescriptor::new();
        td16.setTextureType(MTLTextureType::Type2D);
        td16.setPixelFormat(MTLPixelFormat::R16Float);
        unsafe { td16.setWidth(4); td16.setHeight(1); }
        td16.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        td16.setStorageMode(MTLStorageMode::Shared);
        let tex16 = d.dev.newTextureWithDescriptor(&td16).unwrap();
        d.add_resident(ProtocolObject::from_ref(&*tex16));
        let tex16_id: u64 = unsafe { std::mem::transmute(tex16.gpuResourceID()) };
        let sh16 = register_surface_id_with_format(tex16_id, 54).unwrap() as u64;
        let sust16_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_sust16(.param .u64 out_ptr, .param .u64 sh) {
    .reg .u64 %rd<2>;
    ld.param.u64 %rd1, [sh];
    sust.b.2d.b32.trap [%rd1, {0, 0}], 0x40003c00;
    sust.b.2d.b32.trap [%rd1, {4, 0}], 0x44004200;
    ret;
}
"#;
        let _ = run_ptx_buf(sust16_ptx, "test_sust16", [1, 1, 1], [1, 1, 1], 4, &sh16.to_le_bytes());
        let mut got16 = [0u16; 4];
        unsafe {
            tex16.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(got16.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                8,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize { width: 4, height: 1, depth: 1 },
                },
                0,
            );
        }
        assert_eq!(got16, [0x3c00, 0x4000, 0x4200, 0x4400], "sust.b.2d.b32 R16_FLOAT pair write");
    }

    #[test]
    fn gpu_ptx_wmma_movmatrix_and_fp8_mma() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        // 1) movmatrix.sync.aligned.m8n8.trans.b16
        let mm_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_mm(.param .u64 out_ptr) {
    .reg .u32 %r<8>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;      // row 0..7
    and.b32 %r2, %r0, 3;
    shl.b32 %r2, %r2, 1;      // col 0,2,4,6
    mul.lo.u32 %r3, %r1, 10;
    add.u32 %r3, %r3, %r2;    // val(r, c) = r*10 + c
    add.u32 %r4, %r3, 1;      // val(r, c+1)
    shl.b32 %r4, %r4, 16;
    or.b32 %r5, %r3, %r4;
    movmatrix.sync.aligned.m8n8.trans.b16 %r6, %r5;
    shl.b32 %r7, %r0, 2;
    cvt.u64.u32 %rd1, %r7;
    add.u64 %rd1, %rd0, %rd1;
    st.global.u32 [%rd1], %r6;
    ret;
}
"#;
        let out_mm = run_ptx_buf(mm_ptx, "test_mm", [1, 1, 1], [32, 1, 1], 128, &[]);
        for tid in 0..32usize {
            let r = tid / 4;
            let c = (tid % 4) * 2;
            let v = u32::from_le_bytes(out_mm[tid * 4..tid * 4 + 4].try_into().unwrap());
            assert_eq!(v & 0xffff, (c * 10 + r) as u32, "movmatrix lo tid={tid}");
            assert_eq!(v >> 16, ((c + 1) * 10 + r) as u32, "movmatrix hi tid={tid}");
        }

        // 2) mma.sync.aligned.m16n8k32.row.col.f16.e4m3.e4m3.f16 (both NAX=0 and NAX=1)
        // E4M3 encodings: 1.0 = 0x38, 0.5 = 0x30, -0.5 = 0xb0, 0.0 = 0x00, 1.5 = 0x3c.
        let lut: [(u8, f32); 4] = [(0x38, 1.0), (0x30, 0.5), (0xb0, -0.5), (0x00, 0.0)];
        let mut a8 = vec![0u8; 16 * 32];
        let mut af = vec![0.0f32; 16 * 32];
        let mut b8 = vec![0u8; 8 * 32];
        let mut bf = vec![0.0f32; 8 * 32];
        for r in 0..16 {
            for k in 0..32 {
                let (e, f) = lut[(r * 5 + k * 3) & 3];
                a8[r * 32 + k] = e;
                af[r * 32 + k] = f;
            }
        }
        for n in 0..8 {
            for k in 0..32 {
                let (e, f) = lut[(n * 7 + k * 11) & 3];
                b8[n * 32 + k] = e;
                bf[n * 32 + k] = f;
            }
        }
        let mk_u8 = |vals: &[u8]| {
            let buf = d.dev.newBufferWithLength_options(vals.len(), MTLResourceOptions::StorageModeShared).unwrap();
            unsafe { std::ptr::copy_nonoverlapping(vals.as_ptr(), buf.contents().as_ptr() as *mut u8, vals.len()); }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            buf
        };
        let ab = mk_u8(&a8);
        let bb = mk_u8(&b8);
        let fp8_ptx = r#"
.version 8.4
.target sm_89
.address_size 64
.visible .entry test_fp8(.param .u64 out_ptr, .param .u64 a_ptr, .param .u64 b_ptr) {
    .reg .u32 %r<16>;
    .reg .u64 %rd<8>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;       // g = 0..7
    and.b32 %r2, %r0, 3;       // t = 0..3
    shl.b32 %r3, %r1, 5;       // g * 32
    shl.b32 %r4, %r2, 2;       // t * 4
    add.u32 %r5, %r3, %r4;
    cvt.u64.u32 %rd3, %r5;
    add.u64 %rd4, %rd1, %rd3;
    add.u64 %rd5, %rd2, %rd3;
    ld.global.u32 %r6, [%rd4];
    ld.global.u32 %r7, [%rd4+256];
    ld.global.u32 %r8, [%rd4+16];
    ld.global.u32 %r9, [%rd4+272];
    ld.global.u32 %r10, [%rd5];
    ld.global.u32 %r11, [%rd5+16];
    mov.u32 %r12, 0;
    mma.sync.aligned.m16n8k32.row.col.f16.e4m3.e4m3.f16 {%r13,%r14}, {%r6,%r7,%r8,%r9}, {%r10,%r11}, {%r12,%r12};
    shl.b32 %r15, %r1, 4;      // g * 16B
    add.u32 %r15, %r15, %r4;   // + t * 4B
    cvt.u64.u32 %rd6, %r15;
    add.u64 %rd6, %rd0, %rd6;
    st.global.u32 [%rd6], %r13;
    st.global.u32 [%rd6+128], %r14;
    ret;
}
"#;
        // Verify Apple10+ native FP8 flag emits PTX_USE_FP8_MPP.
        let tk_fp8 = ptx::translate_entry_with_opts(
            fp8_ptx,
            Some("test_fp8"),
            &ptx::TranslateOpts { use_nax_mma: true, use_fp8_nax: true, block_warps: 1, ..Default::default() },
        )
        .unwrap();
        assert!(tk_fp8.msl.contains("PTX_USE_FP8_MPP"));

        let mut ex = Vec::new();
        ex.extend_from_slice(&ab.gpuAddress().to_le_bytes());
        ex.extend_from_slice(&bb.gpuAddress().to_le_bytes());
        let prev = std::env::var_os("PORT_CUBIN_NAX");
        for mode in ["0", "1"] {
            std::env::set_var("PORT_CUBIN_NAX", mode);
            let out = run_ptx_buf(fp8_ptx, "test_fp8", [1, 1, 1], [32, 1, 1], 16 * 8 * 2, &ex);
            let g: Vec<u16> = out.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
            for r in 0..16 {
                for n in 0..8 {
                    let mut acc = 0.0f32;
                    for k in 0..32 {
                        acc += af[r * 32 + k] * bf[n * 32 + k];
                    }
                    let got = f16_to_f32(g[r * 8 + n]);
                    assert!((got - acc).abs() <= 0.0625, "fp8 mma(nax={mode})[{r},{n}]: got={got} ref={acc}");
                }
            }
        }
        match prev {
            Some(v) => std::env::set_var("PORT_CUBIN_NAX", v),
            None => std::env::remove_var("PORT_CUBIN_NAX"),
        }

        // 3) wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16 (a[0..4], b[0..4])
        let mut wa = vec![0u16; 16 * 16];
        let mut wb = vec![0u16; 16 * 16];
        for r in 0..16 {
            for k in 0..16 {
                wa[r * 16 + k] = f16_bits((((r + k * 2) % 7) as f32 - 3.0) * 0.25);
                wb[r * 16 + k] = f16_bits((((r * 3 + k) % 5) as f32 - 2.0) * 0.25);
            }
        }
        let mk_u16 = |vals: &[u16]| {
            let buf = d.dev.newBufferWithLength_options(vals.len() * 2, MTLResourceOptions::StorageModeShared).unwrap();
            let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.contents().as_ptr() as *mut u8, bytes.len()); }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            buf
        };
        let wab = mk_u16(&wa);
        let wbb = mk_u16(&wb);
        let wmma_ptx = r#"
.version 8.0
.target sm_80
.address_size 64
.visible .entry test_wmma(.param .u64 out_ptr, .param .u64 a_ptr, .param .u64 b_ptr) {
    .reg .u32 %r<20>;
    .reg .u64 %rd<8>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;
    and.b32 %r2, %r0, 3;
    shl.b32 %r3, %r1, 5;       // g * 32B
    shl.b32 %r4, %r2, 2;       // t * 4B
    add.u32 %r5, %r3, %r4;
    cvt.u64.u32 %rd3, %r5;
    add.u64 %rd4, %rd1, %rd3;
    add.u64 %rd5, %rd2, %rd3;
    ld.global.u32 %r6, [%rd4];
    ld.global.u32 %r7, [%rd4+256];
    ld.global.u32 %r8, [%rd4+16];
    ld.global.u32 %r9, [%rd4+272];
    ld.global.u32 %r10, [%rd5];
    ld.global.u32 %r11, [%rd5+16];
    ld.global.u32 %r12, [%rd5+256];
    ld.global.u32 %r13, [%rd5+272];
    mov.u32 %r14, 0;
    wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16
        {%r15,%r16,%r17,%r18},
        {%r6,%r7,%r8,%r9,%r14,%r14,%r14,%r14},
        {%r10,%r11,%r12,%r13,%r14,%r14,%r14,%r14},
        {%r14,%r14,%r14,%r14};
    // Store out[16, 16] row-major (stride 32B)
    shl.b32 %r19, %r1, 5;
    add.u32 %r19, %r19, %r4;
    cvt.u64.u32 %rd6, %r19;
    add.u64 %rd6, %rd0, %rd6;
    st.global.u32 [%rd6], %r15;
    st.global.u32 [%rd6+256], %r16;
    st.global.u32 [%rd6+16], %r17;
    st.global.u32 [%rd6+272], %r18;
    ret;
}
"#;
        let mut wex = Vec::new();
        wex.extend_from_slice(&wab.gpuAddress().to_le_bytes());
        wex.extend_from_slice(&wbb.gpuAddress().to_le_bytes());
        let wout = run_ptx_buf(wmma_ptx, "test_wmma", [1, 1, 1], [32, 1, 1], 16 * 16 * 2, &wex);
        let wg: Vec<u16> = wout.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        for r in 0..16 {
            for n in 0..16 {
                let mut acc = 0.0f32;
                for k in 0..16 {
                    acc += f16_to_f32(wa[r * 16 + k]) * f16_to_f32(wb[n * 16 + k]);
                }
                let got = f16_to_f32(wg[r * 16 + n]);
                assert!((got - acc).abs() <= 0.125, "wmma[{r},{n}]: got={got} ref={acc}");
            }
        }
    }

    #[test]
    fn gpu_ptx_f64_exact_binary64_and_rejects_unsupported() {
        // Unsupported f64 ops and directed rounding modes fail honestly at translation time.
        for bad in [
            "fma.rn.f64 %fd0, %fd1, %fd2, %fd3;",
            "sin.approx.f64 %fd0, %fd1;",
            "ex2.approx.f64 %fd0, %fd1;",
            "add.rz.f64 %fd0, %fd1, %fd2;",
            "cvt.rzi.s64.f64 %rd0, %fd1;",
        ] {
            let ptx = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ .reg .f64 %fd<4>; .reg .s64 %rd<2>; {bad} ret; }}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&ptx, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for `{bad}`"
            );
        }

        // Non-f64 kernels omit F64_HELPERS.
        let plain = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry noop() { ret; }\n";
        let tk_plain = ptx::translate_entry_with_opts(plain, Some("noop"), &ptx::TranslateOpts::default()).unwrap();
        assert!(!tk_plain.msl.contains("ptx_f64_add"));

        if crate::metal::device().is_none() {
            return;
        }
        let d = crate::metal::device().unwrap();
        let inputs: [u64; 12] = [
            1.0f64.to_bits(),                                  // 0
            f64::powi(2.0, -30).to_bits(),                     // 1
            f64::powi(2.0, -52).to_bits(),                     // 2
            f64::powi(2.0, -53).to_bits(),                     // 3
            f64::powi(2.0, -54).to_bits(),                     // 4
            2.0f64.to_bits(),                                  // 5
            3.0f64.to_bits(),                                  // 6
            1e-300f64.to_bits(),                               // 7
            1e300f64.to_bits(),                                // 8
            (-0.0f64).to_bits(),                               // 9
            f64::NAN.to_bits(),                                // 10
            (f64::MIN_POSITIVE / 4.0).to_bits(),               // 11 (subnormal)
        ];
        let in_buf = d
            .dev
            .newBufferWithLength_options(inputs.len() * 8, MTLResourceOptions::StorageModeShared)
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                inputs.as_ptr() as *const u8,
                in_buf.contents().as_ptr() as *mut u8,
                inputs.len() * 8,
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*in_buf));

        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_f64(.param .u64 out_ptr, .param .u64 in_ptr) {
    .reg .pred %p<6>;
    .reg .u32 %r<4>;
    .reg .b64 %rd<4>;
    .reg .f64 %fd<16>;
    .reg .f64 %fa<16>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [in_ptr];
    ld.global.u64 %fd0, [%rd1+0];   // 1.0
    ld.global.u64 %fd1, [%rd1+8];   // 2^-30
    ld.global.u64 %fd2, [%rd1+16];  // 2^-52
    ld.global.u64 %fd3, [%rd1+24];  // 2^-53
    ld.global.u64 %fd4, [%rd1+32];  // 2^-54
    ld.global.u64 %fd5, [%rd1+40];  // 2.0
    ld.global.u64 %fd6, [%rd1+48];  // 3.0
    ld.global.u64 %fd7, [%rd1+56];  // 1e-300
    ld.global.u64 %fd8, [%rd1+64];  // 1e300
    ld.global.u64 %fd9, [%rd1+72];  // -0.0
    ld.global.u64 %fd10, [%rd1+80]; // NaN
    ld.global.u64 %fd11, [%rd1+88]; // MIN_POSITIVE / 4

    // 0: 1.0 + 2^-30
    add.rn.f64 %fa0, %fd0, %fd1;
    st.global.u64 [%rd0+0], %fa0;
    // 1: 1.0 + 2^-53 (tie to even -> 1.0)
    add.rn.f64 %fa1, %fd0, %fd3;
    st.global.u64 [%rd0+8], %fa1;
    // 2: (1.0 + 2^-52) + 2^-53 (tie to even -> 1.0 + 2^-51)
    add.rn.f64 %fa2, %fd0, %fd2;
    add.rn.f64 %fa3, %fa2, %fd3;
    st.global.u64 [%rd0+16], %fa3;
    // 3: 1.0 - 2^-54 (tie to even -> 1.0)
    sub.rn.f64 %fa4, %fd0, %fd4;
    st.global.u64 [%rd0+24], %fa4;
    // 4: 1.0 - 2^-53
    sub.rn.f64 %fa5, %fd0, %fd3;
    st.global.u64 [%rd0+32], %fa5;
    // 5: 1.0 / 3.0
    div.rn.f64 %fa6, %fd0, %fd6;
    st.global.u64 [%rd0+40], %fa6;
    // 6: sqrt(2.0)
    sqrt.rn.f64 %fa7, %fd5;
    st.global.u64 [%rd0+48], %fa7;
    // 7: sqrt(MIN_POSITIVE / 4) (subnormal input)
    sqrt.rn.f64 %fa8, %fd11;
    st.global.u64 [%rd0+56], %fa8;
    // 8: sqrt(-0.0) -> -0.0
    sqrt.rn.f64 %fa9, %fd9;
    st.global.u64 [%rd0+64], %fa9;
    // 9: 1.0 / 1e-300 (full f64 exponent range)
    div.rn.f64 %fa10, %fd0, %fd7;
    st.global.u64 [%rd0+72], %fa10;
    // 10: (1.0 + 2^-52) * (1.0 + 2^-52)
    mul.rn.f64 %fa11, %fa2, %fa2;
    st.global.u64 [%rd0+80], %fa11;
    // 11: max(NaN, 1e-300) -> 1e-300
    max.f64 %fa12, %fd10, %fd7;
    st.global.u64 [%rd0+88], %fa12;
    // 12: min(-0.0, 0.0) -> -0.0
    mov.u64 %fa13, 0;
    min.f64 %fa14, %fd9, %fa13;
    st.global.u64 [%rd0+96], %fa14;
    // 13: cvt.rn.f64.s64((1 << 50) + 123)
    mov.u64 %rd2, 1125899906842747;
    cvt.rn.f64.s64 %fa15, %rd2;
    st.global.u64 [%rd0+104], %fa15;
    // 14: comparison bitmask (gt, eq -0/+0, nan, ltu nan) -> 0xf
    setp.gt.f64 %p0, %fa2, %fd0;
    setp.eq.f64 %p1, %fd9, %fa13;
    setp.nan.f64 %p2, %fd10, %fd0;
    setp.ltu.f64 %p3, %fd10, %fd0;
    setp.lt.f64 %p4, %fd10, %fd0;
    selp.u32 %r0, 1, 0, %p0;
    selp.u32 %r1, 2, 0, %p1;
    or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 4, 0, %p2;
    or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 8, 0, %p3;
    or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 16, 0, %p4;
    or.b32 %r0, %r0, %r1;
    cvt.u64.u32 %rd3, %r0;
    st.global.u64 [%rd0+112], %rd3;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_f64", [1, 1, 1], [1, 1, 1], 15 * 8, &in_buf.gpuAddress().to_le_bytes());
        let got: Vec<u64> = out.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
        let one_plus_eps = 1.0f64 + f64::powi(2.0, -52);
        let expected: [(u64, &str); 15] = [
            ((1.0f64 + f64::powi(2.0, -30)).to_bits(), "1 + 2^-30"),
            ((1.0f64 + f64::powi(2.0, -53)).to_bits(), "1 + 2^-53 RNE"),
            ((one_plus_eps + f64::powi(2.0, -53)).to_bits(), "(1+eps) + 2^-53 RNE"),
            ((1.0f64 - f64::powi(2.0, -54)).to_bits(), "1 - 2^-54 RNE"),
            ((1.0f64 - f64::powi(2.0, -53)).to_bits(), "1 - 2^-53"),
            ((1.0f64 / 3.0f64).to_bits(), "1 / 3"),
            (2.0f64.sqrt().to_bits(), "sqrt(2)"),
            ((f64::MIN_POSITIVE / 4.0).sqrt().to_bits(), "sqrt(subnormal)"),
            ((-0.0f64).sqrt().to_bits(), "sqrt(-0)"),
            ((1.0f64 / 1e-300f64).to_bits(), "1 / 1e-300"),
            ((one_plus_eps * one_plus_eps).to_bits(), "(1+eps)^2"),
            (1e-300f64.to_bits(), "max(NaN, 1e-300)"),
            ((-0.0f64).to_bits(), "min(-0, +0)"),
            ((1125899906842747i64 as f64).to_bits(), "cvt s64->f64"),
            (0xf, "f64 cmp bitmask"),
        ];
        for (i, &(exp, label)) in expected.iter().enumerate() {
            assert_eq!(got[i], exp, "f64 {label}: got={:#018x} exp={:#018x}", got[i], exp);
        }
    }

    #[test]
    fn gpu_ptx_cvt_directed_and_dual_setp() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let inputs: [f32; 8] = [
            1.5,                        // 0: exact half
            1.0 + f32::powi(2.0, -12),  // 1: between 1.0h (0x3c00) and 0x3c01
            -(1.0 + f32::powi(2.0, -12)), // 2: between -0x3c01 (0xbc01) and -1.0h (0xbc00)
            100000.0,                   // 3: > half::MAX (0x7bff)
            -100000.0,                  // 4: < -half::MAX (0xfbff)
            1e-10,                      // 5: tiny positive (0x0000 / 0x0001)
            -1e-10,                     // 6: tiny negative (0x8000 / 0x8001)
            -1.5,                       // 7: exact negative half
        ];
        let in_buf = d
            .dev
            .newBufferWithLength_options(inputs.len() * 4, MTLResourceOptions::StorageModeShared)
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                inputs.as_ptr() as *const u8,
                in_buf.contents().as_ptr() as *mut u8,
                inputs.len() * 4,
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*in_buf));

        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_cvt_setp(.param .u64 out_ptr, .param .u64 in_ptr) {
    .reg .pred %p<12>;
    .reg .b16 %rs<16>;
    .reg .u32 %r<8>;
    .reg .f32 %f<10>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [in_ptr];
    ld.global.f32 %f0, [%rd1+0];
    ld.global.f32 %f1, [%rd1+4];
    ld.global.f32 %f2, [%rd1+8];
    ld.global.f32 %f3, [%rd1+12];
    ld.global.f32 %f4, [%rd1+16];
    ld.global.f32 %f5, [%rd1+20];
    ld.global.f32 %f6, [%rd1+24];
    ld.global.f32 %f7, [%rd1+28];

    // Directed float-to-float cvt preserves fractions (unlike rzi/rmi/rpi).
    cvt.rz.f16.f32 %rs0, %f0;   // 1.5 -> 0x3e00
    cvt.rzi.f16.f32 %rs1, %f0;  // 1.5 -> 1.0 (0x3c00)
    cvt.rz.f16.f32 %rs2, %f1;   // 1+2^-12 -> 0x3c00
    cvt.rp.f16.f32 %rs3, %f1;   // 1+2^-12 -> 0x3c01
    cvt.rm.f16.f32 %rs4, %f2;   // -(1+2^-12) -> 0xbc01
    cvt.rz.f16.f32 %rs5, %f2;   // -(1+2^-12) -> 0xbc00
    cvt.rz.f16.f32 %rs6, %f3;   // 100000 -> 0x7bff
    cvt.rp.f16.f32 %rs7, %f3;   // 100000 -> 0x7c00 (+inf)
    cvt.rz.f16.f32 %rs8, %f4;   // -100000 -> 0xfbff
    cvt.rm.f16.f32 %rs9, %f4;   // -100000 -> 0xfc00 (-inf)
    cvt.rp.f16.f32 %rs10, %f5;  // 1e-10 -> 0x0001
    cvt.rm.f16.f32 %rs11, %f6;  // -1e-10 -> 0x8001
    cvt.rz.f16.f32 %rs12, %f6;  // -1e-10 -> 0x8000 (-0.0)
    cvt.rm.f16.f32 %rs13, %f7;  // -1.5 -> 0xbe00
    cvt.rmi.f16.f32 %rs14, %f7; // -1.5 -> -2.0 (0xc000)

    st.global.u16 [%rd0+0], %rs0;
    st.global.u16 [%rd0+2], %rs1;
    st.global.u16 [%rd0+4], %rs2;
    st.global.u16 [%rd0+6], %rs3;
    st.global.u16 [%rd0+8], %rs4;
    st.global.u16 [%rd0+10], %rs5;
    st.global.u16 [%rd0+12], %rs6;
    st.global.u16 [%rd0+14], %rs7;
    st.global.u16 [%rd0+16], %rs8;
    st.global.u16 [%rd0+18], %rs9;
    st.global.u16 [%rd0+20], %rs10;
    st.global.u16 [%rd0+22], %rs11;
    st.global.u16 [%rd0+24], %rs12;
    st.global.u16 [%rd0+26], %rs13;
    st.global.u16 [%rd0+28], %rs14;

    // Same-width cvt.rz.f32.f32 preserves 1.5.
    cvt.rz.f32.f32 %f8, %f0;
    st.global.f32 [%rd0+32], %f8;

    // Dual-destination setp with BoolOp: p = op(t, c), q = op(!t, c).
    setp.eq.u32 %p0, 0, 1; // c_false = false
    setp.eq.u32 %p1, 1, 1; // c_true = true
    setp.eq.and.u32 %p2|%p3, 1, 1, %p0; // (true&&false, false&&false) = (0, 0)
    setp.eq.and.u32 %p4|%p5, 1, 1, %p1; // (true&&true, false&&true)   = (1, 0)
    setp.eq.or.u32  %p6|%p7, 1, 1, %p1; // (true||true, false||true)   = (1, 1)
    setp.eq.or.u32  %p8|%p9, 1, 2, %p0; // (false||false, true||false) = (0, 1)
    mov.u32 %r0, 0;
    selp.u32 %r1, 1, 0, %p2;   or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 2, 0, %p3;   or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 4, 0, %p4;   or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 8, 0, %p5;   or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 16, 0, %p6;  or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 32, 0, %p7;  or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 64, 0, %p8;  or.b32 %r0, %r0, %r1;
    selp.u32 %r1, 128, 0, %p9; or.b32 %r0, %r0, %r1;
    st.global.u32 [%rd0+36], %r0;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_cvt_setp", [1, 1, 1], [1, 1, 1], 40, &in_buf.gpuAddress().to_le_bytes());
        let h: Vec<u16> = out[..30].chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(
            h,
            [
                0x3e00, 0x3c00, 0x3c00, 0x3c01, 0xbc01, 0xbc00, 0x7bff, 0x7c00,
                0xfbff, 0xfc00, 0x0001, 0x8001, 0x8000, 0xbe00, 0xc000,
            ],
            "directed float cvt bits: {h:04x?}"
        );
        let f8 = f32::from_le_bytes(out[32..36].try_into().unwrap());
        assert_eq!(f8, 1.5, "cvt.rz.f32.f32 preserves 1.5");
        let mask = u32::from_le_bytes(out[36..40].try_into().unwrap());
        assert_eq!(mask, 0b1011_0100, "dual setp BoolOp mask: got={mask:#010b}");
    }

    #[test]
    fn gpu_ptx_atom_minmax64_signed_and_return() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        // Sequential signed/unsigned min/max + return values + red.
        let ptx_seq = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_atom64_seq(.param .u64 out_ptr) {
    .reg .u64 %rd<16>;
    .reg .s64 %sd<16>;
    ld.param.u64 %rd0, [out_ptr];
    // cells at [0..32): s_min, s_max, u_min, u_max
    mov.s64 %sd0, 5;
    st.global.s64 [%rd0+0], %sd0;
    mov.s64 %sd0, -5;
    st.global.s64 [%rd0+8], %sd0;
    mov.u64 %rd1, 5;
    st.global.u64 [%rd0+16], %rd1;
    st.global.u64 [%rd0+24], %rd1;

    atom.global.min.s64 %sd1, [%rd0+0], 3;   // old=5, mem=3
    atom.global.min.s64 %sd2, [%rd0+0], -1;  // old=3, mem=-1
    atom.global.min.s64 %sd3, [%rd0+0], 2;   // old=-1, mem=-1
    red.global.min.s64  [%rd0+0], -100;      // mem=-100
    atom.global.max.s64 %sd4, [%rd0+8], -10; // old=-5, mem=-5
    atom.global.max.s64 %sd5, [%rd0+8], 1;   // old=-5, mem=1
    red.global.max.s64  [%rd0+8], 42;        // mem=42
    atom.global.min.u64 %rd2, [%rd0+16], 0xffffffffffffffff; // old=5, mem=5
    atom.global.min.u64 %rd3, [%rd0+16], 3;                  // old=5, mem=3
    atom.global.max.u64 %rd4, [%rd0+24], 0xffffffffffffffff; // old=5, mem=u64::MAX
    atom.global.max.u64 %rd5, [%rd0+24], 10;                 // old=u64::MAX, mem=u64::MAX

    st.global.s64 [%rd0+32], %sd1;
    st.global.s64 [%rd0+40], %sd2;
    st.global.s64 [%rd0+48], %sd3;
    st.global.s64 [%rd0+56], %sd4;
    st.global.s64 [%rd0+64], %sd5;
    st.global.u64 [%rd0+72], %rd2;
    st.global.u64 [%rd0+80], %rd3;
    st.global.u64 [%rd0+88], %rd4;
    st.global.u64 [%rd0+96], %rd5;
    ret;
}
"#;
        let out = run_ptx_buf(ptx_seq, "test_atom64_seq", [1, 1, 1], [1, 1, 1], 104, &[]);
        let u = |i: usize| u64::from_le_bytes(out[i * 8..i * 8 + 8].try_into().unwrap());
        assert_eq!(u(0) as i64, -100, "s_min final");
        assert_eq!(u(1) as i64, 42, "s_max final");
        assert_eq!(u(2), 3, "u_min final");
        assert_eq!(u(3), u64::MAX, "u_max final");
        assert_eq!(u(4) as i64, 5, "s_min old 1");
        assert_eq!(u(5) as i64, 3, "s_min old 2");
        assert_eq!(u(6) as i64, -1, "s_min old 3");
        assert_eq!(u(7) as i64, -5, "s_max old 1");
        assert_eq!(u(8) as i64, -5, "s_max old 2");
        assert_eq!(u(9), 5, "u_min old 1");
        assert_eq!(u(10), 5, "u_min old 2");
        assert_eq!(u(11), 5, "u_max old 1");
        assert_eq!(u(12), u64::MAX, "u_max old 2");

        // Contended 64x64=4096-thread signed min on a single 64-bit cell with
        // paired (hi, lo) words where lo == hi ^ 0xa5a5_5a5a to catch any tearing.
        const GROUPS: u32 = 64;
        const THREADS: u32 = 64;
        const N: usize = (GROUPS * THREADS) as usize;
        let buf = d
            .dev
            .newBufferWithLength_options((N + 1) * 8, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let init_hi: u32 = 0x0001_0000;
        let init_val: u64 = ((init_hi as u64) << 32) | ((init_hi ^ 0xa5a5_5a5a) as u64);
        unsafe {
            std::ptr::write_bytes(buf.contents().as_ptr() as *mut u8, 0, (N + 1) * 8);
            std::ptr::write_unaligned(buf.contents().as_ptr() as *mut u64, init_val);
        }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let ptx_race = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_atom64_race(.param .u64 p) {
    .reg .u32 %r<6>;
    .reg .u64 %rd<6>;
    .reg .s64 %sd<2>;
    ld.param.u64 %rd0, [p];
    mov.u32 %r0, %ctaid.x;
    mov.u32 %r1, %ntid.x;
    mov.u32 %r2, %tid.x;
    mad.lo.u32 %r3, %r0, %r1, %r2;
    // Signed hi in [-2048, +2047], lo = hi ^ 0xa5a55a5a.
    sub.s32 %r4, %r3, 2048;
    xor.b32 %r5, %r4, 0xa5a55a5a;
    cvt.u64.u32 %rd1, %r4;
    shl.b64 %rd1, %rd1, 32;
    cvt.u64.u32 %rd2, %r5;
    or.b64 %rd1, %rd1, %rd2;
    atom.global.min.s64 %sd0, [%rd0], %rd1;
    add.u32 %r3, %r3, 1;
    cvt.u64.u32 %rd3, %r3;
    shl.b64 %rd3, %rd3, 3;
    add.u64 %rd3, %rd0, %rd3;
    st.global.s64 [%rd3], %sd0;
    ret;
}
"#;
        let h = create_shader(ptx_race.as_bytes(), [THREADS, 1, 1], Some("test_atom64_race"), 0).unwrap();
        let q = Queue::new(ListType::Direct, "atom64 race q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        cl.begin(&alloc).unwrap();
        cl.launch_cubin(h, [GROUPS, 1, 1], &buf.gpuAddress().to_le_bytes()).unwrap();
        cl.close().unwrap();
        q.execute_command_lists(&mut [&mut cl]);
        q.wait_idle();
        let ptr = buf.contents().as_ptr() as *const u64;
        let final_v = unsafe { std::ptr::read_unaligned(ptr) };
        let exp_hi = (-2048i32) as u32;
        let exp_v = ((exp_hi as u64) << 32) | ((exp_hi ^ 0xa5a5_5a5a) as u64);
        assert_eq!(final_v, exp_v, "contended s_min final: got={final_v:#018x} exp={exp_v:#018x}");
        let mut saw_init = false;
        for i in 1..=N {
            let v = unsafe { std::ptr::read_unaligned(ptr.add(i)) };
            let hi = (v >> 32) as u32;
            let lo = v as u32;
            assert_eq!(lo, hi ^ 0xa5a5_5a5a, "torn 64-bit old value at thread {}: {v:#018x}", i - 1);
            if v == init_val {
                saw_init = true;
            }
        }
        assert!(saw_init, "at least one contending thread must observe initial value");
        destroy_shader(h);

        // Dead `atom.global.min.s64` destinations drop `need_ret` to `false`
        // so the zero-fence high-word skip fires; live destinations stay `true`.
        let ptx_dead = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_atom64_dead(.param .u64 p) {
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [p];
    atom.global.min.s64 %rd1, [%rd0], 7;
    atom.global.min.s64 %rd2, [%rd0+8], 9;
    st.global.u64 [%rd0+16], %rd2;
    ret;
}
"#;
        let tr = ptx::translate_entry(ptx_dead, Some("test_atom64_dead")).unwrap();
        let body = &tr.msl[tr.msl.find("kernel void").unwrap()..];
        assert!(body.contains("true, false, false, _lane)"), "dead dst should pass need_ret=false:\n{body}");
        assert!(body.contains("true, false, true, _lane)"), "live dst should keep need_ret=true:\n{body}");
    }

    #[test]
    fn gpu_ptx_membar_fence_divergent() {
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_fence(.param .u64 out_ptr) {
    .reg .pred %p<2>;
    .reg .u32 %r<2>;
    .reg .u64 %rd<2>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    setp.eq.u32 %p0, %r0, 0;
    @!%p0 bra skip;
    mov.u32 %r1, 0x12345678;
    st.global.u32 [%rd0], %r1;
    membar.cta;
    membar.gl;
    fence.sc.cta;
    fence.acq_rel.gpu;
skip:
    ret;
}
"#;
        let tk = ptx::translate_entry_with_opts(ptx, Some("test_fence"), &ptx::TranslateOpts::default()).unwrap();
        let body = tk.msl.split_once("kernel void ").expect("kernel void").1;
        assert!(!body.contains("threadgroup_barrier"), "membar/fence must not emit threadgroup_barrier");
        assert_eq!(body.matches("atomic_thread_fence(").count(), 4);
        assert_eq!(body.matches("thread_scope_threadgroup").count(), 2);
        assert_eq!(body.matches("thread_scope_device").count(), 2);
        for bad in ["membar.sys;", "fence.sc.sys;", "fence.sc.cluster;", "fence.proxy.alias;"] {
            let bp = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ {bad} ret; }}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&bp, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad}"
            );
        }
        if crate::metal::device().is_none() {
            return;
        }
        let out = run_ptx_buf(ptx, "test_fence", [1, 1, 1], [32, 1, 1], 4, &[]);
        assert_eq!(u32::from_le_bytes(out.try_into().unwrap()), 0x1234_5678);
    }

    #[test]
    fn gpu_ptx_bar_and_int_sat() {
        for ok in ["bar.sync 0;", "bar.sync.aligned 1;", "bar.cta.sync 0;", "bar.warp.sync 0xffffffff;", "bar.warp.sync -1;"] {
            let p = format!(".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ {ok} ret; }}\n");
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_ok(),
                "expected acceptance for {ok}"
            );
        }
        for bad in [
            "bar.sync 1, 32;",
            "bar.sync.aligned 0, 64;",
            "bar.arrive 0, 32;",
            "bar.red.and.pred %p0, 0, %p1;",
            "bar.warp.sync 0x0000ffff;",
            "bar.warp.sync %r0;",
            "add.sat.u32 %r0, %r1, %r2;",
            "sub.sat.s64 %rd0, %rd1, %rd2;",
            "mul.lo.sat.s32 %r0, %r1, %r2;",
            "mad.lo.sat.s32 %r0, %r1, %r2, %r3;",
            "mad.wide.sat.s32 %rd0, %r1, %r2, %rd3;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{\n  .reg .pred %p<2>; .reg .s32 %r<4>; .reg .s64 %rd<4>;\n  {bad}\n  ret;\n}}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad}"
            );
        }
        if crate::metal::device().is_none() {
            return;
        }
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_sat(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .s32 %r<10>;
    ld.param.u64 %rd0, [out_ptr];
    mov.s32 %r0, 2147483647;
    mov.s32 %r1, -2147483648;
    add.sat.s32 %r2, %r0, 1;      // INT32_MAX
    add.sat.s32 %r3, %r1, -1;     // INT32_MIN
    add.sat.s32 %r4, 10, -3;      // 7
    sub.sat.s32 %r5, %r1, 1;      // INT32_MIN
    sub.sat.s32 %r6, %r0, -1;     // INT32_MAX
    sub.sat.s32 %r7, -10, -3;     // -7
    // (INT32_MAX * INT32_MAX) >> 32 = 0x3fffffff; + INT32_MAX saturates to INT32_MAX.
    mad.hi.sat.s32 %r8, %r0, %r0, %r0;
    st.global.s32 [%rd0+0], %r2;
    st.global.s32 [%rd0+4], %r3;
    st.global.s32 [%rd0+8], %r4;
    st.global.s32 [%rd0+12], %r5;
    st.global.s32 [%rd0+16], %r6;
    st.global.s32 [%rd0+20], %r7;
    st.global.s32 [%rd0+24], %r8;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_sat", [1, 1, 1], [1, 1, 1], 28, &[]);
        let vals: Vec<i32> = out.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(vals, [i32::MAX, i32::MIN, 7, i32::MIN, i32::MAX, -7, i32::MAX]);
    }

    #[test]
    fn gpu_ptx_set_bool_vote_partial_and_cvt_sat() {
        if crate::metal::device().is_none() {
            return;
        }
        // `set` with BoolOp (scalar + f16x2) and integer-to-integer `cvt.sat`.
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_set_cvt(.param .u64 out_ptr) {
    .reg .pred %p<2>;
    .reg .b32 %r<18>;
    .reg .f32 %f<2>;
    .reg .b64 %rd<6>;
    ld.param.u64 %rd0, [out_ptr];
    setp.eq.u32 %p0, 0, 1; // false
    setp.eq.u32 %p1, 1, 1; // true
    set.eq.and.u32.u32 %r0, 1, 1, %p0;   // 0
    set.eq.and.u32.u32 %r1, 1, 1, !%p0;  // 0xffffffff
    set.eq.or.u32.u32  %r2, 1, 2, %p1;   // 0xffffffff
    set.eq.xor.u32.u32 %r3, 1, 1, %p1;   // 0
    set.eq.and.f32.u32 %f0, 1, 1, %p0;   // 0.0
    set.eq.or.f32.u32  %f1, 1, 2, %p1;   // 1.0
    // f16x2: a = (1.0h=0x3c00, 3.0h=0x4200), b = (2.0h=0x4000, 2.0h=0x4000) -> lt = (true, false)
    mov.b32 %r4, 0x42003c00;
    mov.b32 %r5, 0x40004000;
    set.lt.and.f16x2.f16x2 %r6, %r4, %r5, %p0;  // (0.0h, 0.0h) = 0x00000000
    set.lt.and.f16x2.f16x2 %r7, %r4, %r5, %p1;  // (1.0h, 0.0h) = 0x00003c00
    set.lt.or.u32.f16x2    %r8, %r4, %r5, %p1;  // (0xffff, 0xffff) = 0xffffffff
    set.lt.xor.u32.f16x2   %r9, %r4, %r5, %p1;  // (0x0000, 0xffff) = 0xffff0000

    cvt.sat.s8.s32  %r10, 1000;                 // 127
    cvt.sat.s8.s32  %r11, -1000;                // -128 (sign-ext 0xffffff80)
    cvt.sat.u8.s32  %r12, -5;                   // 0
    cvt.sat.u8.s32  %r13, 500;                  // 255
    cvt.sat.u16.u32 %r14, 70000;                // 65535
    cvt.sat.s32.u32 %r15, 0xffffffff;           // 0x7fffffff
    cvt.sat.u32.s32 %r16, -1;                   // 0
    mov.b64 %rd1, -1;
    cvt.sat.u64.s64 %rd2, %rd1;                 // 0
    mov.b64 %rd3, 0xffffffffffffffff;
    cvt.sat.s64.u64 %rd4, %rd3;                 // 0x7fffffffffffffff

    st.global.u32 [%rd0+0], %r0;
    st.global.u32 [%rd0+4], %r1;
    st.global.u32 [%rd0+8], %r2;
    st.global.u32 [%rd0+12], %r3;
    st.global.f32 [%rd0+16], %f0;
    st.global.f32 [%rd0+20], %f1;
    st.global.u32 [%rd0+24], %r6;
    st.global.u32 [%rd0+28], %r7;
    st.global.u32 [%rd0+32], %r8;
    st.global.u32 [%rd0+36], %r9;
    st.global.s32 [%rd0+40], %r10;
    st.global.s32 [%rd0+44], %r11;
    st.global.u32 [%rd0+48], %r12;
    st.global.u32 [%rd0+52], %r13;
    st.global.u32 [%rd0+56], %r14;
    st.global.s32 [%rd0+60], %r15;
    st.global.u32 [%rd0+64], %r16;
    st.global.u64 [%rd0+72], %rd2;
    st.global.s64 [%rd0+80], %rd4;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_set_cvt", [1, 1, 1], [1, 1, 1], 88, &[]);
        let u32_at = |o: usize| u32::from_le_bytes(out[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(out[o..o + 8].try_into().unwrap());
        assert_eq!(u32_at(0), 0);
        assert_eq!(u32_at(4), u32::MAX);
        assert_eq!(u32_at(8), u32::MAX);
        assert_eq!(u32_at(12), 0);
        assert_eq!(f32::from_bits(u32_at(16)), 0.0);
        assert_eq!(f32::from_bits(u32_at(20)), 1.0);
        assert_eq!(u32_at(24), 0x0000_0000);
        assert_eq!(u32_at(28), 0x0000_3c00);
        assert_eq!(u32_at(32), 0xffff_ffff);
        assert_eq!(u32_at(36), 0xffff_0000);
        assert_eq!(u32_at(40) as i32, 127);
        assert_eq!(u32_at(44) as i32, -128);
        assert_eq!(u32_at(48), 0);
        assert_eq!(u32_at(52), 255);
        assert_eq!(u32_at(56), 65535);
        assert_eq!(u32_at(60) as i32, i32::MAX);
        assert_eq!(u32_at(64), 0);
        assert_eq!(u64_at(72), 0);
        assert_eq!(u64_at(80) as i64, i64::MAX);

        // Partial 16-thread warp voting with 0xffffffff mask + early-exit lanes >= 8.
        let ptx_vote = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_vote(.param .u64 out_ptr) {
    .reg .pred %p<10>;
    .reg .u32 %r<8>;
    .reg .u64 %rd<2>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    setp.lt.u32 %p0, %r0, 16; // all true for 16 active lanes
    setp.lt.u32 %p1, %r0, 4;  // mixed
    setp.gt.u32 %p2, %r0, 99; // all false
    vote.sync.all.pred %p3, %p0, 0xffffffff;
    vote.sync.uni.pred %p4, %p0, 0xffffffff;
    vote.sync.all.pred %p5, %p1, 0xffffffff;
    vote.sync.uni.pred %p6, %p1, 0xffffffff;
    vote.sync.uni.pred %p7, %p2, 0xffffffff;
    vote.sync.ballot.b32 %r1, %p0, 0xffffffff;
    setp.ge.u32 %p8, %r0, 8;
    @%p8 bra exit_early;
    setp.lt.u32 %p9, %r0, 8;  // all true for remaining lanes 0..8
    vote.sync.all.pred %p8, %p9, 0xffffffff;
    vote.sync.ballot.b32 %r2, %p9, 0xffffffff;
    setp.ne.u32 %p9, %r0, 0;
    @%p9 bra exit_early;
    mov.u32 %r3, 0;
    selp.u32 %r4, 1, 0, %p3;  or.b32 %r3, %r3, %r4;
    selp.u32 %r4, 2, 0, %p4;  or.b32 %r3, %r3, %r4;
    selp.u32 %r4, 4, 0, %p5;  or.b32 %r3, %r3, %r4;
    selp.u32 %r4, 8, 0, %p6;  or.b32 %r3, %r3, %r4;
    selp.u32 %r4, 16, 0, %p7; or.b32 %r3, %r3, %r4;
    selp.u32 %r4, 32, 0, %p8; or.b32 %r3, %r3, %r4;
    st.global.u32 [%rd0+0], %r3;
    st.global.u32 [%rd0+4], %r1;
    st.global.u32 [%rd0+8], %r2;
exit_early:
    ret;
}
"#;
        let vout = run_ptx_buf(ptx_vote, "test_vote", [1, 1, 1], [16, 1, 1], 12, &[]);
        let flags = u32::from_le_bytes(vout[0..4].try_into().unwrap());
        let b16 = u32::from_le_bytes(vout[4..8].try_into().unwrap());
        let b8 = u32::from_le_bytes(vout[8..12].try_into().unwrap());
        assert_eq!(flags, 0b11_0011, "partial warp vote flags: {flags:#08b}");
        assert_eq!(b16, 0x0000_ffff);
        assert_eq!(b8, 0x0000_00ff);
    }

    #[test]
    fn gpu_ptx_fp8_f32_and_directed_rounding_guards() {
        for bad in [
            "cvt.rp.f32.u32 %f0, %r0;",
            "cvt.rz.f32.s32 %f0, %r0;",
            "cvt.rm.f32.u64 %f0, %rd0;",
            "cvt.rp.f16.u16 %rs0, %rs1;",
            "cvt.rni.f64.f64 %fd0, %fd1;",
            "cvt.rzi.f64.f32 %fd0, %f0;",
            "cvt.rz.f16x2.f32 %r0, %f0, %f1;",
            "cvt.rz.satfinite.e4m3x2.f32 %rs0, %f0, %f1;",
            "div.rp.f32 %f0, %f1, %f2;",
            "fma.rz.f32 %f0, %f1, %f2, %f3;",
            "rcp.rm.f32 %f0, %f1;",
            "sqrt.rp.f32 %f0, %f1;",
            "add.rp.f16 %rs0, %rs1, %rs0;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{\n  .reg .b16 %rs<2>; .reg .u32 %r<2>; .reg .u64 %rd<2>; .reg .f32 %f<4>; .reg .f64 %fd<2>;\n  {bad}\n  ret;\n}}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad}"
            );
        }
        // Exact int-to-float directed rounding still succeeds (u16 fits in f32's 24-bit mantissa),
        // and global/to.global `cvta` are accepted while non-global spaces are rejected.
        let ok_p = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .reg .u16 %rs0; .reg .f32 %f0; .reg .u64 %rd<2>; cvt.rp.f32.u16 %f0, %rs0; cvta.global.u64 %rd1, %rd0; cvta.to.global.u64 %rd0, %rd1; ret; }\n";
        assert!(ptx::translate_entry_with_opts(ok_p, Some("e"), &ptx::TranslateOpts::default()).is_ok());
        for bad_cvta in [
            "cvta.shared.u64 %rd0, s;",
            "cvta.to.shared.u32 %r0, %rd0;",
            "cvta.local.u64 %rd0, %rd1;",
            "cvta.const.u64 %rd0, %rd1;",
            "cvta.param.u64 %rd0, %rd1;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ .shared .b8 s[16]; .reg .u32 %r<2>; .reg .u64 %rd<2>; {bad_cvta} ret; }}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad_cvta}"
            );
        }
        // Unreferenced module-scope `.global` declarations (e.g. dead nvcc constants) remain
        // harmless, and a local/param/shared symbol of the same name shadows them. Initialized
        // read-only `.global` arrays are backed by a resident device buffer (`ro_globals_va`,
        // not `_cmem`), while uninitialized, `.func`-referenced, or writable/escaped `.global`
        // variables are rejected cleanly.
        let ok_global_unused = ".version 8.3\n.target sm_89\n.address_size 64\n.global .u32 unused_g = 5;\n.global .u32 shadowed = 7;\n.visible .entry e(.param .u64 shadowed) { .reg .u64 %rd0; ld.param.u64 %rd0, [shadowed]; ret; }\n";
        assert!(ptx::translate_entry_with_opts(ok_global_unused, Some("e"), &ptx::TranslateOpts::default()).is_ok());
        for bad_global in [
            "atom.global.add.u32 %r0, [counter], 1;",
            "red.global.add.u32 [counter], 1;",
            "st.global.u32 [counter], %r0;",
            "st.global.u32 [counter+4], %r0;",
            "cp.async.ca.shared.global [s], [counter], 4;",
            "ld.global.u32 %r0, [uninit_counter];",
            "ld.u32 %r0, [uninit_counter];",
            "mov.u64 %rd0, uninit_counter;",
            "mov.u64 %rd0, uninit_counter+4;",
            "cvta.to.global.u64 %rd0, uninit_counter;",
            "st.global.u32 [c_lut], %r0;",
            "atom.global.add.u32 %r0, [c_lut], 1;",
            "red.global.add.u32 [c_lut], 1;",
            "cvta.global.u64 %rd0, c_lut;",
            "cp.async.ca.shared.global [s], [c_lut], 4;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.global .align 4 .u32 counter[2] = {{ 5, 6 }};\n.global .align 4 .u32 uninit_counter[2];\n.const .align 4 .u32 c_lut[2] = {{ 1, 2 }};\n.visible .entry e() {{ .shared .align 4 .b8 s[16]; .reg .u32 %r<2>; .reg .u64 %rd<2>; {bad_global} ret; }}\n"
            );
            let err = ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default())
                .expect_err(&format!("expected rejection for {bad_global}"));
            if bad_global.contains("counter") {
                assert!(
                    err.contains(".global"),
                    "expected .global diagnostic for {bad_global}, got: {err}"
                );
            }
        }
        let ok_ro_global = ".version 8.3\n.target sm_89\n.address_size 64\n.global .align 4 .u32 counter[2] = { 5, 6 };\n.visible .entry e() { .reg .u32 %r0; ld.global.u32 %r0, [counter]; ret; }\n";
        let tk_ro = ptx::translate_entry_with_opts(ok_ro_global, Some("e"), &ptx::TranslateOpts::default()).unwrap();
        assert!(tk_ro.uses_smem_info);
        assert_eq!(tk_ro.ro_global_bytes, [5, 0, 0, 0, 6, 0, 0, 0]);
        let bad_global_in_func = ".version 8.3\n.target sm_89\n.address_size 64\n.global .u32 counter = 5;\n.func bump() { .reg .u32 %r0; atom.global.add.u32 %r0, [counter], 1; ret; }\n.visible .entry e() { call bump; ret; }\n";
        assert!(ptx::translate_entry_with_opts(bad_global_in_func, Some("e"), &ptx::TranslateOpts::default()).is_err());

        if crate::metal::device().is_none() {
            return;
        }
        // Direct f32 -> E4M3FN without double rounding:
        // 0x3f880347 (~1.06260002) > 1.0625 midpoint -> rounds directly to 1.125 (0x39), NOT 1.0 (0x38).
        // 0x3f880000 (exact 1.0625) -> ties to even -> 1.0 (0x38).
        // 0x3a800001 (just above 2^-10) -> 2^-9 (0x01); 0x3a800000 (exact 2^-10) -> 0x00.
        // 0x3f7fffff (just below 1.0) -> 0x38; 0x43e80000 (464.0) -> 0x7e (448.0); -2.0 with relu -> 0x00.
        let ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_fp8(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .f32 %f<8>;
    .reg .b16 %rs<4>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0f3f880347; // a -> hi byte (0x39)
    mov.f32 %f1, 0f3f880000; // b -> lo byte (0x38)
    mov.f32 %f2, 0f3a800001; // hi (0x01)
    mov.f32 %f3, 0f3a800000; // lo (0x00)
    mov.f32 %f4, 0f43e80000; // hi (0x7e, 464 -> 448)
    mov.f32 %f5, 0f7f800000; // lo (0x7e, +inf -> 448)
    mov.f32 %f6, 0fc0000000; // hi (-2.0 -> 0x00 with relu)
    mov.f32 %f7, 0f7fc00000; // lo (NaN -> 0x7f)
    cvt.rn.satfinite.e4m3x2.f32 %rs0, %f0, %f1;
    cvt.rn.satfinite.e4m3x2.f32 %rs1, %f2, %f3;
    cvt.rn.satfinite.e4m3x2.f32 %rs2, %f4, %f5;
    cvt.rn.relu.satfinite.e4m3x2.f32 %rs3, %f6, %f7;
    st.global.u16 [%rd0+0], %rs0;
    st.global.u16 [%rd0+2], %rs1;
    st.global.u16 [%rd0+4], %rs2;
    st.global.u16 [%rd0+6], %rs3;
    ret;
}
"#;
        let out = run_ptx_buf(ptx, "test_fp8", [1, 1, 1], [1, 1, 1], 8, &[]);
        let u16_at = |o: usize| u16::from_le_bytes(out[o..o + 2].try_into().unwrap());
        assert_eq!(u16_at(0), 0x3938, "avoid double rounding at 1.0626");
        assert_eq!(u16_at(2), 0x0100, "subnormal boundary 2^-10");
        assert_eq!(u16_at(4), 0x7e7e, "satfinite max and +inf");
        assert_eq!(u16_at(6), 0x007f, "relu negative and NaN");

        // Exact directed f32 add/sub/mul.
        let ptx_dir = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_f32_dir(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .f32 %f<18>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0f3f800000; // 1.0
    mov.f32 %f1, 0f33000000; // 2^-25
    mov.f32 %f2, 0f7f7fffff; // FLT_MAX
    mov.f32 %f3, 0f00000001; // min subnormal 2^-149
    mov.f32 %f4, 0f3f800001; // 1.0 + 2^-23
    mov.f32 %f5, 0f00000000; // +0.0
    mov.f32 %f6, 0fbf800000; // -1.0
    add.rp.f32 %f7, %f0, %f1;   // 1.0 + 2^-25 -> 0x3f800001
    add.rz.f32 %f8, %f0, %f1;   // 1.0 + 2^-25 -> 0x3f800000
    sub.rm.f32 %f9, %f0, %f1;   // 1.0 - 2^-25 -> 0x3f7fffff
    sub.rp.f32 %f10, %f0, %f1;  // 1.0 - 2^-25 -> 0x3f800000
    add.rz.f32 %f11, %f2, %f2;  // FLT_MAX + FLT_MAX -> FLT_MAX
    add.rp.f32 %f12, %f2, %f2;  // FLT_MAX + FLT_MAX -> +inf
    add.rm.f32 %f13, %f0, %f6;  // 1.0 + (-1.0) -> -0.0
    add.rm.f32 %f14, %f5, %f5;  // (+0.0) + (+0.0) -> +0.0
    mul.rp.f32 %f15, %f3, %f4;  // 2^-149 * (1 + 2^-23) -> 2 * 2^-149 (0x2)
    mul.rz.f32 %f16, %f4, %f4;  // (1 + 2^-23)^2 = 1 + 2^-22 + 2^-46 -> 0x3f800002
    mul.rp.f32 %f17, %f4, %f4;  // (1 + 2^-23)^2 -> 0x3f800003
    st.global.f32 [%rd0+0], %f7;
    st.global.f32 [%rd0+4], %f8;
    st.global.f32 [%rd0+8], %f9;
    st.global.f32 [%rd0+12], %f10;
    st.global.f32 [%rd0+16], %f11;
    st.global.f32 [%rd0+20], %f12;
    st.global.f32 [%rd0+24], %f13;
    st.global.f32 [%rd0+28], %f14;
    st.global.f32 [%rd0+32], %f15;
    st.global.f32 [%rd0+36], %f16;
    st.global.f32 [%rd0+40], %f17;
    ret;
}
"#;
        let dout = run_ptx_buf(ptx_dir, "test_f32_dir", [1, 1, 1], [1, 1, 1], 44, &[]);
        let d: Vec<u32> = dout.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(
            d,
            [
                0x3f80_0001, 0x3f80_0000, 0x3f7f_ffff, 0x3f80_0000,
                0x7f7f_ffff, 0x7f80_0000, 0x8000_0000, 0x0000_0000,
                0x0000_0002, 0x3f80_0002, 0x3f80_0003,
            ],
            "directed f32 bits: {d:08x?}"
        );

        // Float-to-integer boundary values: 2147483520.0f and 4294967040.0f are exact in-range ints;
        // 2^31 and 2^32 clamp to INT32_MAX / UINT32_MAX; s64/u64 clamp at +/-2^63 and 2^64.
        let ptx_f2i = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_f2i(.param .u64 out_ptr) {
    .reg .u64 %rd<6>;
    .reg .s64 %sd<4>;
    .reg .s32 %r<4>;
    .reg .u32 %u<4>;
    .reg .f32 %f<10>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0f4effffff; // 2147483520.0f (max f32 < 2^31)
    mov.f32 %f1, 0f4f000000; // 2147483648.0f (2^31)
    mov.f32 %f2, 0fcf000000; // -2147483648.0f (-2^31)
    mov.f32 %f3, 0f4f7fffff; // 4294967040.0f (max f32 < 2^32)
    mov.f32 %f4, 0f4f800000; // 4294967296.0f (2^32)
    mov.f32 %f5, 0f7fc00000; // NaN
    mov.f32 %f6, 0f5f000000; // 2^63
    mov.f32 %f7, 0fdf000000; // -2^63
    mov.f32 %f8, 0f5f800000; // 2^64
    mov.f32 %f9, 0f5effffff; // 2^63 - 2^39 (max f32 < 2^63)
    cvt.rzi.s32.f32 %r0, %f0;
    cvt.rzi.s32.f32 %r1, %f1;
    cvt.rzi.s32.f32 %r2, %f2;
    cvt.rzi.s32.f32 %r3, %f5;
    cvt.rzi.u32.f32 %u0, %f3;
    cvt.rzi.u32.f32 %u1, %f4;
    cvt.rzi.s64.f32 %sd0, %f6;
    cvt.rzi.s64.f32 %sd1, %f7;
    cvt.rzi.s64.f32 %sd2, %f9;
    cvt.rzi.s64.f32 %sd3, %f5;
    cvt.rzi.u64.f32 %rd1, %f8;
    st.global.s32 [%rd0+0], %r0;
    st.global.s32 [%rd0+4], %r1;
    st.global.s32 [%rd0+8], %r2;
    st.global.s32 [%rd0+12], %r3;
    st.global.u32 [%rd0+16], %u0;
    st.global.u32 [%rd0+20], %u1;
    st.global.s64 [%rd0+24], %sd0;
    st.global.s64 [%rd0+32], %sd1;
    st.global.s64 [%rd0+40], %sd2;
    st.global.s64 [%rd0+48], %sd3;
    st.global.u64 [%rd0+56], %rd1;
    ret;
}
"#;
        let fout = run_ptx_buf(ptx_f2i, "test_f2i", [1, 1, 1], [1, 1, 1], 64, &[]);
        let u32_at = |o: usize| u32::from_le_bytes(fout[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(fout[o..o + 8].try_into().unwrap());
        assert_eq!(u32_at(0) as i32, 2_147_483_520);
        assert_eq!(u32_at(4) as i32, i32::MAX);
        assert_eq!(u32_at(8) as i32, i32::MIN);
        assert_eq!(u32_at(12) as i32, 0);
        assert_eq!(u32_at(16), 4_294_967_040);
        assert_eq!(u32_at(20), u32::MAX);
        assert_eq!(u64_at(24) as i64, i64::MAX);
        assert_eq!(u64_at(32) as i64, i64::MIN);
        assert_eq!(u64_at(40) as i64, 0x7fff_ff80_0000_0000u64 as i64);
        assert_eq!(u64_at(48) as i64, 0);
        assert_eq!(u64_at(56), u64::MAX);

        // `prmt.b32.b4e` across all 4 selectors + `ld/st.volatile.global`.
        let ptx_prmt = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_prmt_vol(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .b32 %r<8>;
    ld.param.u64 %rd0, [out_ptr];
    mov.b32 %r0, 0x03020100;
    mov.b32 %r1, 0x07060504;
    prmt.b32.b4e %r2, %r0, %r1, 0; // 0x05060700
    prmt.b32.b4e %r3, %r0, %r1, 1; // 0x06070001
    prmt.b32.b4e %r4, %r0, %r1, 2; // 0x07000102
    prmt.b32.b4e %r5, %r0, %r1, 3; // 0x00010203
    st.volatile.global.u32 [%rd0+0], %r2;
    ld.volatile.global.u32 %r6, [%rd0+0];
    st.global.u32 [%rd0+4], %r3;
    st.global.u32 [%rd0+8], %r4;
    st.global.u32 [%rd0+12], %r5;
    st.global.u32 [%rd0+16], %r6;
    ret;
}
"#;
        let tk_pv = ptx::translate_entry_with_opts(ptx_prmt, Some("test_prmt_vol"), &ptx::TranslateOpts::default()).unwrap();
        let body_pv = tk_pv.msl.split_once("kernel void ").expect("kernel void").1;
        assert!(body_pv.contains("*(volatile device uint32_t*)"), "missing volatile global store");
        assert!(body_pv.contains("*(volatile device const uint32_t*)"), "missing volatile global load");
        let pout = run_ptx_buf(ptx_prmt, "test_prmt_vol", [1, 1, 1], [1, 1, 1], 20, &[]);
        let pv: Vec<u32> = pout.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(pv, [0x0506_0700, 0x0607_0001, 0x0700_0102, 0x0001_0203, 0x0506_0700]);

        // `.relu` on cvt/fma (clamping negatives and -0.0 to +0.0, preserving NaN),
        // `ld.acquire` / `st.release`, and strict modifier allowlist rejections.
        for bad_mod in [
            "min.xorsign.abs.f32 %f0, %f1, %f2;",
            "max.xorsign.abs.f32 %f0, %f1, %f2;",
            "min.NaN.f32 %f0, %f1, %f2;",
            "cvt.rn.sat.relu.f16x2.f32 %r0, %f0, %f1;",
            "cvt.rn.relu.s32.f32 %r0, %f0;",
            "add.rn.bogus.f32 %f0, %f1, %f2;",
            "ld.release.gpu.global.u32 %r0, [%rd0];",
            "st.acquire.gpu.global.u32 [%rd0], %r0;",
            "ld.acquire.sys.global.u32 %r0, [%rd0];",
            "ld.acquire.global.u32 %r0, [%rd0];",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{\n  .reg .b32 %r<2>; .reg .u64 %rd<2>; .reg .f32 %f<3>;\n  {bad_mod}\n  ret;\n}}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad_mod}"
            );
        }
        let ptx_relu = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_relu_ord(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .b16 %rs<4>;
    .reg .b32 %r<6>;
    .reg .f32 %f<6>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0fbf800000; // -1.0
    mov.f32 %f1, 0f80000000; // -0.0
    mov.f32 %f2, 0f40000000; // +2.0
    mov.f32 %f3, 0f7fc00000; // NaN
    cvt.rn.relu.f16x2.f32 %r0, %f0, %f1; // (+0.0h, +0.0h) = 0x00000000
    cvt.rn.relu.f16x2.f32 %r1, %f2, %f0; // lo=+0.0h, hi=+2.0h = 0x40000000
    cvt.rn.relu.f16.f32 %rs0, %f0;       // +0.0h = 0x0000
    cvt.rn.relu.f16.f32 %rs1, %f3;       // NaN (exp=0x1f, mant!=0)
    // fma.rn.f16x2.relu: (1.0h, 1.0h) * (-2.0h, 3.0h) + (0.0h, 0.0h) -> (0.0h, 3.0h) = 0x42000000
    mov.b32 %r2, 0x3c003c00;
    mov.b32 %r3, 0x4200c000;
    mov.b32 %r4, 0x00000000;
    fma.rn.f16x2.relu %r5, %r2, %r3, %r4;
    st.release.cta.global.u32 [%rd0+0], %r0;
    ld.acquire.gpu.global.u32 %r4, [%rd0+0];
    st.global.u32 [%rd0+4], %r1;
    st.global.u16 [%rd0+8], %rs0;
    st.global.u16 [%rd0+10], %rs1;
    st.global.u32 [%rd0+12], %r5;
    st.global.u32 [%rd0+16], %r4;
    ret;
}
"#;
        let tk_ro = ptx::translate_entry_with_opts(ptx_relu, Some("test_relu_ord"), &ptx::TranslateOpts::default()).unwrap();
        let body_ro = tk_ro.msl.split_once("kernel void ").expect("kernel void").1;
        assert!(body_ro.contains("thread_scope_threadgroup"), "missing release cta fence");
        assert!(body_ro.contains("thread_scope_device"), "missing acquire gpu fence");
        let rout = run_ptx_buf(ptx_relu, "test_relu_ord", [1, 1, 1], [1, 1, 1], 20, &[]);
        let ru32 = |o: usize| u32::from_le_bytes(rout[o..o + 4].try_into().unwrap());
        let ru16 = |o: usize| u16::from_le_bytes(rout[o..o + 2].try_into().unwrap());
        assert_eq!(ru32(0), 0x0000_0000);
        assert_eq!(ru32(4), 0x4000_0000);
        assert_eq!(ru16(8), 0x0000);
        assert!((ru16(10) & 0x7c00) == 0x7c00 && (ru16(10) & 0x03ff) != 0, "relu must preserve NaN: {:#06x}", ru16(10));
        assert_eq!(ru32(12), 0x4200_0000);
        assert_eq!(ru32(16), 0x0000_0000);

        // `.ftz` on setp/set/arith/unary/cvt (sign-preserving flush of subnormals; preserves normals).
        for bad_ftz in [
            "setp.eq.ftz.f64 %p0, %fd0, %fd1;",
            "add.ftz.s32 %r0, %r1, %r0;",
            "cvt.ftz.s32.u32 %r0, %r1;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ .reg .pred %p0; .reg .b32 %r<2>; .reg .f64 %fd<2>; {bad_ftz} ret; }}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad_ftz}"
            );
        }
        let ptx_ftz = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_ftz(.param .u64 out_ptr) {
    .reg .pred %p<2>;
    .reg .u64 %rd<2>;
    .reg .b32 %r<4>;
    .reg .f32 %f<8>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0f00000001; // +2^-149 (subnormal)
    mov.f32 %f1, 0f80000001; // -2^-149 (negative subnormal)
    mov.f32 %f2, 0f00000000; // +0.0
    mov.f32 %f3, 0f00800000; // +2^-126 (smallest normal)
    mov.f32 %f4, 0f3f000000; // 0.5
    setp.eq.ftz.f32 %p0, %f0, %f2;    // true (flushed)
    selp.u32 %r0, 1, 0, %p0;
    set.eq.ftz.u32.f32 %r1, %f1, %f2; // 0xffffffff (flushed -0.0 == +0.0)
    setp.eq.ftz.f32 %p1, %f3, %f2;    // false (normal preserved)
    selp.u32 %r2, 1, 0, %p1;
    add.ftz.f32 %f5, %f1, %f1;        // -0.0 (0x80000000)
    mul.ftz.f32 %f6, %f3, %f4;        // 2^-127 subnormal result -> +0.0
    cvt.ftz.f32.f32 %f7, %f1;         // -0.0 (0x80000000)
    st.global.u32 [%rd0+0], %r0;
    st.global.u32 [%rd0+4], %r1;
    st.global.u32 [%rd0+8], %r2;
    st.global.f32 [%rd0+12], %f5;
    st.global.f32 [%rd0+16], %f6;
    st.global.f32 [%rd0+20], %f7;
    ret;
}
"#;
        let ftz_out = run_ptx_buf(ptx_ftz, "test_ftz", [1, 1, 1], [1, 1, 1], 24, &[]);
        let fv: Vec<u32> = ftz_out.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(fv, [1, u32::MAX, 0, 0x8000_0000, 0x0000_0000, 0x8000_0000]);

        // `cp.async` with 4th operand as `ignore-src` predicate (false -> copy, true -> zero-fill
        // without dereferencing null src) vs integer `src-size`.
        let ptx_cp = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_cp_pred(.param .u64 out_ptr) {
    .shared .align 16 .b8 s[48];
    .reg .pred %p<2>;
    .reg .u64 %rd<3>;
    .reg .u32 %r<8>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, 0x11223344;
    mov.u32 %r1, 0x55667788;
    mov.u32 %r2, 0x99aabbcc;
    mov.u32 %r3, 0xddeeff00;
    st.global.u32 [%rd0+0], %r0;
    st.global.u32 [%rd0+4], %r1;
    st.global.u32 [%rd0+8], %r2;
    st.global.u32 [%rd0+12], %r3;
    // Pre-fill slot 1 in shared memory with sentinel to verify true `ignore-src` zeroes it.
    st.shared.u32 [s+16], %r0;
    st.shared.u32 [s+20], %r1;
    st.shared.u32 [s+24], %r2;
    st.shared.u32 [s+28], %r3;
    st.shared.u32 [s+32], %r0;
    st.shared.u32 [s+36], %r1;
    setp.eq.u32 %p0, 0, 1; // false -> copy full 16B
    setp.eq.u32 %p1, 1, 1; // true  -> zero-fill, do NOT read %rd1 (null)
    mov.u64 %rd1, 0;
    cp.async.ca.shared.global [s+0],  [%rd0], 16, %p0;
    cp.async.ca.shared.global [s+16], [%rd1], 16, %p1;
    mov.u32 %r4, 4;
    cp.async.ca.shared.global [s+32], [%rd0], 8, %r4; // src-size=4 -> first 4B copied, next 4B zeroed
    cp.async.commit_group;
    cp.async.wait_all;
    ld.shared.u32 %r5, [s+0];  st.global.u32 [%rd0+16], %r5;
    ld.shared.u32 %r5, [s+12]; st.global.u32 [%rd0+20], %r5;
    ld.shared.u32 %r5, [s+16]; st.global.u32 [%rd0+24], %r5;
    ld.shared.u32 %r5, [s+28]; st.global.u32 [%rd0+28], %r5;
    ld.shared.u32 %r5, [s+32]; st.global.u32 [%rd0+32], %r5;
    ld.shared.u32 %r5, [s+36]; st.global.u32 [%rd0+36], %r5;
    ret;
}
"#;
        let cp_out = run_ptx_buf(ptx_cp, "test_cp_pred", [1, 1, 1], [1, 1, 1], 40, &[]);
        let cv: Vec<u32> = cp_out[16..40].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(cv, [0x1122_3344, 0xddee_ff00, 0, 0, 0x1122_3344, 0]);

        // Reject narrower/unmapped `suld` forms whose binary layout `texture2d<float>` cannot preserve.
        for bad_suld in [
            "suld.b.2d.v4.b16.zero {%rs0, %rs1, %rs2, %rs3}, [%rd0, {%r0, %r1}];",
            "suld.b.2d.v4.b8.zero  {%rs0, %rs1, %rs2, %rs3}, [%rd0, {%r0, %r1}];",
            "suld.b.2d.v4.b32.trap {%r0, %r1, %r2, %r3}, [%rd0, {%r0, %r1}];",
            "suld.p.2d.v4.u32.zero {%r0, %r1, %r2, %r3}, [%rd0, {%r0, %r1}];",
            "sust.p.2d.v4.b32.clamp.zero [%rd0, {%r0, %r1}], {%r0, %r1, %r2, %r3};",
            "sust.b.2d.b32.clamp   [%rd0, {%r0, %r1}], %r0;",
        ] {
            let p = format!(
                ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ .reg .b16 %rs<4>; .reg .b32 %r<4>; .reg .u64 %rd0; {bad_suld} ret; }}\n"
            );
            assert!(
                ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(),
                "expected rejection for {bad_suld}"
            );
        }
        let sust_clamp = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .reg .b32 %r<4>; .reg .u64 %rd0; sust.p.2d.v4.b32.clamp [%rd0, {%r0, %r1}], {%r0, %r1, %r2, %r3}; ret; }\n";
        let tk_sc = ptx::translate_entry_with_opts(sust_clamp, Some("e"), &ptx::TranslateOpts::default()).unwrap();
        assert!(tk_sc.msl.split_once("kernel void ").unwrap().1.contains(", true);"));
        let sust_zero = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .reg .b32 %r<4>; .reg .u64 %rd0; sust.p.2d.v4.b32.zero [%rd0, {%r0, %r1}], {%r0, %r1, %r2, %r3}; ret; }\n";
        let tk_sz = ptx::translate_entry_with_opts(sust_zero, Some("e"), &ptx::TranslateOpts::default()).unwrap();
        assert!(tk_sz.msl.split_once("kernel void ").unwrap().1.contains("(void)ptx_sust_2d("));
        let sust_trap = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .reg .b32 %r<4>; .reg .u64 %rd0; sust.p.2d.v4.b32.trap [%rd0, {%r0, %r1}], {%r0, %r1, %r2, %r3}; ret; }\n";
        let tk_st = ptx::translate_entry_with_opts(sust_trap, Some("e"), &ptx::TranslateOpts::default()).unwrap();
        assert!(tk_st.msl.split_once("kernel void ").unwrap().1.contains("if (!ptx_sust_2d("));

        // `tex.base` applies optional integer offset; unsupported extra `tex`/`tld4` operands are rejected.
        let tex_off = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .reg .b32 %r<4>; .reg .u64 %rd0; tex.base.2d.v4.f32.s32 {%r0,%r1,%r2,%r3}, [%rd0, {0, 0}], {1, -2}; ret; }\n";
        let tk_to = ptx::translate_entry_with_opts(tex_off, Some("e"), &ptx::TranslateOpts::default()).unwrap();
        let body_to = tk_to.msl.split_once("kernel void ").unwrap().1;
        assert!(
            body_to.contains("ptx_tex_base_2d(")
                && body_to.contains("int32_t(1u)")
                && (body_to.contains("-2") || body_to.contains("4294967294u")),
            "body: {body_to}"
        );
        for bad_tex in [
            "tex.2d.v4.f32.f32 {%r0,%r1,%r2,%r3}, [%rd0, {%f0,%f1}], {1, 0};",
            "tex.level.2d.v4.f32.f32 {%r0,%r1,%r2,%r3}, [%rd0, {%f0,%f1}], %f0, {1, 0};",
            "tld4.r.2d.v4.f32.f32 {%r0,%r1,%r2,%r3}, [%rd0, {%f0,%f1}], {1, 0};",
        ] {
            let p = format!(".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() {{ .reg .b32 %r<4>; .reg .f32 %f<2>; .reg .u64 %rd0; {bad_tex} ret; }}\n");
            assert!(ptx::translate_entry_with_opts(&p, Some("e"), &ptx::TranslateOpts::default()).is_err(), "expected rejection for {bad_tex}");
        }

        // Numerically stable `__nv_log1pf`, `__nv_expm1f`, and `__nv_hypotf`.
        let ptx_ld = r#"
.version 8.3
.target sm_89
.address_size 64
.extern .func (.param .f32 r) __nv_log1pf(.param .f32 a);
.extern .func (.param .f32 r) __nv_expm1f(.param .f32 a);
.extern .func (.param .f32 r) __nv_hypotf(.param .f32 a, .param .f32 b);
.visible .entry test_nv_math(.param .u64 out_ptr) {
    .reg .u64 %rd<2>;
    .reg .f32 %f<8>;
    ld.param.u64 %rd0, [out_ptr];
    mov.f32 %f0, 0f33000000; // 2^-25
    mov.f32 %f1, 0f80000000; // -0.0
    mov.f32 %f2, 0fbf800000; // -1.0
    mov.f32 %f3, 0f71c00000; // exact 3 * 2^99
    mov.f32 %f4, 0f72000000; // exact 4 * 2^99
    { .param .f32 pa; .param .f32 pr; st.param.f32 [pa], %f0; call (pr), __nv_log1pf, (pa); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+0], %f5; }
    { .param .f32 pa; .param .f32 pr; st.param.f32 [pa], %f0; call (pr), __nv_expm1f, (pa); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+4], %f5; }
    { .param .f32 pa; .param .f32 pr; st.param.f32 [pa], %f1; call (pr), __nv_log1pf, (pa); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+8], %f5; }
    { .param .f32 pa; .param .f32 pr; st.param.f32 [pa], %f1; call (pr), __nv_expm1f, (pa); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+12], %f5; }
    { .param .f32 pa; .param .f32 pr; st.param.f32 [pa], %f2; call (pr), __nv_log1pf, (pa); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+16], %f5; }
    { .param .f32 pa; .param .f32 pb; .param .f32 pr; st.param.f32 [pa], %f3; st.param.f32 [pb], %f4; call (pr), __nv_hypotf, (pa, pb); ld.param.f32 %f5, [pr]; st.global.f32 [%rd0+20], %f5; }
    ret;
}
"#;
        let lout = run_ptx_buf(ptx_ld, "test_nv_math", [1, 1, 1], [1, 1, 1], 24, &[]);
        let lv: Vec<u32> = lout.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(lv[0], 0x3300_0000, "log1pf(2^-25) must not cancel to 0");
        assert_eq!(lv[1], 0x3300_0000, "expm1f(2^-25) must not cancel to 0");
        assert_eq!(lv[2], 0x8000_0000, "log1pf(-0.0) preserves sign");
        assert_eq!(lv[3], 0x8000_0000, "expm1f(-0.0) preserves sign");
        assert_eq!(lv[4], 0xff80_0000, "log1pf(-1.0) == -inf");
        assert_eq!(lv[5], 0x7220_0000, "hypotf(3*2^99, 4*2^99) == 5*2^99");
    }

    #[test]
    fn gpu_ptx_mma_f32_acc_bfe_and_u32_tex() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let prev_nax = std::env::var_os("PORT_CUBIN_NAX");
        struct RestoreNax(Option<std::ffi::OsString>);
        impl Drop for RestoreNax {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_CUBIN_NAX", v),
                    None => std::env::remove_var("PORT_CUBIN_NAX"),
                }
            }
        }
        let _r = RestoreNax(prev_nax);
        std::env::set_var("PORT_CUBIN_NAX", "0");

        // 1) mma.sync.aligned.m16n8k16 with PORT_CUBIN_NAX=0 accumulates in FP32 so
        //    k=0..7 (+80000) + k=8..15 (-80000) + c (-1.5) yields exact -1.5, not +inf.
        let mut a = vec![0u16; 16 * 16];
        let mut b = vec![0u16; 8 * 16];
        for k in 0..8 {
            a[k] = f16_bits(100.0);
            b[k] = f16_bits(100.0);
        }
        for k in 8..16 {
            a[k] = f16_bits(100.0);
            b[k] = f16_bits(-100.0);
        }
        let mk_buf = |vals: &[u16]| {
            let buf = d
                .dev
                .newBufferWithLength_options(vals.len() * 2, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.contents().as_ptr() as *mut u8, bytes.len());
            }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            buf
        };
        let a_buf = mk_buf(&a);
        let b_buf = mk_buf(&b);
        let mma_ptx = r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_mma_ovf(.param .u64 out_ptr, .param .u64 a_ptr, .param .u64 b_ptr) {
    .reg .u32 %r<20>;
    .reg .u64 %rd<8>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [a_ptr];
    ld.param.u64 %rd2, [b_ptr];
    mov.u32 %r0, %tid.x;
    shr.u32 %r1, %r0, 2;
    and.b32 %r2, %r0, 3;
    shl.u32 %r3, %r1, 5;
    shl.u32 %r4, %r2, 2;
    add.u32 %r5, %r3, %r4;
    cvt.u64.u32 %rd3, %r5;
    add.u64 %rd4, %rd1, %rd3;
    add.u64 %rd5, %rd2, %rd3;
    ld.global.u32 %r6, [%rd4];
    ld.global.u32 %r7, [%rd4+256];
    ld.global.u32 %r8, [%rd4+16];
    ld.global.u32 %r9, [%rd4+272];
    ld.global.u32 %r10, [%rd5];
    ld.global.u32 %r11, [%rd5+16];
    mov.u32 %r12, 0x0000be00; // (-1.5h, 0.0h)
    mov.u32 %r13, 0;
    mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16 {%r14,%r15}, {%r6,%r7,%r8,%r9}, {%r10,%r11}, {%r12,%r13};
    shl.u32 %r16, %r1, 4;
    add.u32 %r16, %r16, %r4;
    cvt.u64.u32 %rd6, %r16;
    add.u64 %rd6, %rd0, %rd6;
    st.global.u32 [%rd6], %r14;
    st.global.u32 [%rd6+128], %r15;
    ret;
}
"#;
        let mut extra = Vec::new();
        extra.extend_from_slice(&a_buf.gpuAddress().to_le_bytes());
        extra.extend_from_slice(&b_buf.gpuAddress().to_le_bytes());
        let mout = run_ptx_buf(mma_ptx, "test_mma_ovf", [1, 1, 1], [32, 1, 1], 256, &extra);
        let h0 = u16::from_le_bytes([mout[0], mout[1]]);
        assert_eq!(h0, f16_bits(-1.5), "expected -1.5 (0xbe00), got {h0:#06x} ({})", f16_to_f32(h0));

        // 2) bfe.{u32,s32} + tex.base.2d.v4.u32.s32 + tex.2d.v4.u32.f32 + sust.p.2d.b32 on R32_UINT.
        let td = MTLTextureDescriptor::new();
        td.setTextureType(MTLTextureType::Type2D);
        td.setPixelFormat(MTLPixelFormat::R32Uint);
        unsafe {
            td.setWidth(2);
            td.setHeight(2);
        }
        td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        td.setStorageMode(MTLStorageMode::Shared);
        let src_tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        let dst_tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        let init: [u32; 4] = [0x1122_3344, 0x6000_00ab, 0x89ab_cdef, 0xdead_beef];
        let zero: [u32; 4] = [0; 4];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: 2, height: 2, depth: 1 },
        };
        unsafe {
            src_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                std::ptr::NonNull::new(init.as_ptr() as *mut std::ffi::c_void).unwrap(),
                8,
            );
            dst_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                std::ptr::NonNull::new(zero.as_ptr() as *mut std::ffi::c_void).unwrap(),
                8,
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*src_tex));
        d.add_resident(ProtocolObject::from_ref(&*dst_tex));
        let sd = MTLSamplerDescriptor::new();
        sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setSupportArgumentBuffers(true);
        let smp = d.dev.newSamplerStateWithDescriptor(&sd).unwrap();
        let th = register_texture_id(
            unsafe { std::mem::transmute(src_tex.gpuResourceID()) },
            unsafe { std::mem::transmute(smp.gpuResourceID()) },
        )
        .unwrap() as u64;
        let sh = register_surface_id_with_format(
            unsafe { std::mem::transmute(dst_tex.gpuResourceID()) },
            42, // DXGI_FORMAT_R32_UINT
        )
        .unwrap() as u64;
        let ptx = r#"
.version 8.7
.target sm_120
.address_size 64
.visible .entry test_u32_bfe(.param .u64 out_ptr, .param .u64 th, .param .u64 sh) {
    .reg .u32 %r<20>;
    .reg .s32 %s<4>;
    .reg .f32 %f<4>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    ld.param.u64 %rd1, [th];
    ld.param.u64 %rd2, [sh];
    mov.s32 %s0, 1;
    mov.s32 %s1, 0;
    tex.base.2d.v4.u32.s32 {%r0,%r1,%r2,%r3}, [%rd1, {%s0,%s1}];
    mov.f32 %f0, 0f3f400000;
    mov.f32 %f1, 0f3f400000;
    tex.2d.v4.u32.f32 {%r4,%r5,%r6,%r7}, [%rd1, {%f0,%f1}];
    sust.p.2d.b32.zero [%rd2, {%s0,%s1}], {%r4};
    bfe.u32 %r8, %r0, 0, 8;
    bfe.u32 %r9, %r0, 29, 2;
    bfe.s32 %s2, %r0, 0, 8;
    bfe.u32 %r10, %r0, 40, 8;
    st.global.u32 [%rd0+0], %r0;
    st.global.u32 [%rd0+4], %r4;
    st.global.u32 [%rd0+8], %r8;
    st.global.u32 [%rd0+12], %r9;
    st.global.s32 [%rd0+16], %s2;
    st.global.u32 [%rd0+20], %r10;
    ret;
}
"#;
        let mut ex2 = Vec::new();
        ex2.extend_from_slice(&th.to_le_bytes());
        ex2.extend_from_slice(&sh.to_le_bytes());
        let uout = run_ptx_buf(ptx, "test_u32_bfe", [1, 1, 1], [1, 1, 1], 24, &ex2);
        let uv: Vec<u32> = uout.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(uv[0], 0x6000_00ab, "tex.base u32");
        assert_eq!(uv[1], 0xdead_beef, "tex.2d u32");
        assert_eq!(uv[2], 0xab, "bfe.u32 low byte");
        assert_eq!(uv[3], 3, "bfe.u32 bits 29..30");
        assert_eq!(uv[4] as i32, -85, "bfe.s32 sign-extends 0xab");
        assert_eq!(uv[5], 0, "bfe.u32 pos>=32");
        let mut got_tex = [0u32; 4];
        unsafe {
            dst_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(got_tex.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                8,
                region,
                0,
            );
        }
        assert_eq!(got_tex[1], 0xdead_beef, "sust.p.2d.b32 R32_UINT");
    }

    #[test]
    fn gpu_ptx_rr2_ops_and_ro_global() {
        let Some(_) = crate::metal::device() else {
            return;
        };
        // 1) cvt.rn.satfinite.f16.f32 & f16x2.f32 + read-only .global array +
        //    red.release.gpu.add.s32 + atom.acquire.gpu.add.u32 + atom.global.add.u64.
        let mut init_vals = Vec::new();
        for f in [1.0f32, -2.5, 3.25, 4.0, 10.0, 20.0, 30.0, 40.0] {
            for b in f.to_le_bytes() {
                init_vals.push(b.to_string());
            }
        }
        let ptx = format!(
            r#"
.version 9.4
.target sm_89
.address_size 64
.global .align 16 .b8 kTbl[32] = {{{}}};
.global .align 8 .b8 kDeadUninit[8];
.visible .entry test_rr2(.param .u64 out_ptr) {{
    .reg .pred %p<2>;
    .reg .b16 %rs<10>;
    .reg .b32 %r<10>;
    .reg .f32 %f<10>;
    .reg .b64 %rd<10>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    add.u64 %rd1, %rd0, 64;
    mov.u64 %rd2, 0x0000000100000001;
    atom.global.add.u64 %rd3, [%rd1], %rd2;
    mul.wide.u32 %rd4, %r0, 8;
    add.u64 %rd5, %rd0, 128;
    add.u64 %rd5, %rd5, %rd4;
    st.global.u64 [%rd5], %rd3;
    add.u64 %rd6, %rd0, 80;
    red.release.gpu.add.s32 [%rd6], 3;
    activemask.b32 %r3;
    setp.eq.u32 %p0, %r0, 0;
    @!%p0 bra done;
    activemask.b32 %r4;
    st.global.u32 [%rd0+88], %r3;
    st.global.u32 [%rd0+92], %r4;
    mov.f32 %f0, 0f7f800000; // +inf
    mov.f32 %f1, 0fff800000; // -inf
    mov.f32 %f2, 0f4788b800; // 70000.0
    mov.f32 %f3, 0fc788b800; // -70000.0
    mov.f32 %f4, 0f477ff000; // 65520.0
    mov.f32 %f5, 0f3fc00000; // 1.5
    mov.f32 %f6, 0f7fc00000; // qNaN
    cvt.rn.satfinite.f16.f32 %rs0, %f0;
    cvt.rn.satfinite.f16.f32 %rs1, %f1;
    cvt.rn.satfinite.f16.f32 %rs2, %f2;
    cvt.rn.satfinite.f16.f32 %rs3, %f3;
    cvt.rn.satfinite.f16.f32 %rs4, %f4;
    cvt.rn.satfinite.f16.f32 %rs5, %f5;
    cvt.rn.satfinite.f16.f32 %rs6, %f6;
    cvt.rn.satfinite.f16x2.f32 %r1, %f0, %f1;
    st.global.u16 [%rd0+0], %rs0;
    st.global.u16 [%rd0+2], %rs1;
    st.global.u16 [%rd0+4], %rs2;
    st.global.u16 [%rd0+6], %rs3;
    st.global.u16 [%rd0+8], %rs4;
    st.global.u16 [%rd0+10], %rs5;
    st.global.u16 [%rd0+12], %rs6;
    st.global.u32 [%rd0+16], %r1;
    mov.u64 %rd7, kTbl;
    add.s64 %rd8, %rd7, 16;
    ld.global.v4.f32 {{%f0,%f1,%f2,%f3}}, [%rd8];
    st.global.f32 [%rd0+32], %f0;
    st.global.f32 [%rd0+36], %f1;
    st.global.f32 [%rd0+40], %f2;
    st.global.f32 [%rd0+44], %f3;
    add.u64 %rd9, %rd0, 84;
    atom.acquire.gpu.add.u32 %r2, [%rd9], 7;
done:
    ret;
}}
"#,
            init_vals.join(",")
        );
        let out = run_ptx_buf(&ptx, "test_rr2", [1, 1, 1], [32, 1, 1], 384, &[]);
        let h = |off: usize| u16::from_le_bytes([out[off], out[off + 1]]);
        assert_eq!(h(0), 0x7bff, "+inf -> +65504");
        assert_eq!(h(2), 0xfbff, "-inf -> -65504");
        assert_eq!(h(4), 0x7bff, "70000 -> +65504");
        assert_eq!(h(6), 0xfbff, "-70000 -> -65504");
        assert_eq!(h(8), 0x7bff, "65520 -> +65504");
        assert_eq!(h(10), f16_bits(1.5), "1.5 preserved");
        assert!((h(12) & 0x7c00) == 0x7c00 && (h(12) & 0x03ff) != 0, "NaN preserved: {:#x}", h(12));
        let h2 = u32::from_le_bytes(out[16..20].try_into().unwrap());
        assert_eq!(h2, 0x7bff_fbff, "f16x2 satfinite (+inf, -inf)");
        for (i, exp) in [10.0f32, 20.0, 30.0, 40.0].into_iter().enumerate() {
            let got = f32::from_le_bytes(out[32 + i * 4..36 + i * 4].try_into().unwrap());
            assert_eq!(got, exp, "kTbl[{i}]");
        }
        let sum64 = u64::from_le_bytes(out[64..72].try_into().unwrap());
        assert_eq!(sum64, 32 * 0x0000_0001_0000_0001u64, "atom.global.add.u64 total");
        let mut prevs: Vec<u64> = (0..32)
            .map(|i| u64::from_le_bytes(out[128 + i * 8..136 + i * 8].try_into().unwrap()))
            .collect();
        prevs.sort();
        for (i, p) in prevs.into_iter().enumerate() {
            assert_eq!(p, (i as u64) * 0x0000_0001_0000_0001u64, "atom64 prev[{i}]");
        }
        let red_sum = i32::from_le_bytes(out[80..84].try_into().unwrap());
        assert_eq!(red_sum, 96, "red.release.gpu.add.s32");
        let acq_sum = u32::from_le_bytes(out[84..88].try_into().unwrap());
        assert_eq!(acq_sum, 7, "atom.acquire.gpu.add.u32");
        assert_eq!(u32::from_le_bytes(out[88..92].try_into().unwrap()), 0xffff_ffff, "activemask full");
        assert_eq!(u32::from_le_bytes(out[92..96].try_into().unwrap()), 1, "activemask lane 0");

        // 2) Reject writable or uninitialized `.global` and invalid `red.acquire`.
        for bad in [
            ".version 9.4\n.target sm_89\n.address_size 64\n.global .align 4 .b8 g[4];\n.visible .entry k() { .reg .b64 %r; mov.u64 %r, g; ret; }\n",
            ".version 9.4\n.target sm_89\n.address_size 64\n.global .align 4 .b8 g[4] = {1,2,3,4};\n.visible .entry k() { .reg .b64 %r; mov.u64 %r, g; st.global.u8 [%r], 0; ret; }\n",
            ".version 9.4\n.target sm_89\n.address_size 64\n.global .align 4 .b8 g[4] = {1,2,3,4};\n.visible .entry k() { .reg .b64 %r; mov.u64 %r, g; red.release.gpu.add.s32 [%r], 1; ret; }\n",
            ".version 9.4\n.target sm_89\n.address_size 64\n.visible .entry k(.param .u64 p) { .reg .b64 %r; ld.param.u64 %r, [p]; red.acquire.gpu.add.s32 [%r], 1; ret; }\n",
        ] {
            assert!(ptx::translate_entry(bad, None).is_err(), "expected rejection for:\n{bad}");
        }
    }

    #[test]
    fn gpu_ptx_structured_cfg_elides_singleton_guards_across_diamonds() {
        // 10 divergent forward diamonds followed by `bar.sync`, a single-entry
        // counted loop with `bar.sync` and an inner diamond, and a post-loop
        // `bar.sync` + store. Every post-dominating barrier block must be emitted
        // without a redundant `if (_bb == k)` wrapper, and the loop must emit
        // `do { ... } while (_bb == h);`.
        let mut diamonds = String::new();
        for d in 0..10 {
            diamonds.push_str(&format!(
                "    and.b32 %r1, %r0, {bit};\n    setp.eq.u32 %p0, %r1, 0;\n    @%p0 bra L_join_{d};\n    add.u32 %r2, %r2, 1;\nL_join_{d}:\n",
                bit = 1u32 << (d % 5),
            ));
        }
        let ptx = format!(
            r#"
.version 8.3
.target sm_89
.address_size 64
.visible .entry test_cfg_bar(.param .u64 out_ptr) {{
    .shared .align 4 .u32 s[32];
    .reg .pred %p<2>;
    .reg .u32 %r<10>;
    .reg .u64 %rd<4>;
    ld.param.u64 %rd0, [out_ptr];
    mov.u32 %r0, %tid.x;
    mov.u32 %r2, 0;
{diamonds}    mul.lo.u32 %r3, %r0, 4;
    mov.u32 %r8, s;
    add.u32 %r9, %r8, %r3;
    st.shared.u32 [%r9], %r2;
    bar.sync 0;
    mov.u32 %r4, 0;
    mov.u32 %r5, 0;
L_loop:
    add.u32 %r6, %r0, %r4;
    and.b32 %r6, %r6, 31;
    mul.lo.u32 %r6, %r6, 4;
    add.u32 %r9, %r8, %r6;
    ld.shared.u32 %r7, [%r9];
    setp.eq.u32 %p0, %r0, 0;
    @%p0 bra L_skip;
    add.u32 %r5, %r5, 0;
L_skip:
    add.u32 %r5, %r5, %r7;
    bar.sync 0;
    add.u32 %r4, %r4, 1;
    setp.lt.u32 %p1, %r4, 4;
    @%p1 bra L_loop;
    bar.sync 0;
    cvt.u64.u32 %rd1, %r3;
    add.u64 %rd2, %rd0, %rd1;
    st.global.u32 [%rd2], %r5;
    ret;
}}
"#
        );
        let tk = ptx::translate_entry(&ptx, None).unwrap();
        let body = tk.msl.split("// PTX entry:").nth(1).unwrap();
        assert!(body.contains("    do {\n"), "expected do-while for single-entry loop:\n{body}");
        for line in body.lines() {
            if line.contains("threadgroup_barrier") {
                assert!(
                    line.starts_with("    threadgroup_barrier")
                        || line.starts_with("        threadgroup_barrier"),
                    "barrier should not be nested inside a redundant if (_bb == k): {line:?}"
                );
            }
        }
        if crate::metal::device().is_none() {
            return;
        }
        let out = run_ptx_buf(&ptx, "test_cfg_bar", [1, 1, 1], [32, 1, 1], 128, &[]);
        for tid in 0..32u32 {
            let exp: u32 = (0..4).map(|k| ((tid + k) & 31).count_ones() * 2).sum();
            let got = u32::from_le_bytes(out[(tid * 4) as usize..(tid * 4 + 4) as usize].try_into().unwrap());
            assert_eq!(got, exp, "tid={tid}");
        }
    }

    #[test]
    fn obj_table_rejects_exhaustion_without_overwriting_live_handles() {
        if crate::metal::device().is_none() {
            return;
        }
        let mut tbl = ObjTable::new().unwrap();
        for i in 1..MAX_SURF_SLOTS {
            assert_eq!(tbl.insert_surf(0x10_0000 + i as u64, 0).unwrap(), i as u32);
        }
        assert!(tbl.insert_surf(0x20_0000, 0).is_err());
        assert_eq!(tbl.insert_surf(0x10_0002, 0).unwrap(), 2);

        for i in 1..MAX_TEX_SLOTS {
            assert_eq!(tbl.insert_tex(0x30_0000 + i as u64, 0).unwrap(), i as u32);
        }
        assert!(tbl.insert_tex(0x40_0000, 0).is_err());
        assert_eq!(tbl.insert_tex(0x30_0002, 0).unwrap(), 2);
    }
}
