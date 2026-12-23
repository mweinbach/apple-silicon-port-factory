//! Offline D3D12 call-trace barrier, view, resource, and pipeline hazard auditor
//! (`d3d12-replay <trace> --audit-barriers [--json]`).
//!
//! Walks a recorded `AW2DTRC` trace without opening Metal and flags patterns that
//! commonly expose Apple Silicon / Metal 4 concurrency or feature divergences.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use d3d12_metal::state::{BlendDesc, RasterizerDesc};
use d3d12_metal::trace::{Call, Reader, TraceError};
use serde::Serialize;

use crate::pod::{self, ResourceDesc};

const MAX_SAMPLES: usize = 8;

// D3D12_RESOURCE_BARRIER_TYPE
const BARRIER_TYPE_TRANSITION: u32 = 0;
const BARRIER_TYPE_ALIASING: u32 = 1;
const BARRIER_TYPE_UAV: u32 = 2;

// D3D12_RESOURCE_BARRIER_FLAGS
const BARRIER_FLAG_BEGIN_ONLY: u32 = 0x1;
const BARRIER_FLAG_END_ONLY: u32 = 0x2;

// D3D12_RESOURCE_STATES bits
const STATE_UNORDERED_ACCESS: u32 = 0x8;

// D3D12_RESOURCE_FLAGS
const RES_FLAG_ALLOW_UNORDERED_ACCESS: u32 = 0x4;
const RES_FLAG_DENY_SHADER_RESOURCE: u32 = 0x8;
const RES_FLAG_ALLOW_CROSS_ADAPTER: u32 = 0x10;
const RES_FLAG_ALLOW_SIMULTANEOUS_ACCESS: u32 = 0x20;

// D3D12_SRV_DIMENSION / D3D12_UAV_DIMENSION
const VIEW_DIM_TEX2DARRAY: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditFinding {
    pub id: &'static str,
    pub severity: Severity,
    pub count: u64,
    pub detail: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TraceAuditReport {
    pub records: u64,
    pub truncated: bool,
    pub dispatches: u64,
    pub dispatch_mesh: u64,
    pub dispatch_rays: u64,
    pub execute_indirect: u64,
    pub barriers: u64,
    pub resources_created: u64,
    pub graphics_psos: u64,
    pub mesh_psos: u64,
    pub compute_psos: u64,
    pub state_objects: u64,
    pub add_to_state_objects: u64,
    pub findings: Vec<AuditFinding>,
}

impl fmt::Display for TraceAuditReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "trace-audit: records={} truncated={} dispatches={} mesh={} rays={} indirect={} barriers={} resources={} psos=(gfx={},mesh={},cs={},so={},add_so={})",
            self.records,
            self.truncated,
            self.dispatches,
            self.dispatch_mesh,
            self.dispatch_rays,
            self.execute_indirect,
            self.barriers,
            self.resources_created,
            self.graphics_psos,
            self.mesh_psos,
            self.compute_psos,
            self.state_objects,
            self.add_to_state_objects,
        )?;
        if self.findings.is_empty() {
            writeln!(f, "  0 hazards found.")?;
            return Ok(());
        }
        for item in &self.findings {
            let sev = match item.severity {
                Severity::Error => "ERROR",
                Severity::Warn => "WARN ",
                Severity::Info => "INFO ",
            };
            writeln!(f, "  [{sev}] {} (x{}): {}", item.id, item.count, item.detail)?;
            for s in &item.samples {
                writeln!(f, "          - {s}")?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Counter {
    count: u64,
    samples: Vec<String>,
}

impl Counter {
    fn add(&mut self, sample: impl FnOnce() -> String) {
        self.count += 1;
        if self.samples.len() < MAX_SAMPLES {
            self.samples.push(sample());
        }
    }
}

#[derive(Default)]
struct ListTrack {
    dispatches_since_barrier: u64,
    last_dispatch_pso: u64,
    last_dispatch_uav_vas: HashSet<u64>,
    last_dispatch_tables: HashSet<u64>,
    current_uav_vas: HashMap<u32, u64>,
    current_tables: HashMap<u32, u64>,
    pending_uav_clear: bool,
    pending_blas_build: bool,
    pso: u64,
    has_targets: bool,
    open_queries: HashSet<(u64, u32)>,
    marker_stack: Vec<String>,
}

impl ListTrack {
    fn reset(&mut self, initial_pso: u64) {
        self.dispatches_since_barrier = 0;
        self.last_dispatch_pso = 0;
        self.last_dispatch_uav_vas.clear();
        self.last_dispatch_tables.clear();
        self.current_uav_vas.clear();
        self.current_tables.clear();
        self.pending_uav_clear = false;
        self.pending_blas_build = false;
        self.pso = initial_pso;
        self.has_targets = false;
        self.open_queries.clear();
        self.marker_stack.clear();
    }

    fn marker_label(&self) -> String {
        self.marker_stack
            .last()
            .cloned()
            .unwrap_or_else(|| "-".into())
    }
}

fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn is_typeless_uav_fmt(fmt: u32) -> Option<&'static str> {
    match fmt {
        15 => Some("R32G32_TYPELESS"),
        27 => Some("R8G8B8A8_TYPELESS"),
        39 => Some("R32_TYPELESS"),
        53 => Some("R16_TYPELESS"),
        _ => None,
    }
}

fn is_narrow_float_fmt(fmt: u32) -> Option<&'static str> {
    match fmt {
        10 => Some("R16G16B16A16_FLOAT"),
        26 => Some("R11G11B10_FLOAT"),
        34 => Some("R16G16_FLOAT"),
        54 => Some("R16_FLOAT"),
        67 => Some("R9G9B9E5_SHAREDEXP"),
        _ => None,
    }
}

