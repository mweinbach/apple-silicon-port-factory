//! The dispatch entry selects the producer for a whole v2 ray recipe. A
//! native kernel is self-contained. A reference link additionally needs its
//! wrappers, visible functions and any fused groups at exactly the same keys
//! as live linking. Resolve these without opening a compiler or device.
use super::{decode_entry, read_regular_file_nofollow, Bundle, PortablePsoManifest};
use crate::{
    cache::ray_dispatch_key,
    native_sm13::artifact_path,
    pso_manifest::RayStateRecipe,
    ray::{self, ReferenceExport, ReferencePlan},
    CompileOptions, CompilerPolicy, Error, GpuFamily, RootSignature, RootSignatureDesc,
    ShaderProducer,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn check(
    bundle: &Bundle,
    manifest: &PortablePsoManifest,
    state: &RayStateRecipe,
    recipe: u128,
) -> Result<(), Error> {
    state.validate().map_err(Error::InvalidInput)?;
    let family = [GpuFamily::Apple7, GpuFamily::Apple8, GpuFamily::Apple9]
        .into_iter()
        .find(|&f| f as u32 == bundle.gpu_family)
        .ok_or_else(|| Error::InvalidInput("unsupported ray bundle GPU family".into()))?;
    let base = CompileOptions {
        ray_tracing: Some(ray::configuration(
            state.shader_config,
            state.pipeline_config,
        )),
        ..CompileOptions::for_family(family)
    };
    let ns = &bundle.namespace;
    let read = |key| {
        let file = artifact_path(ns, key);
        let bytes = read_regular_file_nofollow(&bundle.root, &file)
            .map_err(|e| Error::Io(format!("{}: {e}", file.display())))?;
        decode_entry(&bytes, key).map_err(|e| Error::Io(format!("{}: {e}", file.display())))
    };
    let key = ray_dispatch_key(recipe, ns, &base);
    let dispatch = read(key)?;
    match dispatch.producer {
        ShaderProducer::NativeDxil => return ray::check_native_dispatch(&dispatch, key),
        ShaderProducer::Msc if bundle.policy() == CompilerPolicy::PreferNative => {
            ray::check_reference_dispatch(&dispatch, key)?;
        }
        producer => {
            return Err(Error::InvalidInput(format!(
                "unexpected ray dispatch producer {producer:?} at {key:032x}"
            )))
        }
    }

    // Restore only the data needed to derive reference keys. Root signatures
    // must stay deferred even if the verification host has MSC installed.
    let blob = |h| manifest.read_blob(h).map_err(Error::Io);
    let mut roots = BTreeMap::new();
    let mut root = |h| -> Result<Arc<RootSignature>, Error> {
        if let Some(rs) = roots.get(&h) {
            return Ok(Arc::clone(rs));
        }
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_rts0(&blob(h)?)?);
        roots.insert(h, rs.clone());
        Ok(rs)
    };
    let global = state.global_rs.map(&mut root).transpose()?;
    let default = state.default_local_rs.map(&mut root).transpose()?;
    let locals = state
        .export_local_rs
        .iter()
        .map(|(n, &h)| Ok((n.clone(), root(h)?)))
        .collect::<Result<BTreeMap<_, _>, Error>>()?;
    let mut libraries = BTreeMap::new();
    for e in state.exports.values() {
        if let std::collections::btree_map::Entry::Vacant(v) = libraries.entry(e.dxil_hash) {
            v.insert(blob(e.dxil_hash)?);
        }
    }
    let exports = state
        .exports
        .iter()
        .map(|(name, e)| {
            (
                name.clone(),
                ReferenceExport {
                    dxil: &libraries[&e.dxil_hash],
                    target: &e.target_name,
                    kind: e.kind,
                },
            )
        })
        .collect();
    let plan = ReferencePlan::new(
        &exports,
        &state.hit_groups,
        global.as_deref(),
        &locals,
        default.as_ref(),
        &base,
    )?;
    plan.check(&base, ns, read)
}
