//! Optional entry pair for one indirect draw against immutable, read-only
//! descriptor publications. The ordinary fragment remains the default export.
//! No depth prediction. The alternate still performs the fragment's original
//! checked lookups, including null handling, diagnostics and late tests.
use super::{visibility, Plan, Shader, ShaderStage};
use crate::native_dxil::{invalid, FragmentGradient, Optimization, Result};
use crate::{CompiledShader, ShaderProducer};

/// Both the probe and the endpoint code generator use this limit. The
/// highest admitted level is representable exactly by the hardware sampler.
pub(in crate::native_dxil) const MAX_LEVELS: u32 = 16;

/// A private result of one dispatch. The two group counts can be consumed
/// as indirect mesh arguments only after the compute writes are visible.
/// Bind a fresh record to buffer 3. Buffer 2 is the draw's unchanged
/// shadow root and buffer 4 is its original three-word indirect grid.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Route {
    pub selected: [u32; 3],
    pub reason: u32,
    pub ordinary: [u32; 3],
    pub version: u32,
}

/// A valid record routes a nonempty grid to precisely one draw. A decline
/// is a request for the ordinary shader, never a guest descriptor fault.
pub const VERSION: u32 = 0x4654_0001;
pub const ORDINARY_OFFSET: usize = std::mem::offset_of!(Route, ordinary);
const _: () = assert!(size_of::<Route>() == 32 && ORDINARY_OFFSET == 16);

impl Route {
    /// Check a completed record against the input consumed by the dispatch.
    pub fn selection(&self, grid: [u32; 3]) -> Option<bool> {
        if self.version != VERSION || self.reason > 18 || (self.reason == 9) != grid.contains(&0) {
            return None;
        }
        let selected = self.reason == 0;
        let (active, inactive) = if selected {
            (self.selected, self.ordinary)
        } else {
            (self.ordinary, self.selected)
        };
        (inactive == [0; 3] && active == grid).then_some(selected)
    }
}

/// Never resolve the alternate without the kernel from the same library.
#[derive(Debug, PartialEq, Eq)]
pub struct Entries {
    pub check: String,
    pub fragment: String,
}

mod cutout;

fn names(entry: &str, cutout: bool) -> Entries {
    let prefix = if cutout { "pf_cutout" } else { "pf" };
    Entries {
        check: format!("{entry}_{prefix}_filters_v1"),
        fragment: format!("{entry}_{prefix}_filtered_v1"),
    }
}

/// Inspect the exported stages before preparing either companion PSO.
/// Consumers must retain the ordinary PSO and order the two indirect grids
/// after the check, with the same resources throughout all three commands.
pub fn companion(shader: &CompiledShader) -> std::result::Result<Option<Entries>, crate::Error> {
    if !cfg!(feature = "experimental-prepared-gradients")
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
    let normal = names(&shader.function_name, false);
    let late = names(&shader.function_name, true);
    let exports = crate::formats::metal_exports(&shader.metallib)?;
    let any =
        |pair: &Entries| exports.contains_key(&pair.check) || exports.contains_key(&pair.fragment);
    // Keep cached cutout libraries distinct from the never-discard
    // contract. One half of either pair is enough to demand validation.
    let (names, cutout) = match (any(&normal), any(&late)) {
        (false, false) => return Ok(None),
        (true, false) => (normal, false),
        (false, true) => (late, true),
        (true, true) => {
            return Err(crate::Error::InvalidInput(
                "ambiguous prepared fragment entries".into(),
            ))
        }
    };
    if exports.get(&names.check) != Some(&2)
        || exports.get(&names.fragment) != Some(&1)
        || exports.get(&shader.function_name) != Some(&1)
        || shader.function_name != shader.reflection.function_name
        || !matches!(&shader.reflection.info, crate::StageInfo::LinkedFragment { outputs, discards }
            if *discards == cutout && !outputs.coverage && outputs.depth == crate::FragmentDepth::None)
        || rows.iter().any(visibility::incompatible)
        || !rows.iter().any(|r| r.guarded_texture && r.sampled)
    {
        return Err(crate::Error::InvalidInput(
            "inconsistent prepared fragment entries".into(),
        ));
    }
    Ok((!cutout || cfg!(feature = "experimental-prepared-cutouts")).then_some(names))
}

