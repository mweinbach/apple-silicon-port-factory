//! One overlapping draw per case. The CPU advances a separate state machine
//! per covered pixel, including stores before discard and depth-test timing.
use super::*;
use d3d12_metal::metal::{
    cmdlist::Barrier,
    descriptor::{self, heap_kind, DescriptorHeap},
    pipeline,
    views::{self, Entry},
};
use dxil_metal::{
    native::NativeBindings, root_signature::flags, DescriptorRange, DescriptorRangeType,
    RootDescriptor, RootDescriptorKind, RootParameterKind as Param,
};

const W: u32 = 41;
const H: u32 = 37;
const ROW: u32 = 768;
const LAYERS: u32 = 259;
const D32: u32 = 40;
const RGBA32_UINT: u32 = 3;
const R32_SINT: u32 = 43;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Late,
    Swapped,
    Early,
    EarlyWrite,
    Depth,
    Heap,
    Projected,
    Pairs,
    Half,
    Words,
    Classic,
}

impl Case {
    fn shaders(self) -> (Vec<u8>, Vec<u8>) {
        let vs = if self == Self::Classic {
            &include_bytes!("../fixtures/rov.vs.dxil")[..]
        } else {
            &include_bytes!("../fixtures/ordered.vs.dxil")[..]
        };
        let ps: &[u8] = match self {
            Self::Late | Self::Swapped => include_bytes!("../fixtures/ordered_Late.ps.dxil"),
            Self::Early | Self::EarlyWrite => include_bytes!("../fixtures/ordered_Early.ps.dxil"),
            Self::Depth => include_bytes!("../fixtures/ordered_Depth.ps.dxil"),
            Self::Heap | Self::Projected => include_bytes!("../fixtures/ordered_Heap.ps.dxil"),
            Self::Pairs | Self::Half => include_bytes!("../fixtures/ordered_Pairs.ps.dxil"),
            Self::Words => include_bytes!("../fixtures/ordered_Words.ps.dxil"),
            Self::Classic => include_bytes!("../fixtures/rov.ps.dxil"),
        };
        (signed(vs), signed(ps))
    }

    fn depth(self) -> bool {
        matches!(
            self,
            Self::Late
                | Self::Swapped
                | Self::Early
                | Self::EarlyWrite
                | Self::Depth
                | Self::Pairs
                | Self::Half
        )
    }

    fn attachment(self) -> u32 {
        if self.depth() {
            D32
        } else if self == Self::Classic {
            41
        } else {
            R32_UINT
        }
    }

