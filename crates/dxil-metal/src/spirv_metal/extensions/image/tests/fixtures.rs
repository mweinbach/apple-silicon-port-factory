//! Authored SPIR-V controls. The opt-in GPU lane validates the exact
//! bytes with SPIRV-Tools before calling the production importer.

use spirv::{
    BuiltIn as B, Capability as C, Decoration as D, ExecutionModel as Stage, ImageOperands as I,
    Op, StorageClass as S,
};

struct Module(Vec<u32>);

impl Module {
    fn new(cap: C) -> Self {
        let mut m = Self(vec![spirv::MAGIC_NUMBER, 0x10000, 0, 80, 0]);
        m.op(Op::Capability, &[C::Shader as u32]);
        m.op(Op::Capability, &[cap as u32]);
        m
    }

    fn op(&mut self, op: Op, args: &[u32]) {
        self.0.push(((args.len() as u32 + 1) << 16) | op as u32);
        self.0.extend_from_slice(args);
    }

    fn entry(&mut self, stage: Stage, interface: &[u32]) {
        self.op(Op::MemoryModel, &[0, 1]);
        let mut args = vec![stage as u32, 50, u32::from_le_bytes(*b"main"), 0];
        args.extend_from_slice(interface);
        self.op(Op::EntryPoint, &args);
        if stage == Stage::Fragment {
            self.op(
                Op::ExecutionMode,
                &[50, spirv::ExecutionMode::OriginUpperLeft as u32],
            );
        }
        if stage == Stage::GLCompute {
            self.op(
                Op::ExecutionMode,
                &[50, spirv::ExecutionMode::LocalSize as u32, 1, 1, 1],
            );
        } else {
            self.op(Op::Decorate, &[10, D::Location as u32, 0]);
        }
    }

    fn common(&mut self, stage: Stage) {
        self.op(Op::TypeVoid, &[1]);
        self.op(Op::TypeFunction, &[2, 1]);
        self.op(Op::TypeFloat, &[3, 32]);
        self.op(Op::TypeVector, &[4, 3, 4]);
        self.op(Op::TypeInt, &[5, 32, 0]);
        self.op(Op::TypeInt, &[6, 32, 1]);
        self.op(Op::TypeVector, &[7, 6, 2]);
        if stage != Stage::GLCompute {
            self.op(Op::TypePointer, &[8, S::Output as u32, 4]);
            self.op(Op::Variable, &[8, 10, S::Output as u32]);
        }
    }

    fn begin(&mut self) {
        self.op(Op::Function, &[1, 50, 0, 2]);
        self.op(Op::Label, &[51]);
    }

    fn finish(mut self) -> Vec<u32> {
        self.op(Op::Return, &[]);
        self.op(Op::FunctionEnd, &[]);
        self.0
    }
}

pub fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

// Output the exact rate mask and dFdx(logical X), or the two size components.
// In both cases ZW carry the logical center for an independent expansion check.
pub fn fragment(density: bool) -> Vec<u32> {
    fragment_output(density, false)
}

