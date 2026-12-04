//! Resolve the entire link before touching Metal. Live creation, manifest
//! replay, selective repair and strict verification use the same device key.

use super::pipeline::{RaytracingPipeline, ShaderExport, ShaderIdentifier, StateObjectDesc};
use super::recipe;
use crate::metal::binding::static_sampler_table;
use crate::metal::pipeline::{shader_function_descriptor_with_tbuf, MtlComputePipeline, MtlLibrary};
use dxil_metal::air_tbuf::{TBUF_READ_MASK_FC_NAME, TBUF_WRITE_MASK_FC_NAME};
use dxil_metal::dxbc::ProgramKind;
use dxil_metal::hash::{hash128, KeyHasher};
use dxil_metal::pso_cache::PipelineCache;
use dxil_metal::pso_manifest::ray::TBUF_MASKS;
use dxil_metal::pso_manifest::RayStateRecipe;
use dxil_metal::ray::{self, RayHelper, ReferenceCompiler};
use dxil_metal::{
    BackendKind, CacheConfig, CompileOptions, CompileRequest, CompiledShader, RootSignature, ShaderPipeline,
    ShaderStage,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSArray, NSString};
use objc2_metal::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

fn hash_function(k: &mut KeyHasher, s: &CompiledShader, masks: (u64, u64)) {
    k.u128(s.key).u128(hash128(&s.metallib)).bytes(s.function_name.as_bytes()).u32(s.stage.to_raw());
    hash_specialization(k, &s.reflection, masks);
}

fn hash_specialization(k: &mut KeyHasher, reflection: &dxil_metal::ShaderReflection, masks: (u64, u64)) {
    k.u32(reflection.needs_function_constants as u32).u64(reflection.function_constants.len() as u64);
    for fc in &reflection.function_constants {
        // shader_function_descriptor_with_tbuf sets both named masks as
        // ULong and supplies a zero value of the reflected type otherwise.
        let (ty, value) = match fc.name.as_str() {
            TBUF_READ_MASK_FC_NAME => (MTLDataType::ULong.0 as u32, masks.0),
            TBUF_WRITE_MASK_FC_NAME => (MTLDataType::ULong.0 as u32, masks.1),
            _ => (fc.ty, 0),
        };
        k.bytes(fc.name.as_bytes()).u32(ty).u64(value);
    }
}

fn visible_stage(kind: ProgramKind) -> Result<ShaderStage, String> {
    Ok(match kind {
        ProgramKind::RayGeneration => ShaderStage::RayGeneration,
        ProgramKind::Miss => ShaderStage::Miss,
        ProgramKind::Callable => ShaderStage::Callable,
        ProgramKind::ClosestHit => ShaderStage::ClosestHit,
        ProgramKind::AnyHit => ShaderStage::AnyHit,
        ProgramKind::Intersection => ShaderStage::Intersection,
        _ => return Err(format!("unsupported DXR export kind {kind:?}")),
    })
}

type Identifiers = HashMap<String, ShaderIdentifier>;
pub(super) type LinkedPipeline = (Retained<MtlComputePipeline>, Vec<Retained<MtlLibrary>>);

pub(crate) enum Link {
    Native(super::native::Link),
    Reference(ReferenceLink),
}

impl Link {
    pub fn resolve(desc: &StateObjectDesc, recipe_key: u128) -> Result<Self, String> {
        // Thread-local cache-only callers can be the first user of the shader
        // pipeline. Do not start a worker or open MSC merely to look up a key.
        let offline;
        let pipe =
            if dxil_metal::cache::is_cache_only_mode() && ShaderPipeline::stats_if_initialized().is_none() {
                offline = ShaderPipeline::with_backend(CacheConfig::from_env(), BackendKind::CacheOnly)
                    .map_err(|e| e.to_string())?;
                &offline
            } else {
                ShaderPipeline::global().map_err(|e| e.to_string())?
            };
        let base =
            CompileOptions { ray_tracing: Some(desc.ray_tracing_config()), ..CompileOptions::default() };
        let dispatch = pipe.compile_ray_dispatch(recipe_key, &base, || super::native::pipeline(desc))
            .map_err(|e| format!("DXR recipe {recipe_key:032x} failed. {e}"))?;
        match dispatch {
            ray::Dispatch::Native { shader, layout } => {
                Ok(Self::Native(super::native::Link::new(pipe, recipe_key, shader, layout)))
            }
            ray::Dispatch::Reference(shader) => {
                ReferenceLink::resolve(pipe, desc, recipe_key, base, shader).map(Self::Reference)
            }
        }
    }

