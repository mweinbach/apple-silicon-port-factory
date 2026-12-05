//! Physical Metal 4 tests for the public descriptor-table encoder.
use super::*;
use crate::spirv_metal::extensions::arrays::{
    metal::{ArraySampler, Binding, Descriptor},
    DescriptorArrays,
};

#[path = "samples.rs"]
mod samples;

const GUARD: u32 = 0xdeadbeef;

fn pixels(gpu: &Gpu, a: [u8; 4], b: [u8; 4]) -> Texture {
    let tex = gpu.texture(2, MTLTextureUsage::ShaderRead);
    let texels = [a, b, a, b];
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            square(2),
            0,
            NonNull::from(&texels).cast(),
            8,
        );
    }
    tex
}

fn sd(repeat: bool) -> Retained<MTLSamplerDescriptor> {
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(if repeat {
        MTLSamplerAddressMode::Repeat
    } else {
        MTLSamplerAddressMode::ClampToEdge
    });
    desc.setMinFilter(MTLSamplerMinMagFilter::Nearest);
    desc.setMagFilter(MTLSamplerMinMagFilter::Nearest);
    desc
}

fn sampler(gpu: &Gpu, repeat: bool) -> ArraySampler {
    ArraySampler::new(&gpu.device, &sd(repeat), false).unwrap()
}

fn binding<'a>(
    set: u32,
    binding: u32,
    layout_count: u32,
    elements: &'a [Descriptor<'a>],
) -> Binding<'a> {
    Binding {
        set,
        binding,
        layout_count,
        elements,
    }
}

fn buf(resource: &Buffer, offset: usize, range: usize) -> Descriptor<'_> {
    Descriptor::Buffer {
        resource,
        offset,
        range,
    }
}

fn line(width: usize) -> MTLSize {
    MTLSize {
        width,
        height: 1,
        depth: 1,
    }
}

fn disk(dir: std::path::PathBuf) -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir),
            ..CacheConfig::memory_only()
        },
        "array-test",
    )
}

