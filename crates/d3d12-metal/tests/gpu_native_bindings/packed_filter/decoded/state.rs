use super::*;
use dxil_metal::runtime::DescriptorTableEntry as Slot;

const EDGES: &[u8] = include_bytes!("../../../fixtures/packed_filter.edges.dxil");
const GRAD: &[u8] = include_bytes!("../../../fixtures/packed_filter.gradient.dxil");
const MAP: u32 = 0x1000 | 3 | (4 << 6) | (5 << 9); // A,R,zero,one
const SIGN: &str = "negative-zero border requires a checked native float16 pair";

fn plane(q: &Queue, fmt: u32, levels: u32) -> Box<Resource> {
    ramp(
        q,
        fmt,
        dim::TEXTURE2D,
        [8, 8, 1],
        levels,
        |_, m, x, _, _| usize::from(m != 0 || x >= 4),
    )
}

fn entry(heap: &DescriptorHeap, i: usize) -> Entry {
    assert!(i < heap.count as usize);
    unsafe { (heap.cpu_base as *const Entry).add(i).read_unaligned() }
}

// The old hardware path loses the sign of a fully weighted border.
// A missing, unselected or never addressed channel cannot expose it.
pub(super) fn old_border(q: &Queue) {
    let p = Probe::new(EDGES, &[[-1., 0.5, 0., 0.]], 4);
    for fmt in [10, 34, 54, 96, 95, 67] {
        let tex = if fmt < 67 {
            storage::other(q, fmt).0
        } else {
            plane(q, fmt, 1)
        };
        let border = SamplerDesc {
            filter: 0,
            address: [4; 3],
            border: [-0., 0., 0., 0.],
            ..state()
        };
        p.image(4, None, &[fmt, 8, ID, 0, 0, 1]);
        p.image(2, Some(&tex), &[fmt, 4, MAP, 0, 0, 1]);
        p.sampler(0, border);
        if matches!(fmt, 10 | 34 | 54 | 96) {
            p.reject(q, &p.record(1), SIGN);
        } else {
            // The unsigned lower clamp can select either zero sign.
            let v = p.read(q, &p.record(1))[0].map(f32::from_bits);
            assert_eq!(v, [1., 0., 0., 1.]);
        }
        p.sampler(
            0,
            SamplerDesc {
                address: [3, 3, 4],
                ..border
            },
        );
        let got = p.read(q, &p.record(1));
        assert_ne!(got[0][1], 0); // X clamps to the first texel
        p.sampler(0, border);
        // Hide R. Only G, zero and one can contribute.
        p.image(
            2,
            Some(&tex),
            &[fmt, 4, 0x1000 | 5 | (1 << 3) | (4 << 6) | (5 << 9), 0, 0, 1],
        );
        assert_eq!(p.read(q, &p.record(1))[0], bits([1., 0., 0., 1.]));
        if fmt != 10 {
            p.image(2, Some(&tex), &[fmt, 4, ID, 0, 0, 1]);
            p.sampler(
                0,
                SamplerDesc {
                    border: [0., 0., 0., -0.],
                    ..border
                },
            );
            assert_eq!(p.read(q, &p.record(1))[0], bits([0., 0., 0., 1.]));
        }
    }
}

fn borders(q: &Queue, fmt: u32, tex: &Resource) {
    let p = Probe::new(
        EDGES,
        &[[-1., 0.5, 0., 0.], [0., 0.5, 0., 0.], [0.5, 0.5, 0., 0.]],
        12,
    );
    p.image(4, None, &[fmt, 8, ID, 0, 0, 1]);
    p.image(2, Some(tex), &[fmt, 4, MAP, 0, 0, 1]);
    let [a, b] = endpoints(fmt);
    let mapped = |x| bits([1., x, 0., 1.]);
    for border in [[0.; 4], [-0., 0., 0., -0.], [-0., 0., 0., 1.], [1.; 4]] {
        for filter in [0, 0x15] {
            p.sampler(
                0,
                SamplerDesc {
                    filter,
                    address: [4; 3],
                    border,
                    ..state()
                },
            );
            let got = p.read(q, &p.record(3));
            let r = f64::from(border[0]);
            assert_eq!(got[0], mapped(r));
            assert_eq!(
                got[4],
                mapped(if filter == 0 { a[0] } else { (r + a[0]) * 0.5 })
            );
            assert_eq!(
                got[8],
                mapped(if filter == 0 {
                    b[0]
                } else {
                    (a[0] + b[0]) * 0.5
                })
            );
            for row in got.chunks_exact(4) {
                assert_eq!(row[1], mapped(r)); // offset is entirely outside
                assert_eq!(row[2..], [[0; 4]; 2]); // a null is distinct from a missing A
            }
        }
    }
}

