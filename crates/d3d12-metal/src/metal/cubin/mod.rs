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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::binding::{MtlArgumentTable, UploadRing};
use super::pipeline::{compute_pipeline_from_function_tg, MtlComputePipeline};
use super::resource::MtlBuffer;

/// Bump whenever `ptx.rs` codegen changes so on-disk PSO archives stay fresh.
pub(crate) const TRANSLATOR_VERSION: &str = "v2";

const MAX_TEX_SLOTS: usize = 8192;
const MAX_SURF_SLOTS: usize = 4096;
const PARAM_ALIGN: usize = 256;

/// Handle returned to callers of `create_shader` (maps to `NVDX_ObjectHandle`).
pub type CubinHandle = u64;

/// Compiled, dispatch-ready Metal compute pipeline for a single CUDA kernel.
pub struct CompiledCubin {
    pub entry_name: String,
    pub block: [u32; 3],
    pub param_bytes: usize,
    pub shared_bytes: usize,
    pub local_bytes: usize,
    pub arch: u32,
    pso: Retained<MtlComputePipeline>,
}
unsafe impl Send for CompiledCubin {}
unsafe impl Sync for CompiledCubin {}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaObjTableHeader {
    tex_va: u64,
    surf_va: u64,
    tex_cap: u32,
    surf_cap: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaTexSlot {
    tex_id: u64,
    smp_id: u64,
    valid: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CudaSurfSlot {
    rw_id: u64,
    valid: u32,
    pad: u32,
}

const _: () = assert!(std::mem::size_of::<CudaObjTableHeader>() == 24);
const _: () = assert!(std::mem::size_of::<CudaTexSlot>() == 24);
const _: () = assert!(std::mem::size_of::<CudaSurfSlot>() == 16);

const HEADER_BYTES: usize = 64;
const TEX_OFFSET: usize = HEADER_BYTES;
const SURF_OFFSET: usize = TEX_OFFSET + MAX_TEX_SLOTS * std::mem::size_of::<CudaTexSlot>();
const TABLE_TOTAL_BYTES: usize = SURF_OFFSET + MAX_SURF_SLOTS * std::mem::size_of::<CudaSurfSlot>();

struct ObjTable {
    buf: Retained<MtlBuffer>,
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
        let gpu_va = buf.gpuAddress();
        let hdr = CudaObjTableHeader {
            tex_va: gpu_va + TEX_OFFSET as u64,
            surf_va: gpu_va + SURF_OFFSET as u64,
            tex_cap: MAX_TEX_SLOTS as u32,
            surf_cap: MAX_SURF_SLOTS as u32,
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

    fn insert_tex(&mut self, tex_id: u64, smp_id: u64) -> u32 {
        if tex_id == 0 {
            return 0;
        }
        let smp = if smp_id != 0 { smp_id } else { self.default_sampler_id };
        if let Some(&idx) = self.tex_map.get(&(tex_id, smp)) {
            return idx;
        }
        let idx = if (self.tex_next as usize) < MAX_TEX_SLOTS {
            let i = self.tex_next;
            self.tex_next += 1;
            i
        } else {
            // Wrap around after slot 1 and drop the stale reverse mapping for that slot.
            self.tex_next = 2;
            self.tex_map.retain(|_, v| *v != 1);
            1
        };
        let slot = CudaTexSlot { tex_id, smp_id: smp, valid: 1, pad: 0 };
        unsafe {
            let dst = self.cpu.add(TEX_OFFSET + (idx as usize) * std::mem::size_of::<CudaTexSlot>());
            std::ptr::write_unaligned(dst as *mut CudaTexSlot, slot);
        }
        self.tex_map.insert((tex_id, smp), idx);
        let _ = (&self.buf, &self.default_sampler);
        idx
    }

    fn insert_surf(&mut self, rw_id: u64) -> u32 {
        if rw_id == 0 {
            return 0;
        }
        if let Some(&idx) = self.surf_map.get(&rw_id) {
            return idx;
        }
        let idx = if (self.surf_next as usize) < MAX_SURF_SLOTS {
            let i = self.surf_next;
            self.surf_next += 1;
            i
        } else {
            self.surf_next = 2;
            self.surf_map.retain(|_, v| *v != 1);
            1
        };
        let slot = CudaSurfSlot { rw_id, valid: 1, pad: 0 };
        unsafe {
            let dst = self.cpu.add(SURF_OFFSET + (idx as usize) * std::mem::size_of::<CudaSurfSlot>());
            std::ptr::write_unaligned(dst as *mut CudaSurfSlot, slot);
        }
        self.surf_map.insert(rw_id, idx);
        idx
    }
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct CacheKey {
    hash: u128,
    entry: String,
    block: [u32; 3],
}

struct Runtime {
    pso_cache: HashMap<CacheKey, Arc<CompiledCubin>>,
    handles: HashMap<CubinHandle, Arc<CompiledCubin>>,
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
    try_ver(Some(MTLLanguageVersion::Version4_0))
        .or_else(|_| try_ver(Some(dxil_metal::pso_cache::LANGUAGE_VERSION_4_1)))
        .or_else(|_| try_ver(None))
}

/// Compile a single PTX entry (from a fatbin or plain PTX blob) without registering
/// a handle. Useful for offline inspection/validation.
pub fn compile_blob(
    blob: &[u8],
    entry_name: Option<&str>,
    block: [u32; 3],
) -> Result<(Arc<CompiledCubin>, ptx::TranslatedKernel), String> {
    let bx = block[0].max(1);
    let by = block[1].max(1);
    let bz = block[2].max(1);
    let norm_block = [bx, by, bz];
    let ptx_entry = fatbin::select_ptx(blob, entry_name)?;
    let translated = ptx::translate_entry(&ptx_entry.ptx, entry_name)?;
    if let Some(dir) = dump_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let h = fatbin::fnv1a_64(blob);
        let fname = format!("{h:016x}_{}.metal", translated.entry_name);
        let _ = std::fs::write(dir.join(fname), &translated.msl);
    }
    let label = format!("{} (sm_{}, {}x{}x{})", translated.entry_name, ptx_entry.arch, bx, by, bz);
    let lib = compile_msl(&translated.msl, &label)?;
    let pso = compute_pipeline_from_function_tg(&lib, &translated.msl_name, Some(norm_block))
        .map_err(|e| format!("cubin: PSO {label}: {e}"))?;
    let compiled = Arc::new(CompiledCubin {
        entry_name: translated.entry_name.clone(),
        block: norm_block,
        param_bytes: translated.param_bytes,
        shared_bytes: translated.shared_bytes,
        local_bytes: translated.local_bytes,
        arch: ptx_entry.arch,
        pso,
    });
    Ok((compiled, translated))
}

/// Create (or fetch from cache) a cubin compute shader and return its handle.
pub fn create_shader(
    blob: &[u8],
    block: [u32; 3],
    entry_name: Option<&str>,
    dyn_shared_bytes: u32,
) -> Result<CubinHandle, String> {
    if dyn_shared_bytes != 0 {
        return Err(format!(
            "cubin: dynamic shared memory ({dyn_shared_bytes} B) is not supported yet"
        ));
    }
    let norm_block = [block[0].max(1), block[1].max(1), block[2].max(1)];
    let name_key = entry_name.unwrap_or("").to_string();
    let hash = fatbin::fnv1a_128(blob, &format!("{TRANSLATOR_VERSION}:{name_key}"));
    let key = CacheKey { hash, entry: name_key.clone(), block: norm_block };

    let cached = runtime().lock().unwrap().pso_cache.get(&key).cloned();
    let shader = match cached {
        Some(s) => s,
        None => {
            // Compile outside the global runtime lock so concurrent shader creation
            // does not serialize on Metal's compiler.
            let (compiled, _) = compile_blob(blob, entry_name, norm_block)?;
            log::debug!(
                target: "d3d",
                "cubin: compiled {} (sm_{}, block={}x{}x{}, params={}B, smem={}B, lmem={}B)",
                compiled.entry_name,
                compiled.arch,
                norm_block[0],
                norm_block[1],
                norm_block[2],
                compiled.param_bytes,
                compiled.shared_bytes,
                compiled.local_bytes,
            );
            let mut rt = runtime().lock().unwrap();
            rt.pso_cache.entry(key).or_insert_with(|| compiled.clone()).clone()
        }
    };
    let mut rt = runtime().lock().unwrap();
    let h = rt.next_handle;
    rt.next_handle = rt.next_handle.wrapping_add(1).max(1);
    rt.handles.insert(h, shader);
    Ok(h)
}

/// Look up a compiled shader by handle.
pub fn get_shader(handle: CubinHandle) -> Option<Arc<CompiledCubin>> {
    runtime().lock().unwrap().handles.get(&handle).cloned()
}

/// Release a previously created cubin shader handle (keeps compiled PSO cached).
pub fn destroy_shader(handle: CubinHandle) -> bool {
    runtime().lock().unwrap().handles.remove(&handle).is_some()
}

/// Register a `(texture MTLResourceID, sampler MTLResourceID)` pair and return
/// its 32-bit CUDA texture-object handle (1-based; 0 = invalid).
pub fn register_texture_id(tex_id: u64, smp_id: u64) -> Result<u32, String> {
    Ok(obj_table()?.lock().unwrap().insert_tex(tex_id, smp_id))
}

/// Register a UAV `MTLResourceID` and return its 32-bit CUDA surface-object handle.
pub fn register_surface_id(rw_id: u64) -> Result<u32, String> {
    Ok(obj_table()?.lock().unwrap().insert_surf(rw_id))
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
    if uav_cpu == 0 {
        return Ok(0);
    }
    let uav_bytes = std::ptr::read_unaligned(uav_cpu as *const [u8; 24]);
    let rw_id = u64::from_le_bytes(uav_bytes[8..16].try_into().unwrap());
    register_surface_id(rw_id)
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

/// Allocate a 2-buffer Metal 4 argument table (`[params, obj_table]`).
pub(crate) fn new_cubin_table(label: &str) -> Result<Retained<MtlArgumentTable>, String> {
    let d = super::device().ok_or("cubin: no Metal device")?;
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(2);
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
    shader: &CompiledCubin,
    grid: [u32; 3],
    params: &[u8],
) -> Result<(), String> {
    if grid[0] == 0 || grid[1] == 0 || grid[2] == 0 {
        return Ok(());
    }
    let obj_va = obj_table()?.lock().unwrap().gpu_va;
    let pad_len = params.len().max(shader.param_bytes).max(16);
    let params_addr = {
        let mut r = ring.lock().unwrap();
        if params.len() >= pad_len {
            r.upload(params, PARAM_ALIGN)?
        } else {
            let mut padded = vec![0u8; pad_len];
            padded[..params.len()].copy_from_slice(params);
            r.upload(&padded, PARAM_ALIGN)?
        }
    };
    unsafe {
        table.setAddress_atIndex(params_addr, 0);
        table.setAddress_atIndex(obj_va, 1);
    }
    enc.setArgumentTable(Some(table));
    enc.setComputePipelineState(&shader.pso);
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

/// Summary of scanning and optionally compiling every fatbin inside a PE image.
#[derive(Debug, Clone)]
pub struct DllAuditReport {
    pub fatbins: usize,
    pub entries_total: usize,
    pub translated_ok: usize,
    pub compiled_ok: usize,
    pub failures: Vec<String>,
}

/// Inspect (and optionally compile with Metal) every fatbin PTX entry in `dll_path`.
pub fn audit_dll(dll_path: &Path, compile: bool) -> Result<DllAuditReport, String> {
    let bytes = std::fs::read(dll_path)
        .map_err(|e| format!("read {}: {e}", dll_path.display()))?;
    let fbs = fatbin::scan_all_fatbins(&bytes);
    let mut rep = DllAuditReport {
        fatbins: fbs.len(),
        entries_total: 0,
        translated_ok: 0,
        compiled_ok: 0,
        failures: Vec::new(),
    };
    for (idx, (off, slice)) in fbs.iter().enumerate() {
        let ptx_entries = match fatbin::extract_ptx_entries(slice) {
            Ok(v) => v,
            Err(e) => {
                rep.failures.push(format!("fb[{idx}]@{off:#x}: {e}"));
                continue;
            }
        };
        for pe in &ptx_entries {
            let names = ptx::list_entries(&pe.ptx);
            for nm in names {
                rep.entries_total += 1;
                match ptx::translate_entry(&pe.ptx, Some(&nm)) {
                    Ok(tk) => {
                        rep.translated_ok += 1;
                        if compile {
                            let label = format!("fb[{idx}]@{off:#x}:sm_{}:{nm}", pe.arch);
                            let block = tk.max_threads.unwrap_or([32, 1, 1]);
                            let block = [block[0].min(1024), block[1].min(1024), block[2].min(64)];
                            match compile_msl(&tk.msl, &label).and_then(|lib| {
                                compute_pipeline_from_function_tg(&lib, &tk.msl_name, Some(block))
                                    .map_err(|e| format!("{label}: PSO: {e}"))
                            }) {
                                Ok(_) => rep.compiled_ok += 1,
                                Err(e) => rep.failures.push(e),
                            }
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
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::cmdlist::{CommandAllocator, CommandList};
    use crate::metal::nr::numeric::{f16_bits, f16_to_f32};
    use crate::metal::queue::{ListType, Queue};

    fn run_ptx_buf(ptx: &str, entry: &str, grid: [u32; 3], block: [u32; 3], out_bytes: usize, extra_params: &[u8]) -> Vec<u8> {
        let h = create_shader(ptx.as_bytes(), block, Some(entry), 0).expect("create_shader");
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
}
