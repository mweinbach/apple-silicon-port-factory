//! Checked GPU descriptor selection. Finite table directories can also
//! use an ordinary root with full admission. Direct heap directories are
//! mandatory. Never use CPU selector data.
use super::{
    bindings::Plan,
    indexed_raw::{self, vote},
    invalid,
    ir::{Inst, Op, Shader},
    Binding, ResourceAccess, ResourceKind as Kind, Result, SamplerLod,
};
use crate::{DescriptorRangeType as Class, RootSignature, ShaderStage};
use std::fmt::Write;

pub mod draw;
pub mod heap;
pub(super) use vote::Vote;

/// At the table pointer offset. No aligned D3D table can have this value.
pub const MARKER: u64 = 3;
pub const STARTED: u32 = 1;
pub const FAILED: u32 = 2;

/// Bits for packed views and compatible explicit nulls. A slot absent
/// from both masks must fault on use.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Page {
    pub mask: u32,
    pub first: u32,
    pub nulls: u32,
}

/// One record per directory, raw first if present. Each has its own
/// completion report. The single-record raw layout is unchanged.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Dispatch {
    /// MARKER at a table pointer, or the exact nonzero heap length for
    /// a mandatory heap directory at argument byte zero.
    pub marker: u64,
    pub root: u64,
    pub pages: u64,
    pub views: u64,
    pub report: u64,
}

fn dynamic_read(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && a.read
        && !a.write
        && !a.atomic
        && !a.comparison
        && !a.zero_bias
        && a.sampler_lod == SamplerLod::Unknown
        && a.instruction_clamp.is_none()
        && a.index_value.is_some()
        && a.root_index.is_none()
}

fn candidate(a: &ResourceAccess) -> bool {
    dynamic_read(a)
        && matches!(a.binding, Binding::Table { offset, .. } if offset % 8 == 0)
        && a.count
            .is_some_and(|n| n != 0 && a.register.checked_add(n - 1).is_some())
        && a.descriptor_range(u32::MAX).is_ok()
        && match a.kind {
            Kind::Raw => !a.sampled && !a.texel_load,
            Kind::Texture2d { component: 4 | 5 } => !a.sampled,
            Kind::Texture2d {
                component: 9 | 13 | 14,
            } => true,
            _ => false,
        }
}

fn ordinary(a: &ResourceAccess) -> bool {
    !matches!(
        a.kind,
        Kind::AccelerationStructure | Kind::TypedBuffer { .. }
    ) && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && a.mip_guard.is_none()
        && a.inactive.is_none()
}

// Multiple texture selectors can start at different registers of the
// same declaration. A common end in both coordinate systems proves the
// same rebasing and makes the widest row cover every other row. Each
// executed operation still checks its own lower and upper bounds.
fn same_directory(a: &ResourceAccess, b: &ResourceAccess) -> bool {
    let (
        Binding::Table {
            offset: x,
            index: i,
        },
        Binding::Table {
            offset: y,
            index: j,
        },
    ) = (a.binding, b.binding)
    else {
        return false;
    };
    let (n, m) = (u64::from(a.count.unwrap()), u64::from(b.count.unwrap()));
    (a.space, a.kind, a.flags, x) == (b.space, b.kind, b.flags, y)
        && u64::from(a.register) + n == u64::from(b.register) + m
        && u64::from(i) + n == u64::from(j) + m
        && (a.kind != Kind::Raw || n == m)
}

/// Check the common directory shape. The enclosing entry must separately
/// prove its stage, argument layout and reporting contract.
pub fn contract(rows: &[ResourceAccess]) -> Result<Option<&ResourceAccess>> {
    if let Some(first) = rows.iter().find(|a| a.guarded_heap()) {
        heap::check(rows)?;
        return Ok(Some(first));
    }
    let mut raw = None;
    let mut texture = None;
    let stage = rows.iter().find_map(|a| a.indexed_draw);
    if rows
        .iter()
        .any(|a| a.indexed_draw.is_some() && !a.guarded_index())
    {
        return Err(invalid("draw directory without a guarded selection"));
    }
    for a in rows.iter().filter(|a| a.guarded_index()) {
        if !candidate(a)
            || a.indexed_draw != stage
            || a.guarded_raw != (a.kind == Kind::Raw)
            || a.guarded_texture == a.guarded_raw
        {
            return Err(invalid("invalid indexed SRV selection"));
        }
        let dst = if a.guarded_raw {
            &mut raw
        } else {
            &mut texture
        };
        if !same_directory(a, dst.get_or_insert(a)) {
            return Err(invalid("inconsistent indexed SRV directory"));
        }
    }
    let first = raw.or(texture);
    if first.is_some() && !rows.iter().all(ordinary) {
        return Err(invalid("incompatible indexed arguments"));
    }
    Ok(first)
}

