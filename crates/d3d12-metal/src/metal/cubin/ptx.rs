//! Clean-room PTX-to-MSL 4.0 translator for CUDA compute kernels.
//!
//! Translates PTX `.entry` kernels (including module-local `.func` helpers and
//! dynamic `.extern .shared` arrays) into self-contained Metal Shading Language
//! 4.0 compute functions backed by:
//! - `constant uchar* _params [[buffer(0)]]` — flat NvAPI cubin parameter buffer
//! - `constant CudaObjTable& _objs [[buffer(1)]]` — resident bindless table of
//!   sampled 2D textures and read-write 2D surfaces
//! - optional `constant uint32_t& _dyn_smem_size [[buffer(2)]]` when reading
//!   `%dynamic_smem_size` (or `%total_smem_size` with dynamic shared memory)
//! - 64-bit GPU virtual addresses (`(device T*)(uintptr_t)addr`) for global
//!   memory, directly matching D3D12 `GetGPUVirtualAddress()`
//! - Byte-addressed `threadgroup` and `thread` scratch arrays for static `.shared`
//!   and `.local` declarations, or a unified `threadgroup uchar* _smem [[threadgroup(0)]]`
//!   when `.extern .shared ... []` is declared
//! - Structured RPO nested-interval control flow (MSL forbids `goto` and labels)
//!   preserving warp/threadgroup convergence at forward merges and loop exits
//! - Non-recursive module-local `.func` definitions lowered to `static inline void`
//!   helpers taking byte-addressed `thread uchar*` parameter buffers
//! - 32-lane `simd_shuffle` lowering for `shfl.sync` and `ldmatrix.sync.aligned`,
//!   and hardware `simdgroup_half8x8` lowering for
//!   `mma.sync.aligned.m16n8k{8,16}.row.col.f16.f16.f16.f16` (matching Apple
//!   Silicon's 32-wide SIMD group 1:1).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

