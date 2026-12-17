//! Sparse directories in a private copy of a graphics root. The indirect
//! expander can copy and patch the image normally. All tables still come
//! from the original image, including ordinary consumers sharing a table.
use super::{contract, invalid, Binding, Class, Kind, Op, Plan, ResourceAccess, Result, Shader};
use crate::{
    native_dxil::{emit, graphics, ir::Id, wave},
    ShaderStage, StageInfo,
};
use std::fmt::Write;

mod levels;
mod pages;
pub mod prepared;
mod vertex;
pub mod visibility;

pub(in crate::native_dxil) use levels::LevelRuns;
pub(in crate::native_dxil) use pages::PageRuns;

pub(in crate::native_dxil) use vertex::emit as emit_vertex_check;

/// Historical rasterization-disabled entry. Keep loading existing libraries.
pub fn vertex_check_name(entry: &str) -> String {
    format!("{entry}_pf_check")
}

/// New libraries carry an archivable mesh companion alongside the vertex.
pub fn vertex_mesh_check_name(entry: &str) -> String {
    format!("{entry}_pf_mesh_check")
}

pub const CHECK_THREADS: usize = 32;
pub const WORK_BYTES: usize = 40;
pub const BAD_INDEX_VIEW: u32 = 4;

/// Aligned table pointers never have these low bits. A tagged table points
/// to the same fixed array in every participating stage of a draw.
pub const TAG: u64 = 5;
pub const SLOTS: usize = 4;

pub fn slot(stage: ShaderStage, texture: bool) -> usize {
    2 * usize::from(stage == ShaderStage::Fragment) + usize::from(texture)
}

// Mesh invocations may only communicate through the final cooperative export.
// A pixel can write its ordinary outputs before a fault. Reject polling,
// atomics and read/write dependencies that could couple different quads.
fn independent(stage: ShaderStage, a: &ResourceAccess) -> bool {
    super::ordinary(a)
        && !a.atomic
        && (stage != ShaderStage::Vertex
            || matches!(
                (a.class, a.kind),
                (Class::Srv, Kind::Raw | Kind::Structured { .. })
                    | (Class::Cbv, Kind::ConstantBuffer { .. })
            ))
        && (a.class != Class::Uav
            || stage == ShaderStage::Fragment
                && a.write
                && !a.read
                && matches!(a.kind, Kind::Texture2d { .. }))
}

/// Check the cache entry and again at recording, including the actual stage.
pub(super) fn check(stage: ShaderStage, info: &StageInfo, rows: &[ResourceAccess]) -> Result<()> {
    if !matches!(
        (stage, info),
        (ShaderStage::Vertex, StageInfo::Vertex { .. })
            | (ShaderStage::Mesh, StageInfo::Mesh { .. })
            | (
                ShaderStage::Fragment,
                StageInfo::LinkedFragment { .. }
                    | StageInfo::StandaloneFragment { .. }
                    | StageInfo::Fragment { .. }
            )
    ) || !rows.iter().all(|a| independent(stage, a))
    {
        return Err(invalid("incompatible indexed draw entry"));
    }
    Ok(())
}

pub(in crate::native_dxil) fn derive(stage: ShaderStage, ir: &Shader, plan: &mut Plan) {
    let pixel = stage == ShaderStage::Fragment;
    if !(pixel || matches!(stage, ShaderStage::Mesh | ShaderStage::Vertex))
        || !plan.access.iter().any(super::candidate)
        || ir.mesh.as_ref().is_some_and(|m| !m.fits_indexed_export())
        || !plan.access.iter().all(|a| independent(stage, a))
        || ir.globals.values().any(|g| g.initial.is_none())
        || plan.memory.group_sync
        || plan.memory.masked_sync.is_some()
        || ir.blocks.iter().any(|b| {
            wave::call_site(b).is_some()
                || b.code.iter().any(|i| {
                    matches!(
                        i.op,
                        Op::Dx {
                            opcode: 80 | 122 | 123 | 222 | 244..=246,
                            ..
                        }
                    )
                })
        })
        || pixel && graphics::uses_derivatives(ir) && !emit::can_mask(ir)
    {
        return;
    }
    super::mark(ir, plan, pixel);
    if stage == ShaderStage::Vertex && !vertex::repeatable(ir, plan) {
        // Fall back to ordinary full admission. A rasterizing vertex
        // function cannot itself publish a missed selection.
        for a in &mut plan.access {
            a.guarded_raw = false;
        }
        return;
    }
    for a in &mut plan.access {
        if a.guarded_index() {
            a.indexed_draw = Some(stage);
        }
    }
}

