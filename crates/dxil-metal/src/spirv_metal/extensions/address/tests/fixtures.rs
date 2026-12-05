//! Authored SPIR-V. Keep these independent of shader tools in the ordinary
//! tests. The opt-in tests run the Vulkan validator on the exact same bytes.

use super::*;
use spirv::{ExecutionMode, ExecutionModel, StorageClass};

const PUSH: u32 = StorageClass::PushConstant as u32;
const ALIGNED: u32 = spirv::MemoryAccess::ALIGNED.bits();
const OFFSET: u32 = D::Offset as u32;

fn module(stage: ExecutionModel, interfaces: &[u32]) -> Vec<u32> {
    let mut words = vec![spirv::MAGIC_NUMBER, 0x0001_0500, 0, 128, 0];
    for cap in [
        spirv::Capability::Shader as u32,
        spirv::Capability::Int64 as u32,
        CAP,
    ] {
        push(&mut words, Op::Capability, &[cap]);
    }
    push(
        &mut words,
        Op::MemoryModel,
        &[MODEL, spirv::MemoryModel::GLSL450 as u32],
    );
    let mut entry = vec![stage as u32, 100, u32::from_le_bytes(*b"main"), 0];
    entry.extend_from_slice(interfaces);
    push(&mut words, Op::EntryPoint, &entry);
    if stage == ExecutionModel::Fragment {
        push(
            &mut words,
            Op::ExecutionMode,
            &[100, ExecutionMode::OriginUpperLeft as u32],
        );
    } else {
        push(
            &mut words,
            Op::ExecutionMode,
            &[100, ExecutionMode::LocalSize as u32, 1, 1, 1],
        );
    }
    words
}

fn types(w: &mut Vec<u32>) {
    push(w, Op::TypeVoid, &[1]);
    push(w, Op::TypeFunction, &[2, 1]);
    push(w, Op::TypeInt, &[3, 32, 0]);
    push(w, Op::TypeInt, &[4, 64, 0]);
    push(w, Op::TypeFloat, &[5, 32]);
    push(w, Op::Constant, &[3, 6, 0]);
    push(w, Op::Constant, &[3, 7, 1]);
}

fn begin(w: &mut Vec<u32>) {
    push(w, Op::Function, &[1, 100, 0, 2]);
    push(w, Op::Label, &[101]);
}

fn end(mut w: Vec<u32>) -> Vec<u32> {
    push(&mut w, Op::Return, &[]);
    push(&mut w, Op::FunctionEnd, &[]);
    w
}

