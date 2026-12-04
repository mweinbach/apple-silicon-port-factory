//! Capture the resolved graph, never raw D3D subobjects, shader identifiers,
//! shader table addresses, Metal handles or guest pointers.

use super::pipeline::{assign_root, library_entries, ShaderExport, StateObjectDesc};
use dxil_metal::dxbc::Container;
use dxil_metal::hash::hash128;
use dxil_metal::pso_manifest::ray::{RayExport, RayStateRecipe};
use dxil_metal::pso_manifest::{encode_recipe, PsoRecipe};
use dxil_metal::{RootSignature, RootSignatureDesc};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct RayCapture {
    pub global_rs: Option<Arc<RootSignature>>,
    pub key: u128,
    pub payload: Vec<u8>,
    pub blobs: BTreeMap<u128, Arc<[u8]>>,
}

fn capture_root(blobs: &mut BTreeMap<u128, Arc<[u8]>>, rs: &RootSignature) -> u128 {
    let bytes = rs.desc().to_rts0();
    let hash = hash128(&bytes);
    blobs.entry(hash).or_insert_with(|| bytes.into());
    hash
}

impl RayCapture {
    pub fn new(desc: &StateObjectDesc) -> Result<Self, String> {
        let mut blobs = BTreeMap::new();
        let mut state = RayStateRecipe {
            ty: desc.ty,
            flags: desc.flags,
            node_mask: desc.node_mask,
            shader_config: desc.shader_config,
            pipeline_config: desc.pipeline_config,
            global_rs: desc.global_rs.as_ref().map(|rs| capture_root(&mut blobs, rs)),
            default_local_rs: desc.default_local_rs.as_ref().map(|rs| capture_root(&mut blobs, rs)),
            export_local_rs: desc
                .export_local_rs
                .iter()
                .map(|(n, rs)| (n.clone(), capture_root(&mut blobs, rs)))
                .collect(),
            hit_groups: desc.hit_groups.clone(),
            ..RayStateRecipe::default()
        };
        // A single library often exports many functions. Hash the shared bytes
        // once. Only the content hash is ever written to the recipe.
        let mut libraries = BTreeMap::new();
        for (name, export) in &desc.exports {
            if name != &export.export_name {
                return Err(format!("DXR export '{name}' disagrees with its public alias"));
            }
            let hash = *libraries.entry(Arc::as_ptr(&export.dxil)).or_insert_with(|| {
                let h = hash128(&export.dxil);
                blobs.insert(h, export.dxil.clone());
                h
            });
            state.exports.insert(
                name.clone(),
                RayExport { kind: export.kind, target_name: export.target_name.clone(), dxil_hash: hash },
            );
        }
        for group in state.hit_groups.values_mut() {
            for import in [&mut group.closest_hit, &mut group.any_hit, &mut group.intersection] {
                if import.as_deref() == Some("") {
                    *import = None;
                }
            }
        }
        state.validate()?;
        let libraries = checked_libraries(&state, |h| Ok(blobs[&h].clone()))?;
        if let Some(rs) = &libraries.fallback {
            state.global_rs = Some(capture_root(&mut blobs, rs));
        }
        let global_rs = desc.global_rs.clone().or(libraries.fallback);
        let payload = encode_recipe(&PsoRecipe::Raytracing { state: Box::new(state) });
        Ok(Self { key: hash128(&payload), payload, blobs, global_rs })
    }
}

struct CheckedLibraries {
    bytes: BTreeMap<u128, Arc<[u8]>>,
    fallback: Option<Arc<RootSignature>>,
}