/// The wire reader and the live recorder must agree on the entry ABI.
pub fn check_entry(
    stage: ShaderStage,
    info: &crate::StageInfo,
    rows: &[ResourceAccess],
) -> Result<()> {
    let Some(first) = contract(rows)? else {
        return Ok(());
    };
    match first.indexed_draw {
        Some(s) if s == stage => draw::check(stage, info, rows),
        None if stage == ShaderStage::Compute
            && matches!(info, crate::StageInfo::Compute { .. }) =>
        {
            Ok(())
        }
        _ => Err(invalid("indexed SRV guard does not match the shader stage")),
    }
}

/// The widest checked texture row. Its interval covers every marked
/// selection. For a direct heap this stays unbounded until submission.
/// Combine the access modes for final view validation.
pub fn texture_range(rows: &[ResourceAccess]) -> Result<Option<ResourceAccess>> {
    contract(rows)?;
    let textures = rows.iter().filter(|a| a.guarded_texture);
    let Some(mut range) = textures.clone().min_by_key(|a| a.register).cloned() else {
        return Ok(None);
    };
    for a in textures {
        range.sampled |= a.sampled;
        range.texel_load |= a.texel_load;
        range.nonuniform |= a.nonuniform;
    }
    Ok(Some(range))
}

/// Reconstruct all original compute consumers, including independent
/// ordinary accesses to the same slots. This needs neither an optimizer
/// nor a Metal compiler. Capture callers must also check the compiled
/// plan, whose live consumers and SSA numbers may differ.
pub fn source(dxil: &[u8], root: &RootSignature) -> Result<Vec<ResourceAccess>> {
    compute_access(dxil, root, None)
}

/// Check a reduced reader list against the ordinary compute pipeline's
/// verified SSA passes. This is for replay after checking the original
/// consumers with [source]. It emits no MSL and needs no compiler tools.
pub fn matches_optimized_access(
    dxil: &[u8],
    root: &RootSignature,
    rows: &[ResourceAccess],
) -> Result<bool> {
    let mut source = compute_access(dxil, root, Some(super::Passes::default()))?;
    Ok(super::packed_filter::match_consumers(&mut source, rows))
}

fn compute_access(
    dxil: &[u8],
    root: &RootSignature,
    passes: Option<super::Passes>,
) -> Result<Vec<ResourceAccess>> {
    let (c, profile, _, _, module) = super::checked_module(dxil, Some(ShaderStage::Compute))?;
    let mut ir = super::decode::import(&module, &c, profile)?;
    let mut plan = super::verify::prepare(&mut ir, Some(root))?;
    super::link_access(&mut ir, Some(root), &mut plan, passes)?;
    super::compute_guards(&ir, &mut plan);
    Ok(plan.access)
}

fn supported_use(raw: bool, i: &Inst, fragment: bool) -> bool {
    match i.op {
        Op::Dx {
            opcode: 68 | 139, ..
        } => raw,
        Op::Dx {
            opcode: 62 | 63 | 66 | 72,
            ..
        } => !raw,
        Op::Dx {
            opcode: 60 | 61, ..
        } => !raw && fragment,
        _ => false,
    }
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    derive_inner(ir, plan, false);
}

pub(super) fn derive_heap_only(ir: &Shader, plan: &mut Plan) {
    derive_inner(ir, plan, true);
}

