use anyhow::{anyhow, bail, Context, Result};
use d3d12_replay::dispatch::{Binding, Descriptor, Kernel, Layout, Runner, Snapshot};
use dxil_metal::hash::hash128;
use serde_json::json;

mod inspect;
mod report;
use report::Report;

enum Mode {
    Inspect,
    Recorded,
    Native,
    Unoptimized,
    Root,
    Linear,
    Library(String, String),
}

impl Mode {
    fn name(&self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Recorded => "recorded",
            Self::Native => "native",
            Self::Unoptimized => "native-unoptimized",
            Self::Root => "root-msc",
            Self::Linear => "linear-msc",
            Self::Library(..) => "metallib",
        }
    }
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let file = args.next().context("--dispatch needs a snapshot path")?;
    let mut machine = false;
    let mut selected = None;
    let mut repeat = None;
    let mut library = None;
    let mut entry = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if !machine => machine = true,
            "--repeat" if repeat.is_none() => {
                let n = args.next().context("--repeat needs a count")?;
                repeat = Some(n.parse::<usize>().ok().filter(|n| (2..=32).contains(n))
                    .context("--repeat requires 2 to 32 executions")?);
            }
            "--inspect" if selected.is_none() => selected = Some(Mode::Inspect),
            "--linear-msc" if selected.is_none() => selected = Some(Mode::Linear),
            "--root-msc" if selected.is_none() => selected = Some(Mode::Root),
            "--native" if selected.is_none() => selected = Some(Mode::Native),
            "--native-unoptimized" if selected.is_none() => selected = Some(Mode::Unoptimized),
            "--metallib" if library.is_none() => {
                library = Some(args.next().context("--metallib needs a file")?)
            }
            "--entry" if entry.is_none() => {
                entry = Some(args.next().context("--entry needs a name")?)
            }
            _ => bail!("unknown, conflicting or repeated dispatch option {arg}"),
        }
    }
    let mode = match (selected, library, entry) {
        (mode, None, None) => mode.unwrap_or(Mode::Recorded),
        (None, Some(path), Some(entry)) => Mode::Library(path, entry),
        _ => {
            bail!("--metallib FILE and --entry NAME must be used together and without other modes")
        }
    };
    if repeat.is_some()
        && (!machine || !matches!(mode, Mode::Recorded | Mode::Native | Mode::Unoptimized))
    {
        bail!("--repeat requires --json and recorded, --native or --native-unoptimized replay");
    }
    if machine && matches!(mode, Mode::Inspect) {
        return inspect::run(&file);
    }
    let mut output = Report::new(machine, mode.name());
    if let Some(count) = repeat {
        output.start_repetitions(count);
    }
    let execution = execute(&file, mode, repeat, &mut output);
    output.finish(execution)
}

fn execute(file: &str, mode: Mode, repeat: Option<usize>, output: &mut Report) -> Result<()> {
    let (s, checksum) = Snapshot::load_with_checksum(file).map_err(|e| anyhow!("{file}: {e}"))?;
    if let Some(doc) = &mut output.json {
        doc["snapshot_checksum"] = json!(format!("{checksum:032x}"));
    }
    describe(&s, output)?;
    if matches!(mode, Mode::Inspect) {
        let id = &s.identity;
        println!(
            "pin_tg={} immutable={} scheduling={:?} generation={} masks={:?} constants={:?}",
            id.pin_tg,
            id.immutable,
            id.scheduling,
            id.specialization_generation,
            s.kernel.tbuf_masks,
            s.kernel.constants
        );
        for (slot, binding) in s.slots().map_err(|e| anyhow!(e))?.iter().zip(&s.bindings) {
            println!("{slot:?} -> {binding:?}");
        }
        for (i, r) in s.resources.iter().enumerate() {
            println!(
                "resource {i} {:?} placement={:?} bytes={} before={:032x} after={:032x}",
                r.desc,
                r.placement,
                r.before.len(),
                hash128(&r.before),
                hash128(&r.after)
            );
        }
        return Ok(());
    }
    let native = matches!(mode, Mode::Native | Mode::Unoptimized);
    let guarded = s.requires_guarded_replay();
    if guarded && !matches!(mode, Mode::Native) {
        bail!("this snapshot requires --native for guarded replay against captured GPU bytes");
    }
    let device = d3d12_metal::metal::device().context("no Metal 4 device")?;
    let identity = dxil_metal::pso_cache::device_identity(&device.dev);
    if let Some(doc) = &mut output.json {
        doc["replay_device"] = json!(identity);
    } else {
        println!("replay_device={identity:?}");
    }
    let runner = Runner::new(&s).map_err(|e| anyhow!(e))?;
    if guarded {
        if let Some(doc) = &mut output.json {
            doc["recorded_skipped"] = json!(true);
        } else {
            println!("Recorded replay unavailable. Restoring retained GPU inputs and comparing all retained bytes after guarded native execution.");
        }
    } else if let Some(count) = repeat {
        output.repeat_recorded(&s, count, || runner.readback(&s.kernel, Layout::Compatible))?;
    } else if !output.recorded(runner.reference())? && !native && !matches!(mode, Mode::Root) {
        // The native path independently checks all bindings and restores
        // the original inputs, so it can still run after a reference mismatch.
        return Ok(());
    }
    match mode {
        Mode::Recorded => Ok(()),
        Mode::Native | Mode::Unoptimized | Mode::Root | Mode::Linear => {
            let shader = if matches!(mode, Mode::Unoptimized) {
                d3d12_replay::measure::unoptimized_control(&s)
            } else if native {
                runner.compile_native()
            } else if matches!(mode, Mode::Root) {
                runner.compile_root_msc()
            } else {
                runner.compile_linear_msc()
            }
            .map_err(|e| anyhow!(e))?;
            output.candidate(
                Some((shader.producer.as_str(), shader.key)),
                hash128(&shader.metallib),
                &shader.function_name,
            );
            if let Some(count) = repeat {
                output.repeat_native(&s, count, || runner.readback_native(&shader))
            } else if native {
                output.check_candidate("native DXIL", runner.run_native(&shader))
            } else if matches!(mode, Mode::Root) {
                let kernel = Kernel::from_compiled(&shader, s.kernel.tbuf_masks).map_err(|e| anyhow!(e))?;
                output.check_candidate("root MSC", runner.run(&kernel, Layout::Compatible))
            } else {
                output.check_candidate("linear MSC", runner.run_linear(&shader))
            }
        }
        Mode::Library(path, entry) => {
            let bytes = std::fs::read(&path).with_context(|| format!("reading {path}"))?;
            output.candidate(None, hash128(&bytes), &entry);
            let candidate = Kernel::new(bytes, entry, s.kernel.threads);
            output.check_candidate("candidate", runner.run(&candidate, Layout::Compatible))
        }
        Mode::Inspect => unreachable!(),
    }
}

