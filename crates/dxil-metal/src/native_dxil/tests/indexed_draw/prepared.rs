use super::*;
use crate::native_dxil::indexed::draw::prepared;

const FILTERS: &[u8] = include_bytes!("../../fixtures/indexed_draw.filters.dxil");

fn dual_sampler_layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::Descriptor(
            RootDescriptorKind::Cbv,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 1,
            ..range(Class::Srv, 0, 65, 1)
        }]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ])
}

fn options() -> CompileOptions {
    let mut targets = [None; 8];
    targets[0] = Some(crate::FragmentTarget {
        component: crate::FragmentComponent::Float,
        mask: 15,
        width: 4,
    });
    CompileOptions {
        native_fragment: Some(targets.into()),
        metal_function_name: Some("paint".into()),
        ..CompileOptions::default()
    }
}

fn passes() -> Passes {
    Passes {
        constant_cbv: true,
        constant_srvs: true,
        share_gradients: true,
        share_filters: true,
        share_levels: true,
        shared_sample_guards: true,
        primary_mip: true,
        short_gradient_lines: true,
        linear_mip_pairs: true,
        shared_footprints: true,
        shared_line_samples: true,
        guarded_endpoints: true,
        level_endpoints: false,
        fragment_visibility: false,
        prepared_gradients: true,
        prepared_pages: false,
        prepared_reads: false,
        prepared_batches: false,
        prepared_squares: false,
        prepared_sizes: false,
        prepared_isotropic: false,
        prepared_single_lines: false,
        prepared_cutouts: false,
        prepared_loops: false,
        prepared_regions: false,
        prepared_ranges: false,
        prepared_prefixes: false,
        prepared_priority: false,
        prepared_offsets: false,
        prepared_scales: false,
        prepared_endpoints: false,
        prepared_spans: false,
        prepared_channels: false,
        prepared_inert: false,
        prepared_handles: false,
        prepared_planes: false,
        prepared_zeros: false,
        prepared_quarters: false,
        ..Passes::default()
    }
}

#[cfg(all(feature = "metal", target_os = "macos"))]
pub(in crate::native_dxil::tests) fn linked() -> (std::sync::Arc<RootSignature>, Translation) {
    let rs = dual_sampler_layout();
    let opts = options();
    let request = CompileRequest::new(FILTERS, Some(&rs), &opts);
    let flags = Passes {
        prepared_pages: cfg!(feature = "experimental-prepared-pages"),
        prepared_reads: cfg!(feature = "experimental-prepared-reads"),
        prepared_batches: cfg!(feature = "experimental-prepared-batches"),
        prepared_squares: cfg!(feature = "experimental-prepared-squares"),
        prepared_sizes: cfg!(feature = "experimental-prepared-sizes"),
        prepared_isotropic: cfg!(feature = "experimental-prepared-isotropic"),
        prepared_single_lines: cfg!(feature = "experimental-prepared-single-lines"),
        prepared_cutouts: cfg!(feature = "experimental-prepared-cutouts"),
        prepared_loops: cfg!(feature = "experimental-prepared-loops"),
        prepared_regions: cfg!(feature = "experimental-prepared-regions"),
        prepared_ranges: cfg!(feature = "experimental-prepared-ranges"),
        prepared_scales: cfg!(feature = "experimental-prepared-scales"),
        prepared_endpoints: cfg!(feature = "experimental-prepared-endpoints"),
        prepared_spans: cfg!(feature = "experimental-prepared-spans"),
        prepared_channels: cfg!(feature = "experimental-prepared-channels"),
        prepared_inert: cfg!(feature = "experimental-prepared-inert"),
        prepared_handles: cfg!(feature = "experimental-prepared-handles"),
        prepared_planes: cfg!(feature = "experimental-prepared-planes"),
        prepared_zeros: cfg!(feature = "experimental-prepared-zeros"),
        prepared_quarters: cfg!(feature = "experimental-prepared-quarters"),
        ..passes()
    };
    let output = translate_with_passes(&request, flags).unwrap();
    (rs, output)
}

const MIXED: &[u8] = include_bytes!("../../fixtures/indexed_draw.mixed_lines.dxil");

