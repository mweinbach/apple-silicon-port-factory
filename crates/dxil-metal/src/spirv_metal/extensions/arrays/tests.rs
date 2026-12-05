use super::*;
use crate::spirv_metal::{spv::edit::Writer, *};
use spirv::{
    Capability as C, Decoration as D, ExecutionMode as Mode, ExecutionModel as Model, Op,
    StorageClass as S,
};

// An independently authored fragment reads a combined descriptor selected
// by a flat integer input. The fixed form shares its length with SpecId 7.
pub(in crate::spirv_metal) fn fragment(runtime: bool) -> Vec<u8> {
    let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x10500, 0, 28, 0]);
    let mut emit = |op, operands: &[u32]| w.push(op, operands).unwrap();
    let handle = S::UniformConstant as u32;
    emit(Op::Capability, &[C::Shader as u32]);
    emit(Op::Capability, &[C::ShaderNonUniform as u32]);
    emit(
        Op::Capability,
        &[C::SampledImageArrayNonUniformIndexing as u32],
    );
    if runtime {
        emit(Op::Capability, &[C::RuntimeDescriptorArray as u32]);
    }
    emit(Op::MemoryModel, &[0, 1]);
    emit(
        Op::EntryPoint,
        &[
            Model::Fragment as u32,
            20,
            u32::from_le_bytes(*b"main"),
            0,
            13,
            14,
            15,
        ],
    );
    emit(Op::ExecutionMode, &[20, Mode::OriginUpperLeft as u32]);
    emit(Op::Decorate, &[13, D::DescriptorSet as u32, 3]);
    emit(Op::Decorate, &[13, D::Binding as u32, 9]);
    emit(Op::Decorate, &[14, D::Location as u32, 1]);
    emit(Op::Decorate, &[14, D::Flat as u32]);
    emit(Op::Decorate, &[15, D::Location as u32, 0]);
    emit(Op::Decorate, &[24, D::NonUniform as u32]);
    if !runtime {
        emit(Op::Decorate, &[8, D::SpecId as u32, 7]);
    }
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeInt, &[3, 32, 0]);
    emit(Op::TypeFloat, &[4, 32]);
    emit(Op::TypeVector, &[5, 4, 4]);
    emit(Op::TypeImage, &[6, 4, 1, 0, 0, 0, 1, 0]);
    emit(Op::TypeSampledImage, &[7, 6]);
    if runtime {
        emit(Op::TypeRuntimeArray, &[9, 7]);
    } else {
        emit(Op::SpecConstant, &[3, 8, 4]);
        emit(Op::TypeArray, &[9, 7, 8]);
    }
    emit(Op::TypePointer, &[10, handle, 9]);
    emit(Op::TypePointer, &[11, S::Input as u32, 3]);
    emit(Op::TypePointer, &[12, S::Output as u32, 5]);
    emit(Op::Variable, &[10, 13, handle]);
    emit(Op::Variable, &[11, 14, S::Input as u32]);
    emit(Op::Variable, &[12, 15, S::Output as u32]);
    emit(Op::TypePointer, &[16, handle, 7]);
    emit(Op::TypeVector, &[17, 4, 2]);
    emit(Op::Constant, &[4, 18, 0]);
    emit(Op::ConstantComposite, &[17, 19, 18, 18]);
    emit(Op::Function, &[1, 20, 0, 2]);
    emit(Op::Label, &[21]);
    emit(Op::Load, &[3, 22, 14]);
    emit(Op::InBoundsAccessChain, &[16, 23, 13, 22]);
    emit(Op::Load, &[7, 24, 23]);
    emit(
        Op::ImageSampleExplicitLod,
        &[5, 25, 24, 19, spirv::ImageOperands::LOD.bits(), 18],
    );
    emit(Op::Store, &[15, 25]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    w.finish().into_iter().flat_map(u32::to_le_bytes).collect()
}

