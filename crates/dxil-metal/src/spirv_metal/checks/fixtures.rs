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

/// Two mat2 columns per array element occupy locations 3..=6. The integer
/// follows at 7. Only the fragment declares Flat on that member. The vertex
/// carries four distinct columns, so a transpose or a missing element is visible.
pub fn interface_block(vertex: bool) -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x00010300, 0, 60, 0];
    let mut op = |o: Op, w: &[u32]| {
        words.push((((w.len() + 1) as u32) << 16) | o as u32);
        words.extend_from_slice(w);
    };
    let io = if vertex { Space::Output } else { Space::Input } as u32;
    op(Op::Capability, &[spirv::Capability::Shader as u32]);
    op(Op::MemoryModel, &[0, 1]);
    let mut entry = vec![if vertex { 0 } else { 4 }, 1, 0x6e69616d, 0, 15, 16];
    if vertex {
        entry.push(17);
    }
    op(Op::EntryPoint, &entry);
    if !vertex {
        op(
            Op::ExecutionMode,
            &[1, ExecutionMode::OriginUpperLeft as u32],
        );
    }
    op(Op::Decorate, &[10, D::Block as u32]);
    op(Op::Decorate, &[15, D::Location as u32, 3]);
    if vertex {
        op(
            Op::Decorate,
            &[16, D::BuiltIn as u32, BuiltIn::Position as u32],
        );
        op(Op::Decorate, &[17, D::Location as u32, 2]);
    } else {
        op(Op::MemberDecorate, &[10, 1, D::Flat as u32]);
        op(Op::Decorate, &[16, D::Location as u32, 0]);
    }
    op(Op::TypeVoid, &[2]);
    op(Op::TypeFunction, &[3, 2]);
    op(Op::TypeFloat, &[4, 32]);
    op(Op::TypeVector, &[5, 4, 2]);
    op(Op::TypeVector, &[6, 4, 4]);
    op(Op::TypeMatrix, &[7, 5, 2]);
    op(Op::TypeInt, &[8, 32, 0]);
    op(Op::Constant, &[8, 18, 2]);
    op(Op::TypeArray, &[9, 7, 18]);
    op(Op::TypeStruct, &[10, 9, 8]);
    op(Op::TypePointer, &[11, io, 10]);
    op(Op::TypePointer, &[12, Space::Output as u32, 6]);
    op(Op::Variable, &[11, 15, io]);
    op(Op::Variable, &[12, 16, Space::Output as u32]);
    op(Op::Constant, &[4, 20, 0]);
    op(Op::Constant, &[4, 21, 1f32.to_bits()]);
    if vertex {
        op(Op::TypePointer, &[13, Space::Input as u32, 5]);
        op(Op::Variable, &[13, 17, Space::Input as u32]);
        op(Op::Constant, &[8, 22, 1]);
        for (id, x, y) in [(23, 21, 20), (24, 20, 20), (25, 20, 21), (26, 21, 21)] {
            op(Op::ConstantComposite, &[5, id, x, y]);
        }
        op(Op::ConstantComposite, &[7, 27, 23, 24]);
        op(Op::ConstantComposite, &[7, 28, 25, 26]);
        op(Op::ConstantComposite, &[9, 29, 27, 28]);
        op(Op::ConstantComposite, &[10, 30, 29, 22]);
    }
    op(Op::Function, &[2, 1, 0, 3]);
    op(Op::Label, &[31]);
    if vertex {
        op(Op::Load, &[5, 32, 17]);
        op(Op::CompositeConstruct, &[6, 33, 32, 20, 21]);
        op(Op::Store, &[16, 33]);
        op(Op::Store, &[15, 30]);
    } else {
        op(Op::Load, &[10, 32, 15]);
        op(Op::CompositeExtract, &[4, 33, 32, 0, 0, 0, 0]);
        op(Op::CompositeExtract, &[4, 34, 32, 0, 0, 1, 1]);
        op(Op::CompositeExtract, &[4, 35, 32, 0, 1, 0, 1]);
        op(Op::CompositeExtract, &[4, 36, 32, 0, 1, 1, 0]);
        op(Op::FMul, &[4, 37, 35, 36]);
        op(Op::CompositeExtract, &[8, 38, 32, 1]);
        op(Op::ConvertUToF, &[4, 39, 38]);
        op(Op::CompositeConstruct, &[6, 40, 33, 34, 37, 39]);
        op(Op::Store, &[16, 40]);
    }
    op(Op::Return, &[]);
    op(Op::FunctionEnd, &[]);
    words
}