// Index a low/high pair with a signed element count (stored as u32), call a
// helper, and round-trip the destination pointer through a separate buffer.
// SpecId 6 controls a second read that can observe the first data write.
pub fn alias() -> Vec<u32> {
    let mut w = module(ExecutionModel::GLCompute, &[20]);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Decorate, &[10, D::ArrayStride as u32, 12]);
    e(Op::Decorate, &[12, D::Block as u32]);
    e(Op::MemberDecorate, &[12, 0, OFFSET, 0]);
    e(Op::MemberDecorate, &[12, 1, OFFSET, 8]);
    e(Op::MemberDecorate, &[12, 2, OFFSET, 16]);
    e(Op::Decorate, &[17, D::SpecId as u32, 5]);
    e(Op::Decorate, &[18, D::SpecId as u32, 6]);
    e(Op::Decorate, &[31, D::Aliased as u32]);
    e(Op::Decorate, &[73, D::Aliased as u32]);
    e(Op::Decorate, &[74, D::Aliased as u32]);
    types(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::TypePointer, &[10, PHYSICAL, 3]);
    e(Op::TypeVector, &[11, 3, 2]);
    e(Op::TypeStruct, &[12, 11, 4, 4]);
    e(Op::TypePointer, &[13, PUSH, 12]);
    e(Op::TypePointer, &[14, PUSH, 11]);
    e(Op::TypePointer, &[15, PUSH, 4]);
    e(Op::TypeBool, &[16]);
    e(Op::SpecConstant, &[3, 17, u32::MAX]);
    e(Op::SpecConstantTrue, &[16, 18]);
    e(Op::TypeFunction, &[19, 3, 10]);
    e(Op::Variable, &[13, 20, PUSH]);
    e(Op::TypePointer, &[21, PHYSICAL, 10]);
    e(Op::Constant, &[3, 22, 2]);
    e(Op::TypeFunction, &[70, 10, 10, 10, 3]);
    e(Op::Constant, &[3, 71, 2000]);
    e(Op::Function, &[3, 30, 0, 19]);
    e(Op::FunctionParameter, &[10, 31]);
    e(Op::Label, &[32]);
    e(Op::Load, &[3, 33, 31, ALIGNED, 4]);
    e(Op::ReturnValue, &[33]);
    e(Op::FunctionEnd, &[]);
    // Return a pointer via both dynamic selection and a control-flow merge.
    // The choice depends on a value read from device memory.
    e(Op::Function, &[10, 72, 0, 70]);
    e(Op::FunctionParameter, &[10, 73]);
    e(Op::FunctionParameter, &[10, 74]);
    e(Op::FunctionParameter, &[3, 75]);
    e(Op::Label, &[76]);
    e(Op::ULessThan, &[16, 77, 75, 71]);
    e(Op::Select, &[10, 81, 77, 73, 74]);
    e(Op::CopyObject, &[10, 82, 81]);
    e(Op::SelectionMerge, &[80, 0]);
    e(Op::BranchConditional, &[77, 78, 79]);
    e(Op::Label, &[78]);
    e(Op::PtrAccessChain, &[10, 87, 82, 22]);
    e(Op::Branch, &[80]);
    e(Op::Label, &[79]);
    e(Op::PtrAccessChain, &[10, 88, 82, 7]);
    e(Op::Branch, &[80]);
    e(Op::Label, &[80]);
    e(Op::Phi, &[10, 83, 87, 78, 88, 79]);
    e(Op::ReturnValue, &[83]);
    e(Op::FunctionEnd, &[]);
    begin(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::AccessChain, &[14, 40, 20, 6]);
    e(Op::Load, &[11, 41, 40]);
    e(Op::Bitcast, &[10, 42, 41]);
    e(Op::PtrAccessChain, &[10, 43, 42, 17]);
    e(Op::AccessChain, &[15, 44, 20, 7]);
    e(Op::Load, &[4, 45, 44]);
    e(Op::ConvertUToPtr, &[10, 46, 45]);
    e(Op::ConvertPtrToU, &[4, 47, 46]);
    e(Op::ConvertUToPtr, &[10, 48, 47]);
    e(Op::Bitcast, &[11, 49, 48]);
    e(Op::Bitcast, &[10, 50, 49]);
    e(Op::AccessChain, &[15, 57, 20, 22]);
    e(Op::Load, &[4, 58, 57]);
    e(Op::ConvertUToPtr, &[21, 59, 58]);
    e(Op::Store, &[59, 50, ALIGNED, 8]);
    e(Op::Load, &[10, 60, 59, ALIGNED, 8]);
    e(Op::FunctionCall, &[3, 51, 30, 43]);
    e(Op::IAdd, &[3, 52, 51, 7]);
    e(Op::Store, &[60, 52, ALIGNED, 4]);
    e(Op::SelectionMerge, &[54, 0]);
    e(Op::BranchConditional, &[18, 53, 54]);
    e(Op::Label, &[53]);
    e(Op::FunctionCall, &[3, 55, 30, 43]);
    e(Op::PtrAccessChain, &[10, 56, 50, 7]);
    e(Op::Store, &[56, 55, ALIGNED, 4]);
    e(Op::Branch, &[54]);
    e(Op::Label, &[54]);
    e(Op::FunctionCall, &[10, 85, 72, 60, 43, 51]);
    e(Op::Store, &[85, 52, ALIGNED, 4]);
    end(w)
}