// Copy both members of one selected block as a single SPIR-V value.
// The source table is fixed and the destination table has runtime size.
pub(in crate::spirv_metal) fn whole_blocks() -> Vec<u8> {
    let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x10500, 0, 24, 0]);
    let mut emit = |op, operands: &[u32]| w.push(op, operands).unwrap();
    let storage = S::StorageBuffer as u32;
    for cap in [
        C::Shader,
        C::ShaderNonUniform,
        C::RuntimeDescriptorArray,
        C::StorageBufferArrayNonUniformIndexing,
    ] {
        emit(Op::Capability, &[cap as u32]);
    }
    emit(Op::MemoryModel, &[0, 1]);
    emit(
        Op::EntryPoint,
        &[
            Model::GLCompute as u32,
            17,
            u32::from_le_bytes(*b"main"),
            0,
            14,
            15,
            16,
        ],
    );
    emit(Op::ExecutionMode, &[17, Mode::LocalSize as u32, 2, 1, 1]);
    emit(Op::Decorate, &[6, D::Block as u32]);
    for i in [0, 1] {
        emit(Op::MemberDecorate, &[6, i, D::Offset as u32, 4 * i]);
        emit(Op::Decorate, &[14 + i, D::DescriptorSet as u32, 0]);
        emit(Op::Decorate, &[14 + i, D::Binding as u32, i]);
        emit(Op::Decorate, &[21 + i, D::NonUniform as u32]);
    }
    emit(
        Op::Decorate,
        &[
            16,
            D::BuiltIn as u32,
            spirv::BuiltIn::LocalInvocationIndex as u32,
        ],
    );
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeInt, &[3, 32, 0]);
    emit(Op::Constant, &[3, 4, 2]);
    emit(Op::Constant, &[3, 5, 1]);
    emit(Op::TypeStruct, &[6, 3, 3]);
    emit(Op::TypeArray, &[7, 6, 4]);
    emit(Op::TypeRuntimeArray, &[8, 6]);
    emit(Op::TypePointer, &[9, storage, 7]);
    emit(Op::TypePointer, &[10, storage, 8]);
    emit(Op::TypePointer, &[11, storage, 6]);
    emit(Op::TypePointer, &[12, S::Input as u32, 3]);
    emit(Op::Variable, &[9, 14, storage]);
    emit(Op::Variable, &[10, 15, storage]);
    emit(Op::Variable, &[12, 16, S::Input as u32]);
    emit(Op::Function, &[1, 17, 0, 2]);
    emit(Op::Label, &[18]);
    emit(Op::Load, &[3, 19, 16]);
    emit(Op::ISub, &[3, 20, 5, 19]);
    emit(Op::AccessChain, &[11, 21, 14, 19]);
    emit(Op::InBoundsAccessChain, &[11, 22, 15, 20]);
    emit(Op::Load, &[6, 23, 21]);
    emit(Op::Store, &[22, 23]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    w.finish().into_iter().flat_map(u32::to_le_bytes).collect()
}

fn build(bytes: &[u8], opts: &ShaderOptions) -> Result<ShaderTranslation, Error> {
    translate(
        ShaderSource::Spirv(bytes),
        opts,
        MetalTarget::macos(26, 0).msl,
    )
}

#[test]
fn array_pairs_are_known_before_scalar_splitting() {
    let mut words = spv::words(&fragment(true)).unwrap();
    let combined = import::lower(&mut words).unwrap().unwrap();
    let [(source, sampler)] = *combined.paired_samplers() else {
        panic!("expected one image and sampler pair");
    };
    assert_eq!((source.group, source.binding), (3, 9));
    // The expanded declaration is now the separate, co-bound source
    // form. Both forms must register the very same sampler variable.
    let aliases = import::lower(&mut words).unwrap().unwrap();
    assert_eq!(aliases.paired_samplers(), &[(source, sampler)]);
    let mut scalar_only = words.clone();
    assert!(spv::combined::lower(&mut scalar_only, [])
        .unwrap()
        .0
        .is_empty());
    assert_eq!(scalar_only, words);
    let wrong = ResourceBinding {
        binding: 8,
        ..source
    };
    assert!(spv::combined::lower(&mut words.clone(), [(wrong, sampler)]).is_err());
    assert!(spv::combined::lower(&mut words.clone(), [(source, sampler); 2]).is_err());
    let split = spv::combined::lower(&mut words, [(source, sampler)]).unwrap();
    assert_eq!(split.0.len(), 2);
    assert!(split.0.values().all(|rb| *rb == source));
}

#[test]
fn paired_slots_specialization_and_contract() {
    for runtime in [false, true] {
        let source = fragment(runtime);
        let mut opts = ShaderOptions::default();
        let initial = build(&source, &opts).unwrap();
        opts.bindings.slots.insert((3, 9), MetalSlot::Buffer(7));
        opts.bindings.combined_samplers.insert((3, 9), 20);
        let moved = build(&source, &opts).unwrap();
        assert_ne!(moved.request_key(), initial.request_key());
        if !runtime {
            opts.constants.insert("7".into(), 225.0);
        }
        let t = build(&source, &opts).unwrap();
        if !runtime {
            assert_ne!(moved.request_key(), t.request_key());
        }
        let abi = DescriptorArrays::from_reflection(&t.translation().reflection).unwrap();
        assert_eq!(abi.non_uniform_ids, [24]);
        assert_eq!(abi.tables.len(), 2);
        let count = if runtime {
            DescriptorCount::Runtime
        } else {
            DescriptorCount::Fixed(NonZeroU32::new(225).unwrap())
        };
        for r in &abi.tables {
            assert_eq!((r.set, r.binding, r.count, r.combined), (3, 9, count, true));
            assert_eq!(
                r.buffer,
                if matches!(r.element, Element::Sampler { .. }) {
                    20
                } else {
                    7
                }
            );
            assert!(t
                .translation()
                .msl_source
                .contains(&format!("[[buffer({})]]", r.buffer)));
        }
        assert!(t
            .spirv_capabilities()
            .contains(&(C::ShaderNonUniform as u32)));
        assert_eq!(t.bindings().resources.len(), 2);
        assert!(t
            .bindings()
            .resources
            .iter()
            .all(|r| r.descriptor_array == Some(count)));
        let swapped: Vec<u8> = source
            .chunks_exact(4)
            .flat_map(|w| w.iter().rev().copied())
            .collect();
        assert_eq!(build(&swapped, &opts).unwrap().bindings(), t.bindings());
    }
}

