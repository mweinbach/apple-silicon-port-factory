//! Original Vulkan block shader with both storage orders, aggregate copies,
//! dynamic column pointers, scalar stores and explicit padding.

use super::*;

pub fn block_layout() -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x00010500, 0, 68, 0];
    let mut e = |op: Op, args: &[u32]| {
        words.push(((args.len() as u32 + 1) << 16) | op as u32);
        words.extend_from_slice(args);
    };
    let u = Space::Uniform as u32;
    let b = Space::StorageBuffer as u32;
    let p = Space::PushConstant as u32;
    e(Op::Capability, &[spirv::Capability::Shader as u32]);
    e(Op::Capability, &[spirv::Capability::Int64 as u32]);
    e(Op::MemoryModel, &[0, 1]);
    e(
        Op::EntryPoint,
        &[
            ExecutionModel::GLCompute as u32,
            40,
            u32::from_le_bytes(*b"main"),
            0,
            26,
            27,
            28,
        ],
    );
    e(
        Op::ExecutionMode,
        &[40, ExecutionMode::LocalSize as u32, 1, 1, 1],
    );
    for (id, set) in [(26, 1), (27, 2)] {
        e(Op::Decorate, &[id, D::DescriptorSet as u32, set]);
        e(Op::Decorate, &[id, D::Binding as u32, 0]);
    }
    for (id, stride) in [(14, 48), (15, 16), (16, 16), (17, 16)] {
        e(Op::Decorate, &[id, D::ArrayStride as u32, stride]);
    }
    for (id, offsets) in [
        (18, &[0, 96, 128][..]),
        (19, &[0, 48, 80, 112, 124, 128]),
        (20, &[0]),
    ] {
        e(Op::Decorate, &[id, D::Block as u32]);
        for (i, &o) in offsets.iter().enumerate() {
            e(Op::MemberDecorate, &[id, i as u32, D::Offset as u32, o]);
        }
    }
    for (id, i, major) in [
        (18, 0, D::RowMajor),
        (18, 2, D::ColMajor),
        (19, 0, D::RowMajor),
        (19, 1, D::ColMajor),
    ] {
        e(Op::MemberDecorate, &[id, i, major as u32]);
        e(Op::MemberDecorate, &[id, i, D::MatrixStride as u32, 16]);
    }
    e(Op::TypeVoid, &[1]);
    e(Op::TypeFunction, &[2, 1]);
    e(Op::TypeInt, &[3, 32, 0]);
    e(Op::TypeInt, &[4, 64, 0]);
    e(Op::TypeFloat, &[5, 32]);
    e(Op::TypeVector, &[6, 5, 3]);
    e(Op::TypeMatrix, &[7, 6, 2]);
    for i in 0..6 {
        e(Op::Constant, &[3, 8 + i, i]);
    }
    e(Op::TypeArray, &[14, 7, 10]);
    e(Op::TypeArray, &[15, 5, 10]);
    e(Op::TypeArray, &[16, 4, 10]);
    e(Op::TypeRuntimeArray, &[17, 5]);
    // Reuse the same array type with different member layout decorations.
    e(Op::TypeStruct, &[18, 14, 15, 14]);
    e(Op::TypeStruct, &[19, 7, 7, 15, 6, 3, 17]); // output
    e(Op::TypeStruct, &[20, 16]); // 64-bit push indices at a 16-byte stride
    for (id, space, ty) in [
        (21, u, 18),
        (22, b, 19),
        (23, p, 20),
        (24, p, 4),
        (25, u, 7),
        (29, b, 7),
        (30, b, 6),
        (31, b, 5),
        (32, b, 3),
        (33, u, 15),
        (34, b, 15),
        (64, u, 5),
    ] {
        e(Op::TypePointer, &[id, space, ty]);
    }
    e(Op::Variable, &[21, 26, u]);
    e(Op::Variable, &[22, 27, b]);
    e(Op::Variable, &[23, 28, p]);
    for (i, f) in [-4f32, -5., -6., 88.].into_iter().enumerate() {
        e(Op::Constant, &[5, 35 + i as u32, f.to_bits()]);
    }
    e(Op::ConstantComposite, &[6, 39, 35, 36, 37]);
    e(Op::Function, &[1, 40, 0, 2]);
    e(Op::Label, &[41]);
    e(Op::AccessChain, &[24, 42, 28, 8, 8]);
    e(Op::AccessChain, &[24, 43, 28, 8, 9]);
    e(Op::Load, &[4, 44, 42]);
    e(Op::Load, &[4, 45, 43]);
    e(Op::UConvert, &[3, 46, 44]); // row
    e(Op::UConvert, &[3, 47, 45]); // column and matrix index
    e(Op::AccessChain, &[25, 48, 26, 8, 47]);
    e(Op::Load, &[7, 49, 48]);
    e(Op::AccessChain, &[29, 50, 27, 8]);
    e(Op::AccessChain, &[30, 51, 50, 47]); // form column pointer before store
    e(Op::Store, &[50, 49]);
    e(Op::Load, &[6, 52, 51]); // must observe just-stored matrix
    e(Op::AccessChain, &[30, 53, 27, 11]);
    e(Op::Store, &[53, 52]);
    e(Op::Store, &[51, 39]); // scatter a full column, then change one scalar
    e(Op::AccessChain, &[31, 54, 51, 46]);
    e(Op::Store, &[54, 38]);
    e(Op::AccessChain, &[29, 55, 27, 9]);
    e(Op::CopyMemory, &[55, 50]); // same logical matrix, different memory order
    e(Op::AccessChain, &[33, 56, 26, 9]);
    e(Op::AccessChain, &[34, 57, 27, 10]);
    e(Op::Load, &[15, 58, 56]);
    e(Op::Store, &[57, 58]); // copy entire padded array
    e(Op::ArrayLength, &[3, 59, 27, 5]);
    e(Op::AccessChain, &[32, 60, 27, 12]);
    e(Op::Store, &[60, 59]);
    e(Op::ISub, &[3, 61, 59, 9]);
    e(Op::AccessChain, &[31, 62, 27, 13, 61]);
    e(Op::Load, &[5, 63, 54]);
    e(Op::Store, &[62, 63]);
    e(Op::AccessChain, &[64, 65, 26, 10, 47, 47, 46]);
    e(Op::Load, &[5, 66, 65]);
    e(Op::AccessChain, &[31, 67, 27, 13, 8]);
    e(Op::Store, &[67, 66]);
    e(Op::Return, &[]);
    e(Op::FunctionEnd, &[]);
    words
}

