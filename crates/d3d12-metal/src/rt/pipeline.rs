//! DXR Phase 3: Raytracing state objects (`ID3D12StateObject`), shader identifiers
//! (`ID3D12StateObjectProperties::GetShaderIdentifier`), and `DispatchRays` pipeline assembly
//! (docs/design/DXR.md §5, docs/design/ADVICE_DXR.md §3).
//!
//! * A `COLLECTION` state object holds parsed libraries, hit groups, root signatures, exports,
//!   and subobject associations so it can be referenced via `EXISTING_COLLECTION` or grown via
//!   `AddToStateObject`.
//! * An executable state links all selected exports into a Metal compute pipeline.
//!   The reference producer uses resident function tables. Native DXIL builds a
//!   single traversal kernel. Each producer owns its opaque 32-byte identifiers.
#![allow(non_snake_case)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::Arc;

use dxil_metal::compiler::RayTracingConfig;
use dxil_metal::dxbc::{self, Container, ProgramKind};
pub use dxil_metal::pso_manifest::ray::{HitGroupDesc, PipelineConfig, ShaderConfig};
use dxil_metal::root_signature::RootSignature;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;

use crate::metal::pipeline::{pso_cache, MtlComputePipeline, MtlLibrary};
use crate::metal::pso_manifest;
use super::{link::Link, recipe::RayCapture};

// ---------------------------------------------------------------------------
// D3D12 state-object constants & x64 struct layouts
// ---------------------------------------------------------------------------

/// `D3D12_STATE_OBJECT_TYPE`.
pub const STATE_OBJECT_TYPE_COLLECTION: u32 = 0;
pub const STATE_OBJECT_TYPE_RAYTRACING_PIPELINE: u32 = 3;
pub const STATE_OBJECT_TYPE_EXECUTABLE: u32 = 4;

/// `D3D12_STATE_SUBOBJECT_TYPE`.
pub mod subobject_type {
    pub const STATE_OBJECT_CONFIG: u32 = 0;
    pub const GLOBAL_ROOT_SIGNATURE: u32 = 1;
    pub const LOCAL_ROOT_SIGNATURE: u32 = 2;
    pub const NODE_MASK: u32 = 3;
    pub const DXIL_LIBRARY: u32 = 5;
    pub const EXISTING_COLLECTION: u32 = 6;
    pub const SUBOBJECT_TO_EXPORTS_ASSOCIATION: u32 = 7;
    pub const DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION: u32 = 8;
    pub const RAYTRACING_SHADER_CONFIG: u32 = 9;
    pub const RAYTRACING_PIPELINE_CONFIG: u32 = 10;
    pub const HIT_GROUP: u32 = 11;
    pub const RAYTRACING_PIPELINE_CONFIG1: u32 = 12;
}

/// `D3D12_HIT_GROUP_TYPE`.
pub const HIT_GROUP_TYPE_TRIANGLES: u32 = 0;
pub const HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE: u32 = 1;

/// `D3D12_RAYTRACING_PIPELINE_FLAGS`.
pub const PIPELINE_FLAG_NONE: u32 = 0;
pub const PIPELINE_FLAG_SKIP_TRIANGLES: u32 = 0x100;
pub const PIPELINE_FLAG_SKIP_PROCEDURAL_PRIMITIVES: u32 = 0x200;

/// `D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES`.
pub const SHADER_IDENTIFIER_SIZE: usize = 32;

/// `kIRRayDispatchIndirectionKernelName`.
pub use dxil_metal::ray::RAY_DISPATCH_INDIRECTION_KERNEL_NAME;
/// `kIRRayDispatchArgumentsBindPoint`.
pub const RAY_DISPATCH_ARGUMENTS_BIND_POINT: usize = 3;

/// `D3D12_STATE_OBJECT_DESC` (x64: 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawStateObjectDesc {
    pub Type: u32,
    pub NumSubobjects: u32,
    pub pSubobjects: *const RawStateSubobject,
}

/// `D3D12_STATE_SUBOBJECT` (x64: 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawStateSubobject {
    pub Type: u32,
    pub _pad: u32,
    pub pDesc: *const c_void,
}

/// `D3D12_EXPORT_DESC` (x64: 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawExportDesc {
    pub Name: *const u16,
    pub ExportToRename: *const u16,
    pub Flags: u32,
    pub _pad: u32,
}

/// `D3D12_DXIL_LIBRARY_DESC` (x64: 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawDxilLibraryDesc {
    pub pShaderBytecode: *const u8,
    pub BytecodeLength: usize,
    pub NumExports: u32,
    pub _pad: u32,
    pub pExports: *const RawExportDesc,
}

/// `D3D12_EXISTING_COLLECTION_DESC` (x64: 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawExistingCollectionDesc {
    pub pExistingCollection: *mut c_void,
    pub NumExports: u32,
    pub _pad: u32,
    pub pExports: *const RawExportDesc,
}

/// `D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION` (x64: 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawSubobjectToExportsAssociation {
    pub pSubobjectToAssociate: *const RawStateSubobject,
    pub NumExports: u32,
    pub _pad: u32,
    pub pExports: *const *const u16,
}

/// `D3D12_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION` (x64: 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawDxilSubobjectToExportsAssociation {
    pub SubobjectToAssociate: *const u16,
    pub NumExports: u32,
    pub _pad: u32,
    pub pExports: *const *const u16,
}

/// `D3D12_HIT_GROUP_DESC` (x64: 40 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawHitGroupDesc {
    pub HitGroupExport: *const u16,
    pub Type: u32,
    pub _pad: u32,
    pub AnyHitShaderImport: *const u16,
    pub ClosestHitShaderImport: *const u16,
    pub IntersectionShaderImport: *const u16,
}

// ---------------------------------------------------------------------------
// DispatchRays & IRShaderIdentifier ABI (`ir_raytracing.h`)
// ---------------------------------------------------------------------------

/// `IRShaderIdentifier` (32 bytes, copied into shader tables by the application via
/// `GetShaderIdentifier`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderIdentifier {
    /// VFT index of the fused any-hit / intersection function (0 if none).
    pub intersection_shader_handle: u64,
    /// VFT index of the raygen / miss / callable / closest-hit function (0 if none).
    pub shader_handle: u64,
    /// GPU VA of the local root signature's static sampler table (0 if none).
    pub local_root_signature_samplers_buffer: u64,
    pub pad0: u64,
}