/// Read a block into a structurally equivalent local aggregate with its own
/// nested array declaration. No pointer or layout is copied.
pub fn logical_fragment() -> Vec<u32> {
    use super::super::spv::{edit::Writer, instructions};
    let mut words = interface_block(false);
    words[1] = 0x0001_0400;
    let mut out = Writer::new(&words);
    for (_, op, w) in instructions(&words) {
        match op {
            Some(Op::Function) => {
                out.push(Op::TypeArray, &[41, 7, 18]).unwrap();
                out.push(Op::TypeStruct, &[42, 41, 8]).unwrap();
            }
            Some(Op::Load) => {
                out.push(Op::Load, &[10, 43, 15]).unwrap();
                out.push(Op::CopyLogical, &[42, 32, 43]).unwrap();
                continue;
            }
            _ => {}
        }
        out.copy(w);
    }
    out.finish()
}

/// Build the common storage ABI with the WGSL writer, then request the two
/// SPIR-V operations WGSL does not spell. Both forms go through spirv-val.
pub fn arithmetic_spirv(n: usize) -> Vec<u32> {
    use super::super::spv::{
        edit::{string, Writer},
        instructions,
    };
    let words = wgsl_spirv(&format!(
        r#"
        struct Data {{ a: mat{n}x{n}<f32>, b: mat{n}x{n}<f32>, x: vec4<i32>, y: vec4<i32>, z: vec4<i32> }}
        @group(0) @binding(0) var<storage,read_write> data: Data;
        @compute @workgroup_size(1) fn main() {{
            data.b = transpose(data.a);
            data.z = data.x ^ data.y;
        }}
    "#
    ));
    let glsl = instructions(&words)
        .find_map(|(_, o, w)| {
            (o == Some(Op::ExtInstImport) && string(&w[2..]).unwrap() == "GLSL.std.450")
                .then(|| w[1])
        })
        .unwrap();
    let mut out = Writer::new(&words);
    let mut replaced = [false; 2];
    for (_, o, w) in instructions(&words) {
        match o {
            Some(Op::Transpose) => {
                out.push(
                    Op::ExtInst,
                    &[
                        w[1],
                        w[2],
                        glsl,
                        spirv::GlslStd450Op::MatrixInverse as u32,
                        w[3],
                    ],
                )
                .unwrap();
                replaced[0] = true;
            }
            Some(Op::BitwiseXor) => {
                out.push(Op::SMod, &w[1..]).unwrap();
                replaced[1] = true;
            }
            _ => out.copy(w),
        }
    }
    assert_eq!(replaced, [true, true]);
    out.finish()
}

/// Project only the first explicit sample, with q=2. Keep an unprojected
/// explicit comparison and an implicit comparison as independent controls.
pub fn projected_depth() -> Vec<u32> {
    use super::super::spv::{edit::Writer, instructions};
    let words = wgsl_spirv(
        r#"
        @group(0) @binding(0) var tex: texture_depth_2d;
        @group(0) @binding(1) var samp: sampler_comparison;
        @fragment fn main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
            let uv=p.xy*0.5;
            let a=textureSampleCompareLevel(tex,samp,uv,0.75,vec2<i32>(1,0));
            let b=textureSampleCompareLevel(tex,samp,uv,0.75);
            let c=textureSampleCompare(tex,samp,uv,0.375);
            return vec4(a,b,c,1.);
        }
    "#,
    );
    let mut out = Writer::new(&words);
    let scalar = instructions(&words)
        .find(|(_, op, _)| *op == Some(Op::TypeFloat))
        .unwrap()
        .2[1];
    let v3 = out.id().unwrap();
    let q = out.id().unwrap();
    let mut projected = false;
    for (_, op, w) in instructions(&words) {
        if op == Some(Op::Function) && !projected {
            out.push(Op::TypeVector, &[v3, scalar, 3]).unwrap();
            out.push(Op::Constant, &[scalar, q, 2f32.to_bits()])
                .unwrap();
        }
        if op == Some(Op::ImageSampleDrefExplicitLod) && !projected {
            let mut args = w[1..].to_vec();
            args[3] = out.value(Op::CompositeConstruct, v3, &[w[4], q]).unwrap();
            out.push(Op::ImageSampleProjDrefExplicitLod, &args).unwrap();
            projected = true;
        } else {
            out.copy(w);
        }
    }
    assert!(projected);
    out.finish()
}