// The public description and the portable codec can both be constructed
// independently of the D3D parser. Check the original RDAT declarations,
// including exports that are only used when a state object is extended.
fn checked_libraries(
    state: &RayStateRecipe,
    read: impl Fn(u128) -> Result<Arc<[u8]>, String>,
) -> Result<CheckedLibraries, String> {
    let mut fallback = None;
    let mut libs = BTreeMap::new();
    let mut declarations = BTreeMap::new();
    for (alias, export) in &state.exports {
        let h = export.dxil_hash;
        if let std::collections::btree_map::Entry::Vacant(slot) = libs.entry(h) {
            let bytes = read(h)?;
            let c = Container::parse(&bytes).map_err(|e| format!("DXR library {h:032x}: {e}"))?;
            let (functions, embedded) = library_entries(&c)?;
            if let Some(bytes) = embedded.filter(|_| state.global_rs.is_none()) {
                let embedded = RootSignatureDesc::from_rts0(bytes)
                    .map_err(|e| format!("DXR embedded global root: {e}"))?;
                assign_root(&mut fallback, &RootSignature::new_deferred(embedded), "embedded global")?;
            }
            for f in functions {
                declarations.insert((h, f.name), f.kind);
                declarations.insert((h, f.unmangled_name), f.kind);
            }
            slot.insert(bytes);
        }
        if declarations.get(&(h, export.target_name.clone())) != Some(&export.kind) {
            return Err(format!(
                "DXR '{alias}' has no {:?} target '{}' in {h:032x}",
                export.kind, export.target_name
            ));
        }
    }
    Ok(CheckedLibraries { bytes: libs, fallback })
}

