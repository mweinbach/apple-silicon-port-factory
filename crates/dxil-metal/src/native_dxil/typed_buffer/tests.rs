use super::*;
use crate::{native_dxil, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc};

const WIDTH: &[u8] = include_bytes!("../fixtures/typed_width.dxil");

#[test]
fn width_uses_table_and_checks_the_descriptor_abi() {
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(WIDTH).unwrap());
    let opts = CompileOptions::default();
    let t = native_dxil::translate(&CompileRequest::new(WIDTH, Some(&root), &opts)).unwrap();
    let srv = &t.access[0];
    let uav = &t.access[1];
    assert_eq!(srv.kind, ResourceKind::TypedBuffer { component: 5 });
    assert!(srv.read && uav.read && !uav.write && !uav.texel_load);
    assert_eq!(t.msl.matches("= pf_tb::width(").count(), 2);
    assert!(!t.msl.contains("pf_cube_spatial"));
    assert!(!t.msl.contains("pf_filter_lod"));
    srv.check_descriptor(&DescriptorTableEntry::NULL).unwrap();
    let mut d = DescriptorTableEntry {
        gpu_va: 0x1000,
        texture_view_id: 123,
        metadata: buffer_metadata(64, 3, true),
    };
    srv.check_descriptor(&d).unwrap();
    let mut wrong = srv.clone();
    wrong.write = true;
    assert!(wrong.check_descriptor(&d).is_err());
    wrong.write = false;
    wrong.comparison = true;
    assert!(wrong.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_mapped_with_prefix(64, R8Uint, 3);
    srv.check_descriptor(&d).unwrap();
    assert!(uav.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_mapped(64, R8Uint);
    assert_eq!(
        d.metadata,
        buffer_metadata(64, 0, true) | ((R8Uint as u64) << 48)
    );
    assert_eq!((d.metadata >> SW_FORMAT_OFFSET) & SW_FORMAT_MASK, 0);
    srv.check_descriptor(&d).unwrap();
    assert!(uav.check_descriptor(&d).is_err());
    d.metadata |= 1 << 54;
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_mapped(64, R8Sint);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_mapped(63, R32Uint);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_mapped(64, R32Uint);
    d.gpu_va += 1;
    assert!(srv.check_descriptor(&d).is_err());
    d.gpu_va -= 1;
    // A 2^28-element RGBA32 native texture has a saturated auxiliary
    // byte count. Its actual width comes from the texture.
    d.metadata = buffer_metadata_mapped(1 << 32, R32G32B32A32Uint);
    assert_eq!(d.metadata as u32, u32::MAX);
    srv.check_descriptor(&d).unwrap();
    d.metadata = buffer_metadata(64, 0, false);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_sw(36, R32G32B32Uint, DEFAULT_SWIZZLE);
    assert!(srv.check_descriptor(&d).is_err());
    d.texture_view_id = 0;
    assert!(uav.check_descriptor(&d).is_err()); // RGB32 is read-only.
    d.metadata = buffer_metadata_sw(36, R32Uint, DEFAULT_SWIZZLE);
    uav.check_descriptor(&d).unwrap();
    d.metadata = buffer_metadata_sw(36, R32G32B32Uint, 0);
    srv.check_descriptor(&d).unwrap(); // All R is a real swizzle.
    assert!(uav.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_sw(36, R32G32B32Sint, DEFAULT_SWIZZLE);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_sw(36, R32G32B32Uint, 6);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_sw(36, R32G32B32Uint, DEFAULT_SWIZZLE) | (63 << SW_FORMAT_OFFSET);
    assert!(srv.check_descriptor(&d).is_err());
    d.metadata = buffer_metadata_sw(u32::MAX.into(), R32G32B32Uint, DEFAULT_SWIZZLE);
    assert!(srv
        .check_descriptor(&d)
        .unwrap_err()
        .to_string()
        .contains("saturated"));
    d.metadata = buffer_metadata_sw(u32::MAX.into(), R8Uint, DEFAULT_SWIZZLE);
    srv.check_descriptor(&d).unwrap();
    d.gpu_va = u64::MAX;
    assert!(srv.check_descriptor(&d).is_err());
}

#[test]
fn tags_match_the_buffer_formats() {
    let mut tags = vec![];
    for dxgi in 0..=255 {
        if let Some((f, bytes)) = SwTypedFormat::from_dxgi(dxgi) {
            assert_eq!(bytes, f.bpe());
            if !matches!(f, A8Unorm | R8G8B8A8UnormSrgb | B8G8R8A8UnormSrgb) {
                tags.push(f as u8);
            }
        }
    }
    tags.sort();
    let mut emitted = formats().map(|(f, _)| f as u8).collect::<Vec<_>>();
    emitted.sort();
    assert_eq!(emitted, tags);
}

const TRANSFERS: &[(&[u8], u32)] = &[
    (include_bytes!("../fixtures/typed_uint.dxil"), 5),
    (include_bytes!("../fixtures/typed_sint.dxil"), 4),
    (include_bytes!("../fixtures/typed_float.dxil"), 9),
    (include_bytes!("../fixtures/typed_snorm.dxil"), 13),
    (include_bytes!("../fixtures/typed_unorm.dxil"), 14),
];

const ATOMICS: &[(&[u8], u32)] = &[
    (include_bytes!("../fixtures/typed_atomic_uint.dxil"), 5),
    (include_bytes!("../fixtures/typed_atomic_sint.dxil"), 4),
    (include_bytes!("../fixtures/typed_compact.dxil"), 5),
];

#[test]
fn interlocked_requires_proven_word_views() {
    for &(bytes, component) in ATOMICS {
        let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
        let opts = CompileOptions::default();
        let t = native_dxil::translate(&CompileRequest::new(bytes, Some(&rs), &opts)).unwrap();
        let a = t.access.iter().find(|a| a.space == 1).unwrap();
        assert_eq!(a.kind, ResourceKind::TypedBuffer { component });
        assert!(a.atomic && a.read && a.write);
        assert!(!a.needs_texture_read_write(&t.access));
        assert!(t.msl.contains("atomic_fetch_add_explicit(cell"));
        assert!(!t.msl.contains("pf_tb::store("));
        a.check_descriptor(&DescriptorTableEntry::NULL).unwrap();
        let signed = component == 4;
        let fmt = if signed { R32Sint } else { R32Uint };
        let other = if signed { R32Uint } else { R32Sint };
        let mut d = DescriptorTableEntry {
            gpu_va: 0x1004,
            texture_view_id: 7,
            metadata: buffer_metadata_word_uav(64, signed),
        };
        assert_eq!(d.metadata, buffer_metadata_mapped(64, fmt) | (1 << 54));
        a.check_descriptor(&d).unwrap();
        assert!(a.uses_atomic_buffer_words(&t.access, Some(&d)));
        assert!(!a.uses_atomic_buffer_words(&t.access, Some(&DescriptorTableEntry::NULL)));
        let mut alias = a.clone();
        alias.atomic = false;
        assert!(alias.uses_atomic_buffer_words(&t.access, Some(&d)));
        assert!(!alias.uses_atomic_buffer_words(std::slice::from_ref(&alias), Some(&d)));
        alias.class = Class::Srv;
        assert!(!alias.uses_atomic_buffer_words(&t.access, Some(&d)));
        alias.kind = ResourceKind::Raw;
        assert!(alias.uses_atomic_buffer_words(&t.access, None));
        alias.kind = ResourceKind::Structured { stride: 4 };
        assert!(alias.uses_atomic_buffer_words(&t.access, None));
        d.gpu_va += 1;
        assert!(a.check_descriptor(&d).is_err());
        d.gpu_va -= 1;
        d.metadata = buffer_metadata_word_uav_with_prefix(64, signed, 3);
        a.check_descriptor(&d).unwrap();
        assert!(a.uses_atomic_buffer_words(&t.access, Some(&d)));
        for meta in [
            buffer_metadata(64, 0, true),    // Legacy opaque native format.
            buffer_metadata_mapped(64, fmt), // SRV.
            buffer_metadata_word_uav(64, !signed),
            buffer_metadata_word_uav(63, signed),
            buffer_metadata_word_uav(64, signed) | (1 << 55),
            buffer_metadata_sw(64, fmt, DEFAULT_SWIZZLE),
        ] {
            d.metadata = meta;
            assert!(a.check_descriptor(&d).unwrap_err().is_unsupported());
        }
        d.texture_view_id = 0;
        a.check_descriptor(&d).unwrap();
        assert!(a.uses_atomic_buffer_words(&t.access, Some(&d)));
        for meta in [
            buffer_metadata_sw(64, other, DEFAULT_SWIZZLE),
            buffer_metadata_sw(64, R8G8B8A8Uint, DEFAULT_SWIZZLE),
            buffer_metadata_sw(64, fmt, 0),
            buffer_metadata_sw(64, fmt, DEFAULT_SWIZZLE) | (1 << 32),
            buffer_metadata_word_uav(64, signed),
            buffer_metadata_word_uav_with_prefix(64, signed, 1),
        ] {
            d.metadata = meta;
            assert!(a.check_descriptor(&d).is_err());
            assert!(!a.uses_atomic_buffer_words(&t.access, Some(&d)));
        }
    }
}

#[test]
fn typed_extrema_require_matching_signedness() {
    for (bytes, wrong_op) in [(ATOMICS[0].0, 4), (ATOMICS[1].0, 6)] {
        let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
        let mut ir = import(bytes);
        let id = ir
            .values
            .iter()
            .enumerate()
            .find(|(id, v)| v.ty == UINT && ir.uint(*id) == Ok(wrong_op))
            .unwrap()
            .0;
        let op = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 78, .. }))
            .unwrap();
        op.args[1] = id;
        let Err(native_dxil::Error::Unsupported(msg)) = native_dxil::verify::check(&ir, Some(&rs))
        else {
            panic!("expected unsupported signedness");
        };
        assert!(
            msg.contains("min/max signedness") && msg.contains("block "),
            "{msg}"
        );
    }
}

