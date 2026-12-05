//! Compare an issued draw and the requested whole clear with a named
//! barrier. The last draw need not shade a single fragment.
use super::*;
use d3d12_metal::{
    metal::pipeline::{GraphicsDesc, GraphicsPipeline},
    state::{BlendDesc, RasterState},
    types::Rect,
};
use objc2_metal::MTLCullMode;

#[path = "fragment/guards.rs"]
mod checks;

fn pipeline(pair: bool) -> Arc<GraphicsPipeline> {
    let sampler = |shader_register| StaticSampler {
        shader_register,
        filter: 0,
        address_u: 3,
        address_v: 3,
        address_w: 3,
        ..Default::default()
    };
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, if pair { 2 } else { 1 }, 0)]),
            root(RootDescriptorKind::Cbv, 0),
        ],
        if pair {
            vec![sampler(5), sampler(3)]
        } else {
            vec![sampler(5)]
        },
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs: include_bytes!("../../../fixtures/single_slice.vs.dxil"),
        ps: Some(if pair {
            include_bytes!("../../../fixtures/view_lod.pairs.dxil")
        } else {
            include_bytes!("../../../fixtures/view_lod.sample_2d.dxil")
        }),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![26],
        dsv_format: 0,
        sample_count: 1,
    };
    Arc::new(GraphicsPipeline::new(rs, &desc, "fragment reader").unwrap())
}

fn clear(l: &mut CommandList, r: &Resource, value: [f32; 4]) {
    let v = TargetView::rtv(r, None).unwrap();
    unsafe { l.clear_rtv(&v, value, &[]).unwrap() }
}

struct Draws {
    a: CommandAllocator,
    old: Box<Resource>,
    new: Box<Resource>,
    output: Box<Resource>,
    h: DescriptorHeap,
    p: Arc<GraphicsPipeline>,
    cb: Resource,
    ib: Resource,
}

impl Draws {
    fn new(q: &Queue, shrink: bool) -> Self {
        let big = placed(image(26, NEW, RT | UAV), None);
        let small = placed(image(26, OLD, RT | UAV), Some(&big));
        assert!(allocation_info(&big.desc).unwrap().0 > allocation_info(&small.desc).unwrap().0);
        let (old, new) = if shrink { (big, small) } else { (small, big) };
        let output = placed(old.desc, None);
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = begin(&a);
        l.aliasing_barrier(None, Some(&new));
        clear(&mut l, &new, [7.; 4]);
        execute(q, l);
        let mut l = begin(&a);
        l.aliasing_barrier(Some(&new), Some(&old));
        clear(&mut l, &old, [4., 1., 0.25, 2.]);
        clear(&mut l, &output, [0.; 4]);
        l.barrier_list(&[transition(&old, 4, 0x80)]);
        execute(q, l);
        let mut cb = [0; 64];
        cb[0] = (1. / old.desc.Width as f32).to_bits();
        cb[1] = (1. / old.desc.Height as f32).to_bits();
        let s = Self {
            a,
            old,
            new,
            output,
            h: heap::new(2, true, "volatile fragment inputs").unwrap(),
            p: pipeline(false),
            cb: buffer_with_flags(&cb, 0),
            ib: buffer_with_flags(&[0, 1, 2], 0),
        };
        s.bind(0, &s.old);
        s.bind(1, &s.old);
        s
    }

    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.draw(&mut l, false, false);
        clear(&mut l, &self.new, COLOR);
        l
    }

    fn bind(&self, i: usize, r: &Resource) {
        let slot = self.h.cpu_base + i * self.h.descriptor_size() as usize;
        unsafe { heap::write_srv(slot, Some(r), None).unwrap() }
    }

    fn draw(&self, l: &mut CommandList, indexed: bool, empty: bool) {
        let (w, h) = (self.output.desc.Width, self.output.desc.Height);
        l.set_graphics_pipeline(self.p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![TargetView::rtv(&self.output, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., w as f32, h as f32, 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: if empty { 0 } else { w as i32 },
            bottom: h as i32,
        }]);
        l.set_descriptor_heaps(self.h.gpu_base, 0);
        l.gfx_root.set_root_signature(self.p.rs.clone()).unwrap();
        let offset = u64::from(indexed) * u64::from(self.h.descriptor_size());
        l.gfx_root.set_table(0, self.h.gpu_base + offset).unwrap();
        l.gfx_root.set_descriptor(1, self.cb.gpu_va).unwrap();
        if indexed {
            l.gfx.ib = Some((self.ib.gpu_va, 12, 42));
            l.draw_indexed(3, 1, 0, 0, 0).unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
    }
}

