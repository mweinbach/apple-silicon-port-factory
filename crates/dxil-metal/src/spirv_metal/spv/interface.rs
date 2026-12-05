//! Vulkan allocates consecutive locations to matrix columns and, recursively,
//! array elements. Naga and MSL require individual scalar/vector varyings.
//! Keep the imported function intact behind a typed entry wrapper so that
//! whole-value operations and dynamic indexing in the body keep their types.
//! See https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-iointerfaces

use naga::{
    proc::{Alignment, Layouter},
    ArraySize, Binding, Expression as E, Function, FunctionArgument, FunctionResult, Handle,
    Interpolation, Module, Sampling, ScalarKind, ShaderStage, Span, Statement as S, StructMember,
    Type, TypeInner as T, UniqueArena,
};

use super::{invalid, unsupported, Error};

type Ty = Handle<Type>;
type Expr = Handle<E>;
const SPAN: Span = Span::UNDEFINED;

fn needs_wrapper(
    types: &UniqueArena<Type>,
    ty: Ty,
    binding: &Option<Binding>,
    vertex_out: bool,
) -> bool {
    match binding {
        Some(Binding::Location {
            interpolation: Some(Interpolation::PerVertex),
            ..
        }) => false,
        Some(Binding::Location { interpolation, .. }) => match types[ty].inner {
            T::Matrix { .. } | T::Array { .. } | T::Struct { .. } => true,
            T::Vector { scalar, .. } | T::Scalar(scalar) => {
                vertex_out
                    && interpolation.is_none()
                    && matches!(scalar.kind, ScalarKind::Sint | ScalarKind::Uint)
            }
            _ => false,
        },
        None => matches!(&types[ty].inner, T::Struct { members, .. }
            if members.iter().any(|m| needs_wrapper(types,m.ty,&m.binding,vertex_out))),
        _ => false,
    }
}

fn expr(f: &mut Function, e: E) -> Expr {
    let h = f.expressions.append(e, SPAN);
    f.body
        .push(S::Emit(naga::Range::new_from_bounds(h, h)), SPAN);
    h
}

struct Interface<'a> {
    types: &'a mut UniqueArena<Type>,
    stage: ShaderStage,
    f: Function,
    outputs: Vec<(Ty, Binding, Expr)>,
}

impl Interface<'_> {
    // On input, compose an argument from a sequence of leaves. On output,
    // decompose the returned value into that same sequence.
    fn visit(
        &mut self,
        ty: Ty,
        binding: Option<Binding>,
        value: Option<Expr>,
        depth: u32,
    ) -> Result<(Expr, u32), Error> {
        if depth > 32 || self.f.arguments.len() + self.outputs.len() >= 4096 {
            return Err(unsupported("stage interface expansion exceeds limit"));
        }
        let mut binding = binding;
        let children = match (&binding, &self.types[ty].inner) {
            (
                Some(
                    Binding::BuiltIn(_)
                    | Binding::Location {
                        interpolation: Some(Interpolation::PerVertex),
                        ..
                    },
                ),
                _,
            ) => None,
            (_, T::Struct { members, .. }) => Some(
                members
                    .iter()
                    .map(|m| (m.ty, m.binding.clone()))
                    .collect::<Vec<_>>(),
            ),
            (
                Some(_),
                T::Matrix {
                    columns,
                    rows,
                    scalar,
                },
            ) => {
                let n = *columns as usize;
                let inner = T::Vector {
                    size: *rows,
                    scalar: *scalar,
                };
                let col = self.types.insert(Type { name: None, inner }, SPAN);
                Some(vec![(col, None); n])
            }
            (
                Some(_),
                T::Array {
                    base,
                    size: ArraySize::Constant(n),
                    ..
                },
            ) if n.get() <= 4096 => Some(vec![(*base, None); n.get() as usize]),
            (Some(_), T::Array { .. }) => {
                return Err(unsupported("nonconstant or oversized stage array"))
            }
            _ => None,
        };
        if let Some(children) = children {
            let mut count = 0u32;
            let mut components = Vec::new();
            for (i, (child, member)) in children.into_iter().enumerate() {
                let mut b = if member.is_none() {
                    binding.clone()
                } else {
                    None
                };
                if let Some(Binding::Location { location, .. }) = &mut b {
                    *location = location
                        .checked_add(count)
                        .ok_or_else(|| invalid("stage location overflow"))?;
                }
                let v = value.map(|base| {
                    expr(
                        &mut self.f,
                        E::AccessIndex {
                            base,
                            index: i as u32,
                        },
                    )
                });
                let (c, n) = self.visit(child, b.or(member), v, depth + 1)?;
                components.push(c);
                count += n;
            }
            return Ok((
                value.unwrap_or_else(|| expr(&mut self.f, E::Compose { ty, components })),
                count,
            ));
        }
        if let Some(Binding::Location {
            interpolation,
            sampling,
            ..
        }) = &mut binding
        {
            let scalar = match self.types[ty].inner {
                T::Scalar(s) | T::Vector { scalar: s, .. } => Some(s),
                _ => None,
            };
            if scalar.is_some_and(|s| s.width > 4) {
                return Err(unsupported("wide stage location"));
            }
            let vertex_out = self.stage == ShaderStage::Vertex && value.is_some();
            let fragment_in = self.stage == ShaderStage::Fragment && value.is_none();
            if interpolation.is_none() {
                match scalar.map(|s| s.kind) {
                    Some(ScalarKind::Float) if vertex_out || fragment_in => {
                        *interpolation = Some(Interpolation::Perspective);
                        sampling.get_or_insert(Sampling::Center);
                    }
                    // Vulkan integer fragment inputs require Flat. A vertex
                    // producer need not carry that decoration. Do not repair
                    // a missing Flat on the consuming fragment input.
                    Some(ScalarKind::Sint | ScalarKind::Uint) if vertex_out => {
                        *interpolation = Some(Interpolation::Flat)
                    }
                    _ => {}
                }
            }
        }
        let binding = binding.ok_or_else(|| invalid("unbound stage interface member"))?;
        let h = if let Some(h) = value {
            self.outputs.push((ty, binding, h));
            h
        } else {
            let i = self.f.arguments.len() as u32;
            self.f.arguments.push(FunctionArgument {
                name: None,
                ty,
                binding: Some(binding),
            });
            self.f.expressions.append(E::FunctionArgument(i), SPAN)
        };
        Ok((h, 1))
    }
}