#[test]
fn interlocked_rejects_extra_coordinates() {
    let bytes = ATOMICS[0].0;
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let mut ir = import(bytes);
    let op = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 78, .. }))
        .unwrap();
    op.args[3] = op.args[2];
    let Err(native_dxil::Error::Invalid(msg)) = native_dxil::verify::check(&ir, Some(&rs)) else {
        panic!("expected invalid atomic coordinate");
    };
    assert!(
        msg.contains("atomic coordinates") && msg.contains("block "),
        "{msg}"
    );
}

fn import(bytes: &[u8]) -> Shader {
    use crate::{
        bitcode, dxbc,
        native_dxil::{decode, stream},
    };
    let c = dxbc::Container::parse(bytes).unwrap();
    let bits = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn both_handle_encodings_record_distinct_read_and_write_effects() {
    for &(bytes, component) in TRANSFERS {
        let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
        let plan = native_dxil::verify::check(&import(bytes), Some(&root)).unwrap();
        let (src, dst) = (&plan.access[0], &plan.access[1]);
        assert_eq!(src.kind, ResourceKind::TypedBuffer { component });
        assert_eq!(dst.kind, src.kind);
        assert!(src.read && src.texel_load && !src.write);
        assert!(dst.read && dst.texel_load && dst.write);
        let opts = CompileOptions::default();
        let t = native_dxil::translate(&CompileRequest::new(bytes, Some(&root), &opts)).unwrap();
        assert_eq!(t.msl.matches("pf_tb::load(").count(), 2);
        assert_eq!(t.msl.matches("pf_tb::store(").count(), 1);
        assert!(dst.needs_texture_read_write(&plan.access));
        assert!(t
            .msl
            .lines()
            .any(|l| l.contains("pf_tb::store(") && l.contains("access::read_write")));
        assert!(!t.reflection.needs_function_constants);
    }
}

#[test]
fn store_only_needs_no_typed_load_even_with_dimensions() {
    let bytes = include_bytes!("../fixtures/typed_store_uint.dxil");
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let opts = CompileOptions::default();
    let t = native_dxil::translate(&CompileRequest::new(bytes, Some(&root), &opts)).unwrap();
    let writer = t.access.iter().find(|a| a.space == 1 && a.write).unwrap();
    assert!(writer.read && !writer.texel_load);
    assert!(!writer.needs_texture_read_write(&t.access));
    assert!(t
        .msl
        .lines()
        .any(|l| l.contains("pf_tb::store(") && l.contains("access::write>")));

    let mut alias = writer.clone();
    alias.write = false;
    alias.texel_load = true;
    let stage = [writer.clone(), alias.clone()];
    assert!(writer.needs_texture_read_write(&stage));
    assert!(alias.needs_texture_read_write(&stage));
    alias.atomic = true;
    alias.write = true;
    assert!(!writer.needs_texture_read_write(&[writer.clone(), alias.clone()]));

    // Under compat, distinct singleton non-coherent UAV registers do not force
    // a write-only typed buffer into access::read_write; strict, same-register,
    // unbounded arrays, and globally coherent handles still require it.
    alias.atomic = false;
    alias.write = false;
    alias.texel_load = true;
    alias.register = writer.register + 1;
    let distinct = [writer.clone(), alias.clone()];
    assert!(writer.needs_texture_read_write_for(&distinct, false));
    assert!(!writer.needs_texture_read_write_for(&distinct, true));
    let mut same_reg = alias.clone();
    same_reg.register = writer.register;
    assert!(writer.needs_texture_read_write_for(&[writer.clone(), same_reg], true));
    let mut arr = alias.clone();
    arr.count = None;
    assert!(writer.needs_texture_read_write_for(&[writer.clone(), arr], true));
    let mut coh = alias;
    coh.globally_coherent = true;
    assert!(writer.needs_texture_read_write_for(&[writer.clone(), coh], true));
}

#[test]
fn compat_typed_buffer_drops_terminal_fence_and_marks_slow_helpers_cold() {
    let opts = CompileOptions::default();
    // TRANSFERS write dst[i] and then read dst[i] back, so compat must keep the
    // texture-buffer fence while still marking cold fallback helpers and inlining stride.
    for &(bytes, _) in TRANSFERS {
        let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
        let t = native_dxil::translate_with_profile(
            &CompileRequest::new(bytes, Some(&root), &opts),
            native_dxil::Profile::Compat,
            false,
        )
        .unwrap();
        assert!(t.msl.contains("noinline, cold"));
        assert!(t.msl.contains("__attribute__((always_inline)) inline uint stride("));
        assert!(t.msl.contains("constexpr uint sw_hi(uint f)"));
        assert!(t.msl.contains("unpack_unorm4x8_to_float("));
        assert!(t.msl.contains("unpack_unorm10a2_to_float("));
        assert!(t.msl.contains("format_hi(hi)"));
        assert!(t.msl.contains("prefix_hi(hi)"));
        assert!(t.msl.contains("load_sw_fast("));
        assert!(t.msl.contains("load_sw_inline("));
        assert!(t.msl.contains("store_sw_fast("));
        assert!(t.msl.contains("store_sw_inline("));
        assert!(t.msl.contains("0x15555555u"));
        assert!(!t.msl.contains("[ulong(index)]"));
        assert!(
            t.msl.lines().any(|l| l.contains("pf_tb::store(") && !l.trim_end().ends_with(", false);")),
            "expected non-terminal read-after-write typed-buffer store to keep fence:\n{}",
            t.msl
        );
    }
    // STORE_ONLY fixtures emit access::write without a read_write fence.
    for bytes in [
        include_bytes!("../fixtures/typed_store_uint.dxil").as_slice(),
        include_bytes!("../fixtures/typed_store_float.dxil").as_slice(),
    ] {
        let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
        let t = native_dxil::translate_with_profile(
            &CompileRequest::new(bytes, Some(&root), &opts),
            native_dxil::Profile::Compat,
            false,
        )
        .unwrap();
        assert!(t.msl.lines().any(|l| l.contains("pf_tb::Slot<") && l.contains("access::write")));
        assert!(!t.msl.lines().any(|l| l.contains("pf_tb::Slot<") && l.contains("access::read_write")));
    }
    // When a read_write typed buffer's UAV load precedes its store (so the store
    // is terminal), terminal_texture_writes omits the per-thread fence in compat.
    let bytes = TRANSFERS[0].0;
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let mut ir = import(bytes);
    let block = &mut ir.blocks[2].code;
    let store_pos = block
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 69, .. }))
        .unwrap();
    let uav_handle = block[store_pos].args[0];
    let load_pos = block
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 68, .. }) && i.args[0] == uav_handle)
        .unwrap();
    let uav_load = block.remove(load_pos);
    let store_loc = block[store_pos].loc;
    block.insert(store_pos, uav_load);
    let mut plan = native_dxil::verify::check(&ir, Some(&root)).unwrap();
    plan.compat = true;
    plan.function_constants = true;
    let passes = native_dxil::optimize::Passes::compat(false);
    native_dxil::optimize::run(&mut ir, Some(&root), &mut plan, passes).unwrap();
    assert!(
        plan.terminal_texture_writes.contains(&store_loc),
        "expected terminal typed-buffer store at {store_loc} to be recorded"
    );
    // Verify the upper-word fast-path tag constants match buffer_metadata/buffer_metadata_sw.
    let expected_native_hi = (buffer_metadata(0, 0, true) >> 32) as u32;
    assert_eq!(expected_native_hi, 1u32 << (TYPED_BUFFER_OFFSET - 32));
    for fmt in [
        R32Uint,
        R16Uint,
        R32G32B32Uint,
        R32Sint,
        R16Sint,
        R32G32B32Sint,
        R32Float,
        R32G32B32Float,
        R8G8B8A8Unorm,
        R10G10B10A2Unorm,
    ] {
        let sw_hi = ((fmt as u32) << (SW_FORMAT_OFFSET - 32))
            | (DEFAULT_SWIZZLE << (SWIZZLE_OFFSET - 32))
            | (1u32 << (TYPED_BUFFER_OFFSET - 32));
        assert_eq!(
            sw_hi,
            (buffer_metadata_sw(128, fmt, DEFAULT_SWIZZLE) >> 32) as u32,
            "sw_hi mismatch for {fmt:?}"
        );
        assert_ne!(sw_hi, expected_native_hi);
        // Non-identity swizzle must not collide with sw_hi.
        assert_ne!(sw_hi, (buffer_metadata_sw(128, fmt, 0) >> 32) as u32);
    }
    // Strict profile keeps compat=false on pf_tb::load/store call sites.
    let strict = native_dxil::translate(&CompileRequest::new(bytes, Some(&root), &opts)).unwrap();
    assert!(!strict.msl.contains(", true);"));
}

