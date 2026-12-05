//! Six fixed 2D readers in one table. Compare each gather and mip load
//! against known texels and against independent, matching 2D allocations.
use super::*;

const SLICES: [u32; 6] = [3, 0, 5, 1, 4, 2];
const EMPTY: [u32; 98] = [GUARD; 98];

fn mapping(i: usize) -> u32 {
    [0x1688, 0x160a][i % 2] // RGB or BGR
}

// Small positive integers are exact in all three packed float channels.
fn packed(red: u32) -> u32 {
    let bits = |v: u32| (v as f32).to_bits() - ((127 - 15) << 23);
    let r = bits(red) >> 17;
    let g = bits(red + 1) >> 17;
    let b = bits(red + 2) >> 18;
    r | (g << 11) | (b << 22)
}

fn fill(layer: u32, mip: u32, words: &mut [u32]) {
    if mip == 0 {
        let first = 1 + 4 * layer;
        for (i, at) in [0, 1, 64, 65].into_iter().enumerate() {
            words[at] = packed(first + i as u32);
        }
    } else {
        words[0] = packed(28 + layer);
    }
}

fn expected() -> [u32; 98] {
    let mut result = EMPTY;
    for (i, layer) in SLICES.into_iter().enumerate() {
        let (r, b) = [(0, 2), (2, 0)][i % 2];
        let bits = |v: u32| (v as f32).to_bits();
        // D3D gather starts at the bottom left of the top-left 2x2.
        let gather = |c| [2, 3, 1, 0].map(|j| bits(1 + 4 * layer + j + c));
        let m = 28 + layer;
        let load = [m + r, m + 1, m + b, 1].map(bits);
        let row = [[4, 2, 2, i as u32], gather(r), gather(b), load];
        result[1 + i * 16..][..16].copy_from_slice(row.as_flattened());
    }
    result
}

pub(super) fn run(q: &Queue, native: bool) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![
            range(Class::Srv, 0, 0, 6, 0),
            range(Class::Uav, 0, 0, 1, 7),
        ])],
        vec![StaticSampler {
            filter: 0,
            ..Default::default()
        }],
    );
    let p = Arc::new(
        ComputePipeline::new(
            rs,
            include_bytes!("../../fixtures/selected_gather.cs.dxil"),
            "six fixed gathers",
        )
        .unwrap(),
    );
    assert_eq!(p.shader.producer == ShaderProducer::NativeDxil, native);
    let flags = resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS;
    let images =
        SLICES.map(|layer| chains(q, 26, 1, flags, false, |m, words| fill(layer, m, words)));
    let out = buffer(&EMPTY);
    let heap = srv::new(8, true, "gathers, hole and output").unwrap();
    let cpu = srv::new(1, false, "late array write").unwrap();
    let set = |i: usize, r: &Resource, words: &[u32]| unsafe {
        srv::write_srv(cpu.cpu_base, Some(r), Some(&desc(words))).unwrap();
        srv::copy(heap.cpu_base + i * 24, cpu.cpu_base, 1);
    };
    unsafe {
        srv::write_uav(
            heap.cpu_base + 7 * 24,
            Some(&out),
            None,
            Some(&desc(&[39, 1, 1, 0, 96, 0, 0, 0, 1])),
        )
        .unwrap();
    }
    let legal = || {
        for (i, r) in images.iter().enumerate() {
            set(i, r, &[26, 4, mapping(i), 0, 0, 2]);
        }
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = || {
        write(&out, &EMPTY);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_table(0, heap.gpu_base).unwrap();
        l.dispatch(1, 1, 6).unwrap();
        l.close().unwrap();
        l
    };
    legal();
    submit(q, &record());
    let control = read::<98>(&out);
    assert_eq!(control, expected());
    if !native {
        return;
    }

    let array = chains(q, 26, 6, flags, true, |i, words| fill(i / 2, i % 2, words));
    let select = |i: usize| [26, 5, mapping(i), 0, 0, 2, SLICES[i], 1, 0, 0];
    let publish = || {
        for i in 0..6 {
            set(i, &array, &select(i));
        }
    };
    let retry = record();
    publish();
    // Invalid descriptions can produce identical Metal bytes. Require
    // the exact last write, even for the last slot of the table.
    for (word, value, reason) in [
        (2, 0x60a, "component mapping"),
        (5, 3, "mip range was clamped"),
        (8, 1, "unsupported SRV plane"),
        (9, 1f32.to_bits(), "ResourceMinLODClamp"),
    ] {
        let mut bad = select(5);
        bad[word] = value;
        set(5, &array, &bad);
        rejected(q, &retry, reason);
    }
    publish();
    assert!(q
        .try_submit(&[&retry.cb, &retry.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<98>(&out), EMPTY);
    legal();
    submit(q, &retry);
    assert_eq!(read::<98>(&out), control);

    let last = record();
    let stale = record();
    publish();
    let entries = || {
        std::array::from_fn::<_, 6, _>(|i| unsafe {
            ((heap.cpu_base + 24 * i) as *const Entry).read_unaligned()
        })
    };
    let before = entries();
    // Delay execution until all guest references are gone. The selected
    // siblings, allocation and private arguments must still be resident.
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    let after = entries();
    array.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    drop((last, stale, retry, images, array, heap, cpu));
    gate.signal_cpu(1);
    accepted.unwrap();
    assert_eq!(before, after);
    let error = retired.unwrap_err();
    assert!(
        error.contains("no matching live view")
            || error.contains("no longer live")
            || error.contains("released"),
        "{error}"
    );
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<98>(&out), control);
}
