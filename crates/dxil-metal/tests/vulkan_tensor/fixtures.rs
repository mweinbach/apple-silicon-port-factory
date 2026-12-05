//! Small authored SPIR-V inputs. IDs are deliberately different from bindings.

use spirv::{Capability, Decoration as D, ExecutionModel as Model, Op, StorageClass as Sc};

pub fn string(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.resize((bytes.len() + 4) & !3, 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

pub fn inst(w: &mut Vec<u32>, op: Op, a: &[u32]) {
    w.push(((a.len() + 1) as u32) << 16 | op as u32);
    w.extend_from_slice(a);
}

pub fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn change(w: &mut [u32], op: Op, which: usize, index: usize, value: u32) {
    let mut offset = 5;
    let mut n = 0;
    while offset < w.len() {
        if w[offset] & 0xffff == op as u32 {
            if n == which {
                w[offset + 1 + index] = value;
                return;
            }
            n += 1;
        }
        offset += (w[offset] >> 16) as usize;
    }
    panic!("missing {op:?}");
}

pub fn shader(model: Model) -> Vec<u32> {
    let vertex = model == Model::Vertex;
    let mut w = vec![spirv::MAGIC_NUMBER, 0x10500, 0, 80, 0];
    let mut p = |op, a: &[u32]| inst(&mut w, op, a);
    p(Op::Capability, &[Capability::Shader as u32]);
    p(Op::Capability, &[Capability::TensorsARM as u32]);
    p(Op::Extension, &string("SPV_ARM_tensors"));
    p(Op::MemoryModel, &[0, 1]);
    let mut entry = vec![model as u32, 40];
    entry.extend(string("copy_edges"));
    entry.extend([20, 21]);
    if vertex {
        entry.extend([61, 62]);
    }
    p(Op::EntryPoint, &entry);
    if model == Model::GLCompute {
        p(Op::ExecutionMode, &[40, 17, 1, 1, 1]);
    }
    if model == Model::Fragment {
        p(Op::ExecutionMode, &[40, 7]);
    }
    for (id, set, slot) in [(20, 3, 7), (21, 2, 9)] {
        p(Op::Decorate, &[id, D::DescriptorSet as u32, set]);
        p(Op::Decorate, &[id, D::Binding as u32, slot]);
    }
    p(Op::Decorate, &[20, D::NonWritable as u32]);
    p(Op::Decorate, &[21, D::NonReadable as u32]);
    if vertex {
        p(
            Op::Decorate,
            &[61, D::BuiltIn as u32, spirv::BuiltIn::Position as u32],
        );
        p(
            Op::Decorate,
            &[62, D::BuiltIn as u32, spirv::BuiltIn::PointSize as u32],
        );
    }
    p(Op::TypeVoid, &[1]);
    p(Op::TypeFunction, &[2, 1]);
    p(Op::TypeInt, &[3, 32, 1]);
    p(Op::TypeInt, &[4, 32, 0]);
    for (id, v) in [(5, 0), (6, 1), (7, 2), (8, 4), (9, -1), (10, -77)] {
        p(Op::Constant, &[3, id, v as u32]);
    }
    p(Op::Constant, &[4, 11, 0]);
    p(Op::Constant, &[4, 12, u32::MAX]);
    p(Op::TypeArray, &[13, 3, 7]);
    p(Op::TypeArray, &[14, 4, 7]);
    p(Op::TypeArray, &[15, 3, 8]);
    p(Op::TypeTensorARM, &[16, 3, 7]);
    p(Op::TypePointer, &[17, Sc::UniformConstant as u32, 16]);
    p(Op::Variable, &[17, 20, 0]);
    p(Op::Variable, &[17, 21, 0]);
    for (id, y, x) in [
        (22, 6, 9),
        (23, 5, 6),
        (24, 9, 5),
        (25, 6, 5),
        (26, 6, 6),
        (27, 6, 7),
    ] {
        p(Op::ConstantComposite, &[13, id, y, x]);
    }
    p(Op::ConstantComposite, &[14, 28, 11, 12]);
    if vertex {
        p(Op::TypeFloat, &[51, 32]);
        p(Op::TypeVector, &[52, 51, 4]);
        p(Op::TypePointer, &[53, Sc::Output as u32, 52]);
        p(Op::TypePointer, &[54, Sc::Output as u32, 51]);
        p(Op::Constant, &[51, 55, 0]);
        p(Op::Constant, &[51, 56, 1f32.to_bits()]);
        p(Op::ConstantComposite, &[52, 57, 55, 55, 55, 56]);
        p(Op::Variable, &[53, 61, Sc::Output as u32]);
        p(Op::Variable, &[54, 62, Sc::Output as u32]);
    }
    p(Op::Function, &[1, 40, 0, 2]);
    p(Op::Label, &[41]);
    p(Op::Load, &[16, 42, 20]);
    p(Op::Load, &[16, 43, 21]);
    // [-1,0,1,2] along the last axis, then write starting at column 1.
    p(Op::TensorReadARM, &[15, 44, 42, 22, 3, 10]);
    p(Op::TensorWriteARM, &[43, 23, 44, 1]);
    // Negative outer coordinate uses default replacement. Read the real width.
    p(Op::TensorReadARM, &[3, 45, 42, 24]);
    p(Op::TensorWriteARM, &[43, 25, 45]);
    p(Op::TensorQuerySizeARM, &[3, 46, 42, 6]);
    p(Op::TensorWriteARM, &[43, 26, 46]);
    // Unsigned MAX followed by more lanes must never wrap into column zero.
    p(Op::TensorReadARM, &[15, 47, 42, 28, 2, 10]);
    p(Op::TensorWriteARM, &[43, 27, 47]);
    if vertex {
        p(Op::Store, &[61, 57]);
        p(Op::Store, &[62, 56]);
    }
    p(Op::Return, &[]);
    p(Op::FunctionEnd, &[]);
    w
}
