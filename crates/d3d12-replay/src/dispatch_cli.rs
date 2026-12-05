use anyhow::{anyhow, bail, Context, Result};
use d3d12_replay::dispatch::{Binding, Comparison, Descriptor, Kernel, Layout, Runner, Snapshot};
use dxil_metal::hash::hash128;

fn report(name: &str, result: Result<Comparison, String>) -> Result<Option<String>> {
    let comparison = result.map_err(|e| anyhow!("{name}: {e}"))?;
    print!("{name}\n{comparison}");
    Ok((!comparison.passed()).then(|| format!("{name} readback mismatch")))
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let file = args.next().context("--dispatch needs a snapshot path")?;
    let mut inspect = false;
    let mut linear = false;
    let mut native = false;
    let mut library = None;
    let mut entry = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--inspect" if !inspect => inspect = true,
            "--linear-msc" if !linear => linear = true,
            "--native" if !native => native = true,
            "--metallib" if library.is_none() => {
                library = Some(args.next().context("--metallib needs a file")?)
            }
            "--entry" if entry.is_none() => entry = Some(args.next().context("--entry needs a name")?),
            _ => bail!("unknown or repeated dispatch option {arg}"),
        }
    }
    if library.is_some() != entry.is_some()
        || [inspect, linear, native, library.is_some()].into_iter().filter(|v| *v).count() > 1
    {
        bail!("use one dispatch mode (--inspect, --linear-msc, --native, or --metallib FILE --entry NAME)");
    }
    let s = Snapshot::load(&file).map_err(|e| anyhow!("{file}: {e}"))?;
    let id = &s.identity;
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
    let unwritten = s.unwritten_raw_slots();
    if unwritten != 0 {
        println!("unwritten_raw_slots={unwritten} guarded_native_required=true");
    }
    let fixed_nulls = s
        .bindings
        .iter()
        .filter(|b| matches!(b, Binding::Table { descriptor: Descriptor::NullFixedTextureSrv(_), .. }))
        .count();
    if fixed_nulls != 0 {
        println!("fixed_null_texture_slots={fixed_nulls}");
    }
    let omitted = s.omitted_texture_slots();
    let holes = s.unwritten_texture_slots();
    let nulls = s
        .bindings
        .iter()
        .filter(|b| matches!(b, Binding::Table { descriptor: Descriptor::NullTextureSrv(_), .. }))
        .count();
    if omitted != 0 || holes != 0 || nulls != 0 {
        println!("omitted_texture_slots={omitted} unwritten_texture_slots={holes} explicit_null_texture_slots={nulls} guarded_native_required=true");
    }
    if s.requires_cube_projection().map_err(|e| anyhow!(e))? {
        println!("single_cube_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured cube/array mismatch. Comparisons use observed bytes only.");
    }
    if s.requires_slice_projection().map_err(|e| anyhow!(e))? {
        println!("single_slice_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured 2D/array SRV mismatch. Comparisons use observed bytes only.");
    }
    if s.requires_image_projection().map_err(|e| anyhow!(e))? {
        println!("single_image_projection=true guarded_native_required=true");
        println!("D3D does not guarantee reading an array SRV as 2D. Comparisons use observed bytes only.");
    }
    let uavs = s.null_texture_uavs();
    if uavs != 0 {
        println!("explicit_null_texture_uavs={uavs} guarded_native_required=true");
    }
    if s.requires_array_uav_projection().map_err(|e| anyhow!(e))? {
        println!("array_uav_projection=true guarded_native_required=true");
        println!("D3D does not guarantee the captured 2D/array UAV mismatch. Comparisons use observed bytes only.");
    }
    if inspect {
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
    let guarded = s.requires_guarded_replay();
    if guarded && !native {
        bail!("this snapshot requires --native for guarded replay against captured GPU bytes");
    }
    let device = d3d12_metal::metal::device().context("no Metal 4 device")?;
    println!("replay_device={:?}", dxil_metal::pso_cache::device_identity(&device.dev));
    let runner = Runner::new(&s).map_err(|e| anyhow!(e))?;
    let mut mismatches = Vec::new();
    if guarded {
        println!("Recorded replay unavailable. Restoring retained GPU inputs and comparing all retained bytes after guarded native execution.");
    } else {
        // A completed reference dispatch can produce a different byte
        // order on each run. Native replay independently checks all
        // bindings and restores the original preimage. Keep both results.
        if let Some(error) = report("recorded library", runner.reference())? {
            if !native {
                bail!("{error}");
            }
            mismatches.push(error);
        }
    }
    if linear || native {
        let shader = if native { runner.compile_native() } else { runner.compile_linear_msc() }
            .map_err(|e| anyhow!(e))?;
        println!(
            "producer={} key={:032x} candidate={:032x} entry={}",
            shader.producer.as_str(),
            shader.key,
            hash128(&shader.metallib),
            shader.function_name
        );
        if native {
            mismatches.extend(report("native DXIL", runner.run_native(&shader))?);
        } else {
            mismatches.extend(report("linear MSC", runner.run_linear(&shader))?);
        }
    }
    if let (Some(path), Some(entry)) = (library, entry) {
        let bytes = std::fs::read(&path).with_context(|| format!("reading {path}"))?;
        println!("candidate={:032x} entry={entry}", hash128(&bytes));
        let candidate = Kernel::new(bytes, entry, s.kernel.threads);
        mismatches.extend(report("candidate", runner.run(&candidate, Layout::Compatible))?);
    }
    if !mismatches.is_empty() {
        bail!("{}", mismatches.join(", "));
    }
    Ok(())
}