pub(in crate::native_dxil) fn emit(
    s: &mut String,
    ir: &Shader,
    plan: &mut Plan,
    entry: &str,
    gradients: &[FragmentGradient],
    passes: &crate::native_dxil::Passes,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    let Some(filters) = plan.sample_guards.filters(ir, plan, passes) else {
        return Ok(());
    };
    let discard = if passes.prepared_cutouts {
        cutout::eligible(ir, plan)
    } else {
        None
    };
    let regions = if passes.prepared_regions && passes.prepared_pages {
        ir.null_regions.checked_views(ir, plan)
    } else {
        Default::default()
    };
    // The walk must visit every member. A written null in any live
    // run selects the ordinary grid, even if a lane might skip it.
    let required = regions
        .values()
        .map(|&(_, row)| row)
        .chain(plan.page_runs.range_rows())
        .collect();
    let Some(mut domain) = visibility::checked_domain(
        ir,
        plan,
        passes.prepared_reads,
        passes.prepared_batches,
        discard,
        &required,
    ) else {
        return Ok(());
    };
    let graphics = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing prepared fragment interface"))?;
    let entries = names(entry, discard.is_some());
    if let Some(kill) = discard {
        changes.push(Optimization::inst(
            "prepared_cutouts",
            kill,
            "keep one late discard and the same output tail in both fragment entries",
        ));
    }
    let sites = domain.sites;
    let pages = if passes.prepared_pages {
        plan.page_runs.sparse(domain.base, domain.width, passes)
    } else {
        None
    };
    if passes.prepared_loops {
        plan.quad_read_loops
            .prepare(std::mem::take(&mut domain.counters), changes);
    }
    let reads = std::mem::take(&mut domain.reads);
    if !reads.is_empty() {
        changes.push(Optimization {
            pass: "prepared_reads",
            block: 0,
            instruction: None,
            value: None,
            reason: format!(
                "prove {} read-only buffer sites during selector enumeration",
                reads.len()
            ),
        });
    }
    // mip_bases contains only guarded texture queries. The domain
    // visits every such selector, including both sides of lane tests.
    let sizes = passes.prepared_sizes && !plan.mip_bases.is_empty();
    let spans = sizes && filters.squares && passes.prepared_spans;
    if spans {
        changes.push(Optimization {
            pass: "prepared_spans",
            block: 0,
            instruction: None,
            value: None,
            reason: "reuse the width of a checked square view on both axes".into(),
        });
    }
    if sizes {
        changes.push(Optimization {
            pass: "prepared_sizes",
            block: 0,
            instruction: None,
            value: None,
            reason: format!(
                "use nonempty views for {} base dimension queries",
                plan.mip_bases.len()
            ),
        });
    }
    if !filters.single_lines.is_empty() {
        changes.push(Optimization {
            pass: "prepared_single_lines",
            block: 0,
            instruction: None,
            value: None,
            reason: format!(
                "apply the same two-tap sampler check to {} independent gradients",
                filters.single_lines.len()
            ),
        });
    }
    if filters.shared_isotropic {
        changes.push(Optimization {
            pass: "prepared_isotropic",
            block: 0,
            instruction: None,
            value: None,
            reason: "reuse the one-tap branch for verified isotropic samplers".into(),
        });
    }
    if filters.squares {
        changes.push(Optimization {
            pass: "prepared_squares",
            block: 0,
            instruction: None,
            value: None,
            reason: "check square power-of-two views before sharing two-tap footprints".into(),
        });
    }
    if filters.endpoints {
        changes.push(Optimization {
            pass: "prepared_endpoints",
            block: 0,
            instruction: None,
            value: None,
            reason: "use the hardware view clamp at verified first and last mip levels".into(),
        });
    }
    if filters.scales {
        changes.push(Optimization {
            pass: "prepared_scales",
            block: 0,
            instruction: None,
            value: None,
            reason: "compare the ratio and squared length directly and preserve both scales".into(),
        });
    }
    let live = !regions.is_empty() && pages.is_some();
    if live {
        for (&query, &(block, row)) in &regions {
            changes.push(Optimization {
                pass: "prepared_regions",
                block,
                instruction: None,
                value: Some(query),
                reason: format!("require a live texture for the mip query at access row {row}"),
            });
        }
    }
    if domain.cached_sites != 0 {
        changes.push(Optimization {
            pass: "prepared_batches",
            block: 0,
            instruction: None,
            value: None,
            reason: format!(
                "reuse {} successful selector visits for repeated bases in one preflight",
                domain.cached_sites
            ),
        });
    }
    emit_check(
        s,
        domain,
        &entries.check,
        &filters.checks,
        if spans && !plan.capped_mips.is_empty() {
            ViewShape::SquareChain
        } else if filters.squares {
            ViewShape::Square
        } else {
            ViewShape::Any
        },
        !required.is_empty(),
    );
    // The regular stage, helpers and linked ABI are already complete. Give
    // the new stage its own local types and the very same verified graph.
    s.push_str("\nnamespace pf_filtered {\n");
    if let Some(pages) = pages {
        pages.helpers(s);
        pages.report(changes);
        let members = plan.page_runs.range_rows().count();
        if members != 0 {
            changes.push(Optimization {
                pass: "prepared_ranges",
                block: 0,
                instruction: None,
                value: None,
                reason: format!(
                    "share the first live rank across {members} consecutive page requests"
                ),
            });
        }
        changes.push(Optimization {
            pass: "prepared_pages",
            block: 0,
            instruction: None,
            value: None,
            reason: format!("use checked sparse pages for {sites} texture selectors"),
        });
    }
    s.push_str(&filters.helpers);
    plan.page_runs.prepared = pages;
    plan.prepared_reads = reads;
    plan.prepared_sizes = sizes;
    plan.prepared_spans = spans;
    plan.prepared_inert = live && passes.prepared_inert;
    if plan.prepared_inert {
        changes.push(Optimization {
            pass: "prepared_inert",
            block: 0,
            instruction: None,
            value: None,
            reason: "the checked null texture also rejects the reserved record in live regions"
                .into(),
        });
    }
    if filters.handles {
        changes.push(Optimization {
            pass: "prepared_handles",
            block: 0,
            instruction: None,
            value: None,
            reason: "pass the previously checked texture handle to the short filter".into(),
        });
    }
    plan.prepared_planes = filters.planes;
    for (enabled, pass, reason) in [
        (
            filters.planes,
            "prepared_planes",
            "share the checked sampler's one-tap branch",
        ),
        (
            filters.zeros,
            "prepared_zeros",
            "send zero gradients through the original isotropic expression",
        ),
        (
            filters.quarters,
            "prepared_quarters",
            "scale a checked two-tap span by one quarter",
        ),
    ] {
        if enabled {
            changes.push(Optimization {
                pass,
                block: 0,
                instruction: None,
                value: None,
                reason: reason.into(),
            });
        }
    }
    plan.prepared_color = filters.color;
    if filters.color != crate::native_dxil::texture::GradientColor::Rgba {
        changes.push(Optimization {
            pass: "prepared_channels",
            block: 0,
            instruction: None,
            value: None,
            reason: format!(
                "interpolate only the checked gradient prefix as {}",
                filters.color.msl()
            ),
        });
    }
    plan.prepared_squares = filters.squares;
    plan.prepared_endpoints = filters.endpoints;
    if live {
        plan.prepared_regions = regions.into_keys().collect();
    }
    plan.prepared_single_lines = filters.single_lines;
    plan.prepared_gradients = true;
    let last_indices = if passes.coordinate_clamps {
        plan.prepare_last_indices(ir, changes)
    } else {
        Vec::new()
    };
    let emitted = graphics.emit(s, ir, plan, &entries.fragment, false);
    for id in last_indices {
        plan.coordinate_clamps.remove(&id);
    }
    plan.prepared_gradients = false;
    plan.quad_read_loops.clear_prepared();
    plan.prepared_regions.clear();
    plan.prepared_single_lines.clear();
    plan.prepared_squares = false;
    plan.prepared_endpoints = false;
    plan.prepared_sizes = false;
    plan.prepared_spans = false;
    plan.prepared_inert = false;
    plan.prepared_planes = false;
    plan.prepared_color = Default::default();
    plan.prepared_reads.clear();
    plan.page_runs.prepared = None;
    if emitted? != gradients {
        return Err(invalid("prepared fragment changed quad operations"));
    }
    s.push_str("} // namespace pf_filtered\n");
    changes.push(Optimization {
        pass: "prepared_gradients",
        block: 0,
        instruction: None,
        value: None,
        reason: format!("check {sites} texture selectors before choosing a short gradient filter"),
    });
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewShape {
    Any,
    Square,
    SquareChain,
}

fn emit_check(
    s: &mut String,
    domain: visibility::Domain,
    name: &str,
    checks: &str,
    view: ViewShape,
    mandatory: bool,
) {
    use std::fmt::Write;
    let visibility::Domain {
        offset,
        base,
        width,
        instructions,
        ..
    } = domain;
    // Query the SRV, not the backing texture. A view can start at a
    // smaller mip or select a rectangular slice of the full chain.
    // Fallback is still the ordinary shader. A required null does
    // not reach the checked fragment and is not a descriptor fault.
    let (parameter, empty) = if mandatory {
        (", bool required", "required ? 12u : 0u")
    } else {
        ("", "0u")
    };
    // A power-of-two view has exactly ctz(span) + 1 nonzero
    // levels in its full chain. Derive the square cap from
    // MAX_LEVELS so this bound can never admit more levels.
    let max_levels = if view == ViewShape::SquareChain {
        "(ctz(span) + 1u)".to_owned()
    } else {
        format!("{MAX_LEVELS}u")
    };
    let shape = if view != ViewShape::Any {
        let limit = 1u32 << (MAX_LEVELS - 1);
        format!(
            "        uint span = t.tex.get_width();
        if (span < 2u || span > {limit}u || span != t.tex.get_height() ||
            (span & (span - 1u)) != 0u) return 13u;\n"
        )
    } else {
        String::new()
    };
    let tag = super::TAG;
    let marker = super::super::MARKER;
    let dir = super::slot(ShaderStage::Fragment, true);
    writeln!(
        s,
        r#"
static uint pf_check_filters(constant uint* shadow) {{
    ulong tag = *reinterpret_cast<constant ulong*>(shadow + {offset});
    if ((tag & 7ul) != {tag}ul || tag == {tag}ul) return 1u;
    constant auto* d = reinterpret_cast<constant PFIndexedDispatch*>(tag - {tag}ul) + {dir};
    constant uint* root = d->original;
    if (d->marker != {marker}ul || d->pages == nullptr || d->views == nullptr ||
        d->report == nullptr || root == nullptr) return 2u;
    using View = PFTexture<texture2d<float, access::sample>>;
    if (!is_null_texture(reinterpret_cast<constant View*>(d->views)->tex)) return 10u;
    uint tested = 0u, iterations = 0u, high = 0u;
    auto visit = [&](uint reg, uint lower, uint count{parameter}) -> uint {{
        if (++tested > 16384u) return 3u;
        if (reg - lower >= count || reg - {base}u >= {width}u) return 4u;
        uint slot;
        bool empty;
        if (!pf_indexed_slot(d, reg - {base}u, slot, empty)) return 5u;
        if (empty) return {empty};
        if (slot - 1u >= {width}u) return 11u;
        constant auto& t = *reinterpret_cast<constant View*>(d->views + 3ul * ulong(slot));
        if (uint(t.meta >> 32) != 0u || is_null_texture(t.tex)) return 12u;
{shape}        uint levels = t.tex.get_num_mip_levels();
        if (levels == 0u || levels > {max_levels}) return 13u;
        high = max(high, levels);
        return 0u;
    }};
{instructions}
    if (!high) return 14u;
    float last = float(high - 1u);
{checks}
    return 0u;
}}
[[host_name("{name}")]]
kernel void pf_route_filters(constant uint* shadow [[buffer(2)]],
                             device uint* route [[buffer(3)]],
                             const device uint* grid [[buffer(4)]],
                             uint3 tid [[thread_position_in_grid]]) {{
    if (any(tid != uint3(0u))) return;
    uint3 groups(grid[0], grid[1], grid[2]);
    uint reason = any(groups == uint3(0u)) ? 9u : pf_check_filters(shadow);
    for (uint i = 0u; i < 3u; ++i) {{
        route[i] = reason ? 0u : groups[i];
        route[i + 4u] = reason ? groups[i] : 0u;
    }}
    route[3] = reason;
    route[7] = {VERSION}u;
}}"#
    )
    .unwrap();
}