    fn root(self) -> Arc<RootSignature> {
        let mut params = vec![Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 2,
        }];
        let range = |reg, count, offset| DescriptorRange {
            range_type: DescriptorRangeType::Uav,
            num_descriptors: count,
            base_shader_register: reg,
            register_space: 0,
            flags: flags::DESCRIPTORS_VOLATILE,
            offset_in_descriptors_from_table_start: offset,
        };
        let mut flags = 0;
        match self {
            Self::Heap | Self::Projected => flags = flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
            Self::Words => {
                params.push(Param::DescriptorTable(vec![range(1, 2, 2), range(6, 1, 7)]));
                params.push(Param::Descriptor(
                    RootDescriptorKind::Uav,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                ));
            }
            Self::Pairs | Self::Half => params.push(Param::DescriptorTable(vec![
                range(7, 4, 2),
                DescriptorRange {
                    range_type: DescriptorRangeType::Srv,
                    ..range(0, 1, 6)
                },
            ])),
            Self::Classic => params.push(Param::DescriptorTable(vec![range(0, 1, 2)])),
            _ => params.push(Param::DescriptorTable(vec![range(3, 3, 2)])),
        }
        RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags,
            parameters: params
                .into_iter()
                .map(|kind| RootParameter {
                    kind,
                    visibility: 0,
                })
                .collect(),
            static_samplers: if matches!(self, Self::Pairs | Self::Half) {
                vec![dxil_metal::StaticSampler {
                    filter: 0,
                    visibility: 5,
                    ..Default::default()
                }]
            } else {
                vec![]
            },
        })
    }

    fn build(self) -> Result<GraphicsPipeline, String> {
        self.build_with_mask(!0)
    }

    fn build_with_mask(self, sample_mask: u32) -> Result<GraphicsPipeline, String> {
        let (vs, ps) = self.shaders();
        let mut blend = BlendDesc::default();
        blend.RenderTarget[0].RenderTargetWriteMask = u8::from(self == Self::Heap);
        let d = GraphicsDesc {
            vs: &vs,
            ps: Some(&ps),
            blend,
            sample_mask,
            raster: RasterState {
                cull: MTLCullMode::None,
                ..Default::default()
            },
            depth_stencil: if self.depth() {
                DepthStencilState {
                    depth_write: matches!(self, Self::EarlyWrite | Self::Depth),
                    ..Default::default()
                }
            } else {
                DepthStencilState::without_depth_stencil()
            },
            input_layout: vec![],
            strip_cut: 0,
            topology_type: topology_type::TRIANGLE,
            rtv_formats: if self.depth() {
                vec![]
            } else {
                vec![self.attachment()]
            },
            dsv_format: if self.depth() { D32 } else { 0 },
            sample_count: 1,
        };
        GraphicsPipeline::new_with_pso_opts(self.root(), &d, "ordered", true, true, false)
    }

    fn pipeline(self) -> Arc<GraphicsPipeline> {
        let p = self.build().unwrap_or_else(|e| panic!("{self:?}: {e}"));
        assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
        let ps =
            p.ps.as_ref()
                .expect("a projected PS must retain its UAV stores");
        assert_eq!(ps.producer, ShaderProducer::NativeDxil);
        assert!(
            p.ps_writes_uav && !p.ps_uses_rov,
            "MSC uniform slot must stay unused"
        );
        let StageInfo::LinkedFragment { outputs, discards } = ps.reflection.info else {
            panic!()
        };
        assert_eq!(discards, self.depth());
        assert_eq!(outputs.colors[0].is_some(), self == Self::Heap);
        assert_eq!(
            outputs.depth == dxil_metal::FragmentDepth::Any,
            self == Self::Depth
        );
        let Some(NativeBindings::Dxil(rows)) = &ps.native_bindings else {
            panic!()
        };
        assert!(rows.iter().any(|r| r.raster_ordered));
        if matches!(self, Self::Heap | Self::Projected) {
            assert!(rows
                .iter()
                .any(|r| r.raster_ordered && r.root_index.is_some()));
            assert!(rows.iter().any(|r| r.raster_ordered && r.nonuniform));
        }
        Arc::new(p)
    }

    // Each column maps to one 32-bit component of a texture or buffer below.
    // Column six is the physical color or depth attachment, even if projected.
    fn expected(self, x: u32, y: u32, reverse: bool) -> [u32; 7] {
        let mut v = [0u32; 7];
        if self.depth() {
            v[6] = 0.5f32.to_bits();
        }
        if x == 0 || y == 0 || x == W - 1 || y == H - 1 {
            return v;
        }
        for step in 1..=LAYERS {
            let n = if reverse { LAYERS + 1 - step } else { step };
            match self {
                Self::Classic => v[0] = v[0].wrapping_mul(3).wrapping_add(n),
                Self::Heap | Self::Projected => {
                    let lane = ((x ^ y ^ n) & 1) as usize;
                    v[2] = v[2].wrapping_mul(7).wrapping_add(n).wrapping_add(v[lane]);
                    v[lane] = v[lane].wrapping_mul(17) ^ v[2];
                    if self == Self::Heap {
                        v[6] = v[2];
                    }
                }
                Self::Words => {
                    let pixel_x = W - 1 - x;
                    let lane = 2 * ((y + n) & 1) as usize;
                    v[4] = v[4]
                        .wrapping_mul(31)
                        .wrapping_add(n + pixel_x)
                        .wrapping_add(v[lane]);
                    v[lane] ^= v[4];
                    v[lane + 1] += 1;
                    if n == 1 {
                        v[5] = pixel_x + 2 * y + 1;
                    }
                }
                _ => {
                    if matches!(self, Self::Early | Self::EarlyWrite) {
                        let z = if n & 1 == 0 { 0.75 } else { 0.25 };
                        if z >= f32::from_bits(v[6]) {
                            continue;
                        }
                        if self == Self::EarlyWrite {
                            v[6] = z.to_bits();
                        }
                    }
                    if (y + n) % 8 == 0 {
                        continue;
                    }
                    let bin = ((x + n) & 1) ^ u32::from(self == Self::Swapped);
                    let lane = 2 * bin as usize;
                    let old = v[lane];
                    v[lane] = old.wrapping_mul(101).wrapping_add(n + v[5]);
                    v[lane + 1] += 1;
                    if (x ^ n) % 4 == 0 {
                        continue;
                    }
                    if matches!(self, Self::Pairs | Self::Half) {
                        v[4] += 1;
                        v[5] += old % 4 + 1;
                    } else {
                        v[4] += n;
                        v[5] += old % 16 + 1;
                    }
                    if self == Self::Depth && n & 1 == 0 {
                        v[6] = 0.125f32.to_bits();
                    }
                }
            }
        }
        if self.depth() {
            v[4] = (v[4] as f32).to_bits();
            v[5] = (v[5] as f32).to_bits();
        }
        v
    }
}