fn derive_inner(ir: &Shader, plan: &mut Plan, heap_only: bool) {
    let heap = plan.access.iter().any(heap::candidate);
    if (!heap
        && (heap_only || !plan.access.iter().any(candidate) || !plan.access.iter().all(ordinary)))
        || !vote::supported(ir, plan)
        || ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
            matches!(
                i.op,
                Op::Dx {
                    opcode: 80 | 122 | 123 | 222 | 244..=246,
                    ..
                }
            )
        })
    {
        return;
    }
    if heap {
        heap::derive(ir, plan);
    } else {
        mark(ir, plan, false);
    }
}

// Never grant the private ABI to a handle with even one unchecked
// consumer. This is the same predicate used at emission below.
fn checked_uses(
    ir: &Shader,
    plan: &Plan,
    selected: impl Fn(&ResourceAccess) -> bool,
    raw: bool,
    fragment: bool,
) -> bool {
    ir.blocks.iter().flat_map(|b| &b.code).all(|i| {
        i.args.iter().enumerate().all(|(n, v)| {
            !plan
                .handles
                .get(v)
                .is_some_and(|&row| selected(&plan.access[row]))
                || n == 0 && supported_use(raw, i, fragment)
        })
    })
}

fn mark(ir: &Shader, plan: &mut Plan, fragment: bool) {
    for raw in [true, false] {
        let Some(first) = plan
            .access
            .iter()
            .filter(|a| (a.kind == Kind::Raw) == raw && candidate(a))
            .max_by_key(|a| a.count)
            .cloned()
        else {
            continue;
        };
        let selected = |a: &ResourceAccess| candidate(a) && same_directory(a, &first);
        if !checked_uses(ir, plan, selected, raw, fragment) {
            continue;
        }
        for a in &mut plan.access {
            if selected(a) {
                a.guarded_raw = raw;
                a.guarded_texture = !raw;
            }
        }
    }
}

pub(super) fn declaration(
    s: &mut String,
    ir: &Shader,
    raw: bool,
    grouped: bool,
    no_faults: bool,
) {
    // Keep the first-fault atomic arbitration out of the hot paths.
    let qualifier = if grouped {
        "static __attribute__((noinline))"
    } else {
        "inline"
    };
    if !no_faults && Vote::for_shader(ir) == Some(Vote::Group) {
        s.push_str(vote::GROUP_ANY);
    }
    writeln!(s, "struct PFIndexedPage {{ uint mask; uint first; uint nulls; }};
struct PFIndexedDispatch {{
    ulong marker;
    constant uint* original;
    constant PFIndexedPage* pages;
    constant ulong* views;
    device atomic_uint* report;
}};
static_assert(sizeof(PFIndexedPage) == {} && sizeof(PFIndexedDispatch) == {}, \"indexed ABI\");",
        size_of::<Page>(), size_of::<Dispatch>()
    ).unwrap();
    if no_faults {
        s.push_str("constant ulong pf_null_slot[3] = {0ul, 0ul, 0ul};\n");
    } else {
        writeln!(s, "{qualifier} void pf_indexed_fault(constant PFIndexedDispatch* d, uint reg) {{
    if (d == nullptr) return;
    uint old = atomic_fetch_or_explicit(d->report, {FAILED}u, memory_order_relaxed);
    if ((old & {FAILED}u) == 0u)
        atomic_store_explicit(d->report + 1, reg, memory_order_relaxed);
}}").unwrap();
    }
    writeln!(s, "inline bool pf_indexed_slot(constant PFIndexedDispatch* d, uint i, thread uint& slot, thread bool& empty) {{
    PFIndexedPage page = d->pages[i >> 5];
    uint bit = 1u << (i & 31u);
    empty = (page.nulls & bit) != 0u;
    slot = page.first + popcount(page.mask & (bit - 1u));
    return empty || (page.mask & bit) != 0u;
}}").unwrap();
    if raw {
        indexed_raw::declaration(s);
    }
}

