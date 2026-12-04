//! Keep both the packed evidence and the Metal-only experiment local to this
//! process. Never save a modified snapshot or use it for comparison.
use super::quantize;
use d3d12_replay::dispatch::{
    compare, Binding, Class, Comparison, Descriptor, Kernel, Layout, Runner, Snapshot,
};
use dxil_metal::{hash::hash128, native::NativeBindings, native_dxil::ResourceKind, CompiledShader};
use objc2_metal::MTLPixelFormat;

/// The caller has already run strict native admission on the original views.
/// Changing the output format must not change a shader input or an alias.
pub(super) fn output_slot(s: &Snapshot, shader: &CompiledShader) -> Result<(usize, usize), String> {
    if shader.reflection.needs_function_constants || !shader.reflection.function_constants.is_empty() {
        return Err("probe requires an unspecialized native kernel".into());
    }
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return Err("missing native DXIL access requirements".into());
    };
    let mut stores = access.iter().filter(|a| a.class == Class::Uav);
    let a = stores.next().ok_or("no UAV store")?;
    if stores.next().is_some()
        || !matches!(
            a.kind,
            ResourceKind::Texture2d { component: 14 } | ResourceKind::Texture3d { component: 14 }
        )
        || a.count != Some(1)
        || !a.write
        || a.read
        || a.atomic
        || a.sampled
        || a.texel_load
    {
        return Err("probe requires one write-only unorm texture2d or texture3d".into());
    }
    let mut found = None;
    for (i, slot) in s.slots()?.iter().enumerate() {
        if slot.class == Class::Cbv {
            continue;
        }
        if found.is_some() || slot.class != Class::Uav || (slot.space, slot.register) != (a.space, a.register)
        {
            return Err("probe only supports constant inputs and one UAV".into());
        }
        let Binding::Table { descriptor: Descriptor::Texture { resource, view, .. }, .. } = s.bindings[i]
        else {
            return Err("expected a table texture".into());
        };
        let desc = s.resources[resource as usize].desc;
        if desc.Format != 24
            || view.format != MTLPixelFormat::RGB10A2Unorm.0
            || desc.mip_levels() != 1
            || desc.array_size() != 1
        {
            return Err("probe requires one complete RGB10A2Unorm image".into());
        }
        found = Some((i, resource as usize));
    }
    found.ok_or_else(|| "no output descriptor".into())
}

fn take_output(s: &Snapshot, id: usize, mut images: Vec<Vec<u8>>) -> Result<Vec<u8>, String> {
    for (i, (r, bytes)) in s.resources.iter().zip(&images).enumerate() {
        if i != id && (r.before != r.after || r.before != *bytes) {
            return Err(format!("constant input {i} changed"));
        }
    }
    Ok(images.swap_remove(id))
}

/// Only the comparison of the original resources can determine success.
pub(super) fn diagnose(mut s: Snapshot, linear: bool) -> Result<Comparison, String> {
    let device = d3d12_metal::metal::device().ok_or("no Metal 4 device")?;
    println!(
        "device={:?} recipe={:032x} dxil={:032x} recorded_library={:032x}",
        dxil_metal::pso_cache::device_identity(&device.dev),
        s.identity.recipe,
        hash128(&s.dxil),
        hash128(&s.kernel.metallib)
    );
    let runner = Runner::new(&s)?;
    let reference = runner.reference()?;
    println!("Recorded exact\n{reference}");
    if !reference.passed() {
        return Err("recorded replay failed".into());
    }
    let control = if linear {
        let shader = runner.compile_linear_msc()?;
        let result = runner.run_linear(&shader)?;
        println!("Linear MSC exact library={:032x}\n{result}", hash128(&shader.metallib));
        if !result.passed() {
            return Err("linear MSC replay failed".into());
        }
        Some(shader)
    } else {
        None
    };
    let native = runner.compile_native()?;
    let actual = runner.readback_native(&native)?;
    let exact = compare(&s, &actual)?;
    println!("Native exact library={:032x}\n{exact}", hash128(&native.metallib));
    let (slot, id) = output_slot(&s, &native)?;
    let native_packed = take_output(&s, id, actual)?;

    // End of D3D replay. A UNorm declaration cannot admit an RGBA32Float
    // view. Probe only this Metal write argument, with the very same binaries
    // and entry points. Discard placement and D3D view provenance. A missed
    // write leaves a nonfinite sentinel and invalidates the experiment.
    println!("Metal-only RGBA32Float store probe, excluded from exact comparison");
    let r = &mut s.resources[id];
    // Each of the two staging images must fit in half the replay budget.
    // Runner::new also checks row pitches and the other resources.
    let len = native_packed
        .len()
        .checked_mul(4)
        .filter(|&n| n <= 256 << 20)
        .ok_or("widened image exceeds replay staging budget")?;
    r.desc.Format = 2;
    r.placement = None;
    r.before = vec![0xff; len];
    let recorded_packed = std::mem::replace(&mut r.after, r.before.clone());
    let Binding::Table { descriptor: Descriptor::Texture { view, origin, .. }, .. } = &mut s.bindings[slot]
    else {
        unreachable!("verified output descriptor")
    };
    view.format = MTLPixelFormat::RGBA32Float.0;
    *origin = None;
    let runner = Runner::new(&s)?;
    let probe = |label: &str, k: &Kernel, layout: Layout<'_>, original: &[u8]| {
        let wide = take_output(&s, id, runner.readback(k, layout)?)?;
        quantize::check(label, original, &wide)?;
        println!(
            "{label} float hash={:032x} all {} packed texels reproduced",
            hash128(&wide),
            original.len() / 4
        );
        Ok::<_, String>(wide)
    };
    let recorded_float = probe("recorded", &s.kernel, Layout::Compatible, &recorded_packed)?;
    if let Some(shader) = control {
        let k = Kernel::from_compiled(&shader, s.kernel.tbuf_masks)?;
        let linear_float =
            probe("linear MSC", &k, Layout::Linear(&shader.reflection.resources), &recorded_packed)?;
        println!("linear MSC float bits equal recorded={}", recorded_float == linear_float);
    }
    // Only the raw Metal experiment uses this unspecialized kernel. The
    // packed dispatch above always retains the native binding requirements.
    let k = Kernel::new(native.metallib.clone(), &native.function_name, s.kernel.threads);
    let native_float = probe("native", &k, Layout::Compatible, &native_packed)?;
    let desc = s.resources[id].desc;
    print!("{}", quantize::report(desc.Width as usize, desc.Height as usize, &recorded_float, &native_float));
    Ok(exact)
}