    fn key(&self) -> u128 {
        match self {
            Self::Native(link) => link.key(),
            Self::Reference(link) => link.key(),
        }
    }

    fn load_pipeline(&self, cache: &PipelineCache, key: u128) -> Result<LinkedPipeline, String> {
        match self {
            Self::Native(link) => link.load_pipeline(cache, key),
            Self::Reference(link) => link.load_pipeline(cache, key),
        }
    }

    pub fn build(
        &self,
        desc: &StateObjectDesc,
        cache: &PipelineCache,
    ) -> Result<(RaytracingPipeline, Identifiers), String> {
        match self {
            Self::Native(link) => link.build(desc, cache),
            Self::Reference(link) => link.build(desc, cache),
        }
    }
}

pub(crate) struct ReferenceLink {
    recipe_key: u128,
    fingerprint: String,
    helpers: [Arc<CompiledShader>; 3],
    visible: Vec<Arc<CompiledShader>>,
    // A pair of one-based VFT slots, with zero reserved for a null handle.
    slots: BTreeMap<String, (u64, u64)>,
}

impl ReferenceLink {
    fn next_options(&self, base: &CompileOptions, hit_group_type: Option<u32>) -> CompileOptions {
        CompileOptions {
            // Preserve the existing entry naming and standalone .aw2s keys.
            metal_function_name: Some(format!("aw2_rt_fn_{}", self.visible.len() + 1)),
            hit_group_type,
            ..base.clone()
        }
    }

    fn add_visible(
        &mut self,
        compiler: &ReferenceCompiler<'_>,
        export: &ShaderExport,
        global: Option<&RootSignature>,
        local: Option<&RootSignature>,
        options: CompileOptions,
    ) -> Result<u64, String> {
        let req = CompileRequest {
            local_root_signature: local,
            ..CompileRequest::new(&export.dxil, global, &options).entry_point(&export.target_name)
        };
        let shader = compiler
            .visible(&req, visible_stage(export.kind)?)
            .map_err(|e| format!("DXR export '{}' ({}): {e}", export.export_name, export.target_name))?;
        self.visible.push(shader);
        Ok(self.visible.len() as u64)
    }

