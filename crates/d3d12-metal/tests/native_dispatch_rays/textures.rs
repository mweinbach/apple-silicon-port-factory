//! Whole original libraries, including ray generation. Project inputs exercise
//! descriptor GEPs and a UAV shared across exports. The opt-in case reads an
//! owner's private original and independent expected bytes from outside Git.
use super::*;
use d3d12_metal::{layout::PlacedFootprint, metal::cmdlist::CopyLoc};

struct Case {
    dxil: Vec<u8>,
    // Launch, miss, closest and optionally any-hit.
    exports: Vec<String>,
    width: u32,
    height: u32,
    inputs: Vec<Vec<u8>>,
    constants: Vec<Vec<u8>>,
    filtered_format: Option<u32>,
    samplers: Vec<dxil_metal::StaticSampler>,
    initial: Vec<u8>,
    expected: Vec<u8>,
}

impl Case {
    fn footprint(&self, format: u32) -> PlacedFootprint {
        let bytes = match format {
            26 | 34 | 41 => 4,
            2 => 16,
            _ => unreachable!(),
        };
        PlacedFootprint {
            offset: 0,
            format,
            width: self.width,
            height: self.height,
            depth: 1,
            row_pitch: (self.width * bytes).next_multiple_of(256),
            _pad: 0,
        }
    }