// Scalar layout. Copy an array of packed {float3, float3, uint} records,
// leaving stride padding intact. Move a row-major 2x3 matrix into column-major
// storage. Load its last column through a separate chain and store at offset 4.
pub fn packed() -> Vec<u32> {
    let mut w = module(ExecutionModel::GLCompute, &[26]);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Decorate, &[9, D::SpecId as u32, 7]);
    for (i, offset) in [0, 12, 24].into_iter().enumerate() {
        e(Op::MemberDecorate, &[13, i as u32, OFFSET, offset]);
    }
    e(Op::Decorate, &[14, D::ArrayStride as u32, 32]);
    for (id, major, stride) in [(15, D::RowMajor, 12), (16, D::ColMajor, 16)] {
        e(Op::Decorate, &[id, D::Block as u32]);
        e(Op::MemberDecorate, &[id, 0, OFFSET, 16]);
        e(Op::MemberDecorate, &[id, 1, OFFSET, 64]);
        e(Op::MemberDecorate, &[id, 0, major as u32]);
        e(Op::MemberDecorate, &[id, 0, D::MatrixStride as u32, stride]);
    }
    e(Op::MemberDecorate, &[16, 2, OFFSET, 4]);
    e(Op::Decorate, &[23, D::Block as u32]);
    e(Op::MemberDecorate, &[23, 0, OFFSET, 0]);
    e(Op::MemberDecorate, &[23, 1, OFFSET, 8]);
    types(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::SpecConstant, &[3, 9, 1]);
    e(Op::SpecConstantOp, &[3, 10, Op::IAdd as u32, 9, 7]);
    e(Op::TypeVector, &[11, 5, 3]);
    e(Op::TypeMatrix, &[12, 11, 2]);
    e(Op::TypeStruct, &[13, 11, 11, 3]);
    e(Op::TypeArray, &[14, 13, 10]);
    e(Op::TypeStruct, &[15, 12, 14]);
    e(Op::TypeStruct, &[16, 12, 14, 11]);
    for (id, base) in [(17, 15), (18, 16), (19, 12), (20, 14), (21, 11)] {
        e(Op::TypePointer, &[id, PHYSICAL, base]);
    }
    e(Op::Constant, &[3, 22, 2]);
    e(Op::TypeStruct, &[23, 17, 18]);
    e(Op::TypePointer, &[24, PUSH, 23]);
    e(Op::Variable, &[24, 26, PUSH]);
    e(Op::TypeStruct, &[27, 11, 11, 3]);
    e(Op::TypeArray, &[28, 27, 10]);
    begin(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Load, &[23, 30, 26]);
    e(Op::CompositeExtract, &[17, 31, 30, 0]);
    e(Op::CompositeExtract, &[18, 32, 30, 1]);
    e(Op::AccessChain, &[19, 33, 31, 6]);
    e(Op::AccessChain, &[19, 34, 32, 6]);
    e(Op::Load, &[12, 35, 33, ALIGNED, 4]);
    e(Op::Store, &[34, 35, ALIGNED, 4]);
    e(Op::AccessChain, &[21, 36, 31, 6, 7]);
    e(Op::AccessChain, &[21, 37, 32, 22]);
    e(Op::Load, &[11, 38, 36, ALIGNED, 4]);
    e(Op::Store, &[37, 38, ALIGNED, 4]);
    e(Op::AccessChain, &[20, 39, 31, 7]);
    e(Op::AccessChain, &[20, 40, 32, 7]);
    e(Op::Load, &[14, 41, 39, ALIGNED, 4]);
    e(Op::CopyLogical, &[28, 42, 41]);
    e(Op::CopyLogical, &[14, 43, 42]);
    e(Op::Store, &[40, 43, ALIGNED, 4]);
    end(w)
}