fn is_integer_dxgi_fmt(fmt: u32) -> bool {
    matches!(
        fmt,
        3 | 4
            | 12
            | 14
            | 17
            | 18
            | 25
            | 30
            | 32
            | 36
            | 38
            | 42
            | 43
            | 50
            | 52
            | 57
            | 59
            | 62
            | 64
    )
}

fn is_dual_source_blend(b: u32) -> bool {
    (16..=19).contains(&b)
}

fn inspect_graphics_pso(
    idx: u64,
    kind: &str,
    blend_bytes: &[u8],
    raster_bytes: &[u8],
    rtv_formats: &[u32],
    dsv_format: u32,
    sample_count: u32,
    sample_mask: u32,
    has_tess: bool,
    has_gs: bool,
    c: &mut BTreeMap<&'static str, Counter>,
) {
    if has_tess {
        c.entry("pso_tessellation").or_default().add(|| format!("rec#{idx} {kind}"));
    }
    if has_gs {
        c.entry("pso_geometry_shader").or_default().add(|| format!("rec#{idx} {kind}"));
    }
    if rtv_formats.is_empty() && dsv_format == 0 {
        c.entry("pso_attachmentless")
            .or_default()
            .add(|| format!("rec#{idx} {kind} sample_count={sample_count}"));
    }
    let sc = sample_count.max(1);
    let full_mask = if sc >= 32 { u32::MAX } else { (1u32 << sc) - 1 };
    if sc > 1 && (sample_mask & full_mask) != full_mask {
        c.entry("pso_msaa_partial_sample_mask")
            .or_default()
            .add(|| format!("rec#{idx} {kind} samples={sc} mask={sample_mask:#x}"));
    }
    if let Ok(blend) = pod::read::<BlendDesc>(blend_bytes) {
        let mut logged_int = false;
        let mut logged_dual = false;
        let mut logged_logic = false;
        for (i, &fmt) in rtv_formats.iter().enumerate().take(8) {
            let rt_idx = if blend.IndependentBlendEnable != 0 { i } else { 0 };
            let rt = blend.RenderTarget[rt_idx];
            if rt.BlendEnable != 0 && is_integer_dxgi_fmt(fmt) && !logged_int {
                logged_int = true;
                c.entry("pso_integer_rt_blend")
                    .or_default()
                    .add(|| format!("rec#{idx} {kind} RT{i} fmt={fmt}"));
            }
            if rt.BlendEnable != 0
                && !logged_dual
                && [rt.SrcBlend, rt.DestBlend, rt.SrcBlendAlpha, rt.DestBlendAlpha]
                    .into_iter()
                    .any(is_dual_source_blend)
            {
                logged_dual = true;
                c.entry("pso_dual_source_blend")
                    .or_default()
                    .add(|| format!("rec#{idx} {kind} RT{i}"));
            }
            if rt.LogicOpEnable != 0 && !logged_logic {
                logged_logic = true;
                c.entry("pso_logic_op")
                    .or_default()
                    .add(|| format!("rec#{idx} {kind} RT{i} op={}", rt.LogicOp));
            }
        }
    }
    if let Ok(rast) = pod::read_prefix::<RasterizerDesc>(raster_bytes) {
        if rast.DepthClipEnable == 0 {
            c.entry("pso_depth_clip_disabled")
                .or_default()
                .add(|| format!("rec#{idx} {kind}"));
        }
    }
}

