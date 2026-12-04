//! Reconstruct the same implicit-entry requests used in renderer PSO creation.
//! Only original, hash-verified bytes enter translate_native.
use crate::{
    input::{Frame, Input},
    report::{Blocker, Category, Key, Phase, Recipe, Report, Stage},
    validate::{translate, Validator},
};
use d3d12_metal::{
    metal::{pipeline::portable_pixel_options, pso_manifest::blend_from_portable},
    topology::input_topology,
};
use dxil_metal::{
    dxbc::{self, Container, ProgramKind},
    hash::{hash128, KeyHasher},
    pso_manifest::{encode_recipe, PsoRecipe},
    CompileOptions, CompileRequest, InputTopology, RootSignature, RootSignatureDesc, ShaderStage,
    StageInMode,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub type Blobs = BTreeMap<Key, Result<Vec<u8>, String>>;

pub fn blob(blobs: &Blobs, hash: u128) -> Result<&[u8], Blocker> {
    blobs
        .get(&Key(hash))
        .and_then(|b| b.as_deref().ok())
        .ok_or_else(|| {
            Blocker::new(
                Category::Invalid,
                Phase::Input,
                "missing or corrupt referenced blob",
            )
        })
}

// Retain the recorded key on the row. A lazily requested ICB variant shares
// the base graphics decision, including when its wire key is different.
pub fn policy_key(recipe: &PsoRecipe) -> Option<Key> {
    let mut base = recipe.clone();
    match &mut base {
        PsoRecipe::Compute { .. } => (),
        PsoRecipe::Graphics {
            lazy_icb, with_icb, ..
        } => *with_icb = !*lazy_icb,
        _ => return None,
    }
    Some(Key(hash128(&encode_recipe(&base))))
}

type Slot = (ProgramKind, ShaderStage, u128);

fn slots(recipe: &PsoRecipe) -> Option<(u128, Vec<Slot>)> {
    use ProgramKind as P;
    use ShaderStage as S;
    let mut stages = vec![];
    let (root, pixel) = match recipe {
        PsoRecipe::Compute {
            rs_hash, cs_hash, ..
        } => {
            stages.push((P::Compute, S::Compute, *cs_hash));
            (rs_hash, None)
        }
        PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            ..
        } => {
            stages.push((P::Vertex, S::Vertex, *vs_hash));
            (rs_hash, *ps_hash)
        }
        PsoRecipe::Mesh {
            rs_hash,
            as_hash,
            ms_hash,
            ps_hash,
            ..
        } => {
            if let Some(h) = as_hash {
                stages.push((P::Amplification, S::Amplification, *h));
            }
            stages.push((P::Mesh, S::Mesh, *ms_hash));
            (rs_hash, *ps_hash)
        }
        PsoRecipe::Geometry {
            rs_hash,
            vs_hash,
            gs_hash,
            ps_hash,
            ..
        } => {
            stages.extend([
                (P::Vertex, S::Vertex, *vs_hash),
                (P::Geometry, S::Geometry, *gs_hash),
            ]);
            (rs_hash, *ps_hash)
        }
        PsoRecipe::Tessellation {
            rs_hash,
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            ..
        } => {
            stages.extend([
                (P::Vertex, S::Vertex, *vs_hash),
                (P::Hull, S::Hull, *hs_hash),
                (P::Domain, S::Domain, *ds_hash),
            ]);
            if let Some(h) = gs_hash {
                stages.push((P::Geometry, S::Geometry, *h));
            }
            (rs_hash, *ps_hash)
        }
        _ => return None,
    };
    if let Some(h) = pixel {
        stages.push((P::Pixel, S::Fragment, h));
    }
    Some((*root, stages))
}