impl ShaderIdentifier {
    pub fn as_bytes(&self) -> &[u8; SHADER_IDENTIFIER_SIZE] {
        // SAFETY: 4 u64 fields = 32 bytes with no padding.
        unsafe { &*(self as *const Self as *const [u8; SHADER_IDENTIFIER_SIZE]) }
    }
}

/// `D3D12_GPU_VIRTUAL_ADDRESS_RANGE` / `IRVirtualAddressRange` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaRange {
    pub StartAddress: u64,
    pub SizeInBytes: u64,
}

/// `D3D12_GPU_VIRTUAL_ADDRESS_RANGE_AND_STRIDE` / `IRVirtualAddressRangeAndStride` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaRangeAndStride {
    pub StartAddress: u64,
    pub SizeInBytes: u64,
    pub StrideInBytes: u64,
}

/// `D3D12_DISPATCH_RAYS_DESC` / `IRDispatchRaysDescriptor` (104 bytes on x64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatchRaysDesc {
    pub RayGenerationShaderRecord: VaRange,
    pub MissShaderTable: VaRangeAndStride,
    pub HitGroupTable: VaRangeAndStride,
    pub CallableShaderTable: VaRangeAndStride,
    pub Width: u32,
    pub Height: u32,
    pub Depth: u32,
    pub _pad: u32,
}

/// `IRDispatchRaysArgument` (152 bytes, bound at `kIRRayDispatchArgumentsBindPoint = 3`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatchRaysArgument {
    pub dispatch_rays_desc: DispatchRaysDesc,
    pub grs: u64,
    pub res_desc_heap: u64,
    pub smp_desc_heap: u64,
    pub visible_function_table: u64,
    pub intersection_function_table: u64,
    pub intersection_function_tables: u64,
}

impl DispatchRaysArgument {
    pub fn as_bytes(&self) -> &[u8; std::mem::size_of::<Self>()] {
        // SAFETY: repr(C) struct of u64/u32 fields with explicit padding (152 bytes).
        unsafe { &*(self as *const Self as *const [u8; std::mem::size_of::<Self>()]) }
    }
}

const _: () = {
    assert!(std::mem::size_of::<RawStateObjectDesc>() == 16);
    assert!(std::mem::size_of::<RawStateSubobject>() == 16);
    assert!(std::mem::size_of::<RawExportDesc>() == 24);
    assert!(std::mem::size_of::<RawDxilLibraryDesc>() == 32);
    assert!(std::mem::size_of::<RawExistingCollectionDesc>() == 24);
    assert!(std::mem::size_of::<RawSubobjectToExportsAssociation>() == 24);
    assert!(std::mem::size_of::<RawDxilSubobjectToExportsAssociation>() == 24);
    assert!(std::mem::size_of::<RawHitGroupDesc>() == 40);
    assert!(std::mem::size_of::<ShaderIdentifier>() == SHADER_IDENTIFIER_SIZE);
    assert!(std::mem::size_of::<VaRange>() == 16);
    assert!(std::mem::size_of::<VaRangeAndStride>() == 24);
    assert!(std::mem::size_of::<DispatchRaysDesc>() == 104);
    assert!(std::mem::size_of::<DispatchRaysArgument>() == 152);
};

// ---------------------------------------------------------------------------
// Owned state-object description (parsed from D3D12_STATE_OBJECT_DESC)
// ---------------------------------------------------------------------------

/// One export rename/selection entry (`D3D12_EXPORT_DESC`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSpec {
    /// External name exposed by the library or collection.
    pub name: String,
    /// Internal name inside the DXIL library or existing collection (`None` = same as `name`).
    pub export_to_rename: Option<String>,
    pub flags: u32,
}

/// One `D3D12_DXIL_LIBRARY_DESC`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DxilLibraryDesc {
    pub dxil: Arc<[u8]>,
    /// Empty = export all functions defined in the library's RDAT table.
    pub exports: Vec<ExportSpec>,
}

/// A resolved shader export from a DXIL library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderExport {
    /// Exported name in the state object.
    pub export_name: String,
    /// Original unmangled function name inside `dxil`.
    pub target_name: String,
    pub kind: ProgramKind,
    pub dxil: Arc<[u8]>,
}

/// Owned representation of a state object (either a `COLLECTION` or a `RAYTRACING_PIPELINE`).
#[derive(Clone, Default)]
pub struct StateObjectDesc {
    /// `STATE_OBJECT_TYPE_COLLECTION` (0) or `STATE_OBJECT_TYPE_RAYTRACING_PIPELINE` (3).
    pub ty: u32,
    pub flags: u32,
    pub node_mask: u32,
    /// Resolved shader exports in name order (`export_name` -> `ShaderExport`).
    pub exports: BTreeMap<String, ShaderExport>,
    /// Resolved hit groups in name order (`export` -> `HitGroupDesc`).
    pub hit_groups: BTreeMap<String, HitGroupDesc>,
    /// Global root signature (`D3D12_GLOBAL_ROOT_SIGNATURE`).
    pub global_rs: Option<Arc<RootSignature>>,
    /// Default local root signature (`SUBOBJECT_TO_EXPORTS_ASSOCIATION` with empty exports, or
    /// the sole unassociated `LOCAL_ROOT_SIGNATURE`).
    pub default_local_rs: Option<Arc<RootSignature>>,
    /// Per-export (shader or hit group) local root signature.
    pub export_local_rs: BTreeMap<String, Arc<RootSignature>>,
    pub shader_config: Option<ShaderConfig>,
    pub pipeline_config: Option<PipelineConfig>,
}

unsafe fn read_wstr_opt(p: *const u16) -> Result<Option<String>, String> {
    if p.is_null() {
        return Ok(None);
    }
    let mut words = Vec::new();
    loop {
        let w = p.add(words.len()).read_unaligned();
        if w == 0 {
            return String::from_utf16(&words).map(Some).map_err(|_| "invalid UTF-16 DXR name".into());
        }
        words.push(w);
    }
}

unsafe fn read_exports(num: u32, p: *const RawExportDesc) -> Result<Vec<ExportSpec>, String> {
    if num == 0 {
        return Ok(Vec::new());
    }
    if p.is_null() {
        return Err(format!("NumExports={num} with null pExports"));
    }
    let mut out = Vec::with_capacity(num as usize);
    for i in 0..num as usize {
        let e = p.add(i).read_unaligned();
        let name = read_wstr_opt(e.Name)?.ok_or_else(|| format!("export {i} has null Name"))?;
        let export_to_rename = read_wstr_opt(e.ExportToRename)?;
        out.push(ExportSpec { name, export_to_rename, flags: e.Flags });
    }
    Ok(out)
}

