//! Read-only portable identity and declaration evidence. Never use converted shader keys,
//! short profiler tags, the host device or the process cache to infer an original shader.

use crate::json_output::{JsonObj, JsonValue as J};
use anyhow::{ensure, Result};
use dxil_metal::{
    dxbc::{self, Container, ProgramKind},
    pso_manifest::{OpenGlRecipe, PortablePsoManifest, PsoRecipe, RECORDS_FILE},
    root_signature::flags,
    RootSignatureDesc,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) fn full_key(value: &J) -> Option<u128> {
    let s = value.as_str()?;
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(s, 16).ok()
}

pub(super) fn hex(k: u128) -> String {
    format!("{k:032x}")
}

pub(super) struct Recipes {
    manifest: PortablePsoManifest,
    // Repeated identical captures are common. Never pick the first of conflicting recipes.
    index: BTreeMap<u128, Option<usize>>,
    blobs: usize,
    evidence: BTreeMap<u128, J>,
}

impl Recipes {
    pub fn load(path: &Path) -> Result<Self> {
        let dir = if path.ends_with(RECORDS_FILE) { path.parent().unwrap_or(path) } else { path };
        let manifest = PortablePsoManifest::load(dir).map_err(anyhow::Error::msg)?;
        ensure!(
            manifest.clean_tail,
            "{} has a torn, corrupt or unsupported record. Supply a complete portable manifest",
            dir.join(RECORDS_FILE).display()
        );
        let mut index = BTreeMap::<u128, Option<usize>>::new();
        let mut hashes = BTreeSet::new();
        for (i, entry) in manifest.entries.iter().enumerate() {
            let slot = index.entry(entry.key).or_insert(Some(i));
            if slot.is_some_and(|prev| manifest.entries[prev].recipe != entry.recipe) {
                *slot = None;
            }
            entry.recipe.visit_blob_hashes(|h| {
                hashes.insert(h);
            });
        }
        // Verify even unobserved recipes. read_blob also rejects non-regular files and symlinks.
        for &hash in &hashes {
            manifest.read_blob(hash).map_err(anyhow::Error::msg)?;
        }
        Ok(Self { manifest, index, blobs: hashes.len(), evidence: BTreeMap::new() })
    }

    pub fn summary(&self) -> J {
        JsonObj::new()
            .str("content_digest", hex(self.manifest.content_digest()))
            .usize("records", self.manifest.entries.len())
            .usize("unique_recipes", self.index.len())
            .usize("verified_blobs", self.blobs)
            .usize("matched_recipes", self.evidence.len())
            .str_array("ambiguous_keys", self.index.iter().filter(|(_, i)| i.is_none()).map(|(&k, _)| hex(k)))
            .str_array("unmatched_keys", self.index.iter().filter(|(k, i)| i.is_some() && !self.evidence.contains_key(k)).map(|(&k, _)| hex(k)))
            .str("unmatched_reason", "No unambiguous contributor match in the reported scope. Execution outside the retained data is unknown.")
            .build()
    }

    pub fn resolve(&mut self, key: &J, kind: Option<&str>) -> Result<(&'static str, &'static str, J)> {
        let Some(k) = full_key(key) else {
            let reason = if kind == Some("synthetic") {
                "synthetic_operation"
            } else if key.is_null() {
                "no_portable_recipe_key"
            } else {
                "invalid_portable_recipe_key"
            };
            return Ok(("missing", reason, J::Null));
        };
        let Some(index) = self.index.get(&k) else {
            return Ok(("missing", "key_not_in_manifest", J::Null));
        };
        let Some(i) = *index else {
            return Ok(("ambiguous", "conflicting_manifest_records", J::Null));
        };
        let recipe = &self.manifest.entries[i].recipe;
        let name = recipe.kind_name();
        if kind.is_some_and(|p| p != name && Some(p) != name.strip_suffix("_icb")) {
            return Ok(("ambiguous", "pipeline_kind_conflict", J::Null));
        }
        if let std::collections::btree_map::Entry::Vacant(slot) = self.evidence.entry(k) {
            slot.insert(original(&self.manifest, recipe)?);
        }
        Ok(("matched", "verified_portable_key", self.evidence[&k].clone()))
    }
}