fn checked(cmd: &mut Command) {
    let child = cmd.output().unwrap();
    eprint!("{}", String::from_utf8_lossy(&child.stderr));
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

fn authored(gpu: &Gpu, source: &str, scalar: bool) -> Vec<u8> {
    let hlsl = gpu.files.0.join("test.hlsl");
    let file = gpu.files.0.join("test.spv");
    std::fs::write(&hlsl, source).unwrap();
    let mut dxc = Command::new("dxc");
    let mut val = Command::new("spirv-val");
    if scalar {
        dxc.arg("-fvk-use-scalar-layout");
        val.arg("--scalar-block-layout");
    }
    checked(
        dxc.args([
            "-spirv",
            "-fspv-target-env=vulkan1.3",
            "-T",
            "cs_6_6",
            "-E",
            "main",
        ])
        .arg(hlsl)
        .arg("-Fo")
        .arg(&file),
    );
    checked(val.args(["--target-env", "vulkan1.3"]).arg(&file));
    std::fs::read(file).unwrap()
}

#[test]
#[ignore = "DXC, spirv-val, offline Metal tools and a physical Metal 4 device"]
fn independent_indices_and_cached_tables() {
    const REPLAY: &str = "PORT_TEST_SPIRV_REPLAY_KEY";
    if let Ok(key) = std::env::var(REPLAY) {
        let key = u128::from_str_radix(&key, 16).unwrap();
        assert!(toolchain::cache_only());
        assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
        let cache = disk(std::env::current_dir().unwrap());
        let hit = load_cached(&cache, key).unwrap();
        let abi = DescriptorArrays::from_reflection(&hit.reflection).unwrap();
        assert!(load_cached(&cache, key ^ 1).is_err());
        assert_eq!((cache.stats().disk_hits, cache.stats().compiles), (1, 0));
        std::fs::write("hit.metallib", &hit.metallib).unwrap();
        std::fs::write("hit.json", serde_json::to_vec(&abi).unwrap()).unwrap();
        return;
    }
    let gpu = Gpu::new();
    let spv = authored(&gpu, include_str!("independent.hlsl"), false);
    for optimize in [false, true] {
        let mut opts = selected("main");
        opts.optimize = optimize;
        let t = translate(ShaderSource::Spirv(&spv), &opts, gpu.tools.msl_options()).unwrap();
        let dir = toolchain::Scratch::new().unwrap();
        let compiled = t.compile_cached(&disk(dir.0.clone()), &gpu.tools).unwrap();
        checked(Command::new(std::env::current_exe().unwrap())
            .args(["--exact","spirv_metal::checks::gpu::descriptor_arrays::independent_indices_and_cached_tables","--ignored","--test-threads=1"])
            .current_dir(&dir.0)
            .env("HOME",&dir.0)
            .env("PATH",&dir.0)
            .env("PORT_SHADER_CACHE_FALLBACK","0")
            .env("PORT_SHADER_BACKEND","cache-only")
            .env(REPLAY,format!("{:032x}",compiled.key)));
        let bytes = std::fs::read(dir.0.join("hit.metallib")).unwrap();
        let abi: DescriptorArrays =
            serde_json::from_slice(&std::fs::read(dir.0.join("hit.json")).unwrap()).unwrap();
        assert_eq!(bytes, compiled.metallib);
        assert_eq!(
            abi,
            DescriptorArrays::from_reflection(&compiled.reflection).unwrap()
        );
        let lib = gpu.load(compiled.key, &bytes);
        let pso = gpu
            .pipelines
            .compute_pipeline_from_function(None, &lib, &compiled.function_name)
            .unwrap();

        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let yellow = [255, 255, 0, 255];
        let rg = pixels(&gpu, red, green);
        let by = pixels(&gpu, blue, yellow);
        let clamp = sampler(&gpu, false);
        let repeat = sampler(&gpu, true);
        let bad = sd(false);
        bad.setSupportArgumentBuffers(false);
        assert!(ArraySampler::new(&gpu.device, &bad, false).is_err());
        let bias = gpu.buffer(&[
            GUARD,
            GUARD,
            GUARD,
            GUARD,
            0,
            0,
            0,
            0,
            2f32.to_bits(),
            2f32.to_bits(),
            2f32.to_bits(),
            2f32.to_bits(),
        ]);
        let samplers = [Descriptor::Sampler(&clamp), Descriptor::Sampler(&repeat)];
        let params = [buf(&bias, 16, 16), buf(&bias, 32, 16)];
        let before = [Descriptor::Texture(&rg); 5];
        let mut after = before;
        after[4] = Descriptor::Texture(&by);
        let tables = |images| {
            [
                binding(2, 3, 9, images),
                binding(1, 2, 2, &samplers),
                binding(4, 5, 2, &params),
            ]
        };
        let mut snap = abi.snapshot(&gpu.device, &tables(&before)).unwrap();
        snap.check_index(2, 3, 4).unwrap();
        assert!(snap.check_index(2, 3, 5).is_err());
        assert!(snap.check_index(1, 2, 2).is_err());
        assert!(snap.check_index(0, 0, 0).is_err());
        for bad in [
            binding(2, 3, 4, &before),
            binding(2, 3, 0, &[]),
            binding(2, 3, 1, &[Descriptor::Unbound]),
            binding(2, 3, 2, &samplers),
        ] {
            let mut args = tables(&before);
            args[0] = bad;
            assert!(abi.snapshot(&gpu.device, &args).is_err());
        }
        let mut args = tables(&before);
        args[1] = binding(1, 2, 2, &samplers[..1]);
        assert!(abi.snapshot(&gpu.device, &args).is_err());
        for invalid in [buf(&bias, 1, 16), buf(&bias, 0, 15), buf(&bias, 32, 17)] {
            let elems = [invalid, params[1]];
            let bad = [
                binding(2, 3, 9, &before),
                binding(1, 2, 2, &samplers),
                binding(4, 5, 2, &elems),
            ];
            assert!(abi.snapshot(&gpu.device, &bad).is_err());
        }

        let output = gpu.buffer(&[GUARD; 36]);
        let table = gpu.table();
        let plan = t.bindings();
        let mut sizes = vec![0; plan.sizes_word_count as usize];
        let mut direct = plan
            .resources
            .iter()
            .filter(|r| r.descriptor_array.is_none());
        let out = direct.next().unwrap();
        assert!(direct.next().is_none());
        assert_eq!((out.source.space, out.source.slot), (0, 0));
        sizes[out.runtime_array.unwrap().size_index as usize] = 128;
        let sizes = gpu.buffer(&sizes);
        unsafe {
            table.setAddress_atIndex(output.gpuAddress(), out.slot.index().into());
            table.setAddress_atIndex(sizes.gpuAddress(), plan.sizes_buffer.unwrap().into());
            snap.bind(&table);
        }
        let resident = gpu
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        gpu.run(&[&output, &sizes], &[], |cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&pso);
            enc.setArgumentTable(Some(&table));
            enc.dispatchThreadgroups_threadsPerThreadgroup(line(1), line(8));
            enc.endEncoding();
            // Replace an element after recording. A rejected resize must leave
            // the already recorded addresses and replacement contents intact.
            unsafe {
                snap.refresh(&gpu.device, &tables(&after)).unwrap();
                assert!(snap.refresh(&gpu.device, &tables(&before[..4])).is_err());
            }
            snap.add_residency(&resident);
            resident.commit();
            cb.useResidencySet(&resident);
        });
        let words =
            unsafe { std::slice::from_raw_parts(output.contents().as_ptr().cast::<u32>(), 36) };
        for i in 0..8 {
            let color = [green, yellow, red, blue][i % 4];
            let expected =
                color.map(|x| (x as f32 / 255. + if i >= 4 { 2. } else { 0. }).to_bits());
            assert_eq!(
                &words[i * 4..i * 4 + 4],
                expected,
                "lane {i}, optimize {optimize}"
            );
        }
        assert_eq!(words[32..], [GUARD; 4]);
        eprintln!("8 independent selectors, guarded output, late replacement and fresh cache-only replay passed (optimize {optimize})");
    }
}