fn describe(s: &Snapshot, output: &mut Report) -> Result<()> {
    let unwritten = s.unwritten_raw_slots();
    let fixed_nulls = s
        .bindings
        .iter()
        .filter(|b| {
            matches!(
                b,
                Binding::Table {
                    descriptor: Descriptor::NullFixedTextureSrv(_),
                    ..
                }
            )
        })
        .count();
    let omitted = s.omitted_texture_slots();
    let holes = s.unwritten_texture_slots();
    let nulls = s
        .bindings
        .iter()
        .filter(|b| {
            matches!(
                b,
                Binding::Table {
                    descriptor: Descriptor::NullTextureSrv(_),
                    ..
                }
            )
        })
        .count();
    let cube = s.requires_cube_projection().map_err(|e| anyhow!(e))?;
    let cube_array = s.requires_cube_array_projection().map_err(|e| anyhow!(e))?;
    let slice = s.requires_slice_projection().map_err(|e| anyhow!(e))?;
    let image = s.requires_image_projection().map_err(|e| anyhow!(e))?;
    let array_uav = s.requires_array_uav_projection().map_err(|e| anyhow!(e))?;
    let uavs = s.null_texture_uavs();
    let id = &s.identity;
    if let Some(doc) = &mut output.json {
        doc["capture"] = json!({
            "recipe": format!("{:032x}", id.recipe),
            "shader": format!("{:032x}", id.shader),
            "device_key": format!("{:032x}", id.device_key),
            "capture_device": id.device,
            "index": id.dispatch_index,
            "dxil": format!("{:032x}", hash128(&s.dxil)),
            "root_signature": format!("{:032x}", hash128(&s.root_signature)),
            "metallib": format!("{:032x}", hash128(&s.kernel.metallib)),
            "entry": s.kernel.entry,
            "groups": s.groups,
            "threads": s.kernel.threads,
            "guarded_native_required": s.requires_guarded_replay(),
            "unwritten_raw_slots": unwritten,
            "fixed_null_texture_slots": fixed_nulls,
            "omitted_texture_slots": omitted,
            "unwritten_texture_slots": holes,
            "explicit_null_texture_slots": nulls,
            "explicit_null_texture_uavs": uavs,
            "single_cube_projection": cube,
            "single_cube_array_projection": cube_array,
            "single_slice_projection": slice,
            "single_image_projection": image,
            "array_uav_projection": array_uav,
        });
        return Ok(());
    }
    println!(
        "recipe={:032x} shader={:032x} device_key={:032x} capture_device={:?} index={}",
        id.recipe, id.shader, id.device_key, id.device, id.dispatch_index
    );
    println!(
        "dxil={:032x} root_signature={:032x} metallib={:032x} entry={} groups={:?} threads={:?}",
        hash128(&s.dxil),
        hash128(&s.root_signature),
        hash128(&s.kernel.metallib),
        s.kernel.entry,
        s.groups,
        s.kernel.threads
    );
    if unwritten != 0 {
        println!("unwritten_raw_slots={unwritten} guarded_native_required=true");
    }
    if fixed_nulls != 0 {
        println!("fixed_null_texture_slots={fixed_nulls}");
    }
    if omitted != 0 || holes != 0 || nulls != 0 {
        println!("omitted_texture_slots={omitted} unwritten_texture_slots={holes} explicit_null_texture_slots={nulls} guarded_native_required=true");
    }
    if cube {
        println!("single_cube_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured cube/array mismatch. Comparisons use observed bytes only.");
    }
    if cube_array {
        println!("single_cube_array_projection=true guarded_native_required=true");
        println!("D3D does not guarantee reading a cube SRV as an array. Comparisons use observed bytes only.");
    }
    if slice {
        println!("single_slice_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured 2D/array SRV mismatch. Comparisons use observed bytes only.");
    }
    if image {
        println!("single_image_projection=true guarded_native_required=true");
        println!("D3D does not guarantee reading an array SRV as 2D. Comparisons use observed bytes only.");
    }
    if uavs != 0 {
        println!("explicit_null_texture_uavs={uavs} guarded_native_required=true");
    }
    if array_uav {
        println!("array_uav_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured 2D/array UAV mismatch. Comparisons use observed bytes only.");
    }
    Ok(())
}