fn stage_hashes(recipe: &PsoRecipe) -> J {
    use PsoRecipe::*;
    let stages = match *recipe {
        OpenGl { ref state } => match state.as_ref() {
            OpenGlRecipe::Compute { compute } => vec![("compute", Some(compute.source_hash))],
            OpenGlRecipe::Graphics { vertex, fragment } => vec![
                ("vertex", Some(vertex.source_hash)),
                ("fragment", Some(fragment.source_hash)),
            ],
        },
        Vulkan { ref state } => state
            .stage_refs()
            .into_iter()
            .map(|(st, r)| {
                let name = match st {
                    dxil_metal::ShaderStage::Vertex => "vertex",
                    dxil_metal::ShaderStage::Fragment => "fragment",
                    dxil_metal::ShaderStage::Compute => "compute",
                    _ => "stage",
                };
                (name, Some(r.spirv_hash))
            })
            .collect(),
        Raytracing { ref state } => {
            return J::Object(state.exports.iter().map(|(alias, export)| {
                (alias.clone(), J::Str(hex(export.dxil_hash)))
            }).collect());
        }
        Compute { cs_hash, .. } => vec![("cs", Some(cs_hash))],
        Sm13 { ref state } => vec![("vs", Some(state.vs.hash)), ("ps", Some(state.ps.hash))],
        Graphics { vs_hash, ps_hash, .. } => vec![("vs", Some(vs_hash)), ("ps", ps_hash)],
        Mesh { as_hash, ms_hash, ps_hash, .. } => {
            vec![("as", as_hash), ("ms", Some(ms_hash)), ("ps", ps_hash)]
        }
        Geometry { vs_hash, gs_hash, ps_hash, .. } => {
            vec![("vs", Some(vs_hash)), ("gs", Some(gs_hash)), ("ps", ps_hash)]
        }
        Tessellation { vs_hash, hs_hash, ds_hash, gs_hash, ps_hash, .. } => vec![
            ("vs", Some(vs_hash)),
            ("hs", Some(hs_hash)),
            ("ds", Some(ds_hash)),
            ("gs", gs_hash),
            ("ps", ps_hash),
        ],
    };
    J::Object(stages.into_iter().filter_map(|(name, h)| Some((name.into(), J::Str(hex(h?))))).collect())
}

fn original(manifest: &PortablePsoManifest, recipe: &PsoRecipe) -> Result<J> {
    let read = |hash| manifest.read_blob(hash).map_err(anyhow::Error::msg);
    let mut excluded = BTreeSet::new();
    let mut unknown = Vec::new();
    let global = match recipe {
        PsoRecipe::OpenGl { .. } => None,
        PsoRecipe::Vulkan { .. } => None,
        PsoRecipe::Raytracing { state } => state.global_rs,
        PsoRecipe::Sm13 { .. } => None,
        _ => Some(recipe.root_sig_hash()),
    };
    let root = if let Some(hash) = global {
        match RootSignatureDesc::from_blob(&read(hash)?) {
            Ok(rs) => JsonObj::new()
                .str("flags", format!("{:#x}", rs.flags))
                .bool("permits_resource_heap_indexing", rs.flags & flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED != 0)
                .bool("permits_sampler_heap_indexing", rs.flags & flags::SAMPLER_HEAP_DIRECTLY_INDEXED != 0)
                .usize("parameters", rs.parameters.len())
                .usize("static_samplers", rs.static_samplers.len())
                .build(),
            Err(e) => {
                unknown.push(format!("root_signature: {e}"));
                J::Null
            }
        }
    } else {
        J::Null
    };
    let (compute, options) = if let PsoRecipe::Compute { cs_hash, pin_tg, immut_opt, .. } = recipe {
        (
            compute_evidence(&read(*cs_hash)?, &mut excluded, &mut unknown),
            JsonObj::new().bool("pin_tg", *pin_tg).bool("immut_opt", *immut_opt).build(),
        )
    } else if let PsoRecipe::OpenGl { state } = recipe {
        match state.as_ref() {
            OpenGlRecipe::Compute { compute } => {
                // Dispatch capture and the DXIL shortlist require a Direct3D root signature.
                excluded.insert("opengl_compute".into());
                (
                    JsonObj::new().str("format", "glsl").str("entry_point", "main").build(),
                    JsonObj::new().bool("optimize", compute.optimize).build(),
                )
            }
            OpenGlRecipe::Graphics { .. } => {
                excluded.insert("non_compute_pipeline".into());
                (J::Null, J::Null)
            }
        }
    } else if let PsoRecipe::Vulkan { state } = recipe {
        match state.as_ref() {
            dxil_metal::pso_manifest::VulkanRecipe::Compute { compute } => {
                excluded.insert("vulkan_compute".into());
                (
                    JsonObj::new()
                        .str("format", "spirv")
                        .str("entry_point", &compute.entry)
                        .build(),
                    JsonObj::new().bool("optimize", compute.optimize).build(),
                )
            }
            dxil_metal::pso_manifest::VulkanRecipe::Graphics { .. }
            | dxil_metal::pso_manifest::VulkanRecipe::Mesh { .. }
            | dxil_metal::pso_manifest::VulkanRecipe::Geometry { .. }
            | dxil_metal::pso_manifest::VulkanRecipe::Tessellation { .. }
            | dxil_metal::pso_manifest::VulkanRecipe::TessellationGeometry { .. }
            | dxil_metal::pso_manifest::VulkanRecipe::RayTracing { .. } => {
                excluded.insert("non_compute_pipeline".into());
                (J::Null, J::Null)
            }
        }
    } else {
        excluded.insert("non_compute_pipeline".into());
        (J::Null, J::Null)
    };
    let eligibility = if !excluded.is_empty() {
        "excluded"
    } else if !unknown.is_empty() {
        "unknown"
    } else {
        "metadata_candidate"
    };
    Ok(JsonObj::new()
        .str("kind", recipe.kind_name())
        .val("stage_hashes", stage_hashes(recipe))
        .val("root_signature_hash", global.map_or(J::Null, |hash| J::Str(hex(hash))))
        .val("root_signature", root)
        .val("compute", compute)
        .val("compute_options", options)
        .str("eligibility", eligibility)
        .str_array("unsupported_features", excluded)
        .str_array("missing_evidence", unknown)
        .build())
}