/// Two native triangle weights, with no per-vertex attributes. This isolates
/// the barycentric hardware capability from Metal 4 vertex_value support.
pub fn paired_weights() -> Vec<u32> {
    use super::super::spv::edit::Writer;
    let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x10300, 0, 32, 0]);
    let mut op = |o: Op, args: &[u32]| w.push(o, args).unwrap();
    op(Op::Capability, &[spirv::Capability::Shader as u32]);
    op(
        Op::Capability,
        &[spirv::Capability::FragmentBarycentricKHR as u32],
    );
    let ext = b"SPV_KHR_fragment_shader_barycentric\0";
    op(
        Op::Extension,
        &ext.chunks(4)
            .map(|b| {
                let mut x = [0; 4];
                x[..b.len()].copy_from_slice(b);
                u32::from_le_bytes(x)
            })
            .collect::<Vec<_>>(),
    );
    op(Op::MemoryModel, &[0, 1]);
    op(Op::EntryPoint, &[4, 1, 0x6e69616d, 0, 10, 11, 12]);
    op(
        Op::ExecutionMode,
        &[1, ExecutionMode::OriginUpperLeft as u32],
    );
    op(
        Op::Decorate,
        &[10, D::BuiltIn as u32, BuiltIn::BaryCoordKHR as u32],
    );
    op(
        Op::Decorate,
        &[11, D::BuiltIn as u32, BuiltIn::BaryCoordNoPerspKHR as u32],
    );
    op(Op::Decorate, &[12, D::Location as u32, 0]);
    op(Op::TypeVoid, &[2]);
    op(Op::TypeFunction, &[3, 2]);
    op(Op::TypeFloat, &[4, 32]);
    op(Op::TypeVector, &[5, 4, 3]);
    op(Op::TypeVector, &[6, 4, 4]);
    op(Op::TypePointer, &[7, 1, 5]);
    op(Op::TypePointer, &[8, 3, 6]);
    op(Op::Variable, &[7, 10, 1]);
    op(Op::Variable, &[7, 11, 1]);
    op(Op::Variable, &[8, 12, 3]);
    op(Op::Function, &[2, 1, 0, 3]);
    op(Op::Label, &[13]);
    op(Op::Load, &[5, 14, 10]);
    op(Op::Load, &[5, 15, 11]);
    op(Op::VectorShuffle, &[6, 16, 14, 15, 0, 1, 3, 4]);
    op(Op::Store, &[12, 16]);
    op(Op::Return, &[]);
    op(Op::FunctionEnd, &[]);
    w.finish()
}

/// Two variables share the same logical block, including its member Flat
/// decoration, but occupy disjoint location ranges. Reverse the second pair
/// of matrices so a read of the first variable cannot satisfy the oracle.
pub fn relocated_block(vertex: bool) -> Vec<u32> {
    use super::super::spv::{edit::Writer, instructions};
    let words = interface_block(vertex);
    let mut out = Writer::new(&words);
    for (_, op, w) in instructions(&words) {
        match op {
            Some(Op::EntryPoint) => {
                let mut args = w[1..].to_vec();
                args.push(44);
                out.push(Op::EntryPoint, &args).unwrap();
                continue;
            }
            Some(Op::TypeVoid) => out
                .push(Op::Decorate, &[44, D::Location as u32, 8])
                .unwrap(),
            Some(Op::Function) => {
                let space = if vertex { Space::Output } else { Space::Input };
                out.push(Op::Variable, &[11, 44, space as u32]).unwrap();
                if vertex {
                    out.push(Op::ConstantComposite, &[9, 45, 28, 27]).unwrap();
                    out.push(Op::ConstantComposite, &[10, 46, 45, 22]).unwrap();
                }
            }
            Some(Op::Store) if vertex && w[1] == 15 => out.push(Op::Store, &[44, 46]).unwrap(),
            Some(Op::Load) if !vertex => {
                out.push(Op::Load, &[10, 47, 15]).unwrap();
                out.push(Op::Load, &[10, 32, 44]).unwrap();
                continue;
            }
            Some(Op::CompositeExtract) if !vertex && w[2] == 38 => {
                out.push(Op::CompositeExtract, &[8, 38, 47, 1]).unwrap();
                continue;
            }
            _ => {}
        }
        out.copy(w);
    }
    out.finish()
}