pub(super) fn assign_root(
    slot: &mut Option<Arc<RootSignature>>,
    root: &Arc<RootSignature>,
    scope: &str,
) -> Result<(), String> {
    if slot.as_ref().is_some_and(|prev| prev.hash() != root.hash()) {
        return Err(format!("conflicting DXR {scope} root signatures"));
    }
    *slot = Some(root.clone());
    Ok(())
}

fn assign_config<T: Copy + PartialEq>(slot: &mut Option<T>, value: T, kind: &str) -> Result<(), String> {
    if slot.is_some_and(|old| old != value) {
        return Err(format!("conflicting DXR {kind} configurations"));
    }
    *slot = Some(value);
    Ok(())
}

impl StateObjectDesc {
    /// Parse a raw `D3D12_STATE_OBJECT_DESC` (or `pAddition` for `AddToStateObject`), resolving
    /// COM `ID3D12RootSignature*` and `ID3D12StateObject*` pointers through caller callbacks.
    ///
    /// If `base` is `Some`, parses `pAddition` in its own scope and merges it into a clone of
    /// `base` (`ID3D12Device7::AddToStateObject`).
    ///
    /// # Safety
    /// `raw` and all nested subobject pointers must be valid x64 D3D12 descriptors.
    pub unsafe fn from_raw(
        raw: *const RawStateObjectDesc,
        base: Option<&StateObjectDesc>,
        resolve_rs: impl Fn(*mut c_void) -> Option<Arc<RootSignature>>,
        resolve_collection: impl Fn(*mut c_void) -> Option<Arc<StateObject>>,
    ) -> Result<StateObjectDesc, String> {
        let (parsed, has_node_mask) = Self::parse_raw(raw, &resolve_rs, &resolve_collection)?;
        if let Some(b) = base {
            let mut out = b.clone();
            out.merge_addition(parsed, has_node_mask)?;
            Ok(out)
        } else {
            Ok(parsed)
        }
    }