mod channels;
mod cutout;
mod endpoints;
mod lines;
mod loops;
mod batches;
mod ranges;
mod regions;
mod scales;
mod spans;

#[test]
fn one_off_gradients_keep_their_own_axes_and_their_sampler_check() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(MIXED, Some(&rs), &opts);
    for squares in [false, true] {
        let flags = Passes {
            prepared_isotropic: true,
            prepared_squares: squares,
            bounded_ellipse: squares,
            shared_ellipse: squares,
            ..passes()
        };
        let ordinary = translate_with_passes(&req, flags).unwrap();
        assert!(!ordinary.msl.contains("pf_check_filters("));
        let on = Passes {
            prepared_single_lines: true,
            ..flags
        };
        let candidate = translate_with_passes(&req, on).unwrap();
        let (base, pair) = candidate
            .msl
            .split_once("\nstatic uint pf_check_filters(")
            .unwrap();
        assert_eq!(ordinary.msl, base);
        assert_eq!(candidate.access, ordinary.access);
        assert_eq!(candidate.reflection, ordinary.reflection);
        assert_eq!(candidate.fragment_gradients, ordinary.fragment_gradients);
        let (proof, fast) = pair.split_once("namespace pf_filtered {").unwrap();
        assert_eq!(proof.matches("mode != 0xb2u").count(), 1);
        assert_eq!(proof.matches("mode != 0xa1u").count(), 1);
        let slots = proof.split("ulong meta = samplers[").collect::<Vec<_>>();
        assert_eq!(slots.len(), 3);
        assert!(slots[1].starts_with("0u]") && slots[1].contains("mode != 0xa1u"));
        assert!(slots[2].starts_with("1u]") && slots[2].contains("mode != 0xb2u"));
        assert_eq!(fast.matches(" = pf_ready_planned(").count(), 3);
        assert_eq!(fast.matches(" = pf_ready_single_line(").count(), 1);
        assert_eq!(fast.matches(" = pf_ready_grad_plane(").count(), 1);
        let helper = fast
            .split_once("float4 pf_ready_single_line(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(
            helper.find("if (is_null_texture(t.tex))").unwrap() < helper.find("->slots[").unwrap()
        );
        assert_eq!(helper.contains("pf_square_plan(pf_dx, pf_dy)"), squares);
        assert_eq!(
            helper.contains("pf_footprint(0xb2000000u, size, pf_dx, pf_dy)"),
            !squares
        );
        assert!(helper.contains("return pf_short_apply("));
        assert!(!helper.contains("pf_line"));
        let single = fast
            .lines()
            .find(|l| l.contains(" = pf_ready_single_line("))
            .unwrap();
        assert_eq!(
            single.replace("pf_ready_single_line(", "pf_grad_plane("),
            base.lines()
                .find(|l| l.contains(" = pf_grad_plane("))
                .unwrap()
        );
        assert_eq!(
            candidate
                .optimizations
                .iter()
                .filter(|op| op.pass == "prepared_single_lines")
                .count(),
            1
        );
        for p in [
            Passes {
                prepared_gradients: false,
                ..flags
            },
            Passes {
                shared_footprints: false,
                ..flags
            },
            Passes {
                shared_line_samples: false,
                ..flags
            },
        ] {
            assert_eq!(
                translate_with_passes(&req, p).unwrap(),
                translate_with_passes(
                    &req,
                    Passes {
                        prepared_single_lines: true,
                        ..p
                    }
                )
                .unwrap()
            );
        }
        let separate = CompileRequest::new(FILTERS, Some(&rs), &opts);
        assert_eq!(
            translate_with_passes(&separate, flags).unwrap(),
            translate_with_passes(&separate, on).unwrap()
        );
    }
}