pub(super) fn prologue(
    s: &mut String,
    ir: &Shader,
    first: &ResourceAccess,
    rows: &[ResourceAccess],
) -> Result<()> {
    if Vote::for_shader(ir) == Some(Vote::Group) {
        s.push_str("  threadgroup atomic_uint pf_vote;\n");
    }
    if first.guarded_heap() {
        heap::prologue(s);
        return Ok(());
    }
    let Binding::Table { offset, .. } = first.binding else {
        unreachable!()
    };
    let texture = texture_range(rows)?;
    let mixed = first.guarded_raw && texture.is_some();
    writeln!(
        s,
        "  constant uint* root = pf_arguments;
  constant uint* tag = pf_arguments + {};
  constant PFIndexedDispatch* pf_indexed = nullptr;
  if (*reinterpret_cast<constant ulong*>(tag) == {MARKER}ul) {{
    pf_indexed = reinterpret_cast<constant PFIndexedDispatch*>(tag);
    root = pf_indexed->original;
    if (all(tid == uint3(0)))
      atomic_fetch_or_explicit(pf_indexed->report, {STARTED}u, memory_order_relaxed);
  }}",
        offset / 4
    )
    .unwrap();
    if first.guarded_raw {
        s.push_str("  PFRawView pf_selected;\n");
    }
    if let Some(a) = texture {
        let reg = a.register;
        let arg = if mixed {
            "pf_indexed == nullptr ? nullptr : pf_indexed + 1"
        } else {
            "pf_indexed"
        };
        writeln!(
            s,
            "  constant PFIndexedDispatch* pf_textures = {arg};
  const uint pf_texture_base = {reg}u;
  constant ulong* pf_texture_slot;"
        )
        .unwrap();
        if mixed {
            writeln!(
                s,
                "  if (pf_textures != nullptr && all(tid == uint3(0)))
    atomic_fetch_or_explicit(pf_textures->report, {STARTED}u, memory_order_relaxed);"
            )
            .unwrap();
        }
    }
    Ok(())
}

pub(super) fn selection<'a>(plan: &'a Plan, i: &Inst) -> Option<&'a ResourceAccess> {
    let a = &plan.access[*plan.handles.get(i.args.first()?)?];
    (a.guarded_index()
        && supported_use(
            a.guarded_raw,
            i,
            plan.indexed_draw() == Some(ShaderStage::Fragment),
        ))
    .then_some(a)
}

pub(super) fn select(s: &mut String, a: &ResourceAccess, vote: Option<Vote>) -> Result<()> {
    let v = a.index_value.unwrap();
    let active = if vote.is_some() { "if (pf_live) " } else { "" };
    let stop = vote.map_or_else(|| "denied".into(), |v| v.any("denied"));
    let arg = if a.guarded_raw {
        "pf_indexed"
    } else {
        "pf_textures"
    };
    writeln!(
        s,
        "  {{
  bool denied = false;
  {active}{{"
    )
    .unwrap();
    lookup(s, a)?;
    writeln!(
        s,
        "    if (denied) pf_indexed_fault({arg}, v{v});
  }}
  if ({stop}) return;
  }}"
    )
    .unwrap();
    Ok(())
}

// The caller supplies the original absolute register (or the exact elected
// register for a widened lookup). Never form a typed pointer on rejection.
fn lookup(s: &mut String, a: &ResourceAccess) -> Result<()> {
    let v = a.index_value.unwrap();
    if a.guarded_heap() {
        heap::lookup(s, v);
        return Ok(());
    }
    let base = a.register;
    let count = a.count.unwrap();
    writeln!(
        s,
        "    uint relative = v{v} - {base}u;
    if (v{v} < {base}u || relative >= {count}u) {{
      denied = true;"
    )
    .unwrap();
    if a.guarded_raw {
        indexed_raw::select(s, a)?;
    } else {
        // Index zero of the packed texture records is a real all-zero
        // descriptor. Only a proven, explicitly written null can select it.
        let slot = super::arrays::table(a, &super::texture::descriptor_type(a, false)?)?;
        writeln!(
            s,
            "    }} else if (pf_textures != nullptr && pf_textures->pages != nullptr) {{
      uint slot;
      bool empty;
      denied = !pf_indexed_slot(pf_textures, v{v} - pf_texture_base, slot, empty);
      if (!denied) pf_texture_slot = pf_textures->views + 3ul * (empty ? 0u : slot);
    }} else {{
      pf_texture_slot = reinterpret_cast<constant ulong*>(&{slot});"
        )
        .unwrap();
    }
    s.push_str("    }\n");
    Ok(())
}
