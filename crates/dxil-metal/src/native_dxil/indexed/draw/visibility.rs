//! Optional visibility check for a single-sample, read-only D32 equality test.
//!
//! The companion checks a superset of *all* indexed accesses, including those
//! of helper lanes and lanes hidden by depth. Success can skip an entire
//! hidden quad. Surviving quads still use the ordinary guarded fragment body.
//! Failure of the check must not itself report a bad guest descriptor. The
//! offending branch may be unreachable and only the original lookup knows.
use super::{Plan, Shader, ShaderStage};
use crate::native_dxil::{
    ir::{Inst, Op, Ty},
    math, memory, Optimization,
};
use crate::{CompiledShader, ShaderProducer};

mod domain;

/// Low bits of a private, aligned Visibility record. Valid only in the
/// fragment texture *table* directory. No heap length can opt into this ABI.
pub const TAG: u64 = 7;
/// The queue writes this constant when publishing a private depth snapshot.
pub const VERSION: u32 = 0x5653_0001;
/// Written by the companion only when every candidate has a valid selection.
pub const ADMITTED: u32 = 0x5653_cafe;
/// The runtime leaves this zero until it can order the copy and the check.
pub const UNSET: u32 = 0;

/// The texture is a retained, immutable private copy of the exact D32 level.
/// The shader reads the decision only after the compute-to-render dependency.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Snapshot {
    pub depth: u64,
    pub decision: u32,
    pub version: u32,
}

const _: () = assert!(size_of::<Snapshot>() == 16 && std::mem::offset_of!(Snapshot, decision) == 8);

fn name(entry: &str) -> String {
    format!("{entry}_pf_visibility_v1")
}

/// Inspect the cached library without importing guest code or creating a
/// device object. The optional kernel gets its own archive key. Older
/// libraries and ordinary fragments have no such export.
pub fn companion(shader: &CompiledShader) -> Result<Option<String>, crate::Error> {
    if !cfg!(feature = "experimental-fragment-visibility")
        || shader.producer != ShaderProducer::NativeDxil
        || shader.stage != ShaderStage::Fragment
    {
        return Ok(None);
    }
    let Some(crate::native::NativeBindings::Dxil(rows)) = &shader.native_bindings else {
        return Ok(None);
    };
    if !rows
        .iter()
        .any(|r| r.guarded_texture && r.indexed_draw == Some(ShaderStage::Fragment))
    {
        return Ok(None);
    }
    let entry = name(&shader.function_name);
    let exports = crate::formats::metal_exports(&shader.metallib)?;
    if !exports.contains_key(&entry) {
        return Ok(None);
    }
    if exports.get(&entry) != Some(&2)
        || exports.get(&shader.function_name) != Some(&1)
        || shader.function_name != shader.reflection.function_name
        || !matches!(&shader.reflection.info, crate::StageInfo::LinkedFragment { outputs, discards: false }
            if !outputs.coverage && outputs.depth == crate::FragmentDepth::None)
        || rows.iter().any(incompatible)
    {
        return Err(crate::Error::InvalidInput(
            "inconsistent fragment visibility companion".into(),
        ));
    }
    Ok(Some(entry))
}

pub(super) fn incompatible(r: &super::ResourceAccess) -> bool {
    r.write
        || r.atomic
        || r.globally_coherent
        || r.raster_ordered
        || r.guarded_raw
        || r.counter
        || r.inactive.is_some()
        || r.class == super::Class::Uav
        || (r.guarded_texture
            && (r.indexed_draw != Some(ShaderStage::Fragment)
                || !matches!(r.binding, super::Binding::Table { .. })))
}

// A private array is local to one invocation. Nothing here may expose helper
// state, allow one quad to communicate with another, discard, or produce an
// external effect besides the fragment's final color outputs. New operations
// require an explicit decision.
fn independent(ir: &Shader, i: &Inst) -> bool {
    use memory::Access;
    match &i.op {
        Op::Dx { opcode, .. } => {
            matches!(
                opcode,
                4 | 5 | 57 | 59 | 62 | 63 | 66 | 72 | 83..=86 | 139 | 216 | 217
            ) || math::signature(*opcode).is_some()
        }
        Op::Vector(_)
        | Op::Binary { .. }
        | Op::Cast(_)
        | Op::Extract(_)
        | Op::Compare { .. }
        | Op::Select
        | Op::Phi(_) => true,
        Op::Memory(Access::Alloca { .. } | Access::Lifetime) => true,
        Op::Memory(Access::Offset { .. } | Access::Bitcast | Access::Load | Access::Store) => {
            i.args.first().is_some_and(|&id| {
                matches!(
                    ir.ty(id),
                    Ok(Ty::Pointer {
                        space: memory::PRIVATE,
                        ..
                    })
                )
            })
        }
        Op::Memory(_) => false,
    }
}

pub(super) use domain::Domain;