fn inspect_resource(
    idx: u64,
    id: u64,
    desc: &ResourceDesc,
    c: &mut BTreeMap<&'static str, Counter>,
) {
    let allow_uav = (desc.Flags & RES_FLAG_ALLOW_UNORDERED_ACCESS) != 0;
    if allow_uav {
        if let Some(name) = is_typeless_uav_fmt(desc.Format) {
            c.entry("res_typeless_uav").or_default().add(|| {
                format!(
                    "rec#{idx} res={id:#x} {} {name} {}x{}x{}",
                    desc.dimension_name(),
                    desc.Width,
                    desc.Height,
                    desc.DepthOrArraySize
                )
            });
        }
        if desc.Dimension == 4 {
            c.entry("res_tex3d_uav").or_default().add(|| {
                format!(
                    "rec#{idx} res={id:#x} fmt={} {}x{}x{}",
                    desc.Format, desc.Width, desc.Height, desc.DepthOrArraySize
                )
            });
        }
        if let Some(name) = is_narrow_float_fmt(desc.Format) {
            c.entry("res_narrow_float_uav").or_default().add(|| {
                format!(
                    "rec#{idx} res={id:#x} {} {name} {}x{}x{}",
                    desc.dimension_name(),
                    desc.Width,
                    desc.Height,
                    desc.DepthOrArraySize
                )
            });
        }
    }
    if (desc.Flags & RES_FLAG_ALLOW_SIMULTANEOUS_ACCESS) != 0 && desc.Dimension != 1 {
        c.entry("res_simultaneous_access_texture")
            .or_default()
            .add(|| format!("rec#{idx} res={id:#x} {}", desc.dimension_name()));
    }
    if (desc.Flags & RES_FLAG_ALLOW_CROSS_ADAPTER) != 0 {
        c.entry("res_cross_adapter")
            .or_default()
            .add(|| format!("rec#{idx} res={id:#x}"));
    }
    if (desc.Flags & RES_FLAG_DENY_SHADER_RESOURCE) != 0 && allow_uav {
        c.entry("res_uav_deny_srv")
            .or_default()
            .add(|| format!("rec#{idx} res={id:#x}"));
    }
}