/// Make a second calculation of the same scalar address after its store.
/// The last load must still read the written value. A fresh block, stronger
/// in-bounds promise or debug name prevents sharing the two calculations.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AddressCase {
    Same,
    Block,
    InBounds,
    Named,
    DifferentIndex,
}

pub fn repeated_address(case: AddressCase) -> Vec<u32> {
    let mut words = block_layout();
    words[3] = 73;
    let mut out = words[..5].to_vec();
    for (_, op, w) in super::super::spv::instructions(&words) {
        if case == AddressCase::Named && op == Some(Op::ExecutionMode) {
            out.extend_from_slice(w);
            out.extend([(3 << 16) | Op::Name as u32, 68, b'p' as u32]);
        } else if op == Some(Op::Load) && w[2] == 63 {
            if case == AddressCase::Block {
                out.extend([
                    (2 << 16) | Op::Branch as u32,
                    69,
                    (2 << 16) | Op::Label as u32,
                    69,
                ]);
            }
            let chain = if case == AddressCase::InBounds {
                Op::InBoundsAccessChain
            } else {
                Op::AccessChain
            };
            let row = if case == AddressCase::DifferentIndex {
                8
            } else {
                46
            };
            out.extend([(5 << 16) | chain as u32, 31, 68, 51, row]);
            out.extend([w[0], w[1], w[2], 68]);
            // Dead structure operations can be removed in every case.
            out.extend([(5 << 16) | Op::CompositeExtract as u32, 6, 70, 49, 0]);
            out.extend([(4 << 16) | Op::CopyObject as u32, 6, 71, 70]);
        } else {
            out.extend_from_slice(w);
        }
    }
    out
}