#[test]
fn checked_isotropic_shares_only_the_filter_body() {
    let rs = dual_sampler_layout();
    let opts = options();
    let request = CompileRequest::new(FILTERS, Some(&rs), &opts);
    for line_blends in [false, true] {
        let flags = Passes {
            line_blends,
            ..passes()
        };
        let control = translate_with_passes(&request, flags).unwrap();
        let candidate = translate_with_passes(
            &request,
            Passes {
                prepared_isotropic: true,
                ..flags
            },
        )
        .unwrap();
        let tag = "namespace pf_filtered {";
        let (base, fast) = candidate.msl.split_once(tag).unwrap();
        let (old, slow) = control.msl.split_once(tag).unwrap();
        assert_eq!(base, old);
        assert!(base.contains("mode != 0xa1u"));
        assert!(base.contains("float2 first = select(pf_pos - delta, pf_pos, bool2(one));"));
        assert!(base.contains("if (one) return a;"));
        assert_eq!(fast.matches("return pf_short_apply(").count(), 2);
        assert!(fast.contains("pf_isotropic_lod(pf_dx * size, pf_dy * size), float2(0), 1u}"));
        assert_eq!(
            fast.split_once("float4 pf_ready_planned(").unwrap().1,
            slow.split_once("float4 pf_ready_planned(").unwrap().1
        );
        assert_eq!(fast.matches("if (is_null_texture(t.tex))").count(), 3);
        assert_eq!(
            candidate
                .optimizations
                .iter()
                .filter(|op| op.pass == "prepared_isotropic")
                .count(),
            1
        );
    }
}

#[test]
fn checked_sizes_only_skip_the_empty_level_count_select() {
    const SIZES: &[u8] = include_bytes!("../../fixtures/indexed_draw.filtered_sizes.dxil");
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(SIZES, Some(&rs), &opts);
    for (reuse_texture_slots, mip_extents, prepared_gradients) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
        (true, true, true),
    ] {
        let flags = Passes {
            reuse_texture_slots,
            mip_extents,
            prepared_gradients,
            ..passes()
        };
        let control = translate_with_passes(&req, flags).unwrap();
        let mut output = translate_with_passes(
            &req,
            Passes {
                prepared_sizes: true,
                ..flags
            },
        )
        .unwrap();
        if !(reuse_texture_slots && mip_extents && prepared_gradients) {
            assert_eq!(output, control);
            continue;
        }
        let (before, after) = output.msl.split_once("namespace pf_filtered {").unwrap();
        let (regular, slow) = control.msl.split_once("namespace pf_filtered {").unwrap();
        assert_eq!(before, regular);
        assert!(before.contains("if (empty) return 0u;"));
        assert!(before.contains("if (levels == 0u || levels > 16u) return 13u;"));
        let line = |msl: &str| {
            msl.lines()
                .find(|l| l.contains(".xy = select(uint2(0u), base,"))
                .unwrap()
                .to_owned()
        };
        let guarded = line(slow);
        let (target, _) = guarded.split_once(" = ").unwrap();
        assert_eq!(after, slow.replace(&guarded, &format!("{target} = base;")));
        assert_eq!(
            output
                .optimizations
                .iter()
                .filter(|op| op.pass == "prepared_sizes")
                .count(),
            1
        );
        output
            .optimizations
            .retain(|op| op.pass != "prepared_sizes");
        output.msl = control.msl.clone();
        assert_eq!(output, control);
    }
}