/// Audit a raw `AW2DTRC` trace buffer for barrier, view, resource, and PSO hazards.
pub fn audit(data: &[u8], until: Option<u64>) -> Result<TraceAuditReport, TraceError> {
    let mut reader = Reader::new(data)?;
    let mut rep = TraceAuditReport::default();
    let mut counters: BTreeMap<&'static str, Counter> = BTreeMap::new();
    let mut lists: HashMap<u64, ListTrack> = HashMap::new();
    let mut open_splits: HashMap<(u64, u32), u64> = HashMap::new();
    let mut placed_by_heap: HashMap<u64, Vec<(u64, u64, u64)>> = HashMap::new();
    let mut saw_aliasing_or_discard = false;

    for rec in &mut reader {
        let rec = rec?;
        if until.is_some_and(|u| rec.index >= u) {
            break;
        }
        rep.records += 1;
        let idx = rec.index;
        match rec.call {
            Call::CreateCommandList {
                list, initial_pso, ..
            } => {
                lists.entry(list).or_default().reset(initial_pso);
            }
            Call::Reset { list, pso, .. } => {
                lists.entry(list).or_default().reset(pso);
            }
            Call::Close { list } => {
                if let Some(lt) = lists.get_mut(&list) {
                    if !lt.open_queries.is_empty() {
                        counters
                            .entry("unclosed_query_on_close")
                            .or_default()
                            .add(|| {
                                format!(
                                    "rec#{idx} list={list:#x} open_queries={}",
                                    lt.open_queries.len()
                                )
                            });
                        lt.open_queries.clear();
                    }
                }
            }
            Call::ClearState { list, pso } => {
                lists.entry(list).or_default().pso = pso;
            }
            Call::Marker { list, kind, text } => {
                let lt = lists.entry(list).or_default();
                match kind {
                    0 => lt.marker_stack.push(text.to_string()),
                    1 => {
                        lt.marker_stack.pop();
                    }
                    _ => {}
                }
            }
            Call::CreateCommittedResource { resource, desc, .. }
            | Call::CreateReservedResource { resource, desc, .. } => {
                rep.resources_created += 1;
                if let Ok(d) = pod::read_prefix::<ResourceDesc>(desc) {
                    inspect_resource(idx, resource, &d, &mut counters);
                }
            }
            Call::CreatePlacedResource {
                resource,
                heap,
                offset,
                desc,
                ..
            } => {
                rep.resources_created += 1;
                if let Ok(d) = pod::read_prefix::<ResourceDesc>(desc) {
                    inspect_resource(idx, resource, &d, &mut counters);
                    let approx_end = offset.saturating_add(d.Width.max(64 * 1024));
                    let entry = placed_by_heap.entry(heap).or_default();
                    if entry.iter().any(|&(o0, o1, _)| offset < o1 && o0 < approx_end) {
                        counters.entry("placed_resource_overlap").or_default().add(|| {
                            format!("rec#{idx} heap={heap:#x} res={resource:#x} off={offset:#x}")
                        });
                    }
                    entry.push((offset, approx_end, resource));
                }
            }
            Call::CreateShaderResourceView {
                resource,
                desc: Some(d),
                ..
            } => {
                // D3D12_SHADER_RESOURCE_VIEW_DESC: Format(0), ViewDimension(4), Shader4ComponentMapping(8),
                // Texture2DArray: MostDetailedMip(12), MipLevels(16), FirstArraySlice(20), ArraySize(24)
                if rd_u32(d, 4) == Some(VIEW_DIM_TEX2DARRAY) && rd_u32(d, 24) == Some(u32::MAX) {
                    counters
                        .entry("view_tex2darray_max_size")
                        .or_default()
                        .add(|| format!("rec#{idx} SRV res={resource:#x}"));
                }
            }
            Call::CreateUnorderedAccessView {
                resource,
                desc: Some(d),
                ..
            } => {
                // D3D12_UNORDERED_ACCESS_VIEW_DESC: Format(0), ViewDimension(4),
                // Texture2DArray: MipSlice(8), FirstArraySlice(12), ArraySize(16)
                if rd_u32(d, 4) == Some(VIEW_DIM_TEX2DARRAY) && rd_u32(d, 16) == Some(u32::MAX) {
                    counters
                        .entry("view_tex2darray_max_size")
                        .or_default()
                        .add(|| format!("rec#{idx} UAV res={resource:#x}"));
                }
            }
            Call::CreateGraphicsPipelineState { desc, .. } => {
                rep.graphics_psos += 1;
                let rtvs = desc.rtv_formats.to_vec();
                inspect_graphics_pso(
                    idx,
                    "graphics",
                    desc.blend,
                    desc.rasterizer,
                    &rtvs,
                    desc.dsv_format,
                    desc.sample_count,
                    desc.sample_mask,
                    !desc.hs.is_empty() || !desc.ds.is_empty(),
                    !desc.gs.is_empty(),
                    &mut counters,
                );
            }
            Call::CreateMeshPipelineState { desc, .. } => {
                rep.mesh_psos += 1;
                let rtvs = desc.rtv_formats.to_vec();
                inspect_graphics_pso(
                    idx,
                    "mesh",
                    desc.blend,
                    desc.rasterizer,
                    &rtvs,
                    desc.dsv_format,
                    desc.sample_count,
                    desc.sample_mask,
                    false,
                    false,
                    &mut counters,
                );
            }
            Call::CreateComputePipelineState { .. } => rep.compute_psos += 1,
            Call::CreateStateObject { .. } => rep.state_objects += 1,
            Call::AddToStateObject {
                base,
                num_exports,
                num_hit_groups,
                ..
            } => {
                rep.add_to_state_objects += 1;
                counters.entry("dxr_add_to_state_object").or_default().add(|| {
                    format!("rec#{idx} base={base:#x} exports={num_exports} hit_groups={num_hit_groups}")
                });
            }
            Call::DiscardResource { .. } => {
                saw_aliasing_or_discard = true;
            }
            Call::SetPipelineState { list, pso } => {
                lists.entry(list).or_default().pso = pso;
            }
            Call::SetRootView {
                list,
                compute: true,
                param,
                kind: 2,
                gpu_va,
            } => {
                let lt = lists.entry(list).or_default();
                if gpu_va == 0 {
                    lt.current_uav_vas.remove(&param);
                } else {
                    lt.current_uav_vas.insert(param, gpu_va);
                }
            }
            Call::SetRootDescriptorTable {
                list,
                compute: true,
                param,
                gpu_handle,
            } => {
                let lt = lists.entry(list).or_default();
                if gpu_handle == 0 {
                    lt.current_tables.remove(&param);
                } else {
                    lt.current_tables.insert(param, gpu_handle);
                }
            }
            Call::SetComputeRootSignature { list, .. } => {
                let lt = lists.entry(list).or_default();
                lt.current_uav_vas.clear();
                lt.current_tables.clear();
            }
            Call::OMSetRenderTargets { list, rtvs, dsv } => {
                lists.entry(list).or_default().has_targets = !rtvs.0.is_empty() || dsv != 0;
            }
            Call::ClearUnorderedAccessViewUint { list, .. }
            | Call::ClearUnorderedAccessViewFloat { list, .. } => {
                lists.entry(list).or_default().pending_uav_clear = true;
            }
            Call::BuildRaytracingAccelerationStructure { list, .. } => {
                lists.entry(list).or_default().pending_blas_build = true;
            }
            Call::ResourceBarrier { list, barriers } => {
                let lt = lists.entry(list).or_default();
                lt.dispatches_since_barrier = 0;
                lt.last_dispatch_uav_vas.clear();
                lt.last_dispatch_tables.clear();
                lt.pending_uav_clear = false;
                let mut seen_batch: HashSet<(u32, u32, u64, u32)> = HashSet::new();
                for chunk in barriers.chunks_exact(32) {
                    rep.barriers += 1;
                    let ty = rd_u32(chunk, 0).unwrap_or(u32::MAX);
                    let flags = rd_u32(chunk, 4).unwrap_or(0);
                    match ty {
                        BARRIER_TYPE_TRANSITION => {
                            let res = rd_u64(chunk, 8).unwrap_or(0);
                            let sub = rd_u32(chunk, 16).unwrap_or(0);
                            let s0 = rd_u32(chunk, 20).unwrap_or(0);
                            let s1 = rd_u32(chunk, 24).unwrap_or(0);
                            if res != 0 && !seen_batch.insert((ty, flags, res, sub)) {
                                counters.entry("duplicate_batch_barrier").or_default().add(|| {
                                    format!("rec#{idx} res={res:#x} sub={sub}")
                                });
                            }
                            if s0 == s1 {
                                counters.entry("redundant_transition").or_default().add(|| {
                                    format!("rec#{idx} res={res:#x} state={s0:#x}")
                                });
                                if s0 == STATE_UNORDERED_ACCESS {
                                    counters
                                        .entry("uav_to_uav_transition")
                                        .or_default()
                                        .add(|| format!("rec#{idx} res={res:#x}"));
                                }
                            }
                            if (flags & BARRIER_FLAG_BEGIN_ONLY) != 0 && res != 0 {
                                open_splits.insert((res, sub), idx);
                            } else if (flags & BARRIER_FLAG_END_ONLY) != 0 && res != 0 {
                                if open_splits.remove(&(res, sub)).is_none() {
                                    counters.entry("unmatched_split_end").or_default().add(|| {
                                        format!("rec#{idx} res={res:#x} sub={sub}")
                                    });
                                }
                            }
                        }
                        BARRIER_TYPE_ALIASING => {
                            saw_aliasing_or_discard = true;
                        }
                        BARRIER_TYPE_UAV => {
                            let res = rd_u64(chunk, 8).unwrap_or(0);
                            lt.pending_blas_build = false;
                            if res == 0 {
                                counters.entry("global_uav_barrier").or_default().add(|| {
                                    format!("rec#{idx} list={list:#x}")
                                });
                            }
                            if !seen_batch.insert((ty, flags, res, 0)) {
                                counters.entry("duplicate_batch_barrier").or_default().add(|| {
                                    format!("rec#{idx} UAV res={res:#x}")
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Call::Dispatch { list, x, y, z } => {
                rep.dispatches += 1;
                if x == 0 || y == 0 || z == 0 {
                    counters
                        .entry("zero_sized_dispatch")
                        .or_default()
                        .add(|| format!("rec#{idx} Dispatch({x},{y},{z})"));
                    continue;
                }
                let lt = lists.entry(list).or_default();
                if lt.pending_uav_clear {
                    counters
                        .entry("uav_clear_then_dispatch_no_barrier")
                        .or_default()
                        .add(|| {
                            format!("rec#{idx} list={list:#x} marker={}", lt.marker_label())
                        });
                    lt.pending_uav_clear = false;
                }
                let cur_vas: HashSet<u64> = lt.current_uav_vas.values().copied().collect();
                let cur_tables: HashSet<u64> = lt.current_tables.values().copied().collect();
                if lt.dispatches_since_barrier > 0 {
                    let shared_va = cur_vas
                        .iter()
                        .copied()
                        .find(|va| lt.last_dispatch_uav_vas.contains(va));
                    let shared_table = cur_tables
                        .iter()
                        .copied()
                        .find(|h| lt.last_dispatch_tables.contains(h));
                    if let Some(va) = shared_va {
                        counters
                            .entry("dispatch_pair_shared_root_uav_no_barrier")
                            .or_default()
                            .add(|| {
                                format!(
                                    "rec#{idx} pso {:#x}->{:#x} va={va:#x} marker={}",
                                    lt.last_dispatch_pso,
                                    lt.pso,
                                    lt.marker_label()
                                )
                            });
                    } else if let Some(h) = shared_table {
                        counters
                            .entry("dispatch_pair_shared_table_no_barrier")
                            .or_default()
                            .add(|| {
                                format!(
                                    "rec#{idx} pso {:#x}->{:#x} table={h:#x} marker={}",
                                    lt.last_dispatch_pso,
                                    lt.pso,
                                    lt.marker_label()
                                )
                            });
                    }
                    counters
                        .entry("consecutive_dispatch_no_barrier")
                        .or_default()
                        .add(|| {
                            format!(
                                "rec#{idx} list={list:#x} pso {:#x}->{:#x} marker={}",
                                lt.last_dispatch_pso,
                                lt.pso,
                                lt.marker_label()
                            )
                        });
                }
                lt.dispatches_since_barrier += 1;
                lt.last_dispatch_pso = lt.pso;
                lt.last_dispatch_uav_vas.extend(cur_vas);
                lt.last_dispatch_tables.extend(cur_tables);
            }
            Call::DispatchMesh { list, x, y, z } => {
                rep.dispatch_mesh += 1;
                if x == 0 || y == 0 || z == 0 {
                    counters
                        .entry("zero_sized_dispatch")
                        .or_default()
                        .add(|| format!("rec#{idx} DispatchMesh({x},{y},{z})"));
                }
                if !lists.entry(list).or_default().has_targets {
                    counters
                        .entry("attachmentless_draw")
                        .or_default()
                        .add(|| format!("rec#{idx} DispatchMesh list={list:#x}"));
                }
            }
            Call::DrawInstanced { list, .. } | Call::DrawIndexedInstanced { list, .. } => {
                let lt = lists.entry(list).or_default();
                lt.dispatches_since_barrier = 0;
                lt.last_dispatch_uav_vas.clear();
                lt.last_dispatch_tables.clear();
                if !lt.has_targets {
                    counters
                        .entry("attachmentless_draw")
                        .or_default()
                        .add(|| format!("rec#{idx} Draw list={list:#x}"));
                }
            }
            Call::DispatchRays {
                list,
                width,
                height,
                depth,
                ..
            } => {
                rep.dispatch_rays += 1;
                if width == 0 || height == 0 || depth == 0 {
                    counters
                        .entry("zero_sized_dispatch")
                        .or_default()
                        .add(|| format!("rec#{idx} DispatchRays({width},{height},{depth})"));
                }
                let lt = lists.entry(list).or_default();
                if lt.pending_blas_build {
                    counters
                        .entry("blas_build_then_dispatch_rays_no_uav_barrier")
                        .or_default()
                        .add(|| format!("rec#{idx} list={list:#x}"));
                    lt.pending_blas_build = false;
                }
            }
            Call::ExecuteIndirect { list, count, .. } => {
                rep.execute_indirect += 1;
                if count != 0 {
                    counters
                        .entry("execute_indirect_with_count_buffer")
                        .or_default()
                        .add(|| format!("rec#{idx} list={list:#x} count_buf={count:#x}"));
                }
            }
            Call::SetPredication { list, buffer, .. } if buffer != 0 => {
                counters
                    .entry("predicated_commands")
                    .or_default()
                    .add(|| format!("rec#{idx} list={list:#x} buf={buffer:#x}"));
            }
            Call::BeginQuery {
                list,
                heap,
                index,
                ..
            } => {
                lists.entry(list).or_default().open_queries.insert((heap, index));
            }
            Call::EndQuery {
                list,
                heap,
                index,
                ..
            } => {
                lists.entry(list).or_default().open_queries.remove(&(heap, index));
            }
            _ => {}
        }
    }
    rep.truncated = reader.truncated();

    for ((res, sub), start_idx) in open_splits {
        counters
            .entry("unmatched_split_begin")
            .or_default()
            .add(|| format!("rec#{start_idx} res={res:#x} sub={sub}"));
    }
    if counters.contains_key("placed_resource_overlap") && !saw_aliasing_or_discard {
        let count = counters["placed_resource_overlap"].count;
        counters.entry("placed_overlap_without_aliasing_barrier").or_default().count = count;
    }

    let specs: &[(&'static str, Severity, &'static str)] = &[
        (
            "uav_to_uav_transition",
            Severity::Error,
            "Transition barrier with UAV -> UAV state (invalid D3D12; should be a UAV barrier)",
        ),
        (
            "blas_build_then_dispatch_rays_no_uav_barrier",
            Severity::Error,
            "DispatchRays followed BuildRaytracingAccelerationStructure without an intervening UAV barrier",
        ),
        (
            "pso_integer_rt_blend",
            Severity::Info,
            "Graphics/mesh PSO enables blending on an integer RTV format (sanitized at runtime by resolve_render_targets_and_blend_with while preserving write_mask)",
        ),
        (
            "dispatch_pair_shared_root_uav_no_barrier",
            Severity::Warn,
            "Consecutive dispatches on one command list share a root UAV GPU VA without an intervening ResourceBarrier (races on concurrent Metal 4 compute encoders)",
        ),
        (
            "uav_clear_then_dispatch_no_barrier",
            Severity::Warn,
            "Dispatch followed ClearUnorderedAccessView* without an intervening ResourceBarrier",
        ),
        (
            "dispatch_pair_shared_table_no_barrier",
            Severity::Info,
            "Consecutive dispatches share a compute descriptor table handle without an intervening ResourceBarrier (inspect with PORT_DIAG_HAZARD_AUDIT)",
        ),
        (
            "consecutive_dispatch_no_barrier",
            Severity::Info,
            "Consecutive dispatches on one command list with zero intervening ResourceBarrier",
        ),
        (
            "placed_overlap_without_aliasing_barrier",
            Severity::Warn,
            "Overlapping placed resources on the same heap with zero Aliasing barriers or DiscardResource calls in trace",
        ),
        (
            "unmatched_split_begin",
            Severity::Warn,
            "Split BEGIN_ONLY transition barrier without a matching END_ONLY in trace",
        ),
        (
            "unmatched_split_end",
            Severity::Info,
            "Split END_ONLY transition barrier without a prior BEGIN_ONLY (may have started before trace window)",
        ),
        (
            "unclosed_query_on_close",
            Severity::Warn,
            "Command list closed with an active BeginQuery lacking EndQuery",
        ),
        (
            "view_tex2darray_max_size",
            Severity::Warn,
            "Texture2DArray SRV/UAV uses ArraySize == u32::MAX sentinel",
        ),
        (
            "res_typeless_uav",
            Severity::Warn,
            "Typeless resource created with ALLOW_UNORDERED_ACCESS (requires compatible view format / ShaderAtomic)",
        ),
        (
            "pso_logic_op",
            Severity::Warn,
            "PSO enables LogicOpEnable (not natively supported in Metal blend descriptors)",
        ),
        (
            "pso_dual_source_blend",
            Severity::Warn,
            "PSO uses dual-source blend factors (SRC1_*)",
        ),
        (
            "pso_msaa_partial_sample_mask",
            Severity::Warn,
            "MSAA PSO uses a partial SampleMask",
        ),
        (
            "pso_attachmentless",
            Severity::Warn,
            "PSO declares zero RTVs and no DSV (attachment-less pass)",
        ),
        (
            "attachmentless_draw",
            Severity::Warn,
            "Draw/DispatchMesh issued with zero bound RTVs and no DSV",
        ),
        (
            "pso_depth_clip_disabled",
            Severity::Info,
            "PSO sets DepthClipEnable = 0 (depth clamp mode)",
        ),
        (
            "pso_tessellation",
            Severity::Info,
            "Tessellation (HS/DS) PSO(s) recorded (ensure linked stage options match)",
        ),
        (
            "pso_geometry_shader",
            Severity::Info,
            "Geometry-shader PSO(s) recorded",
        ),
        (
            "dxr_add_to_state_object",
            Severity::Info,
            "AddToStateObject incremental DXR collection merge(s) recorded",
        ),
        (
            "res_tex3d_uav",
            Severity::Info,
            "Texture3D created with ALLOW_UNORDERED_ACCESS (check intra-encoder ordering and slice bounds)",
        ),
        (
            "res_narrow_float_uav",
            Severity::Info,
            "Narrow-float (f16/R11G11B10F/R9G9B9E5) UAV created (subject to hardware finite-overflow probe)",
        ),
        (
            "res_simultaneous_access_texture",
            Severity::Info,
            "Texture created with ALLOW_SIMULTANEOUS_ACCESS",
        ),
        (
            "res_cross_adapter",
            Severity::Info,
            "Resource created with ALLOW_CROSS_ADAPTER",
        ),
        (
            "res_uav_deny_srv",
            Severity::Info,
            "Resource created with both ALLOW_UNORDERED_ACCESS and DENY_SHADER_RESOURCE",
        ),
        (
            "redundant_transition",
            Severity::Info,
            "Transition barrier with identical StateBefore and StateAfter",
        ),
        (
            "duplicate_batch_barrier",
            Severity::Info,
            "Duplicate barrier entry for the same resource/subresource inside one ResourceBarrier call",
        ),
        (
            "global_uav_barrier",
            Severity::Info,
            "Global NULL-resource UAV barrier(s) recorded",
        ),
        (
            "execute_indirect_with_count_buffer",
            Severity::Info,
            "ExecuteIndirect call(s) using a GPU count buffer",
        ),
        (
            "predicated_commands",
            Severity::Info,
            "Non-null SetPredication call(s) recorded",
        ),
        (
            "zero_sized_dispatch",
            Severity::Info,
            "Zero-dimension Dispatch/DispatchMesh/DispatchRays call(s)",
        ),
    ];

    for &(id, severity, detail) in specs {
        if let Some(cnt) = counters.get(id) {
            if cnt.count > 0 {
                rep.findings.push(AuditFinding {
                    id,
                    severity,
                    count: cnt.count,
                    detail: detail.to_string(),
                    samples: cnt.samples.clone(),
                });
            }
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use d3d12_metal::trace::{U64s, Writer};

    fn make_transition(res: u64, sub: u32, s0: u32, s1: u32, flags: u32) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[0..4].copy_from_slice(&BARRIER_TYPE_TRANSITION.to_le_bytes());
        b[4..8].copy_from_slice(&flags.to_le_bytes());
        b[8..16].copy_from_slice(&res.to_le_bytes());
        b[16..20].copy_from_slice(&sub.to_le_bytes());
        b[20..24].copy_from_slice(&s0.to_le_bytes());
        b[24..28].copy_from_slice(&s1.to_le_bytes());
        b
    }

    fn make_uav(res: u64) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[0..4].copy_from_slice(&BARRIER_TYPE_UAV.to_le_bytes());
        b[8..16].copy_from_slice(&res.to_le_bytes());
        b
    }

    #[test]
    fn flags_missing_barriers_typeless_uav_and_max_array_size() {
        let mut buf = Vec::new();
        {
            let mut w = Writer::new(&mut buf).unwrap();
            let desc = ResourceDesc {
                Dimension: 4,
                Width: 160,
                Height: 90,
                DepthOrArraySize: 64,
                MipLevels: 1,
                Format: 39, // R32_TYPELESS
                SampleCount: 1,
                Flags: RES_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let desc_bytes = unsafe {
                std::slice::from_raw_parts(
                    (&desc as *const ResourceDesc).cast::<u8>(),
                    std::mem::size_of::<ResourceDesc>(),
                )
            };
            w.write(
                &Call::CreateCommittedResource {
                    device: 1,
                    resource: 100,
                    heap_properties: &[],
                    heap_flags: 0,
                    desc: desc_bytes,
                    initial_state: 0,
                    clear_value: None,
                    gpu_va: 0x1000,
                },
                0,
            )
            .unwrap();
            let mut uav_desc = [0u8; 24];
            uav_desc[4..8].copy_from_slice(&VIEW_DIM_TEX2DARRAY.to_le_bytes());
            uav_desc[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
            w.write(
                &Call::CreateUnorderedAccessView {
                    resource: 100,
                    counter: 0,
                    desc: Some(&uav_desc),
                    dest: 0x2000,
                },
                0,
            )
            .unwrap();
            w.write(
                &Call::CreateCommandList {
                    list: 10,
                    list_type: 0,
                    allocator: 2,
                    initial_pso: 50,
                    device: 1,
                },
                0,
            )
            .unwrap();
            w.write(
                &Call::SetRootView {
                    list: 10,
                    compute: true,
                    param: 0,
                    kind: 2,
                    gpu_va: 0x9000,
                },
                0,
            )
            .unwrap();
            w.write(&Call::Dispatch { list: 10, x: 1, y: 1, z: 1 }, 0).unwrap();
            w.write(&Call::Dispatch { list: 10, x: 1, y: 1, z: 1 }, 0).unwrap();
            let uav_b = make_uav(100);
            w.write(&Call::ResourceBarrier { list: 10, barriers: &uav_b }, 0).unwrap();
            w.write(&Call::Dispatch { list: 10, x: 1, y: 1, z: 1 }, 0).unwrap();
            let bad_t = make_transition(100, 0, STATE_UNORDERED_ACCESS, STATE_UNORDERED_ACCESS, 0);
            let split = make_transition(100, 1, 0, 0x80, BARRIER_FLAG_BEGIN_ONLY);
            let mut both = Vec::new();
            both.extend_from_slice(&bad_t);
            both.extend_from_slice(&split);
            w.write(&Call::ResourceBarrier { list: 10, barriers: &both }, 0).unwrap();
            w.write(&Call::OMSetRenderTargets { list: 10, rtvs: U64s(&[]), dsv: 0 }, 0).unwrap();
            w.write(&Call::DrawInstanced { list: 10, vertex_count: 3, instance_count: 1, start_vertex: 0, start_instance: 0 }, 0).unwrap();
        }
        let rep = audit(&buf, None).unwrap();
        let has = |id: &str| rep.findings.iter().any(|f| f.id == id);
        assert!(has("res_typeless_uav"), "{rep}");
        assert!(has("res_tex3d_uav"), "{rep}");
        assert!(has("view_tex2darray_max_size"), "{rep}");
        assert_eq!(
            rep.findings
                .iter()
                .find(|f| f.id == "dispatch_pair_shared_root_uav_no_barrier")
                .map(|f| f.count),
            Some(1),
            "{rep}"
        );
        assert!(has("uav_to_uav_transition"), "{rep}");
        assert!(has("unmatched_split_begin"), "{rep}");
        assert!(has("attachmentless_draw"), "{rep}");
    }
}
