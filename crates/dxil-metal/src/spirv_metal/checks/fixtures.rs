//! Original test shaders. Keep the independent SPIR-V fixture in words so the
//! specialization and push-constant tests need no external assembler.

use spirv::{BuiltIn, Decoration as D, ExecutionMode, ExecutionModel, Op, StorageClass as Space};

pub const COMPUTE: &str = r#"
    @id(3) override width: u32 = 4u;
    override extra: bool = false;
    override unrelated: u32;
    @group(1) @binding(9) var<storage, read> input_data: array<u32>;
    @group(2) @binding(7) var<storage, read_write> output_data: array<u32>;
    @group(0) @binding(3) var<uniform> bias: vec4<u32>;
    fn from_input(i: u32) -> u32 { return input_data[i] + 100u; }

    @compute @workgroup_size(width) fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
        let i = gid.x;
        if i >= arrayLength(&output_data) { return; }
        if extra {
            let value = from_input(i);
            output_data[i] = value;
        } else {
            output_data[i] = (i + bias.x) * width;
        }
    }
    @compute @workgroup_size(1) fn second() { output_data[0] = unrelated; }
"#;

pub const GRAPHICS: &str = r#"
    struct Raster {
        @builtin(position) pos: vec4<f32>,
        @location(0) uv: vec2<f32>,
    }
    @vertex fn vs(@location(2) p: vec2<f32>) -> Raster {
        return Raster(vec4<f32>(p, 0.0, 1.0), p * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5));
    }
    @group(1) @binding(4) var tex: texture_2d<f32>;
    @group(2) @binding(4) var samp: sampler;
    @fragment fn fs(f: Raster) -> @location(0) vec4<f32> {
        return textureSampleLevel(tex, samp, f.uv, 0.0);
    }
"#;

pub const GLSL_COMPUTE: &str = r#"#version 450
layout(local_size_x = 8) in;
layout(push_constant) uniform Params { uint bias; } params;
layout(set=2, binding=7, std430) buffer Output { uint values[]; } data;
void main() {
    uint i = gl_GlobalInvocationID.x;
    data.values[i] = (i + params.bias) * 8u;
}
"#;

pub const GLSL_VERTEX: &str = r#"#version 450
layout(location=2) in vec2 p;
layout(location=0) out vec2 uv;
void main() {
    gl_Position = vec4(p, 0.0, 1.0);
    uv = p * vec2(0.5, -0.5) + vec2(0.5);
}
"#;

pub const GLSL_FRAGMENT: &str = r#"#version 450
layout(location=0) in vec2 uv;
layout(location=0) out vec4 color;
layout(set=1, binding=4) uniform texture2D tex;
layout(set=2, binding=4) uniform sampler samp;
void main() { color = textureLod(sampler2D(tex, samp), uv, 0.0); }
"#;

pub fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

pub fn graphics_spirv() -> Vec<u32> {
    wgsl_spirv(GRAPHICS)
}

pub fn wgsl_spirv(source: &str) -> Vec<u32> {
    use naga::{back::spv, valid::*};
    let module = naga::front::wgsl::parse_str(source).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let options = spv::Options {
        lang_version: (1, 3),
        // Both fixtures use the same authored clip coordinates.
        flags: spv::WriterFlags::empty(),
        ..Default::default()
    };
    spv::write_vec(&module, &info, &options, None).unwrap()
}

/// data[gid.x] = (gid.x + push.bias) * width. SpecId 7 controls both
/// width and the local size. Two dead arithmetic results and a Nop exercise
/// the standalone binary pass without referencing another resource.
pub fn compute_spirv() -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x00010600, 0, 32, 0];
    let mut emit = |op: Op, operands: &[u32]| {
        words.push(((operands.len() as u32 + 1) << 16) | op as u32);
        words.extend_from_slice(operands);
    };
    emit(Op::Capability, &[spirv::Capability::Shader as u32]);
    emit(Op::MemoryModel, &[0, 1]);
    emit(
        Op::EntryPoint,
        &[
            ExecutionModel::GLCompute as u32,
            19,
            u32::from_le_bytes(*b"main"),
            0,
            6,
            10,
            14,
        ],
    );
    emit(
        Op::ExecutionModeId,
        &[19, ExecutionMode::LocalSizeId as u32, 18, 17, 17],
    );
    emit(
        Op::Decorate,
        &[6, D::BuiltIn as u32, BuiltIn::GlobalInvocationId as u32],
    );
    emit(Op::Decorate, &[7, D::ArrayStride as u32, 4]);
    emit(Op::Decorate, &[8, D::Block as u32]);
    emit(Op::MemberDecorate, &[8, 0, D::Offset as u32, 0]);
    emit(Op::Decorate, &[10, D::DescriptorSet as u32, 2]);
    emit(Op::Decorate, &[10, D::Binding as u32, 7]);
    emit(Op::Decorate, &[12, D::Block as u32]);
    emit(Op::MemberDecorate, &[12, 0, D::Offset as u32, 0]);
    emit(Op::Decorate, &[18, D::SpecId as u32, 7]);
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeInt, &[3, 32, 0]);
    emit(Op::TypeVector, &[4, 3, 3]);
    emit(Op::TypePointer, &[5, Space::Input as u32, 4]);
    emit(Op::Variable, &[5, 6, Space::Input as u32]);
    emit(Op::TypeRuntimeArray, &[7, 3]);
    emit(Op::TypeStruct, &[8, 7]);
    emit(Op::TypePointer, &[9, Space::StorageBuffer as u32, 8]);
    emit(Op::Variable, &[9, 10, Space::StorageBuffer as u32]);
    emit(Op::TypePointer, &[11, Space::StorageBuffer as u32, 3]);
    emit(Op::TypeStruct, &[12, 3]);
    emit(Op::TypePointer, &[13, Space::PushConstant as u32, 12]);
    emit(Op::Variable, &[13, 14, Space::PushConstant as u32]);
    emit(Op::TypePointer, &[15, Space::PushConstant as u32, 3]);
    emit(Op::Constant, &[3, 16, 0]);
    emit(Op::Constant, &[3, 17, 1]);
    emit(Op::SpecConstant, &[3, 18, 4]);
    emit(Op::Function, &[1, 19, 0, 2]);
    emit(Op::Label, &[20]);
    emit(Op::Load, &[4, 21, 6]);
    emit(Op::CompositeExtract, &[3, 22, 21, 0]);
    emit(Op::AccessChain, &[15, 23, 14, 16]);
    emit(Op::Load, &[3, 24, 23]);
    emit(Op::IAdd, &[3, 25, 22, 24]);
    emit(Op::IMul, &[3, 26, 25, 18]);
    emit(Op::AccessChain, &[11, 27, 10, 16, 22]);
    emit(Op::Store, &[27, 26]);
    // ID 28 would also occur as the literal BuiltIn GlobalInvocationId.
    emit(Op::IAdd, &[3, 31, 22, 18]);
    emit(Op::IMul, &[3, 29, 31, 18]);
    emit(Op::Nop, &[]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    words
}