#[test]
fn square_footprints_are_scoped_to_proved_views_and_two_tap_samplers() {
    let rs = dual_sampler_layout();
    let opts = options();
    let request = CompileRequest::new(FILTERS, Some(&rs), &opts);
    for bounded_ellipse in [false, true] {
        let flags = Passes {
            bounded_ellipse,
            shared_ellipse: true,
            ..passes()
        };
        let control = translate_with_passes(&request, flags).unwrap();
        let mut candidate = translate_with_passes(
            &request,
            Passes {
                prepared_squares: true,
                ..flags
            },
        )
        .unwrap();
        if !bounded_ellipse {
            assert_eq!(candidate, control);
            continue;
        }
        let split = "static uint pf_check_filters(";
        let (ordinary, alternate) = candidate.msl.split_once(split).unwrap();
        assert_eq!(ordinary, control.msl.split_once(split).unwrap().0);
        assert!(!ordinary.contains("pf_square"));
        let (check, selected) = alternate.split_once("namespace pf_filtered {").unwrap();
        let at = |token| check.find(token).unwrap();
        assert!(at("if (empty) return 0u;") < at("is_null_texture(t.tex)"));
        assert!(at("is_null_texture(t.tex)") < at("span = t.tex.get_width()"));
        assert!(at("span = t.tex.get_width()") < at("high = max(high, levels)"));
        assert!(check.contains("span < 2u || span > 32768u || span != t.tex.get_height()"));
        assert!(check.contains("(span & (span - 1u)) != 0u"));
        assert!(check.contains("mode != 0xb2u"));
        assert!(selected.contains(" = pf_square_plan("));
        assert_eq!(
            selected.matches(" = pf_square_plan(").count(),
            ordinary.matches(" = pf_plan(").count()
        );
        assert_eq!(selected.matches(" = pf_ready_planned(").count(), 3);
        assert!(selected.contains("pf_isotropic_lod(dx * size, dy * size)"));
        assert!(!selected.contains("pf_matches_plan("));
        assert!(!selected.contains("pf_footprint("));
        assert!(candidate
            .optimizations
            .iter()
            .any(|x| x.pass == "prepared_squares"));
        candidate
            .optimizations
            .retain(|x| x.pass != "prepared_squares");
        candidate.msl = control.msl.clone();
        assert_eq!(candidate, control);
        let disabled = |prepared_squares| {
            translate_with_passes(
                &request,
                Passes {
                    prepared_gradients: false,
                    prepared_squares,
                    ..flags
                },
            )
            .unwrap()
        };
        assert_eq!(disabled(true), disabled(false));
    }
}

#[test]
fn sparse_records_only_change_the_checked_fragment() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(FILTERS, Some(&rs), &opts);
    for predicated in [false, true] {
        let ordinary = Passes {
            share_texture_base: predicated,
            predicated_pages: predicated,
            directory_loads: predicated,
            directory_owner: predicated,
            reuse_texture_slots: false,
            ..passes()
        };
        let sparse = Passes {
            prepared_pages: true,
            ..ordinary
        };
        let control = translate_with_passes(&req, ordinary).unwrap();
        let candidate = translate_with_passes(&req, sparse).unwrap();
        let (base, selected) = candidate.msl.split_once("namespace pf_filtered {").unwrap();
        let (old, before) = control.msl.split_once("namespace pf_filtered {").unwrap();
        assert_eq!(
            old, base,
            "the ordinary entry and selector must be identical"
        );
        assert_eq!(candidate.access, control.access);
        assert_eq!(candidate.fragment_gradients, control.fragment_gradients);
        assert!(candidate
            .optimizations
            .iter()
            .any(|change| change.pass == "prepared_pages"));
        assert!(selected.contains("pages[min(i >> 5, 2u)]"));
        assert!(selected.contains("record = pf_ready_record(page, shift, fits)"));
        assert!(selected.contains("denied = !pf_ready_slot(pf_pages,"));
        assert!(selected.contains("return fits &"));
        assert!(selected.contains("(page.mask & ~page.nulls) >> shift"));
        assert!(selected.contains("slot * (live & uint(allowed))"));
        assert!(!selected.contains("if (!denied) pf_texture_slot"));
        assert!(!selected.contains("pf_dense"));
        assert!(!selected.contains("pf_indirect"));
        for op in [
            "pf_indexed_fault(",
            "discard_fragment()",
            "quad_any(",
            "pf_failed = ",
            "is_null_texture(",
        ] {
            assert_eq!(
                selected.matches(op).count(),
                before.matches(op).count(),
                "{op}"
            );
        }
        let off = |p| Passes {
            prepared_gradients: false,
            ..p
        };
        assert_eq!(
            translate_with_passes(&req, off(sparse)).unwrap(),
            translate_with_passes(&req, off(ordinary)).unwrap()
        );
    }
}