pub fn options(recipe: &PsoRecipe, stage: ShaderStage) -> Result<CompileOptions, Blocker> {
    let mut opts = CompileOptions::default();
    if stage == ShaderStage::Fragment {
        let (blend, rtv_formats, sample_count, sample_mask) = match recipe {
            PsoRecipe::Graphics {
                blend,
                rtv_formats,
                sample_count,
                sample_mask,
                ..
            }
            | PsoRecipe::Geometry {
                blend,
                rtv_formats,
                sample_count,
                sample_mask,
                ..
            }
            | PsoRecipe::Tessellation {
                blend,
                rtv_formats,
                sample_count,
                sample_mask,
                ..
            }
            | PsoRecipe::Mesh {
                blend,
                rtv_formats,
                sample_count,
                sample_mask,
                ..
            } => (blend, rtv_formats, *sample_count, *sample_mask),
            _ => {
                return Err(Blocker::new(
                    Category::Invalid,
                    Phase::Input,
                    "unexpected pixel stage",
                ))
            }
        };
        return portable_pixel_options(
            &blend_from_portable(*blend),
            rtv_formats,
            sample_count,
            sample_mask,
        )
        .map_err(|e| Blocker::new(Category::Invalid, Phase::Input, e));
    } else if matches!(
        recipe,
        PsoRecipe::Geometry { .. } | PsoRecipe::Tessellation { .. }
    ) {
        opts.geometry_tessellation_emulation = true;
        if stage == ShaderStage::Vertex {
            opts.stage_in_mode = StageInMode::SeparateFunction;
            opts.input_topology = Some(match recipe {
                PsoRecipe::Geometry { topology_type, .. } => input_topology(*topology_type),
                _ => InputTopology::Patch,
            });
        } else if stage == ShaderStage::Hull {
            opts.input_topology = Some(InputTopology::Patch);
        }
    }
    Ok(opts)
}

pub fn root(blobs: &Blobs, hash: u128) -> Result<std::sync::Arc<RootSignature>, Blocker> {
    let bytes = blob(blobs, hash)?;
    let desc =
        RootSignatureDesc::from_blob(bytes).map_err(|e| Blocker::compiler(Phase::Input, e))?;
    // The renderer records the canonical bare RTS0 hash in the portable key.
    if desc.to_rts0() != bytes {
        return Err(Blocker::new(
            Category::Invalid,
            Phase::Input,
            "noncanonical portable root signature",
        ));
    }
    Ok(RootSignature::new_deferred(desc))
}

pub fn profile(stage: &mut Stage, bytes: &[u8], expected: ProgramKind) -> Result<(), Blocker> {
    let invalid = |msg: &str| Blocker::new(Category::Invalid, Phase::Input, msg);
    let c = Container::parse(bytes).map_err(|e| Blocker::compiler(Phase::Input, e))?;
    let program = c
        .program()
        .ok_or_else(|| invalid("missing shader profile"))?;
    stage.profile = Some(program.profile());
    if c.parts
        .iter()
        .filter(|p| matches!(&p.fourcc, b"DXIL" | b"SHDR" | b"SHEX"))
        .count()
        != 1
    {
        return Err(invalid("ambiguous shader program"));
    }
    if program.kind != expected {
        return Err(invalid("shader profile does not match the recipe stage"));
    }
    if !dxbc::verify_checksum(bytes) {
        return Err(invalid("DXBC checksum mismatch"));
    }
    stage.source_entry = if expected == ProgramKind::Library {
        None // Each ray export supplies its own original entry.
    } else if c.is_sm4_bytecode() {
        Some("main".into())
    } else {
        c.entry_point()
    };
    Ok(())
}

#[derive(Default)]
struct Cache {
    profiles: BTreeMap<(Key, ShaderStage), Stage>,
    stages: BTreeMap<(Key, ShaderStage), Stage>,
}

