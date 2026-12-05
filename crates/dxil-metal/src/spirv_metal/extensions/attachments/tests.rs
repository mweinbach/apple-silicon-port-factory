//! Authored original SPIR-V. The helper returns all four lanes to exercise
//! depth component substitution. Its MS variant computes a different sample
//! number per pixel from an existing FragCoord, independent of sample shading.

use std::process::Command;

use spirv::{
    BuiltIn, Capability, Decoration as D, Dim, ExecutionMode, ExecutionModel, ImageOperands, Op,
    StorageClass as S,
};

use super::*;
use crate::spirv_metal::{
    spv, translate, MetalTarget, ShaderOptions, ShaderSource, ShaderTranslation,
};

pub(in crate::spirv_metal) const KEY: (u32, u32) = (2, 7);

pub(in crate::spirv_metal) fn fixture(kind: Numeric, ms: bool, indexed: bool) -> Vec<u32> {
    let mut w = vec![spirv::MAGIC_NUMBER, 0x10400, 0, 32, 0];
    let mut emit = |op: Op, args: &[u32]| {
        w.push(((args.len() as u32 + 1) << 16) | op as u32);
        w.extend_from_slice(args);
    };
    emit(Op::Capability, &[Capability::Shader as u32]);
    emit(Op::Capability, &[Capability::InputAttachment as u32]);
    emit(Op::MemoryModel, &[0, 1]);
    let mut ep = vec![
        ExecutionModel::Fragment as u32,
        14,
        u32::from_le_bytes(*b"main"),
        0,
        11,
        13,
    ];
    if ms {
        ep.push(21);
    }
    emit(Op::EntryPoint, &ep);
    emit(
        Op::ExecutionMode,
        &[14, ExecutionMode::OriginUpperLeft as u32],
    );
    emit(Op::Decorate, &[11, D::DescriptorSet as u32, KEY.0]);
    emit(Op::Decorate, &[11, D::Binding as u32, KEY.1]);
    if indexed {
        emit(Op::Decorate, &[11, D::InputAttachmentIndex as u32, 5]);
    }
    emit(Op::Decorate, &[13, D::Location as u32, 0]);
    if ms {
        emit(
            Op::Decorate,
            &[21, D::BuiltIn as u32, BuiltIn::FragCoord as u32],
        );
    }
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeFloat, &[3, 32]);
    emit(Op::TypeInt, &[4, 32, 1]);
    emit(Op::TypeInt, &[5, 32, 0]);
    let scalar = match kind {
        Numeric::Float => 3,
        Numeric::Sint => 4,
        Numeric::Uint => 5,
    };
    emit(Op::TypeVector, &[6, scalar, 4]);
    emit(Op::TypeVector, &[7, 4, 2]);
    emit(Op::ConstantNull, &[7, 8]);
    emit(
        Op::TypeImage,
        &[9, scalar, Dim::DimSubpassData as u32, 0, 0, ms as u32, 2, 0],
    );
    emit(Op::TypePointer, &[10, S::UniformConstant as u32, 9]);
    emit(Op::Variable, &[10, 11, S::UniformConstant as u32]);
    emit(Op::TypePointer, &[12, S::Output as u32, 6]);
    emit(Op::Variable, &[12, 13, S::Output as u32]);
    emit(Op::TypeFunction, &[16, 6]);
    if ms {
        let f4 = if scalar == 3 {
            6
        } else {
            emit(Op::TypeVector, &[19, 3, 4]);
            19
        };
        emit(Op::TypePointer, &[20, S::Input as u32, f4]);
        emit(Op::Variable, &[20, 21, S::Input as u32]);
        emit(Op::Constant, &[5, 22, 3]);
    }
    emit(Op::Function, &[6, 17, 0, 16]);
    emit(Op::Label, &[18]);
    emit(Op::Load, &[9, 23, 11]);
    if ms {
        emit(Op::Load, &[if scalar == 3 { 6 } else { 19 }, 24, 21]);
        emit(Op::CompositeExtract, &[3, 25, 24, 0]);
        emit(Op::ConvertFToU, &[5, 26, 25]);
        emit(Op::BitwiseAnd, &[5, 27, 26, 22]);
        emit(
            Op::ImageRead,
            &[6, 28, 23, 8, ImageOperands::SAMPLE.bits(), 27],
        );
    } else {
        emit(Op::ImageRead, &[6, 28, 23, 8]);
    }
    emit(Op::ReturnValue, &[28]);
    emit(Op::FunctionEnd, &[]);
    emit(Op::Function, &[1, 14, 0, 2]);
    emit(Op::Label, &[15]);
    emit(Op::FunctionCall, &[6, 29, 17]);
    emit(Op::Store, &[13, 29]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    w
}

