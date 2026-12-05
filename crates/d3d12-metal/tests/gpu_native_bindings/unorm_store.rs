//! Compare the actual texel words of a FLOAT store, a UNORM store and the
//! explicitly chosen interpretation of a mismatched write-only declaration.
use super::*;
use descriptor::resource_heap as tracked;

const STORE: &[u8] = include_bytes!("../fixtures/unorm_store.cs.dxil");
const LOAD: &[u8] = include_bytes!("../fixtures/unorm_load.cs.dxil");
const UAV: u32 = resource_flags::ALLOW_UNORDERED_ACCESS;
const ROW: usize = 64;
const WORDS: usize = 2 * ROW;

// Input, binary16 (round toward zero), and UNORM16. The halfway value
// distinguishes truncation from ties-to-even. Only compare the NaN class.
fn vectors() -> [([f32; 4], [u16; 4], [u16; 4]); 6] {
    let halfway = 1. + 3. / 2048.;
    let tiny = 2f32.powi(-24);
    let below_one = f32::from_bits(1f32.to_bits() - 1);
    [
        (
            [-2., 0.25, 1.5, 0.5],
            [0xc000, 0x3400, 0x3e00, 0x3800],
            [0, 16384, 65535, 32768],
        ),
        (
            [-0., 0., 1., 0.75],
            [0x8000, 0, 0x3c00, 0x3a00],
            [0, 0, 65535, 49151],
        ),
        (
            [halfway, -halfway, 65536., -70000.],
            [0x3c01, 0xbc01, 0x7bff, 0xfbff],
            [65535, 0, 65535, 0],
        ),
        (
            [tiny, -tiny, f32::INFINITY, f32::NEG_INFINITY],
            [1, 0x8001, 0x7c00, 0xfc00],
            [0, 0, 65535, 0],
        ),
        (
            // Adjacent f32 values straddle a half boundary but give the
            // same UNORM word. A small negative also narrows to signed zero.
            [below_one, 1., -tiny * 0.5, 65504.],
            [0x3bff, 0x3c00, 0x8000, 0x7bff],
            [65535, 65535, 0, 65535],
        ),
        (
            [f32::NAN, 0.75, 2f32.powi(-14), 0.625],
            [0x7e00, 0x3a00, 0x0400, 0x3900],
            [0, 49151, 4, 40959],
        ),
    ]
}

fn check_pixels(out: &Resource, format: u32, mip: u32) {
    let words = read::<WORDS>(out);
    for y in 0..2 >> mip {
        assert_eq!(&words[y * ROW..y * ROW + 2], &[GUARD; 2]);
        for x in 1..4 >> mip {
            let (_, float, unorm) = vectors()[3 * y + x - 1];
            let expected = if format == 10 { float } else { unorm };
            for (c, value) in expected.into_iter().enumerate() {
                let got = (words[y * ROW + 2 * x + c / 2] >> (16 * (c % 2))) as u16;
                if format == 10 && value == 0x7e00 {
                    assert!(got & 0x7fff > 0x7c00, "expected half NaN, got {got:#06x}");
                } else {
                    assert_eq!(
                        got, value,
                        "format {format}, mip {mip}, ({x}, {y}), channel {c}"
                    );
                }
            }
        }
    }
}

