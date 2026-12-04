//! A ray library can feed many exports, and two exports may feed one fused
//! function. Keep the whole recorded state as the unit of coverage.
mod native;
use crate::{
    report::{Blocker, Category, Key, Phase, Recipe, Stage},
    requests::{blob, profile, root, Blobs},
    validate::Validator,
};
use d3d12_metal::metal::pso_manifest::restore_ray_state_inputs;
use dxil_metal::{dxbc::ProgramKind, pso_manifest::RayStateRecipe, ray::RayHelper};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub struct RayState {
    mixed_dispatch_key: Option<Key>,
    native: Option<native::NativeLink>,
    state_type: u32,
    flags: u32,
    node_mask: u32,
    max_payload_bytes: Option<u32>,
    max_attribute_bytes: Option<u32>,
    max_recursion_depth: Option<u32>,
    pipeline_flags: Option<u32>,
    default_local_root: Option<Key>,
    local_roots: BTreeMap<String, Key>,
    hit_groups: Vec<HitGroup>,
    reference_helpers: [&'static str; 3],
}

#[derive(Debug, Serialize)]
struct HitGroup {
    export: String,
    hit_group_type: u32,
    closest_hit: Option<String>,
    intersection: Option<String>,
    any_hit: Option<String>,
    fused_intersection_any_hit: bool,
}

pub fn inspect(
    row: &mut Recipe,
    state: &RayStateRecipe,
    blobs: &Blobs,
    validator: &mut Validator,
) -> Result<(), Blocker> {
    // The complete state key includes aliases, root associations, hit imports,
    // specialization and ray configuration. A per-export request would omit
    // dependencies and suggest an independently selectable artifact.
    row.group_key = Some(row.portable_recipe_key);
    row.root_hash = state.global_rs.map(Key);
    row.ray_state = Some(RayState {
        mixed_dispatch_key: None,
        native: None,
        state_type: state.ty,
        flags: state.flags,
        node_mask: state.node_mask,
        max_payload_bytes: state.shader_config.map(|c| c.MaxPayloadSizeInBytes),
        max_attribute_bytes: state.shader_config.map(|c| c.MaxAttributeSizeInBytes),
        max_recursion_depth: state.pipeline_config.map(|c| c.MaxTraceRecursionDepth),
        pipeline_flags: state.pipeline_config.map(|c| c.Flags),
        default_local_root: state.default_local_rs.map(Key),
        local_roots: state
            .export_local_rs
            .iter()
            .map(|(n, &h)| (n.clone(), Key(h)))
            .collect(),
        hit_groups: state
            .hit_groups
            .values()
            .map(|g| HitGroup {
                export: g.export.clone(),
                hit_group_type: g.hit_group_type,
                closest_hit: g.closest_hit.clone(),
                intersection: g.intersection.clone(),
                any_hit: g.any_hit.clone(),
                fused_intersection_any_hit: g.intersection.is_some() && g.any_hit.is_some(),
            })
            .collect(),
        reference_helpers: [
            RayHelper::Dispatch,
            RayHelper::Triangle,
            RayHelper::Procedural,
        ]
        .map(RayHelper::name),
    });

    let mut libraries = BTreeMap::new();
    for (alias, export) in &state.exports {
        let hash = export.dxil_hash;
        let mut stage = libraries
            .entry(hash)
            .or_insert_with(|| {
                let mut lib = Stage::new("lib", Key(hash));
                lib.blocker = blob(blobs, hash)
                    .and_then(|b| profile(&mut lib, b, ProgramKind::Library))
                    .err();
                lib
            })
            .clone();
        stage.stage = export.kind.short_name();
        stage.export_name = Some(alias.clone());
        stage.source_entry = Some(export.target_name.clone());
        stage.blocker = stage.blocker.map(|b| b.at(stage.stage));
        row.stages.push(stage);
    }
    if let Some(b) = row.first_failure() {
        return Err(b);
    }
    let roots: BTreeSet<_> = state
        .global_rs
        .into_iter()
        .chain(state.default_local_rs)
        .chain(state.export_local_rs.values().copied())
        .collect();
    for hash in roots {
        root(blobs, hash)?;
    }
    let desc = restore_ray_state_inputs(state, |hash| {
        blob(blobs, hash).map(<[u8]>::to_vec).map_err(|b| b.detail)
    })
    .map_err(|e| Blocker::new(Category::Invalid, Phase::Input, e))?;
    row.inputs_verified = true;
    native::validate(row, state, desc, validator)
}