pub(super) fn put(heap: &DescriptorHeap, slot: usize, entry: Entry) {
    assert!(slot < heap.count as usize);
    unsafe {
        (heap.cpu_base as *mut Entry)
            .add(slot)
            .write_unaligned(entry)
    };
    descriptor::bump_desc_heap_gen();
}

// Keep addresses stable through deferred clears, barriers and checked submission.
struct Plane {
    gpu: Box<Resource>,
    read: Resource,
    first: usize,
    lanes: u32,
    slot: Option<usize>,
}

impl Plane {
    fn new(first: usize, slot: Option<usize>, format: u32, lanes: u32) -> Self {
        Self::with_mips(first, slot, format, lanes, 1)
    }

    fn with_mips(first: usize, slot: Option<usize>, format: u32, lanes: u32, levels: u16) -> Self {
        let texture = format != 0;
        let bytes = u64::from(if texture { ROW } else { 4 * W * lanes }) * u64::from(H);
        let d = ResourceDesc {
            Dimension: if texture { dim::TEXTURE2D } else { dim::BUFFER },
            Width: if texture { W.into() } else { bytes },
            Height: if texture { H } else { 1 },
            DepthOrArraySize: 1,
            MipLevels: levels,
            Format: format,
            SampleCount: 1,
            Layout: u32::from(!texture),
            Flags: if first != 6 {
                resource_flags::ALLOW_UNORDERED_ACCESS
            } else if format == D32 {
                resource_flags::ALLOW_DEPTH_STENCIL
            } else {
                resource_flags::ALLOW_RENDER_TARGET
            },
            ..Default::default()
        };
        let props = HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        };
        let gpu = Box::new(Resource::new_committed_default(&d, &props, "ordered data").unwrap());
        gpu.register_ptr();
        Self {
            gpu,
            read: buffer(bytes, heap_type::READBACK),
            first,
            lanes,
            slot,
        }
    }

    fn descriptor(&self) -> Entry {
        let words = match (self.gpu.desc.Format, self.lanes) {
            (0, 1) => [39, 1, 0, 0, W * H, 0, 0, 0, 1], // raw R32_TYPELESS
            (0, 2) => [0, 1, 0, 0, W * H, 8, 0, 0, 0],
            (format, _) => [format, 4, 0, 0, 0, 0, 0, 0, 0],
        };
        let mut desc = [0; 40];
        for (dst, word) in desc.chunks_exact_mut(4).zip(words) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        views::uav_entry(Some(&self.gpu), Some(&desc)).unwrap()
    }

    fn footprint(&self) -> PlacedFootprint {
        PlacedFootprint {
            offset: 0,
            format: self.gpu.desc.Format,
            width: W,
            height: H,
            depth: 1,
            row_pitch: ROW,
            _pad: 0,
        }
    }

    fn transition(&self, list: &mut CommandList, before: u32, after: u32) {
        list.barrier_list(&[Barrier::Transition(
            self.gpu.as_ref() as *const _ as usize,
            before,
            after,
        )]);
    }

    fn initialize(&self, list: &mut CommandList, data: &Resource, state: u32) {
        if self.gpu.desc.Format == 0 {
            list.copy_buffer(&self.gpu, 0, data, 0, self.gpu.desc.Width)
                .unwrap();
        } else {
            list.copy_texture_region(
                CopyLoc::Subresource(&self.gpu, 0),
                [0; 3],
                CopyLoc::Footprint(data, self.footprint()),
                None,
            )
            .unwrap();
        }
        self.transition(list, 0x400, state);
    }

    fn copy(&self, list: &mut CommandList) {
        let state = if self.first != 6 {
            8
        } else if self.gpu.desc.Format == D32 {
            0x10
        } else {
            4
        };
        self.transition(list, state, 0x800);
        if self.gpu.desc.Format == 0 {
            list.copy_buffer(&self.read, 0, &self.gpu, 0, self.gpu.desc.Width)
                .unwrap();
        } else {
            list.copy_texture_region(
                CopyLoc::Footprint(&self.read, self.footprint()),
                [0; 3],
                CopyLoc::Subresource(&self.gpu, 0),
                None,
            )
            .unwrap();
        }
    }

    fn compare(&self, case: Case, x: u32, y: u32, expected: &[u32; 7]) {
        if self.gpu.desc.Format == 34 {
            // Each expected value is zero or a positive normal integer exactly
            // representable in binary16. Compare its encoded bits directly.
            for lane in 0..2 {
                let bits = expected[self.first + lane];
                let half = if bits == 0 {
                    0
                } else {
                    assert_eq!(bits & 0x1fff, 0);
                    ((bits >> 13) - ((127 - 15) << 10)) as u16
                };
                let offset = ((y * ROW + x * 4) / 2) as usize + lane;
                let actual = unsafe {
                    self.read
                        .cpu_ptr()
                        .unwrap()
                        .cast::<u16>()
                        .add(offset)
                        .read_unaligned()
                };
                assert_eq!(actual, half, "{case:?} ({x},{y}) half {lane}");
            }
            return;
        }
        let stride = if self.gpu.desc.Format == 0 {
            W * self.lanes
        } else {
            ROW / 4
        };
        for lane in 0..self.lanes {
            let offset = (y * stride + self.lanes * x + lane) as usize;
            let actual = unsafe {
                self.read
                    .cpu_ptr()
                    .unwrap()
                    .cast::<u32>()
                    .add(offset)
                    .read_unaligned()
            };
            // The four-channel fixtures repeat xy in zw. Check all stored bits.
            let col = self.first + (lane % 2) as usize;
            assert_eq!(actual, expected[col], "{case:?} ({x},{y}) column {col}");
        }
    }
}