#[test]
#[ignore = "DXC, spirv-val, offline Metal tools and a physical Metal 4 device"]
fn scalar_records_and_per_descriptor_lengths() {
    use BoundsCheckPolicy::*;
    let gpu = Gpu::new();
    let spv = authored(&gpu, include_str!("records.hlsl"), true);
    for (policy, probe) in [
        (ReadZeroSkipWrite, false),
        (Restrict, false),
        (Unchecked, false),
        (ReadZeroSkipWrite, true),
        (Restrict, true),
    ] {
        // The final two dispatches probe the selected Metal data bounds
        // policy alone. They make no claim about unguarded Vulkan OOB data.
        let mut opts = selected("main");
        opts.bounds = policy;
        opts.bindings.slots.insert((1, 0), MetalSlot::Buffer(12));
        opts.bindings.sizes_buffer = 17;
        let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(&spv), &opts);
        let abi = DescriptorArrays::from_reflection(&shader.reflection).unwrap();
        let packed = abi.tables.iter().find(|t| t.binding == 0).unwrap();
        assert_eq!(packed.lengths.unwrap().stride, 20);
        let mut short_sizes = shader.reflection.clone();
        let mut json: serde_json::Value = serde_json::from_str(&short_sizes.json).unwrap();
        json["sizes_word_count"] = (packed.lengths.unwrap().size_word + 1).into();
        short_sizes.json = json.to_string();
        assert!(DescriptorArrays::from_reflection(&short_sizes).is_err());
        let plan = t.bindings();
        let direct = plan
            .resources
            .iter()
            .find(|r| r.descriptor_array.is_none())
            .unwrap();
        let record = |d: usize, j: usize| {
            [
                (d as f32 * 100. + j as f32 + 1.).to_bits(),
                (-31. - j as f32).to_bits(),
            ]
        };
        let make = |d| {
            let mut words = vec![GUARD; 4];
            for j in 0..6 {
                words.extend([GUARD; 3]);
                words.extend(record(d, j));
            }
            gpu.buffer(&words)
        };
        let records = [make(0), make(1)];
        let index = [[1, 0, 1, if probe { 2 } else { 0 }], [4, 2, 1, 3]];
        let indices = [gpu.buffer(&index[0]), gpu.buffer(&index[1])];
        let writes = [gpu.buffer(&[GUARD; 5]), gpu.buffer(&[GUARD; 5])];
        let output = gpu.buffer(&[GUARD; 36]);
        let old = [buf(&records[1], 16, 20), buf(&records[0], 16, 20)];
        // Include a trailing partial record and real allocation canaries.
        let new = [buf(&records[0], 16, 56), buf(&records[1], 16, 100)];
        let reads = [buf(&indices[0], 0, 16), buf(&indices[1], 0, 16)];
        let short = probe && policy == ReadZeroSkipWrite;
        let stores = [
            buf(&writes[0], 0, 16),
            buf(&writes[1], 0, if short { 12 } else { 16 }),
        ];
        let bindings = |views| {
            [
                binding(1, 0, 6, views),
                binding(1, 1, 2, &reads),
                binding(1, 2, 2, &stores),
            ]
        };
        let mut snap = abi.snapshot(&gpu.device, &bindings(&old)).unwrap();
        let bad = [buf(&records[0], 16, 19), new[1]];
        assert!(abi.snapshot(&gpu.device, &bindings(&bad)).is_err());
        assert!(snap.write_sizes(&mut [0]).is_err());
        let mut words = vec![GUARD; plan.sizes_word_count as usize];
        let direct_word = direct.runtime_array.unwrap().size_index as usize;
        words[direct_word] = 128;
        snap.write_sizes(&mut words).unwrap();
        assert_eq!(words[direct_word], 128);
        let sizes = gpu.buffer(&words);
        let table = gpu.table();
        unsafe {
            table.setAddress_atIndex(output.gpuAddress(), direct.slot.index().into());
            table.setAddress_atIndex(sizes.gpuAddress(), plan.sizes_buffer.unwrap().into());
            snap.bind(&table);
        }
        let resident = gpu
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        let pso = gpu
            .pipelines
            .compute_pipeline_from_function(None, &lib, &shader.function_name)
            .unwrap();
        gpu.run(&[&output, &sizes], &[], |cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&pso);
            enc.setArgumentTable(Some(&table));
            enc.dispatchThreadgroups_threadsPerThreadgroup(line(1), line(8));
            enc.endEncoding();
            unsafe { snap.refresh(&gpu.device, &bindings(&new)).unwrap() }
            snap.add_residency(&resident);
            resident.commit();
            cb.useResidencySet(&resident);
        });
        let actual =
            unsafe { std::slice::from_raw_parts(output.contents().as_ptr().cast::<u32>(), 36) };
        for d in 0..2 {
            let count = [2, 5][d];
            let updated = unsafe {
                std::slice::from_raw_parts(writes[d].contents().as_ptr().cast::<u32>(), 5)
            };
            for k in 0..4 {
                let i = 2 * k + d;
                let j = index[d][k];
                let v = if j >= count && policy == ReadZeroSkipWrite {
                    [0, 0]
                } else {
                    record(d, j.min(count - 1) as usize)
                };
                assert_eq!(
                    actual[4 * i..4 * i + 4],
                    [v[0], v[1], count, j],
                    "lane {i}, {policy:?}, probe {probe}"
                );
                assert_eq!(
                    updated[k],
                    if short && i == 7 {
                        GUARD
                    } else {
                        37 + i as u32
                    }
                );
            }
            assert_eq!(updated[4], GUARD);
        }
        assert_eq!(actual[32..], [GUARD; 4]);
        eprintln!("packed loads, stores, array length and late range updates passed ({policy:?}, data policy probe {probe})");
    }
}