pub fn fragment_output(density: bool, depth: bool) -> Vec<u32> {
    let (cap, ext, builtin, ty) = if density {
        (
            C::FragmentDensityEXT,
            "SPV_EXT_fragment_invocation_density",
            B::FragSizeEXT,
            7,
        )
    } else {
        (
            C::FragmentShadingRateKHR,
            "SPV_KHR_fragment_shading_rate",
            B::ShadingRateKHR,
            5,
        )
    };
    let mut m = Module::new(cap);
    let mut s = ext.as_bytes().to_vec();
    s.resize((s.len() + 1).next_multiple_of(4), 0);
    m.op(
        Op::Extension,
        &s.chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect::<Vec<_>>(),
    );
    m.entry(Stage::Fragment, &[11, 12, 10]);
    m.op(Op::Decorate, &[11, D::BuiltIn as u32, builtin as u32]);
    m.op(Op::Decorate, &[11, D::Flat as u32]);
    m.op(Op::Decorate, &[12, D::BuiltIn as u32, B::FragCoord as u32]);
    m.common(Stage::Fragment);
    m.op(Op::TypePointer, &[13, S::Input as u32, ty]);
    m.op(Op::TypePointer, &[14, S::Input as u32, 4]);
    m.op(Op::Variable, &[13, 11, S::Input as u32]);
    m.op(Op::Variable, &[14, 12, S::Input as u32]);
    m.begin();
    m.op(Op::Load, &[ty, 52, 11]);
    m.op(Op::Load, &[4, 53, 12]);
    m.op(Op::CompositeExtract, &[3, 54, 53, 0]);
    m.op(Op::CompositeExtract, &[3, 55, 53, 1]);
    if density {
        m.op(Op::CompositeExtract, &[6, 56, 52, 0]);
        m.op(Op::CompositeExtract, &[6, 57, 52, 1]);
        m.op(Op::ConvertSToF, &[3, 58, 56]);
        m.op(Op::ConvertSToF, &[3, 59, 57]);
    } else {
        m.op(Op::ConvertUToF, &[3, 58, 52]);
        m.op(Op::DPdx, &[3, 59, 54]);
    }
    if depth {
        m.op(Op::CompositeExtract, &[3, 61, 53, 2]);
        m.op(Op::CompositeExtract, &[3, 62, 53, 3]);
        m.op(Op::DPdy, &[3, 63, 55]);
        m.op(Op::CompositeConstruct, &[4, 60, 58, 63, 61, 62]);
    } else {
        m.op(Op::CompositeConstruct, &[4, 60, 58, 59, 54, 55]);
    }
    m.op(Op::Store, &[10, 60]);
    m.finish()
}

#[derive(Clone, Copy, Debug)]
pub enum Sample {
    Level,
    Coarse,
    Offset,
    Gradient,
    Implicit,
    Bias,
}

// On a miss, keep an ordinary LOD 1 sample and tag its alpha. This makes
// residency observable even if the hole and a mapped texel have equal RGB.
pub fn sparse(mode: Sample) -> Vec<u32> {
    sparse_stage(mode, Stage::Fragment)
}