fn draw(case: Case) {
    if case == Case::Heap {
        execute(case, true);
    }
    execute(case, false);
}

fn execute(case: Case, short_heap: bool) {
    let p = case.pipeline();
    let q = Queue::new(ListType::Direct, "ordered draw").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let heap = DescriptorHeap::new(
        heap_kind::CBV_SRV_UAV,
        if short_heap { 10 } else { 11 },
        true,
        "ordered descriptors",
    )
    .unwrap();
    let zero = upload(&vec![0; (H * ROW / 4) as usize]);
    let mut planes = match case {
        Case::Heap | Case::Projected => vec![
            Plane::new(0, Some(5), R32_SINT, 1),
            Plane::new(1, Some(6), R32_SINT, 1),
            Plane::new(2, Some(if short_heap { 9 } else { 10 }), 0, 1),
        ],
        Case::Words => vec![
            Plane::new(0, Some(4), 0, 2),
            Plane::new(2, Some(5), 0, 2),
            Plane::new(4, None, 0, 1),
            Plane::new(5, Some(9), 0, 1),
        ],
        Case::Pairs | Case::Half => vec![
            Plane::new(0, Some(4), 17, 2),
            Plane::new(2, Some(5), 17, 2),
            Plane::new(4, Some(6), if case == Case::Half { 34 } else { 16 }, 2),
            Plane::new(4, Some(7), 41, 1),
        ],
        Case::Classic => vec![Plane::new(0, Some(4), R32_UINT, 1)],
        _ => vec![
            Plane::new(0, Some(4), RGBA32_UINT, 4),
            Plane::new(2, Some(5), RGBA32_UINT, 4),
            Plane::new(4, Some(6), RGBA32_FLOAT, 4),
        ],
    };
    for v in &planes {
        v.initialize(&mut list, &zero, 8);
        if let Some(slot) = v.slot {
            put(&heap, slot, v.descriptor());
        }
    }
    // Hold both the upload and the ordinary sampled sibling through submission.
    let _sampled = matches!(case, Case::Pairs | Case::Half).then(|| {
        let input = Plane::new(0, None, 41, 1);
        let ones = upload(&vec![1.0f32.to_bits(); (H * ROW / 4) as usize]);
        input.initialize(&mut list, &ones, 0x80);
        put(&heap, 8, views::srv_entry(Some(&input.gpu), None).unwrap());
        (input, ones)
    });
    let attachment = Plane::new(6, None, case.attachment(), 1);
    if case.depth() {
        let view = TargetView::dsv(&attachment.gpu, None).unwrap();
        unsafe { list.clear_dsv(&view, true, 0.5, false, 0, &[]).unwrap() };
        list.set_render_targets(vec![], Some(view));
    } else {
        let view = TargetView::rtv(&attachment.gpu, None).unwrap();
        unsafe { list.clear_rtv(&view, [0.; 4], &[]).unwrap() };
        list.set_render_targets(vec![view], None);
    }
    planes.push(attachment);
    list.set_viewports(vec![MTLViewport {
        originX: 0.,
        originY: 0.,
        width: W as f64,
        height: H as f64,
        znear: 0.,
        zfar: 1.,
    }]);
    // Both edges leave partial fragment quads. Helper lanes must leave the border alone.
    list.set_scissors(vec![Rect {
        left: 1,
        top: 1,
        right: W as i32 - 1,
        bottom: H as i32 - 1,
    }]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    list.gfx_root
        .set_constants(0, 0, &[u32::from(!short_heap), W])
        .unwrap();
    if matches!(case, Case::Heap | Case::Projected) {
        // Wrong type at the unreachable slot. Only the inline word proof
        // allows admission to narrow the range to raw descriptor ten.
        if !short_heap {
            put(&heap, 9, planes[0].descriptor());
        }
    } else {
        list.gfx_root.set_table(1, heap.gpu_base + 2 * 24).unwrap();
    }
    if case == Case::Words {
        list.gfx_root
            .set_descriptor(2, planes[2].gpu.gpu_va)
            .unwrap();
    }
    list.gfx.topology = d3d::TRIANGLELIST;
    list.set_graphics_pipeline(p);
    if case == Case::Classic {
        list.draw(3, LAYERS, 0, 0).unwrap();
    } else {
        list.draw(3 * LAYERS, 1, 0, 0).unwrap();
    }
    for v in &planes {
        v.copy(&mut list);
    }
    list.close().unwrap();

    if short_heap {
        // The root selects valid slot nine, but the final element of the
        // declared Metal array would extend beyond the backing allocation.
        let e = q.try_submit(&[&list.cb]).unwrap_err();
        assert!(
            e.contains("typed raster-ordered argument requires 11 slots"),
            "{e}"
        );
        return;
    }

    // Edit the live heap after close. Admission must inspect even the second
    // lane-varying slot, and keep ordinary and ordered writes disjoint.
    let invalid = match case {
        Case::Late => Some((5, 2, 1, "incompatible numeric format")),
        Case::Swapped => Some((5, 0, 1, "incompatible overlapping texture")),
        Case::Heap => Some((
            10,
            0,
            2,
            "slot 10: unsupported native DXIL: descriptor encoding for Raw",
        )),
        Case::Words => Some((9, 2, 3, "incompatible overlapping buffer")),
        _ => None,
    };
    if let Some((slot, bad, good, reason)) = invalid {
        put(&heap, slot, planes[bad].descriptor());
        let e = q.try_submit(&[&list.cb]).unwrap_err();
        assert!(
            e.contains("native descriptor admission") && e.contains(reason),
            "{e}"
        );
        put(&heap, slot, planes[good].descriptor());
    }
    if case == Case::Pairs {
        // Same format, type and dimensions. The mip-zero view no longer
        // covers the allocation used to qualify this extra read_write format.
        let partial = Plane::with_mips(0, None, 17, 2, 2);
        put(&heap, 4, partial.descriptor());
        let e = q.try_submit(&[&list.cb]).unwrap_err();
        assert!(
            e.contains("unverified two-channel") && e.contains("whole 2D view false"),
            "{e}"
        );
        put(&heap, 4, planes[0].descriptor());
    }
    if case == Case::Swapped {
        // A valid volatile edit changes the answer after the rejected alias.
        put(&heap, 4, planes[1].descriptor());
        put(&heap, 5, planes[0].descriptor());
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let mut distinguishes_order = false;
    for y in 0..H {
        for x in 0..W {
            let expected = case.expected(x, y, false);
            distinguishes_order |= expected != case.expected(x, y, true);
            for v in &planes {
                v.compare(case, x, y, &expected);
            }
        }
    }
    assert!(
        distinguishes_order,
        "oracle must distinguish reversed submission"
    );
    eprintln!(
        "{case:?} checked all components at {} pixels after {LAYERS} overlapping triangles",
        W * H
    );
}

pub(super) fn reject(stale: bool) {
    let reason = if stale {
        "fragment raster order differs from the original DXIL"
    } else {
        "precompiled shader cache miss"
    };
    let e = dxil_metal::pso_cache::run_archive_only(|| Case::Heap.build())
        .err()
        .expect(reason);
    assert!(e.contains(reason), "{e}");
    eprintln!("rejected as expected: {e}");
}

fn draw_zero_sample_mask(case: Case, sample_mask: u32) {
    let p = Arc::new(case.build_with_mask(sample_mask).unwrap_or_else(|e| panic!("{case:?} mask={sample_mask:#x}: {e}")));
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    let StageInfo::LinkedFragment { outputs, .. } = ps.reflection.info else { panic!() };
    assert!(outputs.coverage, "{case:?} mask={sample_mask:#x} must expose coverage");
    let q = Queue::new(ListType::Direct, "ordered-zero-mask").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 11, true, "ordered zero desc").unwrap();
    let zero = upload(&vec![0; (H * ROW / 4) as usize]);
    let mut planes = match case {
        Case::Classic => vec![Plane::new(0, Some(4), R32_UINT, 1)],
        Case::Late => vec![
            Plane::new(0, Some(4), RGBA32_UINT, 4),
            Plane::new(2, Some(5), RGBA32_UINT, 4),
            Plane::new(4, Some(6), RGBA32_FLOAT, 4),
        ],
        _ => unreachable!(),
    };
    for v in &planes {
        v.initialize(&mut list, &zero, 8);
        if let Some(slot) = v.slot {
            put(&heap, slot, v.descriptor());
        }
    }
    let attachment = Plane::new(6, None, case.attachment(), 1);
    if case.depth() {
        let view = TargetView::dsv(&attachment.gpu, None).unwrap();
        unsafe { list.clear_dsv(&view, true, 0.5, false, 0, &[]).unwrap() };
        list.set_render_targets(vec![], Some(view));
    } else {
        let view = TargetView::rtv(&attachment.gpu, None).unwrap();
        unsafe { list.clear_rtv(&view, [0.; 4], &[]).unwrap() };
        list.set_render_targets(vec![view], None);
    }
    planes.push(attachment);
    list.set_viewports(vec![MTLViewport { originX: 0., originY: 0., width: W as f64, height: H as f64, znear: 0., zfar: 1. }]);
    list.set_scissors(vec![Rect { left: 1, top: 1, right: W as i32 - 1, bottom: H as i32 - 1 }]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    list.gfx_root.set_constants(0, 0, &[1, W]).unwrap();
    list.gfx_root.set_table(1, heap.gpu_base + 2 * 24).unwrap();
    list.gfx.topology = d3d::TRIANGLELIST;
    list.set_graphics_pipeline(p);
    if case == Case::Classic {
        list.draw(3, LAYERS, 0, 0).unwrap();
    } else {
        list.draw(3 * LAYERS, 1, 0, 0).unwrap();
    }
    for v in &planes {
        v.copy(&mut list);
    }
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let mut untouched = [0u32; 7];
    if case.depth() {
        untouched[6] = 0.5f32.to_bits();
    }
    for y in 0..H {
        for x in 0..W {
            for v in &planes {
                v.compare(case, x, y, &untouched);
            }
        }
    }
}

pub(super) fn run(dir: &Path, replay: bool, instrumented: bool) {
    let cache = pipeline::pso_cache().unwrap();
    let paired = cache.device_identity_str() == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)";
    let draws = || {
        for case in [
            Case::Classic,
            Case::Late,
            Case::Swapped,
            Case::Early,
            Case::EarlyWrite,
            Case::Depth,
            Case::Heap,
            Case::Projected,
            Case::Words,
        ] {
            draw(case);
        }
        draw_zero_sample_mask(Case::Classic, 0);
        draw_zero_sample_mask(Case::Late, 0);
        draw_zero_sample_mask(Case::Classic, 0x2);
        if paired {
            draw(Case::Pairs);
            draw(Case::Half);
        } else {
            eprintln!(
                "skipping unqualified two-channel formats on {}",
                cache.device_identity_str()
            );
        }
    };
    if replay {
        dxil_metal::pso_cache::run_archive_only(draws);
        let stats = cache.stats();
        assert_eq!(stats.compiles, 0);
        assert!(stats.archive_hits >= 7 + u64::from(paired), "{stats:?}");
        eprintln!("sealed ordered replay {stats:?}");
    } else {
        draws();
        assert!(cache.stats().compiles >= 7);
        if !instrumented {
            cache.flush().unwrap().expect("persist a new Metal archive");
            let key = Case::Heap.pipeline().ps.as_ref().unwrap().key;
            std::fs::write(dir.join("pixel-key"), key.to_le_bytes()).unwrap();
        }
    }
}

// The real archive and original library stay present. Change only the
// requirement carried by the private cache, using its normal writer, so the
// checksum, producer, key and root index proof still pass.
fn negative_controls(dir: &Path, ns: &str) {
    let key = u128::from_le_bytes(
        std::fs::read(dir.join("pixel-key"))
            .unwrap()
            .try_into()
            .unwrap(),
    );
    let cache = || {
        ShaderCache::new(
            CacheConfig {
                disk_dir: Some(dir.join("shaders")),
                memory_limit_bytes: 0,
            },
            ns,
        )
    };
    let file = cache().entry_path(key).unwrap();
    let mut ps = (*cache()
        .get_or_compile(key, || panic!("missing ordered pixel entry"))
        .unwrap())
    .clone();
    let Some(NativeBindings::Dxil(rows)) = &mut ps.native_bindings else {
        panic!()
    };
    for r in rows {
        r.raster_ordered = false;
    }
    std::fs::remove_file(&file).unwrap();
    cache().get_or_compile(key, || Ok(ps)).unwrap();
    child(dir, "ordered-stale", "native", Some(ns));
    std::fs::remove_file(file).unwrap();
    child(dir, "ordered-miss", "native", Some(ns));
}

#[test]
fn raster_order_and_sealed_replay() {
    exercise_order(false)
}

// Metal Shader Validation instruments pipeline binaries. Its output is not
// a portable input to the normal archive reader. Test it independently.
#[test]
#[ignore = "requires Metal Shader Validation on a physical device"]
fn raster_order_instrumented_draws() {
    exercise_order(true)
}

fn exercise_order(instrumented: bool) {
    if BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || d3d12_metal::metal::device().is_none()
        || !dxil_metal::spirv_metal::metal_toolchain_supports_4_0()
    {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 device and compiler"
        );
        eprintln!("skipping ordered views (need Metal 4 device and compiler)");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "pf-ordered-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    if instrumented {
        child(&dir, "ordered-instrumented", "native", None);
    } else {
        child(&dir, "ordered", "native", None);
        let ns = std::fs::read_to_string(dir.join("namespace")).unwrap();
        child(&dir, "ordered", "native", Some(&ns));
        negative_controls(&dir, &ns);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