#[test]
#[ignore = "DXC, spirv-val, offline Metal tools and a physical Metal 4 device"]
fn indexed_fetch_storage_read_and_write() {
    let gpu = Gpu::new();
    let spv = authored(&gpu, include_str!("images.hlsl"), false);
    // Malformed controls exercise importer declines only. A helper must
    // never lose an unrepresentable image operand or invent a view format.
    let reject = |words: Vec<u32>, reason: &str| {
        let bytes = words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let err =
            translate_test(ShaderSource::Spirv(&bytes), &ShaderOptions::default()).unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
    };
    let mut words = spv::words(&spv).unwrap();
    let at = spv::instructions(&words)
        .find(|(_, op, w)| *op == Some(spirv::Op::ImageFetch) && w.len() >= 7)
        .unwrap()
        .0;
    words[at + 5] |= spirv::ImageOperands::MIN_LOD.bits();
    reject(words, "image operands");
    let mut words = spv::words(&spv).unwrap();
    let at = spv::instructions(&words)
        .find(|(_, op, w)| *op == Some(spirv::Op::TypeImage) && w[7] == 2)
        .unwrap()
        .0;
    words[at + 8] = spirv::ImageFormat::Unknown as u32;
    reject(words, "formatless storage image table");
    let initial = |i: usize| {
        std::array::from_fn::<_, 16, _>(|j| [(i * 32 + j) as f32, (j * 2) as f32, -3., 1.])
    };
    let texture = |i: usize, write: bool| {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA32Float,
                4,
                4,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        let mut usage = MTLTextureUsage::ShaderRead;
        if write {
            usage |= MTLTextureUsage::ShaderWrite
        }
        desc.setUsage(usage);
        let tex = gpu.device.newTextureWithDescriptor(&desc).unwrap();
        let values = initial(i);
        unsafe {
            tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                square(4),
                0,
                NonNull::from(&values).cast(),
                64,
            )
        }
        tex
    };
    let view = texture(2, false)
        .newTextureViewWithPixelFormat(MTLPixelFormat::RGBA32Float)
        .unwrap();
    assert!(view.parentTexture().is_some());
    let input = [texture(0, false), texture(1, false), view];
    let inputs = input.each_ref().map(Descriptor::Texture);
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(&spv), &opts);
        let abi = DescriptorArrays::from_reflection(&shader.reflection).unwrap();
        assert!(t
            .bindings()
            .resources
            .iter()
            .any(|r| r.source.space == 1 && r.access.contains(ResourceAccess::WRITE)));
        let plane = [texture(3, true), texture(4, true)];
        let planes = plane.each_ref().map(Descriptor::Texture);
        let make = |p: &[Descriptor<'_>]| {
            abi.snapshot(
                &gpu.device,
                &[binding(0, 2, 4, &inputs), binding(1, 1, 2, p)],
            )
        };
        assert!(make(&inputs[..2]).is_err());
        let wrong = gpu.texture(
            4,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
        );
        assert!(make(&[Descriptor::Texture(&wrong), planes[1]]).is_err());
        let snap = make(&planes).unwrap();
        dispatch_tables(
            &gpu,
            &snap,
            &lib,
            &shader.function_name,
            8,
            &gpu.table(),
            &[],
        );
        for d in 0..2 {
            let mut actual = [[0f32; 4]; 16];
            unsafe {
                plane[d].getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(&mut actual).cast(),
                    64,
                    square(4),
                    0,
                )
            }
            let mut expected = initial(3 + d);
            for x in 0..4 {
                let a = initial(2 * d)[x];
                let b = initial(4 - d)[4 + x];
                let c = initial(1)[15 - x];
                expected[8 + x] = std::array::from_fn(|k| a[k] + c[k] + b[k] + [0., 0., 4., 4.][k]);
            }
            assert_eq!(actual, expected, "plane {d}, optimize {optimize}");
        }
    }
}

