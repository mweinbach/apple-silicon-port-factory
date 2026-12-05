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

    // A reached raw read on the last vertex must fault even when no
    // primitive survives. Check the rasterizing case separately too.
    for mode in [1, 3] {
        let l = f.direct(false, 4, [0, 0, mode, 0]);
        f.submit(q, l, [7, 9], None, Some("native vertex"));
        f.expect([[-1.; 4]; 4]);
    }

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