fn exercise(q: &Queue, native: bool, format: u32, mip: u32) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![
            range(Class::Srv, 0, 0, 1, 0),
            range(Class::Uav, 1, 0, 2, 1),
        ])],
        vec![],
    );
    let pipeline =
        |shader| Arc::new(ComputePipeline::new(rs.clone(), shader, "typed stores").unwrap());
    let pso = pipeline(STORE);
    assert_eq!(
        pso.shader.producer,
        if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        }
    );
    let input = texture(2, 1, 1, 0);
    let target = texture(format, 1, 1 + mip as u16, UAV);
    let control = texture(10, 1, 1, UAV);
    let decoy = (native && format == 10).then(|| texture(11, 1, 1, UAV));
    let gpu = tracked::new(3, true, "volatile images").unwrap();
    let cpu = tracked::new(1, false, "staged UAV").unwrap();
    let slot = |i: usize| gpu.cpu_base + i * size_of::<Entry>();
    let srv = |r: &Resource| unsafe { tracked::write_srv(slot(0), Some(r), None).unwrap() };
    let bind = |i, r: &Resource, words: Option<&[u32]>| unsafe {
        tracked::write_uav(cpu.cpu_base, Some(r), None, words.map(desc).as_ref()).unwrap();
        tracked::copy(slot(i), cpu.cpu_base, 1);
    };
    let restore = || {
        srv(&input);
        bind(1, &target, Some(&[format, 4, mip, 0]));
        bind(2, &control, None);
    };
    restore();
    if let Some(r) = &decoy {
        // Record against a matching UNORM view. Only the final, volatile
        // table contents at submission may choose the store conversion.
        bind(1, r, None);
    }
    let mut data = [0x4200_0000; WORDS];
    for (i, (v, _, _)) in vectors().into_iter().enumerate() {
        let at = i / 3 * ROW + i % 3 * 4;
        data[at..at + 4].copy_from_slice(&v.map(f32::to_bits));
    }
    let upload = buffer(&data);
    let guard = || buffer(&[GUARD; WORDS]);
    let init = guard();
    let (a, b, base) = (guard(), guard(), guard());
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let dispatch = |l: &mut CommandList, p| {
        l.set_compute_pipeline(p);
        l.set_descriptor_heaps(gpu.gpu_base, 0);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_table(0, gpu.gpu_base).unwrap();
        l.dispatch(1, 1, 1).unwrap();
    };
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let submitted = buffer(&[GUARD]);
    l.copy_buffer(&submitted, 0, &upload, 0, 4).unwrap();
    let fp = |format, level| PlacedFootprint {
        format,
        ..footprint(4u32 >> level, 2u32 >> level)
    };
    for (r, level, src) in [
        (&input, 0, &upload),
        (&control, 0, &init),
        (&target, 0, &init),
    ]
    .into_iter()
    .chain((mip != 0).then_some((&target, mip, &init)))
    {
        l.copy_texture_region(
            CopyLoc::Subresource(r, level),
            [0; 3],
            CopyLoc::Footprint(src, fp(r.desc.Format, level)),
            None,
        )
        .unwrap();
    }
    l.barrier();
    dispatch(&mut l, pso);
    l.barrier();
    for (r, level, dst) in [(&target, mip, &a), (&control, 0, &b)]
        .into_iter()
        .chain((mip != 0).then_some((&target, 0, &base)))
    {
        l.copy_texture_region(
            CopyLoc::Footprint(dst, fp(r.desc.Format, level)),
            [0; 3],
            CopyLoc::Subresource(r, level),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    if decoy.is_some() {
        restore();
    }

    if native && format == 10 && mip == 0 {
        // Even with a supported physical format a load must still match.
        let mut load = CommandList::new(ListType::Direct).unwrap();
        load.begin(&alloc).unwrap();
        dispatch(&mut load, pipeline(LOAD));
        load.close().unwrap();
        rejected(q, &load, "incompatible numeric format");

        // A live ID alone cannot establish the final tracked write.
        descriptor::bump_desc_heap_range(slot(1), 24);
        rejected(q, &l, "incompatible numeric format");
        restore();
        unsafe {
            let other = (slot(2) as *const Entry).read_unaligned();
            (slot(1) as *mut Entry).write_unaligned(other);
        }
        rejected(q, &l, "bytes disagree");
        unsafe {
            let bad = desc(&[10, 4, 1, 0]);
            let e = tracked::write_uav(cpu.cpu_base, Some(&target), None, Some(&bad)).unwrap_err();
            assert!(e.contains("mip is outside"), "{e}");
            tracked::copy(slot(1), cpu.cpu_base, 1);
        }
        rejected(q, &l, "descriptor creation failed");
        restore();
        srv(&target);
        rejected(q, &l, "overlapping texture mip");
        restore();
        bind(2, &target, None);
        rejected(q, &l, "overlapping texture mip");
        super::packed::placed_overlap(
            q,
            &l,
            ResourceDesc {
                MipLevels: 2,
                ..target.desc
            },
            slot(1),
            slot(2),
        );
        restore();
        bind(1, &target, Some(&[10, 4, 0, 1]));
        rejected(q, &l, "unsupported UAV plane");
        // Even identical physical formats need the exact D3D storage type.
        let typeless = texture(9, 1, 1, UAV);
        bind(1, &typeless, Some(&[10, 4, 0, 0]));
        rejected(q, &l, "incompatible numeric format");
        for other in [2, 12, 13, 14, 34, 41] {
            let wrong = texture(other, 1, 1, UAV);
            bind(1, &wrong, None);
            rejected(q, &l, "incompatible numeric format");
        }
        let array = texture(10, 2, 1, UAV);
        bind(1, &array, None);
        rejected(q, &l, "incompatible live view");
        bind(1, &array, Some(&[10, 4, 0, 0]));
        rejected(q, &l, "incompatible numeric format");
        let denied = texture(10, 1, 1, 0);
        bind(1, &denied, None);
        rejected(q, &l, "writable single-mip UAV");
        let stale = texture(10, 1, 1, UAV);
        bind(1, &stale, None);
        stale.retire_native_access();
        rejected(q, &l, "released before submission");
        q.wait_idle();
        assert_eq!(read::<1>(&submitted), [GUARD]);
        assert_eq!(read::<WORDS>(&a), [GUARD; WORDS]);
        assert_eq!(read::<WORDS>(&b), [GUARD; WORDS]);
        // Repair the same list using a tracked default (mip zero) view.
        bind(1, &target, None);
    }
    let entries = || unsafe { (slot(0) as *const [Entry; 3]).read_unaligned() };
    let original = entries();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&l.cb]);
    q.flush_timeline();
    let unchanged = entries() == original;
    if native {
        // Native submission pins the exact owners while the GPU waits.
        drop((l, gpu, cpu, target, input, control));
    }
    gate.signal_cpu(1);
    accepted.unwrap();
    assert!(unchanged);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<1>(&submitted), [data[0]]);
    check_pixels(&a, format, mip);
    check_pixels(&b, 10, 0);
    if mip != 0 {
        let words = read::<WORDS>(&base);
        for y in 0..2 {
            assert_eq!(&words[y * ROW..y * ROW + 8], &[GUARD; 8]);
        }
    }
    eprintln!("checked UNormF32 store to DXGI {format} mip {mip} and matching FLOAT control");
}

pub(super) fn run(q: &Queue, native: bool) {
    exercise(q, native, 11, 0);
    if native {
        exercise(q, true, 10, 0);
        exercise(q, true, 10, 1);
    }
}

// This deliberately mismatched source has no D3D parity requirement.
// Keep the observation separate from the two matching reference stores.
#[test]
#[ignore = "observe Metal Shader Converter's choice for the mismatched store"]
fn msc_observation() {
    let q = Queue::new(ListType::Direct, "MSC store observation").unwrap();
    exercise(&q, false, 10, 0);
}

#[test]
#[ignore = "focused native or matching MSC control on physical Metal 4"]
fn physical() {
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    let q = Queue::new(ListType::Direct, "typed store controls").unwrap();
    run(&q, native);
    if native {
        converters::assert_no_converters();
        let stats = ShaderPipeline::global().unwrap().stats();
        eprintln!(
            "{} conversions, {} shader disk hits",
            stats.compiles, stats.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits >= 2);
        }
    }
}