/// Both manifest readers verify the requested content hash. Keep roots deferred
/// even on an MSC build so key prediction and strict replay never materialize one.
pub(crate) fn restore(
    state: &RayStateRecipe,
    read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
) -> Result<StateObjectDesc, String> {
    state.validate()?;
    let mut roots = BTreeMap::<u128, Arc<RootSignature>>::new();
    let mut root = |h| -> Result<Arc<RootSignature>, String> {
        if let Some(rs) = roots.get(&h) {
            return Ok(rs.clone());
        }
        let desc =
            RootSignatureDesc::from_rts0(&read_blob(h)?).map_err(|e| format!("DXR root {h:032x}: {e}"))?;
        let rs = RootSignature::new_deferred(desc);
        roots.insert(h, rs.clone());
        Ok(rs)
    };
    let mut desc = StateObjectDesc {
        ty: state.ty,
        flags: state.flags,
        node_mask: state.node_mask,
        shader_config: state.shader_config,
        pipeline_config: state.pipeline_config,
        global_rs: state.global_rs.map(&mut root).transpose()?,
        default_local_rs: state.default_local_rs.map(&mut root).transpose()?,
        hit_groups: state.hit_groups.clone(),
        ..StateObjectDesc::default()
    };
    for (name, &hash) in &state.export_local_rs {
        desc.export_local_rs.insert(name.clone(), root(hash)?);
    }
    let libraries = checked_libraries(state, |h| Ok(read_blob(h)?.into()))?;
    if libraries.fallback.is_some() {
        return Err("DXR recipe omitted the resolved embedded global root".into());
    }
    for (name, export) in &state.exports {
        desc.exports.insert(
            name.clone(),
            ShaderExport {
                export_name: name.clone(),
                target_name: export.target_name.clone(),
                kind: export.kind,
                dxil: libraries.bytes[&export.dxil_hash].clone(),
            },
        );
    }
    Ok(desc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rt::pipeline::{
        DxilLibraryDesc, ExportSpec, HitGroupDesc, HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE,
        STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
    };
    use dxil_metal::pso_manifest::decode_recipe;

    fn collection() -> StateObjectDesc {
        let mut col = StateObjectDesc::default();
        col.add_dxil_library(&DxilLibraryDesc {
            dxil: Arc::from(&include_bytes!("../../tests/fixtures/procedural.lib.dxil")[..]),
            exports: Vec::new(),
        })
        .unwrap();
        let mut root = RootSignatureDesc::covering(&[]);
        col.global_rs = Some(RootSignature::new_deferred(root.clone()));
        root.flags = dxil_metal::root_signature::flags::LOCAL_ROOT_SIGNATURE;
        col.export_local_rs.insert("Shade".into(), RootSignature::new_deferred(root));
        col.hit_groups.insert(
            "Group".into(),
            HitGroupDesc {
                export: "Group".into(),
                hit_group_type: HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE,
                any_hit: Some("Accept".into()),
                closest_hit: Some("Shade".into()),
                intersection: Some("Intersect".into()),
            },
        );
        col
    }

    fn imported() -> StateObjectDesc {
        let mut desc = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, ..Default::default() };
        desc.merge_collection(
            &collection(),
            &[
                ExportSpec { name: "start".into(), export_to_rename: Some("Shoot".into()), flags: 0 },
                ExportSpec { name: "renamed".into(), export_to_rename: Some("Group".into()), flags: 0 },
            ],
        )
        .unwrap();
        desc
    }

    #[test]
    fn library_default_is_resolved_at_link_and_other_rdat_subobjects_fail() {
        let dxil = include_bytes!("../../tests/fixtures/dispatch_rays.lib.dxil");
        let mut desc = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, ..Default::default() };
        desc.add_dxil_library(&DxilLibraryDesc { dxil: Arc::from(&dxil[..]), exports: vec![] }).unwrap();
        let capture = RayCapture::new(&desc).unwrap();
        let PsoRecipe::Raytracing { mut state } = decode_recipe(&capture.payload).unwrap().recipe else {
            panic!()
        };
        let read = |h| Ok(capture.blobs[&h].to_vec());
        assert_eq!(restore(&state, read).unwrap().global_rs.unwrap().desc().parameters.len(), 4);
        state.global_rs = None;
        assert!(restore(&state, read).err().unwrap().contains("omitted"));
        desc.global_rs = Some(RootSignature::new_deferred(RootSignatureDesc::covering(&[])));
        assert_ne!(capture.key, RayCapture::new(&desc).unwrap().key);

        // Locate the fixture's RDAT part 6 table with one 24-byte row.
        let header = [6u32, 32, 1, 24].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        let row = dxil.windows(header.len()).position(|w| w == header).unwrap() + header.len();
        for (field, value) in [(0, 2u32), (8, u32::MAX)] {
            let mut bad = dxil.to_vec();
            bad[row + field..row + field + 4].copy_from_slice(&value.to_le_bytes());
            let err = Container::parse(&bad).unwrap().library_global_root_signature().unwrap_err();
            assert!(err.to_string().contains("RDAT"));
        }
    }

    #[test]
    fn renamed_collection_roundtrips_without_pointers_or_unselected_exports() {
        let a = imported();
        let b = imported();
        assert!(!Arc::ptr_eq(&a.exports["start"].dxil, &b.exports["start"].dxil));
        assert!(!Arc::ptr_eq(a.global_rs.as_ref().unwrap(), b.global_rs.as_ref().unwrap()));
        let captured = RayCapture::new(&a).unwrap();
        let independent = RayCapture::new(&b).unwrap();
        assert_eq!(captured.payload, independent.payload);
        assert_eq!(captured.key, independent.key);
        assert_eq!(captured.blobs, independent.blobs);
        assert_eq!(captured.blobs.len(), 3);
        let PsoRecipe::Raytracing { mut state } = decode_recipe(&captured.payload).unwrap().recipe else {
            panic!()
        };
        assert!(!state.exports.contains_key("Reject"));
        let read = |h| Ok(captured.blobs[&h].to_vec());
        let restored = restore(&state, read).unwrap();
        assert_eq!(restored.exports["start"].target_name, "Shoot");
        assert!(Arc::ptr_eq(&restored.exports["Shade"].dxil, &restored.exports["start"].dxil));
        assert_eq!(restored.export_local_rs["renamed"].hash(), a.export_local_rs["Shade"].hash());
        assert_eq!(RayCapture::new(&restored).unwrap().payload, captured.payload);
        let missing = state.export_local_rs["renamed"];
        assert!(restore(&state, |h| if h == missing { Err("missing local root".into()) } else { read(h) })
            .is_err());
        state.exports.get_mut("Accept").unwrap().target_name = "Shade".into();
        assert!(restore(&state, read).err().unwrap().contains("AnyHit"));
    }

    #[test]
    fn collection_default_stays_in_scope_and_conflicting_roots_fail() {
        let mut col = collection();
        col.default_local_rs = Some(RootSignature::new_deferred(RootSignatureDesc::covering(&[])));
        let mut desc = StateObjectDesc { ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, ..Default::default() };
        desc.merge_collection(&col, &[]).unwrap();
        assert!(desc.local_rs_for_export("Shoot").is_some());
        assert!(desc.local_rs_for_export("outside").is_none());
        RayCapture::new(&desc).unwrap();
        desc.export_local_rs.insert("Accept".into(), col.default_local_rs.unwrap());
        assert!(RayCapture::new(&desc).err().unwrap().contains("conflicting local roots"));
    }
}
