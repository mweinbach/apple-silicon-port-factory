//! Reconstruct the same implicit-entry requests used in renderer PSO creation.
//! Only original, hash-verified bytes enter native dispatch preflight.
use crate::{
    group::Group,
    input::{Frame, Input},
    report::{Blocker, Category, Key, Phase, Recipe, Report, Stage},
    validate::{translate, Batch, Build, RetrySerial, Validator},
};
use dxil_metal::{
    dxbc::{self, Container, ProgramKind},
    pso_manifest::PsoRecipe,
    CompileRequest, RootSignature, RootSignatureDesc, ShaderStage,
};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    fn inspect<'a>(
        &mut self,
        row: &mut Recipe,
        recipe: &PsoRecipe,
        stages: Option<(u128, Vec<Slot>)>,
        blobs: &'a Blobs,
        validator: &mut Validator,
    ) -> Result<Option<Build<'a>>, Blocker> {
        row.kind = recipe.kind_name();
        // Keep the hash of the recorded bytes for auditing and focused builds.
        // The shared projection identifies the renderer's primary ICB group.
        let renderer = Key(recipe.renderer_key());
        row.renderer_recipe_key = Some(renderer);
        row.policy_key = matches!(
            recipe,
            PsoRecipe::Compute { .. } | PsoRecipe::Graphics { .. }
        )
        .then_some(renderer);
        row.required_icb_states = match recipe {
            PsoRecipe::Compute { immut_opt, .. } => vec![!*immut_opt],
            PsoRecipe::Graphics {
                lazy_icb: true,
                with_icb: true,
                ..
            } => vec![false, true],
            PsoRecipe::Graphics { lazy_icb, .. } => vec![!*lazy_icb],
            PsoRecipe::Mesh { with_icb: true, .. } => vec![false, true],
            _ => vec![false],
        };
        recipe.visit_blob_hashes(|h| row.blob_hashes.push(Key(h)));
        let verified = row
            .blob_hashes
            .iter()
            .try_for_each(|h| blob(blobs, h.0).map(|_| ()));
        let Some((rs_hash, slots)) = stages else {
            if let PsoRecipe::OpenGl { state } = recipe {
                return crate::opengl::inspect(row, state, blobs, validator).map(|_| None);
            }
            if let PsoRecipe::Sm13 { state } = recipe {
                return crate::sm13::inspect(row, state, blobs, validator).map(|_| None);
            }
            if let PsoRecipe::Raytracing { state } = recipe {
                // The adapter checks every root and library, retaining the graph
                // and any available profiles even when an individual blob is bad.
                return crate::ray::inspect(row, state, blobs, validator).map(|_| None);
            }
            row.required_icb_states.clear();
            verified?;
            return Err(Blocker::new(
                Category::Unsupported,
                Phase::Input,
                format!("no native request adapter for {}", row.kind),
            ));
        };
        let descriptor = Group::new(recipe, blobs);
        row.root_hash = Some(Key(rs_hash));
        let rs = root(blobs, rs_hash);
        let mut inputs = Vec::new();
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
            if let (Ok(rs), Ok(bytes), Ok(d)) = (&rs, blob(blobs, hash), &descriptor) {
                match d.options(rs, stage) {
                    Err(b) => {
                        info.blocker.get_or_insert(b.at(name));
                    }
                    Ok(opts) => {
                        let req = CompileRequest::new(bytes, Some(rs), &opts).stage(stage);
                        let key = Key(req.cache_key(""));
                        info.request_key = Some(key);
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
        let descriptor = descriptor?;
        row.group_key = row.stage_group_key();
        if let Some(b) = row.first_failure().filter(|b| b.phase == Phase::Input) {
            return Err(b);
        }
        row.inputs_verified = true;
        validator.prepare(row, descriptor, rs, inputs)
    }
}

pub fn inspect(
    input: Input,
    requested: Phase,
    mixed: Result<Option<String>, String>,
    build_recipes: BTreeSet<Key>,
    jobs: usize,
) -> Result<Report, RetrySerial> {
    let mut report = Report::new(&input, requested, build_recipes);
    match mixed {
        Ok(fp) => report.mixed_compiler = fp,
        Err(e) => report.setup_errors.push(e),
    }
    let mut validator = Validator::new(&mut report);
    let mut batch = Batch::new(jobs);
    let mut cache = Cache::default();
    let total = input.frames.len();
    let mut progress = Instant::now();
    for (key, Frame { wire, recipe }) in input.frames {
        if progress.elapsed() >= Duration::from_secs(60) {
            eprintln!(
                "Checked {} of {total} recipes, now processing {key}",
                report.recipes.len() - batch.pending_count()
            );
            progress = Instant::now();
        }
        let mut row = Recipe::new(key, wire);
        let work = match recipe {
            Err(b) => Err(b),
            Ok(r) => {
                // Direct adapters measure process-wide counters around a single
                // link. Finish all earlier groups before entering one of them.
                let stages = slots(&r);
                if stages.is_none() {
                    batch.flush(&validator, &mut report.recipes)?;
                }
                cache.inspect(&mut row, &r, stages, &input.blobs, &mut validator)
            }
        };
        let build = work.unwrap_or_else(|b| {
            row.blocker = Some(b);
            None
        });
        report.recipes.push(row);
        if let Some(build) = build {
            batch.push(build, &validator, &mut report.recipes)?;
        }
    }
    batch.flush(&validator, &mut report.recipes)?;
    validator.finish(&mut report);
    report.summarize();
    Ok(report)
}