fn lod(q: &Queue, fmt: u32, tex: &Resource) {
    let min = 0.25f32;
    let max = 0.75f32;
    let input = [[0.5, 0.5, max, -1.], [0.5, 0.5, max.next_up(), 1.]];
    let p = Probe::new(GRAD, &input, 4);
    p.image(2, Some(tex), &[fmt, 4, MAP, 0, 0, 2]);
    p.sampler(
        0,
        SamplerDesc {
            min_lod: min,
            max_lod: max,
            ..state()
        },
    );
    let [a, b] = endpoints(fmt);
    let mid = (a[0] + b[0]) * 0.5;
    let mapped = |r| bits([1., r, 0., 1.]);
    let lo = mapped(0.75 * mid + 0.25 * b[0]);
    let hi = mapped(0.25 * mid + 0.75 * b[0]);
    assert_eq!(p.read(q, &p.record(2)), [hi, lo, mapped(0.), hi]);
    // On a one-level view the requested LOD still selects min or mag.
    let p = Probe::new(TAPS, &input, 4);
    p.image(2, Some(tex), &[fmt, 4, MAP, 0, 0, 1]);
    for (filter, expected) in [(4, [mid, b[0]]), (0x10, [b[0], mid])] {
        p.sampler(0, SamplerDesc { filter, ..state() });
        let got = p.read(q, &p.record(2));
        assert_eq!([got[1], got[3]], expected.map(mapped));
    }
}

fn bad_views(q: &Queue) {
    for fmt in [94, 95, 96] {
        let invalid = ResourceDesc {
            Dimension: dim::TEXTURE1D,
            Width: 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: fmt,
            SampleCount: 1,
            ..Default::default()
        };
        assert!(Resource::new_committed_default(
            &invalid,
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "invalid BC line"
        )
        .is_err());
    }
    let p = Probe::new(TAPS, &[[0.5, 0.5, 0., 0.]], 2);
    p.sampler(0, state());
    for (fmt, bad) in [(95, 98), (96, 67), (67, 26), (95, 94)] {
        let tex = plane(q, fmt, 1);
        let e = views::srv_entry(Some(&tex), Some(&desc(&[bad, 4, ID, 0, 0, 1]))).unwrap_err();
        assert!(e.contains("view cast"), "{e}");
        p.image(2, Some(&tex), &[fmt, 4, 0x168e, 0, 0, 1]);
        p.reject(q, &p.record(1), "invalid texture component mapping");
    }
    let wide = image(q, dim::TEXTURE2D, [8, 8, 1], 1, |_, _, _, _, _| LOW);
    assert!(views::srv_entry(Some(&wide), Some(&desc(&[67, 4, ID, 0, 0, 1]))).is_err());
}

