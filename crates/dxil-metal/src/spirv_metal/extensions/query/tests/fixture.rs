//! A small Vulkan compute module with no producer dependency. The caller
//! initializes a query. A callee advances it and returns the committed type.
//! Binding 3:2 holds an optional GPU address at byte 0 and the result at 8.
//! The GPU tests validate the original words with spirv-val before importing.

use super::super::import::{literal, put};
use spirv::{Capability as Cap, Decoration as D, ExecutionModel, Op, StorageClass as Sc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Input {
    Descriptor,
    Pair,
    Long,
}

pub(super) fn module(input: Input, private: bool) -> Vec<u32> {
    use Op::*;
    let storage = if private { Sc::Private } else { Sc::Function } as u32;
    let mut words = vec![spirv::MAGIC_NUMBER, 0x00010300, 0, 64, 0];
    let mut add = |op, args: &[u32]| put(&mut words, op, args);
    add(Capability, &[Cap::RayQueryKHR as u32]); // implies Shader
    if input == Input::Long {
        add(Capability, &[Cap::Int64 as u32]);
    }
    add(Extension, &literal("SPV_KHR_ray_query"));
    add(MemoryModel, &[0, 1]);
    add(
        EntryPoint,
        &[
            &[ExecutionModel::GLCompute as u32, 30][..],
            &literal("main"),
        ]
        .concat(),
    );
    add(
        ExecutionMode,
        &[30, spirv::ExecutionMode::LocalSize as u32, 1, 1, 1],
    );
    add(Decorate, &[17, D::Block as u32]);
    add(MemberDecorate, &[17, 0, D::Offset as u32, 0]);
    add(MemberDecorate, &[17, 1, D::Offset as u32, 8]);
    add(Decorate, &[23, D::DescriptorSet as u32, 3]);
    add(Decorate, &[23, D::Binding as u32, 2]);
    if input == Input::Descriptor {
        add(Decorate, &[24, D::DescriptorSet as u32, 4]);
        add(Decorate, &[24, D::Binding as u32, 7]);
    }
    add(TypeVoid, &[1]);
    add(TypeBool, &[2]);
    add(TypeInt, &[3, 32, 0]);
    add(TypeFloat, &[4, 32]);
    add(TypeVector, &[5, 4, 3]);
    add(TypeRayQueryKHR, &[6]);
    add(TypeAccelerationStructureKHR, &[7]);
    if input == Input::Long {
        add(TypeInt, &[8, 64, 0]);
    } else {
        add(TypeVector, &[8, 3, 2]);
    }
    add(Constant, &[3, 9, 0]);
    add(Constant, &[3, 10, 1]);
    add(Constant, &[3, 11, 255]);
    add(Constant, &[4, 12, 0]);
    add(Constant, &[4, 13, 1f32.to_bits()]);
    add(ConstantComposite, &[5, 14, 12, 12, 12]);
    add(ConstantComposite, &[5, 15, 12, 12, 13]);
    add(Constant, &[4, 16, 10f32.to_bits()]);
    add(TypeStruct, &[17, 8, 3]);
    add(TypePointer, &[18, Sc::StorageBuffer as u32, 17]);
    add(TypePointer, &[19, Sc::StorageBuffer as u32, 8]);
    add(TypePointer, &[20, Sc::StorageBuffer as u32, 3]);
    add(TypePointer, &[21, storage, 6]);
    add(TypeFunction, &[22, 1]);
    add(Variable, &[18, 23, Sc::StorageBuffer as u32]);
    if input == Input::Descriptor {
        add(TypePointer, &[25, Sc::UniformConstant as u32, 7]);
        add(Variable, &[25, 24, Sc::UniformConstant as u32]);
    }
    if private {
        add(Variable, &[21, 32, storage]);
        add(TypeFunction, &[26, 3]);
    } else {
        add(TypeFunction, &[26, 3, 21]);
    }

    add(Function, &[1, 30, 0, 22]);
    add(Label, &[31]);
    if !private {
        add(Variable, &[21, 32, storage]);
    }
    if input == Input::Descriptor {
        add(Load, &[7, 34, 24]);
    } else {
        add(AccessChain, &[19, 35, 23, 9]);
        add(Load, &[8, 36, 35]);
        add(ConvertUToAccelerationStructureKHR, &[7, 34, 36]);
    }
    add(RayQueryInitializeKHR, &[32, 34, 10, 11, 14, 12, 15, 16]);
    if private {
        add(FunctionCall, &[3, 37, 40]);
    } else {
        add(FunctionCall, &[3, 37, 40, 32]);
    }
    add(AccessChain, &[20, 38, 23, 10]);
    add(Store, &[38, 37]);
    add(Return, &[]);
    add(FunctionEnd, &[]);

    add(Function, &[3, 40, 0, 26]);
    if !private {
        add(FunctionParameter, &[21, 41]);
    }
    add(Label, &[42]);
    let q = if private { 32 } else { 41 };
    add(RayQueryProceedKHR, &[2, 43, q]);
    add(RayQueryGetIntersectionTypeKHR, &[3, 44, q, 10]);
    add(ReturnValue, &[44]);
    add(FunctionEnd, &[]);
    words
}

pub(super) fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

// Exercise independent elements selected at run time. Initialize a visible
// ray in q[i], a masked ray in q[1-i], advance both, and return visible + 2*masked.
pub(super) fn indexed(private: bool) -> Vec<u32> {
    use Op::*;
    let storage = if private { Sc::Private } else { Sc::Function } as u32;
    let src = module(Input::Descriptor, private);
    let mut w = src[..5].to_vec();
    for (_, op, v) in super::instructions(&src) {
        match op.unwrap() {
            TypeFunction if v[1] == 22 => {
                put(&mut w, Constant, &[3, 45, 2]);
                put(&mut w, TypeArray, &[46, 6, 45]);
                put(&mut w, TypePointer, &[47, storage, 46]);
                w.extend_from_slice(v);
            }
            Variable if v[2] == 32 => put(&mut w, Variable, &[47, 32, storage]),
            RayQueryInitializeKHR => {
                put(&mut w, AccessChain, &[19, 48, 23, 9]);
                put(&mut w, Load, &[8, 49, 48]);
                put(&mut w, CompositeExtract, &[3, 50, 49, 0]);
                put(&mut w, ISub, &[3, 51, 10, 50]);
                put(&mut w, AccessChain, &[21, 52, 32, 50]);
                put(&mut w, InBoundsAccessChain, &[21, 53, 32, 51]);
                put(
                    &mut w,
                    RayQueryInitializeKHR,
                    &[52, 34, 10, 11, 14, 12, 15, 16],
                );
                put(
                    &mut w,
                    RayQueryInitializeKHR,
                    &[53, 34, 10, 9, 14, 12, 15, 16],
                );
            }
            FunctionCall => {
                put(&mut w, RayQueryProceedKHR, &[2, 54, 52]);
                put(&mut w, RayQueryProceedKHR, &[2, 55, 53]);
                put(&mut w, RayQueryGetIntersectionTypeKHR, &[3, 56, 52, 10]);
                put(&mut w, RayQueryGetIntersectionTypeKHR, &[3, 57, 53, 10]);
                put(&mut w, IMul, &[3, 58, 45, 57]);
                put(&mut w, IAdd, &[3, 37, 56, 58]);
            }
            FunctionEnd => {
                w.extend_from_slice(v);
                break;
            }
            _ => w.extend_from_slice(v),
        }
    }
    w
}