    unsafe fn parse_raw(
        raw: *const RawStateObjectDesc,
        resolve_rs: &impl Fn(*mut c_void) -> Option<Arc<RootSignature>>,
        resolve_collection: &impl Fn(*mut c_void) -> Option<Arc<StateObject>>,
    ) -> Result<(StateObjectDesc, bool), String> {
        if raw.is_null() {
            return Err("null D3D12_STATE_OBJECT_DESC".into());
        }
        let d = raw.read_unaligned();
        if !matches!(
            d.Type,
            STATE_OBJECT_TYPE_COLLECTION | STATE_OBJECT_TYPE_RAYTRACING_PIPELINE | STATE_OBJECT_TYPE_EXECUTABLE
        ) {
            return Err(format!("unsupported D3D12_STATE_OBJECT_TYPE {}", d.Type));
        }
        if d.NumSubobjects > 0 && d.pSubobjects.is_null() {
            return Err(format!("NumSubobjects={} with null pSubobjects", d.NumSubobjects));
        }

        let mut out = StateObjectDesc { ty: d.Type, node_mask: 1, ..Default::default() };
        let mut has_node_mask = false;

        // Guest pointers need not be naturally aligned. Keep the original
        // addresses only until associations are resolved, never in a recipe.
        let subobjects = || (0..d.NumSubobjects as usize).map(|idx| {
            let ptr = d.pSubobjects.add(idx);
            (idx, ptr as usize, ptr.read_unaligned())
        });

        // Map subobject address -> parsed local/global root signature or config for
        // `D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION`.
        enum AssocTarget {
            LocalRs(Arc<RootSignature>),
            Uniform,
            Other,
        }
        let mut by_addr: HashMap<usize, AssocTarget> = HashMap::new();
        let mut unassociated = BTreeMap::new();

        // Pass 1: parse all subobjects except export associations.
        for (idx, sub_addr, sub) in subobjects() {
            if sub.pDesc.is_null() {
                return Err(format!("subobject {idx} (type {}) has null pDesc", sub.Type));
            }
            match sub.Type {
                subobject_type::STATE_OBJECT_CONFIG => {
                    let flags = sub.pDesc.cast::<u32>().read_unaligned();
                    out.flags |= flags;
                    by_addr.insert(sub_addr, AssocTarget::Other);
                }
                subobject_type::NODE_MASK => {
                    out.node_mask = sub.pDesc.cast::<u32>().read_unaligned();
                    has_node_mask = true;
                    by_addr.insert(sub_addr, AssocTarget::Other);
                }
                subobject_type::GLOBAL_ROOT_SIGNATURE => {
                    let ptr = sub.pDesc.cast::<*mut c_void>().read_unaligned();
                    if !ptr.is_null() {
                        let rs = resolve_rs(ptr)
                            .ok_or_else(|| format!("subobject {idx}: invalid global root signature {ptr:?}"))?;
                        assign_root(&mut out.global_rs, &rs, "global")?;
                        by_addr.insert(sub_addr, AssocTarget::Uniform);
                    } else {
                        by_addr.insert(sub_addr, AssocTarget::Other);
                    }
                }
                subobject_type::LOCAL_ROOT_SIGNATURE => {
                    let ptr = sub.pDesc.cast::<*mut c_void>().read_unaligned();
                    if !ptr.is_null() {
                        let rs = resolve_rs(ptr)
                            .ok_or_else(|| format!("subobject {idx}: invalid local root signature {ptr:?}"))?;
                        unassociated.insert(sub_addr, rs.clone());
                        by_addr.insert(sub_addr, AssocTarget::LocalRs(rs));
                    } else {
                        by_addr.insert(sub_addr, AssocTarget::Other);
                    }
                }
                subobject_type::DXIL_LIBRARY => {
                    let lib = sub.pDesc.cast::<RawDxilLibraryDesc>().read_unaligned();
                    if lib.pShaderBytecode.is_null() || lib.BytecodeLength == 0 {
                        return Err(format!("subobject {idx}: empty DXIL_LIBRARY bytecode"));
                    }
                    let bytes: Arc<[u8]> =
                        std::slice::from_raw_parts(lib.pShaderBytecode, lib.BytecodeLength).into();
                    let exports = read_exports(lib.NumExports, lib.pExports)?;
                    out.add_dxil_library(&DxilLibraryDesc { dxil: bytes, exports })?;
                    by_addr.insert(sub_addr, AssocTarget::Other);
                }
                subobject_type::EXISTING_COLLECTION => {
                    let ec = sub.pDesc.cast::<RawExistingCollectionDesc>().read_unaligned();
                    let col = resolve_collection(ec.pExistingCollection).ok_or_else(|| {
                        format!("subobject {idx}: invalid existing collection {:?}", ec.pExistingCollection)
                    })?;
                    let exports = read_exports(ec.NumExports, ec.pExports)?;
                    out.merge_collection(&col.desc, &exports)?;
                    by_addr.insert(sub_addr, AssocTarget::Other);
                }
                subobject_type::HIT_GROUP => {
                    let hg = sub.pDesc.cast::<RawHitGroupDesc>().read_unaligned();
                    let export = read_wstr_opt(hg.HitGroupExport)?
                        .ok_or_else(|| format!("subobject {idx}: HIT_GROUP has null HitGroupExport"))?;
                    if hg.Type != HIT_GROUP_TYPE_TRIANGLES && hg.Type != HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE {
                        return Err(format!("subobject {idx}: invalid hit group type {}", hg.Type));
                    }
                    let desc = HitGroupDesc {
                        export: export.clone(),
                        hit_group_type: hg.Type,
                        any_hit: read_wstr_opt(hg.AnyHitShaderImport)?,
                        closest_hit: read_wstr_opt(hg.ClosestHitShaderImport)?,
                        intersection: read_wstr_opt(hg.IntersectionShaderImport)?,
                    };
                    out.insert_group(desc)?;
                    by_addr.insert(sub_addr, AssocTarget::Other);
                }
                subobject_type::RAYTRACING_SHADER_CONFIG => {
                    let cfg = sub.pDesc.cast::<ShaderConfig>().read_unaligned();
                    assign_config(&mut out.shader_config, cfg, "shader")?;
                    by_addr.insert(sub_addr, AssocTarget::Uniform);
                }
                subobject_type::RAYTRACING_PIPELINE_CONFIG => {
                    let depth = sub.pDesc.cast::<u32>().read_unaligned();
                    let cfg = PipelineConfig {
                        MaxTraceRecursionDepth: depth,
                        Flags: 0,
                    };
                    assign_config(&mut out.pipeline_config, cfg, "pipeline")?;
                    by_addr.insert(sub_addr, AssocTarget::Uniform);
                }
                subobject_type::RAYTRACING_PIPELINE_CONFIG1 => {
                    let cfg = sub.pDesc.cast::<PipelineConfig>().read_unaligned();
                    assign_config(&mut out.pipeline_config, cfg, "pipeline")?;
                    by_addr.insert(sub_addr, AssocTarget::Uniform);
                }
                subobject_type::SUBOBJECT_TO_EXPORTS_ASSOCIATION
                | subobject_type::DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION => {
                    // Handled in Pass 2 so forward references within `pSubobjects` work.
                }
                other => {
                    return Err(format!("unsupported DXR subobject type {other} at index {idx}"));
                }
            }
        }

        // Pass 2: resolve `SUBOBJECT_TO_EXPORTS_ASSOCIATION`.
        for (idx, _, sub) in subobjects() {
            match sub.Type {
                subobject_type::SUBOBJECT_TO_EXPORTS_ASSOCIATION => {
                    let assoc = sub.pDesc.cast::<RawSubobjectToExportsAssociation>().read_unaligned();
                    let target_addr = assoc.pSubobjectToAssociate as usize;
                    let target = by_addr.get(&target_addr)
                        .ok_or_else(|| format!("subobject {idx} association has no target in this state"))?;
                    if assoc.NumExports > 0 && assoc.pExports.is_null() {
                        return Err(format!("subobject {idx}: missing association exports"));
                    }
                    match target {
                        AssocTarget::LocalRs(rs) => {
                            unassociated.remove(&target_addr);
                            if assoc.NumExports == 0 {
                                assign_root(&mut out.default_local_rs, rs, "default local")?;
                            }
                            for i in 0..assoc.NumExports as usize {
                                let n = read_wstr_opt(assoc.pExports.add(i).read_unaligned())?
                                    .ok_or_else(|| format!("subobject {idx}: null association export {i}"))?;
                                out.associate_local(&n, rs)?;
                            }
                        }
                        // Only a single global signature and matching configs
                        // are supported. Pass 1 already installed those values.
                        AssocTarget::Uniform => {}
                        AssocTarget::Other => return Err(format!("subobject {idx}: unsupported association target")),
                    }
                }
                subobject_type::DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION => {
                    let assoc = sub.pDesc.cast::<RawDxilSubobjectToExportsAssociation>().read_unaligned();
                    let name = read_wstr_opt(assoc.SubobjectToAssociate)?.unwrap_or_default();
                    return Err(format!("unsupported DXR association to DXIL-defined subobject '{name}'"));
                }
                _ => {}
            }
        }

        // An unassociated local root is a default even when other local
        // roots have explicit associations. Different defaults conflict.
        for rs in unassociated.values() {
            assign_root(&mut out.default_local_rs, rs, "default local")?;
        }

        Ok((out, has_node_mask))
    }

    /// Merge a parsed `AddToStateObject` addition into `self`.
    ///
    /// Hit-stage component shaders (`ClosestHit`, `AnyHit`, `Intersection`) are not externally
    /// addressable from a raytracing pipeline; when an addition supplies a distinct hit-stage
    /// shader sharing a name with an existing export or hit group (for example, adding a new
    /// hit group whose DXIL entry is also named `RayTracingFunc`), keep it under a unique
    /// internal alias and rewrite only the addition's own hit-group imports and local roots.
    fn merge_addition(&mut self, addition: StateObjectDesc, has_node_mask: bool) -> Result<(), String> {
        self.ty = addition.ty;
        self.flags |= addition.flags;
        if has_node_mask {
            self.node_mask = addition.node_mask;
        }
        let reserved: std::collections::HashSet<String> = addition
            .exports
            .keys()
            .chain(addition.hit_groups.keys())
            .cloned()
            .collect();
        let mut renames: HashMap<String, String> = HashMap::new();
        for (name, mut se) in addition.exports {
            let is_hit_stage = matches!(
                se.kind,
                ProgramKind::ClosestHit | ProgramKind::AnyHit | ProgramKind::Intersection
            );
            let conflicts =
                self.hit_groups.contains_key(&name) || self.exports.get(&name).is_some_and(|e| e != &se);
            if is_hit_stage && conflicts {
                let mut n = 1usize;
                let alias = loop {
                    let cand = format!("__dxr_add_{n}_{name}");
                    if !self.exports.contains_key(&cand)
                        && !self.hit_groups.contains_key(&cand)
                        && !self.export_local_rs.contains_key(&cand)
                        && !reserved.contains(&cand)
                    {
                        break cand;
                    }
                    n += 1;
                };
                se.export_name = alias.clone();
                self.insert_export(se)?;
                renames.insert(name, alias);
            } else {
                self.insert_export(se)?;
            }
        }
        for (_, mut hg) in addition.hit_groups {
            for slot in [&mut hg.closest_hit, &mut hg.any_hit, &mut hg.intersection] {
                if let Some(imp) = slot {
                    if let Some(alias) = renames.get(imp.as_str()) {
                        *imp = alias.clone();
                    }
                }
            }
            self.insert_group(hg)?;
        }
        for (name, rs) in addition.export_local_rs {
            let target = renames.get(&name).map_or(name.as_str(), String::as_str);
            self.associate_local(target, &rs)?;
        }
        if let Some(rs) = &addition.global_rs {
            assign_root(&mut self.global_rs, rs, "global")?;
        }
        if let Some(rs) = &addition.default_local_rs {
            assign_root(&mut self.default_local_rs, rs, "default local")?;
        }
        if let Some(sc) = addition.shader_config {
            assign_config(&mut self.shader_config, sc, "shader")?;
        }
        if let Some(pc) = addition.pipeline_config {
            assign_config(&mut self.pipeline_config, pc, "pipeline")?;
        }
        Ok(())
    }

