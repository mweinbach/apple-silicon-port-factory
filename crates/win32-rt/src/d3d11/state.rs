//! Direct3D 11 shader objects, fixed-function state objects, queries,
//! deferred command lists, and canonical D3D11->D3D12 root signatures.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use d3d12_metal::metal::pipeline::{msc_used_resources, ComputePipeline, GraphicsPipeline};
use d3d12_metal::metal::query::QueryHeap;
use d3d12_metal::metal::resource::Resource as MtlResource;
use d3d12_metal::metal::views;
use dxil_metal::root_signature::{
    flags as rs_flags, DescriptorRange, DescriptorRangeType, RootParameter, RootParameterKind,
    RootSignature, RootSignatureDesc, RootSignatureVersion,
};
use dxil_metal::{CompiledShader, InputElement};

use crate::types::*;

use super::com::*;
use super::context::{ComRef, RecordedCmd};
use super::device::DeviceCore;
use super::sm5;
use super::types::*;

// ---------------------------------------------------------------------------
// Canonical D3D11 Root Signatures (flat register tables for VS/PS and CS)
// ---------------------------------------------------------------------------

/// Descriptor counts per D3D11 shader stage in our canonical root signatures.
pub const RS_CBV_COUNT: u32 = D3D11_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32; // 14
pub const RS_SRV_COUNT: u32 = D3D11_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32; // 128
pub const RS_UAV_COUNT: u32 = D3D11_PS_CS_UAV_REGISTER_COUNT as u32; // 8
pub const RS_SAMPLER_COUNT: u32 = D3D11_COMMONSHADER_SAMPLER_SLOT_COUNT as u32; // 16

pub const VS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT; // 142
pub const PS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT + RS_UAV_COUNT; // 150
pub const GS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT; // 142
pub const HS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT; // 142
pub const DS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT; // 142
pub const CS_RES_TABLE_LEN: u32 = RS_CBV_COUNT + RS_SRV_COUNT + RS_UAV_COUNT; // 150

fn range(ty: DescriptorRangeType, n: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: ty,
        num_descriptors: n,
        base_shader_register: 0,
        register_space: 0,
        flags: if ty == DescriptorRangeType::Sampler {
            rs_flags::RANGE_V1_0_DEFAULT_SAMPLER
        } else {
            rs_flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
        },
        offset_in_descriptors_from_table_start: rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
    }
}

/// Canonical Graphics root signature:
/// - Param 0 (VS): `[CBV b0..13, SRV t0..127]`
/// - Param 1 (VS): `[Sampler s0..15]`
/// - Param 2 (PS): `[CBV b0..13, SRV t0..127, UAV u0..7]`
/// - Param 3 (PS): `[Sampler s0..15]`
/// - Param 4 (GS): `[CBV b0..13, SRV t0..127]`
/// - Param 5 (GS): `[Sampler s0..15]`
/// - Param 6 (HS): `[CBV b0..13, SRV t0..127]`
/// - Param 7 (HS): `[Sampler s0..15]`
/// - Param 8 (DS): `[CBV b0..13, SRV t0..127]`
/// - Param 9 (DS): `[Sampler s0..15]`
pub fn build_graphics_root_signature() -> Arc<RootSignature> {
    let desc = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                ]),
                visibility: 1, // VERTEX
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 1, // VERTEX
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                    range(DescriptorRangeType::Uav, RS_UAV_COUNT),
                ]),
                visibility: 5, // PIXEL
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 5, // PIXEL
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                ]),
                visibility: 4, // GEOMETRY
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 4, // GEOMETRY
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                ]),
                visibility: 2, // HULL
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 2, // HULL
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                ]),
                visibility: 3, // DOMAIN
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 3, // DOMAIN
            },
        ],
        static_samplers: Vec::new(),
        flags: rs_flags::ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    RootSignature::new_deferred(desc)
}

/// Canonical Compute root signature:
/// - Param 0 (ALL): `[CBV b0..13, SRV t0..127, UAV u0..7]`
/// - Param 1 (ALL): `[Sampler s0..15]`
pub fn build_compute_root_signature() -> Arc<RootSignature> {
    let desc = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    range(DescriptorRangeType::Cbv, RS_CBV_COUNT),
                    range(DescriptorRangeType::Srv, RS_SRV_COUNT),
                    range(DescriptorRangeType::Uav, RS_UAV_COUNT),
                ]),
                visibility: 0, // ALL
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, RS_SAMPLER_COUNT)]),
                visibility: 0, // ALL
            },
        ],
        static_samplers: Vec::new(),
        flags: 0,
    };
    RootSignature::new_deferred(desc)
}

// ---------------------------------------------------------------------------
// Per-stage descriptor usage in the canonical tables above
// ---------------------------------------------------------------------------

/// Reflected descriptor slots accessed by one compiled shader stage within our
/// canonical D3D11 root signatures (`[CBV b0..13, SRV t0..127, (UAV u0..7)]` +
/// `[Sampler s0..15]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageUsage {
    pub cbv_mask: u16,
    pub srv_mask: u128,
    pub uav_mask: u8,
    pub samp_mask: u16,
    pub res_table_len: u32,
    pub samp_table_len: u32,
}

impl StageUsage {
    pub const EMPTY: Self = Self {
        cbv_mask: 0,
        srv_mask: 0,
        uav_mask: 0,
        samp_mask: 0,
        res_table_len: 0,
        samp_table_len: 0,
    };

    pub fn full(max_res_len: u32, has_uavs: bool) -> Self {
        Self {
            cbv_mask: (1u16 << RS_CBV_COUNT) - 1,
            srv_mask: u128::MAX,
            uav_mask: if has_uavs { u8::MAX } else { 0 },
            samp_mask: u16::MAX,
            res_table_len: max_res_len,
            samp_table_len: RS_SAMPLER_COUNT,
        }
    }

    pub fn from_compiled_shader(
        sh: &CompiledShader,
        res_param: u32,
        samp_param: u32,
        max_res_len: u32,
        has_uavs: bool,
    ) -> Self {
        // A native stage has no MSC table-index contract. Without the original
        // declarations even a well-formed empty UsedResources is inconclusive.
        if sh.producer.is_native() {
            return Self::full(max_res_len, has_uavs);
        }
        let Some(used) = msc_used_resources(sh.reflection.json.as_str()) else {
            return Self::full(max_res_len, has_uavs);
        };
        let mut out = Self::EMPTY;
        for u in used {
            if !u.is_in_grs {
                continue;
            }
            if u.binding_index == res_param {
                if u.table_length == 0 {
                    continue;
                }
                if u.table_start_index == u32::MAX || u.table_length == u32::MAX {
                    out.cbv_mask = (1u16 << RS_CBV_COUNT) - 1;
                    out.srv_mask = u128::MAX;
                    out.uav_mask = if has_uavs { u8::MAX } else { 0 };
                    out.res_table_len = max_res_len;
                    continue;
                }
                let end = u.table_start_index.saturating_add(u.table_length).min(max_res_len);
                out.include_range(false, u.table_start_index, end, has_uavs);
            } else if u.binding_index == samp_param {
                if u.table_length == 0 {
                    continue;
                }
                if u.table_start_index == u32::MAX || u.table_length == u32::MAX {
                    out.samp_mask = u16::MAX;
                    out.samp_table_len = RS_SAMPLER_COUNT;
                    continue;
                }
                let end = u.table_start_index.saturating_add(u.table_length).min(RS_SAMPLER_COUNT);
                out.include_range(true, u.table_start_index, end, has_uavs);
            }
        }
        out
    }