pub(super) fn run(q: &Queue, mixed: bool) {
    let indexed = Probe::new(
        include_bytes!("../../../fixtures/packed_filter.indexed.dxil"),
        &[[0.; 4]],
        2,
    );
    let direct = Probe::new(
        include_bytes!("../../../fixtures/packed_filter.direct.dxil"),
        &[],
        1,
    );
    let p = Probe::new(TAPS, &[[0.5, 0.5, 0., 0.]], 2);
    let Some(NativeBindings::Dxil(rows)) = &p.pso.shader.native_bindings else {
        panic!()
    };
    let row = rows.iter().find(|a| a.sampled).unwrap();
    assert!(row.float16_filter);
    let base = plane(q, 95, 1);
    indexed.image(0, Some(&base), &[95, 4, ID, 0, 0, 1]);
    indexed.image(3, None, &[95, 4, ID, 0, 0, 1]);
    indexed.sampler(0, state());
    let point = SamplerDesc {
        filter: 0,
        ..state()
    };
    let args = buffer(&[1, 1, 1]);
    for fmt in [95, 96, 67] {
        let tex = plane(q, fmt, 2);
        let view = [fmt, 4, ID, 0, 0, 1];
        let [a, b] = endpoints(fmt);
        let mid = bits(blend(a, b, 0.5));
        p.image(2, Some(&base), &[95, 4, ID, 0, 0, 1]);
        p.sampler(0, point);
        let list = p.record(1);
        p.image(2, Some(&tex), &view);
        p.sampler(0, state());
        let before = [entry(&p.images, 2), entry(&p.samplers, 0)];
        let word = fmt | (2 << 8) | (3 << 11) | (4 << 14) | (1 << 17);
        assert_eq!(
            u32::from_le_bytes(before[0][20..].try_into().unwrap()),
            if mixed { 0 } else { word }
        );
        assert_eq!(before[1][20..] == [0; 4], mixed);
        assert_eq!(p.read(q, &list), [bits(a), mid]);
        assert_eq!(before, [entry(&p.images, 2), entry(&p.samplers, 0)]);
        // The raw validator checks canonical absent alpha, reserved bits
        // and the typed class. Live publication also checks the real ID.
        assert!(row.check_descriptor(&Slot::texture(1, 0., word)).is_ok());
        for invalid in [word | (4 << 17), word | (1 << 22), (word & !255) | 94] {
            assert!(row
                .check_descriptor(&Slot::texture(1, 0., invalid))
                .is_err());
        }
        let list = p.record(1);
        corrupt(&p, q, &list, &p.images, 2, 20);
        corrupt(&p, q, &list, &p.samplers, 0, 8);
        // A structurally valid word for another three-channel view still
        // cannot name the real image or authorize a private table copy.
        let mut forged = before[0];
        let other = (word & !255) | if fmt == 95 { 96 } else { 95 };
        assert!(row.check_descriptor(&Slot::texture(1, 0., other)).is_ok());
        forged[20..].copy_from_slice(&other.to_le_bytes());
        put(&p.images, 2, forged);
        p.reject(q, &list, "recorded write");
        put(&p.images, 2, before[0]);
        p.sampler(
            0,
            SamplerDesc {
                address: [4; 3],
                border: [0.125; 4],
                ..state()
            },
        );
        p.reject(q, &list, "sampler border color");
        // Private table selection queries the failed managed write
        // before ordinary admission inspects the cleared sampler slot.
        let failure = if mixed {
            "sampler creation failed"
        } else {
            "slot 0"
        };
        reject_reduction(&p, q, &list, failure);

        let l = indexed.dispatch(1, Some(&args));
        indexed.image(2, Some(&tex), &view);
        let original = entry(&indexed.images, 2);
        write(&indexed.inputs, &[0]);
        assert_eq!(indexed.read(q, &l), [bits(endpoints(95)[0]), mid]);
        write(&indexed.inputs, &[1]);
        assert_eq!(
            indexed.read(q, &indexed.record(1)),
            [bits(endpoints(95)[0]), [0; 4]]
        );
        assert_eq!(original, entry(&indexed.images, 2));

        direct.image(2, Some(&tex), &view);
        direct.sampler(0, state());
        if mixed {
            direct.reject(
                q,
                &direct.record(1),
                "checked native image and sampler metadata",
            );
        } else {
            assert_eq!(direct.read(q, &direct.record(1)), [mid]);
        }
        direct.sampler(0, point);
        assert_eq!(direct.read(q, &direct.record(1)), [bits(b)]);
        if mixed && fmt == 96 {
            direct.sampler(
                0,
                SamplerDesc {
                    address: [4; 3],
                    border: [-0.; 4],
                    ..point
                },
            );
            direct.reject(q, &direct.record(1), SIGN);
            direct.image(2, Some(&tex), &[fmt, 4, 0x1b6d, 0, 0, 1]); // force one in all lanes
            assert_eq!(direct.read(q, &direct.record(1)), [bits([1.; 4])]);
        }
        borders(q, fmt, &tex);
        lod(q, fmt, &tex);
    }
    bad_views(q);
}