/// Same dispatch in the older WorkgroupSize form. The literal LocalSize is a
/// placeholder. Read the composite's X component in the live multiply too.
pub fn composite_spirv() -> Vec<u32> {
    let mut original = compute_spirv();
    original[1] = 0x0001_0500;
    original[3] = 34;
    let mut words = original[..5].to_vec();
    for (_, op, w) in super::spv::instructions(&original) {
        match op.unwrap() {
            Op::ExecutionModeId => {
                words.extend([
                    (6 << 16) | Op::ExecutionMode as u32,
                    19,
                    ExecutionMode::LocalSize as u32,
                    1,
                    1,
                    1,
                ]);
                words.extend([
                    (4 << 16) | Op::Decorate as u32,
                    32,
                    D::BuiltIn as u32,
                    BuiltIn::WorkgroupSize as u32,
                ]);
            }
            Op::Function => {
                words.extend([
                    (6 << 16) | Op::SpecConstantComposite as u32,
                    4,
                    32,
                    18,
                    17,
                    17,
                ]);
                words.extend_from_slice(w);
            }
            Op::IMul if w[2] == 26 => {
                words.extend([(5 << 16) | Op::CompositeExtract as u32, 3, 33, 32, 0]);
                words.extend([w[0], 3, 26, 25, 33]);
            }
            _ => words.extend_from_slice(w),
        }
    }
    words
}

/// Fragment input UV at location 0. Fetch the full RGBA texel using either
/// legal Vulkan spelling of a combined image sampler at set 1, binding 4.
pub fn combined_fragment(aliases: bool) -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x0001_0400, 0, 24, 0];
    let mut emit = |op: Op, args: &[u32]| {
        words.push(((args.len() as u32 + 1) << 16) | op as u32);
        words.extend_from_slice(args);
    };
    emit(Op::Capability, &[spirv::Capability::Shader as u32]);
    emit(Op::MemoryModel, &[0, 1]);
    let mut entry = vec![
        ExecutionModel::Fragment as u32,
        16,
        u32::from_le_bytes(*b"fs\0\0"),
        7,
        9,
        13,
    ];
    if aliases {
        entry.push(15);
    }
    emit(Op::EntryPoint, &entry);
    emit(
        Op::ExecutionMode,
        &[16, ExecutionMode::OriginUpperLeft as u32],
    );
    emit(Op::Decorate, &[7, D::Location as u32, 0]);
    emit(Op::Decorate, &[9, D::Location as u32, 0]);
    for id in [13, 15].into_iter().take(if aliases { 2 } else { 1 }) {
        emit(Op::Decorate, &[id, D::DescriptorSet as u32, 1]);
        emit(Op::Decorate, &[id, D::Binding as u32, 4]);
    }
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeFloat, &[3, 32]);
    emit(Op::TypeVector, &[4, 3, 2]);
    emit(Op::TypeVector, &[5, 3, 4]);
    emit(Op::TypePointer, &[6, Space::Input as u32, 4]);
    emit(Op::Variable, &[6, 7, Space::Input as u32]);
    emit(Op::TypePointer, &[8, Space::Output as u32, 5]);
    emit(Op::Variable, &[8, 9, Space::Output as u32]);
    emit(Op::TypeImage, &[10, 3, 1, 0, 0, 0, 1, 0]);
    emit(Op::TypeSampledImage, &[11, 10]);
    emit(
        Op::TypePointer,
        &[
            12,
            Space::UniformConstant as u32,
            if aliases { 10 } else { 11 },
        ],
    );
    emit(Op::Variable, &[12, 13, Space::UniformConstant as u32]);
    if aliases {
        emit(Op::TypeSampler, &[14]);
        emit(Op::TypePointer, &[23, Space::UniformConstant as u32, 14]);
        emit(Op::Variable, &[23, 15, Space::UniformConstant as u32]);
    }
    emit(Op::Function, &[1, 16, 0, 2]);
    emit(Op::Label, &[17]);
    emit(Op::Load, &[4, 18, 7]);
    if aliases {
        emit(Op::Load, &[10, 19, 13]);
        emit(Op::Load, &[14, 20, 15]);
        emit(Op::SampledImage, &[11, 21, 19, 20]);
    } else {
        emit(Op::Load, &[11, 21, 13]);
    }
    emit(Op::ImageSampleImplicitLod, &[5, 22, 21, 18]);
    emit(Op::Store, &[9, 22]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    words
}