    fn include_range(&mut self, sampler: bool, start: u32, end: u32, has_uavs: bool) {
        if sampler {
            self.samp_table_len = self.samp_table_len.max(end);
            for idx in start..end {
                self.samp_mask |= 1u16 << idx;
            }
        } else {
            self.res_table_len = self.res_table_len.max(end);
            for idx in start..end {
                if idx < RS_CBV_COUNT {
                    self.cbv_mask |= 1u16 << idx;
                } else if idx < VS_RES_TABLE_LEN {
                    self.srv_mask |= 1u128 << (idx - RS_CBV_COUNT);
                } else if has_uavs && idx < PS_RES_TABLE_LEN {
                    self.uav_mask |= 1u8 << (idx - VS_RES_TABLE_LEN);
                }
            }
        }
    }

    /// These limits are known before linking, unless class specialization
    /// still has to remap the original registers.
    pub(super) fn declared_slots(resources: &[dxil_metal::dxbc::PsvResource], has_uavs: bool) -> Result<Self, String> {
        let mut out = Self::EMPTY;
        for r in resources {
            let (file, base, count) = match r.res_type {
                1 => ('s', 0, RS_SAMPLER_COUNT),
                2 => ('b', 0, RS_CBV_COUNT),
                3..=5 => ('t', RS_CBV_COUNT, RS_SRV_COUNT),
                6..=9 => ('u', VS_RES_TABLE_LEN, if has_uavs { RS_UAV_COUNT } else { 0 }),
                _ => return Err(format!("unknown D3D11 resource type {}", r.res_type)),
            };
            if r.space != 0 || r.upper_bound >= count {
                return Err(format!(
                    "D3D11 cannot bind {file}{}..{} in space {} (stage has {count} {file} slots in space 0)",
                    r.lower_bound, r.upper_bound, r.space,
                ));
            }
            out.include_range(file == 's', base + r.lower_bound, base + r.upper_bound + 1, has_uavs);
        }
        Ok(out)
    }

    /// Use every declared slot, including array elements and registers the
    /// optimizer may have removed. Unknown metadata requires the entire table.
    fn from_declarations(sh: &CompiledShader, bytes: &[u8], max_res_len: u32, has_uavs: bool) -> Result<Self, String> {
        let c = dxil_metal::dxbc::Container::parse(bytes).map_err(|e| e.to_string())?;
        let Some(resources) = c.declared_resources() else {
            return Ok(Self::full(max_res_len, has_uavs));
        };
        let out = Self::declared_slots(&resources, has_uavs)?;
        if !d3d12_metal::metal::pipeline::declarations_cover_native_bindings(&resources, sh) {
            return Ok(Self::full(max_res_len, has_uavs));
        }
        Ok(out)
    }

