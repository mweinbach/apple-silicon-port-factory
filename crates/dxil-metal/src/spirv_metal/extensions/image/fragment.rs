//! Import the original fragment body unchanged. A typed Naga entry wrapper
//! derives its built-in arguments from the physical draw for this region.

use std::collections::BTreeSet;

use naga::{
    BinaryOperator as Bin, Binding, Expression as E, Function, Handle, Module, Scalar, ScalarKind,
    Span, Statement, Type, TypeInner as T, VectorSize as V,
};
use spirv::{BuiltIn, Capability as C, Decoration as D, ExecutionMode, ExecutionModel, Op};

use super::{
    instructions, invalid, unsupported, Error, Extension, ExtensionOutput, FragmentBuiltin,
    FragmentContract, Writer, FRAGMENT_REGIONS,
};
use crate::spirv_metal::{spv::edit::string_end, MetalSlot, ResourceAccess};

// Internal only. Forbid collisions before using either sentinel. Neither
// appears as a user input or a Vulkan resource in the returned reflection.
const LOCATION: u32 = u32::MAX;
const REGION: naga::ResourceBinding = naga::ResourceBinding {
    group: u32::MAX,
    binding: u32::MAX,
};

pub(super) fn lower(words: &mut Vec<u32>) -> Result<FragmentBuiltin, Error> {
    let mut out = Writer::new(words);
    let (mut cap, mut ext, mut builtin) = (None, None, None);
    let (mut entry, mut origin) = (None, None);
    let mut inputs = BTreeSet::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Capability), [_, value]) => {
                let kind = match C::from_u32(*value) {
                    Some(C::FragmentShadingRateKHR) => FragmentBuiltin::ShadingRateKHR,
                    Some(C::FragmentDensityEXT) => FragmentBuiltin::FragSizeEXT,
                    Some(
                        C::Shader
                        | C::StorageImageExtendedFormats
                        | C::ImageQuery
                        | C::ImageGatherExtended
                        | C::SparseResidency,
                    ) => {
                        out.copy(w);
                        continue;
                    }
                    _ => {
                        return Err(unsupported(format!(
                            "fragment regions with capability {value}"
                        )))
                    }
                };
                if cap.replace(kind).is_some() {
                    return Err(unsupported(
                        "multiple fragment rate or density capabilities",
                    ));
                }
            }
            (Some(Op::Extension), [_, name @ ..]) => {
                let bytes: Vec<_> = name.iter().flat_map(|w| w.to_le_bytes()).collect();
                let kind = match bytes.split(|&b| b == 0).next() {
                    Some(b"SPV_KHR_fragment_shading_rate") => FragmentBuiltin::ShadingRateKHR,
                    Some(b"SPV_EXT_fragment_invocation_density") => FragmentBuiltin::FragSizeEXT,
                    _ => {
                        out.copy(w);
                        continue;
                    }
                };
                let n = bytes
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| invalid("unterminated fragment extension"))?;
                if bytes.len() != (n + 1).next_multiple_of(4)
                    || bytes[n..].iter().any(|&b| b != 0)
                    || ext.replace(kind).is_some()
                {
                    return Err(invalid("bad fragment extension declaration"));
                }
            }
            (Some(Op::EntryPoint), [_, stage, id, tail @ ..]) => {
                if *stage != ExecutionModel::Fragment as u32 || entry.is_some() {
                    return Err(unsupported("fragment regions require one fragment entry"));
                }
                entry = Some((*id, &tail[string_end(tail)?..]));
                out.copy(w);
            }
            (Some(Op::Variable), [_, _, id, class, ..])
                if *class == spirv::StorageClass::Input as u32 =>
            {
                inputs.insert(*id);
                out.copy(w);
            }
            (Some(Op::ExecutionMode), [_, id, mode])
                if *mode == ExecutionMode::OriginUpperLeft as u32 =>
            {
                if origin.replace(*id).is_some() {
                    return Err(invalid("duplicate fragment origin"));
                }
                out.copy(w);
            }
            (Some(Op::ExecutionMode | Op::ExecutionModeId), _) => {
                return Err(unsupported(
                    "fragment regions require single-sample upper-left rasterization",
                ))
            }
            // A terminating block need not make later statements divergent.
            // The IR uniformity flag alone cannot establish full coverage.
            (Some(Op::Kill | Op::TerminateInvocation | Op::DemoteToHelperInvocation), _) => {
                return Err(unsupported(
                    "fragment regions cannot discard or demote invocations",
                ))
            }
            (Some(Op::Decorate), [_, id, decoration, value])
                if *decoration == D::BuiltIn as u32 =>
            {
                let kind = match BuiltIn::from_u32(*value) {
                    Some(BuiltIn::ShadingRateKHR) => FragmentBuiltin::ShadingRateKHR,
                    Some(BuiltIn::FragSizeEXT) => FragmentBuiltin::FragSizeEXT,
                    Some(BuiltIn::FragCoord | BuiltIn::FrontFacing) => {
                        out.copy(w);
                        continue;
                    }
                    _ => {
                        return Err(unsupported(format!(
                            "fragment regions with built-in {value}"
                        )))
                    }
                };
                if builtin.replace((kind, *id)).is_some() {
                    return Err(unsupported("multiple fragment rate inputs"));
                }
                out.push(Op::Decorate, &[*id, D::Location as u32, LOCATION])?;
            }
            (Some(Op::MemberDecorate), [_, _, _, d, ..]) if *d == D::BuiltIn as u32 => {
                return Err(unsupported("fragment region built-ins in interface blocks"))
            }
            (Some(Op::MemberDecorate), [_, _, _, d, LOCATION]) if *d == D::Location as u32 => {
                return Err(invalid("reserved fragment region interface collision"))
            }
            (Some(Op::Decorate), [_, _, d, LOCATION])
                if *d == D::Location as u32 || *d == D::DescriptorSet as u32 =>
            {
                return Err(invalid("reserved fragment region interface collision"))
            }
            (Some(Op::TypeImage), [_, _, _, dim, ..])
                if *dim == spirv::Dim::DimSubpassData as u32 =>
            {
                return Err(unsupported(
                    "fragment regions cannot read input attachments",
                ))
            }
            _ => out.copy(w),
        }
    }
    let (kind, id) =
        builtin.ok_or_else(|| unsupported("expected ShadingRateKHR or FragSizeEXT input"))?;
    let (function, interface) = entry.ok_or_else(|| invalid("missing fragment entry"))?;
    if origin != Some(function) || !inputs.contains(&id) || !interface.contains(&id) {
        return Err(invalid(
            "expected an upper-left fragment entry with the built-in as input",
        ));
    }
    if cap != Some(kind) || ext != Some(kind) {
        return Err(invalid(
            "fragment built-in does not match its capability and extension",
        ));
    }
    *words = out.finish();
    Ok(kind)
}