#[test]
fn unsupported_residency_and_root_addresses_are_diagnostic() {
    use crate::{RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind};
    let bytes = include_bytes!("../fixtures/typed_residency.dxil");
    let opts = CompileOptions::default();
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let err = native_dxil::translate(&CompileRequest::new(bytes, Some(&root), &opts)).unwrap_err();
    assert!(err.is_unsupported(), "{err}");
    let mut desc = RootSignatureDesc::covering_dxil(WIDTH).unwrap();
    desc.parameters.insert(
        0,
        RootParameter {
            kind: RootParameterKind::Descriptor(
                RootDescriptorKind::Srv,
                RootDescriptor {
                    shader_register: 3,
                    register_space: 1,
                    flags: 0,
                },
            ),
            visibility: 0,
        },
    );
    let root = RootSignature::new_deferred(desc);
    let err = native_dxil::translate(&CompileRequest::new(WIDTH, Some(&root), &opts)).unwrap_err();
    assert!(
        err.to_string()
            .contains("typed buffer requires a descriptor table"),
        "{err}"
    );
}

#[test]
fn reject_inconsistent_signedness_and_view_mapping() {
    let bytes = TRANSFERS[1].0;
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let mut ir = import(bytes);
    ir.resources[0].kind = ResourceKind::TypedBuffer { component: 5 };
    let Err(native_dxil::Error::Invalid(msg)) = native_dxil::verify::check(&ir, Some(&root)) else {
        panic!("expected annotation mismatch");
    };
    assert!(
        msg.contains("annotation") && msg.contains("block "),
        "{msg}"
    );
    let mut d = DescriptorTableEntry::buffer(
        0x2000,
        buffer_metadata_sw(32, R8G8B8A8UnormSrgb, DEFAULT_SWIZZLE),
    );
    assert!(check_descriptor(Class::Srv, 9, &d).is_err());
    assert!(check_descriptor(Class::Uav, 9, &d).is_err());
    d.metadata = buffer_metadata_sw(32, R16Snorm, DEFAULT_SWIZZLE);
    check_descriptor(Class::Uav, 13, &d).unwrap();
    assert!(check_descriptor(Class::Uav, 14, &d).is_err());
    d.gpu_va += 1;
    assert!(check_descriptor(Class::Uav, 13, &d).is_err());
}