    fn for_stage(
        sh: &CompiledShader, bytes: &[u8], stage: &str, param: u32, has_uavs: bool,
    ) -> Result<Self, String> {
        let max = if has_uavs { PS_RES_TABLE_LEN } else { VS_RES_TABLE_LEN };
        let usage = if sh.producer.is_native() {
            Self::from_declarations(sh, bytes, max, has_uavs).map_err(|e| format!("{stage}: {e}"))?
        } else {
            Self::from_compiled_shader(sh, param, param + 1, max, has_uavs)
        };
        // Report the actual stage installed in a real PSO, including cache hits.
        if log::log_enabled!(target: "d3d11_shader", log::Level::Debug) {
            // The PSO was compiled through this process-wide pipeline.
            if let Ok(pipeline) = dxil_metal::ShaderPipeline::global() {
                log::debug!(target: "d3d11_shader",
                    "D3D11_PSO stage={stage} producer={} key={:032x} backend={:?} namespace={} usage={usage:?}",
                    sh.producer.as_str(), sh.key, pipeline.backend(), pipeline.cache().namespace());
            }
        }
        Ok(usage)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GfxPsoUsage {
    pub vs: StageUsage,
    pub ps: StageUsage,
    pub gs: StageUsage,
    pub hs: StageUsage,
    pub ds: StageUsage,
}

impl GfxPsoUsage {
    /// Conservative compatibility entry point when the original bytes are unavailable.
    pub fn from_pipeline(pso: &GraphicsPipeline) -> Self {
        let mut usage = Self::default();
        for (slot, shader, _, param, uavs) in usage.stages(pso) {
            if let Some(sh) = shader {
                let max = if uavs { PS_RES_TABLE_LEN } else { VS_RES_TABLE_LEN };
                *slot = StageUsage::from_compiled_shader(sh, param, param + 1, max, uavs);
            }
        }
        usage
    }

    pub(super) fn for_draw(pso: &GraphicsPipeline, sources: [Option<&[u8]>; 5]) -> Result<Self, String> {
        let mut usage = Self::default();
        for ((slot, shader, stage, param, uavs), src) in usage.stages(pso).into_iter().zip(sources) {
            if let Some(sh) = shader {
                let bytes = src.ok_or_else(|| format!("D3D11 missing {stage} source for PSO"))?;
                *slot = StageUsage::for_stage(sh, bytes, stage, param, uavs)?;
            }
        }
        Ok(usage)
    }

    fn stages<'a, 'b>(&'a mut self, pso: &'b GraphicsPipeline)
        -> [(&'a mut StageUsage, Option<&'b CompiledShader>, &'static str, u32, bool); 5]
    {
        let [vs, ps, gs, hs, ds] = Self::shaders(pso);
        [
            (&mut self.vs, vs, "vs", 0, false),
            (&mut self.ps, ps, "ps", 2, true),
            (&mut self.gs, gs, "gs", 4, false),
            (&mut self.hs, hs, "hs", 6, false),
            (&mut self.ds, ds, "ds", 8, false),
        ]
    }

    pub(super) fn shaders(pso: &GraphicsPipeline) -> [Option<&CompiledShader>; 5] {
        let tess = pso.tess_emu.as_ref();
        let gs = pso.gs_emu.as_ref().map(|g| g.gs.as_ref())
            .or_else(|| tess.and_then(|t| t.gs.as_deref()));
        [
            Some(&pso.vs),
            pso.ps.as_deref(),
            gs,
            tess.map(|t| t.hs.as_ref()),
            tess.map(|t| t.ds.as_ref()),
        ]
    }
}

pub struct CachedGfxPso {
    pub pso: Arc<GraphicsPipeline>,
    pub usage: GfxPsoUsage,
}

pub struct CachedComputePso {
    pub pso: Arc<ComputePipeline>,
    pub usage: StageUsage,
}

/// Cache-only players may inherit the compiler policy from the namespace.
/// Preserve the legacy MSC path's deferred errors when its tools are absent.
pub(super) fn require_pipeline() -> Result<bool, dxil_metal::Error> {
    use dxil_metal::{BackendKind, CompilerPolicy, ShaderPipeline};
    match ShaderPipeline::global() {
        Ok(p) => Ok(p.policy() != CompilerPolicy::Msc),
        Err(_)
            if matches!(CompilerPolicy::from_env(), Ok(CompilerPolicy::Msc))
                && BackendKind::from_env() != Some(BackendKind::CacheOnly) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Stream Output layout metadata (CreateGeometryShaderWithStreamOutput)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamOutputEntry {
    pub stream: u32,
    /// `None` denotes a padding gap (`D3D11_SO_DECLARATION_ENTRY::SemanticName == NULL`).
    pub semantic_name: Option<String>,
    pub semantic_index: u32,
    pub start_component: u8,
    pub component_count: u8,
    pub output_slot: u8,
    /// Byte offset within the target SO buffer slot record.
    pub byte_offset: u32,
    /// Matched shader output register index (`o<N>`) from DXBC `OSGN`/`OSG5` (`u32::MAX` for gaps).
    pub output_register: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamOutputLayout {
    pub entries: Vec<StreamOutputEntry>,
    /// Effective byte stride per SO buffer slot (`0..4`); `0` when slot has no entries.
    pub buffer_strides: [u32; D3D11_SO_BUFFER_SLOT_COUNT],
    /// Stream index forwarded to the rasterizer (`0..4`) or `D3D11_SO_NO_RASTERIZED_STREAM`.
    pub rasterized_stream: u32,
    /// True when `rasterized_stream == D3D11_SO_NO_RASTERIZED_STREAM`.
    pub rasterization_disabled: bool,
    /// True when created from Vertex/Domain shader bytecode (D3D11 pass-through SO).
    pub is_passthrough: bool,
}

// ---------------------------------------------------------------------------
// ClassLinkage (9 slots) & ClassInstance (11 slots)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ClassLinkageState {
    /// Class types parsed from DXBC `IFCE` chunks of shaders linked to this `ID3D11ClassLinkage`.
    registered_types: HashMap<String, sm5::IfceClassType>,
    /// Class instances parsed from DXBC `IFCE` chunks of shaders linked to this `ID3D11ClassLinkage`.
    registered_instances: HashMap<String, sm5::IfceClassInstance>,
    /// Canonical `InstanceId` for each `(instance_name, instance_index)` retrieved via `GetClassInstance`.
    named_instance_ids: HashMap<(String, u32), u32>,
    next_instance_id: u32,
}

pub struct ClassLinkageInner {
    pub device: Arc<DeviceCore>,
    state: Mutex<ClassLinkageState>,
}

impl ClassLinkageInner {
    pub fn new(device: Arc<DeviceCore>) -> Self {
        Self { device, state: Mutex::new(ClassLinkageState::default()) }
    }

    /// Record real `IFCE` class types and pre-instantiated class instances from a linked shader.
    pub fn register_ifce(&self, ifce: &sm5::IfceMetadata) {
        let mut st = self.state.lock().unwrap();
        for ty in &ifce.class_types {
            st.registered_types.entry(ty.name.clone()).or_insert_with(|| ty.clone());
        }
        for inst in &ifce.class_instances {
            st.registered_instances.entry(inst.name.clone()).or_insert_with(|| inst.clone());
        }
    }
}

pub struct D3d11ClassLinkage {
    pub inner: Arc<ClassLinkageInner>,
}

impl HasDeviceCore for D3d11ClassLinkage {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

pub struct ClassInstanceInner {
    pub device: Arc<DeviceCore>,
    pub desc: D3D11_CLASS_INSTANCE_DESC,
    pub instance_name: String,
    pub type_name: String,
}

impl ClassInstanceInner {
    pub fn to_bound(&self) -> sm5::BoundClassInstance {
        sm5::BoundClassInstance {
            type_name: self.type_name.clone(),
            cb_slot: self.desc.ConstantBuffer,
            cb_vec_offset: self.desc.BaseConstantBufferOffset,
            base_texture: self.desc.BaseTexture,
            base_sampler: self.desc.BaseSampler,
        }
    }
}

pub struct D3d11ClassInstance {
    pub linkage_com: ComRef,
    pub inner: Arc<ClassInstanceInner>,
}

impl HasDeviceCore for D3d11ClassInstance {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe fn write_cstr_out(text: &str, out_buf: *mut u8, buf_len: *mut usize) {
    if buf_len.is_null() {
        return;
    }
    let needed = text.len() + 1;
    if out_buf.is_null() {
        std::ptr::write_unaligned(buf_len, needed);
        return;
    }
    let cap = std::ptr::read_unaligned(buf_len);
    if cap == 0 {
        std::ptr::write_unaligned(buf_len, needed);
        return;
    }
    let copy_len = text.len().min(cap - 1);
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out_buf, copy_len);
    }
    std::ptr::write_unaligned(out_buf.add(copy_len), 0u8);
    std::ptr::write_unaligned(buf_len, copy_len + 1);
}

unsafe extern "win64" fn cl_get_class_instance(
    this: *mut Obj<D3d11ClassLinkage>,
    instance_name: *const u8,
    instance_index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if instance_name.is_null() || out.is_null() {
        return d11_failed!(E_INVALIDARG, "ID3D11ClassLinkage::GetClassInstance: null name or out ptr");
    }
    let name = String::from_utf8_lossy(crate::strings::cstr_slice(instance_name)).into_owned();
    if name.is_empty() {
        return d11_failed!(E_INVALIDARG, "ID3D11ClassLinkage::GetClassInstance: empty instance name");
    }
    let linkage = Obj::get(this);
    let (desc, type_name) = {
        let mut st = linkage.inner.state.lock().unwrap();
        let Some(entry) = st.registered_instances.get(&name).cloned() else {
            return d11_failed!(
                E_FAIL,
                "ID3D11ClassLinkage::GetClassInstance({name:?}, {instance_index}): not found in any linked shader IFCE chunk"
            );
        };
        let (cb_stride, tex_stride, samp_stride) = st
            .registered_types
            .get(&entry.type_name)
            .map(|t| (t.cb_stride as u32, t.texture_count as u32, t.sampler_count as u32))
            .unwrap_or((0, 0, 0));
        let cb_slot = if entry.constant_buffer == u16::MAX { 0 } else { entry.constant_buffer as u32 };
        let cb_vec_off = if entry.constant_buffer == u16::MAX || entry.constant_buffer_offset == u16::MAX {
            0
        } else {
            (entry.constant_buffer_offset as u32)
                .saturating_add(instance_index.saturating_mul(cb_stride))
        };
        let base_tex = if entry.texture == u16::MAX {
            0
        } else {
            (entry.texture as u32).saturating_add(instance_index.saturating_mul(tex_stride))
        };
        let base_samp = if entry.sampler == u16::MAX {
            0
        } else {
            (entry.sampler as u32).saturating_add(instance_index.saturating_mul(samp_stride))
        };
        let instance_id = if let Some(&id) = st.named_instance_ids.get(&(name.clone(), instance_index)) {
            id
        } else {
            let id = st.next_instance_id;
            st.next_instance_id = st.next_instance_id.wrapping_add(1);
            st.named_instance_ids.insert((name.clone(), instance_index), id);
            id
        };
        let desc = D3D11_CLASS_INSTANCE_DESC {
            InstanceId: instance_id,
            InstanceIndex: instance_index,
            TypeId: entry.type_id as u32,
            ConstantBuffer: cb_slot,
            BaseConstantBufferOffset: cb_vec_off,
            BaseTexture: base_tex,
            BaseSampler: base_samp,
            Created: FALSE,
        };
        (desc, entry.type_name)
    };
    let inst = Obj::new(D3d11ClassInstance {
        linkage_com: ComRef::from_borrowed(this as *mut c_void),
        inner: Arc::new(ClassInstanceInner {
            device: linkage.inner.device.clone(),
            desc,
            instance_name: name,
            type_name,
        }),
    });
    std::ptr::write_unaligned(out, inst as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cl_create_class_instance(
    this: *mut Obj<D3d11ClassLinkage>,
    type_name: *const u8,
    cb_offset: u32,
    cb_vector_offset: u32,
    tex_offset: u32,
    samp_offset: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if type_name.is_null() || out.is_null() {
        return d11_failed!(E_INVALIDARG, "ID3D11ClassLinkage::CreateClassInstance: null type name or out ptr");
    }
    let tname = String::from_utf8_lossy(crate::strings::cstr_slice(type_name)).into_owned();
    if tname.is_empty() {
        return d11_failed!(E_INVALIDARG, "ID3D11ClassLinkage::CreateClassInstance: empty type name");
    }
    if cb_offset >= D3D11_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32
        || cb_vector_offset >= D3D11_REQ_CONSTANT_BUFFER_ELEMENT_COUNT
        || tex_offset >= D3D11_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32
        || samp_offset >= D3D11_COMMONSHADER_SAMPLER_SLOT_COUNT as u32
    {
        return d11_failed!(
            E_INVALIDARG,
            "ID3D11ClassLinkage::CreateClassInstance({tname:?}): offset out of range (cb={cb_offset}, vec={cb_vector_offset}, tex={tex_offset}, samp={samp_offset})"
        );
    }
    let linkage = Obj::get(this);
    let desc = {
        let mut st = linkage.inner.state.lock().unwrap();
        let type_id = if !st.registered_types.is_empty() {
            match st.registered_types.get(&tname) {
                Some(t) => t.id as u32,
                None => {
                    return d11_failed!(
                        E_INVALIDARG,
                        "ID3D11ClassLinkage::CreateClassInstance({tname:?}): class type not declared in linked shader IFCE"
                    );
                }
            }
        } else {
            // D3D11 allows calling CreateClassInstance before creating the shader; exact TypeId is
            // matched by `type_name` against each shader's IFCE chunk at specialization time.
            0
        };
        let instance_id = st.next_instance_id;
        st.next_instance_id = st.next_instance_id.wrapping_add(1);
        D3D11_CLASS_INSTANCE_DESC {
            InstanceId: instance_id,
            InstanceIndex: 0,
            TypeId: type_id,
            ConstantBuffer: cb_offset,
            BaseConstantBufferOffset: cb_vector_offset,
            BaseTexture: tex_offset,
            BaseSampler: samp_offset,
            Created: TRUE,
        }
    };
    let inst = Obj::new(D3d11ClassInstance {
        linkage_com: ComRef::from_borrowed(this as *mut c_void),
        inner: Arc::new(ClassInstanceInner {
            device: linkage.inner.device.clone(),
            desc,
            instance_name: String::new(),
            type_name: tname,
        }),
    });
    std::ptr::write_unaligned(out, inst as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ci_get_class_linkage(this: *mut Obj<D3d11ClassInstance>, out: *mut *mut c_void) {
    Obj::get(this).linkage_com.copy_out(out);
}

unsafe extern "win64" fn ci_get_desc(this: *mut Obj<D3d11ClassInstance>, out: *mut D3D11_CLASS_INSTANCE_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc);
    }
}

unsafe extern "win64" fn ci_get_instance_name(
    this: *mut Obj<D3d11ClassInstance>,
    out_name: *mut u8,
    buf_len: *mut usize,
) {
    write_cstr_out(&Obj::get(this).inner.instance_name, out_name, buf_len);
}

unsafe extern "win64" fn ci_get_type_name(
    this: *mut Obj<D3d11ClassInstance>,
    out_name: *mut u8,
    buf_len: *mut usize,
) {
    write_cstr_out(&Obj::get(this).inner.type_name, out_name, buf_len);
}

static CLASS_LINKAGE_CLASS: OnceLock<Class> = OnceLock::new();
static CLASS_INSTANCE_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11ClassLinkage {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&CLASS_LINKAGE_CLASS, || {
            let mut s = child_slots::<D3d11ClassLinkage>();
            s.push(("GetClassInstance", Some(cl_get_class_instance as *const ())));
            s.push(("CreateClassInstance", Some(cl_create_class_instance as *const ())));
            debug_assert_eq!(s.len(), 9);
            Class {
                name: "ID3D11ClassLinkage",
                vtbl: build_vtable("ID3D11ClassLinkage", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11ClassLinkage],
            }
        })
    }
}

impl ComClass for D3d11ClassInstance {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&CLASS_INSTANCE_CLASS, || {
            let mut s = child_slots::<D3d11ClassInstance>();
            s.push(("GetClassLinkage", Some(ci_get_class_linkage as *const ())));
            s.push(("GetDesc", Some(ci_get_desc as *const ())));
            s.push(("GetInstanceName", Some(ci_get_instance_name as *const ())));
            s.push(("GetTypeName", Some(ci_get_type_name as *const ())));
            debug_assert_eq!(s.len(), 11);
            Class {
                name: "ID3D11ClassInstance",
                vtbl: build_vtable("ID3D11ClassInstance", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11ClassInstance],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Shaders: VertexShader, PixelShader, ComputeShader (7 slots each)
// ---------------------------------------------------------------------------

pub fn hash_class_instance_slice(instances: &[Option<Arc<ClassInstanceInner>>], h: &mut u64) {
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(h, instances.len() as u64);
    for inst in instances {
        match inst {
            None => mix(h, 0xFFFF_FFFF_FFFF_FFFE),
            Some(ci) => {
                mix(h, 1);
                for &b in ci.type_name.as_bytes() {
                    mix(h, b as u64);
                }
                mix(h, 0xff);
                mix(h, ci.desc.ConstantBuffer as u64);
                mix(h, ci.desc.BaseConstantBufferOffset as u64);
                mix(h, ci.desc.BaseTexture as u64);
                mix(h, ci.desc.BaseSampler as u64);
            }
        }
    }
}

pub struct ShaderBlob {
    pub device: Arc<DeviceCore>,
    pub id: u32,
    pub bytecode: Vec<u8>,
    pub hash: u128,
    pub stream_output: Option<StreamOutputLayout>,
    pub class_linkage: Option<Arc<ClassLinkageInner>>,
    pub ifce: Option<sm5::IfceMetadata>,
    pub gs_meta: sm5::GsMetadata,
}

impl ShaderBlob {
    pub fn has_dynamic_linkage(&self) -> bool {
        self.ifce.as_ref().is_some_and(|i| i.interface_slot_count > 0)
    }

    pub fn specialize_for(
        &self,
        bound: &[Option<Arc<ClassInstanceInner>>],
    ) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let Some(ref ifce) = self.ifce else {
            return Ok(std::borrow::Cow::Borrowed(&self.bytecode));
        };
        if ifce.interface_slot_count == 0 {
            return Ok(std::borrow::Cow::Borrowed(&self.bytecode));
        }
        let bound_vec: Vec<Option<sm5::BoundClassInstance>> =
            bound.iter().map(|o| o.as_ref().map(|ci| ci.to_bound())).collect();
        let specialized = sm5::specialize_linked_sm5(&self.bytecode, ifce, &bound_vec)?;
        Ok(std::borrow::Cow::Owned(specialized))
    }
}

pub struct ComputeShaderInner {
    pub device: Arc<DeviceCore>,
    pub bytecode: Vec<u8>,
    pub hash: u128,
    pub class_linkage: Option<Arc<ClassLinkageInner>>,
    pub ifce: Option<sm5::IfceMetadata>,
    pso: OnceLock<Result<Arc<CachedComputePso>, String>>,
    linked_psos: Mutex<HashMap<u64, Arc<CachedComputePso>>>,
}

impl ComputeShaderInner {
    pub fn new(
        device: Arc<DeviceCore>,
        bytecode: Vec<u8>,
        class_linkage: Option<Arc<ClassLinkageInner>>,
        ifce: Option<sm5::IfceMetadata>,
    ) -> Self {
        let hash = dxil_metal::hash::hash128(&bytecode);
        Self {
            device,
            bytecode,
            hash,
            class_linkage,
            ifce,
            pso: OnceLock::new(),
            linked_psos: Mutex::new(HashMap::new()),
        }
    }

    pub fn pipeline(&self) -> Result<Arc<CachedComputePso>, String> {
        self.pso
            .get_or_init(|| {
                let pso = Arc::new(ComputePipeline::new(
                    self.device.compute_rs.clone(),
                    &self.bytecode,
                    &format!("d3d11_cs_{:016x}", self.hash as u64),
                )?);
                let usage = StageUsage::for_stage(&pso.shader, &self.bytecode, "cs", 0, true)?;
                Ok(Arc::new(CachedComputePso { pso, usage }))
            })
            .clone()
    }

    pub fn pipeline_for_instances(
        &self,
        bound: &[Option<Arc<ClassInstanceInner>>],
    ) -> Result<Arc<CachedComputePso>, String> {
        let Some(ref ifce) = self.ifce else {
            return self.pipeline();
        };
        if ifce.interface_slot_count == 0 {
            return self.pipeline();
        }
        let mut key = 0xcbf2_9ce4_8422_2325u64;
        let used = &bound[..bound.len().min(ifce.interface_slot_count as usize)];
        hash_class_instance_slice(used, &mut key);
        if let Some(cached) = self.linked_psos.lock().unwrap().get(&key).cloned() {
            return Ok(cached);
        }
        let bound_vec: Vec<Option<sm5::BoundClassInstance>> =
            bound.iter().map(|o| o.as_ref().map(|ci| ci.to_bound())).collect();
        let specialized = sm5::specialize_linked_sm5(&self.bytecode, ifce, &bound_vec)?;
        let pso = Arc::new(ComputePipeline::new(
            self.device.compute_rs.clone(),
            &specialized,
            &format!("d3d11_cs_{:016x}_cl_{:016x}", self.hash as u64, key),
        )?);
        let usage = StageUsage::for_stage(&pso.shader, &specialized, "cs", 0, true)?;
        let cached = Arc::new(CachedComputePso { pso, usage });
        self.linked_psos.lock().unwrap().insert(key, cached.clone());
        Ok(cached)
    }
}

pub struct D3d11VertexShader {
    pub inner: Arc<ShaderBlob>,
}
pub struct D3d11HullShader {
    pub inner: Arc<ShaderBlob>,
}
pub struct D3d11DomainShader {
    pub inner: Arc<ShaderBlob>,
}
pub struct D3d11GeometryShader {
    pub inner: Arc<ShaderBlob>,
}
pub struct D3d11PixelShader {
    pub inner: Arc<ShaderBlob>,
}
pub struct D3d11ComputeShader {
    pub inner: Arc<ComputeShaderInner>,
}

impl HasDeviceCore for D3d11VertexShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}
impl HasDeviceCore for D3d11HullShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}
impl HasDeviceCore for D3d11DomainShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}
impl HasDeviceCore for D3d11GeometryShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}
impl HasDeviceCore for D3d11PixelShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}
impl HasDeviceCore for D3d11ComputeShader {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

static VS_CLASS: OnceLock<Class> = OnceLock::new();
static HS_CLASS: OnceLock<Class> = OnceLock::new();
static DOMAIN_SHADER_CLASS: OnceLock<Class> = OnceLock::new();
static GS_CLASS: OnceLock<Class> = OnceLock::new();
static PS_CLASS: OnceLock<Class> = OnceLock::new();
static CS_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11VertexShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&VS_CLASS, || {
            let s = child_slots::<D3d11VertexShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11VertexShader",
                vtbl: build_vtable("ID3D11VertexShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11VertexShader],
            }
        })
    }
}

impl ComClass for D3d11HullShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&HS_CLASS, || {
            let s = child_slots::<D3d11HullShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11HullShader",
                vtbl: build_vtable("ID3D11HullShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11HullShader],
            }
        })
    }
}