pub(in crate::native_dxil) fn prologue(s: &mut String, plan: &Plan) -> Result<()> {
    let Some(stage) = plan.indexed_draw() else {
        return Ok(());
    };
    let first = contract(&plan.access)?.ok_or_else(|| invalid("missing draw directory"))?;
    let Binding::Table { offset, .. } = first.binding else {
        unreachable!()
    };
    // Only inline constants can be patched on the GPU. Keep that pointer
    // separate when switching all table consumers back to the original root.
    if plan
        .access
        .iter()
        .any(|a| matches!(a.binding, Binding::Constants { .. }))
    {
        s.push_str("  constant uint* pf_draw_words = root;\n");
    }
    writeln!(
        s,
        "  ulong pf_tag = *reinterpret_cast<constant ulong*>(root + {});",
        offset / 4
    )
    .unwrap();
    if let Some(pages) = plan.page_runs.prepared {
        if !plan.prepared_gradients || stage != ShaderStage::Fragment || !first.guarded_texture {
            return Err(invalid("prepared directory outside a checked fragment"));
        }
        pages.prologue(s);
        plan.page_runs.declare(s);
        return Ok(());
    }
    if plan.directory_loads {
        return directory_loads(s, plan, stage);
    }
    writeln!(
        s,
        "  constant PFIndexedDispatch* pf_dirs = nullptr;
  if ((pf_tag & 7ul) == {TAG}ul) {{
    pf_dirs = reinterpret_cast<constant PFIndexedDispatch*>(pf_tag - {TAG}ul);
    root = pf_dirs[{}].original;
  }}",
        slot(stage, first.guarded_texture)
    )
    .unwrap();
    if first.guarded_raw {
        writeln!(s, "  constant PFIndexedDispatch* pf_indexed = pf_dirs == nullptr ? nullptr : pf_dirs + {};
  PFRawView pf_selected;", slot(stage, false)).unwrap();
    }
    if let Some(texture) = super::texture_range(&plan.access)? {
        writeln!(s, "  constant PFIndexedDispatch* pf_textures = pf_dirs == nullptr ? nullptr : pf_dirs + {};
  const uint pf_texture_base = {}u;
  constant ulong* pf_texture_slot;", slot(stage, true), texture.register).unwrap();
        if plan.shared_texture_base {
            // texture_range checked the common table offset and the same
            // register-to-slot rebasing for all selections. Read just the
            // pointer from the restored root on the direct path.
            let Binding::Table { offset, index } = texture.binding else {
                return Err(invalid("expected a checked texture table"));
            };
            let ty = crate::native_dxil::texture::descriptor_type(&texture, false)?;
            writeln!(
                s,
                "  const bool pf_indirect = pf_textures != nullptr && pf_textures->pages != nullptr;
  const ulong pf_record_start = {index}ul;
  constant ulong* pf_records = pf_indirect ? pf_textures->views :
    reinterpret_cast<constant ulong*>(reinterpret_cast<constant PFTable<{ty}>*>(root + {})->slots);",
                offset / 4
            )
            .unwrap();
            if plan.predicated_pages {
                s.push_str("  constant PFIndexedPage* pf_pages = pf_indirect ? pf_textures->pages : &pf_dense_page;\n");
                plan.page_runs.declare(s);
            }
        }
    }
    Ok(())
}

// This is addressable metadata for the dense path, never a directory
// to pass to fault reporting or visibility. Its pages and views are null.
// Test the tag separately for restoring the original root. A tagged draw
// can have no sparse pages for this stage.
pub(in crate::native_dxil) const DENSE_DIRECTORY: &str =
    "constant PFIndexedDispatch pf_plain = {0ul, nullptr, nullptr, nullptr, nullptr};\n";

// A texture-only directory has a single owner. Resolve all its invariant
// fields under the same tag test instead of testing the pointer again.
// record() validates the original table word even for a sparse directory.
// Loading that word cannot touch any descriptors. Only the selected
// record base may be indexed, after the normal range and page tests.
fn directory_loads(s: &mut String, plan: &Plan, stage: ShaderStage) -> Result<()> {
    let texture = super::texture_range(&plan.access)?
        .ok_or_else(|| invalid("missing checked texture table"))?;
    let Binding::Table { offset, index } = texture.binding else {
        return Err(invalid("expected a checked texture table"));
    };
    let ty = crate::native_dxil::texture::descriptor_type(&texture, false)?;
    let directory = slot(stage, true);
    let base = texture.register;
    let word = offset / 4;
    if plan.directory_owner {
        writeln!(
            s,
            "  const bool pf_tagged = (pf_tag & 7ul) == {TAG}ul;
  constant PFIndexedDispatch* pf_owner = pf_tagged ?
      reinterpret_cast<constant PFIndexedDispatch*>(pf_tag - {TAG}ul) + {directory} : &pf_plain;
  constant PFIndexedDispatch* pf_textures = pf_tagged ? pf_owner : nullptr;
  constant uint* pf_original = pf_owner->original;
  constant PFIndexedPage* pf_directory = pf_owner->pages;
  constant ulong* pf_views = pf_owner->views;
  root = pf_tagged ? pf_original : root;"
        )
        .unwrap();
    } else {
        writeln!(
            s,
            "  constant PFIndexedDispatch* pf_textures = nullptr;
  constant PFIndexedPage* pf_directory = nullptr;
  constant ulong* pf_views = nullptr;
  if ((pf_tag & 7ul) == {TAG}ul) {{
    pf_textures = reinterpret_cast<constant PFIndexedDispatch*>(pf_tag - {TAG}ul) + {directory};
    root = pf_textures->original;
    pf_directory = pf_textures->pages;
    pf_views = pf_textures->views;
  }}"
        )
        .unwrap();
    }
    writeln!(
        s,
        "  const uint pf_texture_base = {base}u;
  constant ulong* pf_texture_slot;
  const bool pf_indirect = pf_directory != nullptr;
  const ulong pf_record_start = {index}ul;
  constant ulong* pf_dense = reinterpret_cast<constant ulong*>(reinterpret_cast<constant PFTable<{ty}>*>(root + {word})->slots);
  constant ulong* pf_records = pf_indirect ? pf_views : pf_dense;
  constant PFIndexedPage* pf_pages = pf_indirect ? pf_directory : &pf_dense_page;"
    )
    .unwrap();
    plan.page_runs.declare(s);
    Ok(())
}

// This page describes direct addressing, never a texture. A failed
// range check cannot read real directory memory or override the failure.
// A written null on a sparse page selects the reserved null record. A
// missing bit never does. Keep the rank formula identical to the shared
// compute/graphics helper in indexed.rs.
pub(in crate::native_dxil) fn predicated_pages(s: &mut String, conditional: bool) {
    s.push_str(
        r#"constant PFIndexedPage pf_dense_page = {~0u, 0u, 0u};
inline bool pf_indexed_slot(constant PFIndexedPage* pages, uint i, bool fits, bool indirect,
                            ulong start, thread ulong& record) {
    bool lookup = fits & indirect;
"#,
    );
    page_pointer(s, "pages", "i", conditional);
    s.push_str(
        r#"    PFIndexedPage page = *p;
    uint bit = 1u << (i & 31u);
    bool empty = (page.nulls & bit) != 0u;
    bool present = ((page.mask | page.nulls) & bit) != 0u;
    uint slot = page.first + popcount(page.mask & (bit - 1u));
    record = empty ? 0ul : (indirect ? ulong(slot) : start + ulong(i));
    return fits & present;
}
"#,
    );
}

// The conditional operator evaluates just the chosen operand. Keep the
// pointer addition inside its true arm. A rejected index (including a
// wrapped subtraction) must never form a pointer beyond the directory.
// MSL select evaluates both arguments and cannot replace this operator.
fn page_pointer(s: &mut String, pages: &str, index: &str, conditional: bool) {
    if conditional {
        writeln!(
            s,
            "    constant PFIndexedPage* p = lookup ? {pages} + ({index} >> 5) : &pf_dense_page;"
        )
        .unwrap();
    } else {
        writeln!(s, "    uint k = select(0u, {index} >> 5, lookup);").unwrap();
        writeln!(
            s,
            "    constant PFIndexedPage* p = lookup ? {pages} + k : &pf_dense_page;"
        )
        .unwrap();
    }
}

fn lookup(
    s: &mut String,
    plan: &Plan,
    a: &ResourceAccess,
    site: Option<usize>,
    live: bool,
) -> Result<()> {
    let sparse = plan.page_runs.prepared.is_some();
    if (!plan.shared_texture_base && !sparse) || !a.guarded_texture {
        return super::lookup(s, a);
    }
    let v = a.index_value.unwrap();
    let base = a.register;
    let count = a.count.unwrap();
    // The checked interval is nonempty and ends at or below UINT_MAX.
    // A wrapped subtraction below base is therefore always >= count.
    // The ordinary lookup uses a guarded page address. The prepared
    // lookup clamps the page and sends denied indices to the inert slot.
    writeln!(s, "    bool fits = (v{v} - {base}u) < {count}u;").unwrap();
    if live && sparse {
        // The preflight visits this exact handle and declines any
        // explicit null. The sparse rank sends invalid, absent and
        // empty records to the complete, inert record zero. Retain a
        // texture null test before any member call, and keep the same
        // rejection path and the same first-fault ordering.
        let ty = crate::native_dxil::texture::descriptor_type(a, false)?;
        // The preflight unconditionally rejects a non-null record zero.
        // In this live region that slot and every other null must fault.
        // Other lookups still distinguish an absent record from a written null.
        let offset = plan.page_runs.record_offset();
        let zero = if plan.prepared_inert {
            ""
        } else {
            "(pf_index == 0ul) | "
        };
        writeln!(
            s,
            "    ulong pf_index;
    (void)pf_ready_slot(pf_pages, v{v} - pf_texture_base, fits, pf_index);
    pf_texture_slot = pf_records + {offset};
    denied = {zero}is_null_texture(reinterpret_cast<constant {ty}*>(pf_texture_slot)->tex);"
        )
        .unwrap();
        return Ok(());
    }
    let shared = match site {
        Some(id) => plan.page_runs.lookup(s, id, a)?,
        None => false,
    };
    if !shared {
        if sparse {
            writeln!(
                s,
                "    ulong pf_index;
    denied = !pf_ready_slot(pf_pages, v{v} - pf_texture_base, fits, pf_index);"
            )
            .unwrap();
        } else if plan.predicated_pages {
            writeln!(
                s,
                "    ulong pf_index;
    denied = !pf_indexed_slot(pf_pages, v{v} - pf_texture_base, fits, pf_indirect, pf_record_start, pf_index);"
            )
            .unwrap();
        } else {
            writeln!(
                s,
                "    ulong pf_index = pf_record_start + ulong(v{v} - pf_texture_base);
    denied = !fits;
    if (fits && pf_indirect) {{
      uint slot;
      bool empty;
      bool present = pf_indexed_slot(pf_textures, v{v} - pf_texture_base, slot, empty);
      denied = !present;
      pf_index = empty ? 0ul : ulong(slot);
    }}"
            )
            .unwrap();
        }
    }
    if sparse {
        writeln!(
            s,
            "    pf_texture_slot = pf_records + {};",
            plan.page_runs.record_offset()
        )
        .unwrap();
    } else {
        s.push_str("    if (!denied) pf_texture_slot = pf_records + 3ul * pf_index;\n");
    }
    Ok(())
}

/// A structured lane may stop at its first failed lookup. Never issue
/// the corresponding read. The enclosing quad step publishes the fault.
pub(in crate::native_dxil) fn select_iteration(
    s: &mut String,
    plan: &Plan,
    a: &ResourceAccess,
    id: Id,
    (rank, counter): (u32, Option<Id>),
) -> Result<()> {
    if !a.guarded_texture {
        return Err(invalid("quad read loop requires a texture directory"));
    }
    let v = a.index_value.unwrap();
    s.push_str("{\n  bool denied = false;\n");
    lookup(s, plan, a, None, plan.prepared_regions.contains(&id))?;
    // A bounded lane can stop before the rest of its quad. Snapshot
    // the current iteration on failure, before any latch updates. For
    // equal keys the quad ballot still picks the lowest lane.
    let order = match counter {
        Some(id) => format!("(v{id} << 16u) | {rank}u"),
        None => format!("{rank}u"),
    };
    writeln!(
        s,
        "  if (denied) {{ pf_order = {order}; pf_failed = v{v}; break; }}\n}}"
    )
    .unwrap();
    Ok(())
}

pub(in crate::native_dxil) enum Selection {
    Lane(Option<usize>),
    Quad,
    Elected,
}

/// At widened implicit samples the elected pair is already quad-uniform.
/// Resolve that exact register before the ordinary sample lambda runs.
pub(in crate::native_dxil) fn select(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    a: &ResourceAccess,
    selection: Selection,
) -> Result<()> {
    if let Selection::Lane(Some(id)) = selection {
        if plan.page_runs.checked(s, ir, id, a)? {
            return Ok(());
        }
    }
    let v = a.index_value.unwrap();
    let arg = if a.guarded_raw {
        "pf_indexed"
    } else {
        "pf_textures"
    };
    s.push_str("{\n  bool denied = false;\n");
    let quad = matches!(selection, Selection::Quad);
    let site = match selection {
        Selection::Lane(id) => id,
        Selection::Elected => {
            writeln!(s, "  const uint v{v} = pick{v};").unwrap();
            None
        }
        Selection::Quad => {
            s.push_str("  uint pf_failed = 0u;\n  if (pf_live) {\n");
            None
        }
    };
    let live = site.is_some_and(|id| plan.prepared_regions.contains(&id));
    lookup(s, plan, a, site, live)?;
    if ir.graphics.as_ref().is_some_and(|g| g.vertex) {
        s.push_str("  if (denied) return pf_rejected_vertex();\n}\n");
        return Ok(());
    }
    if plan.no_fragment_faults && ir.graphics.as_ref().is_some_and(|g| !g.vertex) {
        if quad {
            s.push_str("  }\n");
        }
        if a.guarded_raw {
            s.push_str("  if (denied) pf_selected = PFRawView{nullptr, 0ul};\n}\n");
        } else {
            s.push_str("  if (denied) pf_texture_slot = pf_null_slot;\n}\n");
        }
        return Ok(());
    }
    if quad {
        // A helper cannot publish a diagnostic itself. Keep bypassed and
        // already discarded lanes at this vote, before any dependent gradient.
        writeln!(
            s,
            "    if (denied) pf_failed = v{v};
  }}
  if (quad_any(denied)) {{
    ushort pf_bad = ushort(ctz(uint(ushort(quad_ballot(denied))) & 15u));
    pf_indexed_fault({arg}, quad_broadcast(pf_failed, pf_bad));"
        )
        .unwrap();
    } else {
        writeln!(s, "  if (denied) {{\n    pf_indexed_fault({arg}, v{v});").unwrap();
    }
    if let Some(g) = &ir.graphics {
        s.push_str(g.rejected_pixel());
    } else {
        // Leave only the invocation body. Peers have no intermediate
        // dependencies and all threads reach the existing export barrier.
        s.push_str(
            "    atomic_store_explicit(&pf_bad_mesh, 1u, memory_order_relaxed);\n    return;\n",
        );
    }
    s.push_str("  }\n}\n");
    Ok(())
}