    pub fn merge_shader_config(&mut self, cfg: ShaderConfig) {
        let cur = self.shader_config.get_or_insert(cfg);
        cur.MaxPayloadSizeInBytes = cur.MaxPayloadSizeInBytes.max(cfg.MaxPayloadSizeInBytes);
        cur.MaxAttributeSizeInBytes = cur.MaxAttributeSizeInBytes.max(cfg.MaxAttributeSizeInBytes);
    }

    pub fn merge_pipeline_config(&mut self, cfg: PipelineConfig) {
        let cur = self.pipeline_config.get_or_insert(cfg);
        cur.MaxTraceRecursionDepth = cur.MaxTraceRecursionDepth.max(cfg.MaxTraceRecursionDepth);
        cur.Flags |= cfg.Flags;
    }

    fn associate_local(&mut self, name: &str, rs: &Arc<RootSignature>) -> Result<(), String> {
        let prev = self.export_local_rs.entry(name.into()).or_insert_with(|| rs.clone());
        if prev.hash() != rs.hash() {
            return Err(format!("conflicting DXR local roots for '{name}'"));
        }
        Ok(())
    }

    fn insert_export(&mut self, export: ShaderExport) -> Result<(), String> {
        let name = &export.export_name;
        if self.hit_groups.contains_key(name) || self.exports.get(name).is_some_and(|e| e != &export) {
            return Err(format!("conflicting DXR export '{name}'"));
        }
        self.exports.insert(name.clone(), export);
        Ok(())
    }

    fn insert_group(&mut self, group: HitGroupDesc) -> Result<(), String> {
        let name = &group.export;
        if self.exports.contains_key(name) || self.hit_groups.get(name).is_some_and(|g| g != &group) {
            return Err(format!("conflicting DXR hit group '{name}'"));
        }
        self.hit_groups.insert(name.clone(), group);
        Ok(())
    }

    /// Add exports from a DXIL library subobject.
    pub fn add_dxil_library(&mut self, lib: &DxilLibraryDesc) -> Result<(), String> {
        let container = Container::parse(&lib.dxil).map_err(|e| format!("DXIL library: {e}"))?;
        // Resolve any embedded default only after collecting explicit roots
        // from all subobjects and imported collections, in either input order.
        let (funcs, _) = library_entries(&container)?;

        let export = |name: &str, target: &str, kind| ShaderExport {
            export_name: name.to_string(),
            target_name: target.to_string(),
            kind,
            dxil: lib.dxil.clone(),
        };
        if lib.exports.is_empty() {
            for f in &funcs {
                if is_rt_kind(f.kind) {
                    self.insert_export(export(&f.unmangled_name, &f.unmangled_name, f.kind))?;
                }
            }
        } else {
            for exp in &lib.exports {
                if exp.flags != 0 {
                    return Err(format!("unsupported DXR flags {} on export '{}'", exp.flags, exp.name));
                }
                let target = exp.export_to_rename.as_deref().unwrap_or(&exp.name);
                let f = funcs.iter().find(|f| f.unmangled_name == target || f.name == target)
                    .ok_or_else(|| format!("DXR library has no RDAT export '{target}'"))?;
                if !is_rt_kind(f.kind) {
                    return Err(format!("unsupported DXR export '{target}' of kind {:?}", f.kind));
                }
                self.insert_export(export(&exp.name, &f.unmangled_name, f.kind))?;
            }
        }
        Ok(())
    }

    /// Merge a `COLLECTION`. Its default local root belongs only to its
    /// own exports. Do not apply it to unrelated libraries in the parent.
    pub fn merge_collection(&mut self, col: &StateObjectDesc, exports: &[ExportSpec]) -> Result<(), String> {
        if exports.is_empty() {
            // Group associations already cover their components. Turning the
            // collection default into an explicit association on a component
            // could conflict with its group's local root.
            let grouped: std::collections::HashSet<_> = col.hit_groups.values()
                .flat_map(|g| [&g.closest_hit, &g.any_hit, &g.intersection])
                .filter_map(|n| n.as_deref())
                .collect();
            for (name, shader) in &col.exports {
                self.insert_export(shader.clone())?;
                if !grouped.contains(name.as_str()) {
                    if let Some(rs) = col.local_rs_for_export(name) {
                        self.associate_local(name, rs)?;
                    }
                }
            }
            for group in col.hit_groups.values() {
                self.insert_group(group.clone())?;
                if let Some(rs) = col.local_rs_for_hit_group(group) {
                    self.associate_local(&group.export, rs)?;
                }
            }
            // Collections can also associate imports resolved by the parent.
            for (name, rs) in &col.export_local_rs {
                self.associate_local(name, rs)?;
            }
        } else {
            for exp in exports {
                if exp.flags != 0 {
                    return Err(format!("unsupported DXR flags {} on export '{}'", exp.flags, exp.name));
                }
                let src_name = exp.export_to_rename.as_deref().unwrap_or(&exp.name);
                if let Some(se) = col.exports.get(src_name) {
                    let mut cloned = se.clone();
                    cloned.export_name = exp.name.clone();
                    self.insert_export(cloned)?;
                    if let Some(rs) = col.local_rs_for_export(src_name) {
                        self.associate_local(&exp.name, rs)?;
                    }
                } else if let Some(hg) = col.hit_groups.get(src_name) {
                    let mut cloned = hg.clone();
                    cloned.export = exp.name.clone();
                    for imp in [&hg.closest_hit, &hg.any_hit, &hg.intersection].into_iter().flatten() {
                        if let Some(se) = col.exports.get(imp) {
                            self.insert_export(se.clone())?;
                        }
                        if let Some(rs) = col.export_local_rs.get(imp) {
                            self.associate_local(imp, rs)?;
                        }
                    }
                    self.insert_group(cloned)?;
                    if let Some(rs) = col.local_rs_for_hit_group(hg) {
                        self.associate_local(&exp.name, rs)?;
                    }
                } else {
                    return Err(format!("existing collection has no export '{src_name}'"));
                }
            }
        }
        if let Some(rs) = &col.global_rs {
            assign_root(&mut self.global_rs, rs, "global")?;
        }
        if let Some(sc) = col.shader_config {
            assign_config(&mut self.shader_config, sc, "shader")?;
        }
        if let Some(pc) = col.pipeline_config {
            assign_config(&mut self.pipeline_config, pc, "pipeline")?;
        }
        Ok(())
    }