pub(super) fn lower(module: &mut Module) -> Result<(), Error> {
    for i in 0..module.entry_points.len() {
        let ep = &module.entry_points[i];
        let stage = ep.stage;
        if !ep
            .function
            .arguments
            .iter()
            .any(|a| needs_wrapper(&module.types, a.ty, &a.binding, false))
            && !ep.function.result.as_ref().is_some_and(|r| {
                needs_wrapper(
                    &module.types,
                    r.ty,
                    &r.binding,
                    stage == ShaderStage::Vertex,
                )
            })
        {
            continue;
        }
        let mut inner = std::mem::take(&mut module.entry_points[i].function);
        let mut io = Interface {
            types: &mut module.types,
            stage,
            f: Function::default(),
            outputs: Vec::new(),
        };
        let arguments = inner
            .arguments
            .iter_mut()
            .map(|a| io.visit(a.ty, a.binding.take(), None, 0).map(|p| p.0))
            .collect::<Result<_, _>>()?;
        let ret = inner.result.as_mut().map(|r| (r.ty, r.binding.take()));
        let function = module.functions.append(inner, SPAN);
        let result = ret
            .as_ref()
            .map(|_| io.f.expressions.append(E::CallResult(function), SPAN));
        io.f.body.push(
            S::Call {
                function,
                arguments,
                result,
            },
            SPAN,
        );
        if let Some((ty, binding)) = ret {
            io.visit(ty, binding, result, 0)?;
        }
        let Interface { mut f, outputs, .. } = io;
        let value = if outputs.is_empty() {
            None
        } else {
            let mut layout = Layouter::default();
            layout
                .update(module.to_ctx())
                .map_err(|e| invalid(format!("interface layout: {e}")))?;
            let mut alignment = Alignment::ONE;
            let mut end = 0;
            let mut members = Vec::new();
            let mut components = Vec::new();
            for (ty, binding, h) in outputs {
                let item = layout[ty];
                alignment = alignment.max(item.alignment);
                let offset = item.alignment.round_up(end);
                end = offset
                    .checked_add(item.size)
                    .ok_or_else(|| invalid("interface size overflow"))?;
                members.push(StructMember {
                    name: None,
                    ty,
                    binding: Some(binding),
                    offset,
                });
                components.push(h);
            }
            let ty = module.types.insert(
                Type {
                    name: None,
                    inner: T::Struct {
                        members,
                        span: alignment.round_up(end),
                    },
                },
                SPAN,
            );
            f.result = Some(FunctionResult { ty, binding: None });
            Some(expr(&mut f, E::Compose { ty, components }))
        };
        f.body.push(S::Return { value }, SPAN);
        module.entry_points[i].function = f;
    }
    Ok(())
}
