//! Original fragment binaries from KhronosGroup/Vulkan-Samples 65d2ec56.
//! Pin and validate the unmodified bytes. Supply independent vertices, pass
//! state and CPU oracles. No sample paths or hashes enter the translator.

use super::*;
use crate::spirv_metal::extensions::arrays::{
    metal::{Binding, Descriptor},
    DescriptorArrays,
};

type Float4 = [f32; 4];

impl Harness {
    fn upload(&self, format: MTLPixelFormat, pixels: &Pixels) -> Texture {
        assert!(matches!(format, F | U));
        let t = self.image(format, 1, 1, true);
        // Exactly N rows of N four-word texels, with no concurrent GPU use.
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                square(N),
                0,
                NonNull::from(pixels).cast(),
                N * 16,
            );
        }
        t
    }

    fn floats(&self, texel: impl Fn(usize) -> Float4) -> Texture {
        self.upload(F, &std::array::from_fn(|i| texel(i).map(f32::to_bits)))
    }

    fn uniform(&self, data: &[f32]) -> Buffer {
        self.gpu
            .buffer(&data.iter().map(|v| v.to_bits()).collect::<Vec<_>>())
    }
}

/// All original resources here are in set zero. Keep the Vulkan mapping
/// independent of the Metal slots assigned by the compiler.
struct Scene<'a> {
    h: &'a Harness,
    opts: ShaderOptions,
    vertex: &'static str,
    instances: usize,
    ordered_color_access: bool,
    output: Texture,
    views: BTreeMap<(u32, u32), PassView>,
    textures: BTreeMap<u32, Texture>,
    buffers: BTreeMap<u32, Buffer>,
    indirect: Vec<Buffer>,
}

impl<'a> Scene<'a> {
    fn new(h: &'a Harness, vertex: &'static str) -> Self {
        Self {
            h,
            opts: ShaderOptions::default(),
            vertex,
            instances: 1,
            ordered_color_access: false,
            output: h.image(F, 1, 1, true),
            views: BTreeMap::new(),
            textures: BTreeMap::new(),
            buffers: BTreeMap::new(),
            indirect: vec![],
        }
    }

    fn input(&mut self, binding: u32, index: u32, source: Source, tex: Texture) {
        let key = (0, binding);
        let writes = tex.gpuResourceID() == self.output.gpuResourceID();
        self.views
            .insert(key, view(&tex, Some(index), source, writes));
        self.textures.insert(binding, tex);
        if source != Source::StoredColor {
            self.opts.input_attachments.sources.insert(key, source);
        }
    }