// Declaration-only subset of the initial DXIL compute screen in SHADER_PIPELINE_EVIDENCE.
// A permitted heap is not proof of an access. No opcode, reachability or output-store claims.
fn compute_evidence(bytes: &[u8], excluded: &mut BTreeSet<String>, unknown: &mut Vec<String>) -> J {
    let c = match Container::parse(bytes) {
        Ok(c) => c,
        Err(e) => {
            unknown.push(e.to_string());
            return J::Null;
        }
    };
    let program = c.program();
    if c.is_sm4_bytecode() {
        excluded.insert("legacy_token_stream".into());
    } else if program.is_none() {
        unknown.push("missing_or_invalid_dxil_program".into());
    } else if c
        .part(dxbc::FOURCC_DXIL)
        .and_then(dxil_metal::bitcode::dxil_part_bitcode)
        .is_none_or(|b| b.is_empty())
    {
        unknown.push("missing_dxil_bitcode".into());
    }
    if program.is_some_and(|p| p.kind != ProgramKind::Compute) {
        excluded.insert("non_compute_program".into());
    }
    let flags = c.part(dxbc::FOURCC_SFI0).filter(|s| s.len() >= 8).map(|_| c.feature_flags());
    if let Some(bits) = flags {
        // 64UAVs and TypedUAVLoadAdditionalFormats (the latter still needs view checks).
        for name in dxbc::feature_names(bits & !0x808) {
            excluded.insert(format!("SFI0.{name}"));
        }
    } else {
        unknown.push("missing_or_invalid_sfi0".into());
    }
    let bindings = c.psv_resources();
    let texture_2d = bindings.as_ref().and_then(|rs| {
        if rs.iter().any(|r| r.kind == 2) {
            Some(true)
        } else {
            rs.iter().all(|r| r.kind != 0).then_some(false)
        }
    });
    let resources = if let Some(bindings) = bindings {
        J::Array(
            bindings
                .into_iter()
                .map(|r| {
                    if r.upper_bound == u32::MAX {
                        excluded.insert("unbounded_range".into());
                    } else if r.lower_bound != r.upper_bound {
                        excluded.insert("non_single_register_range".into());
                    }
                    // PSV type/kind pairs for samplers, CBVs, raw/structured buffers and plain 2D views.
                    match (r.res_type, r.kind) {
                        (1, 14) | (2, 13) | (4 | 7, 11) | (5 | 8, 12) | (3 | 6, 2) => (),
                        (9, _) => {
                            excluded.insert("uav_counter".into());
                        }
                        (_, 0) => unknown.push(format!(
                            "unknown_resource_kind(space={}, register={})",
                            r.space, r.lower_bound
                        )),
                        (_, 10) => {
                            excluded.insert("typed_buffer".into());
                        }
                        (_, kind) if r.is_texture() && kind != 2 => {
                            excluded.insert(format!("non_2d_texture(kind={kind})"));
                        }
                        (ty, kind) => {
                            excluded.insert(format!("unsupported_psv_resource(type={ty},kind={kind})"));
                        }
                    }
                    JsonObj::new()
                        .u64("type", r.res_type.into())
                        .u64("kind", r.kind.into())
                        .u64("space", r.space.into())
                        .u64("lower", r.lower_bound.into())
                        .u64("upper", r.upper_bound.into())
                        .build()
                })
                .collect(),
        )
    } else {
        unknown.push("missing_or_invalid_psv_resources".into());
        J::Null
    };
    let entry = c.entry_point();
    if entry.is_none() && !c.is_sm4_bytecode() {
        unknown.push("unknown_entry_point".into());
    }
    JsonObj::new()
        .str(
            "format",
            if c.is_sm4_bytecode() {
                "legacy"
            } else if c.part(dxbc::FOURCC_DXIL).is_some() {
                "dxil"
            } else {
                "unknown"
            },
        )
        .opt_str("profile", program.map(|p| p.profile()))
        .opt_str("entry_point", entry)
        .opt_str("sfi0_flags", flags.map(|f| format!("{f:#x}")))
        .val("declares_texture_2d", texture_2d.map_or(J::Null, J::Bool))
        .val("typed_uav_format_check", flags.map_or(J::Null, |f| J::Bool(f & 0x800 != 0)))
        .val(
            "sfi0_features",
            flags.map_or(J::Null, |f| J::Array(dxbc::feature_names(f).into_iter().map(J::Str).collect())),
        )
        .val(
            "wave_lane_range",
            c.expected_wave_lane_count()
                .map_or(J::Null, |(lo, hi)| J::Array(vec![J::UInt(lo.into()), J::UInt(hi.into())])),
        )
        .val("psv_resources", resources)
        .build()
}