fn region_input(binding: &Option<Binding>) -> bool {
    matches!(
        binding,
        Some(Binding::Location {
            location: LOCATION,
            ..
        })
    )
}

fn position(binding: &Option<Binding>) -> bool {
    matches!(
        binding,
        Some(Binding::BuiltIn(naga::BuiltIn::Position { .. }))
    )
}

fn pair(vector: Handle<E>, first: usize) -> E {
    use naga::SwizzleComponent::*;
    let xyzw = [X, Y, Z, W];
    E::Swizzle {
        size: V::Bi,
        vector,
        pattern: [xyzw[first], xyzw[first + 1], X, X],
    }
}

impl Extension for FragmentBuiltin {
    fn after_import(&self, m: &mut Module) -> Result<(), Error> {
        let [ep] = m.entry_points.as_mut_slice() else {
            return Err(unsupported(
                "fragment regions require exactly one fragment entry",
            ));
        };
        let span = Span::default();
        let mut inner = std::mem::take(&mut ep.function);
        let mut inputs = inner
            .arguments
            .iter()
            .enumerate()
            .filter(|(_, a)| region_input(&a.binding));
        let (index, arg) = inputs
            .next()
            .ok_or_else(|| invalid("missing fragment built-in input"))?;
        if inputs.next().is_some() {
            return Err(invalid("missing or ambiguous fragment built-in input"));
        }
        let scalar = match (self, &m.types[arg.ty].inner) {
            (Self::ShadingRateKHR, T::Scalar(s))
            | (
                Self::FragSizeEXT,
                T::Vector {
                    size: V::Bi,
                    scalar: s,
                },
            ) => *s,
            _ => return Err(invalid("wrong fragment built-in shape")),
        };
        if scalar != Scalar::I32 && scalar != Scalar::U32 {
            return Err(invalid("fragment built-in requires 32-bit integers"));
        }
        let ty = m.types.insert(
            Type {
                name: None,
                inner: T::Vector {
                    size: V::Quad,
                    scalar: Scalar::U32,
                },
            },
            span,
        );
        let uniform = m.global_variables.append(
            naga::GlobalVariable {
                name: Some("pfFragmentRegion".into()),
                space: naga::AddressSpace::Uniform,
                binding: Some(REGION),
                ty,
                init: None,
                memory_decorations: Default::default(),
            },
            span,
        );
        let mut outer = Function {
            result: inner.result.clone(),
            ..Default::default()
        };
        let mut args = Vec::new();
        let mut frag_coord = None;
        for (i, arg) in inner.arguments.iter().enumerate() {
            if region_input(&arg.binding) {
                continue;
            }
            if !matches!(
                arg.binding,
                Some(
                    Binding::Location {
                        interpolation: None
                            | Some(
                                naga::Interpolation::Flat
                                    | naga::Interpolation::Linear
                                    | naga::Interpolation::Perspective
                            ),
                        sampling: None
                            | Some(
                                naga::Sampling::Center
                                    | naga::Sampling::First
                                    | naga::Sampling::Either
                            ),
                        ..
                    } | Binding::BuiltIn(
                        naga::BuiltIn::Position { .. } | naga::BuiltIn::FrontFacing
                    )
                )
            ) {
                return Err(unsupported(
                    "fragment regions need center or flat interpolation",
                ));
            }
            let value = outer
                .expressions
                .append(E::FunctionArgument(args.len() as u32), span);
            if position(&arg.binding) && frag_coord.replace((i, value, arg.ty)).is_some() {
                return Err(invalid("duplicate fragment coordinate input"));
            }
            args.push(value);
            outer.arguments.push(arg.clone());
        }
        let pointer = outer.expressions.append(E::GlobalVariable(uniform), span);
        let one = outer
            .expressions
            .append(E::Literal(naga::Literal::U32(1)), span);
        let two = outer
            .expressions
            .append(E::Literal(naga::Literal::U32(2)), span);
        let mut emit = naga::proc::Emitter::default();
        emit.start(&outer.expressions);
        let mut add = |expr| outer.expressions.append(expr, span);
        let region = add(E::Load { pointer });
        let size = add(pair(region, 2));
        let mut value = match self {
            Self::FragSizeEXT => size,
            Self::ShadingRateKHR => {
                // The host admits only 1, 2 and 4. Encode log2(width)
                // in bits 2..3 and log2(height) in bits 0..1.
                let x = add(E::AccessIndex {
                    base: size,
                    index: 0,
                });
                let y = add(E::AccessIndex {
                    base: size,
                    index: 1,
                });
                let x = add(E::Binary {
                    op: Bin::ShiftRight,
                    left: x,
                    right: one,
                });
                let y = add(E::Binary {
                    op: Bin::ShiftRight,
                    left: y,
                    right: one,
                });
                let x = add(E::Binary {
                    op: Bin::ShiftLeft,
                    left: x,
                    right: two,
                });
                add(E::Binary {
                    op: Bin::InclusiveOr,
                    left: x,
                    right: y,
                })
            }
        };
        if scalar == Scalar::I32 {
            value = add(E::As {
                expr: value,
                kind: ScalarKind::Sint,
                convert: Some(4),
            });
        }
        args.insert(index, value);
        if let Some((i, physical, ty)) = frag_coord {
            let origin = add(pair(region, 0));
            let origin = add(E::As {
                expr: origin,
                kind: ScalarKind::Float,
                convert: Some(4),
            });
            let size = add(E::As {
                expr: size,
                kind: ScalarKind::Float,
                convert: Some(4),
            });
            let xy = add(pair(physical, 0));
            let zw = add(pair(physical, 2));
            let xy = add(E::Binary {
                op: Bin::Multiply,
                left: xy,
                right: size,
            });
            let xy = add(E::Binary {
                op: Bin::Add,
                left: xy,
                right: origin,
            });
            args[i] = add(E::Compose {
                ty,
                components: vec![xy, zw],
            });
        }
        outer.body.extend(emit.finish(&outer.expressions));
        for arg in &mut inner.arguments {
            arg.binding = None;
        }
        if let Some(result) = &mut inner.result {
            result.binding = None;
        }
        let function = m.functions.append(inner, span);
        let result = outer
            .result
            .as_ref()
            .map(|_| outer.expressions.append(E::CallResult(function), span));
        outer.body.push(
            Statement::Call {
                function,
                arguments: args,
                result,
            },
            span,
        );
        outer.body.push(Statement::Return { value: result }, span);
        ep.function = outer;
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        if out.prepared.info().get_entry_point(0).may_kill
            || out.bindings.resources.iter().any(|b| {
                b.access
                    .intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC)
            })
        {
            return Err(unsupported(
                "fragment regions require color-only draws without discard or resource writes",
            ));
        }
        let key = (REGION.group, REGION.binding);
        if out.layout.slots.contains_key(&key) || out.layout.combined_samplers.contains_key(&key) {
            return Err(invalid(
                "no source descriptor at the internal fragment region binding",
            ));
        }
        let index = out
            .bindings
            .resources
            .iter()
            .position(|b| (b.source.space, b.source.slot) == key)
            .ok_or_else(|| invalid("missing fragment region uniform"))?;
        let MetalSlot::Buffer(buffer) = out.bindings.resources.remove(index).slot else {
            return Err(invalid("expected a buffer for the fragment region"));
        };
        let contract = FragmentContract {
            builtin: *self,
            buffer,
        };
        out.requirements
            .insert(FRAGMENT_REGIONS.into(), contract.encode()?);
        Ok(())
    }
}