fn dispatch_tables(
    gpu: &Gpu,
    snap: &extensions::arrays::metal::Snapshot,
    lib: &Library,
    name: &str,
    width: usize,
    table: &ProtocolObject<dyn MTL4ArgumentTable>,
    direct_buffers: &[&Buffer],
) {
    unsafe { snap.bind(table) }
    let resident = gpu
        .device
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    snap.add_residency(&resident);
    resident.commit();
    let pso = gpu
        .pipelines
        .compute_pipeline_from_function(None, lib, name)
        .unwrap();
    gpu.run(direct_buffers, &[], |cb| {
        cb.useResidencySet(&resident);
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        enc.setArgumentTable(Some(table));
        enc.dispatchThreadgroups_threadsPerThreadgroup(line(1), line(width));
        enc.endEncoding();
    });
}

#[test]
#[ignore = "spirv-val, offline Metal tools and a physical Metal 4 device"]
fn copy_selected_block_values() {
    let gpu = Gpu::new();
    let bytes = extensions::arrays::tests::whole_blocks();
    let file = gpu.files.0.join("blocks.spv");
    std::fs::write(&file, &bytes).unwrap();
    checked(
        Command::new("spirv-val")
            .args(["--target-env", "vulkan1.3"])
            .arg(&file),
    );
    let input = [[GUARD, 3, 11, GUARD], [GUARD, 7, 23, GUARD]];
    let read = input.map(|v| gpu.buffer(&v));
    let src = read.each_ref().map(|b| buf(b, 4, 8));
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, shader, _) = gpu.shader(ShaderSource::Spirv(&bytes), &opts);
        let abi = DescriptorArrays::from_reflection(&shader.reflection).unwrap();
        let write = [gpu.buffer(&[GUARD; 4]), gpu.buffer(&[GUARD; 4])];
        let dst = write.each_ref().map(|b| buf(b, 4, 8));
        let snap = abi
            .snapshot(
                &gpu.device,
                &[binding(0, 0, 2, &src), binding(0, 1, 2, &dst)],
            )
            .unwrap();
        dispatch_tables(
            &gpu,
            &snap,
            &lib,
            &shader.function_name,
            2,
            &gpu.table(),
            &[],
        );
        for i in 0..2 {
            for (b, expected) in [(&read[i], input[i]), (&write[i], input[1 - i])] {
                let actual =
                    unsafe { std::slice::from_raw_parts(b.contents().as_ptr().cast::<u32>(), 4) };
                assert_eq!(actual, expected, "block {i}, optimize {optimize}");
            }
        }
    }
}