    fn texture(&self, list: &mut CommandList, data: &[u8], uav: bool) -> (Resource, Buffer) {
        let pixels = self.width as usize * self.height as usize;
        let format = match data.len() / pixels {
            4 if uav && data.len() == pixels * 4 => 41, // R32_FLOAT
            4 if data.len() == pixels * 4 => self.filtered_format.unwrap_or(41),
            16 if !uav && data.len() == pixels * 16 => 2, // R32G32B32A32_FLOAT
            _ => panic!("expected one float per pixel or four for an input"),
        };
        let tex = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: self.width.into(),
                Height: self.height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Format: format,
                Flags: if uav {
                    resource_flags::ALLOW_UNORDERED_ACCESS
                } else {
                    0
                },
                ..Default::default()
            },
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "ray texture",
        )
        .unwrap();
        let fp = self.footprint(format);
        let pitch = fp.row_pitch as usize;
        let mut aligned = vec![0; pitch * self.height as usize];
        for (dst, src) in aligned
            .chunks_mut(pitch)
            .zip(data.chunks(data.len() / self.height as usize))
        {
            dst[..src.len()].copy_from_slice(src);
        }
        let upload = shared(&aligned);
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, 0),
            [0; 3],
            CopyLoc::Footprint(&upload.0, fp),
            None,
        )
        .unwrap();
        (tex, upload)
    }

    fn run(self, probe_index: Option<usize>) {
        assert!(
            ready(),
            "this ignored control requires a physical ray-tracing device"
        );
        assert!((1..=16384).contains(&self.width) && (1..=16384).contains(&self.height));
        assert_eq!(
            self.expected.len(),
            4 * self.width as usize * self.height as usize
        );
        assert!((3..=4).contains(&self.exports.len()));
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        let scene = build_test_scene(&alloc, &mut list);
        let n = self.inputs.len() as u32;
        let range = |range_type, num_descriptors, offset| DescriptorRange {
            range_type,
            num_descriptors,
            base_shader_register: 0,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: offset,
        };
        let mut params = vec![RootParameterKind::DescriptorTable(vec![
            range(Class::Srv, n + 1, 0),
            range(Class::Uav, 1, n + 1),
        ])];
        let mut constants = vec![];
        for (i, data) in self.constants.iter().enumerate() {
            assert!(!data.is_empty() && data.len() <= 65536);
            let mut bytes = data.clone();
            bytes.resize(data.len().next_multiple_of(256), 0);
            constants.push(shared(&bytes));
            params.push(RootParameterKind::Descriptor(
                RootDescriptorKind::Cbv,
                RootDescriptor {
                    shader_register: i as u32,
                    register_space: 0,
                    flags: 0,
                },
            ));
        }
        let mut global = root(false, params);
        if !self.samplers.is_empty() {
            let mut desc = global.desc().clone();
            desc.static_samplers.clone_from(&self.samplers);
            global = RootSignature::new_deferred(desc);
        }
        let mut d = StateObjectDesc {
            ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
            global_rs: Some(global.clone()),
            shader_config: Some(ShaderConfig {
                MaxPayloadSizeInBytes: 4,
                MaxAttributeSizeInBytes: 8,
            }),
            pipeline_config: Some(PipelineConfig {
                MaxTraceRecursionDepth: 1,
                Flags: 0,
            }),
            ..Default::default()
        };
        d.add_dxil_library(&DxilLibraryDesc {
            dxil: self.dxil.as_slice().into(),
            exports: vec![],
        })
        .unwrap();
        d.hit_groups.insert(
            "TriangleGroup".into(),
            HitGroupDesc {
                export: "TriangleGroup".into(),
                hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
                closest_hit: Some(self.exports[2].clone()),
                any_hit: self.exports.get(3).cloned(),
                ..Default::default()
            },
        );
        let state = StateObject::new(d).unwrap();
        let rt = state.pipeline.as_ref().unwrap();
        let native = rt.native_shader().is_some();
        if self.filtered_format.is_some() {
            assert!(native, "packed readback requires the native linked kernel");
        }
        eprintln!("complete library producer {}", rt.producer);
        let mut records = [0u8; 160];
        for (i, name) in [
            self.exports[0].as_str(),
            self.exports[1].as_str(),
            "TriangleGroup",
        ]
        .into_iter()
        .enumerate()
        {
            records[i * 64..i * 64 + 32]
                .copy_from_slice(state.shader_identifier(name).unwrap().as_bytes());
        }
        let sbt = shared(&records);
        let heap =
            DescriptorHeap::new(heap_kind::CBV_SRV_UAV, n + 2, true, "ray textures").unwrap();
        list.begin(&alloc).unwrap();
        let mut textures = vec![];
        for (i, bytes) in self.inputs.iter().enumerate() {
            let pair = self.texture(&mut list, bytes, false);
            put(&heap, i, views::srv_entry(Some(&pair.0), None).unwrap());
            textures.push(pair);
        }
        put(
            &heap,
            n as usize,
            bytes_of(&[scene.tlas_va, 0, 0]).try_into().unwrap(),
        );
        let (target, _upload) = self.texture(&mut list, &self.initial, true);
        put(
            &heap,
            n as usize + 1,
            views::uav_entry(Some(&target), None).unwrap(),
        );
        let fp = self.footprint(41);
        let pitch = fp.row_pitch as usize;
        let out = shared(&vec![0xcc; pitch * self.height as usize]);
        let base = sbt.gpuAddress();
        let dispatch = |list: &mut CommandList, omit: bool| {
            list.set_raytracing_pipeline(state.clone());
            list.set_descriptor_heaps(heap.gpu_base, 0);
            list.compute_root
                .set_root_signature(global.clone())
                .unwrap();
            list.compute_root.set_table(0, heap.gpu_base).unwrap();
            for (i, b) in constants.iter().enumerate() {
                list.compute_root
                    .set_descriptor(i as u32 + 1, b.gpuAddress())
                    .unwrap();
            }
            let table = |offset| {
                if omit {
                    VaRangeAndStride::default()
                } else {
                    VaRangeAndStride {
                        StartAddress: base + offset,
                        SizeInBytes: 32,
                        StrideInBytes: 0,
                    }
                }
            };
            list.dispatch_rays(&DispatchRaysDesc {
                RayGenerationShaderRecord: VaRange {
                    StartAddress: base,
                    SizeInBytes: 32,
                },
                MissShaderTable: table(64),
                HitGroupTable: table(128),
                Width: self.width,
                Height: self.height,
                Depth: 1,
                ..Default::default()
            })
            .unwrap();
        };
        list.barrier();
        dispatch(&mut list, false);
        list.barrier();
        list.copy_texture_region(
            CopyLoc::Footprint(&out.0, fp),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        let queue = Queue::new(ListType::Direct, "ray texture admission").unwrap();
        if let Some(i) = probe_index.filter(|_| native) {
            // Only the dynamic GEP can reach this slot. A post-close edit
            // must be checked even if all constant selections are valid.
            put(
                &heap,
                i,
                bytes_of(&[scene.tlas_va, 0, 0]).try_into().unwrap(),
            );
            let error = queue.try_submit(&[&list.cb]).unwrap_err();
            assert!(
                error.contains("slot 1") && error.contains("Texture2d"),
                "{error}"
            );
            put(
                &heap,
                i,
                views::srv_entry(Some(&textures[i].0), None).unwrap(),
            );
        }
        queue.try_submit(&[&list.cb]).unwrap();
        queue.wait_idle();
        if native {
            state.check_dispatch_status().unwrap();
        }
        // SAFETY: the queue completed and out retains this entire mapped footprint.
        let data = unsafe {
            std::slice::from_raw_parts(
                out.contents().as_ptr().cast::<u8>(),
                pitch * self.height as usize,
            )
        };
        let row = self.width as usize * 4;
        for (y, (actual, expected)) in data
            .chunks_exact(pitch)
            .zip(self.expected.chunks_exact(row))
            .enumerate()
        {
            assert_eq!(&actual[..row], expected, "row {y}");
        }
        eprintln!("matched all {} R32 output words", self.width * self.height);
        if native {
            // Require the original ray generator to reach traversal, even if
            // its hit or miss shader has no observable effect for this input.
            list.begin(&alloc).unwrap();
            dispatch(&mut list, true);
            submit_and_wait(&mut list);
            let fault = state.check_dispatch_status().unwrap_err();
            assert!(fault.contains("shader table bounds"), "{fault}");
        }
    }
}