pub fn sparse_stage(mode: Sample, stage: Stage) -> Vec<u32> {
    let mut m = Module::new(C::SparseResidency);
    match stage {
        Stage::Fragment => {
            m.entry(stage, &[11, 10]);
            m.op(Op::Decorate, &[11, D::Location as u32, 0]);
        }
        Stage::Vertex => {
            m.entry(stage, &[11, 10, 30]);
            m.op(Op::Decorate, &[11, D::Location as u32, 0]);
            m.op(Op::Decorate, &[30, D::BuiltIn as u32, B::Position as u32]);
        }
        Stage::GLCompute => {
            m.0[1] = 0x10300; // StorageBuffer
            m.entry(stage, &[]);
            m.op(Op::Decorate, &[31, D::Block as u32]);
            m.op(Op::MemberDecorate, &[31, 0, D::Offset as u32, 0]);
            m.op(Op::Decorate, &[34, D::DescriptorSet as u32, 0]);
            m.op(Op::Decorate, &[34, D::Binding as u32, 6]);
        }
        _ => unreachable!(),
    }
    for (id, set, binding) in [(12, 2, 3), (13, 1, 4)] {
        m.op(Op::Decorate, &[id, D::DescriptorSet as u32, set]);
        m.op(Op::Decorate, &[id, D::Binding as u32, binding]);
    }
    m.common(stage);
    m.op(Op::TypeVector, &[14, 3, 2]);
    if stage == Stage::GLCompute {
        m.op(Op::TypeStruct, &[31, 4]);
        m.op(Op::TypePointer, &[32, S::StorageBuffer as u32, 31]);
        m.op(Op::TypePointer, &[33, S::StorageBuffer as u32, 4]);
        m.op(Op::Variable, &[32, 34, S::StorageBuffer as u32]);
    } else {
        m.op(Op::TypePointer, &[15, S::Input as u32, 14]);
        m.op(Op::Variable, &[15, 11, S::Input as u32]);
        if stage == Stage::Vertex {
            m.op(Op::Variable, &[8, 30, S::Output as u32]);
        }
    }
    m.op(Op::TypeImage, &[16, 3, 1, 0, 0, 0, 1, 0]);
    m.op(Op::TypeSampler, &[17]);
    m.op(Op::TypeSampledImage, &[18, 16]);
    m.op(Op::TypePointer, &[19, S::UniformConstant as u32, 16]);
    m.op(Op::TypePointer, &[20, S::UniformConstant as u32, 17]);
    m.op(Op::Variable, &[19, 12, S::UniformConstant as u32]);
    m.op(Op::Variable, &[20, 13, S::UniformConstant as u32]);
    m.op(Op::TypeStruct, &[21, 5, 4]);
    m.op(Op::TypeBool, &[22]);
    m.op(Op::Constant, &[3, 23, 0]);
    m.op(Op::Constant, &[3, 24, 1f32.to_bits()]);
    m.op(Op::Constant, &[3, 25, (-1f32).to_bits()]);
    m.op(Op::Constant, &[6, 26, 0]);
    m.op(Op::Constant, &[6, 27, 1]);
    m.op(Op::ConstantComposite, &[7, 28, 27, 26]);
    m.op(Op::ConstantComposite, &[14, 29, 24, 23]);
    m.op(Op::Constant, &[3, 35, 0.25f32.to_bits()]);
    m.op(Op::ConstantComposite, &[14, 36, 35, 35]);
    m.begin();
    if stage == Stage::Fragment {
        m.op(Op::Load, &[14, 52, 11]);
    } else {
        m.op(Op::CopyObject, &[14, 52, 36]);
        if stage == Stage::Vertex {
            m.op(Op::Load, &[14, 65, 11]);
            m.op(Op::CompositeConstruct, &[4, 66, 65, 23, 24]);
            m.op(Op::Store, &[30, 66]);
        } else {
            m.op(Op::AccessChain, &[33, 10, 34, 26]);
        }
    }
    m.op(Op::Load, &[16, 53, 12]);
    m.op(Op::Load, &[17, 54, 13]);
    m.op(Op::SampledImage, &[18, 55, 53, 54]);
    let explicit = Op::ImageSparseSampleExplicitLod;
    let implicit = Op::ImageSparseSampleImplicitLod;
    match mode {
        Sample::Level => m.op(explicit, &[21, 56, 55, 52, I::LOD.bits(), 23]),
        Sample::Coarse => m.op(explicit, &[21, 56, 55, 52, I::LOD.bits(), 24]),
        Sample::Offset => m.op(
            explicit,
            &[21, 56, 55, 52, (I::LOD | I::CONST_OFFSET).bits(), 23, 28],
        ),
        Sample::Gradient => m.op(explicit, &[21, 56, 55, 52, I::GRAD.bits(), 29, 29]),
        Sample::Implicit => m.op(implicit, &[21, 56, 55, 52]),
        Sample::Bias => m.op(implicit, &[21, 56, 55, 52, I::BIAS.bits(), 24]),
    }
    m.op(Op::CompositeExtract, &[5, 57, 56, 0]);
    m.op(Op::CompositeExtract, &[4, 58, 56, 1]);
    m.op(Op::ImageSparseTexelsResident, &[22, 59, 57]);
    m.op(
        Op::ImageSampleExplicitLod,
        &[4, 60, 55, 52, I::LOD.bits(), 24],
    );
    m.op(Op::CompositeInsert, &[4, 61, 25, 60, 3]);
    m.op(Op::SelectionMerge, &[64, 0]);
    m.op(Op::BranchConditional, &[59, 62, 63]);
    m.op(Op::Label, &[62]);
    m.op(Op::Store, &[10, 58]);
    m.op(Op::Branch, &[64]);
    m.op(Op::Label, &[63]);
    m.op(Op::Store, &[10, 61]);
    m.op(Op::Branch, &[64]);
    m.op(Op::Label, &[64]);
    m.finish()
}