#[test]
fn invalid_uses_fail_before_codegen() {
    let bytes = TRANSFERS[0].0;
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    let reject = |ir: &Shader, reason: &str| {
        let Err(native_dxil::Error::Invalid(msg)) = native_dxil::verify::check(ir, Some(&root))
        else {
            panic!("expected invalid {reason}")
        };
        assert!(msg.contains(reason) && msg.contains("block "), "{msg}");
    };
    let mut ir = import(bytes);
    let narrow = ir
        .values
        .iter()
        .enumerate()
        .find(|(id, v)| v.ty == BYTE && ir.uint(*id) == Ok(3))
        .unwrap()
        .0;
    let store = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 69, .. }))
        .unwrap();
    store.args[7] = narrow;
    reject(&ir, "all four lanes");
    let mut ir = import(bytes);
    let load = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 68, .. }))
        .unwrap();
    load.args[2] = load.args[1];
    reject(&ir, "without a byte offset");
    let mut ir = import(bytes);
    ir.resources[0].kind = ResourceKind::TypedBuffer { component: 9 };
    reject(&ir, "overload");
    let mut ir = import(bytes);
    let width = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 72, .. }))
        .unwrap()
        .result
        .unwrap();
    let extract = ir.blocks[0]
        .code
        .iter_mut()
        .find(|i| matches!(i.op, Op::Extract(0)) && i.args[0] == width)
        .unwrap();
    extract.op = Op::Extract(1);
    reject(&ir, "unavailable resource lane");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal tools, macOS and iOS SDKs"]
fn compile_typed_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        let other: &[&[u8]] = &[
            include_bytes!("../fixtures/typed_store_uint.dxil"),
            include_bytes!("../fixtures/typed_store_sint.dxil"),
            include_bytes!("../fixtures/typed_store_float.dxil"),
            include_bytes!("../fixtures/typed_indexed.dxil"),
        ];
        for bytes in std::iter::once(WIDTH)
            .chain(TRANSFERS.iter().chain(ATOMICS).map(|&(bytes, _)| bytes))
            .chain(other.iter().copied())
        {
            let root =
                RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
            for profile in [native_dxil::Profile::Strict, native_dxil::Profile::Compat] {
                let t = native_dxil::translate_with_profile(
                    &CompileRequest::new(bytes, Some(&root), &opts),
                    profile,
                    false,
                )
                .unwrap();
                tools.compile(&t.msl).unwrap();
            }
        }
    }
}