impl Cache {
    fn inspect(
        &mut self,
        row: &mut Recipe,
        recipe: &PsoRecipe,
        blobs: &Blobs,
        validator: &Validator,
    ) -> Result<(), Blocker> {
        row.kind = recipe.kind_name();
        row.policy_key = policy_key(recipe);
        row.required_icb_states = match recipe {
            PsoRecipe::Compute { immut_opt, .. } => vec![!*immut_opt],
            PsoRecipe::Graphics {
                lazy_icb: true,
                with_icb: true,
                ..
            } => vec![false, true],
            PsoRecipe::Graphics { lazy_icb, .. } => vec![!*lazy_icb],
            _ => vec![],
        };
        recipe.visit_blob_hashes(|h| row.blob_hashes.push(Key(h)));
        let verified = row
            .blob_hashes
            .iter()
            .try_for_each(|h| blob(blobs, h.0).map(|_| ()));
        if let PsoRecipe::Raytracing { state } = recipe {
            // The adapter checks every root and library, retaining the graph
            // and any available profiles even when an individual blob is bad.
            return crate::ray::inspect(row, state, blobs);
        }
        let Some((rs_hash, slots)) = slots(recipe) else {
            verified?;
            return Err(Blocker::new(
                Category::Unsupported,
                Phase::Input,
                format!("no native request adapter for {}", row.kind),
            ));
        };
        row.root_hash = Some(Key(rs_hash));
        let rs = root(blobs, rs_hash);
        let mut inputs = Vec::new();
        let mut group = KeyHasher::new("native-coverage/stage-requests/v1");
        for (kind, stage, hash) in slots {
            let name = kind.short_name();
            let mut info = self
                .profiles
                .entry((Key(hash), stage))
                .or_insert_with(|| {
                    let mut info = Stage::new(name, Key(hash));
                    info.blocker = blob(blobs, hash)
                        .and_then(|b| profile(&mut info, b, kind))
                        .err()
                        .map(|b| b.at(name));
                    info
                })
                .clone();
            if let (Ok(rs), Ok(bytes)) = (&rs, blob(blobs, hash)) {
                match options(recipe, stage) {
                    Err(b) => {
                        info.blocker.get_or_insert(b.at(name));
                    }
                    Ok(opts) => {
                        let req = CompileRequest::new(bytes, Some(rs), &opts).stage(stage);
                        let key = Key(req.cache_key(""));
                        info.request_key = Some(key);
                        group.bytes(name.as_bytes()).u128(key.0);
                        if info.blocker.is_none() && verified.is_ok() {
                            info = self
                                .stages
                                .entry((key, stage))
                                .or_insert_with(|| {
                                    info.blocker =
                                        translate(&req, &mut info).err().map(|b| b.at(name));
                                    info
                                })
                                .clone();
                        }
                        inputs.push((bytes, stage, opts));
                    }
                }
            }
            row.stages.push(info);
        }
        verified?;
        let rs = rs?;
        if row.stages.iter().all(|s| s.request_key.is_some()) {
            row.group_key = Some(Key(group.finish()));
        }
        if let Some(b) = row.first_failure().filter(|b| b.phase == Phase::Input) {
            return Err(b);
        }
        row.inputs_verified = true;
        let requests: Vec<_> = inputs
            .iter()
            .map(|(bytes, stage, opts)| CompileRequest::new(bytes, Some(&rs), opts).stage(*stage))
            .collect();
        validator.validate(row, recipe, &rs, &requests)
    }
}

pub fn inspect(input: Input, requested: Phase) -> Report {
    let mut report = Report::new(&input, requested);
    let validator = Validator::new(&mut report);
    let mut cache = Cache::default();
    let total = input.frames.len();
    let mut progress = Instant::now();
    for (key, Frame { wire, recipe }) in input.frames {
        if progress.elapsed() >= Duration::from_secs(60) {
            eprintln!(
                "Checked {} of {total} recipes, now processing {key}",
                report.recipes.len()
            );
            progress = Instant::now();
        }
        let mut row = Recipe::new(key, wire);
        row.blocker = recipe
            .and_then(|r| cache.inspect(&mut row, &r, &input.blobs, &validator))
            .err();
        report.recipes.push(row);
    }
    validator.finish(&mut report);
    report.summarize();
    report
}