    fn check(&self, relative: &str, expected: impl Fn(usize) -> Float4) {
        let h = self.h;
        let sha = SAMPLES
            .iter()
            .find(|&&(name, _)| name == relative)
            .unwrap()
            .1;
        let bytes = pinned_sample(relative, sha);
        eprintln!("drawing {relative} {sha} {:?}", self.views);
        authored::validate_import_copy(&bytes, &self.opts);
        let t = translate(
            ShaderSource::Spirv(&bytes),
            &self.opts,
            h.gpu.tools.msl_options(),
        )
        .unwrap();
        let mut colors = vec![(0, &self.output, false)];
        let inputs = if self.views.is_empty() {
            assert!(!t.requirements().contains_key(REQUIREMENT));
            None
        } else {
            let req = authored::requirements(&t);
            assert_eq!(req.inputs.len(), self.views.len());
            let pass = Pass {
                layers: 1,
                raster_samples: 1,
                ordered_color_access: self.ordered_color_access,
                ordinary_pixel_coordinates: true,
                views: self.views.clone(),
            };
            req.check_pass(&pass).unwrap();
            for input in &req.inputs {
                let binding = input.binding;
                if let Source::FramebufferColor(slot) = input.source {
                    let tex = &self.textures[&binding];
                    if slot == 0 {
                        let mut unordered = pass.clone();
                        unordered.ordered_color_access = false;
                        assert!(req.check_pass(&unordered).is_err());
                        assert_eq!(tex.gpuResourceID(), self.output.gpuResourceID());
                    } else {
                        colors.push((slot.into(), tex, true));
                    }
                } else {
                    // This same binding would be illegal for feedback.
                    let mut alias = pass.clone();
                    alias.views.get_mut(&(0, binding)).unwrap().overlaps_writes = true;
                    assert!(req.check_pass(&alias).is_err());
                }
            }
            Some(Inputs {
                req,
                pass,
                textures: self
                    .textures
                    .iter()
                    .map(|(&b, t)| ((0, b), t.clone()))
                    .collect(),
            })
        };
        let (lib, name) = h.library(&t);
        let sd = MTLSamplerDescriptor::new();
        sd.setSupportArgumentBuffers(true);
        sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
        sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
        let sampler = h.gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();
        let table = h.gpu.table();
        let plan = t.bindings();
        let mut sizes = vec![0; plan.sizes_word_count as usize];
        let mut buffers = vec![];
        let mut textures = vec![];
        for r in plan
            .resources
            .iter()
            .filter(|r| r.descriptor_array.is_none())
        {
            assert_eq!(r.source.space, 0);
            let binding = r.source.slot;
            match r.slot {
                MetalSlot::Texture(_) if self.views.contains_key(&(0, binding)) => continue,
                MetalSlot::Texture(i) => {
                    let tex = &self.textures[&binding];
                    unsafe { table.setTexture_atIndex(tex.gpuResourceID(), i.into()) };
                    textures.push(tex);
                }
                MetalSlot::Sampler(i) => {
                    assert_eq!(binding, 2);
                    unsafe { table.setSamplerState_atIndex(sampler.gpuResourceID(), i.into()) };
                }
                MetalSlot::Buffer(i) => {
                    let b = &self.buffers[&binding];
                    unsafe { table.setAddress_atIndex(b.gpuAddress(), i.into()) };
                    buffers.push(b);
                    if let Some(a) = r.runtime_array {
                        sizes[a.size_index as usize] = b.length().try_into().unwrap();
                    }
                }
            }
        }
        let size_table;
        if let Some(slot) = plan.sizes_buffer {
            size_table = h.gpu.buffer(&sizes);
            unsafe { table.setAddress_atIndex(size_table.gpuAddress(), slot.into()) };
            buffers.push(&size_table);
        }
        let mut snapshot = None;
        let mut resident = None;
        if !self.indirect.is_empty() {
            let abi = DescriptorArrays::from_reflection(&t.translation().reflection).unwrap();
            let elements: Vec<_> = self
                .indirect
                .iter()
                .map(|resource| Descriptor::Buffer {
                    resource,
                    offset: 0,
                    range: resource.length(),
                })
                .collect();
            let snap = abi
                .snapshot(
                    &h.gpu.device,
                    &[Binding {
                        set: 0,
                        binding: 4,
                        layout_count: 2,
                        elements: &elements,
                    }],
                )
                .unwrap();
            for i in [0, 1] {
                snap.check_index(0, 4, i).unwrap();
            }
            assert!(snap.check_index(0, 4, 2).is_err());
            let set = h
                .gpu
                .device
                .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
                .unwrap();
            snap.add_residency(&set);
            set.commit();
            // Every selector is 0 or 1, and the snapshot lives through completion.
            unsafe { snap.bind(&table) };
            resident = Some(set);
            snapshot = Some(snap);
        }
        h.draw(Draw {
            inputs,
            vertex: self.vertex,
            fragment: (&lib, &name),
            colors: &colors,
            depth: None,
            layers: 1,
            samples: 1,
            instances: self.instances,
            clipped: false,
            table: Some(&table),
            extra_residency: resident.as_deref(),
            buffers: &buffers,
            textures: &textures,
        });
        drop(snapshot);
        for (i, word) in read(&self.output, 0).into_iter().enumerate() {
            let actual = word.map(f32::from_bits);
            let want = expected(i);
            for (a, b) in actual.into_iter().zip(want) {
                assert!(
                    (a - b).abs() <= 0.00002 * (1. + b.abs()),
                    "{relative} pixel {i} observed {actual:?} expected {want:?}"
                );
            }
        }
    }
}

fn pigment(i: usize) -> Float4 {
    [
        (i % N + 1) as f32 / 8.,
        (i / N + 1) as f32 / 8.,
        (i + 1) as f32 / 64.,
        0.5,
    ]
}

