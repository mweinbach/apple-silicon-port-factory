use super::*;

#[test]
fn compact_word_tests_keep_the_original_resources_and_lane_checks() {
    let layout = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], record_reads, constant_srvs, srv_bounds| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&layout), &opts),
                Passes {
                    record_reads,
                    constant_srvs,
                    srv_bounds,
                    ..base
                },
            )
            .unwrap()
        };
        for grouped in [false, true] {
            for code in [WORDS_PS, UNPACK] {
                // The word pass alone never changes the address space.
                assert_eq!(
                    lower(code, grouped, false, false),
                    lower(code, grouped, false, true)
                );
                let wide = lower(code, grouped, true, false);
                let mut compact = lower(code, grouped, true, true);
                let s = &compact.msl;
                assert!(s.contains("constant uint* p = slot.data;"));
                assert!(s.contains("ulong size = uint(slot.meta);"));
                assert_eq!(
                    wide.msl.matches("constant PFReadBuffer& slot").count(),
                    s.matches("constant PFReadBuffer& slot").count()
                );
                let count = compact
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "srv_bounds")
                    .count();
                if code == WORDS_PS {
                    assert_eq!(count, 1);
                    assert_eq!(
                        s.matches("uint pf_room = (uint(size) - min(pf_byte, uint(size))) >> 2;")
                            .count(),
                        1
                    );
                    for j in 0..3 {
                        assert_eq!(s.matches(&format!("((p != nullptr) & (pf_room > {j}u)) ? p + ((pf_byte >> 2) + {j}u) : &pf_invalid_word")).count(),1);
                    }
                    assert!(!s.contains("pf_room > 3u"));
                } else {
                    let single = if grouped { 1 } else { 6 };
                    assert_eq!(count, single + usize::from(grouped));
                    assert_eq!(
                        s.matches("pf_element <= (uint(size) - min(uint(size)")
                            .count(),
                        single
                    );
                    assert_eq!(
                        s.matches("pf_element < uint(size) / 28u").count(),
                        usize::from(grouped)
                    );
                    if grouped {
                        assert_eq!(
                            s.matches("valid ? p + (pf_element * 7u) : pf_invalid_field")
                                .count(),
                            1
                        );
                        assert_eq!(s.matches(">(record[").count(), 5);
                    }
                    // The last read uses a data-dependent index. Only its own
                    // field end at byte 24 matters, even for a short record.
                    assert!(s.contains("pf_element <= (uint(size) - min(uint(size), 24u)) / 28u"));
                    assert!(s.contains("p + (pf_element * 7u + 5u) : &pf_invalid_word"));
                }
                compact.msl = wide.msl.clone();
                compact.optimizations.retain(|o| o.pass != "srv_bounds");
                assert_eq!(compact, wide);
            }
        }
        for code in [VS, MS, PS] {
            assert_eq!(
                lower(code, true, true, true),
                lower(code, true, true, false)
            );
        }
    }
}

#[test]
fn selected_word_and_record_addresses_match_wide_reference_at_boundaries() {
    // Include the last aligned sized view, trailing partial fields,
    // unaligned offsets and unsigned indices that wrap in a narrow product.
    for size in [
        0u32,
        1,
        3,
        4,
        7,
        8,
        11,
        12,
        15,
        16,
        52,
        55,
        56,
        57,
        160,
        2047,
        u32::MAX - 3,
        u32::MAX,
    ] {
        for offset in [
            0u32,
            1,
            3,
            4,
            5,
            size.saturating_sub(4),
            size.saturating_sub(1),
            size,
            u32::MAX - 1,
            u32::MAX,
        ] {
            let room = (size - offset.min(size)) >> 2;
            for j in 0..4 {
                let addr = u64::from(offset) + u64::from(j) * 4;
                assert_eq!(
                    (room > j).then(|| (offset >> 2) + j),
                    (addr + 4 <= u64::from(size)).then(|| (addr / 4) as u32)
                );
            }
        }
        for stride in (4..=2048u32).step_by(4) {
            let n = size / stride;
            for index in [
                0,
                1,
                n.saturating_sub(1),
                n,
                n + 1,
                u32::MAX / stride,
                u32::MAX,
            ] {
                let addr = u64::from(index) * u64::from(stride);
                assert_eq!(
                    (index < n).then(|| index * (stride / 4)),
                    (addr + u64::from(stride) <= u64::from(size)).then(|| (addr / 4) as u32)
                );
                for end in [4, stride.min(8), stride - 4, stride]
                    .into_iter()
                    .filter(|&e| e != 0)
                {
                    let ok = size >= end && index <= (size - size.min(end)) / stride;
                    assert_eq!(
                        ok.then(|| index * (stride / 4) + (end / 4 - 1)),
                        (addr + u64::from(end) <= u64::from(size))
                            .then(|| ((addr + u64::from(end) - 4) / 4) as u32)
                    );
                }
            }
        }
    }
}