/// Exchange -7 into (0,1), then exchange the old value into (1,0).
/// Discarding the second return value must retain the write side effect.
pub fn signed_exchange(ordered: bool) -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x00010500, 0, 21, 0];
    let mut emit = |op: Op, args: &[u32]| {
        words.push(((args.len() as u32 + 1) << 16) | op as u32);
        words.extend_from_slice(args);
    };
    emit(Op::Capability, &[spirv::Capability::Shader as u32]);
    emit(Op::MemoryModel, &[0, 1]);
    emit(
        Op::EntryPoint,
        &[
            ExecutionModel::GLCompute as u32,
            14,
            u32::from_le_bytes(*b"main"),
            0,
            8,
        ],
    );
    emit(
        Op::ExecutionMode,
        &[14, ExecutionMode::LocalSize as u32, 1, 1, 1],
    );
    emit(Op::Decorate, &[8, D::DescriptorSet as u32, 1]);
    emit(Op::Decorate, &[8, D::Binding as u32, 3]);
    emit(Op::TypeVoid, &[1]);
    emit(Op::TypeFunction, &[2, 1]);
    emit(Op::TypeInt, &[3, 32, 1]);
    emit(Op::TypeVector, &[4, 3, 2]);
    emit(
        Op::TypeImage,
        &[
            5,
            3,
            spirv::Dim::Dim2D as u32,
            0,
            0,
            0,
            2,
            spirv::ImageFormat::R32i as u32,
        ],
    );
    emit(Op::TypePointer, &[6, Space::UniformConstant as u32, 5]);
    emit(Op::TypePointer, &[7, Space::Image as u32, 3]);
    emit(Op::Variable, &[6, 8, Space::UniformConstant as u32]);
    emit(Op::Constant, &[3, 9, 0]);
    emit(Op::Constant, &[3, 10, 1]); // Device
    emit(Op::Constant, &[3, 11, -7i32 as u32]);
    emit(Op::ConstantComposite, &[4, 12, 9, 10]);
    emit(Op::ConstantComposite, &[4, 13, 10, 9]);
    let semantics = if ordered {
        use spirv::MemorySemantics as S;
        emit(
            Op::Constant,
            &[3, 20, (S::ACQUIRE_RELEASE | S::IMAGE_MEMORY).bits()],
        );
        20
    } else {
        9
    };
    emit(Op::Function, &[1, 14, 0, 2]);
    emit(Op::Label, &[15]);
    emit(Op::ImageTexelPointer, &[7, 16, 8, 12, 9]);
    emit(Op::AtomicExchange, &[3, 17, 16, 10, semantics, 11]);
    emit(Op::ImageTexelPointer, &[7, 18, 8, 13, 9]);
    emit(Op::AtomicExchange, &[3, 19, 18, 10, semantics, 17]);
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    words
}

/// Storage writes make the ordering of a failed depth test observable.
pub fn depth_side_effects(early: bool) -> Vec<u32> {
    let mode = if early {
        "@early_depth_test(force)"
    } else {
        ""
    };
    wgsl_spirv(&format!(
        r#"
        @group(0) @binding(0) var<storage,read_write> count: atomic<u32>;
        @fragment {mode} fn main() -> @location(0) vec4<f32> {{
            atomicAdd(&count, 1u);
            return vec4(1.);
        }}
    "#
    ))
}

mod layout;
pub use layout::{block_layout, repeated_address, AddressCase};