fn bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub(in crate::spirv_metal) fn options(source: Source, layered: bool) -> ShaderOptions {
    let mut opts = ShaderOptions::default();
    opts.input_attachments.layered = layered;
    opts.input_attachments.sources.insert(KEY, source);
    if !matches!(source, Source::FramebufferColor(_)) {
        opts.bindings.slots.insert(KEY, MetalSlot::Texture(6));
    }
    opts
}

fn translate_words(w: &[u32], opts: &ShaderOptions) -> Result<ShaderTranslation, Error> {
    translate(
        ShaderSource::Spirv(&bytes(w)),
        opts,
        MetalTarget::macos(26, 0).msl,
    )
}

pub(in crate::spirv_metal) fn requirements(t: &ShaderTranslation) -> Requirements {
    let json: serde_json::Value = serde_json::from_str(&t.translation().reflection.json).unwrap();
    assert_eq!(
        json["requirements"][REQUIREMENT],
        t.requirements()[REQUIREMENT]
    );
    Requirements::from_reflection(&t.translation().reflection).unwrap()
}

#[test]
fn pass_variants_retain_identity_and_reflect_final_slots() {
    let w = fixture(Numeric::Float, false, true);
    let mut keys = std::collections::BTreeSet::new();
    for (source, layered) in [
        (Source::StoredColor, false),
        (Source::StoredDepth, false),
        (Source::StoredColor, true),
        (Source::FramebufferColor(3), false),
    ] {
        let t = translate_words(&w, &options(source, layered)).unwrap();
        assert_eq!(t.spirv_capabilities(), &[1, 40]);
        assert!(keys.insert(t.request_key()));
        let tile = matches!(source, Source::FramebufferColor(_));
        assert_eq!(
            requirements(&t),
            Requirements {
                layered,
                inputs: vec![Input {
                    set: KEY.0,
                    binding: KEY.1,
                    input_attachment_index: Some(5),
                    numeric: Numeric::Float,
                    multisampled: false,
                    source,
                    texture_slot: (!tile).then_some(6),
                }]
            }
        );
        let msl = &t.translation().msl_source;
        assert_eq!(t.bindings().resources.len(), usize::from(!tile));
        assert_eq!(msl.contains("[[position]]"), !tile);
        assert_eq!(msl.contains("[[color(3)]]"), tile);
        assert_eq!(msl.contains("[[render_target_array_index]]"), layered);
        assert!(!msl.contains("[[user("));
    }
    for numeric in [Numeric::Float, Numeric::Sint, Numeric::Uint] {
        let ms = fixture(numeric, true, true);
        let t = translate_words(&ms, &options(Source::StoredColor, false)).unwrap();
        assert_eq!(
            t.translation().msl_source.matches("[[position]]").count(),
            1
        );
        assert!(requirements(&t).inputs[0].multisampled);
        assert!(translate_words(&ms, &options(Source::FramebufferColor(0), false)).is_err());
    }
}

#[test]
fn unnumbered_depth_and_pass_rejection() {
    let w = fixture(Numeric::Float, false, false);
    assert!(translate_words(&w, &ShaderOptions::default()).is_err());
    let t = translate_words(&w, &options(Source::StoredDepth, false)).unwrap();
    let r = requirements(&t);
    let view = PassView {
        input_attachment_index: None,
        source: Source::StoredDepth,
        numeric: Numeric::Float,
        samples: 1,
        arrayed: false,
        layers: 1,
        overlaps_writes: false,
    };
    let mut pass = Pass {
        layers: 1,
        raster_samples: 1,
        ordered_color_access: false,
        ordinary_pixel_coordinates: true,
        views: BTreeMap::new(),
    };
    assert!(r.check_pass(&pass).is_err());
    pass.views.insert(KEY, view);
    r.check_pass(&pass).unwrap();
    for wrong in [
        PassView {
            source: Source::StoredColor,
            ..view
        },
        PassView {
            input_attachment_index: Some(0),
            ..view
        },
        PassView {
            overlaps_writes: true,
            ..view
        },
        PassView {
            arrayed: true,
            ..view
        },
        PassView { samples: 4, ..view },
        PassView { layers: 0, ..view },
    ] {
        pass.views.insert(KEY, wrong);
        assert!(r.check_pass(&pass).is_err());
    }
    pass.views.insert(KEY, view);
    pass.layers = 2;
    assert!(r.check_pass(&pass).is_err());
    pass.layers = 1;
    pass.ordinary_pixel_coordinates = false;
    assert!(r.check_pass(&pass).is_err());
}

fn replace(w: &[u32], op: Op, args: &[u32]) -> Vec<u32> {
    let (at, _, old) = spv::instructions(w)
        .find(|(_, o, _)| *o == Some(op))
        .unwrap();
    let mut out = w[..at].to_vec();
    out.push(((args.len() as u32 + 1) << 16) | op as u32);
    out.extend_from_slice(args);
    out.extend_from_slice(&w[at + old.len()..]);
    out
}