    /// Resolve the local root signature associated with `export_name`.
    pub fn local_rs_for_export(&self, export_name: &str) -> Option<&Arc<RootSignature>> {
        self.export_local_rs.get(export_name).or(self.default_local_rs.as_ref())
    }

    /// Resolve the local root signature for a hit group (checks the hit group export name first,
    /// then its constituent shader imports, then the default local root signature).
    pub fn local_rs_for_hit_group(&self, hg: &HitGroupDesc) -> Option<&Arc<RootSignature>> {
        dxil_metal::ray::hit_local(hg, &self.export_local_rs, self.default_local_rs.as_ref())
    }

    /// Build the `RayTracingConfig` passed to Metal Shader Converter for every shader in this
    /// pipeline. Uses the `All` intrinsic defaults per `ADVICE_DXR.md` §3.2 so `AddToStateObject`
    /// never invalidates previously compiled shaders.
    pub fn ray_tracing_config(&self) -> RayTracingConfig {
        dxil_metal::ray::configuration(self.shader_config, self.pipeline_config)
    }
}

pub(super) fn library_entries<'a>(
    container: &Container<'a>,
) -> Result<(Vec<dxbc::LibraryFunction>, Option<&'a [u8]>), String> {
    if container.program().is_none_or(|p| p.kind != ProgramKind::Library) {
        return Err("DXR state requires a DXIL library".into());
    }
    let embedded = container.library_global_root_signature().map_err(|e| e.to_string())?;
    let funcs = container.library_functions();
    if funcs.is_empty() {
        return Err("DXR library has no readable RDAT function table".into());
    }
    // MSC is addressed by the original unmangled name. Refuse ambiguous
    // overloads even when the D3D export was selected by its mangled name.
    let mut names = std::collections::HashSet::new();
    for f in funcs.iter().filter(|f| is_rt_kind(f.kind)) {
        if !names.insert(&f.unmangled_name) {
            return Err(format!("ambiguous DXR library entry '{}'", f.unmangled_name));
        }
    }
    Ok((funcs, embedded))
}

fn is_rt_kind(k: ProgramKind) -> bool {
    matches!(
        k,
        ProgramKind::RayGeneration
            | ProgramKind::Miss
            | ProgramKind::ClosestHit
            | ProgramKind::AnyHit
            | ProgramKind::Intersection
            | ProgramKind::Callable
    )
}

// ---------------------------------------------------------------------------
// Compiled raytracing pipeline & StateObject
// ---------------------------------------------------------------------------

pub type MtlVisibleFunctionTable = ProtocolObject<dyn MTLVisibleFunctionTable>;
pub type MtlIntersectionFunctionTable = ProtocolObject<dyn MTLIntersectionFunctionTable>;

/// Compiled Metal 4 resources for an executable `RAYTRACING_PIPELINE` state object.
pub struct RaytracingPipeline {
    /// Portable state-object identity and the exact specialized link used by the device cache.
    pub recipe_key: u128,
    pub cache_key: u128,
    /// The producer of every linked function, including the generated helpers.
    pub producer: &'static str,
    /// Exact namespace used to resolve the whole link.
    pub compiler_fingerprint: String,
    /// Tier-1 dependencies in link order, or one whole-state native library.
    pub shader_keys: Vec<u128>,
    /// Linked dispatch kernel.
    pub pso: Retained<MtlComputePipeline>,
    /// Resident visible function table (index 0 = null, 1..=N = compiled visible functions).
    pub vft: Option<Retained<MtlVisibleFunctionTable>>,
    /// Resident intersection function table (index 0 = triangle wrapper, index 1 = procedural wrapper).
    pub ift: Option<Retained<MtlIntersectionFunctionTable>>,
    pub(crate) native: Option<super::native::Runtime>,
    pub vft_gpu_id: u64,
    pub ift_gpu_id: u64,
    /// Kept alive for the lifetime of the pipeline.
    pub libraries: Vec<Retained<MtlLibrary>>,
}
unsafe impl Send for RaytracingPipeline {}
unsafe impl Sync for RaytracingPipeline {}

impl RaytracingPipeline {
    /// Single linked artifact and the global bindings of all executable stages.
    pub fn native_shader(&self) -> Option<&dxil_metal::CompiledShader> {
        self.native.as_ref().map(|rt| rt.shader.as_ref())
    }
}

impl Drop for RaytracingPipeline {
    fn drop(&mut self) {
        if let Some(d) = crate::metal::device() {
            if let Some(table) = &self.vft {
                d.remove_resident(ProtocolObject::from_ref(&**table));
            }
            if let Some(table) = &self.ift {
                d.remove_resident(ProtocolObject::from_ref(&**table));
            }
        }
    }
}

/// Backing representation of `ID3D12StateObject` and `ID3D12StateObjectProperties1`.
pub struct StateObject {
    pub desc: StateObjectDesc,
    /// `Some` for `D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE`, `None` for `COLLECTION`.
    pub pipeline: Option<RaytracingPipeline>,
    /// 32-byte `IRShaderIdentifier` per export name (raygen, miss, callable, and hit groups).
    pub identifiers: HashMap<String, ShaderIdentifier>,
    /// Pipeline stack size (stored for `GetPipelineStackSize` / `SetPipelineStackSize`).
    pub stack_size: std::sync::atomic::AtomicU64,
}