// Each fragment fetches a color through a physical pointer. Its alignment
// promise is only four bytes, so a native float4* dereference would be wrong.
pub fn fragment() -> Vec<u32> {
    let mut w = module(ExecutionModel::Fragment, &[20, 21, 22]);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Decorate, &[11, D::ArrayStride as u32, 16]);
    e(Op::Decorate, &[12, D::Block as u32]);
    e(Op::MemberDecorate, &[12, 0, OFFSET, 0]);
    e(
        Op::Decorate,
        &[21, D::BuiltIn as u32, spirv::BuiltIn::FragCoord as u32],
    );
    e(Op::Decorate, &[22, D::Location as u32, 0]);
    types(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::TypeVector, &[10, 5, 4]);
    e(Op::TypePointer, &[11, PHYSICAL, 10]);
    e(Op::TypeStruct, &[12, 11]);
    e(Op::TypePointer, &[13, PUSH, 12]);
    e(Op::TypePointer, &[14, StorageClass::Input as u32, 10]);
    e(Op::TypePointer, &[15, StorageClass::Output as u32, 10]);
    e(Op::Constant, &[3, 16, 4]);
    e(Op::Variable, &[13, 20, PUSH]);
    e(Op::Variable, &[14, 21, StorageClass::Input as u32]);
    e(Op::Variable, &[15, 22, StorageClass::Output as u32]);
    begin(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Load, &[12, 30, 20]);
    e(Op::CompositeExtract, &[11, 31, 30, 0]);
    e(Op::Load, &[10, 32, 21]);
    e(Op::CompositeExtract, &[5, 33, 32, 0]);
    e(Op::CompositeExtract, &[5, 34, 32, 1]);
    e(Op::ConvertFToU, &[3, 35, 33]);
    e(Op::ConvertFToU, &[3, 36, 34]);
    e(Op::IMul, &[3, 37, 36, 16]);
    e(Op::IAdd, &[3, 38, 37, 35]);
    e(Op::PtrAccessChain, &[11, 39, 31, 38]);
    e(Op::Load, &[10, 40, 39, ALIGNED, 4]);
    e(Op::Store, &[22, 40]);
    end(w)
}

// The second address in a push array points to a recursive node. Copy its
// values to the node named by its link. The two 16-bit fields have holes on
// either side, so any over-wide transfer changes the destination guards.
pub fn linked(stride: u32) -> Vec<u32> {
    let mut w = module(ExecutionModel::GLCompute, &[20]);
    for cap in [
        spirv::Capability::Int16,
        spirv::Capability::Float16,
        spirv::Capability::StorageBuffer16BitAccess,
    ] {
        w.splice(5..5, [(2 << 16) | Op::Capability as u32, cap as u32]);
    }
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::Decorate, &[11, D::Block as u32]);
    for (i, offset) in [0, 10, 12, 16].into_iter().enumerate() {
        e(Op::MemberDecorate, &[11, i as u32, OFFSET, offset]);
    }
    e(Op::Decorate, &[15, D::ArrayStride as u32, stride]);
    e(Op::Decorate, &[16, D::Block as u32]);
    e(Op::MemberDecorate, &[16, 0, OFFSET, 0]);
    types(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::TypeInt, &[12, 16, 0]);
    e(Op::TypeFloat, &[13, 16]);
    e(Op::TypeForwardPointer, &[10, PHYSICAL]);
    e(Op::TypeStruct, &[11, 10, 12, 13, 4]);
    e(Op::TypePointer, &[10, PHYSICAL, 11]);
    e(Op::Constant, &[3, 14, 2]);
    e(Op::TypeArray, &[15, 10, 14]);
    e(Op::TypeStruct, &[16, 15]);
    e(Op::TypePointer, &[17, PUSH, 16]);
    e(Op::TypePointer, &[18, PUSH, 10]);
    e(Op::Variable, &[17, 20, PUSH]);
    begin(&mut w);
    let mut e = |op, a: &[u32]| push(&mut w, op, a);
    e(Op::AccessChain, &[18, 30, 20, 6, 7]);
    e(Op::Load, &[10, 31, 30]);
    e(Op::Load, &[11, 32, 31, ALIGNED, 8]);
    e(Op::CompositeExtract, &[10, 33, 32, 0]);
    e(Op::Store, &[33, 32, ALIGNED, 8]);
    end(w)
}
