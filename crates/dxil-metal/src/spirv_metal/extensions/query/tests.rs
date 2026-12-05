use super::*;
use crate::spirv_metal::*;
use fixture::{bytes, module, Input};

mod fixture;
#[cfg(all(target_os = "macos", feature = "metal"))]
mod gpu;

fn translate_words(bytes: &[u8], opts: &ShaderOptions) -> Result<ShaderTranslation, Error> {
    prepare(ShaderSource::Spirv(bytes), opts)?
        .emit_vulkan(&opts.bindings, MslCompileOptions::default())
}

fn contract(t: &ShaderTranslation) -> Requirements {
    Requirements::from_reflection(&t.translation().reflection).unwrap()
}

#[test]
fn cached_contract_rejects_abi_or_binding_drift() {
    let b = bytes(&module(Input::Descriptor, false));
    let t = translate_words(&b, &ShaderOptions::default()).unwrap();
    let mut reflection = t.translation().reflection.clone();
    let original: serde_json::Value = serde_json::from_str(&reflection.json).unwrap();
    let contract = contract(&t);
    let index = original["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .position(|b| b["set"] == 4)
        .unwrap();
    let bad = |j: serde_json::Value, r: &mut crate::ShaderReflection| {
        r.json = j.to_string();
        assert!(Requirements::from_reflection(r).is_err());
    };
    for (key, value) in [
        ("index", 99.into()),
        ("set", 1.into()),
        ("alignment", 8.into()),
        ("min_bytes", 16.into()),
        ("write", true.into()),
        ("metal", "texture".into()),
    ] {
        let mut j = original.clone();
        j["bindings"][index][key] = value;
        bad(j, &mut reflection);
    }
    let mut j = original.clone();
    let mut duplicate = contract;
    duplicate.descriptors.extend_from_within(..);
    j["requirements"][REQUIREMENT] = serde_json::to_string(&duplicate).unwrap().into();
    bad(j, &mut reflection);
    let mut j = original;
    j["requirements"][REQUIREMENT] = serde_json::Value::Null;
    bad(j, &mut reflection);
    assert!(scene_bytes(usize::MAX).is_err());
}

#[test]
fn descriptor_identity_and_side_effecting_calls_survive_import() {
    let words = module(Input::Descriptor, false);
    let le = bytes(&words);
    let be = words
        .iter()
        .flat_map(|w| w.to_be_bytes())
        .collect::<Vec<_>>();
    let mut opts = ShaderOptions::default();
    let t = translate_words(&le, &opts).unwrap();
    assert!(prepare(ShaderSource::Spirv(&le), &opts)
        .unwrap()
        .has_extensions());
    assert_eq!(
        t.spirv_capabilities(),
        &[spirv::Capability::RayQueryKHR as u32]
    );
    assert_eq!(optimize_spirv(&le).unwrap().bytes, le);
    let swapped = translate_words(&be, &opts).unwrap();
    assert_eq!(t.requirements(), swapped.requirements());
    assert_eq!(t.translation().msl_source, swapped.translation().msl_source);
    let src = &t.translation().msl_source;
    assert!(
        src.contains(".proceed();")
            && src.contains(".initialize(")
            && src.contains("return r.status(q);")
    );
    assert!(src.contains("pfvkq::PFIntersectionQuery pfvkqV32xTraversal;"));
    opts.bindings.slots.insert((4, 7), MetalSlot::Buffer(13));
    let remapped = translate_words(&le, &opts).unwrap();
    assert_ne!(t.request_key(), remapped.request_key());
    assert_eq!(
        contract(&remapped),
        Requirements {
            descriptors: vec![Descriptor {
                set: 4,
                binding: 7,
                buffer: 13
            }],
            device_addresses: false,
            reads_sbt_offset: false,
            ray_tracing_from_render: false,
            layout: Layout::StaticTlas
        }
    );
    opts.bindings.slots.insert((3, 2), MetalSlot::Buffer(13));
    assert!(translate_words(&le, &opts).is_err());
    opts.bindings.slots.insert((4, 7), MetalSlot::Texture(4));
    assert!(translate_words(&le, &opts).is_err());
}

#[test]
fn private_storage_and_unsigned_address_forms() {
    for input in [Input::Pair, Input::Long] {
        let b = bytes(&module(input, true));
        let t = translate_words(&b, &ShaderOptions::default()).unwrap();
        let r = contract(&t);
        assert!(r.descriptors.is_empty() && r.device_addresses);
        assert_eq!(t.bindings().resources.len(), 1);
        assert!(t.translation().msl_source.contains("as_type<ulong>"));
    }
}

fn edit(w: &mut Vec<u32>, op: Op, operands: &[u32]) {
    let (at, n) = instructions(w)
        .find(|(_, o, _)| *o == Some(op))
        .map(|(a, _, v)| (a, v.len()))
        .unwrap();
    let mut new = vec![];
    import::put(&mut new, op, operands);
    w.splice(at..at + n, new);
}

#[test]
fn rejects_bad_operands_before_emitting() {
    use Op::*;
    for (op, operands) in [
        (RayQueryInitializeKHR, &[32, 34, 10, 11, 14, 12, 15][..]), // missing max
        (RayQueryInitializeKHR, &[32, 34, 10, 11, 12, 12, 15, 16]), // scalar origin
        (RayQueryInitializeKHR, &[32, 34, 12, 11, 14, 12, 15, 16]), // float flags
        (RayQueryInitializeKHR, &[32, 34, 10, 12, 14, 12, 15, 16]), // float mask
        (RayQueryInitializeKHR, &[32, 23, 10, 11, 14, 12, 15, 16]), // wrong descriptor
        (RayQueryProceedKHR, &[3, 43, 41]),                         // integer result
        (RayQueryProceedKHR, &[2, 43, 23]),                         // SSBO as query
        (RayQueryGetIntersectionTypeKHR, &[3, 44, 41, 11]),         // invalid selector 255
        (RayQueryGetIntersectionTypeKHR, &[3, 44, 41, 12]),         // float selector
        (RayQueryGetIntersectionTypeKHR, &[3, 44, 41, 43]),         // dynamic selector
        (RayQueryGetIntersectionTypeKHR, &[3, 44, 41, 10, 10]),
        (Load, &[7, 34, 24, 1]), // volatile descriptor
        (Load, &[6, 34, 32]),    // copying a query
        (Store, &[32, 32]),
        (TypeRayQueryKHR, &[6, 1]),
        (Extension, &import::literal("SPV_KHR_ray_querx")),
    ] {
        let mut w = module(Input::Descriptor, false);
        edit(&mut w, op, operands);
        assert!(
            translate_words(&bytes(&w), &ShaderOptions::default()).is_err(),
            "{op:?} {operands:?}"
        );
    }
    let mut w = module(Input::Pair, false);
    edit(&mut w, ConvertUToAccelerationStructureKHR, &[7, 34, 10]); // uint instead of uint2
    assert!(translate_words(&bytes(&w), &ShaderOptions::default()).is_err());
    let mut w = module(Input::Descriptor, false);
    let at = instructions(&w)
        .find(|(_, op, v)| *op == Some(Decorate) && v[1] == 24)
        .unwrap()
        .0;
    w.drain(at..at + 4);
    let e = translate_words(&bytes(&w), &ShaderOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("needs set and binding"), "{e}");
}

#[test]
fn rejects_namespace_aliases_bad_limits_and_denied_capabilities() {
    let w = module(Input::Descriptor, false);
    let b = bytes(&w);
    let mut options = ShaderOptions::default();
    let mut msl = MslCompileOptions::default();
    msl.naga_lang_version = (2, 3);
    let p = prepare(ShaderSource::Spirv(&b), &options).unwrap();
    assert!(p.emit_vulkan(&options.bindings, msl).is_err());
    options.capabilities.remove(ShaderCapabilities::RAY_QUERY);
    assert!(translate_words(&b, &options).is_err());

    let mut alias = w.clone();
    let at = instructions(&alias)
        .find(|(_, op, _)| *op == Some(Op::Decorate))
        .unwrap()
        .0;
    let mut name = Vec::new();
    import::put(
        &mut name,
        Op::Name,
        &[&[30][..], &import::literal("pf.vk_qState")].concat(),
    );
    alias.splice(at..at, name);
    let e = translate_words(&bytes(&alias), &ShaderOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("reserved"), "{e}");
    let mut full = w;
    full[3] = MAX_ID_BOUND;
    let e = translate_words(&bytes(&full), &ShaderOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("exhausted"), "{e}");
}

#[test]
fn indirect_descriptor_and_header_are_checked_before_writing() {
    let i = Instance {
        transform: [[2., 0., 0., 1.], [0., 3., 0., 2.], [0., 0., 4., 3.]],
        custom_index: 0xabcdef,
        mask: 0x82,
        flags: 6,
        sbt_offset: 0x123456,
        blas_resource_id: 0x11223344_55667788,
    };
    let words = i.metal_descriptor().unwrap().map(u32::from_le);
    assert_eq!(
        words[..12],
        [2., 0., 0., 0., 3., 0., 0., 0., 4., 1., 2., 3.].map(f32::to_bits)
    );
    assert_eq!(words[12..], [6, 0x82, 0, 0xabcdef, 0x55667788, 0x11223344]);
    let mut data = [0xee; 76];
    let id = 0x11223344_99999999u64;
    let address = 0x12345678_00000040u64;
    for bad in [
        Instance { flags: 12, ..i },
        Instance { flags: 16, ..i },
        Instance {
            custom_index: 1 << 24,
            ..i
        },
        Instance {
            sbt_offset: 1 << 24,
            ..i
        },
        Instance {
            blas_resource_id: 0,
            ..i
        },
        Instance {
            transform: [[f32::NAN; 4]; 3],
            ..i
        },
    ] {
        assert!(bad.metal_descriptor().is_err());
        assert!(encode_header(&mut data, address, id, &[i, bad]).is_err());
    }
    for a in [0, address + 4, u64::MAX - 15] {
        assert!(encode_header(&mut data, a, id, &[i]).is_err());
    }
    assert!(encode_header(&mut data, address, 0, &[i]).is_err());
    assert!(encode_header(&mut data[..67], address, id, &[i]).is_err());
    assert_eq!(data, [0xee; 76]);
    encode_header(
        &mut data,
        address,
        id,
        &[
            i,
            Instance {
                sbt_offset: 42,
                ..i
            },
        ],
    )
    .unwrap();
    assert_eq!(data[..8], id.to_le_bytes());
    assert_eq!(data[8..16], (address + 64).to_le_bytes());
    assert_eq!(data[16..64], [0; 48]);
    assert_eq!(data[64..68], 0x123456u32.to_le_bytes());
    assert_eq!(data[68..72], 42u32.to_le_bytes());
    assert_eq!(data[72..], [0xee; 4]);
}

#[test]
fn indexed_queries_keep_distinct_local_traversals() {
    for private in [true, false] {
        let t = translate_words(
            &bytes(&fixture::indexed(private)),
            &ShaderOptions::default(),
        )
        .unwrap();
        let src = &t.translation().msl_source;
        assert!(src.contains("pfvkq::PFIntersectionQuery pfvkqV32xTraversal[2];"));
        assert!(src.contains("inner[pfvkqI].query = &pfvkqV32xTraversal[pfvkqI]"));
    }
}

fn specialized_selector() -> Vec<u8> {
    let mut w = module(Input::Descriptor, false);
    // Exercise the implicit RayQueryKHR and Shader declarations.
    edit(
        &mut w,
        Op::Capability,
        &[spirv::Capability::RayTraversalPrimitiveCullingKHR as u32],
    );
    let at = instructions(&w)
        .find(|(_, op, _)| *op == Some(Op::TypeStruct))
        .unwrap()
        .0;
    let mut c = vec![];
    import::put(&mut c, Op::SpecConstant, &[3, 45, 1]);
    w.splice(at..at, c);
    let at = instructions(&w)
        .find(|(_, op, _)| *op == Some(Op::Decorate))
        .unwrap()
        .0;
    let mut d = vec![];
    import::put(
        &mut d,
        Op::Decorate,
        &[45, spirv::Decoration::SpecId as u32, 17],
    );
    w.splice(at..at, d);
    edit(&mut w, Op::RayQueryGetIntersectionTypeKHR, &[3, 44, 41, 45]);
    bytes(&w)
}

#[test]
fn selector_is_specialized_before_choosing_the_getter() {
    let b = specialized_selector();
    let mut opts = ShaderOptions::default();
    let t = translate_words(&b, &opts).unwrap();
    assert_eq!(
        t.spirv_capabilities(),
        &[spirv::Capability::RayTraversalPrimitiveCullingKHR as u32]
    );
    assert!(t.translation().msl_source.contains("return r.status(q);"));
    // Inspect only. This fixture's force-opaque hit does not expose a triangle
    // candidate, so executing the alternate getter would have no oracle.
    opts.constants.insert("17".into(), 0.);
    let alt = translate_words(&b, &opts).unwrap();
    assert!(alt
        .translation()
        .msl_source
        .contains("return uint(r.boxes);"));
    assert_ne!(t.request_key(), alt.request_key());
    opts.constants.insert("17".into(), 2.);
    assert!(translate_words(&b, &opts).is_err());
}