#[test]
#[ignore = "requires pinned Vulkan-Samples, offline Metal, a physical GPU and spirv-val"]
fn composition_and_ordered_feedback() {
    let h = Harness::new();
    for tile in [false, true] {
        let mut s = Scene::new(&h, "plain");
        for (binding, slot) in [6, 2, 5].into_iter().enumerate() {
            let b = binding as u32;
            let source = if tile && b == 1 {
                Source::FramebufferColor(3)
            } else {
                s.opts
                    .bindings
                    .slots
                    .insert((0, b), MetalSlot::Texture(slot));
                Source::StoredColor
            };
            s.input(
                b,
                b,
                source,
                h.floats(|i| pigment(i).map(|c| c * (b + 1) as f32)),
            );
        }
        for lang in ["glsl", "hlsl", "slang"] {
            s.check(
                &format!("color_write_enable/{lang}/composition.frag.spv"),
                |i| pigment(i).map(|c| c * 6.),
            );
        }
    }

    // Three overlapping instances in one draw. With a distinct immutable
    // black input, only the last output remains. With ordered feedback each
    // invocation sees the accumulated result. Fixed-function blending is off.
    let blend = "rasterization_order_attachment_access/glsl/blend.frag.spv";
    let mut s = Scene::new(&h, "overlap");
    s.instances = 3;
    s.input(3, 0, Source::StoredColor, h.floats(|_| [0.; 4]));
    s.check(blend, |_| [0., 0., 0.75, 1.]);
    s.ordered_color_access = true;
    s.input(3, 0, Source::FramebufferColor(0), s.output.clone());
    s.check(blend, |_| [0.03125, 0.125, 0.75, 1.]);
}
const SAMPLES: &[(&str, &str)] = &[
    (
        "color_write_enable/glsl/composition.frag.spv",
        "567f68b0e5129f78c0465f0700bbe6f0081c5ec9789ffc53569ea0aecb52c913",
    ),
    (
        "color_write_enable/hlsl/composition.frag.spv",
        "336350b11f7f5ba62fda63f1afda2c91f8a2fdaa839a95bb1c961002c56159c5",
    ),
    (
        "color_write_enable/slang/composition.frag.spv",
        "49a53c7171727e1ffe47bb91c1ad3f059b532b829ec7294137b39798a3e08de5",
    ),
    (
        "deferred/lighting.frag.spv",
        "070d8bd930f432a0c8de4ac2b871b2bc195d3b819fd47e36408db9878bbb8366",
    ),
    (
        "dynamic_rendering_local_read/glsl/composition.frag.spv",
        "1abb9b0af43f6eede6f205d591cbc4b449c0c0a2e352edee94ba76fe4f9cb81e",
    ),
    (
        "dynamic_rendering_local_read/glsl/scene_transparent.frag.spv",
        "d88865e16c55e45dd0a8c820082210bd709ebfb4efa5cdcfc1691f73a9573ec1",
    ),
    (
        "dynamic_rendering_local_read/hlsl/composition.frag.spv",
        "44c01df23a42acf42f81b4848d415e053ff750bc3ab9a135fa94014d4189132a",
    ),
    (
        "dynamic_rendering_local_read/hlsl/scene_transparent.frag.spv",
        "00b99a1ad4b9b967cfdb27c8093ccef5dfc83a8df02b3669ae73df4f3c212e03",
    ),
    (
        "dynamic_rendering_local_read/slang/composition.frag.spv",
        "ac8f7694c9a446a460d6c09b00b8b5299bf7508cf7eec2d959b125ad5b865c27",
    ),
    (
        "dynamic_rendering_local_read/slang/scene_transparent.frag.spv",
        "b0b2287b18f754b9f178a87675c8a04fc3c6031a51b7bac3e7468d41768479ef",
    ),
    (
        "mobile_nerf/mlp.frag.spv",
        "a14950f72adea17d72f81aa236512617f4dd25d8e2572ddea48051ab461af431",
    ),
    (
        "mobile_nerf/mlp_combo.frag.spv",
        "72ec53bffb73fc69335245895c959d85aeda4adbef327111785314cd46b8a329",
    ),
    (
        "mobile_nerf/mlp_morpheus.frag.spv",
        "fa779b204f558464ecf2dbac03a807ef730b7018ce95dfaa1603bf07f6900a5b",
    ),
    (
        "mobile_nerf/mlp_morpheus_combo.frag.spv",
        "834c906e37aa4934366a1c80c1ee15ff549e084e7b363e12ca0643db7863ee10",
    ),
    (
        "rasterization_order_attachment_access/glsl/blend.frag.spv",
        "f0891d2b6bab15b45dba3fa51d8562c4bb9da0a14b4b7f232606e061f32fddb9",
    ),
];