    fn resolve(
        pipe: &ShaderPipeline,
        desc: &StateObjectDesc,
        recipe_key: u128,
        base: CompileOptions,
        dispatch: Arc<CompiledShader>,
    ) -> Result<Self, String> {
        let compiler = ReferenceCompiler::new(pipe).map_err(|e| e.to_string())?;
        let helper = |kind| compiler.helper(kind, &base).map_err(|e| format!("DXR {kind:?}: {e}"));
        let mut link = Self {
            recipe_key,
            fingerprint: pipe.converter_fingerprint().to_owned(),
            helpers: [
                dispatch,
                helper(RayHelper::Triangle)?,
                helper(RayHelper::Procedural)?,
            ],
            visible: Vec::new(),
            slots: BTreeMap::new(),
        };
        let global = desc.global_rs.as_deref();
        for (name, export) in &desc.exports {
            if !matches!(export.kind, ProgramKind::RayGeneration | ProgramKind::Miss | ProgramKind::Callable)
            {
                continue;
            }
            let local = desc.local_rs_for_export(name).map(Arc::as_ref);
            let slot = link.add_visible(&compiler, export, global, local, link.next_options(&base, None))?;
            link.slots.insert(name.clone(), (slot, 0));
        }

        // Both paths validate imports in the portable graph before resolution.
        let mut closest_slots = HashMap::new();
        for (name, group) in &desc.hit_groups {
            let local = desc.local_rs_for_hit_group(group).map(Arc::as_ref);
            let ty = Some(group.hit_group_type);
            let import = |n: &Option<String>| -> Result<Option<&ShaderExport>, String> {
                n.as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        desc.exports
                            .get(s)
                            .ok_or_else(|| format!("DXR hit group '{name}' has no import '{s}'"))
                    })
                    .transpose()
            };
            let closest = if let Some(ch) = import(&group.closest_hit)? {
                let key = (&ch.export_name, local.map(RootSignature::hash), ty);
                if let Some(slot) = closest_slots.get(&key) {
                    *slot
                } else {
                    let slot =
                        link.add_visible(&compiler, ch, global, local, link.next_options(&base, ty))?;
                    closest_slots.insert(key, slot);
                    slot
                }
            } else {
                0
            };
            let intersection = match (import(&group.intersection)?, import(&group.any_hit)?) {
                (Some(i), Some(a)) => {
                    let shader = compiler
                        .combined(
                            (&i.dxil, &i.target_name),
                            (&a.dxil, &a.target_name),
                            global,
                            local,
                            &link.next_options(&base, ty),
                        )
                        .map_err(|e| format!("DXR fused hit group '{name}': {e}"))?;
                    link.visible.push(shader);
                    link.visible.len() as u64
                }
                (Some(e), None) | (None, Some(e)) => {
                    link.add_visible(&compiler, e, global, local, link.next_options(&base, ty))?
                }
                (None, None) => 0,
            };
            link.slots.insert(name.clone(), (closest, intersection));
        }
        Ok(link)
    }

    pub fn key(&self) -> u128 {
        let mut k = KeyHasher::new("d3d12-metal/dxr/link/v2");
        k.u128(self.recipe_key)
            .bytes(ray::PRODUCER.as_bytes())
            .bytes(self.fingerprint.as_bytes())
            .u64(self.visible.len() as u64);
        for s in self.helpers.iter().chain(&self.visible) {
            hash_function(&mut k, s, TBUF_MASKS);
        }
        k.u64(self.slots.len() as u64);
        for (name, &(shader, intersection)) in &self.slots {
            k.bytes(name.as_bytes()).u64(shader).u64(intersection);
        }
        k.finish()
    }

    fn load_pipeline(&self, cache: &PipelineCache, key: u128) -> Result<LinkedPipeline, String> {
        let d = crate::metal::device().ok_or("no Metal device")?;
        // Strict replay must load the exact bytes included in this key, even
        // after a disk repair in a process with an older request-key library.
        let libraries = self
            .helpers
            .iter()
            .chain(&self.visible)
            .map(|s| {
                objc2::rc::autoreleasepool(|_| {
                    if let Some(lib) =
                        dxil_metal::pso_cache::export_library(&d.dev, s).map_err(|e| e.to_string())?
                    {
                        return Ok(lib);
                    }
                    let data = dispatch2::DispatchData::from_bytes(&s.metallib);
                    d.dev
                        .newLibraryWithData_error(&data)
                        .map_err(|e| format!("DXR library '{}' {:032x}: {e}", s.function_name, s.key))
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let descriptor =
            |i: usize, s: &CompiledShader| shader_function_descriptor_with_tbuf(&libraries[i], s, TBUF_MASKS);
        let mut linked = vec![descriptor(1, &self.helpers[1]), descriptor(2, &self.helpers[2])];
        for (i, s) in self.visible.iter().enumerate() {
            linked.push(descriptor(3 + i, s));
        }
        let linking = MTL4StaticLinkingDescriptor::new();
        linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&linked)));
        let pso_desc = MTL4ComputePipelineDescriptor::new();
        pso_desc.setComputeFunctionDescriptor(Some(&descriptor(0, &self.helpers[0])));
        pso_desc.setStaticLinkingDescriptor(Some(&linking));
        pso_desc.setLabel(Some(&NSString::from_str("DXR raytracing pipeline")));
        let pso = cache
            .compute_pipeline(Some(key), &pso_desc)
            .map_err(|e| format!("DXR link {key:032x} ({}): {e}", ray::PRODUCER))?;

        Ok((pso, libraries))
    }

    pub fn build(
        &self,
        desc: &StateObjectDesc,
        cache: &PipelineCache,
    ) -> Result<(RaytracingPipeline, Identifiers), String> {
        let d = crate::metal::device().ok_or("no Metal device")?;
        let key = self.key();
        let (pso, libraries) = self.load_pipeline(cache, key)?;
        let mut identifiers = HashMap::new();
        for (name, &(shader_handle, intersection_shader_handle)) in &self.slots {
            let local = match desc.hit_groups.get(name) {
                Some(group) => desc.local_rs_for_hit_group(group),
                None => desc.local_rs_for_export(name),
            };
            let samplers = match local {
                Some(rs) => static_sampler_table(rs)?.unwrap_or(0),
                None => 0,
            };
            identifiers.insert(
                name.clone(),
                ShaderIdentifier {
                    shader_handle,
                    intersection_shader_handle,
                    local_root_signature_samplers_buffer: samplers,
                    pad0: 0,
                },
            );
        }

        let handle = |s: &CompiledShader| {
            pso.functionHandleWithName(&NSString::from_str(&s.function_name))
                .ok_or_else(|| format!("DXR link {key:032x} missing function '{}'", s.function_name))
        };
        let vft_desc = MTLVisibleFunctionTableDescriptor::new();
        unsafe { vft_desc.setFunctionCount(self.visible.len() + 1) };
        let vft = pso
            .newVisibleFunctionTableWithDescriptor(&vft_desc)
            .ok_or("newVisibleFunctionTableWithDescriptor failed")?;
        for (i, shader) in self.visible.iter().enumerate() {
            unsafe { vft.setFunction_atIndex(Some(&*handle(shader)?), i + 1) };
        }
        let ift_desc = MTLIntersectionFunctionTableDescriptor::new();
        ift_desc.setFunctionCount(2);
        let ift = pso
            .newIntersectionFunctionTableWithDescriptor(&ift_desc)
            .ok_or("newIntersectionFunctionTableWithDescriptor failed")?;
        for (i, shader) in self.helpers[1..].iter().enumerate() {
            ift.setFunction_atIndex(Some(&*handle(shader)?), i);
        }
        d.add_resident(ProtocolObject::from_ref(&*vft));
        d.add_resident(ProtocolObject::from_ref(&*ift));
        let vft_gpu_id = unsafe { std::mem::transmute::<MTLResourceID, u64>(vft.gpuResourceID()) };
        let ift_gpu_id = unsafe { std::mem::transmute::<MTLResourceID, u64>(ift.gpuResourceID()) };
        Ok((
            RaytracingPipeline {
                recipe_key: self.recipe_key,
                cache_key: key,
                producer: ray::PRODUCER,
                compiler_fingerprint: self.fingerprint.clone(),
                shader_keys: self.helpers.iter().chain(&self.visible).map(|s| s.key).collect(),
                pso,
                vft: Some(vft),
                ift: Some(ift),
                native: None,
                vft_gpu_id,
                ift_gpu_id,
                libraries,
            },
            identifiers,
        ))
    }
}