impl StateObject {
    /// Build a `StateObject` from its parsed description.
    pub fn new(mut desc: StateObjectDesc) -> Result<Arc<StateObject>, String> {
        if desc.ty == STATE_OBJECT_TYPE_COLLECTION {
            return Ok(Arc::new(StateObject {
                desc,
                pipeline: None,
                identifiers: HashMap::new(),
                stack_size: std::sync::atomic::AtomicU64::new(0),
            }));
        }
        let capture = RayCapture::new(&desc)?;
        desc.global_rs = capture.global_rs.clone();
        let link = Link::resolve(&desc, capture.key)?;
        let (pipeline, identifiers) = link.build(&desc, pso_cache()?)?;
        if !pso_manifest::is_prewarming() && !dxil_metal::cache::is_cache_only_mode() {
            if let Some(writer) = pso_manifest::global_writer() {
                if let Err(e) = writer.record_ray_capture(&capture) {
                    log::warn!(target: "d3d", "DXR manifest record failed: {e}");
                }
            }
        }
        let default_stack = desc
            .pipeline_config
            .map_or(1, |c| c.MaxTraceRecursionDepth.max(1) as u64)
            * 2048;
        Ok(Arc::new(StateObject {
            desc,
            pipeline: Some(pipeline),
            identifiers,
            stack_size: std::sync::atomic::AtomicU64::new(default_stack),
        }))
    }

    /// Report sticky GPU validation faults for this native link. Reference
    /// pipelines and collections have no equivalent diagnostic word.
    ///
    /// Wait for queue collection (e.g. Queue::wait_idle) before checking.
    /// A still-recorded or in-flight dispatch reports pending. No GPU memory
    /// is read by the caller.
    pub fn check_dispatch_status(&self) -> Result<(), String> {
        let native = self.pipeline.as_ref().and_then(|p| p.native.as_ref())
            .ok_or("state has no native DispatchRays diagnostics")?;
        native.status.check()
    }