#[test]
fn prepared_reads_preserve_the_ordinary_entry_and_access_contract() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(FILTERS, Some(&rs), &opts);
    for compact in [false, true] {
        let p = Passes {
            srv_bounds: compact,
            ..passes()
        };
        let guarded = translate_with_passes(&req, p).unwrap();
        let prepare = Passes {
            prepared_reads: true,
            ..p
        };
        let checked = translate_with_passes(&req, prepare).unwrap();
        assert_eq!(checked.access, guarded.access);
        assert_eq!(checked.fragment_gradients, guarded.fragment_gradients);
        let (ordinary, rest) = checked
            .msl
            .split_once("static uint pf_check_filters(")
            .unwrap();
        assert_eq!(
            ordinary,
            guarded
                .msl
                .split_once("static uint pf_check_filters(")
                .unwrap()
                .0
        );
        let (proof, selected) = rest.split_once("namespace pf_filtered {").unwrap();
        assert!(checked
            .optimizations
            .iter()
            .any(|x| x.pass == "prepared_reads"));
        assert!(proof.contains("->data == nullptr) return 8u;"));
        assert!(proof.contains("->slots == nullptr) return 8u;"));
        let loop_at = proof.find("for (uint counter").unwrap();
        let range = proof.find("span.data == nullptr").unwrap();
        assert!(range > loop_at && proof[range..].contains("* 1ul + 4ul > uint(span.meta)"));
        assert!(proof.contains("pf_const_load("));
        assert!(selected.contains("p[(base >> 2) + 0ul]"));
        assert!(!selected.contains("pf_const_load("));
        let off = |p| Passes {
            prepared_gradients: false,
            ..p
        };
        assert_eq!(
            translate_with_passes(&req, off(prepare)).unwrap(),
            translate_with_passes(&req, off(p)).unwrap()
        );
    }
}

#[test]
fn one_complete_grid_or_a_checked_decline() {
    use prepared::{Route, VERSION};
    let grid = [17, 2, 3];
    let mut r = Route {
        version: VERSION,
        selected: grid,
        ..Route::default()
    };
    assert_eq!(r.selection(grid), Some(true));
    assert_eq!(r.selection([17, 1, 3]), None);
    r.ordinary = grid;
    assert_eq!(r.selection(grid), None);
    r.reason = 3;
    assert_eq!(r.selection(grid), None);
    r.selected = [0; 3];
    assert_eq!(r.selection(grid), Some(false));
    r.ordinary = [17, 0, 3];
    assert_eq!(r.selection(r.ordinary), None);
    r.reason = 9;
    assert_eq!(r.selection(r.ordinary), Some(false));
    r.reason = u32::MAX;
    r.ordinary = grid;
    assert_eq!(r.selection(grid), None);
    r.reason = 1;
    r.version ^= 1;
    assert_eq!(r.selection(r.ordinary), None);
    assert_eq!(Route::default().selection([0; 3]), None);
    r = Route {
        version: VERSION,
        ..Route::default()
    };
    assert_eq!(r.selection([0; 3]), None);
}