#[test]
fn reject_offsets_wrong_sample_and_unsupported_uses() {
    let w = fixture(Numeric::Float, false, true);
    let ms = fixture(Numeric::Float, true, true);
    for bad in [
        replace(&w, Op::ImageRead, &[6, 28, 23, 11]),
        replace(
            &w,
            Op::ImageRead,
            &[6, 28, 23, 8, ImageOperands::CONST_OFFSET.bits(), 8],
        ),
        replace(
            &w,
            Op::ImageRead,
            &[6, 28, 23, 8, ImageOperands::SAMPLE.bits(), 8],
        ),
        replace(&ms, Op::ImageRead, &[6, 28, 23, 8]),
        replace(
            &ms,
            Op::ImageRead,
            &[6, 28, 23, 8, ImageOperands::SAMPLE.bits(), 25],
        ),
        replace(&w, Op::TypeImage, &[9, 3, 6, 0, 1, 0, 2, 0]),
        replace(&w, Op::TypeImage, &[9, 3, 6, 0, 0, 0, 2, 1]),
        replace(&w, Op::Load, &[9, 23, 11, 1]),
        replace(
            &w,
            Op::EntryPoint,
            &[0, 14, u32::from_le_bytes(*b"main"), 0, 11, 13],
        ),
        replace(
            &w,
            Op::ExecutionMode,
            &[14, ExecutionMode::OriginLowerLeft as u32],
        ),
        replace(&w, Op::Decorate, &[11, D::InputAttachmentIndex as u32, 3]),
    ] {
        assert!(
            translate_words(&bad, &ShaderOptions::default()).is_err(),
            "{bad:?}"
        );
    }
    assert!(translate_words(&w, &options(Source::FramebufferColor(8), false)).is_err());
    assert!(translate_words(
        &fixture(Numeric::Uint, false, true),
        &options(Source::StoredDepth, false)
    )
    .is_err());
}

