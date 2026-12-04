//! Standalone bridge to the repository's actual codecs and comparison backends.
//! Tab-separated records are private to the Python driver. Shader bytes arrive on stdin.
use dxil_metal::{
    compile_uncached, dxbc,
    hash::hash128,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    root_signature::{flags, RootDescriptorKind, RootParameterKind, RootParameterLayoutKind},
    spirv_metal::{translate_spirv_to_msl_with_opts, MslCompileOptions},
    CompileOptions, CompileRequest, ResourceType, RootSignature, RootSignatureDesc, ShaderStage,
    StageInfo,
};
use std::{env, error::Error, fs, io::Read};

fn name(s: &str) -> Result<&str, &'static str> {
    if s.chars().any(char::is_control) {
        Err("invalid control character in entry")
    } else {
        Ok(s)
    }
}

// Keep this in lockstep with the runtime's top-level argument buffer layout.
// Rows identify the source of each projection. Static sampler state and
// volatility still belong to the root blob, identified by its exact hash.
fn root(bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let desc = RootSignatureDesc::from_blob(bytes)?;
    let layout = desc.layout();
    println!(
        "root\t{:032x}\t{:?}\t{}\t{}",
        hash128(bytes),
        desc.version,
        desc.flags,
        layout.size
    );
    for (i, (p, l)) in desc.parameters.iter().zip(&layout.parameters).enumerate() {
        let (v, off, size) = (p.visibility, l.offset, l.size);
        match (&p.kind, &l.kind) {
            (
                RootParameterKind::DescriptorTable(src),
                RootParameterLayoutKind::DescriptorTable { ranges, .. },
            ) => {
                let mut unbounded = false;
                for (raw, r) in src.iter().zip(ranges) {
                    if unbounded
                        && raw.offset_in_descriptors_from_table_start
                            == flags::DESCRIPTOR_RANGE_OFFSET_APPEND
                    {
                        return Err("APPEND after unbounded descriptor range".into());
                    }
                    unbounded = r.num_descriptors.is_none();
                    let class = ["t", "u", "b", "s"][r.range_type as usize];
                    println!(
                        "table\t{class}\t{v}\t{}\t{}\t{}\t{i}\t{off}\t{}\t{size}\t{}",
                        r.register_space,
                        r.base_shader_register,
                        raw.num_descriptors,
                        r.descriptor_offset,
                        raw.flags
                    );
                }
            }
            (
                RootParameterKind::Constants {
                    register_space,
                    shader_register,
                    ..
                },
                _,
            ) => {
                println!("constants\tb\t{v}\t{register_space}\t{shader_register}\t1\t{i}\t{off}\t0\t{size}\t0");
            }
            (RootParameterKind::Descriptor(kind, r), _) => {
                let class = match kind {
                    RootDescriptorKind::Cbv => 'b',
                    RootDescriptorKind::Srv => 't',
                    RootDescriptorKind::Uav => 'u',
                };
                println!(
                    "descriptor\t{class}\t{v}\t{}\t{}\t1\t{i}\t{off}\t0\t{size}\t{}",
                    r.register_space, r.shader_register, r.flags
                );
            }
            _ => return Err("unexpected root parameter layout".into()),
        }
    }
    if let Some(table) = layout.static_samplers {
        for (i, s) in desc.static_samplers.iter().enumerate() {
            println!(
                "static\ts\t{}\t{}\t{}\t1\t-1\t{}\t{i}\t8\t{}",
                s.visibility, s.register_space, s.shader_register, table.offset, s.flags
            );
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let cmd = env::args().nth(1).ok_or("missing command")?;
    if cmd == "manifest" || cmd == "masks" {
        let m = PortablePsoManifest::load(env::args_os().nth(2).ok_or("missing manifest")?)?;
        let s = m.inspect(true);
        if !s.clean_tail || s.present_blobs != s.unique_blobs || s.unique_recipes == 0 {
            return Err(format!("incomplete or invalid manifest: {s:?}").into());
        }
        println!("digest\t{:032x}\t{}", s.content_digest, s.unique_blobs);
        for e in m.entries {
            if cmd == "masks" {
                // For a sole color attachment the first blend record applies
                // regardless of IndependentBlendEnable. Keep all other cases out.
                if let PsoRecipe::Graphics {
                    rtv_formats,
                    blend,
                    sample_count,
                    ..
                } = &e.recipe
                {
                    if let [format] = rtv_formats.as_slice() {
                        let rt = blend.render_target[0];
                        println!(
                            "mask\t{:032x}\t{format}\t{sample_count}\t{}\t{}\t{}\t{}",
                            e.key,
                            rt.render_target_write_mask,
                            rt.blend_enable,
                            rt.logic_op_enable,
                            blend.alpha_to_coverage_enable
                        );
                    }
                }
                continue;
            }
            // The portable visitor lists the root first, then each present stage.
            let hashes = e.recipe.blob_hashes();
            if hashes.first() != Some(&e.recipe.root_sig_hash()) {
                return Err("unexpected recipe blob order".into());
            }
            print!("recipe\t{:032x}\t{}", e.key, e.recipe.kind_name());
            for h in hashes {
                print!("\t{h:032x}");
            }
            println!();
            if let PsoRecipe::Graphics {
                input_layout,
                rtv_formats,
                dsv_format,
                sample_count,
                topology_type,
                ..
            } = &e.recipe
            {
                print!(
                    "targets\t{:032x}\t{}\t{}\t{}",
                    e.key, topology_type, sample_count, dsv_format
                );
                for fmt in rtv_formats {
                    print!("\t{fmt}");
                }
                println!();
                for a in input_layout {
                    println!(
                        "attribute\t{:032x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        e.key,
                        name(&a.semantic_name)?,
                        a.semantic_index,
                        a.format,
                        a.input_slot,
                        a.aligned_byte_offset,
                        a.input_slot_class,
                        a.instance_data_step_rate
                    );
                }
            }
        }
        return Ok(());
    }

    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes)?;
    match cmd.as_str() {
        "root" => root(&bytes)?,
        "converter" => {
            let api = dxil_metal::ffi::api()?;
            println!("{}", api.fingerprint);
            println!(
                "{}",
                name(api.path.to_str().ok_or("invalid converter path")?)?
            );
        }
        "inspect" => {
            let c = dxbc::Container::parse(&bytes)?;
            let p = c.program().ok_or("missing shader program")?;
            println!("hash\t{:032x}", hash128(&bytes));
            println!("profile\t{}", p.profile());
            if c.is_sm4_bytecode() {
                println!("legacy");
                return Ok(());
            }
            println!("entry\t{}", name(&c.entry_point().unwrap_or_default())?);
            println!("features\t{}", c.feature_flags());
            if let Some((min, max)) = c.expected_wave_lane_count() {
                println!("wave\t{min}\t{max}");
            }
            if let Some(ranges) = c.psv_resources() {
                println!("psv");
                for r in ranges {
                    println!(
                        "range\t{}\t{}\t{}\t{}\t{}",
                        r.res_type, r.space, r.lower_bound, r.upper_bound, r.kind
                    );
                }
            }
        }
        "naga" => {
            let t =
                translate_spirv_to_msl_with_opts(&bytes, None, MslCompileOptions::metal41(false))?;
            fs::write("naga.metal", t.msl_source)?;
            println!("entry\t{}", name(&t.metal_function_name)?);
        }
        "msc" | "rooted" => {
            if dxil_metal::bitcode::lower_dxil_container(&bytes).is_some() {
                return Err("MSC control would rewrite input bitcode, declining comparison".into());
            }
            // Local DXC fixtures can have a zero checksum. Only repair the MSC
            // copy, and record it. Captured inputs go through unchanged.
            if bytes.get(4..20) == Some(&[0; 16]) {
                dxbc::sign_container(&mut bytes)?;
                println!("signed");
            }
            let opts = CompileOptions::default();
            println!("converter\t{}", dxil_metal::ffi::api()?.fingerprint);
            let rs = if cmd == "rooted" {
                Some(RootSignature::new(RootSignatureDesc::from_blob(
                    &fs::read("root.tmp")?,
                )?)?)
            } else {
                None
            };
            let sh = compile_uncached(
                &CompileRequest::new(&bytes, rs.as_deref(), &opts).stage(ShaderStage::Compute),
            )?;
            if sh.reflection.needs_function_constants {
                return Err("MSC comparison needs specialization".into());
            }
            let StageInfo::Compute {
                threadgroup_size: [x, y, z],
            } = sh.reflection.info
            else {
                return Err("missing MSC compute dimensions".into());
            };
            println!("entry\t{}", name(&sh.function_name)?);
            println!("threads\t{x}\t{y}\t{z}");
            println!("key\t{:032x}", sh.key);
            // Explicit roots are addressed by the root layout above.
            if rs.is_none() {
                for r in &sh.reflection.resources {
                    let class = match r.resource_type {
                        ResourceType::Cbv => 'b',
                        ResourceType::Srv => 't',
                        ResourceType::Uav => 'u',
                        ResourceType::Sampler => 's',
                        _ => return Err("expected automatic linear descriptors".into()),
                    };
                    println!(
                        "resource\t{class}\t{}\t{}\t{}\t{}",
                        r.space, r.slot, r.top_level_offset, r.size_bytes
                    );
                }
            }
            fs::write(format!("{cmd}.metallib"), sh.metallib)?;
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