#[test]
fn preparing_a_filter_keeps_the_original_and_all_its_selection_checks() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(FILTERS, Some(&rs), &opts);
    let off = |p| Passes {
        prepared_gradients: false,
        ..p
    };
    for line_blends in [false, true] {
        let p = Passes {
            line_blends,
            ..passes()
        };
        let mut candidate = translate_with_passes(&req, p).unwrap();
        let control = translate_with_passes(&req, off(p)).unwrap();
        let addition = candidate.msl.strip_prefix(&control.msl).unwrap();
        let (check, selected) = addition.split_once("namespace pf_filtered {").unwrap();
        assert!(check.contains("[[host_name(\"paint_pf_filters_v1\")]]"));
        assert!(check.contains("if (uint error = visit("));
        assert!(check.contains("if (!pf_indexed_slot("));
        assert!(check.contains("if (empty) return 0u;"));
        assert!(check.contains("uint(t.meta >> 32) != 0u"));
        assert_eq!(check.matches("pf_last_lod(word, last)").count(), 2);
        assert!(check.contains("mode != 0xa1u"));
        assert!(check.contains("mode != 0xb2u"));
        assert!(check.contains("if (bias > 0.0f)"));
        assert!(check.contains("as_type<float>(0x40000000u) + bias >= last"));
        assert!(!check.contains("pf_indexed_fault("));
        assert!(selected.contains("[[host_name(\"paint_pf_filtered_v1\")]]"));
        assert_eq!(selected.matches(" = pf_ready_shared_level(").count(), 4);
        assert_eq!(selected.matches(" = pf_ready_grad_plane(").count(), 1);
        assert_eq!(selected.matches(" = pf_ready_planned(").count(), 3);
        assert_eq!(selected.matches("if (is_null_texture(t.tex))").count(), 3);
        assert_eq!(selected.contains("return pf_between("), line_blends);
        assert!(selected.contains(": pf_footprint(0xb2000000u"));
        assert!(!selected.contains("pf_grad_other("));
        assert!(!selected.contains("pf_other_level("));
        assert!(!addition.contains("early_fragment_tests"));
        assert!(!addition.contains("pf_hidden_quad("));
        let entry = control
            .msl
            .split_once("fragment PFOutput pf_fragment_main(")
            .unwrap()
            .1;
        for op in [
            "pf_indexed_fault(",
            "discard_fragment()",
            "quad_any(",
            "pf_failed = ",
        ] {
            assert_eq!(
                selected.matches(op).count(),
                entry.matches(op).count(),
                "{op}"
            );
        }
        assert_eq!(
            candidate.optimizations.pop().unwrap().pass,
            "prepared_gradients"
        );
        candidate.msl.truncate(control.msl.len());
        assert_eq!(candidate, control);
    }
    for flags in [
        Passes {
            constant_cbv: false,
            ..passes()
        },
        Passes {
            constant_srvs: false,
            ..passes()
        },
        Passes {
            shared_sample_guards: false,
            ..passes()
        },
        Passes {
            guarded_endpoints: false,
            ..passes()
        },
        Passes {
            shared_line_samples: false,
            ..passes()
        },
        Passes {
            linear_mip_pairs: false,
            ..passes()
        },
        Passes {
            level_endpoints: true,
            ..passes()
        },
        Passes {
            fragment_visibility: true,
            ..passes()
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, flags).unwrap(),
            translate_with_passes(&req, off(flags)).unwrap()
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires offline Metal toolchains for macOS and iPhoneOS"]
fn offline_prepared_entries_share_the_checked_library() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(FILTERS, Some(&rs), &opts);
    let output = translate_with_passes(&req, passes()).unwrap();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::macos(27, 0),
        MetalTarget::ios(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        let bytes = tools.compile(&output.msl).unwrap();
        let exports = crate::formats::metal_exports(&bytes).unwrap();
        assert_eq!(exports.len(), 3);
        assert_eq!(exports.get("paint"), Some(&1));
        assert_eq!(exports.get("paint_pf_filtered_v1"), Some(&1));
        assert_eq!(exports.get("paint_pf_filters_v1"), Some(&2));
        let mut shader = crate::CompiledShader {
            producer: crate::ShaderProducer::NativeDxil,
            native_bindings: Some(crate::native::NativeBindings::Dxil(output.access.clone())),
            metallib: bytes,
            function_name: output.reflection.function_name.clone(),
            stage: ShaderStage::Fragment,
            reflection: output.reflection.clone(),
            key: 1,
        };
        let companion = prepared::companion;
        if cfg!(feature = "experimental-prepared-gradients") {
            let names = companion(&shader).unwrap().unwrap();
            assert_eq!(names.check, "paint_pf_filters_v1");
            assert_eq!(names.fragment, "paint_pf_filtered_v1");
            let crate::StageInfo::LinkedFragment { discards, .. } = &mut shader.reflection.info
            else {
                panic!()
            };
            *discards = true;
            assert!(companion(&shader).is_err());
            shader.reflection = output.reflection.clone();
            shader.reflection.function_name.push('_');
            assert!(companion(&shader).is_err());
            shader.reflection = output.reflection.clone();
            let Some(crate::native::NativeBindings::Dxil(rows)) = &mut shader.native_bindings
            else {
                unreachable!()
            };
            rows[0].write = true;
            assert!(companion(&shader).is_err());
            shader.native_bindings =
                Some(crate::native::NativeBindings::Dxil(output.access.clone()));
            shader.metallib.truncate(32);
            assert!(companion(&shader).is_err());
        } else {
            assert_eq!(companion(&shader).unwrap(), None);
        }
    }
}