#[test]
#[ignore = "DXC, spirv-val, offline Metal tools and a physical Metal 4 device"]
fn co_bound_arrays_and_scalar_pair_keep_independent_slots() {
    let gpu = Gpu::new();
    let bytes = authored(&gpu, include_str!("aliases.hlsl"), false);
    let source = ShaderSource::Spirv(&bytes);
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let yellow = [255, 255, 0, 255];
    let rg = pixels(&gpu, red, green);
    let by = pixels(&gpu, blue, yellow);
    let clamp = sampler(&gpu, false);
    let repeat = sampler(&gpu, true);
    let pairs = [
        Descriptor::Combined(&rg, &clamp),
        Descriptor::Combined(&by, &repeat),
    ];
    let direct = gpu
        .device
        .newSamplerStateWithDescriptor(&sd(false))
        .unwrap();
    let mut opts = selected("main");
    opts.bindings.slots.extend([
        ((1, 0), MetalSlot::Buffer(6)),
        ((1, 1), MetalSlot::Buffer(2)),
        ((1, 2), MetalSlot::Texture(6)),
    ]);
    opts.bindings.combined_samplers.insert((1, 2), 7);
    // Array sampler slots share the buffer namespace with the output.
    opts.bindings.combined_samplers.insert((1, 0), 2);
    assert!(translate_test(source, &opts).is_err());
    opts.bindings.combined_samplers.insert((1, 0), 7);
    for optimize in [false, true] {
        opts.optimize = optimize;
        let (lib, shader, t) = gpu.shader(source, &opts);
        let abi = DescriptorArrays::from_reflection(&shader.reflection).unwrap();
        assert_eq!(abi.tables.len(), 2);
        assert!(abi
            .tables
            .iter()
            .all(|t| t.combined && (t.set, t.binding) == (1, 0)));
        let snap = abi
            .snapshot(&gpu.device, &[binding(1, 0, 2, &pairs)])
            .unwrap();
        let plan = t.bindings();
        assert_eq!(plan.resources.len(), 5);
        for (binding, slot) in [
            (0, MetalSlot::Buffer(6)),
            (0, MetalSlot::Buffer(7)),
            (1, MetalSlot::Buffer(2)),
            (2, MetalSlot::Texture(6)),
            (2, MetalSlot::Sampler(7)),
        ] {
            assert!(plan.resources.iter().any(|r| (
                r.source.space,
                r.source.slot,
                r.slot,
                r.combined
            ) == (1, binding, slot, binding != 1)));
        }
        let output = gpu.buffer(&[GUARD; 20]);
        let mut sizes = vec![0; plan.sizes_word_count as usize];
        let tail = plan.resources.iter().find_map(|r| r.runtime_array).unwrap();
        sizes[tail.size_index as usize] = 64;
        let sizes = gpu.buffer(&sizes);
        let table = gpu.table();
        unsafe {
            table.setAddress_atIndex(output.gpuAddress(), 2);
            table.setAddress_atIndex(sizes.gpuAddress(), plan.sizes_buffer.unwrap().into());
            table.setTexture_atIndex(rg.gpuResourceID(), 6);
            table.setSamplerState_atIndex(direct.gpuResourceID(), 7);
        }
        // The snapshot already retains the texture used in the direct slot.
        dispatch_tables(
            &gpu,
            &snap,
            &lib,
            &shader.function_name,
            4,
            &table,
            &[&output, &sizes],
        );
        let words =
            unsafe { std::slice::from_raw_parts(output.contents().as_ptr().cast::<u32>(), 20) };
        for (i, selected) in [green, yellow, red, blue].iter().enumerate() {
            let expected: [u32; 4] = std::array::from_fn(|k| {
                ((selected[k] as f32 + 0.5 * green[k] as f32) / 255.).to_bits()
            });
            assert_eq!(
                words[i * 4..i * 4 + 4],
                expected,
                "lane {i}, optimize {optimize}"
            );
        }
        assert_eq!(words[16..], [GUARD; 4]);
    }
}
