//! Clean-room PTX-to-MSL 4.0 translator for CUDA compute kernels.
//!
//! Translates PTX `.entry` kernels (including module-local `.func` helpers and
//! dynamic `.extern .shared` arrays) into self-contained Metal Shading Language
//! 4.0 compute functions backed by:
//! - `constant uchar* _params [[buffer(0)]]` — flat NvAPI cubin parameter buffer
//! - `constant CudaObjTable& _objs [[buffer(1)]]` — resident bindless table of
//!   sampled 2D textures and read-write 2D surfaces
//! - optional `constant CubinSmemInfo& _smem_info [[buffer(2)]]` when reading
//!   `%dynamic_smem_size` (or `%total_smem_size` with dynamic shared memory) or
//!   when `.shared` memory spills to `device` scratch at `[[buffer(3)]]`
//! - 64-bit GPU virtual addresses (`(device T*)(uintptr_t)addr`) for global
//!   memory, directly matching D3D12 `GetGPUVirtualAddress()`
//! - Byte-addressed `threadgroup` and `thread` scratch arrays for static `.shared`
//!   and `.local` declarations, or a unified `threadgroup uchar* _smem [[threadgroup(0)]]`
//!   when `.extern .shared ... []` is declared
//! - Structured RPO nested-interval control flow (MSL forbids `goto` and labels)
//!   preserving warp/threadgroup convergence at forward merges and loop exits
//! - Module-local (and sibling-fatbin) `.func` definitions: non-recursive helpers
//!   lower to `static inline void` functions taking byte-addressed `thread uchar*`
//!   parameter buffers; cyclic SCCs (direct, mutual, or indirect recursion) lower
//!   to explicit per-thread trampoline stacks (`8..=64` frames within a 16 KiB
//!   `thread` stack budget); address-taken `.func` symbols receive synthetic
//!   64-bit IDs for signature-matched indirect `call %reg` switches; `exit` inside
//!   a `.func` unwinds immediately via a propagated `thread bool& _exited` flag;
//!   common single-precision/integer CUDA `libdevice` (`__nv_*`) intrinsics map
//!   directly to `metal::*`
//! - Static + dynamic `.shared` memory above Apple Silicon's 32 KiB `threadgroup`
//!   limit automatically spills to a per-threadgroup slice of a `device` scratch
//!   buffer bound at `[[buffer(3)]]` (stride/size via `CubinSmemInfo` at
//!   `[[buffer(2)]]`)
//! - 32-lane `simd_shuffle` lowering for `shfl.sync` and `ldmatrix.sync.aligned`,
//!   and hardware `simdgroup_half8x8` lowering for
//!   `mma.sync.aligned.m16n8k{8,16}.row.col.f16.f16.f16.f16` (matching Apple
//!   Silicon's 32-wide SIMD group 1:1), or `mpp::tensor_ops::matmul2d` over a
//!   per-warp `threadgroup` staging tile (with `N`-sharing and `K`-chaining
//!   fusion up to `16×32×16` and `16×8×48`) on `Apple9`+ GPUs (driving per-core
//!   Neural Accelerators on `Apple10`+ M5 / A19 / M6 / A20 Pro+, and fused
//!   transpose-free matrix pipelines on `Apple9` M3 / M4 / A17 / A18).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

/// Maximum on-chip threadgroup memory supported on Apple Silicon GPUs.
pub const MAX_THREADGROUP_BYTES: usize = 32 * 1024;
/// Maximum per-threadgroup shared memory allowed when spilling beyond 32 KiB
/// into a per-dispatch `device` scratch buffer (real Hopper/Blackwell CUDA
/// peaks at 228 KiB).
pub const MAX_SPILLED_SMEM_PER_TG: usize = 4 << 20;
const MAX_REC_STACK_BYTES: usize = 16 * 1024;
const MAX_REC_DEPTH_MIN: usize = 8;
const MAX_REC_DEPTH_MAX: usize = 64;
const MAX_REC_FRAME_BYTES: usize = 4096;
/// Non-zero synthetic 64-bit base assigned to address-taken PTX `.func` symbols.
const FUNC_ID_BASE: u64 = 0x464E_0001;

/// Translated MSL compute kernel plus metadata extracted from the PTX entry.
#[derive(Debug, Clone)]
pub struct TranslatedKernel {
    /// Original PTX `.entry` symbol name.
    pub entry_name: String,
    /// Generated MSL `kernel void` function name (unique per entry/content hash).
    pub msl_name: String,
    /// Complete MSL source string ready for `newLibraryWithSource_options_error`.
    pub msl: String,
    /// Total aligned size in bytes of the PTX `.param` block.
    pub param_bytes: usize,
    /// Total packed static `.shared` bytes across the entry and reachable `.func`s.
    pub shared_bytes: usize,
    /// Aligned byte offset of dynamic `.extern .shared` arrays inside `_smem`
    /// (valid when `has_dynamic_shared` — i.e. `uses_dynamic_shared` or
    /// `uses_device_shared` with `.extern .shared` — `0` otherwise).
    pub dyn_shared_offset: usize,
    /// True when `_smem` is bound via `setThreadgroupMemoryLength_atIndex(..., 0)`.
    pub uses_dynamic_shared: bool,
    /// True when static + dynamic `.shared` exceeded 32 KiB (or spilling was
    /// forced) so `_smem` is backed by a per-threadgroup slice of `device`
    /// scratch bound at `[[buffer(3)]]`.
    pub uses_device_shared: bool,
    /// True when the kernel expects `CubinSmemInfo { dyn_bytes, tg_stride }` at
    /// `[[buffer(2)]]` (for `%dynamic_smem_size`, `%total_smem_size` with dynamic
    /// shared, or `uses_device_shared`).
    pub uses_smem_info: bool,
    /// True when `mma.sync.aligned.m16n8k16.row.col.f16.f16.f16.f16` ops were
    /// lowered to `mpp::tensor_ops::matmul2d` for Apple GPU Neural Accelerators.
    pub uses_nax_mma: bool,
    /// Total static `threadgroup` bytes reserved across all warps in the block
    /// for per-warp NAX `matmul2d` staging (`0` when `uses_nax_mma` is false).
    pub mma_tg_bytes: usize,
    /// Total packed `.local` bytes inside the entry.
    pub local_bytes: usize,
    /// Packed read-only initialized module-scope `.global` data referenced by
    /// the entry (uploaded to a resident device buffer whose 64-bit GPU address
    /// is passed via `CubinSmemInfo::ro_globals_va`).
    pub ro_global_bytes: Vec<u8>,
    /// Optional `.maxntid` / `.reqntid` hint from the PTX entry.
    pub max_threads: Option<[u32; 3]>,
}

/// Optional translation knobs for [`translate_entry_with_opts`].
#[derive(Debug, Clone, Default)]
pub struct TranslateOpts<'a> {
    /// Force `device`-backed `.shared` spilling (used when `static + dyn_shared_bytes > 32 KiB`).
    pub force_device_shared: bool,
    /// Sibling same-arch PTX modules from the same fatbin providing `.func` bodies.
    pub extra_func_ptx: &'a [&'a str],
    /// Lower `mma.sync.aligned.m16n8k{16,32}` and `wmma.mma...m16n16k16` FP16/FP8
    /// ops to Metal Performance Primitives `mpp::tensor_ops::matmul2d`
    /// (`execution_simdgroup`) when a per-warp `threadgroup` staging tile fits
    /// within 32 KiB alongside static `.shared` memory (automatically disabled
    /// when it would overflow).
    pub use_nax_mma: bool,
    /// When `use_nax_mma` is true, execute FP8 E4M3 `m16n8k32` directly on MPP's
    /// `metal_fp8_e4m3_format` path (`Apple10`+ NAX); otherwise widen E4M3 to
    /// `half` before calling `matmul2d` (faster on `Apple9` without native FP8).
    pub use_fp8_nax: bool,
    /// Total 32-lane SIMD groups per threadgroup (`ceil(bx * by * bz / 32)`).
    pub block_warps: usize,
}

/// List all `.entry` symbol names declared in `ptx`.
pub fn list_entries(ptx: &str) -> Vec<String> {
    let clean = strip_comments(ptx);
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(idx) = find_keyword(&clean, pos, ".entry") {
        let after = skip_ws(&clean, idx + 6);
        let (name, end) = read_ident(&clean, after);
        if !name.is_empty() {
            out.push(name.to_string());
        }
        pos = end.max(idx + 6);
    }
    out
}

/// Translate the requested `.entry` (or the first `.entry` if `entry_name` is
/// `None` / empty) from `ptx` into MSL.
pub fn translate_entry(ptx: &str, entry_name: Option<&str>) -> Result<TranslatedKernel, String> {
    translate_entry_with_opts(ptx, entry_name, &TranslateOpts::default())
}

/// Like [`translate_entry`], configuring optional `device` `.shared` spilling,
/// sibling fatbin `.func` lookup, and `Apple10`+ NAX `matmul2d` MMA lowering.
pub fn translate_entry_with_opts(
    ptx: &str,
    entry_name: Option<&str>,
    opts: &TranslateOpts<'_>,
) -> Result<TranslatedKernel, String> {
    let force_device_shared = opts.force_device_shared;
    let extra_func_ptx = opts.extra_func_ptx;
    let clean = strip_comments(ptx);
    let extra_cleans: Vec<String> = extra_func_ptx.iter().map(|s| strip_comments(s)).collect();
    let want = entry_name.filter(|s| !s.is_empty());

    let mut mod_shared = Vec::new();
    let mut mod_consts = Vec::new();
    let mut mod_ro_globals = Vec::new();
    let mut mod_globals = HashSet::new();
    let mut raw_funcs: HashMap<String, RawFunc<'_>> = HashMap::new();
    let chosen = scan_ptx_module(
        &clean,
        want,
        true,
        &mut mod_shared,
        &mut mod_consts,
        &mut mod_ro_globals,
        &mut mod_globals,
        &mut raw_funcs,
    )?;
    for ec in &extra_cleans {
        let mut sibling_funcs: HashMap<String, RawFunc<'_>> = HashMap::new();
        let mut _ignored_shared = Vec::new();
        let mut _ignored_consts = Vec::new();
        let mut _ignored_ro_globals = Vec::new();
        let mut _ignored_globals = HashSet::new();
        let _ = scan_ptx_module(
            ec,
            None,
            false,
            &mut _ignored_shared,
            &mut _ignored_consts,
            &mut _ignored_ro_globals,
            &mut _ignored_globals,
            &mut sibling_funcs,
        )?;
        for (k, v) in sibling_funcs {
            raw_funcs.entry(k).or_insert(v);
        }
    }

    let (name, params_src, header_dirs, body_src) = chosen.ok_or_else(|| {
        format!(
            "PTX entry {:?} not found",
            want.unwrap_or("<first>")
        )
    })?;

    let (params, param_bytes) = parse_params(params_src)?;
    let max_threads = parse_maxntid(header_dirs);
    let ast = parse_block(body_src)?;

    // Fixed-point reachability over direct calls, address-taken `.func` symbols,
    // and known CUDA `libdevice` intrinsics.
    let reach = discover_reachable(&ast, &raw_funcs)?;

    // Build shared-memory layout across module scope, reachable `.func`s, and the entry.
    let mut shared_layout = SharedLayout::default();
    for sd in mod_shared {
        shared_layout.add_module(sd);
    }
    for fname in &reach.order {
        let mut decls = Vec::new();
        scan_mem_decls(&reach.parsed[fname].ast, &mut decls)?;
        for d in decls {
            if d.is_shared {
                shared_layout.add_func(fname, d);
            }
        }
    }
    let mut entry_mem = Vec::new();
    scan_mem_decls(&ast, &mut entry_mem)?;
    for d in &entry_mem {
        if d.is_shared {
            shared_layout.add_entry(d.clone());
        }
    }
    shared_layout.finalize();
    let base_smem = shared_layout.static_bytes.max(shared_layout.dyn_offset);
    if base_smem > MAX_SPILLED_SMEM_PER_TG {
        return Err(format!(
            "entry {name}: static .shared size {base_smem} exceeds {MAX_SPILLED_SMEM_PER_TG} B per-threadgroup limit"
        ));
    }
    let shared_in_device = force_device_shared || base_smem > MAX_THREADGROUP_BYTES;
    let uses_dynamic_shared = shared_layout.has_dyn && !shared_in_device;

    let mut reads_dyn = false;
    let mut reads_total = false;
    scan_smem_specials(&ast, &mut reads_dyn, &mut reads_total);
    for fname in &reach.order {
        scan_smem_specials(&reach.parsed[fname].ast, &mut reads_dyn, &mut reads_total);
    }
    let kernel_has_shared = shared_layout.has_dyn || shared_layout.static_bytes > 0 || shared_in_device;
    let uses_dyn_smem_size = reads_dyn || (reads_total && shared_layout.has_dyn);
    let uses_smem_info = uses_dyn_smem_size || shared_in_device;

    // Assign stable MSL signatures to reachable defined `.func`s and `libdevice` builtins.
    let mut func_sigs: HashMap<String, FuncSig> = HashMap::new();
    for (idx, fname) in reach.order.iter().enumerate() {
        let pf = &reach.parsed[fname];
        func_sigs.insert(
            fname.clone(),
            FuncSig {
                msl_name: format!("ptx_fn_{idx}_{}", sanitize_ident(fname)),
                rets: pf.rets.clone(),
                args: pf.args.clone(),
                is_builtin: false,
            },
        );
    }
    for (idx, bname) in reach.builtins.iter().enumerate() {
        let bi = lookup_libdevice(bname).expect("builtin checked during discovery");
        func_sigs.insert(
            bname.clone(),
            FuncSig {
                msl_name: format!("ptx_bi_{idx}_{}", sanitize_ident(bname)),
                rets: bi.rets.clone(),
                args: bi.args.clone(),
                is_builtin: true,
            },
        );
    }

    // Assign non-zero 64-bit IDs to all address-taken functions (sorted deterministically).
    let mut addr_taken_order = reach.addr_taken.clone();
    addr_taken_order.sort();
    addr_taken_order.dedup();
    let mut func_ids: HashMap<String, u64> = HashMap::new();
    for (i, nm) in addr_taken_order.iter().enumerate() {
        func_ids.insert(nm.clone(), FUNC_ID_BASE + i as u64);
    }

    // Collect per-function `.callprototype` maps and resolve call-graph edges
    // (including indirect-call candidate sets) for Tarjan's SCC decomposition.
    let mut entry_protos = HashMap::new();
    scan_call_prototypes(&ast, &mut entry_protos)?;
    let mut func_protos: HashMap<String, HashMap<String, (Vec<ParamSpec>, Vec<ParamSpec>)>> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut any_func_exit = false;
    // Validate entry indirect calls too.
    let _ = collect_call_edges(&ast, &entry_protos, &func_sigs, &addr_taken_order)?;
    for fname in &reach.order {
        let pf = &reach.parsed[fname];
        if ast_has_exit(&pf.ast) {
            any_func_exit = true;
        }
        let mut protos = HashMap::new();
        scan_call_prototypes(&pf.ast, &mut protos)?;
        let edges = collect_call_edges(&pf.ast, &protos, &func_sigs, &addr_taken_order)?;
        adj.insert(fname.clone(), edges);
        func_protos.insert(fname.clone(), protos);
    }

    // Compute SCCs in reverse topological order (callees before callers).
    let sccs = tarjan_scc(&reach.order, &adj);
    let mut scc_map: HashMap<String, (usize, usize)> = HashMap::new();
    let mut any_recursive_scc = false;
    for (scc_id, members) in sccs.iter().enumerate() {
        let is_rec = members.len() > 1
            || adj
                .get(&members[0])
                .is_some_and(|es| es.iter().any(|e| e == &members[0]));
        if is_rec {
            any_recursive_scc = true;
            for (mi, m) in members.iter().enumerate() {
                scc_map.insert(m.clone(), (scc_id, mi));
            }
        }
    }
    let kernel_uses_func_exit = any_func_exit || any_recursive_scc;

    // Pack only module-scope `.const` initialized variables actually referenced
    // by the entry or a reachable `.func` into one constant byte table.
    let (const_offsets, const_bytes) = if mod_consts.is_empty() {
        (HashMap::new(), Vec::new())
    } else {
        pack_referenced_consts(&mod_consts, &ast, &reach)
    };
    // Pack initialized module-scope `.global` arrays proven read-only within
    // the entry into a resident device-memory table; any writable or
    // `.func`-referenced `.global` stays in `mod_globals` so referencing it
    // returns an explicit error.
    let (ro_global_offsets, ro_global_bytes) = if mod_ro_globals.is_empty() {
        (HashMap::new(), Vec::new())
    } else {
        pack_ro_globals(&mod_ro_globals, &ast, &reach, &mut mod_globals)
    };
    let uses_ro_globals = !ro_global_bytes.is_empty();
    let uses_smem_info = uses_smem_info || uses_ro_globals;

    let block_warps = opts.block_warps.max(1);
    let has_nax_mma = opts.use_nax_mma
        && (ast_has_nax_mma(&ast)
            || reach.order.iter().any(|f| ast_has_nax_mma(&reach.parsed[f].ast)));
    let static_tg_used = if shared_in_device { 0 } else { align_up(base_smem, 16) };
    let per_warp_tg_budget = MAX_THREADGROUP_BYTES.saturating_sub(static_tg_used) / block_warps;
    // Never spill `.shared` to slow device memory just for NAX staging: fall back
    // to `simdgroup_half8x8` when even a single 16x8x16 tile (1024 B/warp) doesn't fit.
    let active_nax_mma = has_nax_mma && per_warp_tg_budget >= 1024;
    let use_fp8_nax = active_nax_mma && opts.use_fp8_nax;
    let (nax_max_nb, nax_max_nk) = if active_nax_mma {
        let max_nb = if per_warp_tg_budget >= 2560 {
            4
        } else if per_warp_tg_budget >= 2048 {
            3
        } else if per_warp_tg_budget >= 1536 {
            2
        } else {
            1
        };
        let max_nk = if per_warp_tg_budget >= 2560 {
            3
        } else if per_warp_tg_budget >= 1792 {
            2
        } else {
            1
        };
        (max_nb, max_nk)
    } else {
        (1, 1)
    };

    let env = KernelEnv {
        shared_in_device,
        kernel_has_shared,
        kernel_uses_dyn_smem_size: uses_dyn_smem_size,
        kernel_uses_func_exit,
        use_nax_mma: active_nax_mma,
        nax_max_nb,
        nax_max_nk,
        consts: &const_offsets,
        ro_globals: &ro_global_offsets,
        globals: &mod_globals,
        funcs: &func_sigs,
        func_ids: &func_ids,
        addr_taken_order: &addr_taken_order,
        scc_map: &scc_map,
    };

    let mut helpers_msl = String::new();
    let mut funcs_hash = 0u64;
    let mut mma_tg_halves = 0usize;
    for bname in &reach.builtins {
        let sig = &func_sigs[bname];
        let bi = lookup_libdevice(bname).unwrap();
        funcs_hash = funcs_hash.rotate_left(11) ^ super::fatbin::fnv1a_64(bname.as_bytes());
        helpers_msl.push_str(&emit_libdevice_helper(&bi, sig, &env));
        helpers_msl.push('\n');
    }
    for (scc_id, members) in sccs.iter().enumerate() {
        for fname in members {
            let pf = &reach.parsed[fname];
            funcs_hash = funcs_hash.rotate_left(13)
                ^ super::fatbin::fnv1a_64(pf.raw_body.as_bytes())
                ^ super::fatbin::fnv1a_64(pf.raw_rets.as_bytes()).rotate_left(7)
                ^ super::fatbin::fnv1a_64(pf.raw_args.as_bytes()).rotate_left(23);
        }
        let is_rec = members.len() > 1
            || adj
                .get(&members[0])
                .is_some_and(|es| es.iter().any(|e| e == &members[0]));
        if is_rec {
            helpers_msl.push_str(&lower_recursive_scc(
                scc_id,
                members,
                &reach.parsed,
                &func_protos,
                &shared_layout,
                &env,
                &mut mma_tg_halves,
            )?);
            helpers_msl.push('\n');
        } else {
            let fname = &members[0];
            let pf = &reach.parsed[fname];
            let sig = &func_sigs[fname];
            helpers_msl.push_str(&lower_func(
                pf,
                sig,
                &shared_layout.map_for_func(fname),
                &shared_layout,
                &func_protos[fname],
                &env,
                &mut mma_tg_halves,
            )?);
            helpers_msl.push('\n');
        }
    }

    let mut ctx = EmitCtx::new(
        params,
        shared_layout.map_for_entry(),
        &shared_layout,
        false,
        &entry_protos,
        &env,
    );
    for d in entry_mem {
        if !d.is_shared {
            ctx.add_local(d)?;
        }
    }

    let (blocks, entry_decls) = ctx.lower_top_level(&ast)?;
    mma_tg_halves = mma_tg_halves.max(ctx.mma_tg_halves);
    if active_nax_mma {
        mma_tg_halves = align_up(mma_tg_halves.max(512), 16);
    }
    let mma_tg_bytes = if active_nax_mma {
        block_warps * mma_tg_halves * 2
    } else {
        0
    };
    let cfg_code = emit_structured_cfg(&blocks);

    let mut name_hash = super::fatbin::fnv1a_64(body_src.as_bytes())
        ^ super::fatbin::fnv1a_64(params_src.as_bytes()).rotate_left(17)
        ^ super::fatbin::fnv1a_64(name.as_bytes()).rotate_left(33);
    if !reach.order.is_empty() || !reach.builtins.is_empty() {
        name_hash ^= funcs_hash.rotate_left(5);
    }
    if shared_layout.has_dyn {
        name_hash ^= (shared_layout.dyn_offset as u64).rotate_left(41) ^ 0x517cc1b727220a95;
    }
    if shared_in_device {
        name_hash ^= 0x9e37_79b9_7f4a_7c15;
    }
    if kernel_uses_func_exit {
        name_hash ^= 0xbf58_476d_1ce4_e5b9;
    }
    if active_nax_mma {
        name_hash ^= (block_warps as u64).rotate_left(19)
            ^ (mma_tg_halves as u64).rotate_left(7)
            ^ if use_fp8_nax { 0x369d_ea0f_31a5_3f85 } else { 0 }
            ^ 0x94d0_49bb_1331_11eb;
    }
    if !const_bytes.is_empty() {
        name_hash ^= super::fatbin::fnv1a_64(&const_bytes).rotate_left(29);
    }
    if uses_ro_globals {
        name_hash ^= super::fatbin::fnv1a_64(&ro_global_bytes).rotate_left(37)
            ^ 0x2545_f491_4f6c_dd1d;
    }
    let msl_name = format!(
        "ptx_{}_{:016x}",
        super::TRANSLATOR_VERSION,
        name_hash
    );
    let mut msl = String::with_capacity(body_src.len() * 2 + helpers_msl.len() + const_bytes.len() * 4 + 4096);
    if active_nax_mma {
        if use_fp8_nax {
            msl.push_str("#define PTX_USE_FP8_MPP 1\n");
        }
        msl.push_str(NAX_MMA_INCLUDES);
    }
    // Keep small kernels (e.g. DLSS-G <= 32, DLSS CNN <= 64 MMA calls) inlined
    // for zero call overhead; outline huge unrolled Transformer kernels (500–
    // 1,600+ MMA calls) so AGX compilation stays ~2s instead of going quadratic.
    let mma_calls = cfg_code.matches("ptx_mma_").count() + helpers_msl.matches("ptx_mma_").count();
    if mma_calls > 64 {
        msl.push_str("#define PTX_MMA_ATTR __attribute__((noinline))\n");
    } else {
        msl.push_str("#define PTX_MMA_ATTR inline\n");
    }
    msl.push_str(MSL_PREAMBLE);
    let needs_f64 = cfg_code.contains("ptx_f64_")
        || cfg_code.contains("ptx_f32_to_f64")
        || cfg_code.contains("ptx_u64_to_f64")
        || cfg_code.contains("ptx_i64_to_f64")
        || helpers_msl.contains("ptx_f64_")
        || helpers_msl.contains("ptx_f32_to_f64")
        || helpers_msl.contains("ptx_u64_to_f64")
        || helpers_msl.contains("ptx_i64_to_f64");
    if needs_f64 {
        msl.push_str(F64_HELPERS);
    }
    if !const_bytes.is_empty() {
        let aligned = align_up(const_bytes.len(), 16);
        let _ = writeln!(msl, "static constant uchar _cmem[{aligned}] __attribute__((aligned(16))) = {{");
        for chunk in const_bytes.chunks(16) {
            msl.push_str("    ");
            for (ci, &b) in chunk.iter().enumerate() {
                if ci > 0 {
                    msl.push(',');
                }
                let _ = write!(msl, "{b}u");
            }
            msl.push_str(",\n");
        }
        msl.push_str("};\n\n");
    }
    if active_nax_mma {
        msl.push_str(NAX_MMA_HELPERS);
        let _ = writeln!(msl, "static constant uint _MMA_TG_STRIDE = {mma_tg_halves}u;\n");
    }
    if uses_smem_info {
        if uses_ro_globals {
            msl.push_str("struct CubinSmemInfo { uint32_t dyn_bytes; uint32_t tg_stride; uint64_t ro_globals_va; };\n\n");
        } else {
            msl.push_str("struct CubinSmemInfo { uint32_t dyn_bytes; uint32_t tg_stride; };\n\n");
        }
    }
    if shared_in_device {
        msl.push_str(DEVICE_LDMATRIX_HELPERS);
    }
    if !helpers_msl.is_empty() {
        msl.push_str(&helpers_msl);
    }
    let _ = writeln!(msl, "// PTX entry: {name}");
    let _ = writeln!(msl, "kernel void {msl_name}(");
    msl.push_str("    constant uchar* _params [[buffer(0)]],\n");
    msl.push_str("    constant CudaObjTable& _objs [[buffer(1)]],\n");
    if uses_smem_info {
        msl.push_str("    constant CubinSmemInfo& _smem_info [[buffer(2)]],\n");
    }
    if shared_in_device {
        msl.push_str("    device uchar* _smem_pool [[buffer(3)]],\n");
    } else if uses_dynamic_shared {
        msl.push_str("    threadgroup uchar* _smem [[threadgroup(0)]],\n");
    }
    msl.push_str("    uint3 _tid [[thread_position_in_threadgroup]],\n");
    msl.push_str("    uint3 _ntid [[threads_per_threadgroup]],\n");
    msl.push_str("    uint3 _ctaid [[threadgroup_position_in_grid]],\n");
    msl.push_str("    uint3 _nctaid [[threadgroups_per_grid]],\n");
    msl.push_str("    uint _lane [[thread_index_in_simdgroup]],\n");
    msl.push_str("    uint _warp [[simdgroup_index_in_threadgroup]],\n");
    msl.push_str("    uint _nwarp [[simdgroups_per_threadgroup]]\n");
    msl.push_str(") {\n");
    msl.push_str("    (void)_params; (void)_objs; (void)_tid; (void)_ntid; (void)_ctaid; (void)_nctaid; (void)_lane; (void)_warp; (void)_nwarp;\n");
    if uses_smem_info {
        msl.push_str("    (void)_smem_info;\n");
    }
    if uses_dyn_smem_size {
        msl.push_str("    uint32_t _dyn_smem_size = _smem_info.dyn_bytes; (void)_dyn_smem_size;\n");
    }
    if uses_ro_globals {
        msl.push_str("    uint64_t _ro_globals_va = _smem_info.ro_globals_va; (void)_ro_globals_va;\n");
    }
    if shared_in_device {
        msl.push_str("    uint64_t _tg_linear = uint64_t(_ctaid.x) + uint64_t(_nctaid.x) * (uint64_t(_ctaid.y) + uint64_t(_nctaid.y) * uint64_t(_ctaid.z));\n");
        msl.push_str("    device uchar* _smem = _smem_pool + _tg_linear * uint64_t(_smem_info.tg_stride); (void)_smem;\n");
    } else if uses_dynamic_shared {
        msl.push_str("    (void)_smem;\n");
    } else if shared_layout.static_bytes > 0 {
        let aligned = align_up(shared_layout.static_bytes, 16);
        let _ = writeln!(
            msl,
            "    threadgroup uchar _smem[{aligned}] __attribute__((aligned(16)));"
        );
    }
    if active_nax_mma {
        let total_halves = block_warps * mma_tg_halves;
        let _ = writeln!(
            msl,
            "    threadgroup half _mma_tg[{total_halves}] __attribute__((aligned(16))); (void)_mma_tg;"
        );
    }
    if kernel_uses_func_exit {
        msl.push_str("    bool _exited = false; (void)_exited;\n");
    }
    if ctx.local_bytes > 0 {
        let aligned = align_up(ctx.local_bytes, 16);
        let _ = writeln!(
            msl,
            "    thread uchar _lmem[{aligned}] __attribute__((aligned(16)));"
        );
    }
    if ctx.uses_spl {
        msl.push_str("    uint64_t _spl = 0ull;\n");
    }
    msl.push_str(&entry_decls);
    msl.push_str(&cfg_code);
    msl.push_str("}\n");

    Ok(TranslatedKernel {
        entry_name: name,
        msl_name,
        msl,
        param_bytes,
        shared_bytes: shared_layout.static_bytes,
        dyn_shared_offset: if shared_layout.has_dyn { shared_layout.dyn_offset } else { 0 },
        uses_dynamic_shared,
        uses_device_shared: shared_in_device,
        uses_smem_info,
        uses_nax_mma: active_nax_mma,
        mma_tg_bytes,
        local_bytes: ctx.local_bytes,
        ro_global_bytes,
        max_threads,
    })
}

const F64_HELPERS: &str = r#"// Software IEEE-754 binary64 (round-to-nearest-even, full exponent range, subnormals).
static inline uint64_t ptx_f64_norm(uint64_t bits, int fraction, int bias, thread int& exponent) {
    int field = int(bits >> fraction);
    uint64_t leading = 1ull << fraction;
    uint64_t sig = (bits & (leading - 1ull)) | (field ? leading : 0ull);
    int shift = int(metal::clz(sig));
    exponent = metal::max(field, 1) - bias + (63 - shift - fraction);
    return sig << shift;
}

static inline uint64_t ptx_f64_round_even(uint64_t sig, int shift) {
    if (shift > 64) return 0ull;
    if (shift == 64) return uint64_t(sig > (1ull << 63u));
    uint64_t kept = sig >> shift;
    uint64_t halfway = 1ull << (shift - 1);
    uint64_t tail = sig & ((1ull << shift) - 1ull);
    return kept + uint64_t(tail > halfway || (tail == halfway && (kept & 1ull) != 0ull));
}

static inline uint64_t ptx_f64_pack(uint64_t sig, int exponent, int fraction, int bias) {
    int field = exponent + bias;
    int infinity = 2 * bias + 1;
    if (field >= infinity) return uint64_t(infinity) << fraction;
    int shift = 63 - fraction + metal::max(1 - field, 0);
    return (uint64_t(metal::max(field - 1, 0)) << fraction) + ptx_f64_round_even(sig, shift);
}

static inline bool ptx_f64_is_nan(uint64_t a) {
    return (a & 0x7fffffffffffffffull) > 0x7ff0000000000000ull;
}

static inline uint64_t ptx_f64_order_key(uint64_t a) {
    return (a >> 63u) ? ~a : (a ^ 0x8000000000000000ull);
}

static inline uint32_t ptx_f64_cmp_mask(uint64_t a, uint64_t b) {
    if (ptx_f64_is_nan(a) || ptx_f64_is_nan(b)) return 8u;
    if (((a | b) & 0x7fffffffffffffffull) == 0ull) return 2u;
    uint64_t ka = ptx_f64_order_key(a);
    uint64_t kb = ptx_f64_order_key(b);
    return (ka < kb) ? 1u : ((ka > kb) ? 4u : 2u);
}

static inline uint64_t ptx_f64_min(uint64_t a, uint64_t b) {
    if (ptx_f64_is_nan(a)) return ptx_f64_is_nan(b) ? (a | (1ull << 51u)) : b;
    if (ptx_f64_is_nan(b)) return a;
    return ptx_f64_order_key(a) <= ptx_f64_order_key(b) ? a : b;
}

static inline uint64_t ptx_f64_max(uint64_t a, uint64_t b) {
    if (ptx_f64_is_nan(a)) return ptx_f64_is_nan(b) ? (a | (1ull << 51u)) : b;
    if (ptx_f64_is_nan(b)) return a;
    return ptx_f64_order_key(a) >= ptx_f64_order_key(b) ? a : b;
}

static inline uint64_t ptx_f64_sat(uint64_t a) {
    if (ptx_f64_is_nan(a) || (a >> 63u) != 0ull) return 0ull;
    return a > 0x3ff0000000000000ull ? 0x3ff0000000000000ull : a;
}

static inline uint64_t ptx_f64_add(uint64_t a, uint64_t b) {
    constexpr uint64_t signBit = 1ull << 63u, inf = 0x7ff0000000000000ull, quiet = 1ull << 51u;
    uint64_t sa = a & signBit, sb = b & signBit;
    uint64_t ax = a & ~signBit, bx = b & ~signBit;
    if (ax > inf) return a | quiet;
    if (bx > inf) return b | quiet;
    if (ax == inf && bx == inf) return (sa == sb) ? a : (inf | quiet);
    if (ax == inf) return a;
    if (bx == inf) return b;
    if (ax == 0ull && bx == 0ull) return sa & sb;
    if (ax == 0ull) return b;
    if (bx == 0ull) return a;
    if (ax < bx) {
        uint64_t tx = ax; ax = bx; bx = tx;
        uint64_t ts = sa; sa = sb; sb = ts;
    }
    if (sa != sb && ax == bx) return 0ull;
    int ea, eb;
    uint64_t ma = ptx_f64_norm(ax, 52, 1023, ea) >> 1u; // bit 62, 10 trailing zero bits
    uint64_t mb = ptx_f64_norm(bx, 52, 1023, eb) >> 1u;
    int diff = ea - eb;
    uint64_t mbs = (diff >= 64) ? 1ull : ((diff == 0) ? mb : ((mb >> diff) | uint64_t((mb << (64 - diff)) != 0ull)));
    uint64_t res = (sa == sb) ? (ma + mbs) : (ma - mbs);
    int lz = int(metal::clz(res));
    return sa | ptx_f64_pack(res << lz, ea + (1 - lz), 52, 1023);
}

static inline uint64_t ptx_f64_sub(uint64_t a, uint64_t b) {
    return ptx_f64_add(a, b ^ (1ull << 63u));
}

static inline uint64_t ptx_f64_mul(uint64_t a, uint64_t b) {
    constexpr uint64_t signBit = 1ull << 63u, inf = 0x7ff0000000000000ull, quiet = 1ull << 51u;
    uint64_t sign = (a ^ b) & signBit;
    uint64_t x = a & ~signBit, y = b & ~signBit;
    if (x > inf) return a | quiet;
    if (y > inf) return b | quiet;
    if (x == inf || y == inf) return (x == 0ull || y == 0ull) ? (inf | quiet) : (sign | inf);
    if (x == 0ull || y == 0ull) return sign;
    int ex, ey;
    x = ptx_f64_norm(x, 52, 1023, ex);
    y = ptx_f64_norm(y, 52, 1023, ey);
    uint64_t hi = metal::mulhi(x, y), lo = x * y;
    int carry = int(hi >> 63u);
    uint64_t sig = (hi << (1 - carry)) | uint64_t(lo != 0ull);
    return sign | ptx_f64_pack(sig, ex + ey + carry, 52, 1023);
}

static inline uint64_t ptx_f64_div(uint64_t a, uint64_t b) {
    constexpr uint64_t signBit = 1ull << 63u, inf = 0x7ff0000000000000ull, quiet = 1ull << 51u;
    uint64_t sign = (a ^ b) & signBit;
    uint64_t ax = a & ~signBit, bx = b & ~signBit;
    if (ax > inf) return a | quiet;
    if (bx > inf) return b | quiet;
    if ((ax == inf && bx == inf) || (ax == 0ull && bx == 0ull)) return inf | quiet;
    if (ax == inf || bx == 0ull) return sign | inf;
    if (ax == 0ull || bx == inf) return sign;
    int ea, eb;
    uint64_t ma = ptx_f64_norm(ax, 52, 1023, ea) >> 11u;
    uint64_t mb = ptx_f64_norm(bx, 52, 1023, eb) >> 11u;
    int e = ea - eb;
    if (ma < mb) { ma <<= 1u; e -= 1; }
    uint64_t q = 0ull, rem = ma;
    for (int i = 0; i < 55; ++i) {
        q <<= 1u;
        if (rem >= mb) { rem -= mb; q |= 1ull; }
        rem <<= 1u;
    }
    uint64_t sig = (q << 9u) | uint64_t(rem != 0ull);
    return sign | ptx_f64_pack(sig, e, 52, 1023);
}

static inline uint64_t ptx_f64_sqrt(uint64_t a) {
    constexpr uint64_t signBit = 1ull << 63u, inf = 0x7ff0000000000000ull, quiet = 1ull << 51u;
    uint64_t ax = a & ~signBit;
    if (ax > inf) return a | quiet;
    if (ax == 0ull) return a;
    if ((a & signBit) != 0ull) return inf | quiet;
    if (ax == inf) return a;
    int ea;
    uint64_t ma = ptx_f64_norm(ax, 52, 1023, ea) >> 11u;
    if ((ea & 1) != 0) { ma <<= 1u; ea -= 1; }
    uint64_t q = 0ull, rem = 0ull;
    for (int k = 0; k < 55; ++k) {
        uint64_t pair = (k < 27) ? ((ma >> (52 - 2 * k)) & 3ull) : 0ull;
        rem = (rem << 2u) | pair;
        uint64_t trial = (q << 2u) | 1ull;
        q <<= 1u;
        if (rem >= trial) { rem -= trial; q |= 1ull; }
    }
    uint64_t sig = (q << 9u) | uint64_t(rem != 0ull);
    return ptx_f64_pack(sig, ea >> 1, 52, 1023);
}

static inline float ptx_f64_to_f32(uint64_t bits) {
    constexpr uint64_t inf = 0x7ff0000000000000ull;
    uint32_t sign = uint32_t((bits >> 32u) & 0x80000000ull);
    uint64_t x = bits & 0x7fffffffffffffffull;
    if (x == 0ull) return as_type<float>(sign);
    if (x >= inf) {
        uint32_t payload = x == inf ? 0u : (0x00400000u | uint32_t((x - inf) >> 29u));
        return as_type<float>(sign | 0x7f800000u | payload);
    }
    int e;
    uint64_t sig = ptx_f64_norm(x, 52, 1023, e);
    return as_type<float>(sign | uint32_t(ptx_f64_pack(sig, e, 23, 127)));
}

static inline half ptx_f64_to_f16(uint64_t bits) {
    constexpr uint64_t inf = 0x7ff0000000000000ull;
    uint16_t sign = uint16_t((bits >> 48u) & 0x8000ull);
    uint64_t x = bits & 0x7fffffffffffffffull;
    if (x == 0ull) return as_type<half>(sign);
    if (x >= inf) {
        uint16_t payload = x == inf ? uint16_t(0u) : uint16_t(0x0200u | uint16_t((x - inf) >> 42u));
        return as_type<half>(uint16_t(sign | 0x7c00u | payload));
    }
    int e;
    uint64_t sig = ptx_f64_norm(x, 52, 1023, e);
    return as_type<half>(uint16_t(sign | uint16_t(ptx_f64_pack(sig, e, 10, 15))));
}

static inline uint64_t ptx_f32_to_f64(float x) {
    uint32_t bits = as_type<uint32_t>(x);
    uint64_t sign = uint64_t(bits & 0x80000000u) << 32u;
    uint32_t ax = bits & 0x7fffffffu;
    if (ax == 0u) return sign;
    if (ax >= 0x7f800000u) {
        uint64_t payload = ax == 0x7f800000u ? 0ull : ((uint64_t(ax & 0x007fffffu) << 29u) | (1ull << 51u));
        return sign | 0x7ff0000000000000ull | payload;
    }
    int e;
    uint64_t sig = ptx_f64_norm(uint64_t(ax), 23, 127, e);
    return sign | ((uint64_t(e + 1022) << 52u) + (sig >> 11u));
}

static inline uint64_t ptx_u64_to_f64(uint64_t v) {
    if (v == 0ull) return 0ull;
    int lz = int(metal::clz(v));
    return ptx_f64_pack(v << lz, 63 - lz, 52, 1023);
}

static inline uint64_t ptx_i64_to_f64(int64_t v) {
    uint64_t sign = v < 0 ? (1ull << 63u) : 0ull;
    uint64_t mag = v < 0 ? (0ull - uint64_t(v)) : uint64_t(v);
    return sign | ptx_u64_to_f64(mag);
}

"#;

const NAX_MMA_INCLUDES: &str = r#"#include <metal_stdlib>
#if defined(__HAVE_TENSOR__)
#include <metal_tensor>
#include <MetalPerformancePrimitives/MetalPerformancePrimitives.h>
#endif
#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
#include <metal_packed_numeric>
#endif
"#;

const NAX_MMA_HELPERS: &str = r#"template <int NB, int NK>
static PTX_MMA_ATTR void ptx_mma_nax_16_f16(
    threadgroup half* tg,
    thread const uint32_t* a,
    thread const uint32_t* b,
    thread uint32_t* cd,
    uint lane
) {
#if defined(__HAVE_TENSOR__)
    constexpr int M = 16;
    constexpr int N = NB * 8;
    constexpr int K = NK * 16;
    threadgroup half* sa = tg;
    threadgroup half* sb = sa + M * K;
    threadgroup half* sc = sb + N * K;
    uint g = lane >> 2u;
    uint t = lane & 3u;
    #pragma clang loop unroll(full)
    for (int ks = 0; ks < NK; ++ks) {
        uint k0 = uint(ks) * 16u + t * 2u;
        *(threadgroup uint32_t*)(sa + g * uint(K) + k0) = a[ks * 4 + 0];
        *(threadgroup uint32_t*)(sa + (g + 8u) * uint(K) + k0) = a[ks * 4 + 1];
        *(threadgroup uint32_t*)(sa + g * uint(K) + k0 + 8u) = a[ks * 4 + 2];
        *(threadgroup uint32_t*)(sa + (g + 8u) * uint(K) + k0 + 8u) = a[ks * 4 + 3];
        #pragma clang loop unroll(full)
        for (int ns = 0; ns < NB; ++ns) {
            uint n = uint(ns) * 8u + g;
            *(threadgroup uint32_t*)(sb + n * uint(K) + k0) = b[(ks * NB + ns) * 2 + 0];
            *(threadgroup uint32_t*)(sb + n * uint(K) + k0 + 8u) = b[(ks * NB + ns) * 2 + 1];
        }
    }
    #pragma clang loop unroll(full)
    for (int ns = 0; ns < NB; ++ns) {
        uint n0 = uint(ns) * 8u + t * 2u;
        *(threadgroup uint32_t*)(sc + g * uint(N) + n0) = cd[ns * 2 + 0];
        *(threadgroup uint32_t*)(sc + (g + 8u) * uint(N) + n0) = cd[ns * 2 + 1];
    }
    simdgroup_barrier(mem_flags::mem_threadgroup);
    constexpr auto desc = mpp::tensor_ops::matmul2d_descriptor(
        M, N, K, false, true, false,
        mpp::tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    mpp::tensor_ops::matmul2d<desc, metal::execution_simdgroup> op;
    auto tA = metal::tensor<threadgroup half, metal::extents<int, K, M>, metal::tensor_inline>(
        sa, metal::extents<int, K, M>());
    auto tB = metal::tensor<threadgroup half, metal::extents<int, K, N>, metal::tensor_inline>(
        sb, metal::extents<int, K, N>());
    auto tC = metal::tensor<threadgroup half, metal::extents<int, N, M>, metal::tensor_inline>(
        sc, metal::extents<int, N, M>());
    op.run(tA, tB, tC);
    simdgroup_barrier(mem_flags::mem_threadgroup);
    #pragma clang loop unroll(full)
    for (int ns = 0; ns < NB; ++ns) {
        uint n0 = uint(ns) * 8u + t * 2u;
        cd[ns * 2 + 0] = *(threadgroup uint32_t*)(sc + g * uint(N) + n0);
        cd[ns * 2 + 1] = *(threadgroup uint32_t*)(sc + (g + 8u) * uint(N) + n0);
    }
#else
    (void)tg;
    for (int ks = 0; ks < NK; ++ks) {
        for (int ns = 0; ns < NB; ++ns) {
            uint2 d = ptx_mma_m16n8k16_f16(
                a[ks * 4 + 0], a[ks * 4 + 1], a[ks * 4 + 2], a[ks * 4 + 3],
                b[(ks * NB + ns) * 2 + 0], b[(ks * NB + ns) * 2 + 1],
                cd[ns * 2 + 0], cd[ns * 2 + 1], lane);
            cd[ns * 2 + 0] = d.x;
            cd[ns * 2 + 1] = d.y;
        }
    }
#endif
}

static PTX_MMA_ATTR uint2 ptx_mma_nax_e4m3_16n8k32_f16(
    threadgroup half* tg,
    uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3,
    uint32_t b0, uint32_t b1,
    uint32_t c0, uint32_t c1,
    uint lane
) {
#if defined(__HAVE_TENSOR__) && defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__) && defined(PTX_USE_FP8_MPP)
    threadgroup uchar* base = (threadgroup uchar*)tg;
    threadgroup uchar* sa = base;         // 16 x 32 bytes = 512 B
    threadgroup uchar* sb = base + 512u;  // 8 x 32 bytes  = 256 B
    threadgroup half* sc = (threadgroup half*)(base + 768u); // 16 x 8 halves = 256 B (total 1024 B)
    uint g = lane >> 2u;
    uint t = lane & 3u;
    *(threadgroup uint32_t*)(sa + g * 32u + t * 4u) = a0;
    *(threadgroup uint32_t*)(sa + (g + 8u) * 32u + t * 4u) = a1;
    *(threadgroup uint32_t*)(sa + g * 32u + t * 4u + 16u) = a2;
    *(threadgroup uint32_t*)(sa + (g + 8u) * 32u + t * 4u + 16u) = a3;
    *(threadgroup uint32_t*)(sb + g * 32u + t * 4u) = b0;
    *(threadgroup uint32_t*)(sb + g * 32u + t * 4u + 16u) = b1;
    *(threadgroup uint32_t*)(sc + g * 8u + t * 2u) = c0;
    *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u) = c1;
    simdgroup_barrier(mem_flags::mem_threadgroup);
    constexpr auto desc = mpp::tensor_ops::matmul2d_descriptor(
        16, 8, 32, false, true, false,
        mpp::tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    mpp::tensor_ops::matmul2d<desc, metal::execution_simdgroup> op;
    auto tA = metal::tensor<threadgroup metal::metal_fp8_e4m3_format, metal::dextents<int, 2>, metal::tensor_inline>(
        sa, metal::dextents<int, 2>(32, 16));
    auto tB = metal::tensor<threadgroup metal::metal_fp8_e4m3_format, metal::dextents<int, 2>, metal::tensor_inline>(
        sb, metal::dextents<int, 2>(32, 8));
    auto tC = metal::tensor<threadgroup half, metal::extents<int, 8, 16>, metal::tensor_inline>(
        sc, metal::extents<int, 8, 16>());
    op.run(tA, tB, tC);
    simdgroup_barrier(mem_flags::mem_threadgroup);
    uint32_t d0 = *(threadgroup uint32_t*)(sc + g * 8u + t * 2u);
    uint32_t d1 = *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u);
    return uint2(d0, d1);
#else
    // Lane t holds k = t*4 .. t*4+3 (4 E4M3 bytes per u32); stage widened half2
    // directly into sa[16x16], sb[8x16] for k=0..15 then k=16..31.
    threadgroup half* sa = tg;
    threadgroup half* sb = sa + 256u;
    threadgroup half* sc = sb + 128u;
    uint g = lane >> 2u;
    uint t = lane & 3u;
    *(threadgroup uint32_t*)(sc + g * 8u + t * 2u) = c0;
    *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u) = c1;
    // k = 0..15 from a0, a1, b0
    *(threadgroup uint32_t*)(sa + g * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(a0 & 0xffffu));
    *(threadgroup uint32_t*)(sa + g * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(a0 >> 16u));
    *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(a1 & 0xffffu));
    *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(a1 >> 16u));
    *(threadgroup uint32_t*)(sb + g * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(b0 & 0xffffu));
    *(threadgroup uint32_t*)(sb + g * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(b0 >> 16u));
    simdgroup_barrier(mem_flags::mem_threadgroup);
#if defined(__HAVE_TENSOR__)
    constexpr auto desc = mpp::tensor_ops::matmul2d_descriptor(
        16, 8, 16, false, true, false,
        mpp::tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    mpp::tensor_ops::matmul2d<desc, metal::execution_simdgroup> op;
    auto tA = metal::tensor<threadgroup half, metal::extents<int, 16, 16>, metal::tensor_inline>(
        sa, metal::extents<int, 16, 16>());
    auto tB = metal::tensor<threadgroup half, metal::extents<int, 16, 8>, metal::tensor_inline>(
        sb, metal::extents<int, 16, 8>());
    auto tC = metal::tensor<threadgroup half, metal::extents<int, 8, 16>, metal::tensor_inline>(
        sc, metal::extents<int, 8, 16>());
    op.run(tA, tB, tC);
#else
    {
        uint32_t ka0 = *(threadgroup uint32_t*)(sa + g * 16u + t * 2u);
        uint32_t ka1 = *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 2u);
        uint32_t ka2 = *(threadgroup uint32_t*)(sa + g * 16u + t * 2u + 8u);
        uint32_t ka3 = *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 2u + 8u);
        uint32_t kb0 = *(threadgroup uint32_t*)(sb + g * 16u + t * 2u);
        uint32_t kb1 = *(threadgroup uint32_t*)(sb + g * 16u + t * 2u + 8u);
        uint2 md = ptx_mma_m16n8k16_f16(ka0, ka1, ka2, ka3, kb0, kb1, c0, c1, lane);
        *(threadgroup uint32_t*)(sc + g * 8u + t * 2u) = md.x;
        *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u) = md.y;
    }
#endif
    simdgroup_barrier(mem_flags::mem_threadgroup);
    // k = 16..31 from a2, a3, b1
    *(threadgroup uint32_t*)(sa + g * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(a2 & 0xffffu));
    *(threadgroup uint32_t*)(sa + g * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(a2 >> 16u));
    *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(a3 & 0xffffu));
    *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(a3 >> 16u));
    *(threadgroup uint32_t*)(sb + g * 16u + t * 4u) = ptx_e4m3x2_to_f16x2(uint16_t(b1 & 0xffffu));
    *(threadgroup uint32_t*)(sb + g * 16u + t * 4u + 2u) = ptx_e4m3x2_to_f16x2(uint16_t(b1 >> 16u));
    simdgroup_barrier(mem_flags::mem_threadgroup);
#if defined(__HAVE_TENSOR__)
    op.run(tA, tB, tC);
#else
    {
        uint32_t ka0 = *(threadgroup uint32_t*)(sa + g * 16u + t * 2u);
        uint32_t ka1 = *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 2u);
        uint32_t ka2 = *(threadgroup uint32_t*)(sa + g * 16u + t * 2u + 8u);
        uint32_t ka3 = *(threadgroup uint32_t*)(sa + (g + 8u) * 16u + t * 2u + 8u);
        uint32_t kb0 = *(threadgroup uint32_t*)(sb + g * 16u + t * 2u);
        uint32_t kb1 = *(threadgroup uint32_t*)(sb + g * 16u + t * 2u + 8u);
        uint32_t cc0 = *(threadgroup uint32_t*)(sc + g * 8u + t * 2u);
        uint32_t cc1 = *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u);
        uint2 md = ptx_mma_m16n8k16_f16(ka0, ka1, ka2, ka3, kb0, kb1, cc0, cc1, lane);
        *(threadgroup uint32_t*)(sc + g * 8u + t * 2u) = md.x;
        *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u) = md.y;
    }
#endif
    simdgroup_barrier(mem_flags::mem_threadgroup);
    return uint2(*(threadgroup uint32_t*)(sc + g * 8u + t * 2u), *(threadgroup uint32_t*)(sc + (g + 8u) * 8u + t * 2u));
#endif
}

"#;

const DEVICE_LDMATRIX_HELPERS: &str = r#"static inline uint32_t ptx_ldmatrix_m8n8(device const uchar* smem, uint32_t addr, uint lane, uint m) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint32_t row_addr = simd_shuffle(addr, m * 8u + g);
    return *(device const uint32_t*)(smem + row_addr + t * 4u);
}

static inline uint32_t ptx_ldmatrix_m8n8_trans(device const uchar* smem, uint32_t addr, uint lane, uint m) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint32_t r0 = simd_shuffle(addr, m * 8u + t * 2u);
    uint32_t r1 = simd_shuffle(addr, m * 8u + t * 2u + 1u);
    uint16_t lo = *(device const uint16_t*)(smem + r0 + g * 2u);
    uint16_t hi = *(device const uint16_t*)(smem + r1 + g * 2u);
    return uint32_t(lo) | (uint32_t(hi) << 16u);
}

"#;

struct ConstDecl {
    name: String,
    align: usize,
    bytes: Vec<u8>,
}

fn scan_ptx_module<'a>(
    clean: &'a str,
    want: Option<&str>,
    collect_globals: bool,
    mod_shared: &mut Vec<MemDecl>,
    mod_consts: &mut Vec<ConstDecl>,
    mod_ro_globals: &mut Vec<ConstDecl>,
    mod_globals: &mut HashSet<String>,
    raw_funcs: &mut HashMap<String, RawFunc<'a>>,
) -> Result<Option<(String, &'a str, &'a str, &'a str)>, String> {
    let mut scan = 0usize;
    let mut chosen: Option<(String, &'a str, &'a str, &'a str)> = None;
    while scan < clean.len() {
        let next_entry = find_keyword(clean, scan, ".entry");
        let next_func = find_keyword(clean, scan, ".func");
        let (is_entry, idx) = match (next_entry, next_func) {
            (Some(e), Some(f)) => {
                if e < f { (true, e) } else { (false, f) }
            }
            (Some(e), None) => (true, e),
            (None, Some(f)) => (false, f),
            (None, None) => {
                if collect_globals {
                    collect_shared_decls_in_slice(&clean[scan..], mod_shared)?;
                    collect_const_decls_in_slice(&clean[scan..], mod_consts, mod_ro_globals, mod_globals)?;
                }
                break;
            }
        };
        if collect_globals {
            collect_shared_decls_in_slice(&clean[scan..idx], mod_shared)?;
            collect_const_decls_in_slice(&clean[scan..idx], mod_consts, mod_ro_globals, mod_globals)?;
        }
        if is_entry {
            let name_start = skip_ws(clean, idx + 6);
            let (name, name_end) = read_ident(clean, name_start);
            let lp = skip_ws(clean, name_end);
            if clean.as_bytes().get(lp) != Some(&b'(') {
                return Err(format!("expected '(' after .entry {name}"));
            }
            let rp = match_delim(clean, lp, b'(', b')')
                .ok_or_else(|| format!("unterminated parameter list for .entry {name}"))?;
            let params_src = &clean[lp + 1..rp];
            let lb = clean[rp + 1..]
                .find('{')
                .map(|o| rp + 1 + o)
                .ok_or_else(|| format!("missing '{{' body for .entry {name}"))?;
            let header_dirs = &clean[rp + 1..lb];
            let rb = match_delim(clean, lb, b'{', b'}')
                .ok_or_else(|| format!("unterminated body for .entry {name}"))?;
            let body_src = &clean[lb + 1..rb];
            if chosen.is_none() && (want.is_none() || want == Some(name)) {
                chosen = Some((name.to_string(), params_src, header_dirs, body_src));
            }
            scan = rb + 1;
        } else {
            let mut p = skip_ws(clean, idx + 5);
            let rets_src = if clean.as_bytes().get(p) == Some(&b'(') {
                let rp = match_delim(clean, p, b'(', b')')
                    .ok_or_else(|| "unterminated return list for .func".to_string())?;
                let slice = &clean[p + 1..rp];
                p = skip_ws(clean, rp + 1);
                slice
            } else {
                ""
            };
            let (fname, name_end) = read_ident(clean, p);
            if fname.is_empty() {
                return Err("expected identifier after .func".into());
            }
            let lp = skip_ws(clean, name_end);
            let (args_src, after_args) = if clean.as_bytes().get(lp) == Some(&b'(') {
                let rp = match_delim(clean, lp, b'(', b')')
                    .ok_or_else(|| format!("unterminated parameter list for .func {fname}"))?;
                (&clean[lp + 1..rp], rp + 1)
            } else {
                ("", name_end)
            };
            let tail = &clean[after_args..];
            let semi = tail.find(';').map(|o| after_args + o);
            let lbrace = tail.find('{').map(|o| after_args + o);
            match (semi, lbrace) {
                (Some(s), Some(b)) if s < b => scan = s + 1,
                (Some(s), None) => scan = s + 1,
                (_, Some(lb)) => {
                    let rb = match_delim(clean, lb, b'{', b'}')
                        .ok_or_else(|| format!("unterminated body for .func {fname}"))?;
                    raw_funcs.insert(
                        fname.to_string(),
                        RawFunc {
                            name: fname.to_string(),
                            rets_src,
                            args_src,
                            body_src: &clean[lb + 1..rb],
                        },
                    );
                    scan = rb + 1;
                }
                (None, None) => {
                    return Err(format!("missing ';' or '{{' after .func {fname}"));
                }
            }
        }
    }
    Ok(chosen)
}

// ---------------------------------------------------------------------------
// Text scanning helpers
// ---------------------------------------------------------------------------

fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'%')
}

fn skip_ws(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_ident(s: &str, start: usize) -> (&str, usize) {
    let b = s.as_bytes();
    let mut i = start;
    while i < b.len() && is_ident_char(b[i]) {
        i += 1;
    }
    (&s[start..i], i)
}

fn find_keyword(s: &str, from: usize, kw: &str) -> Option<usize> {
    let b = s.as_bytes();
    let kb = kw.as_bytes();
    let mut i = from;
    while i + kb.len() <= b.len() {
        if &b[i..i + kb.len()] == kb {
            let left_ok = i == 0 || (!is_ident_char(b[i - 1]) && b[i - 1] != b'.');
            let right_ok =
                i + kb.len() == b.len() || (!is_ident_char(b[i + kb.len()]) && b[i + kb.len()] != b'.');
            if left_ok && right_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn match_delim(s: &str, open_pos: usize, open: u8, close: u8) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_pos;
    while i < b.len() {
        if b[i] == open {
            depth += 1;
        } else if b[i] == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn align_up(v: usize, a: usize) -> usize {
    let a = a.max(1);
    (v + a - 1) & !(a - 1)
}

fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut brace = 0usize;
    let mut brack = 0usize;
    let mut paren = 0usize;
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'[' => brack += 1,
            b']' => brack = brack.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            _ if c == sep && brace == 0 && brack == 0 && paren == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_maxntid(dirs: &str) -> Option<[u32; 3]> {
    for kw in [".reqntid", ".maxntid"] {
        if let Some(idx) = find_keyword(dirs, 0, kw) {
            let rest = dirs[idx + kw.len()..].trim();
            let mut vals = [1u32; 3];
            let mut n = 0;
            for tok in rest.split([',', ' ', '\t', '\r', '\n', ';']) {
                if tok.is_empty() {
                    continue;
                }
                if tok.starts_with('.') {
                    break;
                }
                if let Ok(v) = tok.parse::<u32>() {
                    if n < 3 {
                        vals[n] = v.max(1);
                        n += 1;
                    }
                }
            }
            if n > 0 {
                return Some(vals);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// AST & parameter / memory declaration parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ParamSpec {
    name: String,
    is_reg: bool,
    offset: usize,
    size: usize,
    elem_ty: ValTy,
}

#[derive(Debug, Clone)]
struct ParamInfo {
    offset: usize,
    #[allow(dead_code)]
    size: usize,
}

#[derive(Debug, Clone)]
struct LocalParam {
    msl_name: String,
    #[allow(dead_code)]
    size: usize,
}

#[derive(Debug, Clone)]
struct RawFunc<'a> {
    name: String,
    rets_src: &'a str,
    args_src: &'a str,
    body_src: &'a str,
}

#[derive(Debug, Clone)]
struct ParsedFunc<'a> {
    name: String,
    rets: Vec<ParamSpec>,
    args: Vec<ParamSpec>,
    ast: Vec<Stmt<'a>>,
    raw_rets: &'a str,
    raw_args: &'a str,
    raw_body: &'a str,
}

#[derive(Debug, Clone)]
struct FuncSig {
    msl_name: String,
    rets: Vec<ParamSpec>,
    args: Vec<ParamSpec>,
    is_builtin: bool,
}

type ProtoMap = HashMap<String, (Vec<ParamSpec>, Vec<ParamSpec>)>;

struct KernelEnv<'f> {
    shared_in_device: bool,
    kernel_has_shared: bool,
    kernel_uses_dyn_smem_size: bool,
    kernel_uses_func_exit: bool,
    use_nax_mma: bool,
    nax_max_nb: usize,
    nax_max_nk: usize,
    consts: &'f HashMap<String, usize>,
    ro_globals: &'f HashMap<String, usize>,
    globals: &'f HashSet<String>,
    funcs: &'f HashMap<String, FuncSig>,
    func_ids: &'f HashMap<String, u64>,
    addr_taken_order: &'f [String],
    /// Maps each recursive `.func` name to `(scc_id, member_index)`.
    scc_map: &'f HashMap<String, (usize, usize)>,
}

struct LibdeviceBuiltin {
    rets: Vec<ParamSpec>,
    args: Vec<ParamSpec>,
    body_msl: &'static str,
}

#[derive(Debug, Default, Clone)]
struct SharedLayout {
    mod_offsets: HashMap<String, usize>,
    fn_offsets: HashMap<String, HashMap<String, usize>>,
    entry_offsets: HashMap<String, usize>,
    static_bytes: usize,
    dyn_names: Vec<String>,
    dyn_align: usize,
    dyn_offset: usize,
    has_dyn: bool,
}

impl SharedLayout {
    fn record_dyn(&mut self, name: String, align: usize) {
        self.has_dyn = true;
        self.dyn_align = self.dyn_align.max(align.max(16));
        if !self.dyn_names.contains(&name) {
            self.dyn_names.push(name);
        }
    }

    fn alloc_static(&mut self, align: usize, bytes: usize) -> usize {
        let off = align_up(self.static_bytes, align.max(1));
        self.static_bytes = off + bytes;
        off
    }

    fn add_module(&mut self, d: MemDecl) {
        if d.is_dynamic {
            self.record_dyn(d.name, d.align);
        } else if !self.mod_offsets.contains_key(&d.name) {
            let off = self.alloc_static(d.align, d.bytes);
            self.mod_offsets.insert(d.name, off);
        }
    }

    fn add_func(&mut self, fname: &str, d: MemDecl) {
        if d.is_dynamic {
            self.record_dyn(d.name, d.align);
        } else {
            let exists = self
                .fn_offsets
                .get(fname)
                .is_some_and(|m| m.contains_key(&d.name));
            if !exists {
                let off = self.alloc_static(d.align, d.bytes);
                self.fn_offsets
                    .entry(fname.to_string())
                    .or_default()
                    .insert(d.name, off);
            }
        }
    }

    fn add_entry(&mut self, d: MemDecl) {
        if d.is_dynamic {
            self.record_dyn(d.name, d.align);
        } else if !self.entry_offsets.contains_key(&d.name) {
            let off = self.alloc_static(d.align, d.bytes);
            self.entry_offsets.insert(d.name, off);
        }
    }

    fn finalize(&mut self) {
        if self.has_dyn {
            self.dyn_offset = align_up(self.static_bytes, self.dyn_align.max(16));
            for nm in &self.dyn_names {
                self.mod_offsets.insert(nm.clone(), self.dyn_offset);
            }
        }
    }

    fn map_for_entry(&self) -> HashMap<String, usize> {
        let mut m = self.mod_offsets.clone();
        m.extend(self.entry_offsets.iter().map(|(k, &v)| (k.clone(), v)));
        m
    }

    fn map_for_func(&self, fname: &str) -> HashMap<String, usize> {
        let mut m = self.mod_offsets.clone();
        if let Some(fm) = self.fn_offsets.get(fname) {
            m.extend(fm.iter().map(|(k, &v)| (k.clone(), v)));
        }
        m
    }
}

#[derive(Debug, Clone)]
struct MemDecl {
    is_shared: bool,
    is_dynamic: bool,
    name: String,
    align: usize,
    bytes: usize,
}

#[derive(Debug, Clone)]
enum Stmt<'a> {
    Label(&'a str),
    Directive(&'a str),
    Instr(&'a str),
    Block(Vec<Stmt<'a>>),
}

fn type_size_bytes(ty: &str) -> Option<usize> {
    match ty {
        ".pred" | ".b8" | ".u8" | ".s8" => Some(1),
        ".b16" | ".u16" | ".s16" | ".f16" => Some(2),
        ".b32" | ".u32" | ".s32" | ".f32" | ".f16x2" | ".u16x2" | ".s16x2" => Some(4),
        ".b64" | ".u64" | ".s64" | ".f64" | ".texref" | ".surfref" | ".samplerref" => Some(8),
        ".b128" | ".v4" => Some(16),
        _ => None,
    }
}

fn parse_single_param(s: &str, allow_reg: bool, allow_anon: bool, anon_idx: usize) -> Result<ParamSpec, String> {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let is_reg = match toks.first().copied() {
        Some(".param") => false,
        Some(".reg") if allow_reg => true,
        _ => return Err(format!("expected .param in parameter declaration, got {s:?}")),
    };
    let mut align: Option<usize> = None;
    let mut elem_sz: Option<usize> = None;
    let mut elem_ty: Option<ValTy> = None;
    let mut in_ptr = false;
    let mut i = 1;
    let mut name_tok = "";
    while i < toks.len() {
        let t = toks[i];
        if t == ".align" {
            i += 1;
            let a = toks
                .get(i)
                .and_then(|v| v.parse::<usize>().ok())
                .ok_or_else(|| format!("bad .align in param {s:?}"))?;
            if !in_ptr {
                align = Some(a);
            }
        } else if t == ".ptr" {
            in_ptr = true;
        } else if matches!(t, ".global" | ".const" | ".local" | ".shared" | ".volatile" | ".generic") {
            // state-space qualifier on .ptr
        } else if let Some(sz) = type_size_bytes(t) {
            elem_sz = Some(sz);
            elem_ty = t.strip_prefix('.').and_then(ValTy::from_ptx);
        } else if !t.starts_with('.') {
            name_tok = t;
        }
        i += 1;
    }
    let esz = elem_sz.ok_or_else(|| format!("missing type in param {s:?}"))?;
    let (pname, count) = split_array_suffix(name_tok)?;
    let name = if pname.is_empty() || pname == "_" {
        if allow_anon {
            format!("__anon_{anon_idx}")
        } else {
            return Err(format!("missing name in param {s:?}"));
        }
    } else {
        pname.to_string()
    };
    let a = align.unwrap_or(esz).max(1);
    let size = esz * count;
    Ok(ParamSpec {
        name,
        is_reg,
        offset: a,
        size,
        elem_ty: elem_ty.unwrap_or(ValTy::U64),
    })
}

fn parse_param_list(src: &str, allow_reg: bool, allow_anon: bool) -> Result<(Vec<ParamSpec>, usize), String> {
    let mut list = Vec::new();
    let mut off = 0usize;
    for (idx, raw) in split_top_level(src, b',').into_iter().enumerate() {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let mut spec = parse_single_param(s, allow_reg, allow_anon, idx)?;
        let a = spec.offset;
        off = align_up(off, a);
        spec.offset = off;
        off += spec.size;
        list.push(spec);
    }
    Ok((list, off))
}

fn parse_params(src: &str) -> Result<(HashMap<String, ParamInfo>, usize), String> {
    let (list, off) = parse_param_list(src, false, false)?;
    let map = list
        .into_iter()
        .map(|p| (p.name, ParamInfo { offset: p.offset, size: p.size }))
        .collect();
    Ok((map, off))
}

fn split_array_suffix_opt(tok: &str) -> Result<(&str, Option<usize>), String> {
    if let Some(lb) = tok.find('[') {
        let rb = tok
            .find(']')
            .ok_or_else(|| format!("unterminated '[' in {tok:?}"))?;
        let inner = tok[lb + 1..rb].trim();
        let count = if inner.is_empty() {
            None
        } else {
            Some(
                inner
                    .parse::<usize>()
                    .map_err(|_| format!("bad array length in {tok:?}"))?,
            )
        };
        Ok((tok[..lb].trim(), count))
    } else {
        Ok((tok.trim(), Some(1)))
    }
}

fn split_array_suffix(tok: &str) -> Result<(&str, usize), String> {
    match split_array_suffix_opt(tok)? {
        (name, Some(n)) => Ok((name, n)),
        (_, None) => Err(format!("unsized dynamic array {tok:?} is only valid on .extern .shared")),
    }
}

fn parse_mem_decl(s: &str) -> Result<Option<MemDecl>, String> {
    let toks: Vec<&str> = s.split_whitespace().collect();
    if toks.is_empty() {
        return Ok(None);
    }
    let mut i = 0;
    let mut is_extern = false;
    while i < toks.len() && matches!(toks[i], ".visible" | ".extern" | ".weak" | ".common") {
        if toks[i] == ".extern" {
            is_extern = true;
        }
        i += 1;
    }
    let is_shared = match toks.get(i).copied() {
        Some(".shared") => true,
        Some(".local") => false,
        _ => return Ok(None),
    };
    i += 1;
    let mut align: Option<usize> = None;
    let mut vec_mult = 1usize;
    let mut elem_sz: Option<usize> = None;
    let mut name_tok = "";
    while i < toks.len() {
        let t = toks[i];
        if t == ".align" {
            i += 1;
            align = Some(
                toks.get(i)
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or_else(|| format!("bad .align in {s:?}"))?,
            );
        } else if t == ".v2" {
            vec_mult = 2;
        } else if t == ".v4" {
            vec_mult = 4;
        } else if let Some(sz) = type_size_bytes(t) {
            elem_sz = Some(sz);
        } else if !t.starts_with('.') {
            name_tok = t;
            break;
        }
        i += 1;
    }
    let esz = elem_sz.ok_or_else(|| format!("missing element type in {s:?}"))? * vec_mult;
    let (name, count_opt) = split_array_suffix_opt(name_tok)?;
    if name.is_empty() {
        return Err(format!("missing name in {s:?}"));
    }
    let (is_dynamic, bytes) = match count_opt {
        Some(c) => (false, esz * c),
        None => {
            if !is_shared || !is_extern {
                return Err(format!(
                    "unsized dynamic array {name_tok:?} is only valid on .extern .shared"
                ));
            }
            (true, 0)
        }
    };
    Ok(Some(MemDecl {
        is_shared,
        is_dynamic,
        name: name.to_string(),
        align: align.unwrap_or(esz).min(16).max(1),
        bytes,
    }))
}

fn is_mem_decl_directive(s: &str) -> bool {
    for t in s.split_whitespace() {
        if matches!(t, ".visible" | ".extern" | ".weak" | ".common") {
            continue;
        }
        return matches!(t, ".shared" | ".local");
    }
    false
}

fn scan_mem_decls(stmts: &[Stmt<'_>], out: &mut Vec<MemDecl>) -> Result<(), String> {
    for st in stmts {
        match st {
            Stmt::Directive(s) => {
                if let Some(d) = parse_mem_decl(s)? {
                    out.push(d);
                }
            }
            Stmt::Block(inner) => scan_mem_decls(inner, out)?,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Mma16k16 {
    d: [String; 2],
    a: [String; 4],
    b: [String; 2],
    c: [String; 2],
}

enum FusedMmaGroup {
    ShareN(Vec<Mma16k16>),
    ChainK(Vec<Mma16k16>),
}

fn is_m16n8k16_f16_op(op: &str) -> bool {
    let mut it = op.split('.');
    if it.next() != Some("mma") {
        return false;
    }
    let mods: Vec<&str> = it.collect();
    if !mods.contains(&"m16n8k16") || !mods.contains(&"row") || !mods.contains(&"col") {
        return false;
    }
    let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
    tys == [ValTy::F16, ValTy::F16, ValTy::F16, ValTy::F16]
}

fn is_wmma_m16n16k16_f16_op(op: &str) -> bool {
    op == "wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16"
        || op == "wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16.satfinite"
}

fn is_mma_m16n8k32_e4m3_op(op: &str) -> bool {
    op == "mma.sync.aligned.m16n8k32.row.col.f16.e4m3.e4m3.f16"
        || op == "mma.sync.aligned.m16n8k32.row.col.f16.e4m3.e4m3.f16.satfinite"
}

fn ast_has_nax_mma(stmts: &[Stmt<'_>]) -> bool {
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                if !s.contains("mma") {
                    continue;
                }
                if let Ok((_, body)) = split_pred(s) {
                    if let Ok((op, _)) = split_opcode(body) {
                        if is_m16n8k16_f16_op(op)
                            || is_wmma_m16n16k16_f16_op(op)
                            || is_mma_m16n8k32_e4m3_op(op)
                        {
                            return true;
                        }
                    }
                }
            }
            Stmt::Block(inner) => {
                if ast_has_nax_mma(inner) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn parse_m16n8k16_f16(s: &str) -> Option<Mma16k16> {
    if !s.contains("m16n8k16") {
        return None;
    }
    let (pred, body) = split_pred(s).ok()?;
    if pred.is_some() {
        return None;
    }
    let (op, rest) = split_opcode(body).ok()?;
    if !is_m16n8k16_f16_op(op) {
        return None;
    }
    let args: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
    if args.len() != 4 {
        return None;
    }
    let ds = parse_vec_operands(args[0]).ok()?;
    let as_ = parse_vec_operands(args[1]).ok()?;
    let bs = parse_vec_operands(args[2]).ok()?;
    let cs = parse_vec_operands(args[3]).ok()?;
    if ds.len() != 2 || as_.len() != 4 || bs.len() != 2 || cs.len() != 2 {
        return None;
    }
    let d0 = ds[0].trim();
    let d1 = ds[1].trim();
    if d0 == "_" || d1 == "_" || d0 == d1 || !d0.starts_with('%') || !d1.starts_with('%') {
        return None;
    }
    Some(Mma16k16 {
        d: [d0.to_string(), d1.to_string()],
        a: [
            as_[0].trim().to_string(),
            as_[1].trim().to_string(),
            as_[2].trim().to_string(),
            as_[3].trim().to_string(),
        ],
        b: [bs[0].trim().to_string(), bs[1].trim().to_string()],
        c: [cs[0].trim().to_string(), cs[1].trim().to_string()],
    })
}

fn is_pure_hoistable_op(op: &str) -> bool {
    let mut it = op.split('.');
    let Some(base) = it.next() else { return false };
    let mods: Vec<&str> = it.collect();
    match base {
        "ld" => !mods.iter().any(|m| {
            matches!(
                *m,
                "volatile" | "acquire" | "relaxed" | "acq_rel" | "release" | "mmio"
            )
        }),
        "ldmatrix" | "mov" | "add" | "sub" | "mul" | "mad" | "fma" | "div" | "rem" | "neg"
        | "abs" | "min" | "max" | "and" | "or" | "xor" | "not" | "shl" | "shr" | "setp"
        | "selp" | "cvt" | "cvta" | "prmt" | "lop3" | "bfe" | "bfi" | "shf" | "rcp" | "sqrt"
        | "rsqrt" | "sin" | "cos" | "ex2" | "lg2" => true,
        _ => false,
    }
}

fn collect_reg_tokens<'a>(s: &'a str, out: &mut Vec<&'a str>) {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            if i > start + 1 {
                out.push(&s[start..i]);
            }
        } else {
            i += 1;
        }
    }
}

fn parse_pure_defs_uses<'a>(s: &'a str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    let (pred, body) = split_pred(s).ok()?;
    if pred.is_some() {
        return None;
    }
    let (op, rest) = split_opcode(body).ok()?;
    if !is_pure_hoistable_op(op) {
        return None;
    }
    let args: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
    if args.is_empty() || args[0].contains('[') {
        return None;
    }
    let mut defs = Vec::new();
    let d_raw = args[0].trim();
    if let Some(inner) = d_raw.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        for part in inner.split(',') {
            let p = part.trim();
            if p == "_" {
                continue;
            }
            if !p.starts_with('%') || p == "%SP" || p == "%SPL" {
                return None;
            }
            defs.push(p);
        }
    } else {
        for part in d_raw.split('|') {
            let p = part.trim();
            if p == "_" {
                continue;
            }
            if !p.starts_with('%') || p == "%SP" || p == "%SPL" {
                return None;
            }
            defs.push(p);
        }
    }
    let mut uses = Vec::new();
    for a in &args[1..] {
        collect_reg_tokens(a, &mut uses);
    }
    Some((defs, uses))
}

/// Conservatively counts read occurrences of every `%reg` across `stmts` (plus
/// protected `.func` return `.reg`s). Used only to verify an intermediate
/// `ChainK` MMA accumulator is dead after the next MMA consumes it.
fn count_reg_uses(stmts: &[Stmt<'_>], func_ret_regs: &[String]) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for r in func_ret_regs {
        *counts.entry(r.clone()).or_insert(0) += 2;
    }
    fn walk(stmts: &[Stmt<'_>], counts: &mut HashMap<String, usize>) {
        let mut toks = Vec::new();
        for st in stmts {
            match st {
                Stmt::Instr(s) => {
                    toks.clear();
                    if let Ok((pred, body)) = split_pred(s) {
                        if let Some(p) = pred {
                            collect_reg_tokens(p, &mut toks);
                        }
                        if let Ok((op, rest)) = split_opcode(body) {
                            let args: Vec<&str> =
                                split_top_level(rest, b',').into_iter().map(str::trim).collect();
                            let write_only_dst = (is_pure_hoistable_op(op) || is_m16n8k16_f16_op(op) || op.starts_with("mma."))
                                && !args.is_empty()
                                && !args[0].contains('[');
                            let start = usize::from(write_only_dst);
                            for a in args.get(start..).unwrap_or(&[]) {
                                collect_reg_tokens(a, &mut toks);
                            }
                        } else {
                            collect_reg_tokens(body, &mut toks);
                        }
                    } else {
                        collect_reg_tokens(s, &mut toks);
                    }
                    for t in &toks {
                        *counts.entry((*t).to_string()).or_insert(0) += 1;
                    }
                }
                Stmt::Block(inner) => walk(inner, counts),
                _ => {}
            }
        }
    }
    walk(stmts, &mut counts);
    counts
}

/// Attempts to fuse consecutive unpredicated `mma.sync.aligned.m16n8k16` FP16
/// ops inside one basic block, hoisting intervening pure register-only ops
/// (such as `ld.global`, `ldmatrix`, and address arithmetic) safely ahead of
/// the group when there are no RAW/WAR/WAW hazards.
fn try_fuse_mma_group(
    stmts: &[Stmt<'_>],
    start: usize,
    max_nb: usize,
    max_nk: usize,
    reg_uses: &HashMap<String, usize>,
) -> Option<(usize, Vec<usize>, FusedMmaGroup)> {
    const MAX_HOIST_GAP: usize = 24;
    let Stmt::Instr(s0) = &stmts[start] else { return None };
    let m0 = parse_m16n8k16_f16(s0)?;

    let mut group_defs: HashSet<String> = m0.d.iter().cloned().collect();
    let mut group_uses: HashSet<String> = HashSet::new();
    for r in m0.a.iter().chain(&m0.b).chain(&m0.c) {
        if r.starts_with('%') {
            group_uses.insert(r.clone());
        }
    }
    let mut group = vec![m0];
    let mut hoisted: Vec<usize> = Vec::new();
    let mut pending: Vec<usize> = Vec::new();
    let mut mode: u8 = 0; // 0=unknown, 1=ShareN, 2=ChainK
    let mut last_end = start + 1;
    let mut j = start + 1;

    while j < stmts.len() {
        let Stmt::Instr(sj) = &stmts[j] else { break };
        if let Some(mj) = parse_m16n8k16_f16(sj) {
            let can_share_n = (mode == 0 || mode == 1)
                && group.len() < max_nb
                && mj.a == group[0].a
                && !mj.a.iter().chain(&mj.b).chain(&mj.c).any(|r| group_defs.contains(r))
                && !mj.d.iter().any(|r| group_defs.contains(r) || group_uses.contains(r));
            let can_chain_k = !can_share_n
                && (mode == 0 || mode == 2)
                && group.len() < max_nk
                && {
                    let prev = group.last().unwrap();
                    mj.c == prev.d
                        && !mj.a.iter().chain(&mj.b).any(|r| group_defs.contains(r))
                        && prev
                            .d
                            .iter()
                            .all(|r| mj.d.contains(r) || reg_uses.get(r).copied().unwrap_or(0) <= 1)
                };
            if can_share_n {
                mode = 1;
                for r in mj.b.iter().chain(&mj.c) {
                    if r.starts_with('%') {
                        group_uses.insert(r.clone());
                    }
                }
                for r in &mj.d {
                    group_defs.insert(r.clone());
                }
                hoisted.extend(pending.drain(..));
                group.push(mj);
                last_end = j + 1;
                j += 1;
                if group.len() >= max_nb {
                    break;
                }
                continue;
            } else if can_chain_k {
                mode = 2;
                for r in mj.a.iter().chain(&mj.b) {
                    if r.starts_with('%') {
                        group_uses.insert(r.clone());
                    }
                }
                for r in &mj.d {
                    group_defs.insert(r.clone());
                }
                hoisted.extend(pending.drain(..));
                group.push(mj);
                last_end = j + 1;
                j += 1;
                if group.len() >= max_nk {
                    break;
                }
                continue;
            } else {
                break;
            }
        }
        if pending.len() >= MAX_HOIST_GAP {
            break;
        }
        let Some((defs, uses)) = parse_pure_defs_uses(sj) else { break };
        if uses.iter().any(|r| group_defs.contains(*r))
            || defs.iter().any(|r| group_uses.contains(*r) || group_defs.contains(*r))
        {
            break;
        }
        pending.push(j);
        j += 1;
    }

    if group.len() < 2 {
        return None;
    }
    let fused = if mode == 1 {
        FusedMmaGroup::ShareN(group)
    } else {
        FusedMmaGroup::ChainK(group)
    };
    Some((last_end, hoisted, fused))
}

fn scan_smem_specials(stmts: &[Stmt<'_>], reads_dyn: &mut bool, reads_total: &mut bool) {
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                if s.contains("%dynamic_smem_size") {
                    *reads_dyn = true;
                }
                if s.contains("%total_smem_size") {
                    *reads_total = true;
                }
            }
            Stmt::Block(inner) => scan_smem_specials(inner, reads_dyn, reads_total),
            _ => {}
        }
    }
}

fn parse_call_operands<'a>(args: &[&'a str]) -> Result<(&'a str, &'a str, &'a str, Option<&'a str>), String> {
    if args.is_empty() {
        return Err("malformed PTX call: missing target".into());
    }
    if args[0].starts_with('(') {
        let target = args.get(1).copied().ok_or("malformed PTX call: missing target")?;
        let a = args.get(2).copied().unwrap_or("");
        let proto = args.get(3).copied().map(str::trim).filter(|s| !s.is_empty());
        Ok((args[0], target.trim(), a, proto))
    } else {
        let a = args.get(1).copied().unwrap_or("");
        let proto = args.get(2).copied().map(str::trim).filter(|s| !s.is_empty());
        Ok(("", args[0].trim(), a, proto))
    }
}

fn parse_paren_list(raw: &str) -> Result<Vec<&str>, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(Vec::new());
    }
    let inner = t
        .strip_prefix('(')
        .and_then(|x| x.strip_suffix(')'))
        .ok_or_else(|| format!("expected '(...)' in call, got {t:?}"))?;
    Ok(split_top_level(inner, b',')
        .into_iter()
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .collect())
}

fn mk_spec(name: &str, ty: ValTy) -> ParamSpec {
    ParamSpec {
        name: name.to_string(),
        is_reg: false,
        offset: 0,
        size: ty.bytes(),
        elem_ty: ty,
    }
}

fn lookup_libdevice(name: &str) -> Option<LibdeviceBuiltin> {
    let f1 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::F32)],
        args: vec![mk_spec("a", ValTy::F32)],
        body_msl: expr,
    };
    let f2 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::F32)],
        args: vec![mk_spec("a", ValTy::F32), mk_spec("b", ValTy::F32)],
        body_msl: expr,
    };
    let f3 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::F32)],
        args: vec![mk_spec("a", ValTy::F32), mk_spec("b", ValTy::F32), mk_spec("c", ValTy::F32)],
        body_msl: expr,
    };
    let fi = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::S32)],
        args: vec![mk_spec("a", ValTy::F32)],
        body_msl: expr,
    };
    let i1 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::S32)],
        args: vec![mk_spec("a", ValTy::S32)],
        body_msl: expr,
    };
    let i2 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::S32)],
        args: vec![mk_spec("a", ValTy::S32), mk_spec("b", ValTy::S32)],
        body_msl: expr,
    };
    let u1 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::U32)],
        args: vec![mk_spec("a", ValTy::U32)],
        body_msl: expr,
    };
    let u2 = |expr: &'static str| LibdeviceBuiltin {
        rets: vec![mk_spec("r", ValTy::U32)],
        args: vec![mk_spec("a", ValTy::U32), mk_spec("b", ValTy::U32)],
        body_msl: expr,
    };
    Some(match name {
        "__nv_sinf" | "__nv_fast_sinf" => f1("metal::sin(a)"),
        "__nv_cosf" | "__nv_fast_cosf" => f1("metal::cos(a)"),
        "__nv_tanf" | "__nv_fast_tanf" => f1("metal::tan(a)"),
        "__nv_asinf" => f1("metal::asin(a)"),
        "__nv_acosf" => f1("metal::acos(a)"),
        "__nv_atanf" => f1("metal::atan(a)"),
        "__nv_sinhf" => f1("metal::sinh(a)"),
        "__nv_coshf" => f1("metal::cosh(a)"),
        "__nv_tanhf" | "__nv_fast_tanhf" => f1("metal::tanh(a)"),
        "__nv_asinhf" => f1("metal::asinh(a)"),
        "__nv_acoshf" => f1("metal::acosh(a)"),
        "__nv_atanhf" => f1("metal::atanh(a)"),
        "__nv_expf" | "__nv_fast_expf" => f1("metal::exp(a)"),
        "__nv_exp2f" => f1("metal::exp2(a)"),
        "__nv_exp10f" | "__nv_fast_exp10f" => f1("metal::exp10(a)"),
        "__nv_expm1f" => f1("ptx_expm1f(a)"),
        "__nv_logf" | "__nv_fast_logf" => f1("metal::log(a)"),
        "__nv_log2f" | "__nv_fast_log2f" => f1("metal::log2(a)"),
        "__nv_log10f" | "__nv_fast_log10f" => f1("metal::log10(a)"),
        "__nv_log1pf" => f1("ptx_log1pf(a)"),
        "__nv_sqrtf" | "__nv_fsqrt_rn" => f1("metal::sqrt(a)"),
        "__nv_rsqrtf" | "__nv_frsqrt_rn" => f1("metal::rsqrt(a)"),
        "__nv_rcpf" | "__nv_frcp_rn" => f1("(1.0f / a)"),
        "__nv_fabsf" => f1("metal::fabs(a)"),
        "__nv_floorf" => f1("metal::floor(a)"),
        "__nv_ceilf" => f1("metal::ceil(a)"),
        "__nv_truncf" => f1("metal::trunc(a)"),
        "__nv_rintf" | "__nv_nearbyintf" => f1("metal::rint(a)"),
        "__nv_roundf" => f1("metal::round(a)"),
        "__nv_saturatef" => f1("metal::saturate(a)"),
        "__nv_powf" | "__nv_fast_powf" => f2("metal::pow(a, b)"),
        "__nv_atan2f" => f2("metal::atan2(a, b)"),
        "__nv_fminf" => f2("metal::fmin(a, b)"),
        "__nv_fmaxf" => f2("metal::fmax(a, b)"),
        "__nv_fmodf" => f2("metal::fmod(a, b)"),
        "__nv_copysignf" => f2("metal::copysign(a, b)"),
        "__nv_hypotf" => f2("ptx_hypotf(a, b)"),
        "__nv_fdimf" => f2("(metal::isnan(a) || metal::isnan(b) ? a + b : (a > b ? a - b : 0.0f))"),
        "__nv_fmaf" | "__nv_fmaf_rn" => f3("metal::fma(a, b, c)"),
        "__nv_isnanf" => fi("(metal::isnan(a) ? 1 : 0)"),
        "__nv_isinff" => fi("(metal::isinf(a) ? 1 : 0)"),
        "__nv_finitef" => fi("(metal::isfinite(a) ? 1 : 0)"),
        "__nv_signbitf" => fi("(metal::signbit(a) ? 1 : 0)"),
        "__nv_abs" => i1("metal::abs(a)"),
        "__nv_min" => i2("metal::min(a, b)"),
        "__nv_max" => i2("metal::max(a, b)"),
        "__nv_umin" => u2("metal::min(a, b)"),
        "__nv_umax" => u2("metal::max(a, b)"),
        "__nv_clz" => i1("int32_t(metal::clz(uint32_t(a)))"),
        "__nv_popc" => i1("int32_t(metal::popcount(uint32_t(a)))"),
        "__nv_brev" => u1("metal::reverse_bits(a)"),
        "__nv_ffs" => i1("(a == 0 ? 0 : int32_t(metal::ctz(uint32_t(a))) + 1)"),
        "__nv_mulhi" => i2("metal::mulhi(a, b)"),
        "__nv_umulhi" => u2("metal::mulhi(a, b)"),
        "__nv_mul24" => i2("((int32_t(uint32_t(a) << 8u) >> 8) * (int32_t(uint32_t(b) << 8u) >> 8))"),
        "__nv_umul24" => u2("((a & 0xffffffu) * (b & 0xffffffu))"),
        "__nv_sad" => LibdeviceBuiltin {
            rets: vec![mk_spec("r", ValTy::U32)],
            args: vec![mk_spec("a", ValTy::S32), mk_spec("b", ValTy::S32), mk_spec("c", ValTy::U32)],
            body_msl: "(uint32_t(metal::absdiff(a, b)) + c)",
        },
        "__nv_usad" => LibdeviceBuiltin {
            rets: vec![mk_spec("r", ValTy::U32)],
            args: vec![mk_spec("a", ValTy::U32), mk_spec("b", ValTy::U32), mk_spec("c", ValTy::U32)],
            body_msl: "(metal::absdiff(a, b) + c)",
        },
        _ => return None,
    })
}

fn append_env_sig_params(out: &mut String, env: &KernelEnv<'_>) {
    if env.kernel_has_shared {
        let sp = if env.shared_in_device { "device" } else { "threadgroup" };
        let _ = write!(out, ",\n    {sp} uchar* _smem");
    }
    if env.kernel_uses_dyn_smem_size {
        out.push_str(",\n    uint32_t _dyn_smem_size");
    }
    if env.kernel_uses_func_exit {
        out.push_str(",\n    thread bool& _exited");
    }
    if env.use_nax_mma {
        out.push_str(",\n    threadgroup half* _mma_tg");
    }
    out.push_str(",\n    uint3 _tid, uint3 _ntid, uint3 _ctaid, uint3 _nctaid,\n    uint _lane, uint _warp, uint _nwarp");
}

fn append_env_call_args(out: &mut String, env: &KernelEnv<'_>) {
    if env.kernel_has_shared {
        out.push_str(", _smem");
    }
    if env.kernel_uses_dyn_smem_size {
        out.push_str(", _dyn_smem_size");
    }
    if env.kernel_uses_func_exit {
        out.push_str(", _exited");
    }
    if env.use_nax_mma {
        out.push_str(", _mma_tg");
    }
    out.push_str(", _tid, _ntid, _ctaid, _nctaid, _lane, _warp, _nwarp");
}

fn emit_libdevice_helper(bi: &LibdeviceBuiltin, sig: &FuncSig, env: &KernelEnv<'_>) -> String {
    let mut out = String::new();
    let _ = write!(out, "static inline void {}(\n    constant CudaObjTable& _objs", sig.msl_name);
    append_env_sig_params(&mut out, env);
    let total = bi.rets.len() + bi.args.len();
    for k in 0..total {
        let _ = write!(out, ",\n    thread uchar* _fp_{k}");
    }
    out.push_str("\n) {\n    (void)_objs; (void)_tid; (void)_ntid; (void)_ctaid; (void)_nctaid; (void)_lane; (void)_warp; (void)_nwarp;\n");
    if env.kernel_has_shared {
        out.push_str("    (void)_smem;\n");
    }
    if env.kernel_uses_dyn_smem_size {
        out.push_str("    (void)_dyn_smem_size;\n");
    }
    if env.kernel_uses_func_exit {
        out.push_str("    (void)_exited;\n");
    }
    if env.use_nax_mma {
        out.push_str("    (void)_mma_tg;\n");
    }
    let arg_names = ["a", "b", "c"];
    for (j, a) in bi.args.iter().enumerate() {
        let _ = writeln!(
            out,
            "    {} {} = *(thread const {}*)(_fp_{});",
            a.elem_ty.msl_type(),
            arg_names[j],
            a.elem_ty.msl_type(),
            bi.rets.len() + j
        );
    }
    if let Some(r) = bi.rets.first() {
        let _ = writeln!(
            out,
            "    *(thread {}*)(_fp_0) = {};",
            r.elem_ty.msl_type(),
            bi.body_msl
        );
    }
    out.push_str("}\n");
    out
}

struct Reachable<'a> {
    parsed: HashMap<String, ParsedFunc<'a>>,
    order: Vec<String>,
    builtins: Vec<String>,
    addr_taken: Vec<String>,
}

fn scan_stmt_func_refs<'a>(
    stmts: &[Stmt<'a>],
    raw_funcs: &HashMap<String, RawFunc<'a>>,
    direct_calls: &mut Vec<String>,
    addr_taken: &mut Vec<String>,
) {
    fn scan_tokens<'a>(
        s: &str,
        raw_funcs: &HashMap<String, RawFunc<'a>>,
        out: &mut Vec<String>,
    ) {
        let b = s.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            if is_ident_char(b[i]) {
                let start = i;
                while i < b.len() && is_ident_char(b[i]) {
                    i += 1;
                }
                let prev_dot = start > 0 && b[start - 1] == b'.';
                let tok = &s[start..i];
                if !prev_dot
                    && !tok.starts_with('%')
                    && (raw_funcs.contains_key(tok) || lookup_libdevice(tok).is_some())
                    && !out.iter().any(|x| x == tok)
                {
                    out.push(tok.to_string());
                }
            } else {
                i += 1;
            }
        }
    }
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                let Ok((_, body)) = split_pred(s) else { continue };
                let Ok((op, rest)) = split_opcode(body) else { continue };
                if op == "call" || op.starts_with("call.") {
                    let parts: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
                    if let Ok((ret_raw, target, arg_raw, _)) = parse_call_operands(&parts) {
                        if !target.is_empty() && !target.starts_with('%') && !direct_calls.iter().any(|x| x == target) {
                            direct_calls.push(target.to_string());
                        }
                        scan_tokens(ret_raw, raw_funcs, addr_taken);
                        scan_tokens(arg_raw, raw_funcs, addr_taken);
                    }
                } else {
                    scan_tokens(rest, raw_funcs, addr_taken);
                }
            }
            Stmt::Block(inner) => scan_stmt_func_refs(inner, raw_funcs, direct_calls, addr_taken),
            _ => {}
        }
    }
}

fn discover_reachable<'a>(
    entry_ast: &[Stmt<'a>],
    raw_funcs: &HashMap<String, RawFunc<'a>>,
) -> Result<Reachable<'a>, String> {
    let mut parsed: HashMap<String, ParsedFunc<'a>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut builtins: Vec<String> = Vec::new();
    let mut addr_taken: Vec<String> = Vec::new();
    let mut queue: Vec<String> = Vec::new();

    let enqueue_target = |target: &str,
                              must_exist: bool,
                              parsed: &mut HashMap<String, ParsedFunc<'a>>,
                              order: &mut Vec<String>,
                              builtins: &mut Vec<String>,
                              queue: &mut Vec<String>|
     -> Result<(), String> {
        if parsed.contains_key(target) || builtins.iter().any(|b| b == target) {
            return Ok(());
        }
        if let Some(rf) = raw_funcs.get(target) {
            let (rets, _) = parse_param_list(rf.rets_src, true, true)?;
            let (args, _) = parse_param_list(rf.args_src, true, true)?;
            let ast = parse_block(rf.body_src)?;
            parsed.insert(
                target.to_string(),
                ParsedFunc {
                    name: rf.name.clone(),
                    rets,
                    args,
                    ast,
                    raw_rets: rf.rets_src,
                    raw_args: rf.args_src,
                    raw_body: rf.body_src,
                },
            );
            order.push(target.to_string());
            queue.push(target.to_string());
            Ok(())
        } else if lookup_libdevice(target).is_some() {
            builtins.push(target.to_string());
            Ok(())
        } else if must_exist {
            Err(format!(
                "undefined PTX .func {target:?} (not defined in module/sibling fatbin and not a built-in libdevice intrinsic)"
            ))
        } else {
            Ok(())
        }
    };

    let mut dc = Vec::new();
    let mut at = Vec::new();
    scan_stmt_func_refs(entry_ast, raw_funcs, &mut dc, &mut at);
    for t in dc {
        enqueue_target(&t, true, &mut parsed, &mut order, &mut builtins, &mut queue)?;
    }
    for t in at {
        if !addr_taken.contains(&t) {
            addr_taken.push(t.clone());
        }
        enqueue_target(&t, false, &mut parsed, &mut order, &mut builtins, &mut queue)?;
    }

    let mut qi = 0usize;
    while qi < queue.len() {
        let fname = queue[qi].clone();
        qi += 1;
        let child_ast = parsed[&fname].ast.clone();
        let mut cdc = Vec::new();
        let mut cat = Vec::new();
        scan_stmt_func_refs(&child_ast, raw_funcs, &mut cdc, &mut cat);
        for t in cdc {
            enqueue_target(&t, true, &mut parsed, &mut order, &mut builtins, &mut queue)?;
        }
        for t in cat {
            if !addr_taken.contains(&t) {
                addr_taken.push(t.clone());
            }
            enqueue_target(&t, false, &mut parsed, &mut order, &mut builtins, &mut queue)?;
        }
    }

    Ok(Reachable { parsed, order, builtins, addr_taken })
}

fn parse_callprototype(dir: &str) -> Result<(Vec<ParamSpec>, Vec<ParamSpec>), String> {
    let mut p = skip_ws(dir, ".callprototype".len());
    let rets_src = if dir.as_bytes().get(p) == Some(&b'(') {
        let rp = match_delim(dir, p, b'(', b')')
            .ok_or_else(|| format!("unterminated return list in {dir:?}"))?;
        let s = &dir[p + 1..rp];
        p = skip_ws(dir, rp + 1);
        s
    } else {
        ""
    };
    let (_, after_id) = read_ident(dir, p);
    p = skip_ws(dir, after_id);
    let args_src = if dir.as_bytes().get(p) == Some(&b'(') {
        let rp = match_delim(dir, p, b'(', b')')
            .ok_or_else(|| format!("unterminated arg list in {dir:?}"))?;
        &dir[p + 1..rp]
    } else {
        ""
    };
    let (rets, _) = parse_param_list(rets_src, true, true)?;
    let (args, _) = parse_param_list(args_src, true, true)?;
    Ok((rets, args))
}

fn scan_call_prototypes(stmts: &[Stmt<'_>], out: &mut ProtoMap) -> Result<(), String> {
    for (i, st) in stmts.iter().enumerate() {
        match st {
            Stmt::Label(lbl) => {
                if let Some(Stmt::Directive(d)) = stmts.get(i + 1) {
                    if d.starts_with(".callprototype") {
                        out.insert((*lbl).to_string(), parse_callprototype(d)?);
                    }
                }
            }
            Stmt::Block(inner) => scan_call_prototypes(inner, out)?,
            _ => {}
        }
    }
    Ok(())
}

fn match_indirect_candidates(
    target: &str,
    n_rets: usize,
    n_args: usize,
    proto: Option<&(Vec<ParamSpec>, Vec<ParamSpec>)>,
    funcs: &HashMap<String, FuncSig>,
    addr_taken_order: &[String],
) -> Result<Vec<String>, String> {
    let mut cands = Vec::new();
    for nm in addr_taken_order {
        let Some(sig) = funcs.get(nm) else { continue };
        if sig.rets.len() != n_rets || sig.args.len() != n_args {
            continue;
        }
        if let Some((prets, pargs)) = proto {
            if prets.len() != n_rets || pargs.len() != n_args {
                continue;
            }
            let r_ok = sig.rets.iter().zip(prets).all(|(a, b)| a.size == b.size);
            let a_ok = sig.args.iter().zip(pargs).all(|(a, b)| a.size == b.size);
            if !r_ok || !a_ok {
                continue;
            }
        }
        cands.push(nm.clone());
    }
    if cands.is_empty() {
        return Err(format!(
            "indirect PTX call via {target:?} ({n_rets} ret, {n_args} arg) has no matching address-taken .func in module"
        ));
    }
    Ok(cands)
}

fn collect_call_edges(
    stmts: &[Stmt<'_>],
    protos: &ProtoMap,
    funcs: &HashMap<String, FuncSig>,
    addr_taken_order: &[String],
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    fn walk(
        stmts: &[Stmt<'_>],
        protos: &ProtoMap,
        funcs: &HashMap<String, FuncSig>,
        addr_taken_order: &[String],
        out: &mut Vec<String>,
    ) -> Result<(), String> {
        for st in stmts {
            match st {
                Stmt::Instr(s) => {
                    let (_, body) = split_pred(s)?;
                    let (op, rest) = split_opcode(body)?;
                    if op == "call" || op.starts_with("call.") {
                        let parts: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
                        let (ret_raw, target, arg_raw, proto_name) = parse_call_operands(&parts)?;
                        if target.starts_with('%') {
                            let rets = parse_paren_list(ret_raw)?;
                            let args = parse_paren_list(arg_raw)?;
                            let proto = proto_name.and_then(|pn| protos.get(pn));
                            for c in match_indirect_candidates(target, rets.len(), args.len(), proto, funcs, addr_taken_order)? {
                                if !funcs[&c].is_builtin && !out.contains(&c) {
                                    out.push(c);
                                }
                            }
                        } else if funcs.get(target).is_some_and(|fs| !fs.is_builtin) && !out.iter().any(|x| x == target) {
                            out.push(target.to_string());
                        }
                    }
                }
                Stmt::Block(inner) => walk(inner, protos, funcs, addr_taken_order, out)?,
                _ => {}
            }
        }
        Ok(())
    }
    walk(stmts, protos, funcs, addr_taken_order, &mut out)?;
    Ok(out)
}

fn ast_has_exit(stmts: &[Stmt<'_>]) -> bool {
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                if let Ok((_, body)) = split_pred(s) {
                    if let Ok((op, _)) = split_opcode(body) {
                        if op == "exit" {
                            return true;
                        }
                    }
                }
            }
            Stmt::Block(inner) => {
                if ast_has_exit(inner) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Tarjan's SCC returning components in reverse topological order (callees first).
fn tarjan_scc(nodes: &[String], adj: &HashMap<String, Vec<String>>) -> Vec<Vec<String>> {
    struct State<'a> {
        adj: &'a HashMap<String, Vec<String>>,
        index: usize,
        indices: HashMap<String, usize>,
        lowlink: HashMap<String, usize>,
        stack: Vec<String>,
        on_stack: HashMap<String, bool>,
        out: Vec<Vec<String>>,
    }
    fn strong(v: &str, st: &mut State<'_>) {
        let idx = st.index;
        st.index += 1;
        st.indices.insert(v.to_string(), idx);
        st.lowlink.insert(v.to_string(), idx);
        st.stack.push(v.to_string());
        st.on_stack.insert(v.to_string(), true);
        if let Some(nbrs) = st.adj.get(v) {
            for w in nbrs {
                if !st.indices.contains_key(w) {
                    strong(w, st);
                    let lw = st.lowlink[w];
                    let lv = st.lowlink[v];
                    if lw < lv {
                        st.lowlink.insert(v.to_string(), lw);
                    }
                } else if st.on_stack.get(w).copied().unwrap_or(false) {
                    let iw = st.indices[w];
                    let lv = st.lowlink[v];
                    if iw < lv {
                        st.lowlink.insert(v.to_string(), iw);
                    }
                }
            }
        }
        if st.lowlink[v] == st.indices[v] {
            let mut comp = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.insert(w.clone(), false);
                let done = w == v;
                comp.push(w);
                if done {
                    break;
                }
            }
            comp.sort();
            st.out.push(comp);
        }
    }
    let mut st = State {
        adj,
        index: 0,
        indices: HashMap::new(),
        lowlink: HashMap::new(),
        stack: Vec::new(),
        on_stack: HashMap::new(),
        out: Vec::new(),
    };
    for n in nodes {
        if !st.indices.contains_key(n) {
            strong(n, &mut st);
        }
    }
    st.out
}

fn reg_kind_bytes(rk: RegKind) -> usize {
    match rk {
        RegKind::Pred => 1,
        RegKind::U16 => 2,
        RegKind::U32 | RegKind::F32 => 4,
        RegKind::U64 => 8,
    }
}

fn emit_copy_bytes(out: &mut String, dst: &str, src: &str, sz: usize) {
    let n = sz.max(1);
    let _ = write!(
        out,
        "for (uint _bi = 0u; _bi < {n}u; ++_bi) {{ ({dst})[_bi] = ({src})[_bi]; }} "
    );
}

fn val_ty_to_reg_kind(ty: ValTy) -> RegKind {
    match ty {
        ValTy::Pred => RegKind::Pred,
        ValTy::S8 | ValTy::U8 | ValTy::S16 | ValTy::U16 | ValTy::F16 => RegKind::U16,
        ValTy::S32 | ValTy::U32 | ValTy::F16x2 => RegKind::U32,
        ValTy::F32 => RegKind::F32,
        ValTy::S64 | ValTy::U64 => RegKind::U64,
    }
}

fn sanitize_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("fn");
    }
    out
}

fn lower_func(
    pf: &ParsedFunc<'_>,
    sig: &FuncSig,
    shared_map: &HashMap<String, usize>,
    layout: &SharedLayout,
    protos: &ProtoMap,
    env: &KernelEnv<'_>,
    mma_tg_halves: &mut usize,
) -> Result<String, String> {
    let mut ctx = EmitCtx::new(
        HashMap::new(),
        shared_map.clone(),
        layout,
        true,
        protos,
        env,
    );
    let mut decls = Vec::new();
    scan_mem_decls(&pf.ast, &mut decls)?;
    for d in decls {
        if !d.is_shared {
            ctx.add_local(d)?;
        }
    }

    let mut reg_inits = String::new();
    let mut reg_writebacks = String::new();
    let mut sig_params = String::new();
    let mut slot = 0usize;
    for p in &pf.rets {
        let fp = format!("_fp_{slot}");
        slot += 1;
        let _ = write!(sig_params, ",\n    thread uchar* {fp}");
        if p.is_reg {
            let rk = val_ty_to_reg_kind(p.elem_ty);
            let rname = sanitize_reg(&p.name, None);
            let _ = writeln!(reg_inits, "    {} {rname} = {};", rk.msl_decl(), rk.zero_lit());
            let cast = cast_reg_to_val(&rname, rk, p.elem_ty);
            let _ = writeln!(
                reg_writebacks,
                "    *(thread {}*)({fp}) = {cast};",
                p.elem_ty.msl_type()
            );
            ctx.scopes[0].insert(p.name.clone(), RegEntry { msl_name: rname, kind: rk });
            ctx.func_ret_regs.push(p.name.clone());
        } else {
            ctx.param_scopes[0].insert(p.name.clone(), LocalParam { msl_name: fp, size: p.size });
        }
    }
    for p in &pf.args {
        let fp = format!("_fp_{slot}");
        slot += 1;
        let _ = write!(sig_params, ",\n    thread uchar* {fp}");
        if p.is_reg {
            let rk = val_ty_to_reg_kind(p.elem_ty);
            let rname = sanitize_reg(&p.name, None);
            let load = format!("*(thread const {}*)({fp})", p.elem_ty.msl_type());
            let _ = writeln!(
                reg_inits,
                "    {} {rname} = {};",
                rk.msl_decl(),
                cast_val_to_reg(&load, p.elem_ty, rk)
            );
            ctx.scopes[0].insert(p.name.clone(), RegEntry { msl_name: rname, kind: rk });
        } else {
            ctx.param_scopes[0].insert(p.name.clone(), LocalParam { msl_name: fp, size: p.size });
        }
    }

    let (blocks, fn_decls) = ctx.lower_top_level(&pf.ast)?;
    *mma_tg_halves = (*mma_tg_halves).max(ctx.mma_tg_halves);
    let cfg_code = emit_structured_cfg(&blocks);

    let mut out = String::new();
    let _ = writeln!(out, "// PTX func: {}", pf.name);
    let _ = write!(out, "static inline void {}(\n    constant CudaObjTable& _objs", sig.msl_name);
    append_env_sig_params(&mut out, env);
    out.push_str(&sig_params);
    out.push_str("\n) {\n");
    out.push_str("    (void)_objs; (void)_tid; (void)_ntid; (void)_ctaid; (void)_nctaid; (void)_lane; (void)_warp; (void)_nwarp;\n");
    if env.kernel_has_shared {
        out.push_str("    (void)_smem;\n");
    }
    if env.kernel_uses_dyn_smem_size {
        out.push_str("    (void)_dyn_smem_size;\n");
    }
    if env.kernel_uses_func_exit {
        out.push_str("    (void)_exited;\n");
    }
    if env.use_nax_mma {
        out.push_str("    (void)_mma_tg;\n");
    }
    for k in 0..slot {
        let _ = writeln!(out, "    (void)_fp_{k};");
    }
    if ctx.local_bytes > 0 {
        let aligned = align_up(ctx.local_bytes, 16);
        let _ = writeln!(
            out,
            "    thread uchar _lmem[{aligned}] __attribute__((aligned(16)));"
        );
    }
    if ctx.uses_spl {
        out.push_str("    uint64_t _spl = 0ull;\n");
    }
    out.push_str(&reg_inits);
    out.push_str(&fn_decls);
    out.push_str(&cfg_code);
    out.push_str(&reg_writebacks);
    out.push_str("}\n");
    Ok(out)
}

fn lower_recursive_scc(
    scc_id: usize,
    members: &[String],
    parsed: &HashMap<String, ParsedFunc<'_>>,
    func_protos: &HashMap<String, ProtoMap>,
    layout: &SharedLayout,
    env: &KernelEnv<'_>,
    mma_tg_halves: &mut usize,
) -> Result<String, String> {
    struct LoweredMember {
        name: String,
        struct_name: String,
        struct_def: String,
        frame_est: usize,
        blocks_msl: String,
        reg_writebacks: String,
        in_offsets: Vec<(usize, usize)>,
        out_offsets: Vec<(usize, usize)>,
        total_in: usize,
        total_out: usize,
    }
    let mut lowered = Vec::with_capacity(members.len());
    let mut max_frame_est = 0usize;
    let mut max_in = 16usize;
    let mut max_out = 16usize;

    for (mi, fname) in members.iter().enumerate() {
        let pf = &parsed[fname];
        let sname = format!("PtxScc_{scc_id}_F_{mi}");
        let mut ctx = EmitCtx::new(
            HashMap::new(),
            layout.map_for_func(fname),
            layout,
            true,
            &func_protos[fname],
            env,
        );
        ctx.cur_scc = Some((scc_id, mi, sname.clone()));
        let mut decls = Vec::new();
        scan_mem_decls(&pf.ast, &mut decls)?;
        for d in decls {
            if !d.is_shared {
                ctx.add_local(d)?;
            }
        }
        let mut hdr_fields = String::from("    int _bb;\n");
        let mut est = 8usize;
        if !pf.rets.is_empty() {
            let _ = writeln!(hdr_fields, "    uint32_t _ret_dst[{}];", pf.rets.len());
            est += align_up(pf.rets.len() * 4, 16);
        }
        let mut reg_inits = Vec::new();
        let mut reg_writebacks = String::new();
        let mut out_offsets = Vec::new();
        let mut in_offsets = Vec::new();
        let mut o_off = 0usize;
        let mut i_off = 0usize;
        let mut slot = 0usize;
        for p in &pf.rets {
            let fp = format!("_fp_{slot}");
            slot += 1;
            let aligned = align_up(p.size.max(1), 16);
            let _ = writeln!(hdr_fields, "    uchar {fp}[{aligned}] __attribute__((aligned(16)));");
            est += aligned;
            out_offsets.push((o_off, p.size.max(1)));
            o_off += aligned;
            if p.is_reg {
                let rk = val_ty_to_reg_kind(p.elem_ty);
                let rname = sanitize_reg(&p.name, None);
                let _ = writeln!(hdr_fields, "    {} {rname};", rk.msl_decl());
                est += reg_kind_bytes(rk);
                let full = format!("_fr.{rname}");
                let cast = cast_reg_to_val(&full, rk, p.elem_ty);
                let _ = writeln!(
                    reg_writebacks,
                    "            *(thread {}*)(_fr.{fp}) = {cast};",
                    p.elem_ty.msl_type()
                );
                ctx.scopes[0].insert(p.name.clone(), RegEntry { msl_name: full, kind: rk });
            } else {
                ctx.param_scopes[0].insert(
                    p.name.clone(),
                    LocalParam { msl_name: format!("_fr.{fp}"), size: p.size },
                );
            }
        }
        for p in &pf.args {
            let fp = format!("_fp_{slot}");
            slot += 1;
            let aligned = align_up(p.size.max(1), 16);
            let _ = writeln!(hdr_fields, "    uchar {fp}[{aligned}] __attribute__((aligned(16)));");
            est += aligned;
            in_offsets.push((i_off, p.size.max(1)));
            i_off += aligned;
            if p.is_reg {
                let rk = val_ty_to_reg_kind(p.elem_ty);
                let rname = sanitize_reg(&p.name, None);
                let _ = writeln!(hdr_fields, "    {} {rname};", rk.msl_decl());
                est += reg_kind_bytes(rk);
                let full = format!("_fr.{rname}");
                let load = format!("*(thread const {}*)(_fr.{fp})", p.elem_ty.msl_type());
                reg_inits.push(format!("{full} = {};", cast_val_to_reg(&load, p.elem_ty, rk)));
                ctx.scopes[0].insert(p.name.clone(), RegEntry { msl_name: full, kind: rk });
            } else {
                ctx.param_scopes[0].insert(
                    p.name.clone(),
                    LocalParam { msl_name: format!("_fr.{fp}"), size: p.size },
                );
            }
        }
        if ctx.local_bytes > 0 {
            let aligned = align_up(ctx.local_bytes, 16);
            let _ = writeln!(hdr_fields, "    uchar _lmem[{aligned}] __attribute__((aligned(16)));");
            est += aligned;
        }

        let (blocks_msl, body_fields) = ctx.lower_scc_body(&pf.ast, reg_inits)?;
        *mma_tg_halves = (*mma_tg_halves).max(ctx.mma_tg_halves);
        if ctx.uses_spl {
            hdr_fields.push_str("    uint64_t _spl;\n");
            est += 8;
        }
        est = align_up(est + ctx.frame_bytes_est, 16).max(16);
        max_frame_est = max_frame_est.max(est);
        max_in = max_in.max(o_off).max(i_off);
        max_out = max_out.max(o_off);
        let struct_def = format!("struct {sname} {{\n{hdr_fields}{body_fields}}};\n");
        lowered.push(LoweredMember {
            name: fname.clone(),
            struct_name: sname,
            struct_def,
            frame_est: est,
            blocks_msl,
            reg_writebacks,
            in_offsets,
            out_offsets,
            total_in: i_off.max(16),
            total_out: o_off.max(16),
        });
    }

    if max_frame_est > MAX_REC_FRAME_BYTES {
        return Err(format!(
            "recursive PTX .func SCC ({}) frame estimate {max_frame_est} B exceeds {MAX_REC_FRAME_BYTES} B per-thread stack frame budget",
            members.join(", ")
        ));
    }
    let max_depth = (MAX_REC_STACK_BYTES / max_frame_est.max(16))
        .clamp(MAX_REC_DEPTH_MIN, MAX_REC_DEPTH_MAX);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Recursive PTX SCC {scc_id}: {} (max_depth={max_depth}, est_frame={max_frame_est}B)",
        members.join(", ")
    );
    for lm in &lowered {
        let _ = lm.frame_est;
        out.push_str(&lm.struct_def);
    }
    let mut sz_expr = String::from("16u");
    for lm in &lowered {
        sz_expr = format!("(uint32_t(sizeof({})) > {sz_expr} ? uint32_t(sizeof({})) : {sz_expr})", lm.struct_name, lm.struct_name);
    }
    let _ = writeln!(
        out,
        "struct PtxScc_{scc_id}_Slot {{ uchar bytes[(({sz_expr}) + 15u) & ~15u] __attribute__((aligned(16))); }};"
    );

    // Emit trampoline.
    let _ = write!(
        out,
        "static inline void ptx_scc_{scc_id}(\n    uint32_t _entry_fid,\n    constant CudaObjTable& _objs"
    );
    append_env_sig_params(&mut out, env);
    out.push_str(",\n    thread uchar* _scc_out,\n    thread uchar* _scc_in\n) {\n");
    out.push_str("    (void)_objs; (void)_tid; (void)_ntid; (void)_ctaid; (void)_nctaid; (void)_lane; (void)_warp; (void)_nwarp; (void)_scc_out; (void)_scc_in;\n");
    if env.kernel_has_shared {
        out.push_str("    (void)_smem;\n");
    }
    if env.kernel_uses_dyn_smem_size {
        out.push_str("    (void)_dyn_smem_size;\n");
    }
    if env.kernel_uses_func_exit {
        out.push_str("    (void)_exited;\n");
    }
    if env.use_nax_mma {
        out.push_str("    (void)_mma_tg;\n");
    }
    let _ = writeln!(out, "    constexpr uint32_t _MAX_D = {max_depth}u;");
    let _ = writeln!(out, "    thread PtxScc_{scc_id}_Slot _st[_MAX_D];");
    out.push_str("    thread uint32_t _st_fid[_MAX_D];\n");
    out.push_str("    uint32_t _sp = 0u;\n");
    out.push_str("    _st_fid[0] = _entry_fid;\n");
    out.push_str("    switch (_entry_fid) {\n");
    for (mi, lm) in lowered.iter().enumerate() {
        let pf = &parsed[&lm.name];
        let _ = writeln!(out, "        case {mi}u: {{");
        let _ = writeln!(out, "            thread {}& _init = *(thread {}*)&_st[0];", lm.struct_name, lm.struct_name);
        let _ = writeln!(out, "            _init = {}{{}};", lm.struct_name);
        out.push_str("            _init._bb = 0;\n");
        for j in 0..pf.rets.len() {
            let _ = writeln!(out, "            _init._ret_dst[{j}] = 0xffffffffu;");
        }
        for (j, &(off, sz)) in lm.in_offsets.iter().enumerate() {
            let slot = pf.rets.len() + j;
            out.push_str("            ");
            emit_copy_bytes(&mut out, &format!("_init._fp_{slot}"), &format!("_scc_in + {off}u"), sz);
            out.push('\n');
        }
        out.push_str("        } break;\n");
    }
    out.push_str("        default: return;\n    }\n");

    out.push_str("    while (true) {\n");
    out.push_str("        bool _pushed = false;\n");
    out.push_str("        switch (_st_fid[_sp]) {\n");
    for (mi, lm) in lowered.iter().enumerate() {
        let pf = &parsed[&lm.name];
        let _ = writeln!(out, "            case {mi}u: {{");
        let _ = writeln!(out, "                thread {}& _fr = *(thread {}*)&_st[_sp];", lm.struct_name, lm.struct_name);
        out.push_str("                while (_fr._bb >= 0) {\n");
        out.push_str("                    switch (_fr._bb) {\n");
        out.push_str(&lm.blocks_msl);
        out.push_str("                        default: _fr._bb = -1; break;\n");
        out.push_str("                    }\n");
        out.push_str("                    if (_pushed) { break; }\n");
        out.push_str("                }\n");
        out.push_str("                if (!_pushed) {\n");
        out.push_str(&lm.reg_writebacks);
        out.push_str("                    if (_sp == 0u) {\n");
        for (j, &(off, sz)) in lm.out_offsets.iter().enumerate() {
            out.push_str("                        ");
            emit_copy_bytes(&mut out, &format!("_scc_out + {off}u"), &format!("_fr._fp_{j}"), sz);
            out.push('\n');
        }
        out.push_str("                        return;\n");
        out.push_str("                    }\n");
        for (j, p) in pf.rets.iter().enumerate() {
            let sz = p.size.max(1);
            let _ = writeln!(out, "                    if (_fr._ret_dst[{j}] != 0xffffffffu) {{");
            out.push_str("                        ");
            emit_copy_bytes(
                &mut out,
                &format!("((thread uchar*)&_st[_sp - 1u]) + _fr._ret_dst[{j}]"),
                &format!("_fr._fp_{j}"),
                sz,
            );
            out.push_str("\n                    }\n");
        }
        out.push_str("                    _sp -= 1u;\n");
        out.push_str("                }\n");
        out.push_str("            } break;\n");
    }
    out.push_str("            default: return;\n        }\n    }\n}\n");

    // Emit standard-signature entry wrappers for each member so external callers
    // and indirect-call switches call them identically to non-recursive `.func`s.
    let _ = (max_in, max_out);
    for (mi, lm) in lowered.iter().enumerate() {
        let pf = &parsed[&lm.name];
        let sig = &env.funcs[&lm.name];
        let _ = write!(out, "static inline void {}(\n    constant CudaObjTable& _objs", sig.msl_name);
        append_env_sig_params(&mut out, env);
        let total = pf.rets.len() + pf.args.len();
        for k in 0..total {
            let _ = write!(out, ",\n    thread uchar* _fp_{k}");
        }
        out.push_str("\n) {\n");
        let _ = writeln!(out, "    thread uchar _in[{}] __attribute__((aligned(16)));", lm.total_in);
        let _ = writeln!(out, "    thread uchar _out[{}] __attribute__((aligned(16)));", lm.total_out);
        for (j, &(off, sz)) in lm.in_offsets.iter().enumerate() {
            let slot = pf.rets.len() + j;
            out.push_str("    ");
            emit_copy_bytes(&mut out, &format!("_in + {off}u"), &format!("_fp_{slot}"), sz);
            out.push('\n');
        }
        let _ = write!(out, "    ptx_scc_{scc_id}({mi}u, _objs");
        append_env_call_args(&mut out, env);
        out.push_str(", _out, _in);\n");
        if env.kernel_uses_func_exit {
            out.push_str("    if (_exited) { return; }\n");
        }
        for (j, &(off, sz)) in lm.out_offsets.iter().enumerate() {
            out.push_str("    ");
            emit_copy_bytes(&mut out, &format!("_fp_{j}"), &format!("_out + {off}u"), sz);
            out.push('\n');
        }
        out.push_str("}\n");
    }
    Ok(out)
}

fn parse_ptx_int_u64(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r.trim()),
        None => (false, s),
    };
    let v = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        u64::from_str_radix(hex.trim_end_matches(['U', 'u']), 16).ok()?
    } else if let Some(hex) = body.strip_prefix("0f").or_else(|| body.strip_prefix("0F")) {
        u32::from_str_radix(hex, 16).ok()? as u64
    } else if let Some(hex) = body.strip_prefix("0d").or_else(|| body.strip_prefix("0D")) {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        body.trim_end_matches(['U', 'u']).parse::<u64>().ok()?
    };
    Some(if neg { v.wrapping_neg() } else { v })
}

fn collect_const_decls_in_slice(
    src: &str,
    out: &mut Vec<ConstDecl>,
    ro_globals: &mut Vec<ConstDecl>,
    globals: &mut HashSet<String>,
) -> Result<(), String> {
    for part in split_top_level(src, b';') {
        let s = part.trim();
        let (is_global, pos) = match (find_keyword(s, 0, ".const"), find_keyword(s, 0, ".global")) {
            (Some(a), Some(b)) if b < a => (true, b),
            (Some(a), _) => (false, a),
            (None, Some(b)) => (true, b),
            (None, None) => continue,
        };
        let tail = s[pos..].trim();
        let (lhs, rhs) = match tail.split_once('=') {
            Some((l, r)) => (l.trim(), Some(r.trim())),
            None => (tail, None),
        };
        let toks: Vec<&str> = lhs.split_whitespace().collect();
        let mut i = 1usize; // skip .const / .global
        let mut align = 1usize;
        let mut elem_bytes = 0usize;
        while i < toks.len() {
            let t = toks[i];
            if t == ".align" {
                if let Some(a) = toks.get(i + 1).and_then(|x| x.parse::<usize>().ok()) {
                    align = a.max(1);
                }
                i += 2;
                continue;
            }
            if t.starts_with('.') {
                elem_bytes = match t {
                    ".b8" | ".u8" | ".s8" => 1,
                    ".b16" | ".u16" | ".s16" | ".f16" => 2,
                    ".b32" | ".u32" | ".s32" | ".f32" => 4,
                    ".b64" | ".u64" | ".s64" | ".f64" => 8,
                    _ => elem_bytes,
                };
                i += 1;
                continue;
            }
            break;
        }
        if is_global {
            // Uninitialized module-scope `.global` variables require writable,
            // context-lifetime device storage. Initialized constant arrays (e.g.
            // PTX 9.x lookup tables) are parsed as read-only candidates and later
            // promoted only when proven never written or escaped inside the entry;
            // everything else stays in `globals` so any reference fails cleanly.
            let decl = toks[i..].join("");
            let (name, count) = if let Some(lb) = decl.find('[') {
                let rb = decl.find(']').unwrap_or(decl.len());
                let cnt = decl[lb + 1..rb].trim().parse::<usize>().unwrap_or(0);
                (decl[..lb].trim(), cnt)
            } else {
                (decl.as_str(), 1)
            };
            if name.is_empty() {
                continue;
            }
            let mut parsed = None;
            if let Some(init) = rhs {
                if elem_bytes > 0 && count > 0 && count.saturating_mul(elem_bytes) <= (4 << 20) {
                    let inner = init
                        .strip_prefix('{')
                        .and_then(|x| x.strip_suffix('}'))
                        .unwrap_or(init);
                    let mut bytes = vec![0u8; count * elem_bytes];
                    let mut ok = true;
                    let mut k = 0usize;
                    for item in inner.split(',') {
                        let it = item.trim();
                        if it.is_empty() {
                            continue;
                        }
                        if k >= count {
                            ok = false;
                            break;
                        }
                        let Some(v) = parse_ptx_int_u64(it) else {
                            ok = false;
                            break;
                        };
                        let le = v.to_le_bytes();
                        bytes[k * elem_bytes..(k + 1) * elem_bytes].copy_from_slice(&le[..elem_bytes]);
                        k += 1;
                    }
                    if ok && k > 0 {
                        parsed = Some(bytes);
                    }
                }
            }
            if let Some(bytes) = parsed {
                if !ro_globals.iter().any(|c| c.name == name) && !globals.contains(name) {
                    ro_globals.push(ConstDecl { name: name.to_string(), align, bytes });
                }
            } else {
                ro_globals.retain(|c| c.name != name);
                globals.insert(name.to_string());
            }
            continue;
        }
        if elem_bytes == 0 || i >= toks.len() {
            continue;
        }
        let decl = toks[i..].join("");
        let (name, count) = if let Some(lb) = decl.find('[') {
            let rb = decl.find(']').unwrap_or(decl.len());
            let cnt = decl[lb + 1..rb].trim().parse::<usize>().unwrap_or(0);
            (decl[..lb].trim(), cnt)
        } else {
            (decl.as_str(), 1)
        };
        if name.is_empty() || count == 0 || count.saturating_mul(elem_bytes) > (4 << 20) {
            continue;
        }
        let mut bytes = vec![0u8; count * elem_bytes];
        if let Some(init) = rhs {
            let inner = init
                .strip_prefix('{')
                .and_then(|x| x.strip_suffix('}'))
                .unwrap_or(init);
            for (k, item) in inner.split(',').enumerate() {
                if k >= count {
                    break;
                }
                let Some(v) = parse_ptx_int_u64(item) else { continue };
                let le = v.to_le_bytes();
                bytes[k * elem_bytes..(k + 1) * elem_bytes].copy_from_slice(&le[..elem_bytes]);
            }
        }
        if !out.iter().any(|c| c.name == name) {
            out.push(ConstDecl { name: name.to_string(), align, bytes });
        }
    }
    Ok(())
}

fn pack_referenced_consts(
    mod_consts: &[ConstDecl],
    entry_ast: &[Stmt<'_>],
    reach: &Reachable<'_>,
) -> (HashMap<String, usize>, Vec<u8>) {
    let names: HashSet<&str> = mod_consts.iter().map(|c| c.name.as_str()).collect();
    let mut used: HashSet<String> = HashSet::new();
    fn scan(stmts: &[Stmt<'_>], names: &HashSet<&str>, used: &mut HashSet<String>) {
        for st in stmts {
            match st {
                Stmt::Instr(s) => {
                    let b = s.as_bytes();
                    let mut i = 0usize;
                    while i < b.len() {
                        if is_ident_char(b[i]) {
                            let start = i;
                            while i < b.len() && is_ident_char(b[i]) {
                                i += 1;
                            }
                            let tok = &s[start..i];
                            if names.contains(tok) {
                                used.insert(tok.to_string());
                            }
                        } else {
                            i += 1;
                        }
                    }
                }
                Stmt::Block(inner) => scan(inner, names, used),
                _ => {}
            }
        }
    }
    scan(entry_ast, &names, &mut used);
    for fname in &reach.order {
        scan(&reach.parsed[fname].ast, &names, &mut used);
    }
    let mut offsets = HashMap::new();
    let mut buf = Vec::new();
    for c in mod_consts {
        if !used.contains(&c.name) {
            continue;
        }
        let off = align_up(buf.len(), c.align.max(1));
        buf.resize(off, 0);
        offsets.insert(c.name.clone(), off);
        buf.extend_from_slice(&c.bytes);
    }
    (offsets, buf)
}

fn scan_ident_refs(stmts: &[Stmt<'_>], names: &HashSet<&str>, used: &mut HashSet<String>) {
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                let b = s.as_bytes();
                let mut i = 0usize;
                while i < b.len() {
                    if is_ident_char(b[i]) {
                        let start = i;
                        while i < b.len() && is_ident_char(b[i]) {
                            i += 1;
                        }
                        let tok = &s[start..i];
                        if names.contains(tok) {
                            used.insert(tok.to_string());
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            Stmt::Block(inner) => scan_ident_refs(inner, names, used),
            _ => {}
        }
    }
}

fn pack_ro_globals(
    mod_ro_globals: &[ConstDecl],
    entry_ast: &[Stmt<'_>],
    reach: &Reachable<'_>,
    writable_globals: &mut HashSet<String>,
) -> (HashMap<String, usize>, Vec<u8>) {
    let names: HashSet<&str> = mod_ro_globals.iter().map(|c| c.name.as_str()).collect();
    let mut entry_used = HashSet::new();
    let mut func_used = HashSet::new();
    scan_ident_refs(entry_ast, &names, &mut entry_used);
    for fname in &reach.order {
        scan_ident_refs(&reach.parsed[fname].ast, &names, &mut func_used);
    }

    fn collect_instrs<'a>(stmts: &[Stmt<'a>], out: &mut Vec<&'a str>) {
        for st in stmts {
            match st {
                Stmt::Instr(s) => out.push(*s),
                Stmt::Block(inner) => collect_instrs(inner, out),
                _ => {}
            }
        }
    }
    fn expr_mentions(s: &str, sym: &str, tainted: &HashSet<String>) -> bool {
        let b = s.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            if is_ident_char(b[i]) {
                let start = i;
                while i < b.len() && is_ident_char(b[i]) {
                    i += 1;
                }
                let tok = &s[start..i];
                if tok == sym || tainted.contains(tok) {
                    return true;
                }
            } else {
                i += 1;
            }
        }
        false
    }
    fn collect_regs(s: &str, out: &mut HashSet<String>) -> bool {
        let b = s.as_bytes();
        let mut i = 0usize;
        let mut changed = false;
        while i < b.len() {
            if is_ident_char(b[i]) {
                let start = i;
                while i < b.len() && is_ident_char(b[i]) {
                    i += 1;
                }
                let tok = &s[start..i];
                if tok.starts_with('%') && out.insert(tok.to_string()) {
                    changed = true;
                }
            } else {
                i += 1;
            }
        }
        changed
    }

    let mut instrs = Vec::new();
    collect_instrs(entry_ast, &mut instrs);

    let mut offsets = HashMap::new();
    let mut buf = Vec::new();
    for c in mod_ro_globals {
        if func_used.contains(&c.name) {
            writable_globals.insert(c.name.clone());
            continue;
        }
        if !entry_used.contains(&c.name) {
            continue;
        }
        // Conservative flow-insensitive taint check: reject if the symbol or any
        // address derived from it reaches a store, atomic, reduction, call,
        // surface store, async copy, or other escaping/mutating instruction.
        let mut tainted: HashSet<String> = HashSet::new();
        let mut written = false;
        let mut changed = true;
        while changed && !written {
            changed = false;
            for &raw in &instrs {
                let mut s = raw.trim();
                if s.starts_with('@') {
                    let Some(ws) = s.find(|ch: char| ch.is_ascii_whitespace()) else {
                        continue;
                    };
                    s = s[ws..].trim();
                }
                let (op, rest) = match s.find(|ch: char| ch.is_ascii_whitespace()) {
                    Some(ws) => (&s[..ws], s[ws..].trim()),
                    None => (s, ""),
                };
                if rest.is_empty() {
                    continue;
                }
                let base = op.split('.').next().unwrap_or("");
                let args: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
                if args.is_empty() {
                    continue;
                }
                if matches!(
                    base,
                    "st" | "atom" | "red" | "call" | "sust" | "cp" | "stmatrix" | "mbarrier" | "trap"
                ) {
                    if args.iter().any(|a| expr_mentions(a, &c.name, &tainted)) {
                        written = true;
                        break;
                    }
                } else if matches!(
                    base,
                    "ld" | "ldmatrix" | "ldu" | "suld" | "tex" | "tld4" | "txq" | "suq"
                        | "prefetch" | "prefetchu" | "isspacep" | "setp" | "bra" | "bar"
                        | "barrier" | "membar" | "fence" | "ret" | "exit"
                ) {
                    continue;
                } else if args[1..].iter().any(|a| expr_mentions(a, &c.name, &tainted)) {
                    if collect_regs(args[0], &mut tainted) {
                        changed = true;
                    }
                }
            }
        }
        if written {
            writable_globals.insert(c.name.clone());
            continue;
        }
        let off = align_up(buf.len(), c.align.max(16));
        buf.resize(off, 0);
        offsets.insert(c.name.clone(), off);
        buf.extend_from_slice(&c.bytes);
    }
    (offsets, buf)
}

fn collect_shared_decls_in_slice(src: &str, out: &mut Vec<MemDecl>) -> Result<(), String> {
    for part in src.split(';') {
        let s = part.trim();
        let Some(pos) = find_keyword(s, 0, ".shared") else {
            continue;
        };
        // Header directives (`.version`, `.target`, `.address_size`, `.file`)
        // have no trailing `;`, so walk back from `.shared` only across
        // adjacent linkage qualifiers (`.extern`, `.visible`, `.weak`, `.common`).
        let mut start = pos;
        loop {
            let prefix = s[..start].trim_end();
            let tok_start = prefix
                .rfind(|c: char| c.is_ascii_whitespace())
                .map_or(0, |i| i + 1);
            let tok = &prefix[tok_start..];
            if matches!(tok, ".extern" | ".visible" | ".weak" | ".common") {
                start = tok_start;
            } else {
                break;
            }
        }
        if let Some(d) = parse_mem_decl(s[start..].trim())? {
            out.push(d);
        }
    }
    Ok(())
}

fn parse_block<'a>(src: &'a str) -> Result<Vec<Stmt<'a>>, String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        i = skip_ws(src, i);
        if i >= b.len() {
            break;
        }
        if b[i] == b'{' {
            let close = match_delim(src, i, b'{', b'}')
                .ok_or_else(|| "unterminated inline '{' block".to_string())?;
            let inner = parse_block(&src[i + 1..close])?;
            out.push(Stmt::Block(inner));
            i = close + 1;
            continue;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        // Check for label `ident:` at statement start.
        if is_ident_char(b[i]) {
            let (id, end) = read_ident(src, i);
            let after = skip_ws(src, end);
            if b.get(after) == Some(&b':') && b.get(after + 1) != Some(&b':') {
                out.push(Stmt::Label(id));
                i = after + 1;
                continue;
            }
        }
        // Read statement up to `;` at brace depth 0 (so `{r0, r1}` vector operands stay intact).
        let start = i;
        let mut depth = 0usize;
        while i < b.len() {
            match b[i] {
                b'{' => depth += 1,
                b'}' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                b';' if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let stmt = src[start..i].trim();
        if b.get(i) == Some(&b';') {
            i += 1;
        }
        if stmt.is_empty() {
            continue;
        }
        if stmt.starts_with('.') {
            out.push(Stmt::Directive(stmt));
        } else {
            out.push(Stmt::Instr(stmt));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Register tracking & lowering context
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegKind {
    Pred,
    U16,
    U32,
    F32,
    U64,
}

impl RegKind {
    fn msl_decl(self) -> &'static str {
        match self {
            RegKind::Pred => "bool",
            RegKind::U16 => "uint16_t",
            RegKind::U32 => "uint32_t",
            RegKind::F32 => "float",
            RegKind::U64 => "uint64_t",
        }
    }
    fn zero_lit(self) -> &'static str {
        match self {
            RegKind::Pred => "false",
            RegKind::U16 => "0u",
            RegKind::U32 => "0u",
            RegKind::F32 => "0.0f",
            RegKind::U64 => "0ull",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValTy {
    Pred,
    S8,
    U8,
    S16,
    U16,
    F16,
    S32,
    U32,
    F32,
    F16x2,
    S64,
    U64,
}

impl ValTy {
    fn from_ptx(tok: &str) -> Option<Self> {
        Some(match tok {
            "pred" => ValTy::Pred,
            "s8" => ValTy::S8,
            "u8" | "b8" => ValTy::U8,
            "s16" => ValTy::S16,
            "u16" | "b16" => ValTy::U16,
            "f16" => ValTy::F16,
            "s32" => ValTy::S32,
            "u32" | "b32" => ValTy::U32,
            "f32" => ValTy::F32,
            "f16x2" => ValTy::F16x2,
            "s64" => ValTy::S64,
            "u64" | "b64" | "f64" => ValTy::U64,
            _ => return None,
        })
    }
    fn bits(self) -> u32 {
        match self {
            ValTy::Pred => 1,
            ValTy::S8 | ValTy::U8 => 8,
            ValTy::S16 | ValTy::U16 | ValTy::F16 => 16,
            ValTy::S32 | ValTy::U32 | ValTy::F32 | ValTy::F16x2 => 32,
            ValTy::S64 | ValTy::U64 => 64,
        }
    }
    fn bytes(self) -> usize {
        (self.bits() as usize).max(8) / 8
    }
    fn msl_type(self) -> &'static str {
        match self {
            ValTy::Pred => "bool",
            ValTy::S8 => "int8_t",
            ValTy::U8 => "uint8_t",
            ValTy::S16 => "int16_t",
            ValTy::U16 => "uint16_t",
            ValTy::F16 => "half",
            ValTy::S32 => "int32_t",
            ValTy::U32 => "uint32_t",
            ValTy::F32 => "float",
            ValTy::F16x2 => "half2",
            ValTy::S64 => "int64_t",
            ValTy::U64 => "uint64_t",
        }
    }
    fn is_float(self) -> bool {
        matches!(self, ValTy::F16 | ValTy::F32 | ValTy::F16x2)
    }
    fn is_signed(self) -> bool {
        matches!(self, ValTy::S8 | ValTy::S16 | ValTy::S32 | ValTy::S64)
    }
}

#[derive(Debug, Clone)]
struct RegEntry {
    msl_name: String,
    kind: RegKind,
}

#[derive(Debug, Clone)]
enum Term {
    Fallthrough(usize),
    Branch(usize),
    CondBranch { cond: String, target: usize, fall: usize },
    CondReturn { cond: String, fall: usize },
    Return,
}

#[derive(Debug, Clone)]
struct BasicBlock {
    stmts: Vec<String>,
    term: Term,
}

enum ParamLoc {
    EntryConst(usize),
    EntryExpr(String),
    LocalPtr(String, i64),
}

struct EmitCtx<'f> {
    params: HashMap<String, ParamInfo>,
    shared: HashMap<String, usize>,
    static_shared_bytes: usize,
    dyn_shared_offset: usize,
    has_dyn_shared: bool,
    is_func: bool,
    protos: &'f ProtoMap,
    env: &'f KernelEnv<'f>,
    /// When lowering a member of a recursive SCC: `(scc_id, member_idx, struct_name)`.
    cur_scc: Option<(usize, usize, String)>,
    frame_bytes_est: usize,
    local: HashMap<String, usize>,
    local_bytes: usize,
    mma_tg_halves: usize,
    func_ret_regs: Vec<String>,
    uses_spl: bool,
    scopes: Vec<HashMap<String, RegEntry>>,
    param_scopes: Vec<HashMap<String, LocalParam>>,
    tmp_id: usize,
    inline_id: usize,
}

impl<'f> EmitCtx<'f> {
    fn new(
        params: HashMap<String, ParamInfo>,
        shared: HashMap<String, usize>,
        layout: &SharedLayout,
        is_func: bool,
        protos: &'f ProtoMap,
        env: &'f KernelEnv<'f>,
    ) -> Self {
        Self {
            params,
            shared,
            static_shared_bytes: layout.static_bytes,
            dyn_shared_offset: layout.dyn_offset,
            has_dyn_shared: layout.has_dyn,
            is_func,
            protos,
            env,
            cur_scc: None,
            frame_bytes_est: 0,
            local: HashMap::new(),
            local_bytes: 0,
            mma_tg_halves: 0,
            func_ret_regs: Vec::new(),
            uses_spl: false,
            scopes: vec![HashMap::new()],
            param_scopes: vec![HashMap::new()],
            tmp_id: 0,
            inline_id: 0,
        }
    }

    fn next_tmp(&mut self, prefix: &str) -> String {
        let id = self.tmp_id;
        self.tmp_id += 1;
        format!("_{prefix}_{id}")
    }

    fn add_local(&mut self, d: MemDecl) -> Result<(), String> {
        if self.local.contains_key(&d.name) {
            return Ok(());
        }
        let off = align_up(self.local_bytes, d.align.max(1));
        self.local.insert(d.name, off);
        self.local_bytes = off + d.bytes;
        Ok(())
    }

    fn lookup_local_param(&self, ptx_name: &str) -> Option<&LocalParam> {
        for sc in self.param_scopes.iter().rev() {
            if let Some(p) = sc.get(ptx_name) {
                return Some(p);
            }
        }
        None
    }

    fn declare_param_directive(&mut self, s: &str, out_decl: &mut String, indent: &str) -> Result<(), String> {
        let spec = parse_single_param(s, false, false, 0)?;
        let id = self.next_tmp("lp");
        let mname = format!("{id}_{}", sanitize_ident(&spec.name));
        let aligned = align_up(spec.size.max(1), 16);
        let stored_name = if self.cur_scc.is_some() {
            let _ = writeln!(out_decl, "{indent}uchar {mname}[{aligned}] __attribute__((aligned(16)));");
            self.frame_bytes_est += aligned;
            format!("_fr.{mname}")
        } else {
            let _ = writeln!(
                out_decl,
                "{indent}thread uchar {mname}[{aligned}] __attribute__((aligned(16)));"
            );
            mname
        };
        self.param_scopes
            .last_mut()
            .unwrap()
            .insert(spec.name, LocalParam { msl_name: stored_name, size: spec.size });
        Ok(())
    }

    fn lookup_reg(&self, ptx_name: &str) -> Option<&RegEntry> {
        for sc in self.scopes.iter().rev() {
            if let Some(e) = sc.get(ptx_name) {
                return Some(e);
            }
        }
        None
    }

    fn declare_reg_directive(&mut self, s: &str, out_decl: &mut String, indent: &str) -> Result<(), String> {
        let rest_after_reg = s
            .trim()
            .strip_prefix(".reg")
            .ok_or_else(|| format!("bad .reg directive: {s:?}"))?
            .trim_start();
        let toks: Vec<&str> = rest_after_reg.split_whitespace().collect();
        if toks.len() < 2 {
            return Err(format!("bad .reg directive: {s:?}"));
        }
        let mut ti = 0;
        // Skip optional vector width (rare on .reg).
        let mut vec_n = 1usize;
        if toks[ti] == ".v2" {
            vec_n = 2;
            ti += 1;
        } else if toks[ti] == ".v4" {
            vec_n = 4;
            ti += 1;
        }
        let ty_tok = toks.get(ti).copied().unwrap_or("");
        let kind = match ty_tok {
            ".pred" => RegKind::Pred,
            ".b8" | ".u8" | ".s8" | ".b16" | ".u16" | ".s16" | ".f16" => RegKind::U16,
            ".b32" | ".u32" | ".s32" | ".f16x2" => RegKind::U32,
            ".f32" => RegKind::F32,
            ".b64" | ".u64" | ".s64" | ".f64" => RegKind::U64,
            _ => return Err(format!("unsupported .reg type {ty_tok:?} in {s:?}")),
        };
        if vec_n != 1 {
            return Err(format!("unsupported vector .reg directive: {s:?}"));
        }
        let names_part = rest_after_reg[rest_after_reg.find(ty_tok).unwrap() + ty_tok.len()..].trim();
        let is_inline = self.scopes.len() > 1;
        let inline_tag = self.inline_id;
        let mut decl_items = Vec::new();
        let in_scc = self.cur_scc.is_some();
        for item in names_part.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some(lt) = item.find('<') {
                let gt = item
                    .find('>')
                    .ok_or_else(|| format!("unterminated '<' in .reg {item:?}"))?;
                let base = item[..lt].trim();
                let count: usize = item[lt + 1..gt]
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad .reg count in {item:?}"))?;
                for k in 0..count {
                    let pname = format!("{base}{k}");
                    let mname = sanitize_reg(&pname, is_inline.then_some(inline_tag));
                    let stored = if in_scc { format!("_fr.{mname}") } else { mname.clone() };
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .insert(pname, RegEntry { msl_name: stored, kind });
                    decl_items.push(mname);
                }
            } else {
                let mname = sanitize_reg(item, is_inline.then_some(inline_tag));
                let stored = if in_scc { format!("_fr.{mname}") } else { mname.clone() };
                self.scopes
                    .last_mut()
                    .unwrap()
                    .insert(item.to_string(), RegEntry { msl_name: stored, kind });
                decl_items.push(mname);
            }
        }
        if in_scc {
            self.frame_bytes_est += decl_items.len() * reg_kind_bytes(kind);
        }
        for chunk in decl_items.chunks(8) {
            let _ = write!(out_decl, "{indent}{} ", kind.msl_decl());
            for (ci, nm) in chunk.iter().enumerate() {
                if ci > 0 {
                    out_decl.push_str(", ");
                }
                if in_scc {
                    out_decl.push_str(nm);
                } else {
                    let _ = write!(out_decl, "{nm} = {}", kind.zero_lit());
                }
            }
            out_decl.push_str(";\n");
        }
        Ok(())
    }

    fn lower_top_level(&mut self, stmts: &[Stmt<'_>]) -> Result<(Vec<BasicBlock>, String), String> {
        let mut decls = String::new();
        // First pass: assign each label to a block index by building raw blocks
        // with symbolic jump targets, then resolve label -> block index.
        enum RawTerm<'a> {
            Fallthrough,
            Branch(&'a str),
            CondBranch { cond: String, target: &'a str },
            CondReturn { cond: String },
            Return,
        }
        struct RawBlock<'a> {
            stmts: Vec<String>,
            term: RawTerm<'a>,
        }

        let mut raw_blocks: Vec<RawBlock<'_>> = vec![RawBlock {
            stmts: Vec::new(),
            term: RawTerm::Fallthrough,
        }];
        let mut labels: HashMap<&str, usize> = HashMap::new();
        let reg_uses = if self.env.use_nax_mma && self.env.nax_max_nk > 1 {
            count_reg_uses(stmts, &self.func_ret_regs)
        } else {
            HashMap::new()
        };

        let mut si = 0usize;
        while si < stmts.len() {
            let st = &stmts[si];
            match st {
                Stmt::Directive(s) => {
                    if s.starts_with(".reg") {
                        self.declare_reg_directive(s, &mut decls, "    ")?;
                    } else if s.starts_with(".param") {
                        self.declare_param_directive(s, &mut decls, "    ")?;
                    } else if is_mem_decl_directive(s)
                        || s.starts_with(".pragma")
                        || s.starts_with(".loc")
                        || s.starts_with(".file")
                        || s.starts_with(".section")
                        || s.starts_with(".callprototype")
                    {
                        // Already collected or metadata.
                    } else {
                        return Err(format!("unsupported top-level PTX directive: {s:?}"));
                    }
                }
                Stmt::Label(lbl) => {
                    let cur = raw_blocks.last().unwrap();
                    let need_new = !cur.stmts.is_empty() || !matches!(cur.term, RawTerm::Fallthrough);
                    if need_new {
                        raw_blocks.push(RawBlock {
                            stmts: Vec::new(),
                            term: RawTerm::Fallthrough,
                        });
                    }
                    let id = raw_blocks.len() - 1;
                    labels.insert(*lbl, id);
                }
                Stmt::Block(inner) => {
                    let block_msl = self.lower_inline_block(inner)?;
                    raw_blocks.last_mut().unwrap().stmts.push(block_msl);
                }
                Stmt::Instr(s) => {
                    let (pred, body) = split_pred(s)?;
                    let (op, rest) = split_opcode(body)?;
                    if op == "bra" || op == "bra.uni" {
                        let target = rest.trim();
                        let cur = raw_blocks.last_mut().unwrap();
                        cur.term = match pred {
                            None => RawTerm::Branch(target),
                            Some(p) => RawTerm::CondBranch {
                                cond: self.eval_pred(p)?,
                                target,
                            },
                        };
                        raw_blocks.push(RawBlock {
                            stmts: Vec::new(),
                            term: RawTerm::Fallthrough,
                        });
                    } else if op == "exit" {
                        let exit_stmt = if self.env.kernel_uses_func_exit {
                            "_exited = true; return;"
                        } else {
                            "return;"
                        };
                        let cur = raw_blocks.last_mut().unwrap();
                        match pred {
                            None => {
                                cur.stmts.push(exit_stmt.into());
                                cur.term = RawTerm::Return;
                                raw_blocks.push(RawBlock {
                                    stmts: Vec::new(),
                                    term: RawTerm::Fallthrough,
                                });
                            }
                            Some(p) => {
                                let cond = self.eval_pred(p)?;
                                cur.stmts.push(format!("if ({cond}) {{ {exit_stmt} }}"));
                            }
                        }
                    } else if op == "ret" || op.starts_with("ret.") {
                        let cur = raw_blocks.last_mut().unwrap();
                        cur.term = match pred {
                            None => RawTerm::Return,
                            Some(p) => RawTerm::CondReturn {
                                cond: self.eval_pred(p)?,
                            },
                        };
                        raw_blocks.push(RawBlock {
                            stmts: Vec::new(),
                            term: RawTerm::Fallthrough,
                        });
                    } else {
                        if pred.is_none()
                            && self.env.use_nax_mma
                            && (self.env.nax_max_nb > 1 || self.env.nax_max_nk > 1)
                        {
                            if let Some((next_si, hoisted, fused)) = try_fuse_mma_group(
                                stmts,
                                si,
                                self.env.nax_max_nb,
                                self.env.nax_max_nk,
                                &reg_uses,
                            ) {
                                for hi in hoisted {
                                    if let Stmt::Instr(hs) = &stmts[hi] {
                                        let (_, hbody) = split_pred(hs)?;
                                        let (hop, hrest) = split_opcode(hbody)?;
                                        let hcode = self.lower_instr(hop, hrest)?;
                                        if !hcode.is_empty() {
                                            raw_blocks.last_mut().unwrap().stmts.push(hcode);
                                        }
                                    }
                                }
                                let fcode = self.emit_nax_mma_group(&fused)?;
                                raw_blocks.last_mut().unwrap().stmts.push(fcode);
                                si = next_si;
                                continue;
                            }
                        }
                        let mut code = self.lower_instr(op, rest)?;
                        if let Some(p) = pred {
                            let cond = self.eval_pred(p)?;
                            code = format!("if ({cond}) {{ {code} }}");
                        }
                        if !code.is_empty() {
                            raw_blocks.last_mut().unwrap().stmts.push(code);
                        }
                    }
                }
            }
            si += 1;
        }

        let n = raw_blocks.len();
        let mut blocks = Vec::with_capacity(n);
        for (i, rb) in raw_blocks.into_iter().enumerate() {
            let next = if i + 1 < n { Some(i + 1) } else { None };
            let term = match rb.term {
                RawTerm::Fallthrough => match next {
                    Some(nx) => Term::Fallthrough(nx),
                    None => Term::Return,
                },
                RawTerm::Branch(lbl) => {
                    let &t = labels
                        .get(lbl)
                        .ok_or_else(|| format!("undefined PTX branch label {lbl:?}"))?;
                    Term::Branch(t)
                }
                RawTerm::CondBranch { cond, target } => {
                    let &t = labels
                        .get(target)
                        .ok_or_else(|| format!("undefined PTX branch label {target:?}"))?;
                    let fall = next.unwrap_or(t);
                    Term::CondBranch { cond, target: t, fall }
                }
                RawTerm::CondReturn { cond } => match next {
                    Some(nx) => Term::CondReturn { cond, fall: nx },
                    None => Term::Return,
                },
                RawTerm::Return => Term::Return,
            };
            blocks.push(BasicBlock { stmts: rb.stmts, term });
        }
        drop_dead_minmax64_returns(&mut blocks, &self.func_ret_regs);
        Ok((blocks, decls))
    }

    /// Lower a recursive SCC member's body into `case N: { ... } break;` blocks
    /// (flattening inline `{ ... }` scopes so calls inside `{ ... }` suspend/resume
    /// cleanly on the explicit trampoline stack) plus its frame struct fields.
    fn lower_scc_body(
        &mut self,
        stmts: &[Stmt<'_>],
        reg_inits: Vec<String>,
    ) -> Result<(String, String), String> {
        enum SccRawTerm {
            Fallthrough,
            Branch(String),
            CondBranch { cond: String, target: String },
            CondReturn { cond: String },
            Return,
            Custom(String),
        }
        struct SccRawBlock {
            stmts: Vec<String>,
            term: SccRawTerm,
        }
        let mut frame_fields = String::new();
        let mut blocks = vec![SccRawBlock {
            stmts: reg_inits,
            term: SccRawTerm::Fallthrough,
        }];
        let mut labels: HashMap<String, usize> = HashMap::new();

        fn walk_scc(
            ctx: &mut EmitCtx<'_>,
            stmts: &[Stmt<'_>],
            frame_fields: &mut String,
            blocks: &mut Vec<SccRawBlock>,
            labels: &mut HashMap<String, usize>,
        ) -> Result<(), String> {
            for (idx, st) in stmts.iter().enumerate() {
                match st {
                    Stmt::Directive(s) => {
                        if s.starts_with(".reg") {
                            ctx.declare_reg_directive(s, frame_fields, "    ")?;
                        } else if s.starts_with(".param") {
                            ctx.declare_param_directive(s, frame_fields, "    ")?;
                        } else if is_mem_decl_directive(s)
                            || s.starts_with(".pragma")
                            || s.starts_with(".loc")
                            || s.starts_with(".file")
                            || s.starts_with(".section")
                            || s.starts_with(".callprototype")
                        {
                        } else {
                            return Err(format!("unsupported PTX directive in .func: {s:?}"));
                        }
                    }
                    Stmt::Label(lbl) => {
                        let next_is_proto = matches!(
                            stmts.get(idx + 1),
                            Some(Stmt::Directive(d)) if d.starts_with(".callprototype")
                        );
                        if next_is_proto {
                            continue;
                        }
                        let cur = blocks.last().unwrap();
                        if !cur.stmts.is_empty() || !matches!(cur.term, SccRawTerm::Fallthrough) {
                            blocks.push(SccRawBlock {
                                stmts: Vec::new(),
                                term: SccRawTerm::Fallthrough,
                            });
                        }
                        labels.insert((*lbl).to_string(), blocks.len() - 1);
                    }
                    Stmt::Block(inner) => {
                        ctx.inline_id += 1;
                        ctx.scopes.push(HashMap::new());
                        ctx.param_scopes.push(HashMap::new());
                        let r = walk_scc(ctx, inner, frame_fields, blocks, labels);
                        ctx.param_scopes.pop();
                        ctx.scopes.pop();
                        r?;
                    }
                    Stmt::Instr(s) => {
                        let (pred, body) = split_pred(s)?;
                        let (op, rest) = split_opcode(body)?;
                        if op == "bra" || op == "bra.uni" {
                            let target = rest.trim().to_string();
                            blocks.last_mut().unwrap().term = match pred {
                                None => SccRawTerm::Branch(target),
                                Some(p) => SccRawTerm::CondBranch {
                                    cond: ctx.eval_pred(p)?,
                                    target,
                                },
                            };
                            blocks.push(SccRawBlock { stmts: Vec::new(), term: SccRawTerm::Fallthrough });
                        } else if op == "exit" {
                            match pred {
                                None => {
                                    blocks.last_mut().unwrap().stmts.push("_exited = true; return;".into());
                                    blocks.last_mut().unwrap().term = SccRawTerm::Return;
                                    blocks.push(SccRawBlock { stmts: Vec::new(), term: SccRawTerm::Fallthrough });
                                }
                                Some(p) => {
                                    let cond = ctx.eval_pred(p)?;
                                    blocks.last_mut().unwrap().stmts.push(format!("if ({cond}) {{ _exited = true; return; }}"));
                                }
                            }
                        } else if op == "ret" || op.starts_with("ret.") {
                            blocks.last_mut().unwrap().term = match pred {
                                None => SccRawTerm::Return,
                                Some(p) => SccRawTerm::CondReturn { cond: ctx.eval_pred(p)? },
                            };
                            blocks.push(SccRawBlock { stmts: Vec::new(), term: SccRawTerm::Fallthrough });
                        } else if op == "call" || op.starts_with("call.") {
                            let parts: Vec<&str> = split_top_level(rest, b',').into_iter().map(str::trim).collect();
                            if let Some((term_code, wb_stmts)) = ctx.try_lower_scc_call(&parts, pred, frame_fields, blocks.len())? {
                                blocks.last_mut().unwrap().term = SccRawTerm::Custom(term_code);
                                if !wb_stmts.is_empty() {
                                    blocks.push(SccRawBlock { stmts: wb_stmts, term: SccRawTerm::Fallthrough });
                                }
                                blocks.push(SccRawBlock { stmts: Vec::new(), term: SccRawTerm::Fallthrough });
                            } else {
                                let mut code = ctx.lower_call(&parts)?;
                                if let Some(p) = pred {
                                    let cond = ctx.eval_pred(p)?;
                                    code = format!("if ({cond}) {{ {code} }}");
                                }
                                blocks.last_mut().unwrap().stmts.push(code);
                            }
                        } else {
                            let mut code = ctx.lower_instr(op, rest)?;
                            if let Some(p) = pred {
                                let cond = ctx.eval_pred(p)?;
                                code = format!("if ({cond}) {{ {code} }}");
                            }
                            if !code.is_empty() {
                                blocks.last_mut().unwrap().stmts.push(code);
                            }
                        }
                    }
                }
            }
            Ok(())
        }

        walk_scc(self, stmts, &mut frame_fields, &mut blocks, &mut labels)?;
        let n = blocks.len();
        let mut out = String::new();
        for (i, b) in blocks.into_iter().enumerate() {
            let next = if i + 1 < n { (i + 1) as i32 } else { -1 };
            let _ = writeln!(out, "                        case {i}: {{");
            for st in &b.stmts {
                let _ = writeln!(out, "                            {st}");
            }
            match b.term {
                SccRawTerm::Fallthrough => {
                    let _ = writeln!(out, "                            _fr._bb = {next};");
                }
                SccRawTerm::Branch(lbl) => {
                    let &t = labels.get(&lbl).ok_or_else(|| format!("undefined PTX branch label {lbl:?}"))?;
                    let _ = writeln!(out, "                            _fr._bb = {t};");
                }
                SccRawTerm::CondBranch { cond, target } => {
                    let &t = labels.get(&target).ok_or_else(|| format!("undefined PTX branch label {target:?}"))?;
                    let _ = writeln!(out, "                            _fr._bb = ({cond}) ? {t} : {next};");
                }
                SccRawTerm::CondReturn { cond } => {
                    let _ = writeln!(out, "                            _fr._bb = ({cond}) ? -1 : {next};");
                }
                SccRawTerm::Return => {
                    out.push_str("                            _fr._bb = -1;\n");
                }
                SccRawTerm::Custom(code) => {
                    let _ = writeln!(out, "                            {code}");
                }
            }
            out.push_str("                        } break;\n");
        }
        Ok((out, frame_fields))
    }

    fn lower_inline_block(&mut self, stmts: &[Stmt<'_>]) -> Result<String, String> {
        self.inline_id += 1;
        self.scopes.push(HashMap::new());
        self.param_scopes.push(HashMap::new());
        let mut out = String::from("{ ");
        let res: Result<(), String> = (|| {
            for (idx, st) in stmts.iter().enumerate() {
                match st {
                    Stmt::Directive(s) => {
                        if s.starts_with(".reg") {
                            self.declare_reg_directive(s, &mut out, "")?;
                        } else if s.starts_with(".param") {
                            self.declare_param_directive(s, &mut out, "")?;
                        } else if is_mem_decl_directive(s)
                            || s.starts_with(".pragma")
                            || s.starts_with(".loc")
                            || s.starts_with(".callprototype")
                        {
                        } else {
                            return Err(format!("unsupported inline PTX directive: {s:?}"));
                        }
                    }
                    Stmt::Block(inner) => {
                        out.push_str(&self.lower_inline_block(inner)?);
                        out.push(' ');
                    }
                    Stmt::Label(l) => {
                        let next_is_proto = matches!(
                            stmts.get(idx + 1),
                            Some(Stmt::Directive(d)) if d.starts_with(".callprototype")
                        );
                        if !next_is_proto {
                            return Err(format!("unsupported label {l:?} inside inline PTX block"));
                        }
                    }
                    Stmt::Instr(s) => {
                        let (pred, body) = split_pred(s)?;
                        let (op, rest) = split_opcode(body)?;
                        let mut code = if op == "exit" {
                            if self.env.kernel_uses_func_exit {
                                "_exited = true; return;".into()
                            } else {
                                "return;".into()
                            }
                        } else {
                            self.lower_instr(op, rest)?
                        };
                        if let Some(p) = pred {
                            let cond = self.eval_pred(p)?;
                            code = format!("if ({cond}) {{ {code} }}");
                        }
                        if !code.is_empty() {
                            out.push_str(&code);
                            out.push(' ');
                        }
                    }
                }
            }
            Ok(())
        })();
        self.param_scopes.pop();
        self.scopes.pop();
        res?;
        out.push('}');
        Ok(out.replace('\n', " "))
    }

    // -----------------------------------------------------------------------
    // Operand reading / writing
    // -----------------------------------------------------------------------

    fn eval_pred(&mut self, raw: &str) -> Result<String, String> {
        let s = raw.trim();
        if let Some(inner) = s.strip_prefix('!') {
            Ok(format!("!({})", self.read_val(inner.trim(), ValTy::Pred)?))
        } else {
            self.read_val(s, ValTy::Pred)
        }
    }

    fn read_special(&mut self, s: &str) -> Option<(String, RegKind)> {
        Some(match s {
            "%tid.x" => ("_tid.x".into(), RegKind::U32),
            "%tid.y" => ("_tid.y".into(), RegKind::U32),
            "%tid.z" => ("_tid.z".into(), RegKind::U32),
            "%ntid.x" => ("_ntid.x".into(), RegKind::U32),
            "%ntid.y" => ("_ntid.y".into(), RegKind::U32),
            "%ntid.z" => ("_ntid.z".into(), RegKind::U32),
            "%ctaid.x" => ("_ctaid.x".into(), RegKind::U32),
            "%ctaid.y" => ("_ctaid.y".into(), RegKind::U32),
            "%ctaid.z" => ("_ctaid.z".into(), RegKind::U32),
            "%nctaid.x" => ("_nctaid.x".into(), RegKind::U32),
            "%nctaid.y" => ("_nctaid.y".into(), RegKind::U32),
            "%nctaid.z" => ("_nctaid.z".into(), RegKind::U32),
            "%laneid" => ("_lane".into(), RegKind::U32),
            "%warpid" => ("_warp".into(), RegKind::U32),
            "%nwarpid" => ("_nwarp".into(), RegKind::U32),
            "WARP_SZ" => ("32u".into(), RegKind::U32),
            "%lanemask_eq" => ("(1u << _lane)".into(), RegKind::U32),
            "%lanemask_lt" => ("((1u << _lane) - 1u)".into(), RegKind::U32),
            "%lanemask_le" => ("((2u << _lane) - 1u)".into(), RegKind::U32),
            "%lanemask_gt" => ("(~((2u << _lane) - 1u))".into(), RegKind::U32),
            "%lanemask_ge" => ("(~((1u << _lane) - 1u))".into(), RegKind::U32),
            "%dynamic_smem_size" => ("_dyn_smem_size".into(), RegKind::U32),
            "%total_smem_size" => {
                let expr = if self.has_dyn_shared {
                    format!("({}u + _dyn_smem_size)", self.dyn_shared_offset)
                } else {
                    format!("{}u", align_up(self.static_shared_bytes, 16))
                };
                (expr, RegKind::U32)
            }
            "%SPL" | "%SP" => {
                self.uses_spl = true;
                let nm = if self.cur_scc.is_some() { "_fr._spl" } else { "_spl" };
                (nm.into(), RegKind::U64)
            }
            _ => return None,
        })
    }

    fn read_val(&mut self, raw: &str, ty: ValTy) -> Result<String, String> {
        let s = raw.trim();
        if let Some(inner) = s.strip_prefix('!') {
            if ty == ValTy::Pred {
                return Ok(format!("!({})", self.read_val(inner.trim(), ValTy::Pred)?));
            }
        }
        if let Some((expr, rk)) = self.read_special(s) {
            return Ok(cast_reg_to_val(&expr, rk, ty));
        }
        if let Some(re) = self.lookup_reg(s).cloned() {
            return Ok(cast_reg_to_val(&re.msl_name, re.kind, ty));
        }
        if let Some(&off) = self.shared.get(s) {
            return Ok(cast_imm_u64(off as u64, ty));
        }
        if let Some(&off) = self.local.get(s) {
            return Ok(cast_imm_u64(off as u64, ty));
        }
        if let Some(p) = self.params.get(s) {
            return Ok(cast_imm_u64(p.offset as u64, ty));
        }
        if let Some(&off) = self.env.consts.get(s) {
            return Ok(cast_imm_u64(off as u64, ty));
        }
        if let Some(&off) = self.env.ro_globals.get(s) {
            return Ok(cast_reg_to_val(&format!("(_ro_globals_va + {off}ull)"), RegKind::U64, ty));
        }
        if self.env.globals.contains(s) {
            return Err(format!(
                "unsupported module-scope .global variable {s:?} (writable context-lifetime storage is not supported)"
            ));
        }
        if let Some(&fid) = self.env.func_ids.get(s) {
            return Ok(cast_imm_u64(fid, ty));
        }
        // Symbol + immediate offset (e.g. `smem_buf+16`).
        if let Some((sym, off)) = split_sym_offset(s) {
            if let Some(&base) = self.shared.get(sym) {
                return Ok(cast_imm_u64((base as i64 + off) as u64, ty));
            }
            if let Some(&base) = self.local.get(sym) {
                return Ok(cast_imm_u64((base as i64 + off) as u64, ty));
            }
            if let Some(p) = self.params.get(sym) {
                return Ok(cast_imm_u64((p.offset as i64 + off) as u64, ty));
            }
            if let Some(&base) = self.env.consts.get(sym) {
                return Ok(cast_imm_u64((base as i64 + off) as u64, ty));
            }
            if let Some(&base) = self.env.ro_globals.get(sym) {
                return Ok(cast_reg_to_val(
                    &format!("(_ro_globals_va + {}ull)", (base as i64 + off) as u64),
                    RegKind::U64,
                    ty,
                ));
            }
            if self.env.globals.contains(sym) {
                return Err(format!(
                    "unsupported module-scope .global variable {sym:?} (writable context-lifetime storage is not supported)"
                ));
            }
        }
        // Literals
        if let Some(lit) = parse_literal(s, ty)? {
            return Ok(lit);
        }
        Err(format!("unknown PTX operand {s:?} (expected {ty:?})"))
    }

    fn write_val(&mut self, raw: &str, ty: ValTy, expr: &str) -> Result<String, String> {
        let s = raw.trim();
        if s == "_" {
            return Ok(format!("(void)({expr});"));
        }
        if s == "%SPL" || s == "%SP" {
            self.uses_spl = true;
            let nm = if self.cur_scc.is_some() { "_fr._spl" } else { "_spl" };
            return Ok(format!("{nm} = {};", cast_val_to_reg(expr, ty, RegKind::U64)));
        }
        let re = self
            .lookup_reg(s)
            .cloned()
            .ok_or_else(|| format!("unknown destination PTX register {s:?}"))?;
        Ok(format!("{} = {};", re.msl_name, cast_val_to_reg(expr, ty, re.kind)))
    }

    /// Parse `[base]` or `[base+imm]` or `[base-imm]` (and return `(space_hint, expr)`).
    fn parse_mem_addr(&mut self, raw: &str, addr_ty: ValTy) -> Result<String, String> {
        let s = raw.trim();
        let inner = s
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .ok_or_else(|| format!("expected '[addr]' operand, got {s:?}"))?
            .trim();
        if let Some((base, off)) = split_sym_offset(inner) {
            if let Some(p) = self.params.get(base) {
                return Ok(format!("{}u", (p.offset as i64 + off) as u64));
            }
            let be = self.read_val(base, addr_ty)?;
            if off == 0 {
                Ok(be)
            } else if addr_ty == ValTy::U64 {
                Ok(format!("(({be}) + {}ull)", off as u64))
            } else {
                Ok(format!("(({be}) + {}u)", off as u32))
            }
        } else if let Some(p) = self.params.get(inner) {
            Ok(format!("{}u", p.offset))
        } else {
            self.read_val(inner, addr_ty)
        }
    }

    // -----------------------------------------------------------------------
    // Instruction lowering
    // -----------------------------------------------------------------------

    fn lower_instr(&mut self, op: &str, rest: &str) -> Result<String, String> {
        let parts: Vec<&str> = op.split('.').collect();
        let base = parts[0];
        let mods = &parts[1..];
        let args: Vec<&str> = if rest.trim().is_empty() {
            Vec::new()
        } else {
            split_top_level(rest, b',').into_iter().map(str::trim).collect()
        };

        match base {
            "mov" => self.lower_mov(mods, &args),
            "cvta" => self.lower_cvta(mods, &args),
            "cvt" => self.lower_cvt(mods, &args),
            "ld" => self.lower_ld(mods, &args),
            "st" => self.lower_st(mods, &args),
            "add" | "sub" | "mul" | "mad" | "fma" | "div" | "rem" | "min" | "max" => {
                self.lower_arith(base, mods, &args)
            }
            "abs" | "neg" | "rcp" | "ex2" | "sqrt" | "rsqrt" | "lg2" | "sin" | "cos" | "tanh" => {
                self.lower_unary(base, mods, &args)
            }
            "popc" => {
                let ty = last_ty(mods, op)?;
                let a = self.read_val(arg(&args, 1, op)?, ty)?;
                self.write_val(arg(&args, 0, op)?, ValTy::U32, &format!("uint32_t(metal::popcount({a}))"))
            }
            "copysign" => {
                let ty = last_ty(mods, op)?;
                let a = self.read_val(arg(&args, 1, op)?, ty)?;
                let b = self.read_val(arg(&args, 2, op)?, ty)?;
                // PTX copysign d, a, b: sign of a, magnitude of b (opposite of C++ copysign(mag, sign)!).
                let expr = format!("metal::copysign(({b}), ({a}))");
                self.write_val(arg(&args, 0, op)?, ty, &expr)
            }
            "and" | "or" | "xor" => self.lower_bitbin(base, mods, &args),
            "not" => {
                let ty = last_ty(mods, op)?;
                let a = self.read_val(arg(&args, 1, op)?, ty)?;
                let expr = if ty == ValTy::Pred {
                    format!("!({a})")
                } else {
                    format!("~({a})")
                };
                self.write_val(arg(&args, 0, op)?, ty, &expr)
            }
            "shl" | "shr" => self.lower_shift(base, mods, &args),
            "bfe" => self.lower_bfe(mods, &args),
            "bfi" => self.lower_bfi(mods, &args),
            "bfind" => self.lower_bfind(mods, &args),
            "selp" => {
                let ty = last_ty(mods, op)?;
                let a = self.read_val(arg(&args, 1, op)?, ty)?;
                let b = self.read_val(arg(&args, 2, op)?, ty)?;
                let c = self.eval_pred(arg(&args, 3, op)?)?;
                let expr = format!("(({c}) ? ({a}) : ({b}))");
                self.write_val(arg(&args, 0, op)?, ty, &expr)
            }
            "setp" => self.lower_setp(mods, &args, op),
            "set" => self.lower_set(mods, &args, op),
            "bar" => self.lower_bar(mods, &args, op),
            "membar" | "fence" => self.lower_membar_fence(base, mods, op),
            "shfl" => self.lower_shfl(mods, &args, op),
            "vote" => self.lower_vote(mods, &args, op),
            "activemask" => {
                check_mods(op, mods, |m| m == "b32")?;
                self.write_val(
                    arg(&args, 0, op)?,
                    ValTy::U32,
                    "uint32_t(metal::simd_vote::vote_t(metal::simd_ballot(true)))",
                )
            }
            "prmt" => self.lower_prmt(mods, &args, op),
            "dp2a" => self.lower_dp2a(mods, &args, op),
            "dp4a" => self.lower_dp4a(mods, &args, op),
            "cp" => self.lower_cp(mods, &args, op),
            "movmatrix" => self.lower_movmatrix(mods, &args, op),
            "ldmatrix" => self.lower_ldmatrix(mods, &args, op),
            "mma" => self.lower_mma(mods, &args, op),
            "wmma" => self.lower_wmma(mods, &args, op),
            "atom" | "red" => self.lower_atom(base, mods, &args, op),
            "tex" => self.lower_tex(mods, &args, op),
            "tld4" => self.lower_tld4(mods, &args, op),
            "suld" => self.lower_suld(mods, &args, op),
            "sust" => self.lower_sust(mods, &args, op),
            "trap" => Ok(if self.env.kernel_uses_func_exit {
                "_exited = true; return;".into()
            } else {
                "return;".into()
            }),
            "call" => self.lower_call(&args),
            _ => Err(format!("unsupported PTX opcode {op:?} (args: {rest})")),
        }
    }

    fn lower_mov(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let ty = last_ty(mods, "mov")?;
        let dst = arg(args, 0, "mov")?;
        let src = arg(args, 1, "mov")?;
        if dst.starts_with('{') {
            let elems = parse_vec_operands(dst)?;
            let sv = self.read_val(src, ty)?;
            let t = self.next_tmp("mv");
            let mut out = format!("{} {t} = {sv}; ", ty.msl_type());
            match (ty, elems.len()) {
                (ValTy::U32, 2) => {
                    out.push_str(&self.write_val(elems[0], ValTy::U16, &format!("uint16_t({t} & 0xffffu)"))?);
                    out.push(' ');
                    out.push_str(&self.write_val(elems[1], ValTy::U16, &format!("uint16_t({t} >> 16u)"))?);
                }
                (ValTy::U32, 4) => {
                    for (k, e) in elems.iter().enumerate() {
                        out.push_str(&self.write_val(e, ValTy::U8, &format!("uint8_t(({t} >> {}u) & 0xffu)", k * 8))?);
                        out.push(' ');
                    }
                }
                (ValTy::U64, 2) => {
                    out.push_str(&self.write_val(elems[0], ValTy::U32, &format!("uint32_t({t})"))?);
                    out.push(' ');
                    out.push_str(&self.write_val(elems[1], ValTy::U32, &format!("uint32_t({t} >> 32u)"))?);
                }
                (ValTy::U16, 2) => {
                    out.push_str(&self.write_val(elems[0], ValTy::U8, &format!("uint8_t({t} & 0xffu)"))?);
                    out.push(' ');
                    out.push_str(&self.write_val(elems[1], ValTy::U8, &format!("uint8_t({t} >> 8u)"))?);
                }
                _ => return Err(format!("unsupported mov unpack {ty:?} <- {} elems", elems.len())),
            }
            return Ok(out);
        }
        if src.starts_with('{') {
            let elems = parse_vec_operands(src)?;
            let expr = match (ty, elems.len()) {
                (ValTy::U32, 2) => {
                    let a = self.read_val(elems[0], ValTy::U16)?;
                    let b = self.read_val(elems[1], ValTy::U16)?;
                    format!("(uint32_t({a}) | (uint32_t({b}) << 16u))")
                }
                (ValTy::U32, 4) => {
                    let a = self.read_val(elems[0], ValTy::U8)?;
                    let b = self.read_val(elems[1], ValTy::U8)?;
                    let c = self.read_val(elems[2], ValTy::U8)?;
                    let d = self.read_val(elems[3], ValTy::U8)?;
                    format!("(uint32_t({a}) | (uint32_t({b}) << 8u) | (uint32_t({c}) << 16u) | (uint32_t({d}) << 24u))")
                }
                (ValTy::U64, 2) => {
                    let a = self.read_val(elems[0], ValTy::U32)?;
                    let b = self.read_val(elems[1], ValTy::U32)?;
                    format!("(uint64_t({a}) | (uint64_t({b}) << 32u))")
                }
                (ValTy::U16, 2) => {
                    let a = self.read_val(elems[0], ValTy::U8)?;
                    let b = self.read_val(elems[1], ValTy::U8)?;
                    format!("uint16_t(uint32_t({a}) | (uint32_t({b}) << 8u))")
                }
                _ => return Err(format!("unsupported mov pack {ty:?} <- {} elems", elems.len())),
            };
            return self.write_val(dst, ty, &expr);
        }
        let sv = self.read_val(src, ty)?;
        self.write_val(dst, ty, &sv)
    }

    fn is_const_sym_op(&self, op: &str) -> bool {
        let inner = op.trim().trim_start_matches('[').trim_end_matches(']').trim();
        let sym = split_sym_offset(inner).map_or(inner, |(s, _)| s);
        self.env.consts.contains_key(sym)
            && !self.shared.contains_key(sym)
            && !self.local.contains_key(sym)
            && !self.params.contains_key(sym)
    }

    fn lower_cvta(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        // Generic pointers in this translator are global GPU virtual addresses, so
        // only `.global` / `.to.global` conversions are identity; reject other spaces
        // (shared/local/const/param) rather than dropping their offset-vs-pointer space.
        match mods {
            ["global", "u32" | "u64"] | ["to", "global", "u32" | "u64"] => {}
            _ => return Err(format!("unsupported cvta address space/modifiers {mods:?}")),
        }
        let src_op = arg(args, 1, "cvta")?;
        if self.is_const_sym_op(src_op) {
            return Err("cvta on module-scope .const variable is not supported".into());
        }
        let ty = last_ty(mods, "cvta")?;
        let sv = self.read_val(src_op, ty)?;
        self.write_val(arg(args, 0, "cvta")?, ty, &sv)
    }

    fn lower_cvt(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        if mods.contains(&"e4m3x2") {
            check_mods("cvt", mods, |m| {
                matches!(m, "e4m3x2" | "f16x2" | "f32" | "rn" | "satfinite" | "relu")
            })?;
            let dst = arg(args, 0, "cvt")?;
            let relu = mods.contains(&"relu");
            if mods.ends_with(&["f16x2", "e4m3x2"]) {
                let sv = self.read_val(arg(args, 1, "cvt")?, ValTy::U16)?;
                return self.write_val(dst, ValTy::U32, &format!("ptx_e4m3x2_to_f16x2({sv})"));
            }
            if mods.ends_with(&["e4m3x2", "f16x2"]) {
                let sv = self.read_val(arg(args, 1, "cvt")?, ValTy::U32)?;
                return self.write_val(dst, ValTy::U16, &format!("ptx_f16x2_to_e4m3x2({sv}, {relu})"));
            }
            if mods.ends_with(&["e4m3x2", "f32"]) {
                let a = self.read_val(arg(args, 1, "cvt")?, ValTy::F32)?;
                let b = self.read_val(arg(args, 2, "cvt")?, ValTy::F32)?;
                return self.write_val(
                    dst,
                    ValTy::U16,
                    &format!("ptx_f32x2_to_e4m3x2({a}, {b}, {relu})"),
                );
            }
        }
        // Last two type modifiers are dst_ty, src_ty.
        let mut tys = Vec::new();
        let mut rnd = "";
        let mut sat = false;
        let mut satfinite = false;
        let mut relu = false;
        let mut ftz = false;
        let mut raw_tys = Vec::new();
        for &m in mods {
            if let Some(vt) = ValTy::from_ptx(m) {
                tys.push(vt);
                raw_tys.push(m);
            } else if matches!(m, "rn" | "rz" | "rm" | "rp" | "rni" | "rzi" | "rmi" | "rpi") {
                rnd = m;
            } else if m == "sat" {
                sat = true;
            } else if m == "satfinite" {
                satfinite = true;
            } else if m == "relu" {
                relu = true;
            } else if m == "ftz" {
                ftz = true;
            } else {
                return Err(format!("unsupported cvt modifier {m:?} in {mods:?}"));
            }
        }
        if sat && relu {
            return Err(format!("unsupported cvt.sat.relu {mods:?}"));
        }
        if sat && satfinite {
            return Err(format!("unsupported cvt.sat.satfinite {mods:?}"));
        }
        if tys.len() != 2 {
            return Err(format!("bad cvt modifiers: {mods:?}"));
        }
        let (dst_ty, src_ty) = (tys[0], tys[1]);
        let dst = arg(args, 0, "cvt")?;

        if dst_ty == ValTy::F16x2 && src_ty == ValTy::F32 {
            if !matches!(rnd, "" | "rn") {
                return Err(format!("unsupported cvt rounding {rnd:?} (F32 -> F16x2)"));
            }
            // PTX ISA: cvt.rn.f16x2.f32 d, a, b -> d.lo = half(b), d.hi = half(a).
            let mut a = self.read_val(arg(args, 1, "cvt")?, ValTy::F32)?;
            let mut b = self.read_val(arg(args, 2, "cvt")?, ValTy::F32)?;
            if ftz {
                a = wrap_ftz(ValTy::F32, &a);
                b = wrap_ftz(ValTy::F32, &b);
            }
            if satfinite {
                a = format!("ptx_satfinite_f16({a})");
                b = format!("ptx_satfinite_f16({b})");
            }
            let mut expr = format!("half2(half({b}), half({a}))");
            if relu {
                expr = format!("ptx_relu_f16x2({expr})");
            } else if sat {
                expr = format!("metal::saturate({expr})");
            }
            return self.write_val(dst, ValTy::F16x2, &expr);
        }

        if satfinite && !(src_ty == ValTy::F32 && dst_ty == ValTy::F16 && raw_tys[1] == "f32" && raw_tys[0] == "f16") {
            return Err(format!("unsupported cvt.satfinite {mods:?}"));
        }

        let mut sv = self.read_val(arg(args, 1, "cvt")?, src_ty)?;
        let dst_f64 = raw_tys[0] == "f64";
        let src_f64 = raw_tys[1] == "f64";
        if ftz {
            if src_ty != ValTy::F32 && dst_ty != ValTy::F32 {
                return Err(format!("unsupported cvt.ftz ({src_ty:?} -> {dst_ty:?})"));
            }
            // PTX ISA: `cvt.ftz` flushes subnormal single-precision (f32) values only.
            if src_ty == ValTy::F32 {
                sv = wrap_ftz(ValTy::F32, &sv);
            }
        }
        let expr = if src_f64 && dst_f64 {
            if matches!(rnd, "rni" | "rzi" | "rmi" | "rpi") {
                return Err(format!("unsupported cvt rounding {rnd:?} on f64"));
            }
            if sat { format!("ptx_f64_sat({sv})") } else { sv }
        } else if src_f64 && dst_ty.is_float() {
            if matches!(rnd, "rz" | "rm" | "rp" | "rzi" | "rmi" | "rpi") {
                return Err(format!("unsupported cvt rounding {rnd:?} from f64"));
            }
            let mut conv = match dst_ty {
                ValTy::F32 => format!("ptx_f64_to_f32({sv})"),
                ValTy::F16 => format!("ptx_f64_to_f16({sv})"),
                _ => return Err(format!("unsupported cvt to {dst_ty:?} from f64")),
            };
            if sat {
                conv = format!("metal::saturate({conv})");
            }
            conv
        } else if src_f64 {
            return Err(format!("unsupported cvt to {dst_ty:?} from f64"));
        } else if dst_f64 {
            if matches!(rnd, "rni" | "rzi" | "rmi" | "rpi")
                || (matches!(rnd, "rz" | "rm" | "rp") && matches!(src_ty, ValTy::S64 | ValTy::U64))
            {
                return Err(format!("unsupported cvt rounding {rnd:?} to f64"));
            }
            let mut conv = match src_ty {
                ValTy::F32 => format!("ptx_f32_to_f64({sv})"),
                ValTy::F16 => format!("ptx_f32_to_f64(float({sv}))"),
                t if t.is_signed() => format!("ptx_i64_to_f64(int64_t({sv}))"),
                _ => format!("ptx_u64_to_f64(uint64_t({sv}))"),
            };
            if sat {
                conv = format!("ptx_f64_sat({conv})");
            }
            conv
        } else if src_ty.is_float() && dst_ty.is_float() {
            if satfinite {
                sv = format!("ptx_satfinite_f16({sv})");
            }
            // In PTX, `.{rn,rz,rm,rp}i` round to an integer value, whereas
            // `.{rn,rz,rm,rp}` round to the destination floating-point format.
            let mut conv = match rnd {
                "rmi" => format!("{}(metal::floor(float({sv})))", dst_ty.msl_type()),
                "rpi" => format!("{}(metal::ceil(float({sv})))", dst_ty.msl_type()),
                "rzi" => format!("{}(metal::trunc(float({sv})))", dst_ty.msl_type()),
                "rni" => format!("{}(metal::rint(float({sv})))", dst_ty.msl_type()),
                "" | "rn" => format!("{}({sv})", dst_ty.msl_type()),
                "rz" | "rm" | "rp" if src_ty.bits() <= dst_ty.bits() => {
                    format!("{}({sv})", dst_ty.msl_type())
                }
                "rz" | "rm" | "rp" if src_ty == ValTy::F32 && dst_ty == ValTy::F16 => {
                    let mode = match rnd {
                        "rz" => 0u32,
                        "rm" => 1u32,
                        _ => 2u32,
                    };
                    format!("ptx_f32_to_f16_dir({sv}, {mode}u)")
                }
                _ => {
                    return Err(format!(
                        "unsupported float cvt rounding {rnd:?} ({src_ty:?} -> {dst_ty:?})"
                    ));
                }
            };
            if sat {
                conv = format!("metal::saturate({conv})");
            }
            conv
        } else if src_ty.is_float() && !dst_ty.is_float() {
            let rf = format!("float({sv})");
            let r = match rnd {
                "rm" | "rmi" => format!("metal::floor({rf})"),
                "rp" | "rpi" => format!("metal::ceil({rf})"),
                "rz" | "rzi" => format!("metal::trunc({rf})"),
                "rn" | "rni" => format!("metal::rint({rf})"),
                _ => format!("metal::trunc({rf})"),
            };
            match dst_ty {
                ValTy::S32 => format!("ptx_f2i_s32({r})"),
                ValTy::U32 => format!("ptx_f2i_u32({r})"),
                ValTy::S16 => format!("int16_t(metal::clamp(ptx_f2i_s32({r}), -32768, 32767))"),
                ValTy::U16 => format!("uint16_t(metal::min(ptx_f2i_u32({r}), 65535u))"),
                ValTy::S8 => format!("int8_t(metal::clamp(ptx_f2i_s32({r}), -128, 127))"),
                ValTy::U8 => format!("uint8_t(metal::min(ptx_f2i_u32({r}), 255u))"),
                ValTy::S64 => format!("ptx_f2i_s64({r})"),
                ValTy::U64 => format!("ptx_f2i_u64({r})"),
                _ => format!("{}({r})", dst_ty.msl_type()),
            }
        } else if dst_ty.is_float() {
            // Int -> Float (sign/zero extension follows `src_ty`).
            // Reject directed rounding whenever the integer width exceeds the destination
            // significand (24 bits for f32, 11 bits for f16) so we never silently use RNE.
            if matches!(rnd, "rz" | "rm" | "rp" | "rzi" | "rmi" | "rpi") {
                let exact = matches!(
                    (src_ty, dst_ty),
                    (ValTy::S8 | ValTy::U8 | ValTy::S16 | ValTy::U16, ValTy::F32)
                        | (ValTy::S8 | ValTy::U8, ValTy::F16)
                );
                if !exact || matches!(rnd, "rzi" | "rmi" | "rpi") {
                    return Err(format!(
                        "unsupported int-to-float cvt rounding {rnd:?} ({src_ty:?} -> {dst_ty:?})"
                    ));
                }
            }
            let mut conv = format!("{}({sv})", dst_ty.msl_type());
            if sat {
                conv = format!("metal::saturate({conv})");
            }
            conv
        } else if sat {
            // Int -> Int with `.sat`: clamp to the destination integer range before narrowing/re-signing.
            match (src_ty.is_signed(), dst_ty) {
                (true, ValTy::S8) => format!("int8_t(metal::clamp(int64_t({sv}), int64_t(-128), int64_t(127)))"),
                (true, ValTy::S16) => format!("int16_t(metal::clamp(int64_t({sv}), int64_t(-32768), int64_t(32767)))"),
                (true, ValTy::S32) => format!("int32_t(metal::clamp(int64_t({sv}), int64_t(-2147483648), int64_t(2147483647)))"),
                (true, ValTy::S64) => format!("int64_t({sv})"),
                (true, ValTy::U8) => format!("uint8_t(metal::min(uint64_t(metal::max(int64_t({sv}), int64_t(0))), uint64_t(255u)))"),
                (true, ValTy::U16) => format!("uint16_t(metal::min(uint64_t(metal::max(int64_t({sv}), int64_t(0))), uint64_t(65535u)))"),
                (true, ValTy::U32) => format!("uint32_t(metal::min(uint64_t(metal::max(int64_t({sv}), int64_t(0))), uint64_t(4294967295u)))"),
                (true, ValTy::U64) => format!("uint64_t(metal::max(int64_t({sv}), int64_t(0)))"),
                (false, ValTy::U8) => format!("uint8_t(metal::min(uint64_t({sv}), uint64_t(255u)))"),
                (false, ValTy::U16) => format!("uint16_t(metal::min(uint64_t({sv}), uint64_t(65535u)))"),
                (false, ValTy::U32) => format!("uint32_t(metal::min(uint64_t({sv}), uint64_t(4294967295u)))"),
                (false, ValTy::U64) => format!("uint64_t({sv})"),
                (false, ValTy::S8) => format!("int8_t(metal::min(uint64_t({sv}), uint64_t(127u)))"),
                (false, ValTy::S16) => format!("int16_t(metal::min(uint64_t({sv}), uint64_t(32767u)))"),
                (false, ValTy::S32) => format!("int32_t(metal::min(uint64_t({sv}), uint64_t(2147483647u)))"),
                (false, ValTy::S64) => format!("int64_t(metal::min(uint64_t({sv}), uint64_t(9223372036854775807ull)))"),
                _ => return Err(format!("unsupported saturating int cvt ({src_ty:?} -> {dst_ty:?})")),
            }
        } else {
            // Int -> Int (sign/zero extension follows `src_ty`).
            format!("{}({sv})", dst_ty.msl_type())
        };
        let mut expr = expr;
        if ftz && dst_ty == ValTy::F32 {
            expr = wrap_ftz(ValTy::F32, &expr);
        }
        if relu && (!dst_ty.is_float() || dst_f64) {
            return Err(format!("unsupported cvt.relu to {dst_ty:?} ({mods:?})"));
        }
        let expr = if relu {
            wrap_relu(dst_ty, &expr)
        } else {
            expr
        };
        self.write_val(dst, dst_ty, &expr)
    }

    fn resolve_param_loc(&mut self, addr_op: &str) -> Result<ParamLoc, String> {
        let s = addr_op.trim();
        let inner = s
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .ok_or_else(|| format!("expected '[param]' operand, got {s:?}"))?
            .trim();
        let (sym, off) = split_sym_offset(inner).unwrap_or((inner, 0));
        if let Some(lp) = self.lookup_local_param(sym).cloned() {
            return Ok(ParamLoc::LocalPtr(lp.msl_name, off));
        }
        if let Some(p) = self.params.get(sym) {
            return Ok(ParamLoc::EntryConst((p.offset as i64 + off) as usize));
        }
        if self.is_func {
            return Err(format!("unknown .func parameter {inner:?}"));
        }
        Ok(ParamLoc::EntryExpr(self.parse_mem_addr(addr_op, ValTy::U32)?))
    }

    fn operand_byte_size(&self, op: &str) -> Option<usize> {
        let s = op.trim();
        if s == "_" {
            return None;
        }
        if let Some(lp) = self.lookup_local_param(s) {
            return Some(lp.size);
        }
        if let Some(re) = self.lookup_reg(s) {
            return Some(reg_kind_bytes(re.kind));
        }
        None
    }

    fn resolve_indirect_candidates(
        &self,
        callee: &str,
        actual_rets: &[&str],
        actual_args: &[&str],
        proto_name: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let proto = proto_name.and_then(|pn| self.protos.get(pn));
        let mut cands = match_indirect_candidates(
            callee,
            actual_rets.len(),
            actual_args.len(),
            proto,
            self.env.funcs,
            self.env.addr_taken_order,
        )?;
        if proto.is_none() {
            let ret_sz: Vec<Option<usize>> = actual_rets.iter().map(|o| self.operand_byte_size(o)).collect();
            let arg_sz: Vec<Option<usize>> = actual_args.iter().map(|o| self.operand_byte_size(o)).collect();
            cands.retain(|nm| {
                let sig = &self.env.funcs[nm];
                sig.rets.iter().zip(&ret_sz).all(|(s, w)| w.is_none_or(|b| s.size == b))
                    && sig.args.iter().zip(&arg_sz).all(|(s, w)| w.is_none_or(|b| s.size == b))
            });
            if cands.is_empty() {
                return Err(format!(
                    "indirect PTX call via {callee:?} ({} ret, {} arg) has no matching address-taken .func in module",
                    actual_rets.len(),
                    actual_args.len()
                ));
            }
            let first = &self.env.funcs[&cands[0]];
            for nm in &cands[1..] {
                let sig = &self.env.funcs[nm];
                let same = sig.rets.iter().zip(&first.rets).all(|(a, b)| a.size == b.size)
                    && sig.args.iter().zip(&first.args).all(|(a, b)| a.size == b.size);
                if !same {
                    return Err(format!(
                        "indirect PTX call via {callee:?} without .callprototype matches address-taken .func candidates with differing parameter sizes ({:?} vs {:?})",
                        cands[0], nm
                    ));
                }
            }
        }
        Ok(cands)
    }

    fn try_lower_scc_call(
        &mut self,
        args: &[&str],
        pred: Option<&str>,
        frame_fields: &mut String,
        next_bb_base: usize,
    ) -> Result<Option<(String, Vec<String>)>, String> {
        let Some((scc_id, _, ref cur_struct)) = self.cur_scc.clone() else {
            return Ok(None);
        };
        let (ret_raw, callee, arg_raw, proto_name) = parse_call_operands(args)?;
        let actual_rets = parse_paren_list(ret_raw)?;
        let actual_args = parse_paren_list(arg_raw)?;
        let is_indirect = callee.starts_with('%');
        let cands: Vec<String> = if is_indirect {
            self.resolve_indirect_candidates(callee, &actual_rets, &actual_args, proto_name)?
        } else {
            vec![callee.to_string()]
        };
        let touches_scc = cands
            .iter()
            .any(|c| self.env.scc_map.get(c).is_some_and(|&(sid, _)| sid == scc_id));
        if !touches_scc {
            return Ok(None);
        }
        let template_sig = self
            .env
            .funcs
            .get(&cands[0])
            .cloned()
            .ok_or_else(|| format!("undefined PTX .func {:?}", cands[0]))?;
        if actual_rets.len() != template_sig.rets.len() {
            return Err(format!(
                "call {callee}: expected {} return(s), got {}",
                template_sig.rets.len(),
                actual_rets.len()
            ));
        }
        if actual_args.len() != template_sig.args.len() {
            return Err(format!(
                "call {callee}: expected {} argument(s), got {}",
                template_sig.args.len(),
                actual_args.len()
            ));
        }

        // Resolve return destinations inside `_fr` (so they survive across push/pop).
        // Each entry is `Option<(field_name_in_fr, full_expr)>` (`None` = discarded `_`).
        let mut ret_slots: Vec<Option<(String, String)>> = Vec::with_capacity(actual_rets.len());
        let mut wb_stmts = Vec::new();
        for (op, spec) in actual_rets.iter().zip(&template_sig.rets) {
            let aligned = align_up(spec.size.max(1), 16);
            if *op == "_" {
                ret_slots.push(None);
            } else if let Some(lp) = self.lookup_local_param(op).cloned() {
                let field = lp
                    .msl_name
                    .strip_prefix("_fr.")
                    .ok_or_else(|| format!("unexpected non-frame param {} in SCC call", lp.msl_name))?
                    .to_string();
                ret_slots.push(Some((field, lp.msl_name)));
            } else {
                let field = self.next_tmp("cret");
                let _ = writeln!(frame_fields, "    uchar {field}[{aligned}] __attribute__((aligned(16)));");
                self.frame_bytes_est += aligned;
                let full = format!("_fr.{field}");
                let load = format!("*(thread const {}*)({full})", spec.elem_ty.msl_type());
                wb_stmts.push(self.write_val(op, spec.elem_ty, &load)?);
                ret_slots.push(Some((field, full)));
            }
        }
        let post_bb = next_bb_base;
        let skip_bb = if wb_stmts.is_empty() { next_bb_base } else { next_bb_base + 1 };

        // Evaluate non-param scalar arguments once into temporary locals (before push).
        let mut arg_prep = String::new();
        let mut arg_ptrs: Vec<String> = Vec::with_capacity(actual_args.len());
        for (op, spec) in actual_args.iter().zip(&template_sig.args) {
            let aligned = align_up(spec.size.max(1), 16);
            if let Some(lp) = self.lookup_local_param(op).cloned() {
                arg_ptrs.push(lp.msl_name);
            } else {
                let tmp = self.next_tmp("carg");
                let sv = self.read_val(op, spec.elem_ty)?;
                let _ = write!(
                    arg_prep,
                    "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); *(thread {}*)({tmp}) = {sv}; ",
                    spec.elem_ty.msl_type()
                );
                arg_ptrs.push(tmp);
            }
        }

        let emit_candidate = |cname: &str, out: &mut String| {
            let sig = &self.env.funcs[cname];
            if let Some(&(_, cm)) = self.env.scc_map.get(cname).filter(|&&(sid, _)| sid == scc_id) {
                let cstruct = format!("PtxScc_{scc_id}_F_{cm}");
                let _ = write!(
                    out,
                    "if (_sp + 1u >= _MAX_D) {{ _exited = true; return; }} \
                     _fr._bb = {post_bb}; \
                     thread {cstruct}& _ch = *(thread {cstruct}*)&_st[_sp + 1u]; \
                     _ch = {cstruct}{{}}; _ch._bb = 0; "
                );
                for (j, rslot) in ret_slots.iter().enumerate() {
                    match rslot {
                        Some((field, _)) => {
                            let _ = write!(
                                out,
                                "_ch._ret_dst[{j}] = uint32_t(__builtin_offsetof({cur_struct}, {field})); "
                            );
                        }
                        None => {
                            let _ = write!(out, "_ch._ret_dst[{j}] = 0xffffffffu; ");
                        }
                    }
                }
                for (j, (ap, spec)) in arg_ptrs.iter().zip(&sig.args).enumerate() {
                    let slot = sig.rets.len() + j;
                    emit_copy_bytes(out, &format!("_ch._fp_{slot}"), ap, spec.size);
                }
                let _ = write!(out, "_st_fid[_sp + 1u] = {cm}u; _sp += 1u; _pushed = true; ");
            } else {
                // Non-SCC candidate in an indirect call: invoke directly and jump to `post_bb`.
                let mut call_ptrs = Vec::with_capacity(sig.rets.len() + sig.args.len());
                let mut ret_fulls = Vec::new();
                for (j, (rslot, spec)) in ret_slots.iter().zip(&sig.rets).enumerate() {
                    match rslot {
                        Some((_, full)) => {
                            ret_fulls.push(full.clone());
                            call_ptrs.push(full.clone());
                        }
                        None => {
                            let aligned = align_up(spec.size.max(1), 16);
                            let tmp = format!("_dsink_{j}");
                            let _ = write!(out, "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); ");
                            call_ptrs.push(tmp);
                        }
                    }
                }
                for (j, (ap, spec)) in arg_ptrs.iter().zip(&sig.args).enumerate() {
                    if ret_fulls.contains(ap) {
                        let aligned = align_up(spec.size.max(1), 16);
                        let tmp = format!("_darg_{j}");
                        let _ = write!(out, "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); ");
                        emit_copy_bytes(out, &tmp, ap, spec.size);
                        call_ptrs.push(tmp);
                    } else {
                        call_ptrs.push(ap.clone());
                    }
                }
                let _ = write!(out, "{}(_objs", sig.msl_name);
                append_env_call_args(out, self.env);
                for p in &call_ptrs {
                    let _ = write!(out, ", {p}");
                }
                out.push_str("); if (_exited) { return; } ");
                let _ = write!(out, "_fr._bb = {post_bb}; ");
            }
        };

        let mut dispatch = String::new();
        if is_indirect {
            let tv = self.read_val(callee, ValTy::U64)?;
            let _ = write!(dispatch, "{arg_prep}switch (uint64_t({tv})) {{ ");
            for cname in &cands {
                let fid = self.env.func_ids[cname];
                let _ = write!(dispatch, "case {fid}ull: {{ ");
                emit_candidate(cname, &mut dispatch);
                dispatch.push_str("} break; ");
            }
            let _ = write!(dispatch, "default: _fr._bb = {skip_bb}; break; }}");
        } else {
            dispatch.push_str(&arg_prep);
            emit_candidate(&cands[0], &mut dispatch);
        }

        let term = if let Some(p) = pred {
            let cond = self.eval_pred(p)?;
            format!("if ({cond}) {{ {dispatch} }} else {{ _fr._bb = {skip_bb}; }}")
        } else {
            dispatch
        };
        Ok(Some((term, wb_stmts)))
    }

    fn lower_call(&mut self, args: &[&str]) -> Result<String, String> {
        let (ret_raw, callee, arg_raw, proto_name) = parse_call_operands(args)?;
        let actual_rets = parse_paren_list(ret_raw)?;
        let actual_args = parse_paren_list(arg_raw)?;
        let is_indirect = callee.starts_with('%');
        let cands: Vec<String> = if is_indirect {
            self.resolve_indirect_candidates(callee, &actual_rets, &actual_args, proto_name)?
        } else {
            vec![callee.to_string()]
        };
        let sig = self
            .env
            .funcs
            .get(&cands[0])
            .cloned()
            .ok_or_else(|| format!("undefined PTX .func {:?}", cands[0]))?;
        if actual_rets.len() != sig.rets.len() {
            return Err(format!(
                "call {callee}: expected {} return(s), got {}",
                sig.rets.len(),
                actual_rets.len()
            ));
        }
        if actual_args.len() != sig.args.len() {
            return Err(format!(
                "call {callee}: expected {} argument(s), got {}",
                sig.args.len(),
                actual_args.len()
            ));
        }

        let mut out = String::from("{ ");
        let mut call_ptrs = Vec::with_capacity(actual_rets.len() + actual_args.len());
        let mut post_writes = Vec::new();
        let mut ret_msl_names = Vec::new();

        for (op, spec) in actual_rets.iter().zip(&sig.rets) {
            let aligned = align_up(spec.size.max(1), 16);
            if *op == "_" {
                let tmp = self.next_tmp("csink");
                let _ = write!(out, "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); ");
                call_ptrs.push(tmp);
            } else if let Some(lp) = self.lookup_local_param(op).cloned() {
                ret_msl_names.push(lp.msl_name.clone());
                call_ptrs.push(lp.msl_name);
            } else {
                let tmp = self.next_tmp("cret");
                let _ = write!(out, "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); ");
                let load = format!("*(thread const {}*)({tmp})", spec.elem_ty.msl_type());
                post_writes.push(self.write_val(op, spec.elem_ty, &load)?);
                call_ptrs.push(tmp);
            }
        }

        for (op, spec) in actual_args.iter().zip(&sig.args) {
            let aligned = align_up(spec.size.max(1), 16);
            if let Some(lp) = self.lookup_local_param(op).cloned() {
                if ret_msl_names.contains(&lp.msl_name) {
                    let tmp = self.next_tmp("carg");
                    let _ = write!(out, "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); ");
                    emit_copy_bytes(&mut out, &tmp, &lp.msl_name, spec.size);
                    call_ptrs.push(tmp);
                } else {
                    call_ptrs.push(lp.msl_name);
                }
            } else {
                let tmp = self.next_tmp("carg");
                let sv = self.read_val(op, spec.elem_ty)?;
                let _ = write!(
                    out,
                    "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); *(thread {}*)({tmp}) = {sv}; ",
                    spec.elem_ty.msl_type()
                );
                call_ptrs.push(tmp);
            }
        }

        if is_indirect {
            let tv = self.read_val(callee, ValTy::U64)?;
            let _ = write!(out, "bool _matched = false; switch (uint64_t({tv})) {{ ");
            for cname in &cands {
                let csig = &self.env.funcs[cname];
                let fid = self.env.func_ids[cname];
                let _ = write!(out, "case {fid}ull: {}(_objs", csig.msl_name);
                append_env_call_args(&mut out, self.env);
                for p in &call_ptrs {
                    let _ = write!(out, ", {p}");
                }
                out.push_str("); _matched = true; break; ");
            }
            out.push_str("default: break; } ");
            if self.env.kernel_uses_func_exit {
                out.push_str("if (_exited) { return; } ");
            }
            if !post_writes.is_empty() {
                out.push_str("if (_matched) { ");
                for w in post_writes {
                    out.push_str(&w);
                    out.push(' ');
                }
                out.push_str("} ");
            }
        } else {
            let _ = write!(out, "{}(_objs", sig.msl_name);
            append_env_call_args(&mut out, self.env);
            for p in &call_ptrs {
                let _ = write!(out, ", {p}");
            }
            out.push_str("); ");
            if self.env.kernel_uses_func_exit {
                out.push_str("if (_exited) { return; } ");
            }
            for w in post_writes {
                out.push_str(&w);
                out.push(' ');
            }
        }
        out.push('}');
        Ok(out)
    }

    fn lower_ld(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let (space, vec_n, volatile, acquire_scope, ty) = parse_mem_mods(mods, "ld")?;
        let dst = arg(args, 0, "ld")?;
        let addr_op = arg(args, 1, "ld")?;
        let dsts = if vec_n == 1 {
            vec![dst]
        } else {
            let v = parse_vec_operands(dst)?;
            if v.len() != vec_n {
                return Err(format!("ld.v{vec_n} expected {vec_n} destinations, got {}", v.len()));
            }
            v
        };
        let esz = ty.bytes();
        let mt = ty.msl_type();
        if space == MemSpace::Param {
            let loc = self.resolve_param_loc(addr_op)?;
            let mut out = String::new();
            let mut tmps = Vec::with_capacity(vec_n);
            for k in 0..vec_n {
                let vt = self.next_tmp("lv");
                let off = k * esz;
                let load_expr = match &loc {
                    ParamLoc::EntryConst(base) => {
                        format!("*(constant {mt}*)(_params + {}u)", base + off)
                    }
                    ParamLoc::EntryExpr(expr) => {
                        format!("*(constant {mt}*)(_params + (({expr}) + {off}u))")
                    }
                    ParamLoc::LocalPtr(base, boff) => {
                        let byte_off = (*boff + off as i64) as u32;
                        format!("*(thread const {mt}*)({base} + {byte_off}u)")
                    }
                };
                let _ = write!(out, "{mt} {vt} = {load_expr}; ");
                tmps.push(vt);
            }
            for (d, vt) in dsts.into_iter().zip(tmps) {
                out.push_str(&self.write_val(d, ty, &vt)?);
                out.push(' ');
            }
            return Ok(out);
        }
        let eff_space = if space == MemSpace::Global && self.is_const_sym_op(addr_op) {
            MemSpace::Const
        } else {
            space
        };
        let addr_ty = match eff_space {
            MemSpace::Shared | MemSpace::Const => ValTy::U32,
            MemSpace::Global | MemSpace::Local => ValTy::U64,
            MemSpace::Param => unreachable!(),
        };
        let addr = self.parse_mem_addr(addr_op, addr_ty)?;
        let at = self.next_tmp("la");
        let mut out = format!("{} {at} = {addr}; ", addr_ty.msl_type());
        // Load into temporaries first so dst can safely alias the address reg.
        let mut tmps = Vec::with_capacity(vec_n);
        let sm_sp = if self.env.shared_in_device { "device" } else { "threadgroup" };
        let lmem = if self.cur_scc.is_some() { "_fr._lmem" } else { "_lmem" };
        for k in 0..vec_n {
            let vt = self.next_tmp("lv");
            let off = k * esz;
            let load_expr = match eff_space {
                MemSpace::Global if volatile => {
                    format!("*(volatile device const {mt}*)(uintptr_t)({at} + {off}ull)")
                }
                MemSpace::Global => format!("*(device const {mt}*)(uintptr_t)({at} + {off}ull)"),
                MemSpace::Shared if volatile => {
                    format!("*(volatile {sm_sp} {mt}*)(_smem + ({at} + {off}u))")
                }
                MemSpace::Shared => format!("*({sm_sp} const {mt}*)(_smem + ({at} + {off}u))"),
                MemSpace::Const => format!("*(constant {mt}*)(_cmem + ({at} + {off}u))"),
                MemSpace::Local => format!("*(thread const {mt}*)({lmem} + (uint32_t({at}) + {off}u))"),
                MemSpace::Param => unreachable!(),
            };
            let _ = write!(out, "{mt} {vt} = {load_expr}; ");
            tmps.push(vt);
        }
        if let Some(scope) = acquire_scope {
            let _ = write!(
                out,
                "metal::atomic_thread_fence(metal::mem_flags::mem_device | metal::mem_flags::mem_threadgroup | metal::mem_flags::mem_texture, metal::memory_order_seq_cst, metal::{scope}); "
            );
        }
        for (d, vt) in dsts.into_iter().zip(tmps) {
            out.push_str(&self.write_val(d, ty, &vt)?);
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_st(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let (space, vec_n, volatile, release_scope, ty) = parse_mem_mods(mods, "st")?;
        let addr_op = arg(args, 0, "st")?;
        let src = arg(args, 1, "st")?;
        let srcs = if vec_n == 1 {
            vec![src]
        } else {
            let v = parse_vec_operands(src)?;
            if v.len() != vec_n {
                return Err(format!("st.v{vec_n} expected {vec_n} sources, got {}", v.len()));
            }
            v
        };
        let esz = ty.bytes();
        let mt = ty.msl_type();
        if space == MemSpace::Param {
            let loc = self.resolve_param_loc(addr_op)?;
            let ParamLoc::LocalPtr(base, boff) = loc else {
                return Err("st.param into kernel .entry parameter is not supported".into());
            };
            let mut out = String::new();
            for (k, s) in srcs.into_iter().enumerate() {
                let sv = self.read_val(s, ty)?;
                let byte_off = (boff + (k * esz) as i64) as u32;
                let _ = write!(out, "*(thread {mt}*)({base} + {byte_off}u) = {sv}; ");
            }
            return Ok(out);
        }
        if space == MemSpace::Global && self.is_const_sym_op(addr_op) {
            return Err("st to module-scope .const variable is not supported".into());
        }
        let addr_ty = match space {
            MemSpace::Shared | MemSpace::Const => ValTy::U32,
            MemSpace::Global | MemSpace::Local => ValTy::U64,
            MemSpace::Param => unreachable!(),
        };
        let addr = self.parse_mem_addr(addr_op, addr_ty)?;
        let at = self.next_tmp("sa");
        let mut out = format!("{} {at} = {addr}; ", addr_ty.msl_type());
        if let Some(scope) = release_scope {
            let _ = write!(
                out,
                "metal::atomic_thread_fence(metal::mem_flags::mem_device | metal::mem_flags::mem_threadgroup | metal::mem_flags::mem_texture, metal::memory_order_seq_cst, metal::{scope}); "
            );
        }
        let sm_sp = if self.env.shared_in_device { "device" } else { "threadgroup" };
        let lmem = if self.cur_scc.is_some() { "_fr._lmem" } else { "_lmem" };
        for (k, s) in srcs.into_iter().enumerate() {
            let sv = self.read_val(s, ty)?;
            let off = k * esz;
            match space {
                MemSpace::Global if volatile => {
                    let _ = write!(out, "*(volatile device {mt}*)(uintptr_t)({at} + {off}ull) = {sv}; ");
                }
                MemSpace::Global => {
                    let _ = write!(out, "*(device {mt}*)(uintptr_t)({at} + {off}ull) = {sv}; ");
                }
                MemSpace::Shared if volatile => {
                    let _ = write!(out, "*(volatile {sm_sp} {mt}*)(_smem + ({at} + {off}u)) = {sv}; ");
                }
                MemSpace::Shared => {
                    let _ = write!(out, "*({sm_sp} {mt}*)(_smem + ({at} + {off}u)) = {sv}; ");
                }
                MemSpace::Local => {
                    let _ = write!(out, "*(thread {mt}*)({lmem} + (uint32_t({at}) + {off}u)) = {sv}; ");
                }
                MemSpace::Const | MemSpace::Param => {
                    return Err("st.const is not supported".into());
                }
            }
        }
        Ok(out)
    }

    fn lower_arith(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods(base, mods, |m| {
            ValTy::from_ptx(m).is_some()
                || matches!(m, "sat" | "relu" | "rn" | "rz" | "rm" | "rp" | "ftz" | "approx" | "full")
                || (matches!(base, "mul" | "mad") && matches!(m, "lo" | "hi" | "wide"))
        })?;
        let ty = last_ty(mods, base)?;
        let is_f64 = mods.contains(&"f64");
        let sat = mods.contains(&"sat");
        let relu = mods.contains(&"relu");
        let ftz = mods.contains(&"ftz");
        if ftz && (is_f64 || !ty.is_float()) {
            return Err(format!("unsupported {base}.ftz ({mods:?})"));
        }
        if relu
            && (sat
                || is_f64
                || !ty.is_float()
                || !matches!(base, "add" | "sub" | "mul" | "fma" | "mad" | "min" | "max"))
        {
            return Err(format!("unsupported {base}.relu ({mods:?})"));
        }
        let is_wide = mods.contains(&"wide");
        let is_hi = mods.contains(&"hi");
        let dst = arg(args, 0, base)?;

        if is_f64 {
            if let Some(rm) = mods.iter().find(|m| matches!(**m, "rz" | "rm" | "rp")) {
                return Err(format!("unsupported {base}.{rm}.f64 rounding mode"));
            }
            let a = self.read_val(arg(args, 1, base)?, ValTy::U64)?;
            let b = self.read_val(arg(args, 2, base)?, ValTy::U64)?;
            let mut expr = match base {
                "add" => format!("ptx_f64_add({a}, {b})"),
                "sub" => format!("ptx_f64_sub({a}, {b})"),
                "mul" => format!("ptx_f64_mul({a}, {b})"),
                "div" => format!("ptx_f64_div({a}, {b})"),
                "min" => format!("ptx_f64_min({a}, {b})"),
                "max" => format!("ptx_f64_max({a}, {b})"),
                _ => return Err(format!("unsupported {base}.f64")),
            };
            if sat {
                expr = format!("ptx_f64_sat({expr})");
            }
            return self.write_val(dst, ValTy::U64, &expr);
        }

        if (base == "mul" || base == "mad") && is_wide {
            let (out_ty, cast_fn) = match ty {
                ValTy::S16 => (ValTy::S32, "int32_t"),
                ValTy::U16 => (ValTy::U32, "uint32_t"),
                ValTy::S32 => (ValTy::S64, "int64_t"),
                ValTy::U32 => (ValTy::U64, "uint64_t"),
                _ => return Err(format!("unsupported {base}.wide type {ty:?}")),
            };
            if sat {
                return Err(format!("unsupported saturating {base}.wide {mods:?}"));
            }
            let a = self.read_val(arg(args, 1, base)?, ty)?;
            let b = self.read_val(arg(args, 2, base)?, ty)?;
            let prod = format!("({cast_fn}({a}) * {cast_fn}({b}))");
            let expr = if base == "mad" {
                let c = self.read_val(arg(args, 3, base)?, out_ty)?;
                wrapping_bin("+", &prod, &c, out_ty)
            } else {
                prod
            };
            return self.write_val(dst, out_ty, &expr);
        }

        let f32_dir_mode = if ty == ValTy::F32 && matches!(base, "add" | "sub" | "mul") {
            match mods.iter().copied().find(|m| matches!(*m, "rz" | "rm" | "rp")) {
                Some("rz") => Some(0u32),
                Some("rm") => Some(1u32),
                Some("rp") => Some(2u32),
                _ => None,
            }
        } else {
            None
        };
        if ty.is_float() && f32_dir_mode.is_none() {
            if let Some(rm) = mods.iter().find(|m| matches!(**m, "rz" | "rm" | "rp")) {
                return Err(format!("unsupported {base}.{rm} rounding mode for {ty:?}"));
            }
        }
        let mut a = self.read_val(arg(args, 1, base)?, ty)?;
        let mut b = self.read_val(arg(args, 2, base)?, ty)?;
        if ftz {
            a = wrap_ftz(ty, &a);
            b = wrap_ftz(ty, &b);
        }
        let mut expr = match base {
            "add" => {
                if let Some(mode) = f32_dir_mode {
                    format!("ptx_f32_add_dir(({a}), ({b}), {mode}u)")
                } else if ty.is_float() {
                    format!("(({a}) + ({b}))")
                } else if sat && ty == ValTy::S32 {
                    format!("metal::addsat(({a}), ({b}))")
                } else {
                    wrapping_bin("+", &a, &b, ty)
                }
            }
            "sub" => {
                if let Some(mode) = f32_dir_mode {
                    format!("ptx_f32_sub_dir(({a}), ({b}), {mode}u)")
                } else if ty.is_float() {
                    format!("(({a}) - ({b}))")
                } else if sat && ty == ValTy::S32 {
                    format!("metal::subsat(({a}), ({b}))")
                } else {
                    wrapping_bin("-", &a, &b, ty)
                }
            }
            "mul" if is_hi => match ty {
                ValTy::S16 => format!("int16_t((int32_t({a}) * int32_t({b})) >> 16)"),
                ValTy::U16 => format!("uint16_t((uint32_t({a}) * uint32_t({b})) >> 16u)"),
                ValTy::S32 => format!("int32_t((int64_t({a}) * int64_t({b})) >> 32)"),
                ValTy::U32 => format!("uint32_t((uint64_t({a}) * uint64_t({b})) >> 32u)"),
                _ => format!("metal::mulhi(({a}), ({b}))"),
            },
            "mul" => {
                if let Some(mode) = f32_dir_mode {
                    format!("ptx_f32_mul_dir(({a}), ({b}), {mode}u)")
                } else if ty.is_float() {
                    format!("(({a}) * ({b}))")
                } else {
                    wrapping_bin("*", &a, &b, ty)
                }
            }
            "mad" if is_hi => {
                let c = self.read_val(arg(args, 3, base)?, ty)?;
                let hi = match ty {
                    ValTy::S32 => format!("int32_t((int64_t({a}) * int64_t({b})) >> 32)"),
                    ValTy::U32 => format!("uint32_t((uint64_t({a}) * uint64_t({b})) >> 32u)"),
                    _ => format!("metal::mulhi(({a}), ({b}))"),
                };
                if sat && ty == ValTy::S32 {
                    format!("metal::addsat(({hi}), ({c}))")
                } else {
                    wrapping_bin("+", &hi, &c, ty)
                }
            }
            "mad" | "fma" => {
                let mut c = self.read_val(arg(args, 3, base)?, ty)?;
                if ty.is_float() {
                    if ftz {
                        c = wrap_ftz(ty, &c);
                    }
                    format!("metal::fma(({a}), ({b}), ({c}))")
                } else {
                    let prod = wrapping_bin("*", &a, &b, ty);
                    wrapping_bin("+", &prod, &c, ty)
                }
            }
            "div" => {
                if ty.is_float() {
                    format!("(({a}) / ({b}))")
                } else {
                    let z = if ty.bits() == 64 { "0ull" } else { "0u" };
                    format!("(({b}) != 0 ? (({a}) / ({b})) : {}({z}))", ty.msl_type())
                }
            }
            "rem" => {
                let z = if ty.bits() == 64 { "0ull" } else { "0u" };
                format!("(({b}) != 0 ? (({a}) % ({b})) : {}({z}))", ty.msl_type())
            }
            "min" => format!("metal::min(({a}), ({b}))"),
            "max" => format!("metal::max(({a}), ({b}))"),
            _ => unreachable!(),
        };
        if ftz {
            expr = wrap_ftz(ty, &expr);
        }
        if relu {
            expr = wrap_relu(ty, &expr);
        } else if sat && ty.is_float() {
            expr = format!("metal::saturate({expr})");
        } else if sat
            && !(ty == ValTy::S32 && (matches!(base, "add" | "sub") || (base == "mad" && is_hi)))
        {
            return Err(format!("unsupported integer saturation in {base} {mods:?}"));
        }
        self.write_val(dst, ty, &expr)
    }

    fn lower_unary(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods(base, mods, |m| {
            ValTy::from_ptx(m).is_some() || matches!(m, "sat" | "rn" | "rz" | "rm" | "rp" | "ftz" | "approx")
        })?;
        let ty = last_ty(mods, base)?;
        let is_f64 = mods.contains(&"f64");
        let sat = mods.contains(&"sat");
        let ftz = mods.contains(&"ftz");
        if ftz && (is_f64 || !ty.is_float()) {
            return Err(format!("unsupported {base}.ftz ({mods:?})"));
        }
        let mut a = self.read_val(arg(args, 1, base)?, ty)?;
        if is_f64 {
            if let Some(rm) = mods.iter().find(|m| matches!(**m, "rz" | "rm" | "rp")) {
                return Err(format!("unsupported {base}.{rm}.f64 rounding mode"));
            }
            let mut expr = match base {
                "abs" => format!("(({a}) & 0x7fffffffffffffffull)"),
                "neg" => format!("(({a}) ^ 0x8000000000000000ull)"),
                "rcp" => format!("ptx_f64_div(0x3ff0000000000000ull, {a})"),
                "sqrt" => format!("ptx_f64_sqrt({a})"),
                "rsqrt" => format!("ptx_f64_div(0x3ff0000000000000ull, ptx_f64_sqrt({a}))"),
                _ => return Err(format!("unsupported {base}.f64")),
            };
            if sat {
                expr = format!("ptx_f64_sat({expr})");
            }
            return self.write_val(arg(args, 0, base)?, ValTy::U64, &expr);
        }
        if ty.is_float() {
            if let Some(rm) = mods.iter().find(|m| matches!(**m, "rz" | "rm" | "rp")) {
                return Err(format!("unsupported {base}.{rm} rounding mode for {ty:?}"));
            }
        }
        if ftz {
            a = wrap_ftz(ty, &a);
        }
        let mut expr = match base {
            "abs" => format!("metal::abs(({a}))"),
            "neg" => {
                if ty.is_float() {
                    format!("(-({a}))")
                } else {
                    wrapping_neg(&a, ty)
                }
            }
            "rcp" => format!("({}(1.0f) / ({a}))", ty.msl_type()),
            "ex2" => format!("metal::exp2(({a}))"),
            "lg2" => format!("metal::log2(({a}))"),
            "sqrt" => format!("metal::sqrt(({a}))"),
            "rsqrt" => format!("metal::rsqrt(({a}))"),
            "sin" => format!("metal::sin(({a}))"),
            "cos" => format!("metal::cos(({a}))"),
            "tanh" => format!("metal::tanh(({a}))"),
            _ => unreachable!(),
        };
        if ftz {
            expr = wrap_ftz(ty, &expr);
        }
        if sat && ty.is_float() {
            expr = format!("metal::saturate({expr})");
        } else if sat {
            return Err(format!("unsupported integer saturation in {base} {mods:?}"));
        }
        self.write_val(arg(args, 0, base)?, ty, &expr)
    }

    fn lower_bitbin(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods(base, mods, |m| ValTy::from_ptx(m).is_some())?;
        let ty = last_ty(mods, base)?;
        let a = self.read_val(arg(args, 1, base)?, ty)?;
        let b = self.read_val(arg(args, 2, base)?, ty)?;
        let sym = match (base, ty == ValTy::Pred) {
            ("and", true) => "&&",
            ("or", true) => "||",
            ("xor", true) => "!=",
            ("and", false) => "&",
            ("or", false) => "|",
            ("xor", false) => "^",
            _ => unreachable!(),
        };
        self.write_val(arg(args, 0, base)?, ty, &format!("(({a}) {sym} ({b}))"))
    }

    fn lower_shift(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods(base, mods, |m| ValTy::from_ptx(m).is_some())?;
        let ty = last_ty(mods, base)?;
        let a = self.read_val(arg(args, 1, base)?, ty)?;
        let s = self.read_val(arg(args, 2, base)?, ValTy::U32)?;
        let expr = match (base, ty) {
            ("shl", ValTy::U16) => format!("ptx_shl16({a}, {s})"),
            ("shl", ValTy::U32) => format!("ptx_shl32({a}, {s})"),
            ("shl", ValTy::U64) => format!("ptx_shl64({a}, {s})"),
            ("shr", ValTy::U16) => format!("ptx_shru16({a}, {s})"),
            ("shr", ValTy::S16) => format!("ptx_shrs16({a}, {s})"),
            ("shr", ValTy::U32) => format!("ptx_shru32({a}, {s})"),
            ("shr", ValTy::S32) => format!("ptx_shrs32({a}, {s})"),
            ("shr", ValTy::U64) => format!("ptx_shru64({a}, {s})"),
            ("shr", ValTy::S64) => format!("ptx_shrs64({a}, {s})"),
            _ => return Err(format!("unsupported shift {base}.{mods:?}")),
        };
        self.write_val(arg(args, 0, base)?, ty, &expr)
    }

    fn lower_bfe(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods("bfe", mods, |m| ValTy::from_ptx(m).is_some())?;
        let ty = last_ty(mods, "bfe")?;
        let a = self.read_val(arg(args, 1, "bfe")?, ty)?;
        let pos = self.read_val(arg(args, 2, "bfe")?, ValTy::U32)?;
        let len = self.read_val(arg(args, 3, "bfe")?, ValTy::U32)?;
        let expr = match ty {
            ValTy::U32 => format!("ptx_bfe_u32({a}, {pos}, {len})"),
            ValTy::S32 => format!("ptx_bfe_s32({a}, {pos}, {len})"),
            ValTy::U64 => format!("ptx_bfe_u64({a}, {pos}, {len})"),
            ValTy::S64 => format!("ptx_bfe_s64({a}, {pos}, {len})"),
            _ => return Err(format!("unsupported bfe type {ty:?}")),
        };
        self.write_val(arg(args, 0, "bfe")?, ty, &expr)
    }

    fn lower_bfi(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods("bfi", mods, |m| ValTy::from_ptx(m).is_some())?;
        let ty = last_ty(mods, "bfi")?;
        let a = self.read_val(arg(args, 1, "bfi")?, ty)?;
        let b = self.read_val(arg(args, 2, "bfi")?, ty)?;
        let pos = self.read_val(arg(args, 3, "bfi")?, ValTy::U32)?;
        let len = self.read_val(arg(args, 4, "bfi")?, ValTy::U32)?;
        let expr = match ty {
            ValTy::U32 => format!("ptx_bfi32({a}, {b}, {pos}, {len})"),
            ValTy::U64 => format!("ptx_bfi64({a}, {b}, {pos}, {len})"),
            _ => return Err(format!("unsupported bfi type {ty:?}")),
        };
        self.write_val(arg(args, 0, "bfi")?, ty, &expr)
    }

    fn lower_bfind(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        check_mods("bfind", mods, |m| ValTy::from_ptx(m).is_some() || m == "shiftamt")?;
        let ty = last_ty(mods, "bfind")?;
        let shiftamt = mods.contains(&"shiftamt");
        let a = self.read_val(arg(args, 1, "bfind")?, ty)?;
        let expr = match (ty, shiftamt) {
            (ValTy::U32, true) => format!("(({a}) == 0u ? 0xffffffffu : metal::clz({a}))"),
            (ValTy::U32, false) => format!("(({a}) == 0u ? 0xffffffffu : (31u - metal::clz({a})))"),
            (ValTy::S32, true) => format!("ptx_bfind_s32({a}, true)"),
            (ValTy::S32, false) => format!("ptx_bfind_s32({a}, false)"),
            _ => return Err(format!("unsupported bfind modifiers {mods:?}")),
        };
        self.write_val(arg(args, 0, "bfind")?, ValTy::U32, &expr)
    }

    fn lower_setp(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let ty = last_ty(mods, op)?;
        let is_f64 = mods.contains(&"f64");
        let cmp = mods.first().copied().ok_or_else(|| format!("missing cmp in {op}"))?;
        check_mods(op, &mods[1..], |m| {
            ValTy::from_ptx(m).is_some() || matches!(m, "and" | "or" | "xor" | "ftz")
        })?;
        let ftz = mods.contains(&"ftz");
        if ftz && (is_f64 || !ty.is_float()) {
            return Err(format!("unsupported ftz in {op}"));
        }
        let bool_op = mods
            .iter()
            .copied()
            .find(|m| matches!(*m, "and" | "or" | "xor"));
        let mut a = self.read_val(arg(args, 1, op)?, ty)?;
        let mut b = self.read_val(arg(args, 2, op)?, ty)?;
        if ftz {
            a = wrap_ftz(ty, &a);
            b = wrap_ftz(ty, &b);
        }
        let raw_cond = if is_f64 {
            emit_cmp_f64(cmp, &a, &b, op)?
        } else {
            emit_cmp(cmp, &a, &b, ty, op)?
        };
        let combine = |bo: &str, lhs: &str, rhs: &str| match bo {
            "and" => format!("(({lhs}) && ({rhs}))"),
            "or" => format!("(({lhs}) || ({rhs}))"),
            "xor" => format!("(({lhs}) != ({rhs}))"),
            _ => unreachable!(),
        };
        let dst = arg(args, 0, op)?;
        if let Some((p, q)) = dst.split_once('|') {
            // PTX ISA: t = CmpOp(a, b); p = BoolOp(t, c); q = BoolOp(!t, c).
            let t = self.next_tmp("sp");
            let not_t = format!("!{t}");
            let (mut out, p_expr, q_expr) = if let Some(bo) = bool_op {
                let c = self.eval_pred(arg(args, 3, op)?)?;
                let cv = self.next_tmp("sc");
                (
                    format!("bool {t} = {raw_cond}; bool {cv} = {c}; "),
                    combine(bo, &t, &cv),
                    combine(bo, &not_t, &cv),
                )
            } else {
                (format!("bool {t} = {raw_cond}; "), t, not_t)
            };
            out.push_str(&self.write_val(p, ValTy::Pred, &p_expr)?);
            out.push(' ');
            out.push_str(&self.write_val(q, ValTy::Pred, &q_expr)?);
            Ok(out)
        } else if let Some(bo) = bool_op {
            let c = self.eval_pred(arg(args, 3, op)?)?;
            self.write_val(dst, ValTy::Pred, &combine(bo, &raw_cond, &c))
        } else {
            self.write_val(dst, ValTy::Pred, &raw_cond)
        }
    }

    fn lower_set(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let cmp = mods.first().copied().ok_or_else(|| format!("missing cmp in {op}"))?;
        check_mods(op, &mods[1..], |m| {
            ValTy::from_ptx(m).is_some() || matches!(m, "and" | "or" | "xor" | "ftz")
        })?;
        let raw_tys: Vec<&str> = mods.iter().copied().filter(|m| ValTy::from_ptx(m).is_some()).collect();
        let tys: Vec<ValTy> = raw_tys.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys.len() != 2 {
            return Err(format!("unsupported set modifiers in {op}"));
        }
        let (dst_ty, src_ty) = (tys[0], tys[1]);
        let dst_f64 = raw_tys[0] == "f64";
        let src_f64 = raw_tys[1] == "f64";
        let ftz = mods.contains(&"ftz");
        if ftz && (src_f64 || !src_ty.is_float()) {
            return Err(format!("unsupported ftz in {op}"));
        }
        let mut a = self.read_val(arg(args, 1, op)?, src_ty)?;
        let mut b = self.read_val(arg(args, 2, op)?, src_ty)?;
        if ftz {
            a = wrap_ftz(src_ty, &a);
            b = wrap_ftz(src_ty, &b);
        }
        let bool_op = mods.iter().copied().find(|m| matches!(*m, "and" | "or" | "xor"));
        let combine = |bo: &str, lhs: &str, rhs: &str| match bo {
            "and" => format!("(({lhs}) && ({rhs}))"),
            "or" => format!("(({lhs}) || ({rhs}))"),
            "xor" => format!("(({lhs}) != ({rhs}))"),
            _ => unreachable!(),
        };
        if dst_ty == ValTy::F16x2 && src_ty == ValTy::F16x2 {
            let ta = self.next_tmp("sa");
            let tb = self.next_tmp("sb");
            let mut cx = emit_cmp(cmp, &format!("{ta}.x"), &format!("{tb}.x"), ValTy::F16, op)?;
            let mut cy = emit_cmp(cmp, &format!("{ta}.y"), &format!("{tb}.y"), ValTy::F16, op)?;
            let mut out = format!("half2 {ta} = {a}; half2 {tb} = {b}; ");
            if let Some(bo) = bool_op {
                let c = self.eval_pred(arg(args, 3, op)?)?;
                let cv = self.next_tmp("sc");
                let _ = write!(out, "bool {cv} = {c}; ");
                cx = combine(bo, &cx, &cv);
                cy = combine(bo, &cy, &cv);
            }
            out.push_str(&self.write_val(
                arg(args, 0, op)?,
                ValTy::F16x2,
                &format!("half2(({cx}) ? half(1.0h) : half(0.0h), ({cy}) ? half(1.0h) : half(0.0h))"),
            )?);
            return Ok(out);
        }
        if src_ty == ValTy::F16x2 && (dst_ty == ValTy::U32 || dst_ty == ValTy::S32) {
            let ta = self.next_tmp("sa");
            let tb = self.next_tmp("sb");
            let mut cx = emit_cmp(cmp, &format!("{ta}.x"), &format!("{tb}.x"), ValTy::F16, op)?;
            let mut cy = emit_cmp(cmp, &format!("{ta}.y"), &format!("{tb}.y"), ValTy::F16, op)?;
            let mut out = format!("half2 {ta} = {a}; half2 {tb} = {b}; ");
            if let Some(bo) = bool_op {
                let c = self.eval_pred(arg(args, 3, op)?)?;
                let cv = self.next_tmp("sc");
                let _ = write!(out, "bool {cv} = {c}; ");
                cx = combine(bo, &cx, &cv);
                cy = combine(bo, &cy, &cv);
            }
            out.push_str(&self.write_val(
                arg(args, 0, op)?,
                ValTy::U32,
                &format!("((({cx}) ? 0xffffu : 0u) | (({cy}) ? 0xffff0000u : 0u))"),
            )?);
            return Ok(out);
        }
        let mut c = if src_f64 {
            emit_cmp_f64(cmp, &a, &b, op)?
        } else {
            emit_cmp(cmp, &a, &b, src_ty, op)?
        };
        if let Some(bo) = bool_op {
            let pred = self.eval_pred(arg(args, 3, op)?)?;
            c = combine(bo, &c, &pred);
        }
        let expr = if dst_f64 {
            format!("(({c}) ? 0x3ff0000000000000ull : 0ull)")
        } else if dst_ty.is_float() {
            format!("(({c}) ? {}(1.0f) : {}(0.0f))", dst_ty.msl_type(), dst_ty.msl_type())
        } else {
            format!("(({c}) ? {}(-1) : {}(0))", dst_ty.msl_type(), dst_ty.msl_type())
        };
        self.write_val(arg(args, 0, op)?, dst_ty, &expr)
    }

    fn lower_bar(&self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        match mods {
            ["warp", "sync"] if args.len() == 1 => {
                // `simdgroup_barrier` synchronizes the entire warp; reject partial or dynamic masks.
                if !matches!(parse_literal(args[0].trim(), ValTy::U32), Ok(Some(ref s)) if s == "4294967295u") {
                    return Err(format!("unsupported partial-warp barrier {op} {args:?}"));
                }
                Ok("simdgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);".into())
            }
            ["sync"] | ["sync", "aligned"] | ["cta", "sync"] | ["cta", "sync", "aligned"]
                if args.len() == 1 =>
            {
                // Single-operand `bar.sync a` waits for all threads in the CTA.
                // Counted (`bar.sync a, b`), `bar.arrive`, and `bar.red` forms are rejected below.
                Ok("threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);".into())
            }
            _ => Err(format!("unsupported barrier {op} {args:?}")),
        }
    }

    fn lower_membar_fence(&self, base: &str, mods: &[&str], op: &str) -> Result<String, String> {
        // PTX `membar`/`fence` order accesses of the issuing thread only; never
        // emit `threadgroup_barrier` (which would deadlock in divergent control flow).
        let scope = match (base, mods) {
            ("membar", ["cta"]) | ("fence", ["cta"] | ["sc", "cta"] | ["acq_rel", "cta"]) => {
                "thread_scope_threadgroup"
            }
            ("membar", ["gl"]) | ("fence", ["gpu"] | ["sc", "gpu"] | ["acq_rel", "gpu"]) => {
                "thread_scope_device"
            }
            _ => return Err(format!("unsupported memory fence {op}")),
        };
        Ok(format!(
            "metal::atomic_thread_fence(metal::mem_flags::mem_device | metal::mem_flags::mem_threadgroup | metal::mem_flags::mem_texture, metal::memory_order_seq_cst, metal::{scope});"
        ))
    }

    fn lower_shfl(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| matches!(m, "sync" | "down" | "up" | "bfly" | "idx" | "b32"))?;
        let mode = if mods.contains(&"down") {
            "down"
        } else if mods.contains(&"up") {
            "up"
        } else if mods.contains(&"bfly") {
            "bfly"
        } else if mods.contains(&"idx") {
            "idx"
        } else {
            return Err(format!("unsupported shfl mode in {op}"));
        };
        let dst = arg(args, 0, op)?;
        let a = self.read_val(arg(args, 1, op)?, ValTy::U32)?;
        let b = self.read_val(arg(args, 2, op)?, ValTy::U32)?;
        let c = self.read_val(arg(args, 3, op)?, ValTy::U32)?;
        let (d_reg, p_reg) = match dst.split_once('|') {
            Some((d, p)) => (d, Some(p)),
            None => (dst, None),
        };
        let tv = self.next_tmp("sv");
        let tp = self.next_tmp("sp");
        let mut out = format!("bool {tp} = false; uint32_t {tv} = ptx_shfl_{mode}({a}, {b}, {c}, _lane, {tp}); ");
        out.push_str(&self.write_val(d_reg, ValTy::U32, &tv)?);
        if let Some(p) = p_reg {
            out.push(' ');
            out.push_str(&self.write_val(p, ValTy::Pred, &tp)?);
        }
        Ok(out)
    }

    fn lower_ldmatrix(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let count = if mods.contains(&"x4") {
            4
        } else if mods.contains(&"x2") {
            2
        } else if mods.contains(&"x1") {
            1
        } else {
            return Err(format!("unsupported ldmatrix count in {op}"));
        };
        let trans = mods.contains(&"trans");
        let dsts = parse_vec_operands(arg(args, 0, op)?)?;
        if dsts.len() != count {
            return Err(format!("{op}: expected {count} dest regs"));
        }
        let addr = self.parse_mem_addr(arg(args, 1, op)?, ValTy::U32)?;
        let ta = self.next_tmp("lma");
        let mut out = format!("uint32_t {ta} = {addr}; ");
        let mut tmps = Vec::with_capacity(count);
        for m in 0..count {
            let tm = self.next_tmp("lm");
            if trans {
                let _ = write!(
                    out,
                    "uint32_t {tm} = ptx_ldmatrix_m8n8_trans(_smem, {ta}, _lane, {m}u); "
                );
            } else {
                let _ = write!(
                    out,
                    "uint32_t {tm} = ptx_ldmatrix_m8n8(_smem, {ta}, _lane, {m}u); "
                );
            }
            tmps.push(tm);
        }
        for (d, tm) in dsts.into_iter().zip(tmps) {
            out.push_str(&self.write_val(d, ValTy::U32, &tm)?);
            out.push(' ');
        }
        Ok(out)
    }

    fn emit_nax_mma_group(&mut self, fused: &FusedMmaGroup) -> Result<String, String> {
        let (nb, nk, a_regs, b_regs, c_regs, d_regs): (
            usize,
            usize,
            Vec<&str>,
            Vec<&str>,
            Vec<&str>,
            Vec<&str>,
        ) = match fused {
            FusedMmaGroup::ShareN(ops) => {
                let nb = ops.len();
                let a = ops[0].a.iter().map(String::as_str).collect();
                let mut b = Vec::with_capacity(nb * 2);
                let mut c = Vec::with_capacity(nb * 2);
                let mut d = Vec::with_capacity(nb * 2);
                for op in ops {
                    b.extend(op.b.iter().map(String::as_str));
                    c.extend(op.c.iter().map(String::as_str));
                    d.extend(op.d.iter().map(String::as_str));
                }
                (nb, 1, a, b, c, d)
            }
            FusedMmaGroup::ChainK(ops) => {
                let nk = ops.len();
                let mut a = Vec::with_capacity(nk * 4);
                let mut b = Vec::with_capacity(nk * 2);
                for op in ops {
                    a.extend(op.a.iter().map(String::as_str));
                    b.extend(op.b.iter().map(String::as_str));
                }
                let c = ops[0].c.iter().map(String::as_str).collect();
                let d = ops.last().unwrap().d.iter().map(String::as_str).collect();
                (1, nk, a, b, c, d)
            }
        };
        let n = nb * 8;
        let k = nk * 16;
        self.mma_tg_halves = self.mma_tg_halves.max(16 * k + n * k + 16 * n);
        let mut out = String::from("{ uint32_t _ma[");
        let _ = write!(out, "{}] = {{ ", a_regs.len());
        for (idx, r) in a_regs.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&self.read_val(r, ValTy::U32)?);
        }
        let _ = write!(out, " }}; uint32_t _mb[{}] = {{ ", b_regs.len());
        for (idx, r) in b_regs.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&self.read_val(r, ValTy::U32)?);
        }
        let _ = write!(out, " }}; uint32_t _mc[{}] = {{ ", c_regs.len());
        for (idx, r) in c_regs.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&self.read_val(r, ValTy::U32)?);
        }
        let _ = write!(
            out,
            " }}; ptx_mma_nax_16_f16<{nb}, {nk}>(_mma_tg + _warp * _MMA_TG_STRIDE, _ma, _mb, _mc, _lane); "
        );
        for (idx, r) in d_regs.iter().enumerate() {
            out.push_str(&self.write_val(r, ValTy::U32, &format!("_mc[{idx}]"))?);
            out.push(' ');
        }
        out.push('}');
        Ok(out)
    }

    fn lower_vote(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| matches!(m, "sync" | "ballot" | "any" | "all" | "uni" | "pred" | "b32"))?;
        let is_sync = mods.contains(&"sync");
        let dst = arg(args, 0, op)?;
        let pred = self.eval_pred(arg(args, 1, op)?)?;
        let mask = if is_sync {
            self.read_val(arg(args, 2, op)?, ValTy::U32)?
        } else {
            "0xffffffffu".into()
        };
        let tv = self.next_tmp("vb");
        let tm = self.next_tmp("vm");
        let mut out = format!(
            "uint32_t {tm} = ({mask}) & uint32_t(metal::simd_vote::vote_t(metal::simd_ballot(true))); uint32_t {tv} = uint32_t(metal::simd_vote::vote_t(metal::simd_ballot({pred}))) & {tm}; "
        );
        if mods.contains(&"ballot") {
            out.push_str(&self.write_val(dst, ValTy::U32, &tv)?);
        } else if mods.contains(&"any") {
            out.push_str(&self.write_val(dst, ValTy::Pred, &format!("({tv} != 0u)"))?);
        } else if mods.contains(&"all") {
            out.push_str(&self.write_val(dst, ValTy::Pred, &format!("({tv} == {tm})"))?);
        } else if mods.contains(&"uni") {
            out.push_str(&self.write_val(dst, ValTy::Pred, &format!("({tv} == 0u || {tv} == {tm})"))?);
        } else {
            return Err(format!("unsupported vote mode in {op}"));
        }
        Ok(out)
    }

    fn lower_prmt(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| matches!(m, "b32" | "f4e" | "b4e" | "rc8" | "ecl" | "ecr" | "rc16"))?;
        let mode: u32 = if mods.contains(&"f4e") {
            1
        } else if mods.contains(&"b4e") {
            2
        } else if mods.contains(&"rc8") {
            3
        } else if mods.contains(&"ecl") {
            4
        } else if mods.contains(&"ecr") {
            5
        } else if mods.contains(&"rc16") {
            6
        } else {
            0
        };
        let a = self.read_val(arg(args, 1, op)?, ValTy::U32)?;
        let b = self.read_val(arg(args, 2, op)?, ValTy::U32)?;
        let sel = self.read_val(arg(args, 3, op)?, ValTy::U32)?;
        self.write_val(arg(args, 0, op)?, ValTy::U32, &format!("ptx_prmt_b32({a}, {b}, {sel}, {mode}u)"))
    }

    fn lower_dp2a(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let hi = mods.contains(&"hi");
        let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys.len() != 2 {
            return Err(format!("unsupported dp2a modifiers in {op}"));
        }
        let a_signed = tys[0] == ValTy::S32;
        let b_signed = tys[1] == ValTy::S32;
        let a = self.read_val(arg(args, 1, op)?, ValTy::U32)?;
        let b = self.read_val(arg(args, 2, op)?, ValTy::U32)?;
        let c = self.read_val(arg(args, 3, op)?, ValTy::U32)?;
        self.write_val(
            arg(args, 0, op)?,
            ValTy::U32,
            &format!("ptx_dp2a({a}, {b}, {c}, {hi}, {a_signed}, {b_signed})"),
        )
    }

    fn lower_dp4a(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys.len() != 2 {
            return Err(format!("unsupported dp4a modifiers in {op}"));
        }
        let a_signed = tys[0] == ValTy::S32;
        let b_signed = tys[1] == ValTy::S32;
        let a = self.read_val(arg(args, 1, op)?, ValTy::U32)?;
        let b = self.read_val(arg(args, 2, op)?, ValTy::U32)?;
        let c = self.read_val(arg(args, 3, op)?, ValTy::U32)?;
        self.write_val(
            arg(args, 0, op)?,
            ValTy::U32,
            &format!("ptx_dp4a({a}, {b}, {c}, {a_signed}, {b_signed})"),
        )
    }

    fn lower_cp(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        if !mods.contains(&"async") {
            return Err(format!("unsupported cp form {op}"));
        }
        if mods.contains(&"commit_group")
            || mods.contains(&"wait_group")
            || mods.contains(&"wait_all")
        {
            // All cp.async copies are executed synchronously by the issuing thread,
            // so per-thread completion is already guaranteed.
            return Ok(String::new());
        }
        if mods.contains(&"shared") && mods.contains(&"global") {
            let dst = self.parse_mem_addr(arg(args, 0, op)?, ValTy::U32)?;
            let src_op = arg(args, 1, op)?;
            if self.is_const_sym_op(src_op) {
                return Err(format!("{op} from module-scope .const variable is not supported"));
            }
            let src = self.parse_mem_addr(src_op, ValTy::U64)?;
            let sz: u32 = parse_ptx_int_u64(arg(args, 2, op)?)
                .ok_or_else(|| format!("{op}: expected constant copy size"))?
                as u32;
            if !matches!(sz, 4 | 8 | 16) {
                return Err(format!("{op}: unsupported cp.async copy size {sz}"));
            }
            if mods.contains(&"L2::cache_hint") && args.len() == 4 {
                return Err(format!("{op}: unsupported L2::cache_hint operand form"));
            }
            let src_sz = if let Some(s3) = args.get(3) {
                let raw = s3.trim();
                let bare = raw.strip_prefix('!').unwrap_or(raw).trim();
                if self.lookup_reg(bare).is_some_and(|r| r.kind == RegKind::Pred) {
                    // PTX ISA: optional 4th operand is `ignore-src` (pred): true zero-fills
                    // without reading `src`; false copies the full `cp-size` bytes.
                    let ign = self.eval_pred(raw)?;
                    format!("(({ign}) ? 0u : {sz}u)")
                } else {
                    self.read_val(raw, ValTy::U32)?
                }
            } else {
                format!("{sz}u")
            };
            let sm_sp = if self.env.shared_in_device { "device" } else { "threadgroup" };
            let td = self.next_tmp("cpd");
            let ts = self.next_tmp("cps");
            let tn = self.next_tmp("cpn");
            if args.get(3).is_none() && (sz == 4 || sz == 8 || sz == 16) {
                let words = sz / 4;
                let mut out = format!(
                    "uint32_t {td} = {dst}; uint64_t {ts} = {src}; "
                );
                for w in 0..words {
                    let off = w * 4;
                    let _ = write!(
                        out,
                        "*({sm_sp} uint32_t*)(_smem + ({td} + {off}u)) = *(device const uint32_t*)(uintptr_t)({ts} + {off}ull); "
                    );
                }
                return Ok(out);
            }
            return Ok(format!(
                "{{ uint32_t {td} = {dst}; uint64_t {ts} = {src}; uint32_t {tn} = {src_sz}; \
                 if ({tn} >= {sz}u) {{ for (uint32_t _ci = 0u; _ci < {sz}u; _ci += 4u) {{ *({sm_sp} uint32_t*)(_smem + {td} + _ci) = *(device const uint32_t*)(uintptr_t)({ts} + uint64_t(_ci)); }} }} \
                 else {{ for (uint32_t _ci = 0u; _ci < {sz}u; ++_ci) {{ _smem[{td} + _ci] = (_ci < {tn}) ? *(device const uchar*)(uintptr_t)({ts} + uint64_t(_ci)) : uchar(0u); }} }} }}"
            ));
        }
        Err(format!("unsupported cp.async form {op}"))
    }

    fn lower_movmatrix(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        if !mods.contains(&"m8n8") || !mods.contains(&"b16") {
            return Err(format!("unsupported movmatrix form {op}"));
        }
        let a = self.read_val(arg(args, 1, op)?, ValTy::U32)?;
        self.write_val(arg(args, 0, op)?, ValTy::U32, &format!("ptx_movmatrix_m8n8_trans({a}, _lane)"))
    }

    fn lower_wmma(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        if !is_wmma_m16n16k16_f16_op(op) {
            return Err(format!("unsupported wmma form {op} (mods {mods:?})"));
        }
        // On sm_75/sm_80/sm_89, wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16
        // reads only a[0..4] and b[0..4] (a[4..8]/b[4..8] are legacy Volta slots)
        // and computes two adjacent m16n8k16.row.col.f16.f16.f16.f16 tiles sharing A:
        //   {d0, d1} = A * {b0, b1} + {c0, c1}
        //   {d2, d3} = A * {b2, b3} + {c2, c3}
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let as_ = parse_vec_operands(arg(args, 1, op)?)?;
        let bs = parse_vec_operands(arg(args, 2, op)?)?;
        let cs = parse_vec_operands(arg(args, 3, op)?)?;
        if ds.len() != 4 || as_.len() != 8 || bs.len() != 8 || cs.len() != 4 {
            return Err(format!("{op}: unexpected operand lengths"));
        }
        let a0 = self.read_val(as_[0], ValTy::U32)?;
        let a1 = self.read_val(as_[1], ValTy::U32)?;
        let a2 = self.read_val(as_[2], ValTy::U32)?;
        let a3 = self.read_val(as_[3], ValTy::U32)?;
        let b0 = self.read_val(bs[0], ValTy::U32)?;
        let b1 = self.read_val(bs[1], ValTy::U32)?;
        let b2 = self.read_val(bs[2], ValTy::U32)?;
        let b3 = self.read_val(bs[3], ValTy::U32)?;
        let c0 = self.read_val(cs[0], ValTy::U32)?;
        let c1 = self.read_val(cs[1], ValTy::U32)?;
        let c2 = self.read_val(cs[2], ValTy::U32)?;
        let c3 = self.read_val(cs[3], ValTy::U32)?;
        if self.env.use_nax_mma && self.env.nax_max_nb >= 2 {
            self.mma_tg_halves = self.mma_tg_halves.max(768);
            let mut out = format!(
                "{{ uint32_t _ma[4] = {{ {a0}, {a1}, {a2}, {a3} }}; uint32_t _mb[4] = {{ {b0}, {b1}, {b2}, {b3} }}; uint32_t _mc[4] = {{ {c0}, {c1}, {c2}, {c3} }}; ptx_mma_nax_16_f16<2, 1>(_mma_tg + _warp * _MMA_TG_STRIDE, _ma, _mb, _mc, _lane); "
            );
            for (k, d) in ds.iter().enumerate() {
                out.push_str(&self.write_val(d, ValTy::U32, &format!("_mc[{k}]"))?);
                out.push(' ');
            }
            out.push('}');
            return Ok(out);
        }
        if self.env.use_nax_mma {
            self.mma_tg_halves = self.mma_tg_halves.max(512);
            let mut out = format!(
                "{{ uint32_t _ma[4] = {{ {a0}, {a1}, {a2}, {a3} }}; uint32_t _mb0[2] = {{ {b0}, {b1} }}; uint32_t _mc0[2] = {{ {c0}, {c1} }}; ptx_mma_nax_16_f16<1, 1>(_mma_tg + _warp * _MMA_TG_STRIDE, _ma, _mb0, _mc0, _lane); uint32_t _mb1[2] = {{ {b2}, {b3} }}; uint32_t _mc1[2] = {{ {c2}, {c3} }}; ptx_mma_nax_16_f16<1, 1>(_mma_tg + _warp * _MMA_TG_STRIDE, _ma, _mb1, _mc1, _lane); "
            );
            out.push_str(&self.write_val(ds[0], ValTy::U32, "_mc0[0]")?);
            out.push(' ');
            out.push_str(&self.write_val(ds[1], ValTy::U32, "_mc0[1]")?);
            out.push(' ');
            out.push_str(&self.write_val(ds[2], ValTy::U32, "_mc1[0]")?);
            out.push(' ');
            out.push_str(&self.write_val(ds[3], ValTy::U32, "_mc1[1]")?);
            out.push_str(" }");
            return Ok(out);
        }
        let td0 = self.next_tmp("wd");
        let td1 = self.next_tmp("wd");
        let mut out = format!(
            "uint2 {td0} = ptx_mma_m16n8k16_f16({a0}, {a1}, {a2}, {a3}, {b0}, {b1}, {c0}, {c1}, _lane); \
             uint2 {td1} = ptx_mma_m16n8k16_f16({a0}, {a1}, {a2}, {a3}, {b2}, {b3}, {c2}, {c3}, _lane); "
        );
        out.push_str(&self.write_val(ds[0], ValTy::U32, &format!("{td0}.x"))?);
        out.push(' ');
        out.push_str(&self.write_val(ds[1], ValTy::U32, &format!("{td0}.y"))?);
        out.push(' ');
        out.push_str(&self.write_val(ds[2], ValTy::U32, &format!("{td1}.x"))?);
        out.push(' ');
        out.push_str(&self.write_val(ds[3], ValTy::U32, &format!("{td1}.y"))?);
        Ok(out)
    }

    fn lower_mma(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        if is_mma_m16n8k32_e4m3_op(op) {
            let ds = parse_vec_operands(arg(args, 0, op)?)?;
            let as_ = parse_vec_operands(arg(args, 1, op)?)?;
            let bs = parse_vec_operands(arg(args, 2, op)?)?;
            let cs = parse_vec_operands(arg(args, 3, op)?)?;
            if ds.len() != 2 || as_.len() != 4 || bs.len() != 2 || cs.len() != 2 {
                return Err(format!("{op}: unexpected operand lengths"));
            }
            let a0 = self.read_val(as_[0], ValTy::U32)?;
            let a1 = self.read_val(as_[1], ValTy::U32)?;
            let a2 = self.read_val(as_[2], ValTy::U32)?;
            let a3 = self.read_val(as_[3], ValTy::U32)?;
            let b0 = self.read_val(bs[0], ValTy::U32)?;
            let b1 = self.read_val(bs[1], ValTy::U32)?;
            let c0 = self.read_val(cs[0], ValTy::U32)?;
            let c1 = self.read_val(cs[1], ValTy::U32)?;
            let td = self.next_tmp("md");
            let mut out = if self.env.use_nax_mma {
                self.mma_tg_halves = self.mma_tg_halves.max(512);
                format!(
                    "uint2 {td} = ptx_mma_nax_e4m3_16n8k32_f16(_mma_tg + _warp * _MMA_TG_STRIDE, {a0}, {a1}, {a2}, {a3}, {b0}, {b1}, {c0}, {c1}, _lane); "
                )
            } else {
                format!(
                    "uint2 {td} = ptx_mma_e4m3_16n8k32_f16({a0}, {a1}, {a2}, {a3}, {b0}, {b1}, {c0}, {c1}, _lane); "
                )
            };
            out.push_str(&self.write_val(ds[0], ValTy::U32, &format!("{td}.x"))?);
            out.push(' ');
            out.push_str(&self.write_val(ds[1], ValTy::U32, &format!("{td}.y"))?);
            return Ok(out);
        }
        let is_k16 = mods.contains(&"m16n8k16");
        let is_k8 = mods.contains(&"m16n8k8");
        if (!is_k16 && !is_k8)
            || !mods.contains(&"row")
            || !mods.contains(&"col")
        {
            return Err(format!("unsupported mma form: {op}"));
        }
        // Check last 4 type tokens: .f16.f16.f16.f16
        let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys != [ValTy::F16, ValTy::F16, ValTy::F16, ValTy::F16] {
            return Err(format!("unsupported mma types {tys:?} in {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let as_ = parse_vec_operands(arg(args, 1, op)?)?;
        let bs = parse_vec_operands(arg(args, 2, op)?)?;
        let cs = parse_vec_operands(arg(args, 3, op)?)?;
        if is_k16 && self.env.use_nax_mma {
            self.mma_tg_halves = self.mma_tg_halves.max(512);
            let a0 = self.read_val(as_[0], ValTy::U32)?;
            let a1 = self.read_val(as_[1], ValTy::U32)?;
            let a2 = self.read_val(as_[2], ValTy::U32)?;
            let a3 = self.read_val(as_[3], ValTy::U32)?;
            let b0 = self.read_val(bs[0], ValTy::U32)?;
            let b1 = self.read_val(bs[1], ValTy::U32)?;
            let c0 = self.read_val(cs[0], ValTy::U32)?;
            let c1 = self.read_val(cs[1], ValTy::U32)?;
            let mut out = format!(
                "{{ uint32_t _ma[4] = {{ {a0}, {a1}, {a2}, {a3} }}; uint32_t _mb[2] = {{ {b0}, {b1} }}; uint32_t _mc[2] = {{ {c0}, {c1} }}; ptx_mma_nax_16_f16<1, 1>(_mma_tg + _warp * _MMA_TG_STRIDE, _ma, _mb, _mc, _lane); "
            );
            out.push_str(&self.write_val(ds[0], ValTy::U32, "_mc[0]")?);
            out.push(' ');
            out.push_str(&self.write_val(ds[1], ValTy::U32, "_mc[1]")?);
            out.push_str(" }");
            return Ok(out);
        }
        let td = self.next_tmp("md");
        let mut out = if is_k16 {
            let a0 = self.read_val(as_[0], ValTy::U32)?;
            let a1 = self.read_val(as_[1], ValTy::U32)?;
            let a2 = self.read_val(as_[2], ValTy::U32)?;
            let a3 = self.read_val(as_[3], ValTy::U32)?;
            let b0 = self.read_val(bs[0], ValTy::U32)?;
            let b1 = self.read_val(bs[1], ValTy::U32)?;
            let c0 = self.read_val(cs[0], ValTy::U32)?;
            let c1 = self.read_val(cs[1], ValTy::U32)?;
            format!("uint2 {td} = ptx_mma_m16n8k16_f16({a0}, {a1}, {a2}, {a3}, {b0}, {b1}, {c0}, {c1}, _lane); ")
        } else {
            let a0 = self.read_val(as_[0], ValTy::U32)?;
            let a1 = self.read_val(as_[1], ValTy::U32)?;
            let b0 = self.read_val(bs[0], ValTy::U32)?;
            let c0 = self.read_val(cs[0], ValTy::U32)?;
            let c1 = self.read_val(cs[1], ValTy::U32)?;
            format!("uint2 {td} = ptx_mma_m16n8k8_f16({a0}, {a1}, {b0}, {c0}, {c1}, _lane); ")
        };
        out.push_str(&self.write_val(ds[0], ValTy::U32, &format!("{td}.x"))?);
        out.push(' ');
        out.push_str(&self.write_val(ds[1], ValTy::U32, &format!("{td}.y"))?);
        Ok(out)
    }

    fn lower_atom(&mut self, base: &str, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| {
            ValTy::from_ptx(m).is_some()
                || matches!(
                    m,
                    "global"
                        | "shared"
                        | "add"
                        | "min"
                        | "max"
                        | "and"
                        | "or"
                        | "xor"
                        | "exch"
                        | "weak"
                        | "relaxed"
                        | "acquire"
                        | "release"
                        | "acq_rel"
                        | "cta"
                        | "gpu"
                        | "sys"
                )
        })?;
        let is_red = base == "red";
        let has_acq = mods.contains(&"acquire") || mods.contains(&"acq_rel");
        let has_rel = mods.contains(&"release") || mods.contains(&"acq_rel");
        let has_sem = has_acq || has_rel || mods.contains(&"relaxed");
        if is_red && has_acq {
            return Err(format!("unsupported acquire ordering on {op}"));
        }
        let scope = if mods.contains(&"cta") {
            Some("thread_scope_threadgroup")
        } else if mods.contains(&"gpu") || mods.contains(&"sys") {
            Some("thread_scope_device")
        } else {
            None
        };
        if scope.is_some() && !has_sem {
            return Err(format!("unexpected scope without memory ordering in {op}"));
        }
        let fence_scope = if has_acq || has_rel {
            Some(scope.ok_or_else(|| format!("missing .cta/.gpu/.sys scope in {op}"))?)
        } else {
            None
        };
        let wrap_fence = |stmt: String| -> String {
            let Some(sc) = fence_scope else {
                return stmt;
            };
            let f = format!(
                "metal::atomic_thread_fence(metal::mem_flags::mem_device | metal::mem_flags::mem_threadgroup | metal::mem_flags::mem_texture, metal::memory_order_seq_cst, metal::{sc});"
            );
            match (has_rel, has_acq) {
                (true, true) => format!("{f} {stmt} {f}"),
                (true, false) => format!("{f} {stmt}"),
                (false, true) => format!("{stmt} {f}"),
                (false, false) => stmt,
            }
        };
        let (dst, addr_i, val_i) = if is_red { (None, 0, 1) } else { (Some(arg(args, 0, op)?), 1, 2) };
        let ty = last_ty(mods, op)?;
        let is_shared = mods.contains(&"shared");
        let addr_op = arg(args, addr_i, op)?;
        if !is_shared && self.is_const_sym_op(addr_op) {
            return Err(format!("{op} on module-scope .const variable is not supported"));
        }
        let addr_ty = if is_shared { ValTy::U32 } else { ValTy::U64 };
        let addr = self.parse_mem_addr(addr_op, addr_ty)?;
        let val = self.read_val(arg(args, val_i, op)?, ty)?;
        let sm_sp = if self.env.shared_in_device { "device" } else { "threadgroup" };
        let ptr_expr = |aty: &str| {
            if is_shared {
                format!("({sm_sp} {aty}*)(_smem + ({addr}))")
            } else {
                format!("(device {aty}*)(uintptr_t)({addr})")
            }
        };
        if mods.contains(&"add") && ty == ValTy::F32 {
            let helper = if is_shared && !self.env.shared_in_device {
                "ptx_atomic_add_f32_tg"
            } else {
                "ptx_atomic_add_f32_dev"
            };
            let call = format!("{helper}({}, {val})", ptr_expr("metal::atomic_uint"));
            let stmt = match dst {
                Some(d) => self.write_val(d, ValTy::F32, &call)?,
                None => format!("(void){call};"),
            };
            return Ok(wrap_fence(stmt));
        }
        if mods.contains(&"add") && (ty == ValTy::S64 || ty == ValTy::U64) && !is_shared {
            let is_signed = ty == ValTy::S64;
            let call = format!(
                "ptx_atomic_add64_dev(_objs, {addr}, as_type<uint64_t>({val}), _lane)"
            );
            let stmt = match dst {
                Some(d) => {
                    let ret = if is_signed { format!("as_type<int64_t>({call})") } else { call };
                    self.write_val(d, ty, &ret)?
                }
                None => format!("(void){call};"),
            };
            return Ok(wrap_fence(stmt));
        }
        if (mods.contains(&"min") || mods.contains(&"max"))
            && (ty == ValTy::S64 || ty == ValTy::U64)
            && !is_shared
        {
            let is_signed = ty == ValTy::S64;
            let is_max = mods.contains(&"max");
            let need_ret = dst.is_some_and(|d| d != "_");
            let call = format!(
                "ptx_atomic_minmax64_dev(_objs, {addr}, as_type<uint64_t>({val}), {is_signed}, {is_max}, {need_ret}, _lane)"
            );
            let stmt = match dst {
                Some(d) => {
                    let ret = if is_signed { format!("as_type<int64_t>({call})") } else { call };
                    self.write_val(d, ty, &ret)?
                }
                None => format!("(void){call};"),
            };
            return Ok(wrap_fence(stmt));
        }
        let fn_name = if mods.contains(&"add") {
            "atomic_fetch_add_explicit"
        } else if mods.contains(&"min") {
            "atomic_fetch_min_explicit"
        } else if mods.contains(&"max") {
            "atomic_fetch_max_explicit"
        } else if mods.contains(&"and") {
            "atomic_fetch_and_explicit"
        } else if mods.contains(&"or") {
            "atomic_fetch_or_explicit"
        } else if mods.contains(&"xor") {
            "atomic_fetch_xor_explicit"
        } else if mods.contains(&"exch") {
            "atomic_exchange_explicit"
        } else {
            return Err(format!("unsupported atomic op {op}"));
        };
        let aty = match ty {
            ValTy::U32 => "metal::atomic_uint",
            ValTy::S32 => "metal::atomic_int",
            _ => return Err(format!("unsupported atomic type {ty:?} in {op}")),
        };
        let call = format!("metal::{fn_name}({}, {val}, metal::memory_order_relaxed)", ptr_expr(aty));
        let stmt = match dst {
            Some(d) => self.write_val(d, ty, &call)?,
            None => format!("(void){call};"),
        };
        Ok(wrap_fence(stmt))
    }

    fn lower_tex(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| {
            matches!(m, "2d" | "v4" | "level" | "base" | "zero" | "f32" | "f16" | "u32" | "s32")
        })?;
        let is_level = mods.contains(&"level");
        let is_base = mods.contains(&"base");
        if !mods.contains(&"2d") || !mods.contains(&"v4") {
            return Err(format!("unsupported tex form {op}"));
        }
        let raw_tys: Vec<&str> = mods.iter().copied().filter(|m| ValTy::from_ptx(m).is_some()).collect();
        if raw_tys.len() != 2 || !matches!(raw_tys[0], "f32" | "f16" | "u32") {
            return Err(format!("unsupported tex types in {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 1, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        if ds.len() != 4 || coords.len() != 2 {
            return Err(format!("{op}: expected 4 destinations and 2 coordinates"));
        }
        let h = self.read_val(handle_op, ValTy::U64)?;
        let is_s32_coord = raw_tys[1] == "s32";
        let is_u32_dst = raw_tys[0] == "u32";
        let vec_ty = if is_u32_dst { "uint4" } else { "float4" };
        let fn_level = if is_u32_dst { "ptx_tex_level_u32_2d" } else { "ptx_tex_level_2d" };
        let fn_base = if is_u32_dst { "ptx_tex_base_u32_2d" } else { "ptx_tex_base_2d" };
        let tv = self.next_tmp("tx");
        let mut out = if is_level && !is_s32_coord {
            if args.len() != 3 {
                return Err(format!("{op}: unsupported extra tex.level operands ({})", args.len()));
            }
            let u = self.read_val(coords[0], ValTy::F32)?;
            let v = self.read_val(coords[1], ValTy::F32)?;
            let lod = self.read_val(arg(args, 2, op)?, ValTy::F32)?;
            format!("{vec_ty} {tv} = {fn_level}(_objs, {h}, {u}, {v}, {lod}); ")
        } else if is_base && is_s32_coord {
            let mut x = self.read_val(coords[0], ValTy::S32)?;
            let mut y = self.read_val(coords[1], ValTy::S32)?;
            if args.len() == 3 {
                let offs = parse_vec_operands(arg(args, 2, op)?)?;
                if offs.len() != 2 {
                    return Err(format!("{op}: expected 2D integer offset"));
                }
                let ox = self.read_val(offs[0], ValTy::S32)?;
                let oy = self.read_val(offs[1], ValTy::S32)?;
                x = format!("(({x}) + ({ox}))");
                y = format!("(({y}) + ({oy}))");
            } else if args.len() != 2 {
                return Err(format!("{op}: unsupported extra tex.base operands ({})", args.len()));
            }
            format!("{vec_ty} {tv} = {fn_base}(_objs, {h}, {x}, {y}); ")
        } else if !is_s32_coord {
            if args.len() != 2 {
                return Err(format!("{op}: unsupported extra tex operands ({})", args.len()));
            }
            let u = self.read_val(coords[0], ValTy::F32)?;
            let v = self.read_val(coords[1], ValTy::F32)?;
            format!("{vec_ty} {tv} = {fn_level}(_objs, {h}, {u}, {v}, 0.0f); ")
        } else {
            return Err(format!("unsupported tex modifier combo {op}"));
        };
        let is_f16_dst = raw_tys[0] == "f16";
        for (k, d) in ds.iter().enumerate() {
            let c = ["x", "y", "z", "w"][k];
            if is_u32_dst {
                out.push_str(&self.write_val(d, ValTy::U32, &format!("{tv}.{c}"))?);
            } else if is_f16_dst {
                out.push_str(&self.write_val(d, ValTy::F16, &format!("half({tv}.{c})"))?);
            } else {
                out.push_str(&self.write_val(d, ValTy::F32, &format!("{tv}.{c}"))?);
            }
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_tld4(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| {
            matches!(m, "2d" | "v4" | "r" | "g" | "b" | "a" | "f32" | "f16")
        })?;
        if !mods.contains(&"2d") || !mods.contains(&"v4") {
            return Err(format!("unsupported tld4 form {op}"));
        }
        if args.len() != 2 {
            return Err(format!("{op}: unsupported extra tld4 operands ({})", args.len()));
        }
        let comp: u32 = if mods.contains(&"r") {
            0
        } else if mods.contains(&"g") {
            1
        } else if mods.contains(&"b") {
            2
        } else if mods.contains(&"a") {
            3
        } else {
            return Err(format!("missing component in {op}"));
        };
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 1, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        let h = self.read_val(handle_op, ValTy::U64)?;
        let u = self.read_val(coords[0], ValTy::F32)?;
        let v = self.read_val(coords[1], ValTy::F32)?;
        let tv = self.next_tmp("tg");
        let is_f16_dst = mods.contains(&"f16");
        let mut out = format!("float4 {tv} = ptx_tld4_2d(_objs, {h}, {u}, {v}, {comp}u); ");
        for (k, d) in ds.iter().enumerate() {
            let c = ["x", "y", "z", "w"][k];
            if is_f16_dst {
                out.push_str(&self.write_val(d, ValTy::F16, &format!("half({tv}.{c})"))?);
            } else {
                out.push_str(&self.write_val(d, ValTy::F32, &format!("{tv}.{c}"))?);
            }
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_suld(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        // `CudaSurfSlot::rw` is `texture2d<float, access::read_write>`, so only
        // 32-bit unformatted (`suld.b.2d.v4.b32`) and formatted float (`suld.p.2d.v4.f32`)
        // 2D loads are supported; reject narrower/unmapped element widths instead of
        // converting decoded floats numerically into integer registers.
        check_mods(op, mods, |m| {
            matches!(m, "b" | "p" | "2d" | "v4" | "b32" | "f32" | "zero" | "clamp")
        })?;
        let is_byte = mods.contains(&"b");
        let is_fmt = mods.contains(&"p");
        if !mods.contains(&"2d")
            || !mods.contains(&"v4")
            || (is_byte == is_fmt)
            || (is_byte && !mods.contains(&"b32"))
            || (is_fmt && !mods.contains(&"f32"))
        {
            return Err(format!("unsupported suld form {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 1, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        if ds.len() != 4 || coords.len() != 2 {
            return Err(format!("{op}: expected 4 destinations and 2 coordinates"));
        }
        let h = self.read_val(handle_op, ValTy::U64)?;
        let bx = self.read_val(coords[0], ValTy::S32)?;
        let y = self.read_val(coords[1], ValTy::S32)?;
        let tv = self.next_tmp("sl");
        let px = if is_byte { format!("(({bx}) >> 4)") } else { bx };
        let clamp = mods.contains(&"clamp");
        let mut out = format!("float4 {tv} = ptx_suld_2d(_objs, {h}, {px}, {y}, {clamp}); ");
        for (k, d) in ds.iter().enumerate() {
            let c = ["x", "y", "z", "w"][k];
            out.push_str(&self.write_val(d, ValTy::F32, &format!("{tv}.{c}"))?);
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_sust(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        check_mods(op, mods, |m| {
            matches!(
                m,
                "b" | "p" | "2d" | "v2" | "v4" | "b8" | "b16" | "b32" | "f32" | "zero" | "clamp"
                    | "trap" | "wb" | "cg" | "cs" | "wt" | "weak"
            )
        })?;
        if !mods.contains(&"2d") {
            return Err(format!("unsupported sust form {op}"));
        }
        let clamp = mods.contains(&"clamp");
        let zero = mods.contains(&"zero");
        let has_trap = mods.contains(&"trap");
        if (clamp as u8) + (zero as u8) + (has_trap as u8) > 1 {
            return Err(format!("conflicting sust boundary modes in {op}"));
        }
        let is_trap = has_trap || (!clamp && !zero);
        let emit_call = |call: String| {
            if is_trap {
                let trap = if self.env.kernel_uses_func_exit {
                    "_exited = true; return;"
                } else {
                    "return;"
                };
                format!("if (!{call}) {{ {trap} }}")
            } else {
                format!("(void){call};")
            }
        };
        let vec_n = if mods.contains(&"v4") {
            4usize
        } else if mods.contains(&"v2") {
            2usize
        } else {
            1usize
        };
        let is_byte = mods.contains(&"b");
        let is_b8 = mods.contains(&"b8");
        let is_b16 = mods.contains(&"b16");
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 0, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        let val_op = arg(args, 1, op)?.trim();
        let vs = if val_op.starts_with('{') {
            parse_vec_operands(val_op)?
        } else {
            vec![val_op]
        };
        if vs.len() < vec_n {
            return Err(format!("{op}: expected {vec_n} values, got {}", vs.len()));
        }
        let h = self.read_val(handle_op, ValTy::U64)?;
        let x = self.read_val(coords[0], ValTy::S32)?;
        let y = self.read_val(coords[1], ValTy::S32)?;
        if is_byte && vec_n == 1 && !is_b8 && !is_b16 {
            if clamp {
                return Err(format!("unsupported sust.b.2d.b32.clamp form {op}"));
            }
            let bits = self.read_val(vs[0], ValTy::U32)?;
            return Ok(emit_call(format!("ptx_sust_b32_2d(_objs, {h}, {x}, {y}, {bits})")));
        }
        if is_b16 {
            let px = if is_byte {
                if vec_n == 4 { format!("(({x}) >> 3)") } else if vec_n == 2 { format!("(({x}) >> 2)") } else { format!("(({x}) >> 1)") }
            } else {
                x
            };
            let mut comps = [String::from("0.0f"), String::from("0.0f"), String::from("0.0f"), String::from("0.0f")];
            for k in 0..vec_n {
                let hv = self.read_val(vs[k], ValTy::F16)?;
                comps[k] = format!("float({hv})");
            }
            return Ok(emit_call(format!(
                "ptx_sust_2d(_objs, {h}, {px}, {y}, float4({}, {}, {}, {}), {clamp})",
                comps[0], comps[1], comps[2], comps[3]
            )));
        }
        if is_b8 {
            let px = if is_byte {
                if vec_n == 4 { format!("(({x}) >> 2)") } else if vec_n == 2 { format!("(({x}) >> 1)") } else { x }
            } else {
                x
            };
            let mut comps = [String::from("0.0f"), String::from("0.0f"), String::from("0.0f"), String::from("0.0f")];
            for k in 0..vec_n {
                let bv = self.read_val(vs[k], ValTy::U8)?;
                comps[k] = format!("(float({bv}) * (1.0f / 255.0f))");
            }
            return Ok(emit_call(format!(
                "ptx_sust_2d(_objs, {h}, {px}, {y}, float4({}, {}, {}, {}), {clamp})",
                comps[0], comps[1], comps[2], comps[3]
            )));
        }
        let px = if is_byte {
            if vec_n == 4 { format!("(({x}) >> 4)") } else if vec_n == 2 { format!("(({x}) >> 3)") } else { format!("(({x}) >> 2)") }
        } else {
            x
        };
        let mut comps = [String::from("0.0f"), String::from("0.0f"), String::from("0.0f"), String::from("0.0f")];
        for k in 0..vec_n {
            comps[k] = self.read_val(vs[k], ValTy::F32)?;
        }
        Ok(emit_call(format!(
            "ptx_sust_2d(_objs, {h}, {px}, {y}, float4({}, {}, {}, {}), {clamp})",
            comps[0], comps[1], comps[2], comps[3]
        )))
    }
}

// ---------------------------------------------------------------------------
// Helpers for operands, types, and comparisons
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemSpace {
    Global,
    Shared,
    Local,
    Param,
    Const,
}

fn parse_mem_mods(
    mods: &[&str],
    op: &str,
) -> Result<(MemSpace, usize, bool, Option<&'static str>, ValTy), String> {
    let mut space = MemSpace::Global;
    let mut vec_n = 1usize;
    let mut volatile = false;
    let mut ordered = false;
    let mut has_sem = false;
    let mut scope: Option<&'static str> = None;
    let mut ty = None;
    for &m in mods {
        match m {
            "global" => space = MemSpace::Global,
            "shared" => space = MemSpace::Shared,
            "local" => space = MemSpace::Local,
            "param" => space = MemSpace::Param,
            "const" => space = MemSpace::Const,
            "volatile" => volatile = true,
            "v2" => vec_n = 2,
            "v4" => vec_n = 4,
            "ca" | "cg" | "cs" | "lu" | "cv" | "wb" | "wt" | "nc" | "weak" | "L1::no_allocate" => {}
            "relaxed" => {
                volatile = true;
                has_sem = true;
            }
            "acquire" if op == "ld" => {
                volatile = true;
                ordered = true;
                has_sem = true;
            }
            "release" if op == "st" => {
                volatile = true;
                ordered = true;
                has_sem = true;
            }
            "gpu" => scope = Some("thread_scope_device"),
            "cta" => scope = Some("thread_scope_threadgroup"),
            _ => {
                if let Some(vt) = ValTy::from_ptx(m) {
                    ty = Some(vt);
                } else {
                    return Err(format!("unsupported memory modifier {m:?} in {op}.{mods:?}"));
                }
            }
        }
    }
    if scope.is_some() && !has_sem {
        return Err(format!("unexpected scope without memory ordering in {op}.{mods:?}"));
    }
    let fence_scope = if ordered {
        if !matches!(space, MemSpace::Global | MemSpace::Shared) {
            return Err(format!("unsupported ordered memory space {space:?} in {op}.{mods:?}"));
        }
        Some(scope.ok_or_else(|| format!("missing .cta/.gpu scope in {op}.{mods:?}"))?)
    } else {
        None
    };
    let ty = ty.ok_or_else(|| format!("missing memory type in {op}.{mods:?}"))?;
    Ok((space, vec_n, volatile, fence_scope, ty))
}

fn wrap_ftz(ty: ValTy, expr: &str) -> String {
    match ty {
        ValTy::F16 => format!("ptx_ftz_f16({expr})"),
        ValTy::F16x2 => format!("ptx_ftz_f16x2({expr})"),
        ValTy::F32 => format!("ptx_ftz_f32({expr})"),
        _ => unreachable!(),
    }
}

fn wrap_relu(ty: ValTy, expr: &str) -> String {
    match ty {
        ValTy::F16 => format!("ptx_relu_f16({expr})"),
        ValTy::F16x2 => format!("ptx_relu_f16x2({expr})"),
        ValTy::F32 => format!("ptx_relu_f32({expr})"),
        _ => unreachable!(),
    }
}

fn check_mods(op: &str, mods: &[&str], allowed: impl Fn(&str) -> bool) -> Result<(), String> {
    if let Some(&bad) = mods.iter().find(|&&m| !allowed(m)) {
        return Err(format!("unsupported modifier {bad:?} in {op} ({mods:?})"));
    }
    Ok(())
}

fn last_ty(mods: &[&str], op: &str) -> Result<ValTy, String> {
    mods.iter()
        .rev()
        .find_map(|m| ValTy::from_ptx(m))
        .ok_or_else(|| format!("missing type modifier in {op}.{mods:?}"))
}

fn arg<'a>(args: &[&'a str], i: usize, op: &str) -> Result<&'a str, String> {
    args.get(i)
        .copied()
        .ok_or_else(|| format!("{op}: missing operand {i} (got {})", args.len()))
}

fn split_pred(s: &str) -> Result<(Option<&str>, &str), String> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('@') {
        let end = rest
            .find(char::is_whitespace)
            .ok_or_else(|| format!("malformed predicated instruction {s:?}"))?;
        Ok((Some(&rest[..end]), rest[end..].trim()))
    } else {
        Ok((None, s))
    }
}

fn split_opcode(s: &str) -> Result<(&str, &str), String> {
    let s = s.trim();
    match s.find(char::is_whitespace) {
        Some(i) => Ok((&s[..i], s[i..].trim())),
        None => Ok((s, "")),
    }
}

fn parse_vec_operands(s: &str) -> Result<Vec<&str>, String> {
    let inner = s
        .trim()
        .strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .ok_or_else(|| format!("expected '{{...}}' operand, got {s:?}"))?;
    Ok(inner.split(',').map(str::trim).filter(|t| !t.is_empty()).collect())
}

fn split_tex_bracket(s: &str) -> Result<(&str, &str), String> {
    let inner = s
        .trim()
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or_else(|| format!("expected '[handle, {{coords}}]', got {s:?}"))?;
    let parts = split_top_level(inner, b',');
    if parts.len() < 2 {
        return Err(format!("malformed tex/surf operand {s:?}"));
    }
    Ok((parts[0].trim(), parts[1].trim()))
}

fn split_sym_offset(s: &str) -> Option<(&str, i64)> {
    let s = s.trim();
    for (i, c) in s.char_indices().skip(1) {
        if c == '+' || c == '-' {
            let lhs = s[..i].trim();
            let rhs = s[i..].trim();
            // PTX frequently emits `[%r0+-1024]` for negative offsets.
            let num = rhs.strip_prefix("+-").map_or(rhs, |r| {
                let _ = r;
                &rhs[1..]
            });
            if let Ok(v) = num.parse::<i64>() {
                return Some((lhs, v));
            }
        }
    }
    None
}

fn sanitize_reg(name: &str, inline_tag: Option<usize>) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    if let Some(tag) = inline_tag {
        let _ = write!(out, "i{tag}_");
    } else if name.starts_with('%') {
        out.push_str("r_");
    } else {
        out.push_str("v_");
    }
    for c in name.trim_start_matches('%').chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out
}

fn cast_reg_to_val(expr: &str, rk: RegKind, ty: ValTy) -> String {
    match (rk, ty) {
        (RegKind::Pred, ValTy::Pred) => expr.to_string(),
        (RegKind::Pred, _) => format!("{}({expr} ? 1 : 0)", ty.msl_type()),
        (_, ValTy::Pred) => format!("(({expr}) != 0)"),
        (RegKind::F32, ValTy::F32) => expr.to_string(),
        (RegKind::F32, ValTy::U32) => format!("as_type<uint32_t>({expr})"),
        (RegKind::F32, ValTy::S32) => format!("as_type<int32_t>({expr})"),
        (RegKind::F32, ValTy::F16x2) => format!("as_type<half2>({expr})"),
        (RegKind::U32, ValTy::F32) => format!("as_type<float>({expr})"),
        (RegKind::U32, ValTy::F16x2) => format!("as_type<half2>({expr})"),
        (RegKind::U32, ValTy::U32) => expr.to_string(),
        (RegKind::U32, ValTy::S32) => format!("int32_t({expr})"),
        (RegKind::U16, ValTy::U16) => expr.to_string(),
        (RegKind::U16, ValTy::S16) => format!("int16_t({expr})"),
        (RegKind::U16, ValTy::F16) => format!("as_type<half>({expr})"),
        (RegKind::U16, ValTy::U8) => format!("uint8_t({expr})"),
        (RegKind::U16, ValTy::S8) => format!("int8_t({expr})"),
        (RegKind::U64, ValTy::U64) => expr.to_string(),
        (RegKind::U64, ValTy::S64) => format!("int64_t({expr})"),
        (RegKind::U64, ValTy::U32) => format!("uint32_t({expr})"),
        (RegKind::U64, ValTy::S32) => format!("int32_t({expr})"),
        (RegKind::U32, ValTy::U16) => format!("uint16_t({expr})"),
        (RegKind::U32, ValTy::S16) => format!("int16_t({expr})"),
        (RegKind::U32, ValTy::U8) => format!("uint8_t({expr})"),
        (RegKind::U32, ValTy::S8) => format!("int8_t({expr})"),
        (RegKind::U32, ValTy::F16) => format!("as_type<half>(uint16_t({expr}))"),
        _ => format!("{}({expr})", ty.msl_type()),
    }
}

fn cast_val_to_reg(expr: &str, ty: ValTy, rk: RegKind) -> String {
    match (ty, rk) {
        (ValTy::Pred, RegKind::Pred) => expr.to_string(),
        (_, RegKind::Pred) => format!("(({expr}) != 0)"),
        (ValTy::F32, RegKind::F32) => expr.to_string(),
        (ValTy::F32, RegKind::U32) => format!("as_type<uint32_t>(float({expr}))"),
        (ValTy::F16x2, RegKind::U32) => format!("as_type<uint32_t>(half2({expr}))"),
        (ValTy::U32, RegKind::F32) => format!("as_type<float>(uint32_t({expr}))"),
        (ValTy::S32, RegKind::F32) => format!("as_type<float>(int32_t({expr}))"),
        (ValTy::F16, RegKind::U16) => format!("as_type<uint16_t>(half({expr}))"),
        (ValTy::F16, RegKind::U32) => format!("uint32_t(as_type<uint16_t>(half({expr})))"),
        (ValTy::U16, RegKind::U16) => expr.to_string(),
        (ValTy::U32, RegKind::U32) => expr.to_string(),
        (ValTy::U64, RegKind::U64) => expr.to_string(),
        // PTX ISA: loading/writing a narrower value into a wider .b32/.b16 register zero- or sign-extends per source type.
        _ => format!("{}({expr})", rk.msl_decl()),
    }
}

fn cast_imm_u64(v: u64, ty: ValTy) -> String {
    match ty {
        ValTy::Pred => if v != 0 { "true".into() } else { "false".into() },
        ValTy::F32 => format!("as_type<float>({}u)", v as u32),
        ValTy::F16 => format!("as_type<half>(uint16_t({}u))", v as u16),
        ValTy::F16x2 => format!("as_type<half2>({}u)", v as u32),
        ValTy::U64 => format!("{v}ull"),
        ValTy::S64 => format!("int64_t({v}ull)"),
        ValTy::U32 => format!("{}u", v as u32),
        ValTy::S32 => format!("int32_t({}u)", v as u32),
        ValTy::U16 => format!("uint16_t({}u)", v as u16),
        ValTy::S16 => format!("int16_t({}u)", v as u16),
        ValTy::U8 => format!("uint8_t({}u)", v as u8),
        ValTy::S8 => format!("int8_t({}u)", v as u8),
    }
}

fn parse_literal(s: &str, ty: ValTy) -> Result<Option<String>, String> {
    let s = s.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r.trim()),
        None => (false, s),
    };
    if let Some(hex) = body.strip_prefix("0f").or_else(|| body.strip_prefix("0F")) {
        let mut bits = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("bad PTX float hex literal {s:?}"))?;
        if neg {
            bits ^= 0x8000_0000;
        }
        return Ok(Some(cast_imm_u64(bits as u64, ty)));
    }
    if let Some(hex) = body.strip_prefix("0d").or_else(|| body.strip_prefix("0D")) {
        let mut bits = u64::from_str_radix(hex, 16)
            .map_err(|_| format!("bad PTX double hex literal {s:?}"))?;
        if neg {
            bits ^= 0x8000_0000_0000_0000;
        }
        return Ok(Some(cast_imm_u64(bits, ty)));
    }
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        let hex = hex.trim_end_matches(['U', 'u']);
        let v = u64::from_str_radix(hex, 16)
            .map_err(|_| format!("bad PTX hex literal {s:?}"))?;
        let v = if neg { v.wrapping_neg() } else { v };
        return Ok(Some(cast_imm_u64(v, ty)));
    }
    let clean = body.trim_end_matches(['U', 'u']);
    if !clean.is_empty() && clean.bytes().all(|c| c.is_ascii_digit()) {
        let v = clean
            .parse::<u64>()
            .map_err(|_| format!("bad PTX integer literal {s:?}"))?;
        let v = if neg { v.wrapping_neg() } else { v };
        return Ok(Some(cast_imm_u64(v, ty)));
    }
    if s == "true" && ty == ValTy::Pred {
        return Ok(Some("true".into()));
    }
    if s == "false" && ty == ValTy::Pred {
        return Ok(Some("false".into()));
    }
    Ok(None)
}

fn wrapping_bin(op: &str, a: &str, b: &str, ty: ValTy) -> String {
    let ut = match ty.bits() {
        8 => "uint8_t",
        16 => "uint16_t",
        32 => "uint32_t",
        64 => "uint64_t",
        _ => "uint32_t",
    };
    let core = format!("{ut}({ut}({a}) {op} {ut}({b}))");
    if ty.is_signed() {
        format!("{}({core})", ty.msl_type())
    } else {
        core
    }
}

fn wrapping_neg(a: &str, ty: ValTy) -> String {
    let ut = match ty.bits() {
        8 => "uint8_t",
        16 => "uint16_t",
        32 => "uint32_t",
        64 => "uint64_t",
        _ => "uint32_t",
    };
    let core = format!("{ut}(0u - {ut}({a}))");
    if ty.is_signed() {
        format!("{}({core})", ty.msl_type())
    } else {
        core
    }
}

fn emit_cmp_f64(cmp: &str, a: &str, b: &str, op: &str) -> Result<String, String> {
    // Bitmask returned by `ptx_f64_cmp_mask`: 1=lt, 2=eq (incl. -0==+0), 4=gt, 8=unordered (NaN).
    let mask: u32 = match cmp {
        "eq" => 2,
        "ne" => 5,
        "lt" => 1,
        "le" => 3,
        "gt" => 4,
        "ge" => 6,
        "equ" => 10,
        "neu" => 13,
        "ltu" => 9,
        "leu" => 11,
        "gtu" => 12,
        "geu" => 14,
        "num" => 7,
        "nan" => 8,
        _ => return Err(format!("unsupported f64 cmp {cmp:?} in {op}")),
    };
    Ok(format!("((ptx_f64_cmp_mask(({a}), ({b})) & {mask}u) != 0u)"))
}

fn emit_cmp(cmp: &str, a: &str, b: &str, ty: ValTy, op: &str) -> Result<String, String> {
    if ty.is_float() {
        let s = match cmp {
            "eq" => format!("(({a}) == ({b}))"),
            "ne" => format!("((({a}) != ({b})) && !metal::isnan({a}) && !metal::isnan({b}))"),
            "lt" => format!("(({a}) < ({b}))"),
            "le" => format!("(({a}) <= ({b}))"),
            "gt" => format!("(({a}) > ({b}))"),
            "ge" => format!("(({a}) >= ({b}))"),
            "equ" => format!("((({a}) == ({b})) || metal::isnan({a}) || metal::isnan({b}))"),
            "neu" => format!("!(({a}) == ({b}))"),
            "ltu" => format!("!(({a}) >= ({b}))"),
            "leu" => format!("!(({a}) > ({b}))"),
            "gtu" => format!("!(({a}) <= ({b}))"),
            "geu" => format!("!(({a}) < ({b}))"),
            "num" => format!("(!metal::isnan({a}) && !metal::isnan({b}))"),
            "nan" => format!("(metal::isnan({a}) || metal::isnan({b}))"),
            _ => return Err(format!("unsupported float cmp {cmp:?} in {op}")),
        };
        Ok(s)
    } else {
        let sym = match cmp {
            "eq" => "==",
            "ne" => "!=",
            "lt" | "lo" => "<",
            "le" | "ls" => "<=",
            "gt" | "hi" => ">",
            "ge" | "hs" => ">=",
            _ => return Err(format!("unsupported int cmp {cmp:?} in {op}")),
        };
        Ok(format!("(({a}) {sym} ({b}))"))
    }
}

// ---------------------------------------------------------------------------
// Structured CFG emission (RPO nested-interval dispatcher, zero `goto`)
// ---------------------------------------------------------------------------

/// Rewrite `ptx_atomic_minmax64_dev(..., true, _lane)` to `false` whenever its
/// destination register is never referenced anywhere else in `blocks` (and is
/// not a function return register). That lets `atom.{min,max}.{u64,s64}` calls
/// emitted for discarded `atomicMin` results take the zero-fence high-word skip.
fn drop_dead_minmax64_returns(blocks: &mut [BasicBlock], func_ret_regs: &[String]) {
    const NEEDLE: &str = "ptx_atomic_minmax64_dev(";
    const SUFFIX: &str = ", true, _lane)";
    if !blocks.iter().any(|b| b.stmts.iter().any(|s| s.contains(NEEDLE))) {
        return;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut ret_set: HashSet<String> = HashSet::new();
    for r in func_ret_regs {
        ret_set.insert(r.clone());
        ret_set.insert(sanitize_reg(r, None));
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    let count_text = |text: &str, map: &mut HashMap<String, usize>| {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if is_id(bytes[i]) && !bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && is_id(bytes[i]) {
                    i += 1;
                }
                *map.entry(text[start..i].to_string()).or_insert(0) += 1;
            } else {
                i += 1;
            }
        }
    };
    for b in blocks.iter() {
        for s in &b.stmts {
            count_text(s, &mut counts);
        }
        match &b.term {
            Term::CondBranch { cond, .. } | Term::CondReturn { cond, .. } => {
                count_text(cond, &mut counts);
            }
            Term::Fallthrough(_) | Term::Branch(_) | Term::Return => {}
        }
    }
    for b in blocks.iter_mut() {
        for s in &mut b.stmts {
            let mut search = 0usize;
            while let Some(rel) = s[search..].find(NEEDLE) {
                let call_pos = search + rel;
                let mut next_search = call_pos + NEEDLE.len();
                let lhs = &s[..call_pos];
                let Some(eq) = lhs.rfind('=') else {
                    search = next_search;
                    continue;
                };
                if eq > 0 && matches!(lhs.as_bytes()[eq - 1], b'=' | b'!' | b'<' | b'>') {
                    search = next_search;
                    continue;
                }
                let before_eq = lhs[..eq].trim_end();
                let bbytes = before_eq.as_bytes();
                let mut id_start = bbytes.len();
                while id_start > 0 && is_id(bbytes[id_start - 1]) {
                    id_start -= 1;
                }
                let ident = &before_eq[id_start..];
                let boundary_ok = id_start == 0
                    || matches!(bbytes[id_start - 1], b' ' | b'\t' | b'\n' | b'{' | b';');
                let rhs_prefix = &lhs[eq + 1..];
                let cast_only = rhs_prefix.bytes().all(|c| {
                    is_id(c) || matches!(c, b'(' | b' ' | b'\t' | b'<' | b'>' | b':')
                });
                if !ident.is_empty()
                    && boundary_ok
                    && cast_only
                    && !ret_set.contains(ident)
                    && counts.get(ident).copied() == Some(1)
                {
                    if let Some(end_rel) = find_matching_paren(s, call_pos + NEEDLE.len() - 1) {
                        let call_end = end_rel + 1;
                        if s[call_pos..call_end].ends_with(SUFFIX) {
                            let rep_start = call_end - SUFFIX.len();
                            s.replace_range(rep_start..call_end, ", false, _lane)");
                            next_search = rep_start + ", false, _lane)".len();
                        }
                    }
                }
                search = next_search;
            }
        }
    }
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in s.as_bytes().iter().enumerate().skip(open_idx) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn emit_structured_cfg(blocks: &[BasicBlock]) -> String {
    if blocks.is_empty() {
        return String::new();
    }
    // Compute RPO of reachable blocks from block 0 (iterative DFS to avoid stack overflow).
    let n_raw = blocks.len();
    let mut visited = vec![false; n_raw];
    let mut post = Vec::with_capacity(n_raw);
    let mut stack: Vec<(usize, u8)> = vec![(0, 0)];
    visited[0] = true;
    while let Some((u, phase)) = stack.pop() {
        let succs = match &blocks[u].term {
            Term::Fallthrough(a) | Term::Branch(a) | Term::CondReturn { fall: a, .. } => {
                (Some(*a), None)
            }
            Term::CondBranch { target, fall, .. } => (Some(*fall), Some(*target)),
            Term::Return => (None, None),
        };
        if phase == 0 {
            stack.push((u, 1));
            if let Some(s) = succs.0 {
                if !visited[s] {
                    visited[s] = true;
                    stack.push((s, 0));
                }
            }
        } else if phase == 1 {
            stack.push((u, 2));
            if let Some(s) = succs.1 {
                if !visited[s] {
                    visited[s] = true;
                    stack.push((s, 0));
                }
            }
        } else {
            post.push(u);
        }
    }
    post.reverse();
    let mut old_to_new = vec![usize::MAX; n_raw];
    for (ni, &oi) in post.iter().enumerate() {
        old_to_new[oi] = ni;
    }
    let n = post.len();
    let mut rpo: Vec<BasicBlock> = Vec::with_capacity(n);
    for &oi in &post {
        let b = &blocks[oi];
        let term = match &b.term {
            Term::Fallthrough(a) => Term::Fallthrough(old_to_new[*a]),
            Term::Branch(a) => Term::Branch(old_to_new[*a]),
            Term::CondBranch { cond, target, fall } => Term::CondBranch {
                cond: cond.clone(),
                target: old_to_new[*target],
                fall: old_to_new[*fall],
            },
            Term::CondReturn { cond, fall } => Term::CondReturn {
                cond: cond.clone(),
                fall: old_to_new[*fall],
            },
            Term::Return => Term::Return,
        };
        rpo.push(BasicBlock {
            stmts: b.stmts.clone(),
            term,
        });
    }

    // Collect back-edge intervals [header, tail] with header <= tail.
    let mut loops: BTreeMap<usize, usize> = BTreeMap::new();
    let mut add_edge = |u: usize, v: usize| {
        if v <= u {
            let e = loops.entry(v).or_insert(u);
            if u > *e {
                *e = u;
            }
        }
    };
    for (u, b) in rpo.iter().enumerate() {
        match b.term {
            Term::Fallthrough(v) | Term::Branch(v) | Term::CondReturn { fall: v, .. } => {
                add_edge(u, v);
            }
            Term::CondBranch { target, fall, .. } => {
                add_edge(u, target);
                add_edge(u, fall);
            }
            Term::Return => {}
        }
    }
    // Enforce strict nesting: if h1 < h2 <= e1 < e2, widen e1 = e2.
    loop {
        let keys: Vec<usize> = loops.keys().copied().collect();
        let mut changed = false;
        for a in 0..keys.len() {
            let h1 = keys[a];
            let e1 = loops[&h1];
            for &h2 in &keys[a + 1..] {
                if h2 > e1 {
                    break;
                }
                let e2 = loops[&h2];
                if e2 > e1 {
                    loops.insert(h1, e2);
                    changed = true;
                    break;
                }
            }
            if changed {
                break;
            }
        }
        if !changed {
            break;
        }
    }

    let mut out = String::new();
    if n == 1 && loops.is_empty() {
        for st in &rpo[0].stmts {
            let _ = writeln!(out, "    {st}");
        }
        return out;
    }

    out.push_str("    int _bb = 0; (void)_bb;\n");
    let mut state = BbSet::new(n);
    state.insert(0);
    emit_range(&rpo, &loops, 0, n - 1, None, 1, &mut state, &mut out);
    out
}

#[derive(Clone, PartialEq, Eq)]
struct BbSet {
    words: Vec<u64>,
    may_ret: bool,
}

impl BbSet {
    fn new(n: usize) -> Self {
        Self { words: vec![0u64; n.div_ceil(64)], may_ret: false }
    }

    fn insert(&mut self, i: usize) {
        self.words[i >> 6] |= 1u64 << (i & 63);
    }

    fn remove(&mut self, i: usize) {
        self.words[i >> 6] &= !(1u64 << (i & 63));
    }

    fn contains(&self, i: usize) -> bool {
        (self.words[i >> 6] & (1u64 << (i & 63))) != 0
    }

    fn is_empty(&self) -> bool {
        !self.may_ret && self.words.iter().all(|&w| w == 0)
    }

    fn is_singleton(&self, k: usize) -> bool {
        if self.may_ret {
            return false;
        }
        let kw = k >> 6;
        let km = 1u64 << (k & 63);
        for (wi, &w) in self.words.iter().enumerate() {
            if w != if wi == kw { km } else { 0 } {
                return false;
            }
        }
        true
    }

    fn is_subset_of(&self, lo: usize, hi: usize) -> bool {
        if self.may_ret {
            return false;
        }
        for (wi, &w) in self.words.iter().enumerate() {
            if w == 0 {
                continue;
            }
            let base = wi << 6;
            let mask = range_word_mask(base, lo, hi);
            if (w & !mask) != 0 {
                return false;
            }
        }
        true
    }

    fn retain_range(&mut self, lo: usize, hi: usize) {
        self.may_ret = false;
        for (wi, w) in self.words.iter_mut().enumerate() {
            *w &= range_word_mask(wi << 6, lo, hi);
        }
    }

    fn remove_range(&mut self, lo: usize, hi: usize) {
        for (wi, w) in self.words.iter_mut().enumerate() {
            *w &= !range_word_mask(wi << 6, lo, hi);
        }
    }

    fn union_with(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if other.may_ret && !self.may_ret {
            self.may_ret = true;
            changed = true;
        }
        for (a, &b) in self.words.iter_mut().zip(&other.words) {
            let n = *a | b;
            if n != *a {
                *a = n;
                changed = true;
            }
        }
        changed
    }

    fn add_term(&mut self, term: &Term) {
        match *term {
            Term::Fallthrough(v) | Term::Branch(v) => self.insert(v),
            Term::CondBranch { target, fall, .. } => {
                self.insert(target);
                self.insert(fall);
            }
            Term::CondReturn { fall, .. } => {
                self.insert(fall);
                self.may_ret = true;
            }
            Term::Return => {
                self.may_ret = true;
            }
        }
    }
}

fn range_word_mask(base: usize, lo: usize, hi: usize) -> u64 {
    let end = base + 63;
    if hi < base || lo > end {
        return 0;
    }
    let a = lo.saturating_sub(base);
    let b = hi.min(end) - base;
    let width = b - a + 1;
    let ones = if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
    ones << a
}

fn simulate_range(
    rpo: &[BasicBlock],
    loops: &BTreeMap<usize, usize>,
    lo: usize,
    hi: usize,
    skip_loop_at: Option<usize>,
    state: &mut BbSet,
) {
    let mut i = lo;
    while i <= hi {
        if skip_loop_at != Some(i) {
            if let Some(&end) = loops.get(&i) {
                if end <= hi {
                    let (_, loop_exit) = analyze_loop(rpo, loops, i, end, state);
                    *state = loop_exit;
                    i = end + 1;
                    continue;
                }
            }
        }
        if state.contains(i) {
            state.remove(i);
            state.add_term(&rpo[i].term);
        }
        i += 1;
    }
}

fn analyze_loop(
    rpo: &[BasicBlock],
    loops: &BTreeMap<usize, usize>,
    lo: usize,
    hi: usize,
    entry: &BbSet,
) -> (BbSet, BbSet) {
    let mut loop_in = entry.clone();
    loop_in.retain_range(lo, hi);
    let mut loop_exit = entry.clone();
    loop_exit.remove_range(lo, hi);
    if loop_in.is_empty() {
        return (loop_in, loop_exit);
    }
    loop {
        let mut cur = loop_in.clone();
        simulate_range(rpo, loops, lo, hi, Some(lo), &mut cur);
        let mut cur_in = cur.clone();
        cur_in.retain_range(lo, hi);
        cur.remove_range(lo, hi);
        let changed = loop_in.union_with(&cur_in) | loop_exit.union_with(&cur);
        if !changed {
            break;
        }
    }
    (loop_in, loop_exit)
}

fn emit_term(term: &Term, ind: &str, out: &mut String) {
    match term {
        Term::Fallthrough(v) | Term::Branch(v) => {
            let _ = writeln!(out, "{ind}_bb = {v};");
        }
        Term::CondBranch { cond, target, fall } => {
            let _ = writeln!(out, "{ind}_bb = ({cond}) ? {target} : {fall};");
        }
        Term::CondReturn { cond, fall } => {
            let _ = writeln!(out, "{ind}_bb = ({cond}) ? -1 : {fall};");
        }
        Term::Return => {
            let _ = writeln!(out, "{ind}_bb = -1;");
        }
    }
}

fn emit_range(
    rpo: &[BasicBlock],
    loops: &BTreeMap<usize, usize>,
    lo: usize,
    hi: usize,
    skip_loop_at: Option<usize>,
    depth: usize,
    state: &mut BbSet,
    out: &mut String,
) {
    let ind = "    ".repeat(depth);
    let mut i = lo;
    while i <= hi {
        if skip_loop_at != Some(i) {
            if let Some(&end) = loops.get(&i) {
                if end <= hi {
                    let always_enters = state.is_subset_of(i, end);
                    let (loop_in, loop_exit) = analyze_loop(rpo, loops, i, end, state);
                    if !loop_in.is_empty() {
                        let cond = if loop_in.is_singleton(i) {
                            format!("_bb == {i}")
                        } else {
                            format!("_bb >= {i} && _bb <= {end}")
                        };
                        let mut body_state = loop_in;
                        if always_enters {
                            let _ = writeln!(out, "{ind}do {{");
                            emit_range(rpo, loops, i, end, Some(i), depth + 1, &mut body_state, out);
                            let _ = writeln!(out, "{ind}}} while ({cond});");
                        } else {
                            let _ = writeln!(out, "{ind}while ({cond}) {{");
                            emit_range(rpo, loops, i, end, Some(i), depth + 1, &mut body_state, out);
                            let _ = writeln!(out, "{ind}}}");
                        }
                    }
                    *state = loop_exit;
                    i = end + 1;
                    continue;
                }
            }
        }
        if !state.contains(i) {
            i += 1;
            continue;
        }
        // Elide `if (_bb == i)` whenever `i` is the sole live state at this
        // point (e.g. post-dominators of forward diamonds and single-entry loop
        // headers/latches). Keeping `threadgroup_barrier()` outside redundant
        // runtime `_bb` branches prevents Apple's AGX compiler from treating
        // uniform barriers as divergent after deep diamond chains (which can
        // silently drop blocks following the barrier).
        let b = &rpo[i];
        if state.is_singleton(i) {
            for st in &b.stmts {
                let _ = writeln!(out, "{ind}{st}");
            }
            emit_term(&b.term, &ind, out);
        } else {
            let _ = writeln!(out, "{ind}if (_bb == {i}) {{");
            let ind2 = "    ".repeat(depth + 1);
            for st in &b.stmts {
                let _ = writeln!(out, "{ind2}{st}");
            }
            emit_term(&b.term, &ind2, out);
            let _ = writeln!(out, "{ind}}}");
        }
        state.remove(i);
        state.add_term(&b.term);
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// MSL runtime helper preamble
// ---------------------------------------------------------------------------

const MSL_PREAMBLE: &str = r#"#include <metal_stdlib>
using namespace metal;

struct CudaTexSlot {
    texture2d<float, access::sample> tex;
    texture2d<uint, access::sample> utex;
    sampler smp;
    uint32_t valid;
    uint32_t pad;
};

struct CudaSurfSlot {
    texture2d<float, access::read_write> rw;
    texture2d<uint, access::read_write> urw;
    uint32_t valid;
    uint32_t fmt;
};

struct CudaObjTable {
    device const CudaTexSlot* tex;
    device const CudaSurfSlot* surf;
    device metal::atomic_uint* atom_locks;
    uint32_t tex_cap;
    uint32_t surf_cap;
    uint32_t atom_lock_mask;
    uint32_t _pad;
};

static inline uint16_t ptx_shl16(uint16_t a, uint32_t s) { return s >= 16u ? uint16_t(0u) : uint16_t(uint32_t(a) << s); }
static inline uint16_t ptx_shru16(uint16_t a, uint32_t s) { return s >= 16u ? uint16_t(0u) : uint16_t(uint32_t(a) >> s); }
static inline int16_t ptx_shrs16(int16_t a, uint32_t s) { return s >= 16u ? int16_t(a < 0 ? -1 : 0) : int16_t(int32_t(a) >> s); }
static inline uint32_t ptx_shl32(uint32_t a, uint32_t s) { return s >= 32u ? 0u : (a << s); }
static inline uint32_t ptx_shru32(uint32_t a, uint32_t s) { return s >= 32u ? 0u : (a >> s); }
static inline int32_t ptx_shrs32(int32_t a, uint32_t s) { return s >= 32u ? (a < 0 ? -1 : 0) : (a >> s); }
static inline uint64_t ptx_shl64(uint64_t a, uint32_t s) { return s >= 64u ? 0ull : (a << s); }
static inline uint64_t ptx_shru64(uint64_t a, uint32_t s) { return s >= 64u ? 0ull : (a >> s); }
static inline int64_t ptx_shrs64(int64_t a, uint32_t s) { return s >= 64u ? (a < 0 ? -1ll : 0ll) : (a >> s); }

static inline uint32_t ptx_bfe_u32(uint32_t a, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (len == 0u || pos >= 32u) return 0u;
    uint32_t v = a >> pos;
    return len >= 32u ? v : (v & ((1u << len) - 1u));
}

static inline int32_t ptx_bfe_s32(int32_t a, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (len == 0u) return 0;
    uint32_t u = as_type<uint32_t>(a);
    uint32_t sbit = (pos + len > 0u) ? ((pos + len - 1u) < 32u ? (pos + len - 1u) : 31u) : 0u;
    uint32_t sign = (u >> sbit) & 1u;
    if (pos >= 32u) return sign ? -1 : 0;
    uint32_t v = u >> pos;
    if (len < 32u) {
        uint32_t mask = (1u << len) - 1u;
        v = (v & mask) | (sign ? ~mask : 0u);
    }
    return as_type<int32_t>(v);
}

static inline uint64_t ptx_bfe_u64(uint64_t a, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (len == 0u || pos >= 64u) return 0ull;
    uint64_t v = a >> pos;
    return len >= 64u ? v : (v & ((1ull << len) - 1ull));
}

static inline int64_t ptx_bfe_s64(int64_t a, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (len == 0u) return 0ll;
    uint64_t u = as_type<uint64_t>(a);
    uint32_t sbit = (pos + len > 0u) ? ((pos + len - 1u) < 64u ? (pos + len - 1u) : 63u) : 0u;
    uint64_t sign = (u >> sbit) & 1ull;
    if (pos >= 64u) return sign ? -1ll : 0ll;
    uint64_t v = u >> pos;
    if (len < 64u) {
        uint64_t mask = (1ull << len) - 1ull;
        v = (v & mask) | (sign ? ~mask : 0ull);
    }
    return as_type<int64_t>(v);
}

static inline uint32_t ptx_bfi32(uint32_t a, uint32_t b, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (pos >= 32u || len == 0u) return b;
    uint32_t mask = (len >= 32u ? 0xffffffffu : ((1u << len) - 1u)) << pos;
    return ((a << pos) & mask) | (b & ~mask);
}

static inline uint64_t ptx_bfi64(uint64_t a, uint64_t b, uint32_t pos, uint32_t len) {
    pos &= 0xffu; len &= 0xffu;
    if (pos >= 64u || len == 0u) return b;
    uint64_t mask = (len >= 64u ? 0xffffffffffffffffull : ((1ull << len) - 1ull)) << pos;
    return ((a << pos) & mask) | (b & ~mask);
}

static inline uint32_t ptx_bfind_s32(int32_t a, bool shiftamt) {
    uint32_t v = a < 0 ? ~as_type<uint32_t>(a) : as_type<uint32_t>(a);
    if (v == 0u) return 0xffffffffu;
    uint32_t lz = metal::clz(v);
    return shiftamt ? lz : (31u - lz);
}

static inline int32_t ptx_f2i_s32(float x) {
    if (metal::isnan(x)) return 0;
    if (x <= -2147483648.0f) return (-2147483647 - 1);
    if (x >= 2147483648.0f) return 2147483647;
    return int32_t(x);
}

static inline uint32_t ptx_f2i_u32(float x) {
    if (metal::isnan(x) || x <= 0.0f) return 0u;
    if (x >= 4294967296.0f) return 0xffffffffu;
    return uint32_t(x);
}

static inline int64_t ptx_f2i_s64(float x) {
    if (metal::isnan(x)) return int64_t(0);
    if (x <= -0x1p63f) return int64_t(0x8000000000000000ull);
    if (x >= 0x1p63f) return int64_t(0x7fffffffffffffffull);
    return int64_t(x);
}

static inline uint64_t ptx_f2i_u64(float x) {
    if (metal::isnan(x) || x <= 0.0f) return uint64_t(0);
    if (x >= 0x1p64f) return 0xffffffffffffffffull;
    return uint64_t(x);
}

// Numerically stable `expm1f`, `log1pf`, and `hypotf` for libdevice lowering.
static inline float ptx_expm1f(float x) {
    if (x == 0.0f || metal::isnan(x)) return x;
    if (metal::fabs(x) < 0.5f) {
        float t = metal::fma(x, 1.0f / 40320.0f, 1.0f / 5040.0f);
        t = metal::fma(x, t, 1.0f / 720.0f);
        t = metal::fma(x, t, 1.0f / 120.0f);
        t = metal::fma(x, t, 1.0f / 24.0f);
        t = metal::fma(x, t, 1.0f / 6.0f);
        t = metal::fma(x, t, 0.5f);
        return metal::fma(x * x, t, x);
    }
    return metal::exp(x) - 1.0f;
}

static inline float ptx_log1pf(float x) {
    if (x == 0.0f || metal::isnan(x)) return x;
    float u = 1.0f + x;
    if (u == 1.0f) return x;
    if (u <= 0.0f) return (u == 0.0f) ? -INFINITY : NAN;
    if (metal::isinf(u)) return x;
    return metal::log(u) * (x / (u - 1.0f));
}

static inline float ptx_hypotf(float a, float b) {
    a = metal::fabs(a);
    b = metal::fabs(b);
    if (metal::isinf(a) || metal::isinf(b)) return INFINITY;
    if (metal::isnan(a) || metal::isnan(b)) return NAN;
    float hi = metal::fmax(a, b);
    if (hi == 0.0f) return 0.0f;
    float r = metal::fmin(a, b) / hi;
    return hi * metal::sqrt(1.0f + r * r);
}

// PTX `.ftz`: flush subnormals to sign-preserving zero.
static inline float ptx_ftz_f32(float x) {
    uint32_t b = as_type<uint32_t>(x);
    return ((b & 0x7f800000u) == 0u) ? as_type<float>(b & 0x80000000u) : x;
}
static inline half ptx_ftz_f16(half x) {
    uint16_t b = as_type<uint16_t>(x);
    return ((b & 0x7c00u) == 0u) ? as_type<half>(uint16_t(b & 0x8000u)) : x;
}
static inline half2 ptx_ftz_f16x2(half2 x) { return half2(ptx_ftz_f16(x.x), ptx_ftz_f16(x.y)); }

// PTX `.satfinite` before FP16 narrowing: clamp out-of-range/infinite values to
// +/-65504 while preserving NaN.
static inline float ptx_satfinite_f16(float x) {
    return metal::isnan(x) ? x : metal::clamp(x, -65504.0f, 65504.0f);
}

// PTX `.relu`: clamp negative values (including -0.0) to +0.0 while preserving NaN.
static inline half ptx_relu_f16(half x) { return (!metal::isnan(x) && !(x > half(0.0h))) ? half(0.0h) : x; }
static inline half2 ptx_relu_f16x2(half2 x) { return half2(ptx_relu_f16(x.x), ptx_relu_f16(x.y)); }
static inline float ptx_relu_f32(float x) { return (!metal::isnan(x) && !(x > 0.0f)) ? 0.0f : x; }

// Exact directed binary32 add/sub/mul (mode: 0=rz, 1=rm, 2=rp) using Dekker TwoSum and FMA.
static inline float ptx_f32_overflow_dir(bool neg, uint32_t mode) {
    float maxf = as_type<float>(neg ? 0xff7fffffu : 0x7f7fffffu);
    float inff = as_type<float>(neg ? 0xff800000u : 0x7f800000u);
    if (mode == 0u) return maxf;
    if (mode == 1u) return neg ? inff : maxf;
    return neg ? maxf : inff;
}

static inline float ptx_f32_step_dir(float s, float err, uint32_t mode) {
    if (err == 0.0f) return s;
    uint32_t sb = as_type<uint32_t>(s);
    bool neg = (sb >> 31u) != 0u;
    if (err > 0.0f) {
        if (mode == 0u) { if (neg) sb -= 1u; }
        else if (mode == 2u) { sb = neg ? (sb - 1u) : (sb + 1u); }
    } else {
        if (mode == 0u) { if (!neg) sb -= 1u; }
        else if (mode == 1u) { sb = neg ? (sb + 1u) : (sb - 1u); }
    }
    return as_type<float>(sb);
}

static inline float ptx_f32_add_dir(float a, float b, uint32_t mode) {
    if (!metal::isfinite(a) || !metal::isfinite(b)) return a + b;
    float s = a + b;
    if (!metal::isfinite(s)) return ptx_f32_overflow_dir((as_type<uint32_t>(s) >> 31u) != 0u, mode);
    if (s == 0.0f) {
        if (a == 0.0f && b == 0.0f && as_type<uint32_t>(a) == as_type<uint32_t>(b)) return a;
        return (mode == 1u) ? -0.0f : 0.0f;
    }
    if (metal::fabs(a) < metal::fabs(b)) { float t = a; a = b; b = t; }
    float err = b - (s - a);
    return ptx_f32_step_dir(s, err, mode);
}

static inline float ptx_f32_sub_dir(float a, float b, uint32_t mode) {
    return ptx_f32_add_dir(a, as_type<float>(as_type<uint32_t>(b) ^ 0x80000000u), mode);
}

static inline float ptx_f32_mul_dir(float a, float b, uint32_t mode) {
    float s = a * b;
    if (!metal::isfinite(a) || !metal::isfinite(b)) return s;
    bool neg = ((as_type<uint32_t>(a) ^ as_type<uint32_t>(b)) >> 31u) != 0u;
    if (a == 0.0f || b == 0.0f) return neg ? -0.0f : 0.0f;
    if (!metal::isfinite(s)) return ptx_f32_overflow_dir(neg, mode);
    if (s == 0.0f) {
        if (mode == 1u && neg) return as_type<float>(0x80000001u);
        if (mode == 2u && !neg) return as_type<float>(0x00000001u);
        return neg ? -0.0f : 0.0f;
    }
    float err = (metal::fabs(s) < 0x1p-80f)
        ? metal::fma(a * 0x1p48f, b * 0x1p48f, -(s * 0x1p96f))
        : metal::fma(a, b, -s);
    return ptx_f32_step_dir(s, err, mode);
}

// Directed binary32 -> binary16 conversion (mode: 0=rz, 1=rm, 2=rp).
static inline half ptx_f32_to_f16_dir(float x, uint32_t mode) {
    if (metal::isnan(x)) return half(x);
    half h = half(x);
    float f = float(h);
    if (f == x) return h;
    bool neg = (as_type<uint32_t>(x) >> 31u) != 0u;
    uint16_t hb = as_type<uint16_t>(h);
    if ((hb & 0x7fffu) == 0u) hb = neg ? uint16_t(0x8000u) : uint16_t(0u);
    if (mode == 0u) {
        if (neg ? (f < x) : (f > x)) hb = uint16_t(hb - 1u);
    } else if (mode == 1u) {
        if (f > x) hb = neg ? uint16_t(hb + 1u) : uint16_t(hb - 1u);
    } else {
        if (f < x) hb = neg ? uint16_t(hb - 1u) : uint16_t(hb + 1u);
    }
    return as_type<half>(hb);
}

static inline uint32_t ptx_shfl_down(uint32_t a, uint32_t b, uint32_t c, uint lane, thread bool& pval) {
    uint bval = b & 0x1fu;
    uint cval = c & 0x1fu;
    uint segmask = (c >> 8u) & 0x1fu;
    uint maxlane = (lane & segmask) | (cval & ~segmask);
    uint j = lane + bval;
    pval = (j <= maxlane);
    uint32_t v = simd_shuffle(a, metal::min(j, 31u));
    return pval ? v : a;
}

static inline uint32_t ptx_shfl_up(uint32_t a, uint32_t b, uint32_t c, uint lane, thread bool& pval) {
    uint bval = b & 0x1fu;
    uint cval = c & 0x1fu;
    uint segmask = (c >> 8u) & 0x1fu;
    uint maxlane = (lane & segmask) | (cval & ~segmask);
    int j = int(lane) - int(bval);
    pval = (j >= int(maxlane));
    uint32_t v = simd_shuffle(a, uint(metal::max(j, 0)));
    return pval ? v : a;
}

static inline uint32_t ptx_shfl_bfly(uint32_t a, uint32_t b, uint32_t c, uint lane, thread bool& pval) {
    uint bval = b & 0x1fu;
    uint cval = c & 0x1fu;
    uint segmask = (c >> 8u) & 0x1fu;
    uint maxlane = (lane & segmask) | (cval & ~segmask);
    uint j = lane ^ bval;
    pval = (j <= maxlane);
    uint32_t v = simd_shuffle(a, j & 0x1fu);
    return pval ? v : a;
}

static inline uint32_t ptx_shfl_idx(uint32_t a, uint32_t b, uint32_t c, uint lane, thread bool& pval) {
    uint bval = b & 0x1fu;
    uint cval = c & 0x1fu;
    uint segmask = (c >> 8u) & 0x1fu;
    uint minlane = lane & segmask;
    uint maxlane = minlane | (cval & ~segmask);
    uint j = minlane | (bval & ~segmask);
    pval = (j <= maxlane);
    uint32_t v = simd_shuffle(a, j & 0x1fu);
    return pval ? v : a;
}

static inline uint32_t ptx_ldmatrix_m8n8(threadgroup const uchar* smem, uint32_t addr, uint lane, uint m) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint32_t row_addr = simd_shuffle(addr, m * 8u + g);
    return *(threadgroup const uint32_t*)(smem + row_addr + t * 4u);
}

static inline uint32_t ptx_ldmatrix_m8n8_trans(threadgroup const uchar* smem, uint32_t addr, uint lane, uint m) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint32_t r0 = simd_shuffle(addr, m * 8u + t * 2u);
    uint32_t r1 = simd_shuffle(addr, m * 8u + t * 2u + 1u);
    uint16_t lo = *(threadgroup const uint16_t*)(smem + r0 + g * 2u);
    uint16_t hi = *(threadgroup const uint16_t*)(smem + r1 + g * 2u);
    return uint32_t(lo) | (uint32_t(hi) << 16u);
}

// Apple GPU 32-lane simdgroup_half8x8 thread_elements() layout maps each lane
// to an aligned pair (r, c), (r, c+1) with:
//   r = ((lane >> 2) & 4) | ((lane >> 1) & 3)
//   c = ((lane >> 1) & 4) | ((lane & 1) << 1)
// whereas PTX mma.m16n8k{8,16} row-major 8x8 tiles place (r, c..c+1) at r*4 + c/2.
static inline metal::simdgroup_half8x8 ptx_sg_from_row(uint32_t v, uint from_ptx) {
    metal::simdgroup_half8x8 m;
    half2 h = as_type<half2>(simd_shuffle(v, from_ptx));
    m.thread_elements()[0] = h.x;
    m.thread_elements()[1] = h.y;
    return m;
}

static inline metal::simdgroup_half8x8 ptx_sg_from_col(uint32_t v, uint lane) {
    uint r = ((lane >> 2u) & 4u) | ((lane >> 1u) & 3u);
    uint c = ((lane >> 1u) & 4u) | ((lane & 1u) << 1u);
    uint l0 = (c << 2u) | (r >> 1u);
    half2 h0 = as_type<half2>(simd_shuffle(v, l0));
    half2 h1 = as_type<half2>(simd_shuffle(v, l0 | 4u));
    bool odd = (r & 1u) != 0u;
    metal::simdgroup_half8x8 m;
    m.thread_elements()[0] = odd ? h0.y : h0.x;
    m.thread_elements()[1] = odd ? h1.y : h1.x;
    return m;
}

static inline metal::simdgroup_float8x8 ptx_sgf_from_row(uint32_t v, uint from_ptx) {
    metal::simdgroup_float8x8 m;
    half2 h = as_type<half2>(simd_shuffle(v, from_ptx));
    m.thread_elements()[0] = float(h.x);
    m.thread_elements()[1] = float(h.y);
    return m;
}

static inline uint32_t ptx_sgf_to_row(metal::simdgroup_float8x8 m, uint to_ptx) {
    half2 h = half2(half(m.thread_elements()[0]), half(m.thread_elements()[1]));
    return simd_shuffle(as_type<uint32_t>(h), to_ptx);
}

// Accumulate in `simdgroup_float8x8` (f16 * f16 + f32 -> f32) and round once to
// FP16 on return. Apple's `simdgroup_half8x8` overflows intermediate partial sums
// above 65504 to Inf (and breaks K=16 across two rounded K=8 steps), whereas
// NVIDIA Tensor Core HMMA and MPP matmul2d accumulate with wider
// internal precision and dynamic range across the dot product.
static PTX_MMA_ATTR uint2 ptx_mma_m16n8k16_f16(
    uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3,
    uint32_t b0, uint32_t b1,
    uint32_t c0, uint32_t c1,
    uint lane
) {
    uint from_ptx = (lane & 0x11u) | ((lane & 0x06u) << 1u) | ((lane & 0x08u) >> 2u);
    uint to_ptx   = (lane & 0x11u) | ((lane & 0x0cu) >> 1u) | ((lane & 0x02u) << 2u);
    metal::simdgroup_half8x8 ma0 = ptx_sg_from_row(a0, from_ptx);
    metal::simdgroup_half8x8 ma1 = ptx_sg_from_row(a1, from_ptx);
    metal::simdgroup_half8x8 ma2 = ptx_sg_from_row(a2, from_ptx);
    metal::simdgroup_half8x8 ma3 = ptx_sg_from_row(a3, from_ptx);
    metal::simdgroup_half8x8 mb0 = ptx_sg_from_col(b0, lane);
    metal::simdgroup_half8x8 mb1 = ptx_sg_from_col(b1, lane);
    metal::simdgroup_float8x8 md0 = ptx_sgf_from_row(c0, from_ptx);
    metal::simdgroup_float8x8 md1 = ptx_sgf_from_row(c1, from_ptx);
    metal::simdgroup_multiply_accumulate(md0, ma0, mb0, md0);
    metal::simdgroup_multiply_accumulate(md0, ma2, mb1, md0);
    metal::simdgroup_multiply_accumulate(md1, ma1, mb0, md1);
    metal::simdgroup_multiply_accumulate(md1, ma3, mb1, md1);
    return uint2(ptx_sgf_to_row(md0, to_ptx), ptx_sgf_to_row(md1, to_ptx));
}

static PTX_MMA_ATTR uint2 ptx_mma_m16n8k8_f16(
    uint32_t a0, uint32_t a1,
    uint32_t b0,
    uint32_t c0, uint32_t c1,
    uint lane
) {
    uint from_ptx = (lane & 0x11u) | ((lane & 0x06u) << 1u) | ((lane & 0x08u) >> 2u);
    uint to_ptx   = (lane & 0x11u) | ((lane & 0x0cu) >> 1u) | ((lane & 0x02u) << 2u);
    metal::simdgroup_half8x8 ma0 = ptx_sg_from_row(a0, from_ptx);
    metal::simdgroup_half8x8 ma1 = ptx_sg_from_row(a1, from_ptx);
    metal::simdgroup_half8x8 mb0 = ptx_sg_from_col(b0, lane);
    metal::simdgroup_float8x8 md0 = ptx_sgf_from_row(c0, from_ptx);
    metal::simdgroup_float8x8 md1 = ptx_sgf_from_row(c1, from_ptx);
    metal::simdgroup_multiply_accumulate(md0, ma0, mb0, md0);
    metal::simdgroup_multiply_accumulate(md1, ma1, mb0, md1);
    return uint2(ptx_sgf_to_row(md0, to_ptx), ptx_sgf_to_row(md1, to_ptx));
}

static inline float4 ptx_tex_base_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return float4(0.0f);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return float4(0.0f);
    int32_t w = int32_t(s.tex.get_width());
    int32_t hh = int32_t(s.tex.get_height());
    if (x < 0 || y < 0 || x >= w || y >= hh) return float4(0.0f);
    return s.tex.read(uint2(uint32_t(x), uint32_t(y)), 0);
}

static inline float4 ptx_tex_level_2d(constant CudaObjTable& objs, uint64_t h, float u, float v, float lod) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return float4(0.0f);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return float4(0.0f);
    return s.tex.sample(s.smp, float2(u, v), level(lod));
}

static inline uint4 ptx_tex_base_u32_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return uint4(0u);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return uint4(0u);
    int32_t w = int32_t(s.utex.get_width());
    int32_t hh = int32_t(s.utex.get_height());
    if (x < 0 || y < 0 || x >= w || y >= hh) return uint4(0u);
    return s.utex.read(uint2(uint32_t(x), uint32_t(y)), 0);
}

static inline uint4 ptx_tex_level_u32_2d(constant CudaObjTable& objs, uint64_t h, float u, float v, float lod) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return uint4(0u);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return uint4(0u);
    return s.utex.sample(s.smp, float2(u, v), level(lod));
}

static inline bool ptx_is_int_dxgi_fmt(uint32_t fmt) {
    return fmt == 42u || fmt == 43u || fmt == 57u || fmt == 59u || fmt == 62u || fmt == 64u
        || fmt == 17u || fmt == 18u || fmt == 36u || fmt == 38u || fmt == 50u || fmt == 52u
        || fmt == 12u || fmt == 14u || fmt == 30u || fmt == 32u || fmt == 25u || fmt == 3u || fmt == 4u;
}

static inline float4 ptx_suld_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y, bool clamp) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.surf_cap) return float4(0.0f);
    device const CudaSurfSlot& s = objs.surf[idx];
    if (s.valid == 0u) return float4(0.0f);
    int32_t w = int32_t(s.rw.get_width());
    int32_t hh = int32_t(s.rw.get_height());
    if (w <= 0 || hh <= 0) return float4(0.0f);
    if (x < 0 || y < 0 || x >= w || y >= hh) {
        if (!clamp) return float4(0.0f);
        x = metal::clamp(x, 0, w - 1);
        y = metal::clamp(y, 0, hh - 1);
    }
    return s.rw.read(uint2(x, y));
}

static inline bool ptx_sust_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y, float4 val, bool clamp) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.surf_cap) return true;
    device const CudaSurfSlot& s = objs.surf[idx];
    if (s.valid == 0u) return true;
    bool is_int = ptx_is_int_dxgi_fmt(s.fmt);
    uint32_t w = is_int ? s.urw.get_width() : s.rw.get_width();
    uint32_t hh = is_int ? s.urw.get_height() : s.rw.get_height();
    if (w == 0u || hh == 0u) return false;
    if (x < 0 || y < 0 || uint32_t(x) >= w || uint32_t(y) >= hh) {
        if (!clamp) return false;
        x = metal::clamp(x, 0, int32_t(w) - 1);
        y = metal::clamp(y, 0, int32_t(hh) - 1);
    }
    if (is_int) {
        s.urw.write(as_type<uint4>(val), uint2(x, y));
    } else {
        s.rw.write(val, uint2(x, y));
    }
    return true;
}

static inline float ptx_uf11_to_f32(uint32_t v) {
    uint32_t e = (v >> 6u) & 0x1fu;
    uint32_t m = v & 0x3fu;
    if (e == 0u) return m == 0u ? 0.0f : (float(m) * (1.0f / 1048576.0f));
    if (e == 31u) return as_type<float>(0x7f800000u | (m << 17u));
    return as_type<float>(((e + 112u) << 23u) | (m << 17u));
}

static inline float ptx_uf10_to_f32(uint32_t v) {
    uint32_t e = (v >> 5u) & 0x1fu;
    uint32_t m = v & 0x1fu;
    if (e == 0u) return m == 0u ? 0.0f : (float(m) * (1.0f / 524288.0f));
    if (e == 31u) return as_type<float>(0x7f800000u | (m << 18u));
    return as_type<float>(((e + 112u) << 23u) | (m << 18u));
}

static inline bool ptx_sust_b32_2d(constant CudaObjTable& objs, uint64_t h, int32_t bx, int32_t y, uint32_t bits) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.surf_cap) return true;
    device const CudaSurfSlot& s = objs.surf[idx];
    if (s.valid == 0u) return true;
    bool is_int = ptx_is_int_dxgi_fmt(s.fmt);
    uint32_t w = is_int ? s.urw.get_width() : s.rw.get_width();
    uint32_t hh = is_int ? s.urw.get_height() : s.rw.get_height();
    if (bx < 0 || y < 0 || uint32_t(y) >= hh) return false;
    // Sub-32-bit texel formats receive packed adjacent texels from a 32-bit sust.b.2d.b32.
    switch (s.fmt) {
        case 54u: { // DXGI_FORMAT_R16_FLOAT (2 B/texel)
            uint32_t tx = uint32_t(bx) >> 1u;
            half2 hv = as_type<half2>(bits);
            if (tx < w) s.rw.write(float4(float(hv.x), 0.0f, 0.0f, 1.0f), uint2(tx, y));
            if (tx + 1u < w) s.rw.write(float4(float(hv.y), 0.0f, 0.0f, 1.0f), uint2(tx + 1u, y));
            return tx + 1u < w;
        }
        case 56u: { // DXGI_FORMAT_R16_UNORM (2 B/texel)
            uint32_t tx = uint32_t(bx) >> 1u;
            if (tx < w) s.rw.write(float4(float(bits & 0xffffu) * (1.0f / 65535.0f), 0.0f, 0.0f, 1.0f), uint2(tx, y));
            if (tx + 1u < w) s.rw.write(float4(float(bits >> 16u) * (1.0f / 65535.0f), 0.0f, 0.0f, 1.0f), uint2(tx + 1u, y));
            return tx + 1u < w;
        }
        case 58u: { // DXGI_FORMAT_R16_SNORM (2 B/texel)
            uint32_t tx = uint32_t(bx) >> 1u;
            if (tx < w) s.rw.write(float4(metal::clamp(float(int16_t(bits & 0xffffu)) / 32767.0f, -1.0f, 1.0f), 0.0f, 0.0f, 1.0f), uint2(tx, y));
            if (tx + 1u < w) s.rw.write(float4(metal::clamp(float(int16_t(bits >> 16u)) / 32767.0f, -1.0f, 1.0f), 0.0f, 0.0f, 1.0f), uint2(tx + 1u, y));
            return tx + 1u < w;
        }
        case 49u: { // DXGI_FORMAT_R8G8_UNORM (2 B/texel)
            uint32_t tx = uint32_t(bx) >> 1u;
            if (tx < w) s.rw.write(float4(float(bits & 0xffu) * (1.0f / 255.0f), float((bits >> 8u) & 0xffu) * (1.0f / 255.0f), 0.0f, 1.0f), uint2(tx, y));
            if (tx + 1u < w) s.rw.write(float4(float((bits >> 16u) & 0xffu) * (1.0f / 255.0f), float((bits >> 24u) & 0xffu) * (1.0f / 255.0f), 0.0f, 1.0f), uint2(tx + 1u, y));
            return tx + 1u < w;
        }
        case 61u: { // DXGI_FORMAT_R8_UNORM (1 B/texel)
            uint32_t tx = uint32_t(bx);
            for (uint32_t k = 0u; k < 4u; ++k) {
                if (tx + k < w) s.rw.write(float4(float((bits >> (k * 8u)) & 0xffu) * (1.0f / 255.0f), 0.0f, 0.0f, 1.0f), uint2(tx + k, y));
            }
            return tx + 3u < w;
        }
        default: break;
    }
    uint32_t x = uint32_t(bx) >> 2u;
    if (x >= w) return false;
    float4 val;
    switch (s.fmt) {
        case 34u: { // DXGI_FORMAT_R16G16_FLOAT
            half2 hv = as_type<half2>(bits);
            val = float4(float(hv.x), float(hv.y), 0.0f, 1.0f);
        } break;
        case 26u: { // DXGI_FORMAT_R11G11B10_FLOAT
            val = float4(ptx_uf11_to_f32(bits & 0x7ffu), ptx_uf11_to_f32((bits >> 11u) & 0x7ffu), ptx_uf10_to_f32((bits >> 22u) & 0x3ffu), 1.0f);
        } break;
        case 24u: { // DXGI_FORMAT_R10G10B10A2_UNORM
            val = float4(float(bits & 0x3ffu) / 1023.0f, float((bits >> 10u) & 0x3ffu) / 1023.0f, float((bits >> 20u) & 0x3ffu) / 1023.0f, float((bits >> 30u) & 3u) / 3.0f);
        } break;
        case 28u: case 29u: case 27u: { // R8G8B8A8_UNORM / SRGB
            val = float4(float(bits & 0xffu), float((bits >> 8u) & 0xffu), float((bits >> 16u) & 0xffu), float((bits >> 24u) & 0xffu)) * (1.0f / 255.0f);
        } break;
        case 87u: case 91u: case 90u: { // B8G8R8A8_UNORM / SRGB
            val = float4(float((bits >> 16u) & 0xffu), float((bits >> 8u) & 0xffu), float(bits & 0xffu), float((bits >> 24u) & 0xffu)) * (1.0f / 255.0f);
        } break;
        case 35u: { // R16G16_UNORM
            val = float4(float(bits & 0xffffu), float(bits >> 16u), 0.0f, 65535.0f) * (1.0f / 65535.0f);
        } break;
        case 37u: { // R16G16_SNORM
            val = float4(metal::clamp(float(int16_t(bits & 0xffffu)) / 32767.0f, -1.0f, 1.0f), metal::clamp(float(int16_t(bits >> 16u)) / 32767.0f, -1.0f, 1.0f), 0.0f, 1.0f);
        } break;
        case 42u: case 43u: { // R32_UINT / SINT
            s.urw.write(uint4(bits, 0u, 0u, 0u), uint2(x, y));
            return true;
        }
        case 41u: { // R32_FLOAT
            val = float4(as_type<float>(bits), 0.0f, 0.0f, 1.0f);
        } break;
        default: {
            // Fall back to raw R32_FLOAT when fmt is unset (matches sust.p.2d.b32).
            val = float4(as_type<float>(bits), 0.0f, 0.0f, 1.0f);
        } break;
    }
    if (is_int) {
        s.urw.write(as_type<uint4>(val), uint2(x, y));
    } else {
        s.rw.write(val, uint2(x, y));
    }
    return true;
}

static inline float4 ptx_tld4_2d(constant CudaObjTable& objs, uint64_t h, float u, float v, uint32_t comp) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return float4(0.0f);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return float4(0.0f);
    switch (comp) {
        case 0u: return s.tex.gather(s.smp, float2(u, v), int2(0), metal::component::x);
        case 1u: return s.tex.gather(s.smp, float2(u, v), int2(0), metal::component::y);
        case 2u: return s.tex.gather(s.smp, float2(u, v), int2(0), metal::component::z);
        default: return s.tex.gather(s.smp, float2(u, v), int2(0), metal::component::w);
    }
}

static inline float ptx_atomic_add_f32_tg(threadgroup metal::atomic_uint* addr, float v) {
    uint32_t old = metal::atomic_load_explicit(addr, metal::memory_order_relaxed);
    while (true) {
        uint32_t next = as_type<uint32_t>(as_type<float>(old) + v);
        if (metal::atomic_compare_exchange_weak_explicit(addr, &old, next, metal::memory_order_relaxed, metal::memory_order_relaxed)) {
            return as_type<float>(old);
        }
    }
}

static inline float ptx_atomic_add_f32_dev(device metal::atomic_uint* addr, float v) {
    uint32_t old = metal::atomic_load_explicit(addr, metal::memory_order_relaxed);
    while (true) {
        uint32_t next = as_type<uint32_t>(as_type<float>(old) + v);
        if (metal::atomic_compare_exchange_weak_explicit(addr, &old, next, metal::memory_order_relaxed, metal::memory_order_relaxed)) {
            return as_type<float>(old);
        }
    }
}

static inline bool ptx_atomic_minmax64_take(uint64_t val, uint64_t old, bool is_signed, bool is_max) {
    return is_signed
        ? (is_max ? (int64_t(val) > int64_t(old)) : (int64_t(val) < int64_t(old)))
        : (is_max ? (val > old) : (val < old));
}

static inline bool ptx_atomic_minmax64_hi_loses(uint32_t vh, uint32_t ch, bool is_signed, bool is_max) {
    return is_signed
        ? (is_max ? (int32_t(vh) < int32_t(ch)) : (int32_t(vh) > int32_t(ch)))
        : (is_max ? (vh < ch) : (vh > ch));
}

// Emulate 64-bit integer atomic min/max (signed/unsigned) via striped 32-bit
// versioned seqlocks (even = unlocked, odd = locked; Metal lacks signed or
// value-returning 64-bit atomics). Losing/tied updates exit lock-free via a
// consistent seqlock snapshot (or a zero-fence high-word check when `need_ret`
// is false, since writers store `lo` before `hi` under the lock so `hi` always
// reflects a committed 64-bit value).
static inline uint64_t ptx_atomic_minmax64_dev(
    constant CudaObjTable& objs,
    uint64_t addr,
    uint64_t val,
    bool is_signed,
    bool is_max,
    bool need_ret,
    uint lane)
{
    device metal::atomic_uint* lo = (device metal::atomic_uint*)(uintptr_t)addr;
    device metal::atomic_uint* hi = lo + 1;
    uint32_t vh = uint32_t(val >> 32u);
    if (!need_ret
        && ptx_atomic_minmax64_hi_loses(
            vh, metal::atomic_load_explicit(hi, metal::memory_order_relaxed), is_signed, is_max))
    {
        return 0ull;
    }
    uint32_t idx = uint32_t((addr >> 3u) ^ (addr >> 21u)) & objs.atom_lock_mask;
    device metal::atomic_uint* lock = objs.atom_locks + idx;
    uint32_t v0 = metal::atomic_load_explicit(lock, metal::memory_order_relaxed);
    if ((v0 & 1u) == 0u) {
        metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
        uint32_t l = metal::atomic_load_explicit(lo, metal::memory_order_relaxed);
        uint32_t u = metal::atomic_load_explicit(hi, metal::memory_order_relaxed);
        metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
        if (metal::atomic_load_explicit(lock, metal::memory_order_relaxed) == v0) {
            uint64_t snap = uint64_t(l) | (uint64_t(u) << 32u);
            if (!ptx_atomic_minmax64_take(val, snap, is_signed, is_max)) {
                return snap;
            }
        }
    }
    uint64_t old = 0ull;
    bool done = false;
    while (!done) {
        // Serialize acquisition to one active unfinished lane per SIMDgroup so
        // SIMT lockstep never starves the lock holder on divergent reconvergence.
        uint32_t mask = uint32_t(metal::simd_vote::vote_t(metal::simd_ballot(true)));
        if (lane == metal::ctz(mask)) {
            if (!need_ret
                && ptx_atomic_minmax64_hi_loses(
                    vh, metal::atomic_load_explicit(hi, metal::memory_order_relaxed), is_signed, is_max))
            {
                done = true;
            } else {
                uint32_t v = metal::atomic_load_explicit(lock, metal::memory_order_relaxed);
                if ((v & 1u) == 0u
                    && metal::atomic_compare_exchange_weak_explicit(
                        lock, &v, v + 1u,
                        metal::memory_order_relaxed, metal::memory_order_relaxed))
                {
                    metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
                    uint32_t l = metal::atomic_load_explicit(lo, metal::memory_order_relaxed);
                    uint32_t u = metal::atomic_load_explicit(hi, metal::memory_order_relaxed);
                    old = uint64_t(l) | (uint64_t(u) << 32u);
                    if (ptx_atomic_minmax64_take(val, old, is_signed, is_max)) {
                        metal::atomic_store_explicit(lo, uint32_t(val), metal::memory_order_relaxed);
                        metal::atomic_store_explicit(hi, uint32_t(val >> 32u), metal::memory_order_relaxed);
                    }
                    metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
                    metal::atomic_store_explicit(lock, v + 2u, metal::memory_order_relaxed);
                    done = true;
                }
            }
        }
    }
    return old;
}

// Emulate 64-bit integer atomic add returning the previous value via the same
// striped 32-bit versioned seqlock table as `ptx_atomic_minmax64_dev`.
static inline uint64_t ptx_atomic_add64_dev(
    constant CudaObjTable& objs,
    uint64_t addr,
    uint64_t val,
    uint lane)
{
    uint32_t idx = uint32_t((addr >> 3u) ^ (addr >> 21u)) & objs.atom_lock_mask;
    device metal::atomic_uint* lock = objs.atom_locks + idx;
    device metal::atomic_uint* lo = (device metal::atomic_uint*)(uintptr_t)addr;
    device metal::atomic_uint* hi = lo + 1;
    uint64_t old = 0ull;
    bool done = false;
    while (!done) {
        uint32_t mask = uint32_t(metal::simd_vote::vote_t(metal::simd_ballot(true)));
        if (lane == metal::ctz(mask)) {
            uint32_t v = metal::atomic_load_explicit(lock, metal::memory_order_relaxed);
            if ((v & 1u) == 0u
                && metal::atomic_compare_exchange_weak_explicit(
                    lock, &v, v + 1u,
                    metal::memory_order_relaxed, metal::memory_order_relaxed))
            {
                metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
                uint32_t l = metal::atomic_load_explicit(lo, metal::memory_order_relaxed);
                uint32_t u = metal::atomic_load_explicit(hi, metal::memory_order_relaxed);
                old = uint64_t(l) | (uint64_t(u) << 32u);
                uint64_t next = old + val;
                metal::atomic_store_explicit(lo, uint32_t(next), metal::memory_order_relaxed);
                metal::atomic_store_explicit(hi, uint32_t(next >> 32u), metal::memory_order_relaxed);
                metal::atomic_thread_fence(metal::mem_flags::mem_device, metal::memory_order_seq_cst, metal::thread_scope_device);
                metal::atomic_store_explicit(lock, v + 2u, metal::memory_order_relaxed);
                done = true;
            }
        }
    }
    return old;
}

static inline uint32_t ptx_prmt_b32(uint32_t a, uint32_t b, uint32_t sel, uint32_t mode) {
    uint32_t out = 0u;
    if (mode == 0u) {
        uint64_t ab = uint64_t(a) | (uint64_t(b) << 32u);
        for (uint i = 0u; i < 4u; ++i) {
            uint32_t s = (sel >> (i * 4u)) & 0xfu;
            uint32_t byte = uint32_t((ab >> ((s & 7u) * 8u)) & 0xffu);
            if ((s & 8u) != 0u) byte = ((byte & 0x80u) != 0u) ? 0xffu : 0u;
            out |= byte << (i * 8u);
        }
        return out;
    }
    uint32_t m = sel & 3u;
    for (uint i = 0u; i < 4u; ++i) {
        uint32_t idx = i;
        if (mode == 1u) idx = m + i;                         // f4e
        else if (mode == 2u) idx = (m - i) & 7u;             // b4e
        else if (mode == 3u) idx = m;                        // rc8
        else if (mode == 4u) idx = (i < m) ? m : i;          // ecl
        else if (mode == 5u) idx = (i > m) ? m : i;          // ecr
        else if (mode == 6u) idx = ((m & 1u) != 0u) ? (2u + (i & 1u)) : (i & 1u); // rc16
        uint32_t byte = (idx < 4u) ? ((a >> (idx * 8u)) & 0xffu) : ((b >> ((idx - 4u) * 8u)) & 0xffu);
        out |= byte << (i * 8u);
    }
    return out;
}

static inline uint32_t ptx_dp2a(uint32_t a, uint32_t b, uint32_t c, bool hi, bool a_sig, bool b_sig) {
    int32_t a0 = a_sig ? int32_t(int16_t(a & 0xffffu)) : int32_t(a & 0xffffu);
    int32_t a1 = a_sig ? int32_t(int16_t(a >> 16u)) : int32_t(a >> 16u);
    uint32_t bs = hi ? (b >> 16u) : b;
    int32_t b0 = b_sig ? int32_t(int8_t(bs & 0xffu)) : int32_t(bs & 0xffu);
    int32_t b1 = b_sig ? int32_t(int8_t((bs >> 8u) & 0xffu)) : int32_t((bs >> 8u) & 0xffu);
    return uint32_t(a0 * b0 + a1 * b1 + int32_t(c));
}

static inline uint32_t ptx_dp4a(uint32_t a, uint32_t b, uint32_t c, bool a_sig, bool b_sig) {
    int32_t acc = int32_t(c);
    for (uint i = 0u; i < 4u; ++i) {
        uint32_t ab = (a >> (i * 8u)) & 0xffu;
        uint32_t bb = (b >> (i * 8u)) & 0xffu;
        int32_t av = a_sig ? int32_t(int8_t(ab)) : int32_t(ab);
        int32_t bv = b_sig ? int32_t(int8_t(bb)) : int32_t(bb);
        acc += av * bv;
    }
    return uint32_t(acc);
}

static inline uint32_t ptx_movmatrix_m8n8_trans(uint32_t a, uint lane) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint l0 = (t * 2u) * 4u + (g >> 1u);
    uint l1 = (t * 2u + 1u) * 4u + (g >> 1u);
    uint32_t v0 = simd_shuffle(a, l0);
    uint32_t v1 = simd_shuffle(a, l1);
    bool odd = (g & 1u) != 0u;
    uint32_t lo = odd ? (v0 >> 16u) : (v0 & 0xffffu);
    uint32_t hi = odd ? (v1 >> 16u) : (v1 & 0xffffu);
    return lo | (hi << 16u);
}

static inline uint16_t ptx_e4m3_to_f16_bits(uint8_t x) {
    uint16_t s = uint16_t(x & 0x80u) << 8u;
    uint32_t e = (x >> 3u) & 0xfu;
    uint32_t m = x & 0x7u;
    if (e == 0xfu && m == 0x7u) return s | 0x7e00u;
    if (e == 0u) {
        if (m == 0u) return s;
        uint32_t lz = metal::clz(m) - 29u;
        uint32_t nm = (m << (lz + 1u)) & 0x7u;
        uint32_t ne = 8u - lz;
        return s | uint16_t((ne << 10u) | (nm << 7u));
    }
    return s | uint16_t(((e + 8u) << 10u) | (m << 7u));
}

static inline uint32_t ptx_e4m3x2_to_f16x2(uint16_t v) {
    return uint32_t(ptx_e4m3_to_f16_bits(uint8_t(v & 0xffu)))
        | (uint32_t(ptx_e4m3_to_f16_bits(uint8_t(v >> 8u))) << 16u);
}

static inline uint32_t ptx_rshift_rne(uint32_t val, uint32_t shift) {
    if (shift == 0u) return val;
    if (shift >= 32u) return 0u;
    uint32_t q = val >> shift;
    uint32_t rem = val & ((1u << shift) - 1u);
    uint32_t half_bit = 1u << (shift - 1u);
    if (rem > half_bit || (rem == half_bit && (q & 1u) != 0u)) q += 1u;
    return q;
}

static inline uint8_t ptx_f16_to_e4m3_bits(uint16_t h, bool relu) {
    uint32_t sign = (h >> 8u) & 0x80u;
    uint32_t e = (h >> 10u) & 0x1fu;
    uint32_t m = h & 0x3ffu;
    if (e == 31u && m != 0u) return uint8_t(sign | 0x7fu);
    if (relu && sign != 0u) return 0u;
    if ((h & 0x7fffu) == 0u) return uint8_t(sign);
    uint32_t code;
    if (e == 31u) {
        code = 0x7eu;
    } else if (e <= 8u) {
        uint32_t sig = (e == 0u) ? m : (1024u + m);
        uint32_t sh = (e == 0u) ? 15u : (16u - e);
        code = metal::min(ptx_rshift_rne(sig, sh), 8u);
    } else {
        uint32_t ne = e - 8u;
        uint32_t nm = ptx_rshift_rne(m, 7u);
        if (nm == 8u) { nm = 0u; ne += 1u; }
        code = (ne > 15u || (ne == 15u && nm > 6u)) ? 0x7eu : ((ne << 3u) | nm);
    }
    return uint8_t(sign | code);
}

static inline uint16_t ptx_f16x2_to_e4m3x2(uint32_t v, bool relu) {
    return uint16_t(ptx_f16_to_e4m3_bits(uint16_t(v & 0xffffu), relu))
        | (uint16_t(ptx_f16_to_e4m3_bits(uint16_t(v >> 16u), relu)) << 8u);
}

// Direct binary32 -> E4M3FN (satfinite, RNE) without intermediate half rounding.
static inline uint8_t ptx_f32_to_e4m3_bits(uint32_t f, bool relu) {
    uint32_t sign = (f >> 24u) & 0x80u;
    uint32_t e = (f >> 23u) & 0xffu;
    uint32_t m = f & 0x7fffffu;
    if (e == 255u && m != 0u) return uint8_t(sign | 0x7fu);
    if (relu && sign != 0u) return 0u;
    if ((f & 0x7fffffffu) == 0u) return uint8_t(sign);
    uint32_t code;
    if (e == 255u) {
        code = 0x7eu;
    } else if (e <= 116u) {
        code = 0u;
    } else if (e <= 120u) {
        code = metal::min(ptx_rshift_rne(0x800000u + m, 141u - e), 8u);
    } else {
        uint32_t ne = e - 120u;
        uint32_t nm = ptx_rshift_rne(m, 20u);
        if (nm == 8u) { nm = 0u; ne += 1u; }
        code = (ne > 15u || (ne == 15u && nm > 6u)) ? 0x7eu : ((ne << 3u) | nm);
    }
    return uint8_t(sign | code);
}

static inline uint16_t ptx_f32x2_to_e4m3x2(float a, float b, bool relu) {
    return uint16_t(ptx_f32_to_e4m3_bits(as_type<uint32_t>(b), relu))
        | (uint16_t(ptx_f32_to_e4m3_bits(as_type<uint32_t>(a), relu)) << 8u);
}

static inline uint2 ptx_e4m3_k16_repack(uint32_t v, uint lane) {
    uint g = lane >> 2u;
    uint t = lane & 3u;
    uint32_t v_lo = simd_shuffle(v, g * 4u + (t >> 1u));
    uint32_t v_hi = simd_shuffle(v, g * 4u + (t >> 1u) + 2u);
    bool odd = (t & 1u) != 0u;
    uint16_t p0 = odd ? uint16_t(v_lo >> 16u) : uint16_t(v_lo & 0xffffu);
    uint16_t p1 = odd ? uint16_t(v_hi >> 16u) : uint16_t(v_hi & 0xffffu);
    return uint2(ptx_e4m3x2_to_f16x2(p0), ptx_e4m3x2_to_f16x2(p1));
}

static PTX_MMA_ATTR uint2 ptx_mma_e4m3_16n8k32_f16(
    uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3,
    uint32_t b0, uint32_t b1,
    uint32_t c0, uint32_t c1,
    uint lane
) {
    uint2 ra0 = ptx_e4m3_k16_repack(a0, lane);
    uint2 ra1 = ptx_e4m3_k16_repack(a1, lane);
    uint2 rb0 = ptx_e4m3_k16_repack(b0, lane);
    uint2 d = ptx_mma_m16n8k16_f16(ra0.x, ra1.x, ra0.y, ra1.y, rb0.x, rb0.y, c0, c1, lane);
    uint2 ra2 = ptx_e4m3_k16_repack(a2, lane);
    uint2 ra3 = ptx_e4m3_k16_repack(a3, lane);
    uint2 rb1 = ptx_e4m3_k16_repack(b1, lane);
    return ptx_mma_m16n8k16_f16(ra2.x, ra3.x, ra2.y, ra3.y, rb1.x, rb1.y, d.x, d.y, lane);
}

"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_simple_kernel_and_params() {
        let ptx = r#"
            .version 8.3
            .target sm_89
            .address_size 64
            .visible .entry add_one(
                .param .u64 p_buf,
                .param .u32 p_n,
                .param .f32 p_scale
            )
            {
                .reg .pred %p<2>;
                .reg .b32 %r<4>;
                .reg .f32 %f<3>;
                .reg .b64 %rd<4>;
                ld.param.u64 %rd1, [p_buf];
                ld.param.u32 %r1, [p_n];
                ld.param.f32 %f1, [p_scale];
                mov.u32 %r2, %tid.x;
                setp.ge.u32 %p1, %r2, %r1;
                @%p1 bra DONE;
                mul.wide.u32 %rd2, %r2, 4;
                add.s64 %rd3, %rd1, %rd2;
                ld.global.u32 %r3, [%rd3];
                mov.b32 %f2, %r3;
                add.ftz.f32 %f2, %f2, %f1;
                st.global.f32 [%rd3], %f2;
            DONE:
                ret;
            }
        "#;
        let k = translate_entry(ptx, Some("add_one")).unwrap();
        assert_eq!(k.param_bytes, 16);
        assert!(k.msl.contains(&format!("kernel void {}(", k.msl_name)));
        assert!(!k.msl.contains("goto "));
    }
}