#[test]
#[ignore = "requires Metal 4 ray tracing and a shader compiler"]
fn indexed_textures_across_exports() {
    let value = |layer: usize, p: usize| (100 * layer + p) as f32;
    let words = |f: &dyn Fn(usize) -> f32| bytes_of(&(0..32).map(f).collect::<Vec<_>>()).to_vec();
    for bytes in [
        include_bytes!("../fixtures/native_texture_65.dxil").as_slice(),
        include_bytes!("../fixtures/native_texture.dxil").as_slice(),
        include_bytes!("../fixtures/native_texture_67.dxil").as_slice(),
        include_bytes!("../fixtures/native_texture_69.dxil").as_slice(),
    ] {
        Case {
            dxil: signed(bytes),
            exports: ["Launch", "Miss", "Hit"].map(str::to_owned).to_vec(),
            width: 8,
            height: 4,
            inputs: (0..4).map(|l| words(&|p| value(l, p))).collect(),
            constants: vec![1u32.to_le_bytes().to_vec()],
            filtered_format: None,
            samplers: vec![dxil_metal::StaticSampler {
                filter: 0,
                ..Default::default()
            }],
            initial: words(&|_| -99.),
            expected: words(&|p| {
                let i = (p % 8 + p / 8 + 1) % 3;
                let initial = value(0, p) + value(i + 1, p);
                if p % 2 == 0 {
                    initial + value(2, p) + 16.
                } else {
                    initial + value(3, p) - 8.
                }
            }),
        }
        .run(Some(1));
    }
}

#[test]
#[ignore = "requires strict native and physical Metal 4 ray tracing"]
fn packed_samples_across_exports() {
    // Launch reads the midpoint. One lane hits and uses point filtering
    // on the other image. The miss uses its own linear link to that image.
    filtered_exports(
        26,
        [0x7fc0_03ff, 0x4fde_023f],
        1. - 2f32.powi(-14),
        127. / 8192.,
    );
}

#[test]
#[ignore = "requires native or prefer-native and physical Metal 4 ray tracing"]
fn half_samples_across_exports() {
    filtered_exports(34, [0xb800, 0xb801], -0.500244140625, -0.50048828125);
}

fn filtered_exports(format: u32, texels: [u32; 2], mid: f32, high: f32) {
    Case {
        dxil: signed(include_bytes!("../fixtures/packed_filter.ray.dxil")),
        exports: ["Launch", "Miss", "Hit"].map(str::to_owned).to_vec(),
        width: 2,
        height: 1,
        inputs: vec![bytes_of(&texels).to_vec(); 2],
        constants: vec![],
        filtered_format: Some(format),
        samplers: vec![
            dxil_metal::StaticSampler {
                filter: 0x15,
                ..Default::default()
            },
            dxil_metal::StaticSampler {
                shader_register: 1,
                filter: 0,
                ..Default::default()
            },
        ],
        initial: bytes_of(&[-99f32; 2]).to_vec(),
        expected: bytes_of(&[mid + high, mid + mid]).to_vec(),
    }
    .run(None);
}

#[test]
#[ignore = "set PORT_NATIVE_RAY_TEXTURE_CASE to a private complete library case"]
fn external_texture_library() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("PORT_NATIVE_RAY_TEXTURE_CASE").expect("PORT_NATIVE_RAY_TEXTURE_CASE"),
    );
    let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
    let text = |name| String::from_utf8(read(name)).unwrap();
    let sequence = |prefix: &str| {
        (0..)
            .map(|i| format!("{prefix}{i}"))
            .take_while(|s| dir.join(s).is_file())
            .map(|s| read(&s))
            .collect()
    };
    let [width, height]: [u32; 2] = text("size")
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    Case {
        dxil: read("library.dxil"),
        exports: text("exports")
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        width,
        height,
        inputs: sequence("srv"),
        constants: sequence("cb"),
        filtered_format: None,
        samplers: vec![],
        initial: read("initial"),
        expected: read("expected"),
    }
    .run(None);
}
