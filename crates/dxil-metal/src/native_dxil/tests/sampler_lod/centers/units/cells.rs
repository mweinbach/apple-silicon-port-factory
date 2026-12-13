use super::*;

#[test]
fn cell_sharing_uses_a_unique_view_and_preserves_the_fetch_guards() {
    assert!(!Passes::NONE.cube_cell_reads);
    assert_eq!(
        Passes::default().cube_cell_reads,
        cfg!(feature = "experimental-cube-cell-reads")
    );
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for cube_row_reads in [false, true] {
        for p in [BASE, SOLO, RUN] {
            let before = Passes {
                cube_row_reads,
                ..p
            };
            let plain = translate_with_passes(&req, before).unwrap();
            let after = Passes {
                cube_cell_reads: true,
                ..before
            };
            let mut shared = translate_with_passes(&req, after).unwrap();
            if !p.cube_unit_solo {
                assert_eq!(shared, plain);
                continue;
            }
            let s = &shared.msl;
            assert_eq!(s.matches("uint pf_owner = pf_lane;").count(), 1);
            assert!(s.contains("(pf_width == 32u) & packed_rgb & use_centers"));
            assert!(s.contains("(side > 1) & (m < 128u) & (product != 0u)"));
            assert!(s.contains("pf_first_key == pf_key ? pf_leader : pf_owner"));
            assert!(s.contains("if (corner) taps_xy = first;"));
            assert_eq!(s.matches("simd_shuffle(as_type<uint4>").count(), 4);
            assert_eq!(s.matches("thread_index_in_simdgroup").count(), 1);
            assert_eq!(s.matches("threads_per_simdgroup").count(), 1);
            assert_eq!(s.contains("if (runs != 0u)"), p.cube_unit_run6);
            for token in [
                "is_null_texture(",
                "pf_packed_filter(",
                "pf_cube_project(",
                "tex.sample(",
                "tex.read(",
                "tex.block_read<",
                "pf_packed_add(",
                ".write(",
                "threadgroup_barrier(",
            ] {
                assert_eq!(
                    s.matches(token).count(),
                    plain.msl.matches(token).count(),
                    "{token}"
                );
            }
            assert_eq!(
                shared
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "cube_cell_reads")
                    .count(),
                1
            );
            shared.optimizations.retain(|o| o.pass != "cube_cell_reads");
            shared.msl = plain.msl.clone();
            assert_eq!(shared, plain);
        }
    }
}

// A group can contain holes and different exact keys with the same two
// parity bits. Each owner must be live, have the same full key and read
// its own taps. Fractions remain private and never enter the key.
#[test]
fn equal_parity_never_proves_an_equal_mip_face_or_cell() {
    fn key(m: u32, face: u32, x: i32, y: i32) -> u32 {
        assert!(m < 128 && face < 6);
        let pack = |q: i32| {
            assert!((-128..=1024 * 256 - 128).contains(&q));
            (q as u32).wrapping_add(256) >> 8
        };
        (m << 25) | (face << 22) | (pack(y) << 11) | pack(x)
    }
    assert_eq!(key(0, 0, -128, -128), 0);
    assert_eq!(
        key(127, 5, 1024 * 256 - 128, 1024 * 256 - 128),
        (127 << 25) | (5 << 22) | (1024 << 11) | 1024
    );
    assert_eq!(key(7, 3, -128, 1), key(7, 3, -1, 255));
    let a = key(0, 0, 1, 1);
    let b = key(0, 0, 513, 1);
    let c = key(0, 1, 1, 1);
    let d = key(1, 0, 1, 1);
    let e = key(0, 0, 257, 1);
    let f = key(0, 0, 1, 257);
    let g = key(0, 0, 1, 513);
    let stripe = [a, b, b, e, a, c, c, a, d, f, b, g, g, a, c, a];
    assert_eq!(
        std::collections::BTreeSet::from([a, b, c, d, e, f, g]).len(),
        7
    );
    let keys: [u32; 32] = std::array::from_fn(|i| stripe[i % stripe.len()]);
    let ballot = |test: &dyn Fn(usize) -> bool| {
        (0..32)
            .filter(|&i| test(i))
            .fold(0u32, |m, i| m | (1u32 << i))
    };
    let select = |i: usize| keys[i] & 0x801;
    let last = |mask: u32| {
        assert_ne!(mask, 0);
        31usize - mask.leading_zeros() as usize
    };
    let mut holes = 0;
    let mut shared = 0;
    for mask in (1u32..=1023).map(|i| i.wrapping_mul(0x51ed_270b)).chain([
        1 << 31,
        1,
        u32::MAX,
        0x80000001,
        0xaaaaaaaa,
        0x55555555,
    ]) {
        let mut peers = [0u32; 32];
        let mut owners = [None; 32];
        let live = |i: usize| mask & (1 << i) != 0;
        for i in (0..32).filter(|&i| live(i)) {
            peers[i] = mask;
            for bit in [0, 11] {
                let votes = ballot(&|j| live(j) && (keys[j] >> bit) & 1 != 0);
                peers[i] &= if (keys[i] >> bit) & 1 != 0 {
                    votes
                } else {
                    !votes
                };
            }
            assert_eq!(peers[i], ballot(&|j| live(j) && select(j) == select(i)));
        }
        let before = |i: usize| peers[i] & ((1u32 << i) - 1);
        let starts = ballot(&|i| live(i) && (before(i) == 0 || keys[last(before(i))] != keys[i]));
        for i in (0..32).filter(|&i| live(i)) {
            let head = peers[i].trailing_zeros() as usize;
            let owner = if keys[head] == keys[i] {
                head
            } else {
                last(starts & (before(i) | (1 << i)))
            };
            owners[i] = Some(owner);
            assert!(owner <= i && live(owner));
            assert_eq!(keys[i], keys[owner]);
            assert_eq!(owners[owner], Some(owner));
            shared += usize::from(i != owner);
            holes += usize::from(i > owner + 1 && !live(i - 1));
        }
    }
    assert!(shared > 0 && holes > 0);
}
