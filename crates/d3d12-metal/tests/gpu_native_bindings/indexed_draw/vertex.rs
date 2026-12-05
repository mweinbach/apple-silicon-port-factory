use super::*;
use d3d12_metal::metal::query::{self, QueryHeap};

const CHECKED: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked.dxil");
const ROW: [[f32; 4]; 4] = [
    [11., 22., 11., 2.],
    [33., 22., 33., 2.],
    [11., 22., 22., 2.],
    [33., 22., 44., 2.],
];

pub(super) fn run(q: &Queue) {
    let f = Draw::with(q, CHECKED, PS);
    let Some(NativeBindings::Dxil(rows)) = &f.graphics.vs.native_bindings else {
        panic!()
    };
    assert!(rows
        .iter()
        .any(|a| a.guarded_raw && a.indexed_draw == Some(ShaderStage::Vertex)));
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    f.submit(q, f.direct(false, 4, WORDS), jobs, None, None);
    f.expect(ROW);

    // A nonzero base instance is subtracted in the D3D system ID.
    // Only the second instance reaches the other lookup. Its vertices
    // would all be clipped by the actual vertex shader.
    for instances in [1, 2] {
        let mut l = f.begin(false, 4, [0, 0, 4, 0]);
        l.draw(3, instances, 7, 3).unwrap();
        let fault = instances == 2;
        f.submit(q, f.end(l), [7, 9], None, fault.then_some("native vertex"));
        f.expect(if fault { [[-1.; 4]; 4] } else { ROW });
    }

    // A reached raw read on the last vertex must fault even when no
    // primitive survives. Check the rasterizing case separately too.
    for mode in [1, 3] {
        let l = f.direct(false, 4, [0, 0, mode, 0]);
        f.submit(q, l, [7, 9], None, Some("native vertex"));
        f.expect([[-1.; 4]; 4]);
    }

    // The first draw's failed vertex check must survive a later draw in
    // the same pass. The second draw has independent status and can rasterize.
    let mut l = f.begin(false, 4, [0, 0, 1, 0]);
    let before = passes::draw_passes();
    l.draw(3, 1, 0, 0).unwrap();
    l.gfx_root.set_constants(0, 0, &WORDS).unwrap();
    l.draw(3, 1, 0, 0).unwrap();
    passes::check_passes(before, 2, false);
    f.submit(q, f.end(l), [7, 9], None, Some("native vertex"));
    f.expect(ROW);

    let ib = buffer(&[91, 0, 1, 2]);
    let queries = QueryHeap::try_new(query::heap_type::OCCLUSION, 2).unwrap();
    let counts = buffer(&[GUARD; 6]);
    let mut l = f.begin(false, 4, WORDS);
    l.gfx.ib = Some((ib.gpu_va, 16, 42));
    for n in 0..2 {
        l.begin_occlusion(&queries, n, false).unwrap();
        for _ in 0..=n {
            l.draw_indexed(3, 1, 1, 4, 3).unwrap();
        }
        l.end_occlusion(&queries, n).unwrap();
    }
    l.resolve_occlusion(&queries, 0, 2, &counts, 0).unwrap();
    f.submit(q, f.end(l), jobs, None, None);
    f.expect(ROW);
    assert_eq!(read::<6>(&counts), [8, 0, 16, 0, GUARD, GUARD]);

    f.submit(q, f.indirect(false), jobs, Some((false, 2)), None);
    f.expect([
        [11., 22., 11., 3.],
        [33., 22., 33., 3.],
        [33., -33., 44., 4.],
        [0., -33., 0., 2.],
    ]);
    indexed(q, &f, &ib);
    gpu_arguments(q, &f);
    strip(q);
}

fn gpu_arguments(q: &Queue, f: &Draw) {
    // No expander or CPU mirror. The GPU supplies the actual 32-bit
    // indices and draw arguments after submission, in the same list.
    let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
    let source = buffer(&[0; 9]);
    let ib = buffer(&[0; 4]);
    for (vertices, instances, bad) in [(0, 1, true), (3, 0, true), (3, 1, false), (3, 1, true)] {
        let mut l = f.begin(false, 4, [0, 0, u32::from(bad), 0]);
        l.copy_buffer(&f.indirect, 0, &source, 0, 20).unwrap();
        l.copy_buffer(&ib, 0, &source, 20, 16).unwrap();
        l.barrier();
        l.gfx.ib = Some((ib.gpu_va, 16, 42));
        l.execute_indirect(&layout, 1, f.indirect.gpu_va, None, None)
            .unwrap();
        let active = vertices != 0 && instances != 0;
        let fault = (active && bad).then_some("native vertex");
        f.submit_with(q, f.end(l), [7, 9], fault, || {
            write(&ib, &[0; 4]);
            write(&source, &[vertices, instances, 1, 4, 3, 91, 0, 1, 2]);
        });
        f.expect(if active && !bad { ROW } else { [[-1.; 4]; 4] });
    }
}

fn strip(q: &Queue) {
    let f = Draw::with_cut(q, CHECKED, PS, 1);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    // Three cut indices followed by 0, 1, 2. Supply the data after
    // recording so that only GPU consumers see the final index words.
    let ib = buffer(&[0; 3]);
    for (start, jobs, fault) in [(0, [9, 9], false), (3, [7, 8], false), (3, [7, 9], true)] {
        let mut l = f.begin(false, 4, [0, 0, u32::from(fault), 0]);
        l.gfx.topology = 5;
        l.gfx.ib = Some((ib.gpu_va, 12, 57));
        l.draw_indexed(3, 1, start, 0, 0).unwrap();
        f.submit_with(q, f.end(l), jobs, fault.then_some("native vertex"), || {
            write(&ib, &[u32::MAX, 0xffff, 0x0002_0001]);
        });
        f.expect(if start == 0 || fault {
            [[-1.; 4]; 4]
        } else {
            ROW
        });
    }
}

fn indexed(q: &Queue, f: &Draw, ib: &Resource) {
    let pred = buffer(&[0, 0]);
    let layout = IndirectLayout::new(
        36,
        &[(arg::CONSTANT, [0, 0, 4]), (arg::DRAW_INDEXED, [0; 3])],
    )
    .unwrap();
    for (count, execute, expected) in [
        (2, 0, None),
        (0, 1, None),
        (1, 1, None),
        (2, 1, Some("native vertex")),
    ] {
        let mut l = f.begin(false, 4, [1, 99, 1, 0]);
        l.gfx.ib = Some((ib.gpu_va, 16, 42));
        l.set_predication(Some((pred.gpu_va, 0)));
        l.execute_indirect(
            &layout,
            2,
            f.indirect.gpu_va,
            None,
            Some(f.indirect.gpu_va + 72),
        )
        .unwrap();
        l.set_predication(None);
        f.submit_with(q, f.end(l), [7, 9], expected, || {
            write(&pred, &[execute, 0]);
            write(
                &f.indirect,
                &[0, 0, 0, 0, 3, 1, 1, 4, 3, 1, 0, 0, 0, 3, 1, 1, 4, 3, count],
            );
        });
        if count != 0 && execute != 0 {
            f.expect(ROW);
        } else {
            f.expect([[-1.; 4]; 4]);
        }
    }
}