    /// Look up the opaque 32-byte shader identifier for `export_name`.
    pub fn shader_identifier(&self, export_name: &str) -> Option<&ShaderIdentifier> {
        self.identifiers.get(export_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn shader_identifier_and_dispatch_rays_layouts_match_msc() {
        assert_eq!(std::mem::size_of::<ShaderIdentifier>(), 32);
        assert_eq!(std::mem::size_of::<DispatchRaysDesc>(), 104);
        assert_eq!(std::mem::size_of::<DispatchRaysArgument>(), 152);

        let id = ShaderIdentifier {
            intersection_shader_handle: 3,
            shader_handle: 7,
            local_root_signature_samplers_buffer: 0x1234_5678,
            pad0: 0,
        };
        let b = id.as_bytes();
        assert_eq!(u64::from_le_bytes(b[0..8].try_into().unwrap()), 3);
        assert_eq!(u64::from_le_bytes(b[8..16].try_into().unwrap()), 7);
        assert_eq!(u64::from_le_bytes(b[16..24].try_into().unwrap()), 0x1234_5678);
    }

    #[test]
    fn parses_collection_and_associations() {
        let hg_name = wide("HitGroup0");
        let ch_name = wide("ClosestHit0");
        let ah_name = wide("AnyHit0");

        let hg_raw = RawHitGroupDesc {
            HitGroupExport: hg_name.as_ptr(),
            Type: HIT_GROUP_TYPE_TRIANGLES,
            _pad: 0,
            AnyHitShaderImport: ah_name.as_ptr(),
            ClosestHitShaderImport: ch_name.as_ptr(),
            IntersectionShaderImport: std::ptr::null(),
        };
        let sc_raw = ShaderConfig { MaxPayloadSizeInBytes: 16, MaxAttributeSizeInBytes: 8 };
        let pc_raw = PipelineConfig { MaxTraceRecursionDepth: 2, Flags: PIPELINE_FLAG_SKIP_PROCEDURAL_PRIMITIVES };

        let dummy_lrs = RootSignature::new_deferred(dxil_metal::RootSignatureDesc::covering(&[]));
        let lrs_ptr: *mut c_void = 0xDEAD_BEEFusize as *mut c_void;
        let export_ptrs = [hg_name.as_ptr()];

        let mut subs = [
            RawStateSubobject {
                Type: subobject_type::HIT_GROUP,
                _pad: 0,
                pDesc: (&hg_raw as *const RawHitGroupDesc).cast(),
            },
            RawStateSubobject {
                Type: subobject_type::RAYTRACING_SHADER_CONFIG,
                _pad: 0,
                pDesc: (&sc_raw as *const ShaderConfig).cast(),
            },
            RawStateSubobject {
                Type: subobject_type::RAYTRACING_PIPELINE_CONFIG1,
                _pad: 0,
                pDesc: (&pc_raw as *const PipelineConfig).cast(),
            },
            RawStateSubobject {
                Type: subobject_type::LOCAL_ROOT_SIGNATURE,
                _pad: 0,
                pDesc: (&lrs_ptr as *const *mut c_void).cast(),
            },
            RawStateSubobject {
                Type: subobject_type::SUBOBJECT_TO_EXPORTS_ASSOCIATION,
                _pad: 0,
                pDesc: std::ptr::null(),
            },
        ];
        let assoc_raw = RawSubobjectToExportsAssociation {
            pSubobjectToAssociate: &subs[3],
            NumExports: 1,
            _pad: 0,
            pExports: export_ptrs.as_ptr(),
        };
        subs[4].pDesc = (&assoc_raw as *const RawSubobjectToExportsAssociation).cast();

        let desc_raw = RawStateObjectDesc {
            Type: STATE_OBJECT_TYPE_COLLECTION,
            NumSubobjects: subs.len() as u32,
            pSubobjects: subs.as_ptr(),
        };

        let parsed = unsafe {
            StateObjectDesc::from_raw(
                &desc_raw,
                None,
                |p| (p == lrs_ptr).then(|| dummy_lrs.clone()),
                |_| None,
            )
        }
        .unwrap();

        assert_eq!(parsed.ty, STATE_OBJECT_TYPE_COLLECTION);
        assert_eq!(parsed.hit_groups.len(), 1);
        let hg = &parsed.hit_groups["HitGroup0"];
        assert_eq!(hg.closest_hit.as_deref(), Some("ClosestHit0"));
        assert_eq!(hg.any_hit.as_deref(), Some("AnyHit0"));
        assert!(parsed.local_rs_for_hit_group(hg).is_some());
        assert_eq!(parsed.shader_config, Some(sc_raw));
        assert_eq!(parsed.pipeline_config, Some(pc_raw));
    }

    #[test]
    fn resolves_unaligned_explicit_and_implicit_local_roots_by_original_subobject_address() {
        // The byte immediately after each aligned word boundary models a guest
        // descriptor, string or pointer array with no alignment guarantee.
        unsafe fn odd<T: Copy>(storage: &mut [u64], value: T) -> *mut T {
            assert!(std::mem::size_of_val(storage) > std::mem::size_of::<T>());
            let p = storage.as_mut_ptr().cast::<u8>().add(1).cast::<T>();
            p.write_unaligned(value);
            p
        }
        let fallback = RootSignature::new_deferred(dxil_metal::RootSignatureDesc::covering(&[]));
        let mut alternate = fallback.desc().clone();
        alternate.flags = dxil_metal::root_signature::flags::LOCAL_ROOT_SIGNATURE;
        let explicit = RootSignature::new_deferred(alternate);
        let mut name = [0; 1];
        let mut names = [0; 2];
        let mut roots = [[0; 2]; 2];
        let mut associations = [0; 4];
        let mut subs = [0; 7];
        let mut desc = [0; 3];
        unsafe {
            let n = odd(&mut name, [b'x' as u16, 0]).cast::<u16>() as *const u16;
            let root = |p| RawStateSubobject {
                Type: subobject_type::LOCAL_ROOT_SIGNATURE,
                _pad: 0,
                pDesc: p,
            };
            let a = odd(&mut roots[0], 1usize as *mut c_void);
            let b = odd(&mut roots[1], 2usize as *mut c_void);
            let first = odd(&mut subs, root(a.cast()));
            first.add(1).write_unaligned(root(b.cast()));
            let assoc = odd(&mut associations, RawSubobjectToExportsAssociation {
                pSubobjectToAssociate: first.add(1),
                NumExports: 1,
                _pad: 0,
                pExports: odd(&mut names, n),
            });
            first.add(2).write_unaligned(RawStateSubobject {
                Type: subobject_type::SUBOBJECT_TO_EXPORTS_ASSOCIATION,
                _pad: 0,
                pDesc: assoc.cast(),
            });
            let raw = odd(&mut desc, RawStateObjectDesc {
                Type: STATE_OBJECT_TYPE_COLLECTION,
                NumSubobjects: 3,
                pSubobjects: first,
            });
            let parse = || StateObjectDesc::from_raw(raw, None, |p| match p as usize {
                1 => Some(fallback.clone()),
                2 => Some(explicit.clone()),
                _ => None,
            }, |_| None);
            let parsed = parse().unwrap();
            assert_eq!(parsed.local_rs_for_export("x").unwrap().hash(), explicit.hash());
            assert_eq!(parsed.local_rs_for_export("y").unwrap().hash(), fallback.hash());
            let mut invalid = assoc.read_unaligned();
            invalid.pSubobjectToAssociate = std::ptr::null();
            assoc.write_unaligned(invalid);
            assert!(parse().err().unwrap().contains("no target"));
        }
    }

    #[test]
    fn merge_addition_isolates_colliding_hit_stage_shaders_and_rejects_public_conflicts() {
        let lrs_a = RootSignature::new_deferred(dxil_metal::RootSignatureDesc::covering(&[]));
        let mut lrs_b_desc = lrs_a.desc().clone();
        lrs_b_desc.flags = dxil_metal::root_signature::flags::LOCAL_ROOT_SIGNATURE;
        let lrs_b = RootSignature::new_deferred(lrs_b_desc);
        let mk_exp = |name: &str, kind: ProgramKind, bytes: &[u8]| ShaderExport {
            export_name: name.into(),
            target_name: name.into(),
            kind,
            dxil: Arc::from(bytes),
        };

        let mut base = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, node_mask: 1, ..Default::default() };
        base.insert_export(mk_exp("RayTracingFunc", ProgramKind::ClosestHit, b"dxil-a")).unwrap();
        base.insert_export(mk_exp("SharedAnyHit", ProgramKind::AnyHit, b"dxil-shared")).unwrap();
        base.insert_export(mk_exp("RayGenMain", ProgramKind::RayGeneration, b"dxil-rg-a")).unwrap();
        base.insert_group(HitGroupDesc {
            export: "HG0".into(),
            hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
            closest_hit: Some("RayTracingFunc".into()),
            any_hit: Some("SharedAnyHit".into()),
            intersection: None,
        }).unwrap();
        base.associate_local("RayTracingFunc", &lrs_a).unwrap();

        let mut add = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, node_mask: 1, ..Default::default() };
        add.insert_export(mk_exp("RayTracingFunc", ProgramKind::ClosestHit, b"dxil-b")).unwrap();
        add.insert_export(mk_exp("SharedAnyHit", ProgramKind::AnyHit, b"dxil-shared")).unwrap();
        add.insert_group(HitGroupDesc {
            export: "HG1".into(),
            hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
            closest_hit: Some("RayTracingFunc".into()),
            any_hit: Some("SharedAnyHit".into()),
            intersection: None,
        }).unwrap();
        add.associate_local("RayTracingFunc", &lrs_b).unwrap();

        base.merge_addition(add, false).unwrap();
        assert_eq!(base.hit_groups["HG0"].closest_hit.as_deref(), Some("RayTracingFunc"));
        assert_eq!(&*base.exports["RayTracingFunc"].dxil, b"dxil-a");
        assert_eq!(base.export_local_rs["RayTracingFunc"].hash(), lrs_a.hash());
        let alias = base.hit_groups["HG1"].closest_hit.as_deref().unwrap();
        assert_ne!(alias, "RayTracingFunc");
        assert_eq!(base.exports[alias].target_name, "RayTracingFunc");
        assert_eq!(&*base.exports[alias].dxil, b"dxil-b");
        assert_eq!(base.export_local_rs[alias].hash(), lrs_b.hash());
        assert_eq!(base.hit_groups["HG1"].any_hit.as_deref(), Some("SharedAnyHit"));

        // Public RayGeneration conflict is still rejected.
        let mut bad_rg = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, node_mask: 1, ..Default::default() };
        bad_rg.insert_export(mk_exp("RayGenMain", ProgramKind::RayGeneration, b"dxil-rg-b")).unwrap();
        assert!(base.clone().merge_addition(bad_rg, false).is_err());

        // Conflicting HitGroup name is still rejected.
        let mut bad_hg = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, node_mask: 1, ..Default::default() };
        bad_hg.insert_group(HitGroupDesc {
            export: "HG0".into(),
            hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
            closest_hit: Some("SharedAnyHit".into()),
            any_hit: None,
            intersection: None,
        }).unwrap();
        assert!(base.merge_addition(bad_hg, false).is_err());
    }
}