// Both companions need the same conservative selector proof. A filter
// check neither snapshots depth nor authorizes culling a single lane.
// An exception identifies exactly one verified tail instruction. The
// visibility kernel never receives one, even if both passes are enabled.
pub(super) fn checked_domain(
    ir: &Shader,
    plan: &Plan,
    prepare_reads: bool,
    reuse_batches: bool,
    allowed_discard: Option<&Inst>,
    required: &std::collections::BTreeSet<usize>,
) -> Option<Domain> {
    if !ir.graphics.as_ref()?.can_cull_quads()
        || plan.access.iter().any(incompatible)
        || !ir.blocks.iter().flat_map(|b| &b.code).all(|i| {
            independent(ir, i)
                || (matches!(i.op, Op::Dx { opcode: 82, .. })
                    && allowed_discard.is_some_and(|kill| std::ptr::eq(kill, i)))
        })
    {
        return None;
    }
    domain::derive(ir, plan, prepare_reads, reuse_batches, required)
}

pub(in crate::native_dxil) fn derive(
    ir: &Shader,
    plan: &Plan,
    entry: &str,
    changes: &mut Vec<Optimization>,
) -> Option<String> {
    let d = checked_domain(ir, plan, false, false, None, &Default::default())?;
    let domain::Domain {
        offset,
        base,
        width,
        sites,
        instructions,
        ..
    } = d;
    let name = name(entry);
    let root_tag = super::TAG;
    let dir = super::slot(ShaderStage::Fragment, true);
    changes.push(Optimization {
        pass: "fragment_visibility",
        block: 0,
        instruction: None,
        value: None,
        reason: format!(
            "check the selector domains of {sites} indexed accesses before rejecting hidden quads"
        ),
    });
    // Only the queue can install this marker. The default table marker (3),
    // an untagged root, an empty grid and every uncertain outcome decline.
    // No writes to the ordinary directory status. Read exactly the three
    // original indirect words and write one decision, never a new grid.
    Some(format!(
        r#"
static uint pf_check_visibility(constant uint* shadow) {{
    ulong tag = *reinterpret_cast<constant ulong*>(shadow + {offset});
    if ((tag & 7ul) != {root_tag}ul || tag == {root_tag}ul) return 1u;
    constant PFIndexedDispatch* d = reinterpret_cast<constant PFIndexedDispatch*>(tag - {root_tag}ul) + {dir};
    constant uint* root = d->original;
    if ((d->marker & 7ul) != {TAG}ul || d->marker == {TAG}ul ||
        d->pages == nullptr || root == nullptr || d->views == nullptr) return 2u;
    uint tested = 0u;
    uint iterations = 0u;
    auto visit = [&](uint reg, uint lower, uint count) -> uint {{
        if (++tested > 16384u) return 3u;
        if (reg - lower >= count || reg - {base}u >= {width}u) return 4u;
        uint slot;
        bool empty;
        return pf_indexed_slot(d, reg - {base}u, slot, empty) ? 0u : 5u;
    }};
{instructions}
    return {ADMITTED}u;
}}
[[host_name("{name}")]]
kernel void pf_validate_visibility(constant uint* shadow [[buffer(2)]],
                                   device uint* decision [[buffer(3)]],
                                   const device uint* grid [[buffer(4)]],
                                   uint3 tid [[thread_position_in_grid]]) {{
    if (any(tid != uint3(0u))) return;
    *decision = any(uint3(grid[0], grid[1], grid[2]) == 0u)
        ? 9u : pf_check_visibility(shadow);
}}
"#
    ))
}

pub(in crate::native_dxil) fn declare(s: &mut String) {
    use std::fmt::Write;
    // Keep uncertain, near-equal and non-normal values for the real late
    // test. A helper outside the viewport must not issue an invalid read.
    writeln!(s, r#"struct PFVisibility {{
    depth2d<float, access::read> depth;
    uint decision;
    uint version;
}};
static_assert(sizeof(PFVisibility) == 16, "visibility ABI");
inline bool pf_hidden_quad(constant PFIndexedDispatch* d, float4 position) {{
    if (d == nullptr || (d->marker & 7ul) != {TAG}ul || d->marker == {TAG}ul) return false;
    constant PFVisibility& v = *reinterpret_cast<constant PFVisibility*>(d->marker - {TAG}ul);
    if (v.version != {VERSION}u || v.decision != {ADMITTED}u || is_null_texture(v.depth)) return false;
    uint2 size(v.depth.get_width(), v.depth.get_height());
    bool inside = all((position.xy >= 0.0f) & (position.xy < float2(size)));
    uint2 coord = uint2(select(float2(0.0f), position.xy, inside));
    float stored = v.depth.read(coord);
    uint a = as_type<uint>(position.z);
    uint b = as_type<uint>(stored);
    bool normal = inside & (a >= 0x00800000u) & (b >= 0x00800000u)
                  & (a < 0x3f800000u) & (b < 0x3f800000u);
    bool separated = (max(a,b) - min(a,b) > 64u) & (abs(position.z - stored) > 0x1.0p-18f);
    return !quad_any(!quad_is_helper_thread() & !(normal & separated));
}}"#).unwrap();
}