impl ComClass for D3d11DomainShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&DOMAIN_SHADER_CLASS, || {
            let s = child_slots::<D3d11DomainShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11DomainShader",
                vtbl: build_vtable("ID3D11DomainShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11DomainShader],
            }
        })
    }
}

impl ComClass for D3d11GeometryShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&GS_CLASS, || {
            let s = child_slots::<D3d11GeometryShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11GeometryShader",
                vtbl: build_vtable("ID3D11GeometryShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11GeometryShader],
            }
        })
    }
}

impl ComClass for D3d11PixelShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&PS_CLASS, || {
            let s = child_slots::<D3d11PixelShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11PixelShader",
                vtbl: build_vtable("ID3D11PixelShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11PixelShader],
            }
        })
    }
}

impl ComClass for D3d11ComputeShader {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&CS_CLASS, || {
            let s = child_slots::<D3d11ComputeShader>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11ComputeShader",
                vtbl: build_vtable("ID3D11ComputeShader", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11ComputeShader],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// InputLayout (7 slots)
// ---------------------------------------------------------------------------

pub struct InputLayoutInner {
    pub device: Arc<DeviceCore>,
    pub id: u32,
    pub elements: Vec<InputElement>,
    pub hash: u128,
}

pub struct D3d11InputLayout {
    pub inner: Arc<InputLayoutInner>,
}

impl HasDeviceCore for D3d11InputLayout {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

static IL_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11InputLayout {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&IL_CLASS, || {
            let s = child_slots::<D3d11InputLayout>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3D11InputLayout",
                vtbl: build_vtable("ID3D11InputLayout", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11InputLayout],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// BlendState (9 slots: ID3D11BlendState [0..7] + ID3D11BlendState1 [8])
// ---------------------------------------------------------------------------

pub struct BlendStateInner {
    pub device: Arc<DeviceCore>,
    pub id: u32,
    pub desc0: D3D11_BLEND_DESC,
    pub desc1: D3D11_BLEND_DESC1,
    pub d3d12: d3d12_metal::state::BlendDesc,
}

pub struct D3d11BlendState {
    pub inner: Arc<BlendStateInner>,
}

impl HasDeviceCore for D3d11BlendState {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn blend_get_desc(this: *mut Obj<D3d11BlendState>, out: *mut D3D11_BLEND_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc0);
    }
}
unsafe extern "win64" fn blend_get_desc1(this: *mut Obj<D3d11BlendState>, out: *mut D3D11_BLEND_DESC1) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc1);
    }
}

static BLEND_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11BlendState {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&BLEND_CLASS, || {
            let mut s = child_slots::<D3d11BlendState>();
            s.push(("GetDesc", Some(blend_get_desc as *const ())));
            s.push(("GetDesc1", Some(blend_get_desc1 as *const ())));
            debug_assert_eq!(s.len(), 9);
            Class {
                name: "ID3D11BlendState1",
                vtbl: build_vtable("ID3D11BlendState1", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11BlendState, IID_ID3D11BlendState1],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// RasterizerState (9 slots: ID3D11RasterizerState [0..7] + ID3D11RasterizerState1 [8])
// ---------------------------------------------------------------------------

pub struct RasterizerStateInner {
    pub device: Arc<DeviceCore>,
    /// Canonical non-scissor rasterizer state ID (`ScissorEnable` is dynamic via `set_scissors`).
    pub id: u32,
    pub desc0: D3D11_RASTERIZER_DESC,
    pub desc1: D3D11_RASTERIZER_DESC1,
    pub scissor_enable: bool,
    pub mtl: d3d12_metal::state::RasterState,
    pub hash: u64,
}

pub struct D3d11RasterizerState {
    pub inner: Arc<RasterizerStateInner>,
}

impl HasDeviceCore for D3d11RasterizerState {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn rast_get_desc(this: *mut Obj<D3d11RasterizerState>, out: *mut D3D11_RASTERIZER_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc0);
    }
}
unsafe extern "win64" fn rast_get_desc1(this: *mut Obj<D3d11RasterizerState>, out: *mut D3D11_RASTERIZER_DESC1) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc1);
    }
}