#[test]
#[ignore = "requires pinned Vulkan-Samples, offline Metal, a physical GPU and spirv-val"]
fn deferred_depth_is_observable() {
    let h = Harness::new();
    let mut s = Scene::new(&h, "centered");
    s.input(0, 0, Source::StoredDepth, h.seed(D, 1, 1));
    s.input(1, 1, Source::StoredColor, h.floats(pigment));
    s.input(2, 2, Source::StoredColor, h.floats(|_| [0.5, 0.5, 1., 1.]));

    // Default specialization has no lights. Enable one axial point light
    // with identity inverse projection so changing depth changes attenuation.
    s.opts.constants.insert("1".into(), 1.);
    let mut globals = [0.; 20];
    for i in 0..4 {
        globals[i * 5] = 1.;
    }
    globals[16..18].fill(1. / N as f32);
    s.buffers.insert(3, h.uniform(&globals));
    let mut lights = vec![0.; 3 * 48 * 16];
    lights[48 * 16..48 * 16 + 8].copy_from_slice(&[0., 0., 1., 0., 1., 0.5, 0.25, 0.000025]);
    s.buffers.insert(4, h.uniform(&lights));

    s.check("deferred/lighting.frag.spv", |i| {
        let z = (i + 1) as f32 / 512.;
        let k = 1. / (1. - z).powi(2);
        let [r, g, b, _] = pigment(i);
        [r * (0.2 + k), g * (0.2 + k * 0.5), b * (0.2 + k * 0.25), 1.]
    });
}

#[test]
#[ignore = "requires pinned Vulkan-Samples, offline Metal, a physical GPU and spirv-val"]
fn dynamic_local_reads_and_capability_only() {
    let h = Harness::new();
    let z = |i: usize| (i % N) as f32 / 16.;
    let nz = |i: usize| if i / N % 2 == 0 { 2. } else { -2. };
    // Two different directions, on opposite sides of the surface.
    let lights = [
        0., 0., 1., 0., 1., 0.5, 0.25, 2., 0., 0., -1., 0., 0.25, 0.5, 1., 3.,
    ];
    for lang in ["glsl", "hlsl", "slang"] {
        let glsl = lang == "glsl";
        let mut s = Scene::new(&h, if glsl { "centered" } else { "plain" });
        s.input(0, 0, Source::StoredColor, h.floats(|i| [0., 0., z(i), 1.]));
        s.input(1, 1, Source::StoredColor, h.floats(|i| [0., 0., nz(i), 1.]));
        s.input(2, 2, Source::StoredColor, h.floats(pigment));
        s.buffers.insert(3, h.uniform(&lights));
        s.check(
            &format!("dynamic_rendering_local_read/{lang}/composition.frag.spv"),
            |i| {
                let (distance, color, radius) = if nz(i) > 0. {
                    (1. - z(i), [1., 0.5, 0.25], 2.)
                } else {
                    (1. + z(i), [0.25, 0.5, 1.], 3.)
                };
                let gain = radius / (1. + distance.powi(8));
                let mut rgba = pigment(i);
                for c in 0..3 {
                    rgba[c] *= 0.005 + gain * color[c];
                }
                rgba[3] = 1.;
                rgba
            },
        );

        // The GLSL binary reads alpha from the position attachment but
        // discards no fragments. Its output only verifies texture sampling.
        // HLSL and Slang keep capability 40 with no subpass read at all.
        let mut s = Scene::new(&h, if glsl { "textured" } else { "texture_only" });
        if glsl {
            s.input(0, 0, Source::StoredColor, h.floats(|i| [0., 0., 0., z(i)]));
        }
        s.textures.insert(2, h.floats(pigment));
        s.check(
            &format!("dynamic_rendering_local_read/{lang}/scene_transparent.frag.spv"),
            pigment,
        );
    }
}