pub(in crate::spirv_metal) fn validator(bytes: &[u8]) {
    use std::io::Write;
    let mut child =
        Command::new(std::env::var_os("PORT_TEST_SPIRV_VAL").unwrap_or_else(|| "spirv-val".into()))
            .args(["--target-env", "vulkan1.4", "-"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

// Check the private intermediate as well as the original. This validates
// structural edits only. The flat proxies need the final Metal attributes.
pub(in crate::spirv_metal) fn validate_import_copy(original: &[u8], options: &ShaderOptions) {
    let mut words = spv::words(original).unwrap();
    lower(&mut words, &options.input_attachments, &mut Vec::new()).unwrap();
    validator(&bytes(&words));
}

#[test]
#[ignore = "requires spirv-val"]
fn validate_authored_inputs() {
    for kind in [Numeric::Float, Numeric::Uint, Numeric::Sint] {
        for ms in [false, true] {
            let original = bytes(&fixture(kind, ms, true));
            validator(&original);
            for layered in [false, true] {
                validate_import_copy(&original, &options(Source::StoredColor, layered));
                if kind == Numeric::Float {
                    validate_import_copy(&original, &options(Source::StoredDepth, layered));
                }
                if !ms {
                    validate_import_copy(&original, &options(Source::FramebufferColor(3), layered));
                }
            }
        }
    }
    validator(&bytes(&fixture(Numeric::Float, false, false)));
}

#[test]
fn constant_coordinates_and_layout_reemission() {
    let original = fixture(Numeric::Float, false, true);
    let (at, _, null) = spv::instructions(&original)
        .find(|(_, op, _)| *op == Some(Op::ConstantNull))
        .unwrap();
    let with_x = |x| {
        let mut w = original[..at].to_vec();
        w.extend([4 << 16 | Op::Constant as u32, 4, 30, x]);
        w.extend([4 << 16 | Op::Constant as u32, 4, 31, 0]);
        w.extend([5 << 16 | Op::ConstantComposite as u32, 7, 8, 30, 31]);
        w.extend_from_slice(&original[at + null.len()..]);
        w
    };
    for x in [1, u32::MAX] {
        let err = translate_words(&with_x(x), &ShaderOptions::default()).unwrap_err();
        assert!(err.to_string().contains("constant (0,0)"));
    }
    let big: Vec<_> = with_x(0).iter().flat_map(|v| v.to_be_bytes()).collect();
    let mut opts = options(Source::StoredColor, false);
    let prepared = crate::spirv_metal::prepare(ShaderSource::Spirv(&big), &opts).unwrap();
    let emit = |opts: &ShaderOptions| {
        prepared
            .emit(&opts.bindings, MetalTarget::macos(26, 0).msl)
            .unwrap()
    };
    let a = emit(&opts);
    opts.bindings.slots.insert(KEY, MetalSlot::Texture(2));
    let b = emit(&opts);
    assert_eq!(requirements(&a).inputs[0].texture_slot, Some(6));
    assert_eq!(requirements(&b).inputs[0].texture_slot, Some(2));
    assert_ne!(a.request_key(), b.request_key());
}

#[test]
fn reject_inconsistent_cached_bindings_and_feedback_state() {
    let w = fixture(Numeric::Float, false, true);
    let t = translate_words(&w, &options(Source::StoredColor, false)).unwrap();
    let mut r = t.translation().reflection.clone();
    let original: serde_json::Value = serde_json::from_str(&r.json).unwrap();
    for (field, wrong) in [
        ("index", serde_json::json!(7)),
        ("set", serde_json::json!(0)),
        ("arrayed", serde_json::json!(true)),
        ("multisampled", serde_json::json!(true)),
        ("image", serde_json::json!("depth")),
        ("sample_type", serde_json::json!("Sint")),
        ("combined", serde_json::json!(true)),
        ("write", serde_json::json!(true)),
    ] {
        let mut changed = original.clone();
        changed["bindings"][0][field] = wrong;
        r.json = changed.to_string();
        assert!(Requirements::from_reflection(&r).is_err(), "{field}");
    }
    let mut changed = original.clone();
    changed["requirements"][REQUIREMENT] = serde_json::Value::Null;
    r.json = changed.to_string();
    assert!(Requirements::from_reflection(&r).is_err());

    let t = translate_words(&w, &options(Source::FramebufferColor(0), false)).unwrap();
    let req = requirements(&t);
    let mut pass = Pass {
        layers: 1,
        raster_samples: 1,
        ordinary_pixel_coordinates: true,
        ordered_color_access: false,
        views: BTreeMap::from([(
            KEY,
            PassView {
                input_attachment_index: Some(5),
                source: Source::FramebufferColor(0),
                numeric: Numeric::Float,
                samples: 1,
                arrayed: false,
                layers: 1,
                overlaps_writes: true,
            },
        )]),
    };
    assert!(req.check_pass(&pass).is_err());
    pass.ordered_color_access = true;
    req.check_pass(&pass).unwrap();
    pass.raster_samples = 4;
    assert!(req.check_pass(&pass).is_err());
}

fn insert_before(w: &[u32], before: Op, op: Op, args: &[u32]) -> Vec<u32> {
    let (at, _, _) = spv::instructions(w)
        .find(|(_, o, _)| *o == Some(before))
        .unwrap();
    let mut result = w[..at].to_vec();
    result.push(((args.len() as u32 + 1) << 16) | op as u32);
    result.extend_from_slice(args);
    result.extend_from_slice(&w[at..]);
    result
}

#[test]
fn opaque_handle_annotations_and_incompatible_interfaces() {
    let w = fixture(Numeric::Float, false, true);
    let opts = options(Source::StoredColor, true);
    // Give both the removed image handle and the reused int2 a debug name.
    let name = u32::from_le_bytes(*b"test");
    let named = insert_before(&w, Op::Decorate, Op::Name, &[23, name, 0]);
    let named = insert_before(&named, Op::Decorate, Op::Name, &[7, name, 0]);
    let relaxed = insert_before(
        &named,
        Op::Decorate,
        Op::Decorate,
        &[23, D::RelaxedPrecision as u32],
    );
    let t = translate_words(&relaxed, &opts).unwrap();
    assert_eq!(requirements(&t).inputs[0].texture_slot, Some(6));
    for bad in [
        insert_before(&w, Op::Decorate, Op::Decorate, &[23, D::Coherent as u32]),
        insert_before(&w, Op::Decorate, Op::Decorate, &[11, D::Binding as u32, 5]),
        insert_before(&w, Op::Function, Op::TypeRuntimeArray, &[31, 9]),
        insert_before(&w, Op::ImageRead, Op::CopyObject, &[9, 31, 23]),
        insert_before(
            &w,
            Op::MemoryModel,
            Op::Capability,
            &[Capability::MultiView as u32],
        ),
        insert_before(
            &w,
            Op::MemoryModel,
            Op::Capability,
            &[Capability::FragmentShadingRateKHR as u32],
        ),
        insert_before(
            &w,
            Op::MemoryModel,
            Op::Capability,
            &[Capability::FragmentDensityEXT as u32],
        ),
        replace(&w, Op::Load, &[9, 0, 11]),
        replace(&w, Op::Load, &[9, 32, 11]),
    ] {
        assert!(translate_words(&bad, &opts).is_err());
    }
    let mut unused = opts;
    unused
        .input_attachments
        .sources
        .insert((0, 0), Source::StoredColor);
    assert!(translate_words(&w, &unused).is_err());
}