/// Maximum static/dynamic threadgroup memory supported on Apple Silicon GPUs.
pub const MAX_THREADGROUP_BYTES: usize = 32 * 1024;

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
    /// (valid when `uses_dynamic_shared` is true; `0` otherwise).
    pub dyn_shared_offset: usize,
    /// True when the kernel declares `.extern .shared ... []` and expects `_smem`
    /// bound via `setThreadgroupMemoryLength_atIndex(..., 0)`.
    pub uses_dynamic_shared: bool,
    /// True when the kernel or a reachable `.func` reads `_dyn_smem_size` at `[[buffer(2)]]`.
    pub uses_dyn_smem_size: bool,
    /// Total packed `.local` bytes inside the entry.
    pub local_bytes: usize,
    /// Optional `.maxntid` / `.reqntid` hint from the PTX entry.
    pub max_threads: Option<[u32; 3]>,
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
    let clean = strip_comments(ptx);
    let want = entry_name.filter(|s| !s.is_empty());

    // Collect module-scope `.shared` declarations and top-level `.entry` / `.func`
    // items without descending into function bodies.
    let mut mod_shared = Vec::new();
    let mut raw_funcs: HashMap<String, RawFunc<'_>> = HashMap::new();
    let mut scan = 0usize;
    let mut chosen: Option<(String, &str, &str, &str)> = None;
    while scan < clean.len() {
        let next_entry = find_keyword(&clean, scan, ".entry");
        let next_func = find_keyword(&clean, scan, ".func");
        let (is_entry, idx) = match (next_entry, next_func) {
            (Some(e), Some(f)) => {
                if e < f { (true, e) } else { (false, f) }
            }
            (Some(e), None) => (true, e),
            (None, Some(f)) => (false, f),
            (None, None) => {
                collect_shared_decls_in_slice(&clean[scan..], &mut mod_shared)?;
                break;
            }
        };
        collect_shared_decls_in_slice(&clean[scan..idx], &mut mod_shared)?;
        if is_entry {
            let name_start = skip_ws(&clean, idx + 6);
            let (name, name_end) = read_ident(&clean, name_start);
            let lp = skip_ws(&clean, name_end);
            if clean.as_bytes().get(lp) != Some(&b'(') {
                return Err(format!("expected '(' after .entry {name}"));
            }
            let rp = match_delim(&clean, lp, b'(', b')')
                .ok_or_else(|| format!("unterminated parameter list for .entry {name}"))?;
            let params_src = &clean[lp + 1..rp];
            let lb = clean[rp + 1..]
                .find('{')
                .map(|o| rp + 1 + o)
                .ok_or_else(|| format!("missing '{{' body for .entry {name}"))?;
            let header_dirs = &clean[rp + 1..lb];
            let rb = match_delim(&clean, lb, b'{', b'}')
                .ok_or_else(|| format!("unterminated body for .entry {name}"))?;
            let body_src = &clean[lb + 1..rb];
            if chosen.is_none() && (want.is_none() || want == Some(name)) {
                chosen = Some((name.to_string(), params_src, header_dirs, body_src));
            }
            scan = rb + 1;
        } else {
            let mut p = skip_ws(&clean, idx + 5);
            let rets_src = if clean.as_bytes().get(p) == Some(&b'(') {
                let rp = match_delim(&clean, p, b'(', b')')
                    .ok_or_else(|| "unterminated return list for .func".to_string())?;
                let slice = &clean[p + 1..rp];
                p = skip_ws(&clean, rp + 1);
                slice
            } else {
                ""
            };
            let (fname, name_end) = read_ident(&clean, p);
            if fname.is_empty() {
                return Err("expected identifier after .func".into());
            }
            let lp = skip_ws(&clean, name_end);
            let (args_src, after_args) = if clean.as_bytes().get(lp) == Some(&b'(') {
                let rp = match_delim(&clean, lp, b'(', b')')
                    .ok_or_else(|| format!("unterminated parameter list for .func {fname}"))?;
                (&clean[lp + 1..rp], rp + 1)
            } else {
                ("", name_end)
            };
            let tail = &clean[after_args..];
            let semi = tail.find(';').map(|o| after_args + o);
            let lbrace = tail.find('{').map(|o| after_args + o);
            match (semi, lbrace) {
                (Some(s), Some(b)) if s < b => {
                    scan = s + 1;
                }
                (Some(s), None) => {
                    scan = s + 1;
                }
                (_, Some(lb)) => {
                    let rb = match_delim(&clean, lb, b'{', b'}')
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

    let (name, params_src, header_dirs, body_src) = chosen.ok_or_else(|| {
        format!(
            "PTX entry {:?} not found",
            want.unwrap_or("<first>")
        )
    })?;

    let (params, param_bytes) = parse_params(params_src)?;
    let max_threads = parse_maxntid(header_dirs);
    let ast = parse_block(body_src)?;

    // Parse reachable `.func` definitions in post-order (callees before callers)
    // and reject direct/indirect recursion (MSL forbids recursive compute calls).
    let mut parsed_funcs: HashMap<String, ParsedFunc<'_>> = HashMap::new();
    let mut post_order: Vec<String> = Vec::new();
    let mut state_map: HashMap<String, u8> = HashMap::new(); // 1=visiting, 2=done
    collect_reachable_funcs(
        &ast,
        &raw_funcs,
        &mut parsed_funcs,
        &mut state_map,
        &mut post_order,
    )?;

    // Build shared-memory layout across module scope, reachable `.func`s, and the entry.
    let mut shared_layout = SharedLayout::default();
    for sd in mod_shared {
        shared_layout.add_module(sd);
    }
    for fname in &post_order {
        let mut decls = Vec::new();
        scan_mem_decls(&parsed_funcs[fname].ast, &mut decls)?;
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
    if shared_layout.static_bytes > MAX_THREADGROUP_BYTES
        || (shared_layout.has_dyn && shared_layout.dyn_offset > MAX_THREADGROUP_BYTES)
    {
        return Err(format!(
            "entry {name}: static .shared size {} exceeds Apple Silicon 32 KiB limit",
            shared_layout.static_bytes.max(shared_layout.dyn_offset)
        ));
    }

    let mut reads_dyn = false;
    let mut reads_total = false;
    scan_smem_specials(&ast, &mut reads_dyn, &mut reads_total);
    for fname in &post_order {
        scan_smem_specials(&parsed_funcs[fname].ast, &mut reads_dyn, &mut reads_total);
    }
    let kernel_has_shared = shared_layout.has_dyn || shared_layout.static_bytes > 0;
    let uses_dyn_smem_size = reads_dyn || (reads_total && shared_layout.has_dyn);

    let mut func_sigs: HashMap<String, FuncSig> = HashMap::new();
    for (idx, fname) in post_order.iter().enumerate() {
        let pf = &parsed_funcs[fname];
        func_sigs.insert(
            fname.clone(),
            FuncSig {
                msl_name: format!("ptx_fn_{idx}_{}", sanitize_ident(fname)),
                rets: pf.rets.clone(),
                args: pf.args.clone(),
            },
        );
    }

    let mut helpers_msl = String::new();
    let mut funcs_hash = 0u64;
    for fname in &post_order {
        let pf = &parsed_funcs[fname];
        let sig = func_sigs[fname].clone();
        funcs_hash = funcs_hash.rotate_left(13)
            ^ super::fatbin::fnv1a_64(pf.raw_body.as_bytes())
            ^ super::fatbin::fnv1a_64(pf.raw_rets.as_bytes()).rotate_left(7)
            ^ super::fatbin::fnv1a_64(pf.raw_args.as_bytes()).rotate_left(23);
        let f_msl = lower_func(
            pf,
            &sig,
            &shared_layout.map_for_func(fname),
            &shared_layout,
            kernel_has_shared,
            uses_dyn_smem_size,
            &func_sigs,
        )?;
        helpers_msl.push_str(&f_msl);
        helpers_msl.push('\n');
    }

    let mut ctx = EmitCtx::new(
        params,
        shared_layout.map_for_entry(),
        &shared_layout,
        false,
        kernel_has_shared,
        uses_dyn_smem_size,
        &func_sigs,
    );
    for d in entry_mem {
        if !d.is_shared {
            ctx.add_local(d)?;
        }
    }

    // Build basic blocks at top level (inline `{ ... }` blocks stay intact).
    let (blocks, entry_decls) = ctx.lower_top_level(&ast)?;
    let cfg_code = emit_structured_cfg(&blocks);

    let mut name_hash = super::fatbin::fnv1a_64(body_src.as_bytes())
        ^ super::fatbin::fnv1a_64(params_src.as_bytes()).rotate_left(17)
        ^ super::fatbin::fnv1a_64(name.as_bytes()).rotate_left(33);
    if !post_order.is_empty() {
        name_hash ^= funcs_hash.rotate_left(5);
    }
    if shared_layout.has_dyn {
        name_hash ^= (shared_layout.dyn_offset as u64).rotate_left(41) ^ 0x517cc1b727220a95;
    }
    let msl_name = format!(
        "ptx_{}_{:016x}",
        super::TRANSLATOR_VERSION,
        name_hash
    );
    let mut msl = String::with_capacity(body_src.len() * 2 + helpers_msl.len() + 4096);
    msl.push_str(MSL_PREAMBLE);
    if !helpers_msl.is_empty() {
        msl.push_str(&helpers_msl);
    }
    let _ = writeln!(msl, "// PTX entry: {name}");
    let _ = writeln!(msl, "kernel void {msl_name}(");
    msl.push_str("    constant uchar* _params [[buffer(0)]],\n");
    msl.push_str("    constant CudaObjTable& _objs [[buffer(1)]],\n");
    if uses_dyn_smem_size {
        msl.push_str("    constant uint32_t& _dyn_smem_size [[buffer(2)]],\n");
    }
    if shared_layout.has_dyn {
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
    if uses_dyn_smem_size {
        msl.push_str("    (void)_dyn_smem_size;\n");
    }
    if shared_layout.has_dyn {
        msl.push_str("    (void)_smem;\n");
    } else if shared_layout.static_bytes > 0 {
        let aligned = align_up(shared_layout.static_bytes, 16);
        let _ = writeln!(
            msl,
            "    threadgroup uchar _smem[{aligned}] __attribute__((aligned(16)));"
        );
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
        uses_dynamic_shared: shared_layout.has_dyn,
        uses_dyn_smem_size,
        local_bytes: ctx.local_bytes,
        max_threads,
    })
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

fn extract_call_target<'a>(instr: &'a str) -> Option<&'a str> {
    let (_, body) = split_pred(instr).ok()?;
    let (op, rest) = split_opcode(body).ok()?;
    if op != "call" && !op.starts_with("call.") {
        return None;
    }
    let parts = split_top_level(rest, b',');
    let first = parts.first()?.trim();
    if first.starts_with('(') {
        Some(parts.get(1)?.trim())
    } else {
        Some(first)
    }
}

fn collect_reachable_funcs<'a>(
    stmts: &[Stmt<'a>],
    raw_funcs: &HashMap<String, RawFunc<'a>>,
    parsed: &mut HashMap<String, ParsedFunc<'a>>,
    state: &mut HashMap<String, u8>,
    post_order: &mut Vec<String>,
) -> Result<(), String> {
    let mut callees = Vec::new();
    collect_direct_callees(stmts, &mut callees);
    for target in callees {
        if target.starts_with('%') {
            return Err(format!("indirect PTX call via {target:?} is not supported"));
        }
        match state.get(target).copied().unwrap_or(0) {
            2 => continue,
            1 => {
                return Err(format!(
                    "recursive PTX .func call to {target:?} is not supported in Metal compute"
                ));
            }
            _ => {}
        }
        let Some(rf) = raw_funcs.get(target) else {
            return Err(format!(
                "undefined PTX .func {target:?} (external device-function calls are not supported)"
            ));
        };
        if !parsed.contains_key(target) {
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
        }
        state.insert(target.to_string(), 1);
        let child_ast = parsed[target].ast.clone();
        collect_reachable_funcs(&child_ast, raw_funcs, parsed, state, post_order)?;
        state.insert(target.to_string(), 2);
        post_order.push(target.to_string());
    }
    Ok(())
}

fn collect_direct_callees<'a>(stmts: &[Stmt<'a>], out: &mut Vec<&'a str>) {
    for st in stmts {
        match st {
            Stmt::Instr(s) => {
                if let Some(t) = extract_call_target(s) {
                    if !t.is_empty() && !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
            Stmt::Block(inner) => collect_direct_callees(inner, out),
            _ => {}
        }
    }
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
    kernel_has_shared: bool,
    kernel_uses_dyn_smem_size: bool,
    funcs: &HashMap<String, FuncSig>,
) -> Result<String, String> {
    let mut ctx = EmitCtx::new(
        HashMap::new(),
        shared_map.clone(),
        layout,
        true,
        kernel_has_shared,
        kernel_uses_dyn_smem_size,
        funcs,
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
    let cfg_code = emit_structured_cfg(&blocks);

    let mut out = String::new();
    let _ = writeln!(out, "// PTX func: {}", pf.name);
    let _ = write!(
        out,
        "static inline void {}(\n    constant CudaObjTable& _objs",
        sig.msl_name
    );
    if kernel_has_shared {
        out.push_str(",\n    threadgroup uchar* _smem");
    }
    if kernel_uses_dyn_smem_size {
        out.push_str(",\n    uint32_t _dyn_smem_size");
    }
    out.push_str(",\n    uint3 _tid, uint3 _ntid, uint3 _ctaid, uint3 _nctaid,\n    uint _lane, uint _warp, uint _nwarp");
    out.push_str(&sig_params);
    out.push_str("\n) {\n");
    out.push_str("    (void)_objs; (void)_tid; (void)_ntid; (void)_ctaid; (void)_nctaid; (void)_lane; (void)_warp; (void)_nwarp;\n");
    if kernel_has_shared {
        out.push_str("    (void)_smem;\n");
    }
    if kernel_uses_dyn_smem_size {
        out.push_str("    (void)_dyn_smem_size;\n");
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
    kernel_has_shared: bool,
    kernel_uses_dyn_smem_size: bool,
    funcs: &'f HashMap<String, FuncSig>,
    local: HashMap<String, usize>,
    local_bytes: usize,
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
        kernel_has_shared: bool,
        kernel_uses_dyn_smem_size: bool,
        funcs: &'f HashMap<String, FuncSig>,
    ) -> Self {
        Self {
            params,
            shared,
            static_shared_bytes: layout.static_bytes,
            dyn_shared_offset: layout.dyn_offset,
            has_dyn_shared: layout.has_dyn,
            is_func,
            kernel_has_shared,
            kernel_uses_dyn_smem_size,
            funcs,
            local: HashMap::new(),
            local_bytes: 0,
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
        let _ = writeln!(
            out_decl,
            "{indent}thread uchar {mname}[{aligned}] __attribute__((aligned(16)));"
        );
        self.param_scopes
            .last_mut()
            .unwrap()
            .insert(spec.name, LocalParam { msl_name: mname, size: spec.size });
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
        let toks: Vec<&str> = s.split_whitespace().collect();
        if toks.len() < 3 || toks[0] != ".reg" {
            return Err(format!("bad .reg directive: {s:?}"));
        }
        let mut ti = 1;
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
        let names_part = s[s.find(ty_tok).unwrap() + ty_tok.len()..].trim();
        let is_inline = self.scopes.len() > 1;
        let inline_tag = self.inline_id;
        let mut decl_items = Vec::new();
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
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .insert(pname, RegEntry { msl_name: mname.clone(), kind });
                    decl_items.push(mname);
                }
            } else {
                let mname = sanitize_reg(item, is_inline.then_some(inline_tag));
                self.scopes
                    .last_mut()
                    .unwrap()
                    .insert(item.to_string(), RegEntry { msl_name: mname.clone(), kind });
                decl_items.push(mname);
            }
        }
        for chunk in decl_items.chunks(8) {
            let _ = write!(out_decl, "{indent}{} ", kind.msl_decl());
            for (ci, nm) in chunk.iter().enumerate() {
                if ci > 0 {
                    out_decl.push_str(", ");
                }
                let _ = write!(out_decl, "{nm} = {}", kind.zero_lit());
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

        for st in stmts {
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
                    } else if op == "ret" || op == "exit" || op.starts_with("ret.") {
                        if op == "exit" && self.is_func {
                            return Err("PTX 'exit' inside a .func is not supported".into());
                        }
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
        Ok((blocks, decls))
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
                        let mut code = self.lower_instr(op, rest)?;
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
                ("_spl".into(), RegKind::U64)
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
            return Ok(format!("_spl = {};", cast_val_to_reg(expr, ty, RegKind::U64)));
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
            "abs" | "neg" | "rcp" | "ex2" | "sqrt" | "rsqrt" | "lg2" | "sin" | "cos" => {
                self.lower_unary(base, mods, &args)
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
            "bar" => self.lower_bar(mods),
            "membar" | "fence" => Ok("threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);".into()),
            "shfl" => self.lower_shfl(mods, &args, op),
            "ldmatrix" => self.lower_ldmatrix(mods, &args, op),
            "mma" => self.lower_mma(mods, &args, op),
            "atom" | "red" => self.lower_atom(base, mods, &args, op),
            "tex" => self.lower_tex(mods, &args, op),
            "suld" => self.lower_suld(mods, &args, op),
            "sust" => self.lower_sust(mods, &args, op),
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

    fn lower_cvta(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let ty = last_ty(mods, "cvta")?;
        let sv = self.read_val(arg(args, 1, "cvta")?, ty)?;
        self.write_val(arg(args, 0, "cvta")?, ty, &sv)
    }

    fn lower_cvt(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        // Last two type modifiers are dst_ty, src_ty.
        let mut tys = Vec::new();
        let mut rnd = "";
        let mut sat = false;
        let mut raw_tys = Vec::new();
        for &m in mods {
            if let Some(vt) = ValTy::from_ptx(m) {
                tys.push(vt);
                raw_tys.push(m);
            } else if matches!(m, "rn" | "rz" | "rm" | "rp" | "rni" | "rzi" | "rmi" | "rpi") {
                rnd = m;
            } else if m == "sat" {
                sat = true;
            }
        }
        if tys.len() != 2 {
            return Err(format!("bad cvt modifiers: {mods:?}"));
        }
        let (dst_ty, src_ty) = (tys[0], tys[1]);
        let dst = arg(args, 0, "cvt")?;

        if dst_ty == ValTy::F16x2 && src_ty == ValTy::F32 {
            // PTX ISA: cvt.rn.f16x2.f32 d, a, b -> d.lo = half(b), d.hi = half(a).
            let a = self.read_val(arg(args, 1, "cvt")?, ValTy::F32)?;
            let b = self.read_val(arg(args, 2, "cvt")?, ValTy::F32)?;
            let expr = format!("half2(half({b}), half({a}))");
            return self.write_val(dst, ValTy::F16x2, &expr);
        }

        let sv = self.read_val(arg(args, 1, "cvt")?, src_ty)?;
        let expr = if raw_tys[1] == "f64" && dst_ty == ValTy::F32 {
            format!("ptx_f64_to_f32({sv})")
        } else if src_ty == ValTy::F32 && raw_tys[0] == "f64" {
            format!("ptx_f32_to_f64({sv})")
        } else if src_ty.is_float() && dst_ty.is_float() {
            let rounded = match rnd {
                "rmi" | "rm" => format!("metal::floor(float({sv}))"),
                "rpi" | "rp" => format!("metal::ceil(float({sv}))"),
                "rzi" | "rz" => format!("metal::trunc(float({sv}))"),
                "rni" => format!("metal::rint(float({sv}))"),
                _ => format!("({sv})"),
            };
            let mut conv = format!("{}({rounded})", dst_ty.msl_type());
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
                ValTy::S64 => format!("int64_t({r})"),
                ValTy::U64 => format!("uint64_t(metal::max({r}, 0.0f))"),
                _ => format!("{}({r})", dst_ty.msl_type()),
            }
        } else {
            // Int -> Float or Int -> Int (sign/zero extension follows `src_ty`).
            let mut conv = format!("{}({sv})", dst_ty.msl_type());
            if sat && dst_ty.is_float() {
                conv = format!("metal::saturate({conv})");
            }
            conv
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

    fn lower_call(&mut self, args: &[&str]) -> Result<String, String> {
        if args.is_empty() {
            return Err("malformed PTX call: missing target".into());
        }
        let (ret_raw, callee, arg_raw) = if args[0].starts_with('(') {
            let target = args.get(1).copied().ok_or("malformed PTX call: missing target")?;
            let a = args.get(2).copied().unwrap_or("");
            (args[0], target, a)
        } else {
            let a = args.get(1).copied().unwrap_or("");
            ("", args[0], a)
        };
        if callee.starts_with('%') {
            return Err(format!("indirect PTX call via {callee:?} is not supported"));
        }
        let sig = self
            .funcs
            .get(callee)
            .cloned()
            .ok_or_else(|| format!("undefined PTX .func {callee:?}"))?;

        fn parse_parens(raw: &str) -> Result<Vec<&str>, String> {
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
        let actual_rets = parse_parens(ret_raw)?;
        let actual_args = parse_parens(arg_raw)?;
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
                    // Copy aliased in/out param to preserve PTX call-by-value semantics.
                    let tmp = self.next_tmp("carg");
                    let sz = spec.size.max(1);
                    let _ = write!(
                        out,
                        "thread uchar {tmp}[{aligned}] __attribute__((aligned(16))); for (uint _ci = 0u; _ci < {sz}u; ++_ci) {{ {tmp}[_ci] = {}[_ci]; }} ",
                        lp.msl_name
                    );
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

        let _ = write!(out, "{}(_objs", sig.msl_name);
        if self.kernel_has_shared {
            out.push_str(", _smem");
        }
        if self.kernel_uses_dyn_smem_size {
            out.push_str(", _dyn_smem_size");
        }
        out.push_str(", _tid, _ntid, _ctaid, _nctaid, _lane, _warp, _nwarp");
        for p in &call_ptrs {
            let _ = write!(out, ", {p}");
        }
        out.push_str("); ");
        for w in post_writes {
            out.push_str(&w);
            out.push(' ');
        }
        out.push('}');
        Ok(out)
    }

    fn lower_ld(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let (space, vec_n, volatile, ty) = parse_mem_mods(mods, "ld")?;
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
        let addr_ty = match space {
            MemSpace::Shared => ValTy::U32,
            MemSpace::Global | MemSpace::Local => ValTy::U64,
            MemSpace::Param => unreachable!(),
        };
        let addr = self.parse_mem_addr(addr_op, addr_ty)?;
        let at = self.next_tmp("la");
        let mut out = format!("{} {at} = {addr}; ", addr_ty.msl_type());
        // Load into temporaries first so dst can safely alias the address reg.
        let mut tmps = Vec::with_capacity(vec_n);
        for k in 0..vec_n {
            let vt = self.next_tmp("lv");
            let off = k * esz;
            let load_expr = match space {
                MemSpace::Global => format!("*(device const {mt}*)(uintptr_t)({at} + {off}ull)"),
                MemSpace::Shared if volatile => {
                    format!("*(volatile threadgroup {mt}*)(_smem + ({at} + {off}u))")
                }
                MemSpace::Shared => format!("*(threadgroup const {mt}*)(_smem + ({at} + {off}u))"),
                MemSpace::Local => format!("*(thread const {mt}*)(_lmem + (uint32_t({at}) + {off}u))"),
                MemSpace::Param => unreachable!(),
            };
            let _ = write!(out, "{mt} {vt} = {load_expr}; ");
            tmps.push(vt);
        }
        for (d, vt) in dsts.into_iter().zip(tmps) {
            out.push_str(&self.write_val(d, ty, &vt)?);
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_st(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let (space, vec_n, volatile, ty) = parse_mem_mods(mods, "st")?;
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
        let addr_ty = match space {
            MemSpace::Shared => ValTy::U32,
            MemSpace::Global | MemSpace::Local => ValTy::U64,
            MemSpace::Param => unreachable!(),
        };
        let addr = self.parse_mem_addr(addr_op, addr_ty)?;
        let at = self.next_tmp("sa");
        let mut out = format!("{} {at} = {addr}; ", addr_ty.msl_type());
        for (k, s) in srcs.into_iter().enumerate() {
            let sv = self.read_val(s, ty)?;
            let off = k * esz;
            match space {
                MemSpace::Global => {
                    let _ = write!(out, "*(device {mt}*)(uintptr_t)({at} + {off}ull) = {sv}; ");
                }
                MemSpace::Shared if volatile => {
                    let _ = write!(out, "*(volatile threadgroup {mt}*)(_smem + ({at} + {off}u)) = {sv}; ");
                }
                MemSpace::Shared => {
                    let _ = write!(out, "*(threadgroup {mt}*)(_smem + ({at} + {off}u)) = {sv}; ");
                }
                MemSpace::Local => {
                    let _ = write!(out, "*(thread {mt}*)(_lmem + (uint32_t({at}) + {off}u)) = {sv}; ");
                }
                MemSpace::Param => unreachable!(),
            }
        }
        Ok(out)
    }

    fn lower_arith(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let ty = last_ty(mods, base)?;
        let sat = mods.contains(&"sat");
        let is_wide = mods.contains(&"wide");
        let is_hi = mods.contains(&"hi");
        let dst = arg(args, 0, base)?;

        if (base == "mul" || base == "mad") && is_wide {
            let (out_ty, cast_fn) = match ty {
                ValTy::S16 => (ValTy::S32, "int32_t"),
                ValTy::U16 => (ValTy::U32, "uint32_t"),
                ValTy::S32 => (ValTy::S64, "int64_t"),
                ValTy::U32 => (ValTy::U64, "uint64_t"),
                _ => return Err(format!("unsupported {base}.wide type {ty:?}")),
            };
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

        let a = self.read_val(arg(args, 1, base)?, ty)?;
        let b = self.read_val(arg(args, 2, base)?, ty)?;
        let mut expr = match base {
            "add" => {
                if ty.is_float() {
                    format!("(({a}) + ({b}))")
                } else {
                    wrapping_bin("+", &a, &b, ty)
                }
            }
            "sub" => {
                if ty.is_float() {
                    format!("(({a}) - ({b}))")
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
                if ty.is_float() {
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
                wrapping_bin("+", &hi, &c, ty)
            }
            "mad" | "fma" => {
                let c = self.read_val(arg(args, 3, base)?, ty)?;
                if ty.is_float() {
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
        if sat && ty.is_float() {
            expr = format!("metal::saturate({expr})");
        }
        self.write_val(dst, ty, &expr)
    }

    fn lower_unary(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
        let ty = last_ty(mods, base)?;
        let sat = mods.contains(&"sat");
        let a = self.read_val(arg(args, 1, base)?, ty)?;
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
            _ => unreachable!(),
        };
        if sat && ty.is_float() {
            expr = format!("metal::saturate({expr})");
        }
        self.write_val(arg(args, 0, base)?, ty, &expr)
    }

    fn lower_bitbin(&mut self, base: &str, mods: &[&str], args: &[&str]) -> Result<String, String> {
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

    fn lower_bfi(&mut self, mods: &[&str], args: &[&str]) -> Result<String, String> {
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
        let cmp = mods.first().copied().ok_or_else(|| format!("missing cmp in {op}"))?;
        let bool_op = mods
            .iter()
            .copied()
            .find(|m| matches!(*m, "and" | "or" | "xor"));
        let a = self.read_val(arg(args, 1, op)?, ty)?;
        let b = self.read_val(arg(args, 2, op)?, ty)?;
        let mut cond = emit_cmp(cmp, &a, &b, ty, op)?;
        if let Some(bo) = bool_op {
            let c = self.eval_pred(arg(args, 3, op)?)?;
            cond = match bo {
                "and" => format!("(({cond}) && ({c}))"),
                "or" => format!("(({cond}) || ({c}))"),
                "xor" => format!("(({cond}) != ({c}))"),
                _ => unreachable!(),
            };
        }
        let dst = arg(args, 0, op)?;
        if let Some((p, q)) = dst.split_once('|') {
            let t = self.next_tmp("sp");
            let mut out = format!("bool {t} = {cond}; ");
            out.push_str(&self.write_val(p, ValTy::Pred, &t)?);
            out.push(' ');
            out.push_str(&self.write_val(q, ValTy::Pred, &format!("!{t}"))?);
            Ok(out)
        } else {
            self.write_val(dst, ValTy::Pred, &cond)
        }
    }

    fn lower_set(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let cmp = mods.first().copied().ok_or_else(|| format!("missing cmp in {op}"))?;
        let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys.len() != 2 {
            return Err(format!("unsupported set modifiers in {op}"));
        }
        let (dst_ty, src_ty) = (tys[0], tys[1]);
        let a = self.read_val(arg(args, 1, op)?, src_ty)?;
        let b = self.read_val(arg(args, 2, op)?, src_ty)?;
        if dst_ty == ValTy::F16x2 && src_ty == ValTy::F16x2 {
            let ta = self.next_tmp("sa");
            let tb = self.next_tmp("sb");
            let cx = emit_cmp(cmp, &format!("{ta}.x"), &format!("{tb}.x"), ValTy::F16, op)?;
            let cy = emit_cmp(cmp, &format!("{ta}.y"), &format!("{tb}.y"), ValTy::F16, op)?;
            let mut out = format!("half2 {ta} = {a}; half2 {tb} = {b}; ");
            out.push_str(&self.write_val(
                arg(args, 0, op)?,
                ValTy::F16x2,
                &format!("half2(({cx}) ? half(1.0h) : half(0.0h), ({cy}) ? half(1.0h) : half(0.0h))"),
            )?);
            return Ok(out);
        }
        let c = emit_cmp(cmp, &a, &b, src_ty, op)?;
        let expr = if dst_ty.is_float() {
            format!("(({c}) ? {}(1.0f) : {}(0.0f))", dst_ty.msl_type(), dst_ty.msl_type())
        } else {
            format!("(({c}) ? {}(-1) : {}(0))", dst_ty.msl_type(), dst_ty.msl_type())
        };
        self.write_val(arg(args, 0, op)?, dst_ty, &expr)
    }

    fn lower_bar(&self, mods: &[&str]) -> Result<String, String> {
        if mods.contains(&"warp") {
            Ok("simdgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);".into())
        } else {
            Ok("threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);".into())
        }
    }

    fn lower_shfl(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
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

    fn lower_mma(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let is_k16 = mods.contains(&"m16n8k16");
        let is_k8 = mods.contains(&"m16n8k8");
        if (!is_k16 && !is_k8)
            || !mods.contains(&"row")
            || !mods.contains(&"col")
        {
            return Err(format!("unsupported mma form: {op}"));
        }
        // Check last 4 type tokens: .f16.f16.f16.f16 or .f32.f16.f16.f32
        let tys: Vec<ValTy> = mods.iter().filter_map(|m| ValTy::from_ptx(m)).collect();
        if tys != [ValTy::F16, ValTy::F16, ValTy::F16, ValTy::F16] {
            return Err(format!("unsupported mma types {tys:?} in {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let as_ = parse_vec_operands(arg(args, 1, op)?)?;
        let bs = parse_vec_operands(arg(args, 2, op)?)?;
        let cs = parse_vec_operands(arg(args, 3, op)?)?;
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
        let is_red = base == "red";
        let (dst, addr_i, val_i) = if is_red { (None, 0, 1) } else { (Some(arg(args, 0, op)?), 1, 2) };
        let ty = last_ty(mods, op)?;
        let addr = self.parse_mem_addr(arg(args, addr_i, op)?, ValTy::U64)?;
        let val = self.read_val(arg(args, val_i, op)?, ty)?;
        let is_shared = mods.contains(&"shared");
        if is_shared {
            return Err(format!("shared atomic {op} not yet implemented"));
        }
        if mods.contains(&"min") && (ty == ValTy::S64 || ty == ValTy::U64) {
            let mut out = format!(
                "metal::atomic_min_explicit((device metal::atomic_ulong*)(uintptr_t)({addr}), as_type<uint64_t>({val}), metal::memory_order_relaxed); "
            );
            if let Some(d) = dst {
                out.push_str(&self.write_val(d, ty, "0")?);
            }
            return Ok(out);
        }
        if mods.contains(&"max") && (ty == ValTy::S64 || ty == ValTy::U64) {
            let mut out = format!(
                "metal::atomic_max_explicit((device metal::atomic_ulong*)(uintptr_t)({addr}), as_type<uint64_t>({val}), metal::memory_order_relaxed); "
            );
            if let Some(d) = dst {
                out.push_str(&self.write_val(d, ty, "0")?);
            }
            return Ok(out);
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
        let call = format!("metal::{fn_name}((device {aty}*)(uintptr_t)({addr}), {val}, metal::memory_order_relaxed)");
        match dst {
            Some(d) => self.write_val(d, ty, &call),
            None => Ok(format!("(void){call};")),
        }
    }

    fn lower_tex(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        let is_level = mods.contains(&"level");
        let is_base = mods.contains(&"base");
        if !mods.contains(&"2d") || !mods.contains(&"v4") {
            return Err(format!("unsupported tex form {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 1, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        let h = self.read_val(handle_op, ValTy::U64)?;
        let is_s32_coord = mods.last().copied() == Some("s32");
        let tv = self.next_tmp("tx");
        let mut out = if is_level && !is_s32_coord {
            let u = self.read_val(coords[0], ValTy::F32)?;
            let v = self.read_val(coords[1], ValTy::F32)?;
            let lod = self.read_val(arg(args, 2, op)?, ValTy::F32)?;
            format!("float4 {tv} = ptx_tex_level_2d(_objs, {h}, {u}, {v}, {lod}); ")
        } else if is_base && is_s32_coord {
            let x = self.read_val(coords[0], ValTy::S32)?;
            let y = self.read_val(coords[1], ValTy::S32)?;
            format!("float4 {tv} = ptx_tex_base_2d(_objs, {h}, {x}, {y}); ")
        } else if !is_s32_coord {
            let u = self.read_val(coords[0], ValTy::F32)?;
            let v = self.read_val(coords[1], ValTy::F32)?;
            format!("float4 {tv} = ptx_tex_level_2d(_objs, {h}, {u}, {v}, 0.0f); ")
        } else {
            return Err(format!("unsupported tex modifier combo {op}"));
        };
        for (k, d) in ds.iter().enumerate() {
            let c = ["x", "y", "z", "w"][k];
            out.push_str(&self.write_val(d, ValTy::F32, &format!("{tv}.{c}"))?);
            out.push(' ');
        }
        Ok(out)
    }

    fn lower_suld(&mut self, mods: &[&str], args: &[&str], op: &str) -> Result<String, String> {
        if !mods.contains(&"2d") || !mods.contains(&"v4") {
            return Err(format!("unsupported suld form {op}"));
        }
        let ds = parse_vec_operands(arg(args, 0, op)?)?;
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 1, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        let h = self.read_val(handle_op, ValTy::U64)?;
        let bx = self.read_val(coords[0], ValTy::S32)?;
        let y = self.read_val(coords[1], ValTy::S32)?;
        let tv = self.next_tmp("sl");
        let is_byte = mods.contains(&"b");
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
        if !mods.contains(&"2d") || !mods.contains(&"v4") {
            return Err(format!("unsupported sust form {op}"));
        }
        let (handle_op, coord_op) = split_tex_bracket(arg(args, 0, op)?)?;
        let coords = parse_vec_operands(coord_op)?;
        let vs = parse_vec_operands(arg(args, 1, op)?)?;
        let h = self.read_val(handle_op, ValTy::U64)?;
        let x = self.read_val(coords[0], ValTy::S32)?;
        let y = self.read_val(coords[1], ValTy::S32)?;
        let is_byte = mods.contains(&"b");
        let px = if is_byte { format!("(({x}) >> 4)") } else { x };
        let r = self.read_val(vs[0], ValTy::F32)?;
        let g = self.read_val(vs[1], ValTy::F32)?;
        let b = self.read_val(vs[2], ValTy::F32)?;
        let a = self.read_val(vs[3], ValTy::F32)?;
        Ok(format!("ptx_sust_2d(_objs, {h}, {px}, {y}, float4({r}, {g}, {b}, {a}));"))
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
}

fn parse_mem_mods(mods: &[&str], op: &str) -> Result<(MemSpace, usize, bool, ValTy), String> {
    let mut space = MemSpace::Global;
    let mut vec_n = 1usize;
    let mut volatile = false;
    let mut ty = None;
    for &m in mods {
        match m {
            "global" => space = MemSpace::Global,
            "shared" => space = MemSpace::Shared,
            "local" => space = MemSpace::Local,
            "param" => space = MemSpace::Param,
            "volatile" => volatile = true,
            "v2" => vec_n = 2,
            "v4" => vec_n = 4,
            "ca" | "cg" | "cs" | "lu" | "cv" | "wb" | "wt" | "nc" | "weak" | "relaxed" | "L1::no_allocate" => {}
            _ => {
                if let Some(vt) = ValTy::from_ptx(m) {
                    ty = Some(vt);
                }
            }
        }
    }
    let ty = ty.ok_or_else(|| format!("missing memory type in {op}.{mods:?}"))?;
    Ok((space, vec_n, volatile, ty))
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

    out.push_str("    int _bb = 0;\n");
    emit_range(&rpo, &loops, 0, n - 1, None, 1, &mut out);
    out
}

fn emit_range(
    rpo: &[BasicBlock],
    loops: &BTreeMap<usize, usize>,
    lo: usize,
    hi: usize,
    skip_loop_at: Option<usize>,
    depth: usize,
    out: &mut String,
) {
    let ind = "    ".repeat(depth);
    let mut i = lo;
    while i <= hi {
        if skip_loop_at != Some(i) {
            if let Some(&end) = loops.get(&i) {
                if end <= hi {
                    let _ = writeln!(out, "{ind}while (_bb >= {i} && _bb <= {end}) {{");
                    emit_range(rpo, loops, i, end, Some(i), depth + 1, out);
                    let _ = writeln!(out, "{ind}}}");
                    i = end + 1;
                    continue;
                }
            }
        }
        let b = &rpo[i];
        let _ = writeln!(out, "{ind}if (_bb == {i}) {{");
        let ind2 = "    ".repeat(depth + 1);
        for st in &b.stmts {
            let _ = writeln!(out, "{ind2}{st}");
        }
        match &b.term {
            Term::Fallthrough(v) | Term::Branch(v) => {
                let _ = writeln!(out, "{ind2}_bb = {v};");
            }
            Term::CondBranch { cond, target, fall } => {
                let _ = writeln!(out, "{ind2}_bb = ({cond}) ? {target} : {fall};");
            }
            Term::CondReturn { cond, fall } => {
                let _ = writeln!(out, "{ind2}_bb = ({cond}) ? -1 : {fall};");
            }
            Term::Return => {
                let _ = writeln!(out, "{ind2}_bb = -1;");
            }
        }
        let _ = writeln!(out, "{ind}}}");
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
    sampler smp;
    uint32_t valid;
    uint32_t pad;
};

struct CudaSurfSlot {
    texture2d<float, access::read_write> rw;
    uint32_t valid;
    uint32_t pad;
};

struct CudaObjTable {
    device const CudaTexSlot* tex;
    device const CudaSurfSlot* surf;
    uint32_t tex_cap;
    uint32_t surf_cap;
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
    if (x >= 2147483520.0f) return 2147483647;
    return int32_t(x);
}

static inline uint32_t ptx_f2i_u32(float x) {
    if (metal::isnan(x) || x <= 0.0f) return 0u;
    if (x >= 4294967040.0f) return 0xffffffffu;
    return uint32_t(x);
}

static inline float ptx_f64_to_f32(uint64_t bits) {
    uint32_t sign = uint32_t((bits >> 32u) & 0x80000000ull);
    int32_t exp = int32_t((bits >> 52u) & 0x7ffull);
    uint64_t frac = bits & 0x000fffffffffffffull;
    if (exp == 0) return as_type<float>(sign);
    if (exp == 0x7ff) return as_type<float>(sign | 0x7f800000u | (frac ? 0x00400000u : 0u));
    int32_t fexp = exp - 1023 + 127;
    if (fexp >= 255) return as_type<float>(sign | 0x7f800000u);
    if (fexp <= 0) {
        if (fexp < -23) return as_type<float>(sign);
        uint64_t m = frac | 0x0010000000000000ull;
        uint32_t shift = uint32_t(30 - fexp);
        return as_type<float>(sign | uint32_t(m >> shift));
    }
    uint32_t mant = uint32_t(frac >> 29u);
    return as_type<float>(sign | (uint32_t(fexp) << 23u) | mant);
}

static inline uint64_t ptx_f32_to_f64(float x) {
    uint32_t bits = as_type<uint32_t>(x);
    uint64_t sign = uint64_t(bits & 0x80000000u) << 32u;
    uint32_t exp = (bits >> 23u) & 0xffu;
    uint32_t frac = bits & 0x007fffffu;
    if (exp == 0u && frac == 0u) return sign;
    if (exp == 0xffu) return sign | 0x7ff0000000000000ull | (uint64_t(frac) << 29u);
    if (exp == 0u) {
        uint32_t lz = metal::clz(frac) - 9u;
        uint64_t dexp = uint64_t(1023 - 127 - int32_t(lz));
        uint64_t dfrac = uint64_t((frac << (lz + 1u)) & 0x007fffffu) << 29u;
        return sign | (dexp << 52u) | dfrac;
    }
    return sign | (uint64_t(exp + 1023u - 127u) << 52u) | (uint64_t(frac) << 29u);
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

static inline uint32_t ptx_sg_to_row(metal::simdgroup_half8x8 m, uint to_ptx) {
    half2 h = half2(m.thread_elements()[0], m.thread_elements()[1]);
    return simd_shuffle(as_type<uint32_t>(h), to_ptx);
}

static inline uint2 ptx_mma_m16n8k16_f16(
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
    metal::simdgroup_half8x8 md0 = ptx_sg_from_row(c0, from_ptx);
    metal::simdgroup_half8x8 md1 = ptx_sg_from_row(c1, from_ptx);
    metal::simdgroup_multiply_accumulate(md0, ma0, mb0, md0);
    metal::simdgroup_multiply_accumulate(md0, ma2, mb1, md0);
    metal::simdgroup_multiply_accumulate(md1, ma1, mb0, md1);
    metal::simdgroup_multiply_accumulate(md1, ma3, mb1, md1);
    return uint2(ptx_sg_to_row(md0, to_ptx), ptx_sg_to_row(md1, to_ptx));
}

static inline uint2 ptx_mma_m16n8k8_f16(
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
    metal::simdgroup_half8x8 md0 = ptx_sg_from_row(c0, from_ptx);
    metal::simdgroup_half8x8 md1 = ptx_sg_from_row(c1, from_ptx);
    metal::simdgroup_multiply_accumulate(md0, ma0, mb0, md0);
    metal::simdgroup_multiply_accumulate(md1, ma1, mb0, md1);
    return uint2(ptx_sg_to_row(md0, to_ptx), ptx_sg_to_row(md1, to_ptx));
}

static inline float4 ptx_tex_base_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return float4(0.0f);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return float4(0.0f);
    int32_t w = int32_t(s.tex.get_width());
    int32_t hh = int32_t(s.tex.get_height());
    if (w <= 0 || hh <= 0) return float4(0.0f);
    uint2 c = uint2(metal::clamp(x, 0, w - 1), metal::clamp(y, 0, hh - 1));
    return s.tex.read(c, 0);
}

static inline float4 ptx_tex_level_2d(constant CudaObjTable& objs, uint64_t h, float u, float v, float lod) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.tex_cap) return float4(0.0f);
    device const CudaTexSlot& s = objs.tex[idx];
    if (s.valid == 0u) return float4(0.0f);
    return s.tex.sample(s.smp, float2(u, v), level(lod));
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

static inline void ptx_sust_2d(constant CudaObjTable& objs, uint64_t h, int32_t x, int32_t y, float4 val) {
    uint32_t idx = uint32_t(h);
    if (idx == 0u || idx >= objs.surf_cap) return;
    device const CudaSurfSlot& s = objs.surf[idx];
    if (s.valid == 0u) return;
    uint32_t w = s.rw.get_width();
    uint32_t hh = s.rw.get_height();
    if (x < 0 || y < 0 || uint32_t(x) >= w || uint32_t(y) >= hh) return;
    s.rw.write(val, uint2(x, y));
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