fn cached_link(
    state: &RayStateRecipe,
    key: u128,
    read: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<Link, String> {
    // Warm launch can consult the ledger before any other code has chosen
    // the live compiler. Do not guess a namespace from arbitrary disk entries.
    if !dxil_metal::cache::is_cache_only_mode() {
        ShaderPipeline::global().map_err(|e| e.to_string())?;
    }
    let desc = recipe::restore(state, read)?;
    dxil_metal::cache::run_cache_only(|| Link::resolve(&desc, key))
}

pub(crate) fn expected_key(
    state: &RayStateRecipe,
    key: u128,
    read: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<u128, String> {
    cached_link(state, key, read).map(|link| link.key())
}

/// A sealed metal-tt archive has no local key index. Check the actual
/// descriptor in that case, without compiling or allocating dispatch tables.
/// A miss leaves the manifest eligible for the normal selective repair path.
pub(crate) fn warm_link_covered(
    cache: &PipelineCache,
    state: &RayStateRecipe,
    key: u128,
    read: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> bool {
    let Ok(link) = cached_link(state, key, read) else { return false };
    let key = link.key();
    cache.has_indexed_compute_key(key)
        || (cache.unindexed_archive_count() != 0
            && objc2::rc::autoreleasepool(|_| {
                dxil_metal::pso_cache::run_archive_only(|| link.load_pipeline(cache, key).is_ok())
            }))
}

pub(crate) fn replay(
    cache: &PipelineCache,
    state: &RayStateRecipe,
    key: u128,
    read: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let desc = recipe::restore(state, read)?;
    Link::resolve(&desc, key)?.build(&desc, cache)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::{FunctionConstant, ShaderReflection, StageInfo};

    #[test]
    fn specialization_identity_tracks_names_types_and_both_effective_masks() {
        let mut reflection = ShaderReflection {
            stage: ShaderStage::ClosestHit,
            function_name: "shade".into(),
            resources: vec![],
            needs_function_constants: true,
            function_constants: [TBUF_READ_MASK_FC_NAME, TBUF_WRITE_MASK_FC_NAME, "other"]
                .into_iter()
                .map(|name| FunctionConstant { name: name.into(), ty: 29 })
                .collect(),
            info: StageInfo::None,
            json: String::new(),
        };
        let key = |r: &ShaderReflection, masks| {
            let mut k = KeyHasher::new("test");
            hash_specialization(&mut k, r, masks);
            k.finish()
        };
        let original = key(&reflection, TBUF_MASKS);
        assert_ne!(key(&reflection, (1, u64::MAX)), original);
        assert_ne!(key(&reflection, (u64::MAX, 1)), original);
        // The binding code always sets the mask as ULong.
        reflection.function_constants[0].ty = 3;
        assert_eq!(key(&reflection, TBUF_MASKS), original);
        reflection.function_constants[2].ty = 3;
        assert_ne!(key(&reflection, TBUF_MASKS), original);
        reflection.function_constants[2].ty = 29;
        reflection.function_constants[2].name = "different".into();
        assert_ne!(key(&reflection, TBUF_MASKS), original);
    }
}