#[test]
fn reject_inconsistent_cache_contract() {
    let t = build(&fragment(true), &ShaderOptions::default()).unwrap();
    let original = &t.translation().reflection;
    let reject = |edit: fn(&mut serde_json::Value)| {
        let mut reflection = original.clone();
        let mut value = serde_json::from_str(&reflection.json).unwrap();
        edit(&mut value);
        reflection.json = value.to_string();
        assert!(DescriptorArrays::from_reflection(&reflection).is_err());
    };
    reject(|j| j["binding_abi"] = "direct-metal-v1".into());
    reject(|j| j["metal_function"] = "other".into());
    reject(|j| j["bindings"][0]["class"] = "Cbv".into());
    reject(|j| j["bindings"][1]["binding"] = 33.into());
    reject(|j| j["bindings"][1]["index"] = j["bindings"][0]["index"].clone());
    reject(|j| j["push_constant_buffer"] = j["bindings"][0]["index"].clone());
    reject(|j| j["sizes_buffer"] = j["bindings"][0]["index"].clone());
    reject(|j| {
        let text = &mut j["requirements"][REQUIREMENT];
        let mut abi: DescriptorArrays = serde_json::from_str(text.as_str().unwrap()).unwrap();
        abi.tables[1].count = DescriptorCount::Fixed(NonZeroU32::new(1).unwrap());
        *text = serde_json::to_string(&abi).unwrap().into();
    });
}

fn scalar_alias() -> Vec<u8> {
    let words = spv::words(&fragment(true)).unwrap();
    let mut out = Writer::new(&words);
    let id = out.id().unwrap();
    for (_, op, w) in spv::instructions(&words) {
        match op {
            Some(Op::TypeVoid) => {
                out.push(Op::Decorate, &[id, D::DescriptorSet as u32, 3])
                    .unwrap();
                out.push(Op::Decorate, &[id, D::Binding as u32, 9]).unwrap();
            }
            Some(Op::Function) => {
                out.push(Op::Variable, &[16, id, S::UniformConstant as u32])
                    .unwrap();
            }
            _ => {}
        }
        out.copy(w);
    }
    out.finish()
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
}

#[test]
fn decline_bad_layout_and_unsupported_inputs() {
    assert!(build(&scalar_alias(), &ShaderOptions::default())
        .unwrap_err()
        .to_string()
        .contains("scalar alias"));
    let source = fragment(false);
    let reject = |o: &ShaderOptions| assert!(build(&source, o).is_err());
    let mut o = ShaderOptions::default();
    o.bindings.slots.insert((3, 9), MetalSlot::Texture(0));
    reject(&o);
    o.bindings.slots.insert((3, 9), MetalSlot::Buffer(0));
    o.bindings.combined_samplers.insert((3, 9), 0);
    reject(&o);
    o.bindings.combined_samplers.clear();
    o.limits.buffers = 1;
    reject(&o);
    let mut o = ShaderOptions::default();
    o.capabilities
        .remove(ShaderCapabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY);
    reject(&o);
    for n in [0.0, -1.0, 1.5, f64::INFINITY] {
        let mut o = ShaderOptions::default();
        o.constants.insert("7".into(), n);
        reject(&o);
    }
    let mut w = spv::words(&fragment(true)).unwrap();
    let at = spv::instructions(&w)
        .find(|(_, op, i)| *op == Some(Op::Capability) && i[1] == C::RuntimeDescriptorArray as u32)
        .unwrap()
        .0;
    w[at + 1] = C::Shader as u32;
    let b: Vec<_> = w.into_iter().flat_map(u32::to_le_bytes).collect();
    assert!(build(&b, &ShaderOptions::default())
        .unwrap_err()
        .to_string()
        .contains("RuntimeDescriptorArray"));
}

#[test]
fn ordinary_arrays_remain_direct() {
    let t = translate(ShaderSource::Wgsl("@group(0) @binding(0) var<storage,read_write> data: array<u32>; @compute @workgroup_size(1) fn main(){ data[0] = 4u; }"), &ShaderOptions::default(), MetalTarget::macos(26,0).msl).unwrap();
    assert!(t.requirements().is_empty());
    assert!(t.bindings().resources[0].descriptor_array.is_none());
    assert!(DescriptorArrays::from_reflection(&t.translation().reflection).is_err());
}

#[test]
#[ignore = "independent SPIRV-Tools Vulkan environment validation"]
fn validate_authored_modules() {
    let scratch = toolchain::Scratch::new().unwrap();
    for source in [
        fragment(false),
        fragment(true),
        scalar_alias(),
        whole_blocks(),
    ] {
        let file = scratch.0.join("array.spv");
        std::fs::write(&file, source).unwrap();
        assert!(std::process::Command::new("spirv-val")
            .args(["--target-env", "vulkan1.3"])
            .arg(file)
            .status()
            .unwrap()
            .success());
    }
}