fn ordered(q: &Queue, explicit: bool, shrink: bool, split: bool) {
    let f = Draws::new(q, shrink);
    let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
    l.begin(&f.a).unwrap();
    f.draw(&mut l, false, false);
    let depth = split.then(temporal::Depth::new);
    let fx = split.then(temporal::Temporal::new);
    if split {
        f.draw(&mut l, true, true);
    }
    if let Some(d) = &depth {
        d.encode_replacement(&mut l, explicit);
    }
    let scaled = fx.as_ref().map(|s| s.encode(&mut l, true));
    if explicit {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
    }
    clear(&mut l, &f.new, COLOR);
    let planes = depth.as_ref().map(|d| d.read(&mut l));
    let visible = snapshot(&mut l, &f.output, 4);
    let written = snapshot(&mut l, &f.new, 4);
    l.close().unwrap();
    if split && !explicit {
        // The second draw still counts as a possible access with an
        // empty scissor. Its final swizzled view consumes the first tag.
        let dst = f.h.cpu_base + f.h.descriptor_size() as usize;
        unsafe {
            heap::write_srv(dst, Some(&f.old), Some(&desc(&[26, 4, 0x1681, 0, 0, 1]))).unwrap();
        }
        decline(q, &l, MISSING);
        unsafe { heap::copy(dst, f.h.cpu_base, 1) };
    }
    let before = WARNINGS.lock().unwrap().len();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert!(visible.read() == input(&f.old));
    assert!(written.read() == fill(&f.new, ClearValue::Float(COLOR)));
    if let Some(s) = scaled {
        temporal::Temporal::check(s);
        depth.unwrap().check(planes.unwrap());
    }
    let warnings = WARNINGS.lock().unwrap();
    assert_eq!(warnings.len() - before, usize::from(!explicit));
    if !explicit {
        assert!(warnings[before].contains("possible fragment SRV read t0 space 0"));
    }
}

// The only reader draws with an empty scissor. Check both the untouched
// output and the result of the actual clear, even when no sample passes.
fn empty(q: &Queue, explicit: bool) {
    use d3d12_metal::metal::query;
    let f = Draws::new(q, false);
    let query = query::QueryHeap::new(query::heap_type::OCCLUSION, 1).unwrap();
    let counts = buffer_with_flags(&[99; 4], 0);
    let mut l = begin(&f.a);
    clear(&mut l, &f.output, [2.; 4]);
    l.begin_occlusion(&query, 0, false).unwrap();
    f.draw(&mut l, true, true);
    l.end_occlusion(&query, 0).unwrap();
    if explicit {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
    }
    clear(&mut l, &f.new, COLOR);
    l.resolve_occlusion(&query, 0, 1, &counts, 0).unwrap();
    let visible = snapshot(&mut l, &f.output, 4);
    let written = snapshot(&mut l, &f.new, 4);
    let before = WARNINGS.lock().unwrap().len();
    execute(q, l);
    assert_eq!(read::<4>(&counts), [0, 0, 99, 99]);
    assert!(visible.read() == fill(&f.output, ClearValue::Float([2.; 4])));
    assert!(written.read() == fill(&f.new, ClearValue::Float(COLOR)));
    assert_eq!(
        WARNINGS.lock().unwrap().len() - before,
        usize::from(!explicit)
    );
}

#[test]
fn fragment_before_whole_clear() {
    cached_images(
        "handoff::clear_growth::fragment::fragment_before_whole_clear",
        |q| {
            for explicit in [true, false] {
                empty(q, explicit);
                ordered(q, explicit, true, false);
                ordered(q, explicit, false, false);
                if temporal::supported() {
                    ordered(q, explicit, false, true);
                } else {
                    eprintln!("skipping classic temporal split (unavailable)");
                }
            }
            checks::run(q);
        },
    );
}

#[test]
#[ignore = "requires Metal 4 and PORT_SHADER_COMPILER=prefer-native"]
fn mixed_requires_barrier() {
    assert_eq!(env::var("PORT_SHADER_COMPILER").unwrap(), "prefer-native");
    let q = Queue::new(ListType::Direct, "mixed policy").unwrap();
    let f = Draws::new(&q, false);
    assert_eq!(f.p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(
        f.p.ps.as_ref().unwrap().producer,
        ShaderProducer::NativeDxil
    );
    // Mixed heaps cannot prove packed filtering, even for these native
    // stages. An explicit barrier cannot supply that missing metadata.
    for explicit in [false, true] {
        let mut l = begin(&f.a);
        f.draw(&mut l, false, false);
        if explicit {
            l.aliasing_barrier(Some(&f.old), Some(&f.new));
        }
        clear(&mut l, &f.new, COLOR);
        guards::reject(&q, l, "packed texture filtering requires checked native");
    }
}