static RAST_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11RasterizerState {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&RAST_CLASS, || {
            let mut s = child_slots::<D3d11RasterizerState>();
            s.push(("GetDesc", Some(rast_get_desc as *const ())));
            s.push(("GetDesc1", Some(rast_get_desc1 as *const ())));
            debug_assert_eq!(s.len(), 9);
            Class {
                name: "ID3D11RasterizerState1",
                vtbl: build_vtable("ID3D11RasterizerState1", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11RasterizerState, IID_ID3D11RasterizerState1],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// DepthStencilState (8 slots)
// ---------------------------------------------------------------------------

pub struct DepthStencilStateInner {
    pub device: Arc<DeviceCore>,
    /// Canonical depth-stencil state ID (`StencilRef` is dynamic via `set_stencil_ref`).
    pub id: u32,
    pub desc: D3D11_DEPTH_STENCIL_DESC,
    pub mtl: d3d12_metal::state::DepthStencilState,
}

pub struct D3d11DepthStencilState {
    pub inner: Arc<DepthStencilStateInner>,
}

impl HasDeviceCore for D3d11DepthStencilState {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn ds_get_desc(this: *mut Obj<D3d11DepthStencilState>, out: *mut D3D11_DEPTH_STENCIL_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc);
    }
}

static DS_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11DepthStencilState {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&DS_CLASS, || {
            let mut s = child_slots::<D3d11DepthStencilState>();
            s.push(("GetDesc", Some(ds_get_desc as *const ())));
            debug_assert_eq!(s.len(), 8);
            Class {
                name: "ID3D11DepthStencilState",
                vtbl: build_vtable("ID3D11DepthStencilState", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11DepthStencilState],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// SamplerState (8 slots)
// ---------------------------------------------------------------------------

pub struct SamplerStateInner {
    pub device: Arc<DeviceCore>,
    pub desc: D3D11_SAMPLER_DESC,
    pub entry: views::Entry,
}

pub struct D3d11SamplerState {
    pub inner: Arc<SamplerStateInner>,
}

impl HasDeviceCore for D3d11SamplerState {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn samp_get_desc(this: *mut Obj<D3d11SamplerState>, out: *mut D3D11_SAMPLER_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc);
    }
}

static SAMP_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11SamplerState {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&SAMP_CLASS, || {
            let mut s = child_slots::<D3d11SamplerState>();
            s.push(("GetDesc", Some(samp_get_desc as *const ())));
            debug_assert_eq!(s.len(), 8);
            Class {
                name: "ID3D11SamplerState",
                vtbl: build_vtable("ID3D11SamplerState", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11SamplerState],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Query / Predicate (9 slots: 0..6 DeviceChild, 7 GetDataSize, 8 GetDesc)
// ---------------------------------------------------------------------------

/// Deferred GPU-captured sample resolved into `pipeline_stats` inside
/// `GetData(PIPELINE_STATISTICS)` after the GPU submission completes.
///
/// Every indirect-args buffer or indexed-strip IB slice is copied into an immutable
/// `READBACK` snapshot buffer ON THE GPU COMMAND STREAM at draw/dispatch time so
/// subsequent buffer overwrites before `GetData` cannot corrupt the recorded statistics.
#[derive(Clone)]
pub enum PendingIndirectStat {
    Draw {
        args_snap: Arc<MtlResource>,
        indexed: bool,
        topology: u32,
        gs_instances: Option<u32>,
        has_hs: bool,
        rasterization_disabled: bool,
        /// Optional GPU-captured IB snapshot `(ib_snap, ib_base_off, ib_format, ib_bytes)` for indexed strip draws.
        ib_snap: Option<(Arc<MtlResource>, u32, u32, u32)>,
    },
    IndexedStrip {
        ib_snap: Arc<MtlResource>,
        snap_len: u32,
        ib_format: u32,
        count: u32,
        instances: u32,
        topology: u32,
        gs_instances: Option<u32>,
        has_hs: bool,
        rasterization_disabled: bool,
    },
    Dispatch {
        args_snap: Arc<MtlResource>,
        threadgroup: [u32; 3],
    },
}

pub struct QueryRuntime {
    pub ended: bool,
    pub submitted: bool,
    pub timeline_value: u64,
    pub heap: Option<Arc<QueryHeap>>,
    pub slot: u32,
    pub readback: Option<Arc<MtlResource>>,
    pub readback_offset: u64,
    pub pipeline_stats: D3D11_QUERY_DATA_PIPELINE_STATISTICS,
    pub pending_indirect_stats: Vec<PendingIndirectStat>,
    /// Per-draw Apple Silicon hardware visibility slots (`(vis_heap, slot, sample_count)`)
    /// recorded for rasterized active-PS draws during `Begin..End(PIPELINE_STATISTICS)`.
    pub pending_ps_vis: Vec<(Arc<QueryHeap>, u32, u32)>,
    /// Resolved 8-byte-per-draw visibility readback buffer + sample counts, populated at `EndQuery`.
    pub ps_vis_readback: Option<(Arc<MtlResource>, Vec<u32>)>,
    pub so_stats: D3D11_QUERY_DATA_SO_STATISTICS,
    pub so_overflow: bool,
}

pub struct QueryInner {
    pub device: Arc<DeviceCore>,
    pub desc: D3D11_QUERY_DESC,
    pub is_predicate: bool,
    pub rt: Mutex<QueryRuntime>,
}

impl Drop for QueryInner {
    fn drop(&mut self) {
        if let Ok(mut rt) = self.rt.lock() {
            if let Some(heap) = rt.heap.take() {
                match self.desc.Query {
                    query_kind::TIMESTAMP => {
                        self.device.free_timestamp_query_slot(&heap, rt.slot);
                    }
                    query_kind::OCCLUSION | query_kind::OCCLUSION_PREDICATE => {
                        self.device.free_occlusion_query_slot(&heap, rt.slot);
                    }
                    _ => {}
                }
            }
            if let Some(rb) = rt.readback.take() {
                let is_ts = self.desc.Query == query_kind::TIMESTAMP;
                self.device.free_query_readback_slot(&rb, rt.readback_offset, is_ts);
            }
        }
    }
}

impl QueryInner {
    pub fn data_size(&self) -> u32 {
        match self.desc.Query {
            query_kind::EVENT | query_kind::OCCLUSION_PREDICATE | query_kind::SO_OVERFLOW_PREDICATE
            | query_kind::SO_OVERFLOW_PREDICATE_STREAM0..=query_kind::SO_OVERFLOW_PREDICATE_STREAM3 => 4,
            query_kind::OCCLUSION | query_kind::TIMESTAMP => 8,
            query_kind::TIMESTAMP_DISJOINT => std::mem::size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
            query_kind::PIPELINE_STATISTICS => std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32,
            query_kind::SO_STATISTICS | query_kind::SO_STATISTICS_STREAM0..=query_kind::SO_STATISTICS_STREAM3 => 16,
            _ => 8,
        }
    }
}

pub struct D3d11Query {
    pub inner: Arc<QueryInner>,
}

impl HasDeviceCore for D3d11Query {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn query_get_data_size(this: *mut Obj<D3d11Query>) -> u32 {
    Obj::get(this).inner.data_size()
}
unsafe extern "win64" fn query_get_desc(this: *mut Obj<D3d11Query>, out: *mut D3D11_QUERY_DESC) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, Obj::get(this).inner.desc);
    }
}

static QUERY_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11Query {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&QUERY_CLASS, || {
            let mut s = child_slots::<D3d11Query>();
            s.push(("GetDataSize", Some(query_get_data_size as *const ())));
            s.push(("GetDesc", Some(query_get_desc as *const ())));
            debug_assert_eq!(s.len(), 9);
            Class {
                name: "ID3D11Query",
                vtbl: build_vtable("ID3D11Query", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11Asynchronous, IID_ID3D11Query],
            }
        })
    }

    unsafe fn query_extra(this: *mut Obj<Self>, iid: &Guid) -> Option<*mut c_void> {
        if *iid == IID_ID3D11Predicate
            && matches!(
                Obj::get(this).inner.desc.Query,
                query_kind::OCCLUSION_PREDICATE
                    | query_kind::SO_OVERFLOW_PREDICATE
                    | query_kind::SO_OVERFLOW_PREDICATE_STREAM0
                    | query_kind::SO_OVERFLOW_PREDICATE_STREAM1
                    | query_kind::SO_OVERFLOW_PREDICATE_STREAM2
                    | query_kind::SO_OVERFLOW_PREDICATE_STREAM3
            )
        {
            Obj::add_ref(this);
            return Some(this as *mut c_void);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// ID3D11CommandList (8 slots: 0..6 DeviceChild, 7 GetContextFlags)
// ---------------------------------------------------------------------------

pub struct CommandListInner {
    pub device: Arc<DeviceCore>,
    pub context_flags: u32,
    pub cmds: Vec<RecordedCmd>,
}

pub struct D3d11CommandList {
    pub inner: Arc<CommandListInner>,
}

impl HasDeviceCore for D3d11CommandList {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.inner.device }
}

unsafe extern "win64" fn cl_get_context_flags(this: *mut Obj<D3d11CommandList>) -> u32 {
    Obj::get(this).inner.context_flags
}

static CL_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11CommandList {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&CL_CLASS, || {
            let mut s = child_slots::<D3d11CommandList>();
            s.push(("GetContextFlags", Some(cl_get_context_flags as *const ())));
            debug_assert_eq!(s.len(), 8);
            Class {
                name: "ID3D11CommandList",
                vtbl: build_vtable("ID3D11CommandList", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3D11CommandList],
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Graphics PSO cache key
// ---------------------------------------------------------------------------

/// Compact integer-ID key for D3D11's `device.gfx_psos` cache.
///
/// Replaces the previous 544-byte key (which copied and hashed full 328-byte `BlendDesc`
/// and 52-byte `DepthStencilDesc` structs plus six `u128` hashes per draw) with canonical
/// per-device integer IDs:
/// - `ScissorEnable`, `BlendFactor`, and `StencilRef` are dynamic encoder state and excluded.
/// - `ds_id` is forced to `0` whenever `dsv_format == 0` (Metal ignores DS state with no DSV).
/// - `raster_id` and `ds_id` (when `dsv_format != 0`) remain in the key because
///   `d3d12_metal::CommandList::apply_dynamic` applies `p.raster` / `p.depth_stencil` from
///   `GraphicsPipeline`, while `d3d12-metal`'s underlying `PipelineCache` shares the compiled
///   `MTL4RenderPipelineState` across raster/DS variants.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GraphicsPsoKey {
    pub class_linkage_hash: u64,
    pub vs_id: u32,
    pub hs_id: u32,
    pub ds_id: u32,
    pub gs_id: u32,
    pub ps_id: u32,
    pub il_id: u32,
    pub blend_id: u32,
    pub sample_mask: u32,
    pub raster_id: u32,
    pub ds_state_id: u32,
    pub rtv_formats: [u8; 8],
    pub dsv_format: u8,
    pub dsv_read_only: u8,
    pub topology_type: u8,
    pub strip_cut: u8,
    pub num_rtvs: u8,
    pub sample_count: u8,
}

/// Exact non-scissor key for interning `ID3D11RasterizerState` objects into canonical IDs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RasterKey {
    pub fill_mode: u32,
    pub cull_mode: u32,
    pub front_ccw: i32,
    pub depth_bias: i32,
    pub depth_bias_clamp_bits: u32,
    pub slope_scaled_depth_bias_bits: u32,
    pub depth_clip_enable: i32,
    pub multisample_enable: i32,
    pub antialiased_line_enable: i32,
    pub forced_sample_count: u32,
}

impl RasterKey {
    pub fn from_desc1(d: &D3D11_RASTERIZER_DESC1) -> Self {
        Self {
            fill_mode: d.FillMode,
            cull_mode: d.CullMode,
            front_ccw: d.FrontCounterClockwise,
            depth_bias: d.DepthBias,
            depth_bias_clamp_bits: d.DepthBiasClamp.to_bits(),
            slope_scaled_depth_bias_bits: d.SlopeScaledDepthBias.to_bits(),
            depth_clip_enable: d.DepthClipEnable,
            multisample_enable: d.MultisampleEnable,
            antialiased_line_enable: d.AntialiasedLineEnable,
            forced_sample_count: d.ForcedSampleCount,
        }
    }
}

/// Hash a `D3D11_RASTERIZER_DESC1` deterministically for PSO cache keying.
pub fn hash_raster_desc(d: &D3D11_RASTERIZER_DESC1) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u32| {
        *h ^= v as u64;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(&mut h, d.FillMode);
    mix(&mut h, d.CullMode);
    mix(&mut h, d.FrontCounterClockwise as u32);
    mix(&mut h, d.DepthBias as u32);
    mix(&mut h, d.DepthBiasClamp.to_bits());
    mix(&mut h, d.SlopeScaledDepthBias.to_bits());
    mix(&mut h, d.DepthClipEnable as u32);
    mix(&mut h, d.MultisampleEnable as u32);
    mix(&mut h, d.AntialiasedLineEnable as u32);
    mix(&mut h, d.ForcedSampleCount);
    h
}

/// Extract `Arc` helpers from COM pointers.
pub unsafe fn vs_from_ptr(p: *mut c_void) -> Option<Arc<ShaderBlob>> {
    Obj::<D3d11VertexShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn hs_from_ptr(p: *mut c_void) -> Option<Arc<ShaderBlob>> {
    Obj::<D3d11HullShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn domain_shader_from_ptr(p: *mut c_void) -> Option<Arc<ShaderBlob>> {
    Obj::<D3d11DomainShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn gs_from_ptr(p: *mut c_void) -> Option<Arc<ShaderBlob>> {
    Obj::<D3d11GeometryShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn ps_from_ptr(p: *mut c_void) -> Option<Arc<ShaderBlob>> {
    Obj::<D3d11PixelShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn cs_from_ptr(p: *mut c_void) -> Option<Arc<ComputeShaderInner>> {
    Obj::<D3d11ComputeShader>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn il_from_ptr(p: *mut c_void) -> Option<Arc<InputLayoutInner>> {
    Obj::<D3d11InputLayout>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn blend_from_ptr(p: *mut c_void) -> Option<Arc<BlendStateInner>> {
    Obj::<D3d11BlendState>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn rast_from_ptr(p: *mut c_void) -> Option<Arc<RasterizerStateInner>> {
    Obj::<D3d11RasterizerState>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn ds_from_ptr(p: *mut c_void) -> Option<Arc<DepthStencilStateInner>> {
    Obj::<D3d11DepthStencilState>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn samp_from_ptr(p: *mut c_void) -> Option<Arc<SamplerStateInner>> {
    Obj::<D3d11SamplerState>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn query_from_ptr(p: *mut c_void) -> Option<Arc<QueryInner>> {
    Obj::<D3d11Query>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn cmdlist_from_ptr(p: *mut c_void) -> Option<Arc<CommandListInner>> {
    Obj::<D3d11CommandList>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn class_linkage_from_ptr(p: *mut c_void) -> Option<Arc<ClassLinkageInner>> {
    Obj::<D3d11ClassLinkage>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}
pub unsafe fn class_instance_from_ptr(p: *mut c_void) -> Option<Arc<ClassInstanceInner>> {
    Obj::<D3d11ClassInstance>::from_iface(p).map(|o| Obj::get(o).inner.clone())
}

// ---------------------------------------------------------------------------
// ID3DDeviceContextState (7 slots: ID3D11DeviceChild only)
// ---------------------------------------------------------------------------

pub struct D3d11DeviceContextState {
    pub device: Arc<DeviceCore>,
    pub feature_level: u32,
    pub state: Mutex<super::context::ContextState>,
}

impl HasDeviceCore for D3d11DeviceContextState {
    fn device_core(&self) -> &Arc<DeviceCore> { &self.device }
}

static CTX_STATE_CLASS: OnceLock<Class> = OnceLock::new();
impl ComClass for D3d11DeviceContextState {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&CTX_STATE_CLASS, || {
            let s = child_slots::<D3d11DeviceContextState>();
            debug_assert_eq!(s.len(), 7);
            Class {
                name: "ID3DDeviceContextState",
                vtbl: build_vtable("ID3DDeviceContextState", &s),
                iids: &[IID_ID3D11DeviceChild, IID_ID3DDeviceContextState],
            }
        })
    }
}

impl D3d11DeviceContextState {
    pub fn new_com(
        device: Arc<DeviceCore>,
        feature_level: u32,
        initial: super::context::ContextState,
    ) -> *mut Obj<Self> {
        Obj::new(Self { device, feature_level, state: Mutex::new(initial) })
    }
}

#[cfg(test)]
mod native_tests;