// Activate a known path through all three matrices. Vary each attachment,
// exercise both ReLU outcomes, discard and alpha compositing. Adjacent pixels
// in the array variants also select different final bias vectors.
fn weights(bias: f32) -> [f32; 532] {
    let mut w = [0.; 532];
    w[0] = 1.;
    w[64] = 0.5;
    w[128] = 1.;
    w[176] = 1.;
    w[432..435].copy_from_slice(&[1., -0.5, 0.25]);
    w[528..531].copy_from_slice(&[bias, -bias, -4. + bias]);
    w
}

fn linear(logit: f32, coverage: f32) -> f32 {
    let s = coverage / (1. + (-logit).exp()) + (1. - coverage);
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn network(array: bool) {
    let h = Harness::new();
    let x = |i: usize| (i % N) as f32 / 4. - 1.;
    let y = |i: usize| (i / N) as f32 / 4. - 0.75;
    let ray = |i: usize| if (i / N + i % N) % 3 == 0 { -0.5 } else { 0.25 };
    let alpha = |i: usize| [0.25, 0.625, 0.875, 1.][(i + i / N) % 4];
    let mut s = Scene::new(&h, "plain");
    s.input(0, 0, Source::StoredColor, h.floats(|i| [x(i), 0., 0., 1.]));
    s.input(1, 1, Source::StoredColor, h.floats(|i| [y(i), 0., 0., 1.]));
    s.input(
        2,
        2,
        Source::StoredColor,
        h.floats(|i| [ray(i), 0., 0., alpha(i)]),
    );
    if array {
        let ids = std::array::from_fn(|i| [(i % 2) as u32, 0, 0, 1]);
        s.input(3, 3, Source::StoredColor, h.upload(U, &ids));
        s.indirect = vec![h.uniform(&weights(0.)), h.uniform(&weights(1.))];
    } else {
        s.buffers.insert(3, h.uniform(&weights(0.)));
    }
    for morpheus in [false, true] {
        let name = if morpheus { "mlp_morpheus" } else { "mlp" };
        let suffix = if array { "_combo" } else { "" };
        s.check(&format!("mobile_nerf/{name}{suffix}.frag.spv"), |i| {
            if alpha(i) < 0.6 {
                return [0.; 4];
            }
            let v = if morpheus {
                (ray(i) + 1.) * 0.5
            } else {
                ray(i)
            };
            let a = (x(i) + 0.5 * y(i) + v).max(0.);
            let b = if array && i % 2 == 1 { 1. } else { 0. };
            let k = 2. * alpha(i) - 1.;
            [
                linear(a + b, k),
                linear(-0.5 * a - b, k),
                linear(0.25 * a - 4. + b, k),
                1.,
            ]
        });
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples, offline Metal, a physical GPU and spirv-val"]
fn mobile_network() {
    network(false)
}

#[test]
#[ignore = "requires pinned Vulkan-Samples, descriptor array lowering, a physical GPU and spirv-val"]
fn mobile_network_with_descriptor_array() {
    network(true)
}

#[test]
#[ignore = "requires pinned Vulkan-Samples, spirv-val and both iOS Metal SDKs"]
fn offline_ios_libraries() {
    for target in [MetalTarget::ios(26, 0), MetalTarget::ios_simulator(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for &(relative, sha) in SAMPLES {
            let bytes = pinned_sample(relative, sha);
            let mut opts = ShaderOptions::default();
            match relative {
                "deferred/lighting.frag.spv" => {
                    opts.input_attachments
                        .sources
                        .insert((0, 0), Source::StoredDepth);
                    opts.constants.insert("1".into(), 1.);
                }
                "rasterization_order_attachment_access/glsl/blend.frag.spv" => {
                    opts.input_attachments
                        .sources
                        .insert((0, 3), Source::FramebufferColor(0));
                }
                _ => {}
            }
            let t = translate(ShaderSource::Spirv(&bytes), &opts, tools.msl_options()).unwrap();
            let lib = t.compile(&tools).unwrap();
            target.check_deployment(&lib.metallib).unwrap();
            if t.requirements().contains_key(REQUIREMENT) {
                assert_eq!(
                    Requirements::from_reflection(&lib.reflection).unwrap(),
                    authored::requirements(&t)
                );
            }
            eprintln!(
                "offline {:?} {relative} {:032x} {} bytes",
                target.platform,
                lib.key,
                lib.metallib.len()
            );
        }
    }
}
