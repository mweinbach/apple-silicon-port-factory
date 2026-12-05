//! Map complete Vulkan compute workgroups bijectively onto native Metal
//! quad-groups. Do not infer quad membership from Metal local thread IDs.
//! Vulkan shader specification, Quad and Derivative Operations.

use naga::{
    BinaryOperator as B, Binding, BuiltIn as Bi, Expression as E, Function, FunctionArgument,
    Handle, Literal, Module, Scalar, Span, Statement as S, Type, TypeInner as T, VectorSize,
};
use spirv::{
    BuiltIn, Capability as C, ExecutionMode as Mode, ExecutionModel, GlslStd450Op as G, Scope,
    StorageClass,
};

use super::{
    edit::{string, Writer},
    extensions::{Extension, ExtensionOutput},
    instructions, invalid, unsupported, Error, Op, D,
};

#[derive(Clone, Copy)]
enum Groups {
    Linear,
    Quads,
}

fn derivative(op: Op) -> Option<(bool, bool, bool)> {
    // x, y, coarse. The unqualified op permits the fine result.
    Some(match op {
        Op::DPdx | Op::DPdxFine => (true, false, false),
        Op::DPdy | Op::DPdyFine => (false, true, false),
        Op::Fwidth | Op::FwidthFine => (true, true, false),
        Op::DPdxCoarse => (true, false, true),
        Op::DPdyCoarse => (false, true, true),
        Op::FwidthCoarse => (true, true, true),
        _ => return None,
    })
}

struct Quad {
    boolean: u32,
    uint: u32,
    lane: u32,
    constants: [u32; 4],
    glsl: Option<u32>,
}

impl Quad {
    fn difference(
        &self,
        out: &mut Writer,
        ty: u32,
        v: &[u32; 4],
        x: bool,
        coarse: bool,
    ) -> Result<u32, Error> {
        let (step, other) = if x { (1, 2) } else { (2, 1) };
        let a = out.value(Op::FSub, ty, &[v[step], v[0]])?;
        if coarse {
            return Ok(a);
        }
        let b = out.value(Op::FSub, ty, &[v[3], v[other]])?;
        let lane = out.value(Op::Load, self.uint, &[self.lane])?;
        let bit = out.value(Op::BitwiseAnd, self.uint, &[lane, self.constants[other]])?;
        let first = out.value(Op::IEqual, self.boolean, &[bit, self.constants[0]])?;
        out.value(Op::Select, ty, &[first, a, b])
    }

    fn broadcast(&self, out: &mut Writer, ty: u32, value: u32) -> Result<[u32; 4], Error> {
        let mut v = [0; 4];
        for (i, slot) in v.iter_mut().enumerate() {
            // Scope::Subgroup is 3. QuadBroadcast takes a constant lane.
            *slot = out.value(
                Op::GroupNonUniformQuadBroadcast,
                ty,
                &[
                    self.constants[Scope::Subgroup as usize],
                    value,
                    self.constants[i],
                ],
            )?;
        }
        Ok(v)
    }
    fn emit(
        &self,
        out: &mut Writer,
        axes: (bool, bool, bool),
        ty: u32,
        id: u32,
        v: [u32; 4],
    ) -> Result<(), Error> {
        let (x, y, coarse) = axes;
        let d = self.difference(out, ty, &v, x, coarse)?;
        if x && y {
            let dy = self.difference(out, ty, &v, false, coarse)?;
            let set = self
                .glsl
                .ok_or_else(|| unsupported("compute Fwidth requires GLSL.std.450 import"))?;
            let ax = out.value(Op::ExtInst, ty, &[set, G::FAbs as u32, d])?;
            let ay = out.value(Op::ExtInst, ty, &[set, G::FAbs as u32, dy])?;
            out.push(Op::FAdd, &[ty, id, ax, ay])
        } else {
            out.push(Op::CopyObject, &[ty, id, d])
        }
    }
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if !instructions(words).any(|(_,op,w)|matches!((op,w),
        (Some(Op::ExecutionMode),[_,_,m]) if matches!(Mode::from_u32(*m),Some(Mode::DerivativeGroupLinearKHR|Mode::DerivativeGroupQuadsKHR)))){
        return Ok(());
    }
    let mut mode = None;
    let mut entry = None;
    let mut entries = 0;
    let mut subgroup = false;
    let mut boolean = None;
    let mut uint = None;
    let mut pointer = None;
    let mut glsl = None;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::ExecutionMode), [_, id, m]) => {
                let groups = match Mode::from_u32(*m) {
                    Some(Mode::DerivativeGroupLinearKHR) => Groups::Linear,
                    Some(Mode::DerivativeGroupQuadsKHR) => Groups::Quads,
                    _ => continue,
                };
                if mode.replace((*id, groups)).is_some() {
                    return Err(unsupported("multiple compute derivative modes"));
                }
            }
            (Some(Op::EntryPoint), [_, model, id, ..]) => {
                entries += 1;
                if *model == ExecutionModel::GLCompute as u32 {
                    entry = Some(*id);
                }
            }
            (Some(Op::Capability), [_, 61..=68]) => subgroup = true,
            (Some(Op::TypeBool), [_, id]) => boolean = Some(*id),
            (Some(Op::TypeInt), [_, id, 32, 0]) => uint = Some(*id),
            (Some(Op::TypePointer), [_, id, s, t])
                if *s == StorageClass::Input as u32 && Some(*t) == uint =>
            {
                pointer = Some(*id)
            }
            (Some(Op::ExtInstImport), [_, id, name @ ..]) if string(name)? == "GLSL.std.450" => {
                glsl = Some(*id)
            }
            _ => {}
        }
    }
    let Some((id, groups)) = mode else {
        return Ok(());
    };
    if entries != 1 || entry != Some(id) || subgroup {
        return Err(unsupported("compute derivative mapping requires one compute entry without other subgroup operations"));
    }
    // Internal reader stream. Naga recognizes QuadBroadcast but does not
    // list GroupNonUniformQuad in its capability vocabulary. Keep the
    // operation itself, including its scope, under full subgroup validation.
    let mut out = Writer::new(words);
    out.push(Op::Capability, &[C::GroupNonUniform as u32])?;
    let uint_id = match uint {
        Some(i) => i,
        None => out.id()?,
    };
    let bool_id = match boolean {
        Some(i) => i,
        None => out.id()?,
    };
    let ptr = match pointer {
        Some(i) => i,
        None => out.id()?,
    };
    let quad = Quad {
        boolean: bool_id,
        uint: uint_id,
        lane: out.id()?,
        constants: [out.id()?, out.id()?, out.id()?, out.id()?],
        glsl,
    };
    let mut previous = None;
    let mut annotated = false;
    let mut declared = false;
    for (_, op, w) in instructions(words) {
        if !annotated && op.is_some_and(Op::is_type) {
            out.push(
                Op::Decorate,
                &[
                    quad.lane,
                    D::BuiltIn as u32,
                    BuiltIn::SubgroupLocalInvocationId as u32,
                ],
            )?;
            annotated = true;
        }
        if !declared && op == Some(Op::Function) {
            if uint.is_none() {
                out.push(Op::TypeInt, &[uint_id, 32, 0])?;
            }
            if boolean.is_none() {
                out.push(Op::TypeBool, &[bool_id])?;
            }
            if pointer.is_none() {
                out.push(Op::TypePointer, &[ptr, StorageClass::Input as u32, uint_id])?;
            }
            for (i, &c) in quad.constants.iter().enumerate() {
                out.push(Op::Constant, &[uint_id, c, i as u32])?;
            }
            out.push(Op::Variable, &[ptr, quad.lane, StorageClass::Input as u32])?;
            declared = true;
        }
        match (op, w) {
            (Some(Op::Capability), [_, c])
                if matches!(
                    C::from_u32(*c),
                    Some(
                        C::ComputeDerivativeGroupLinearKHR
                            | C::ComputeDerivativeGroupQuadsKHR
                            | C::DerivativeControl
                    )
                ) =>
            {
                continue
            }
            (Some(Op::Extension), [_, name @ ..])
                if matches!(
                    string(name)?.as_str(),
                    "SPV_KHR_compute_shader_derivatives" | "SPV_NV_compute_shader_derivatives"
                ) =>
            {
                continue
            }
            (Some(Op::ExecutionMode), [_, _, m])
                if matches!(
                    Mode::from_u32(*m),
                    Some(Mode::DerivativeGroupLinearKHR | Mode::DerivativeGroupQuadsKHR)
                ) =>
            {
                continue
            }
            (Some(Op::EntryPoint), _) => {
                let mut args = w[1..].to_vec();
                args.push(quad.lane);
                out.push(Op::EntryPoint, &args)?;
                continue;
            }
            (Some(op), [_, ty, id, value]) if derivative(op).is_some() => {
                // Adjacent X/Y derivatives of the same SSA value have the
                // same participating lanes. Do not share across control flow.
                let lanes = match previous {
                    Some((t, v, lanes)) if (t, v) == (*ty, *value) => lanes,
                    _ => quad.broadcast(&mut out, *ty, *value)?,
                };
                previous = Some((*ty, *value, lanes));
                quad.emit(&mut out, derivative(op).unwrap(), *ty, *id, lanes)?;
                continue;
            }
            _ => {}
        }
        previous = None;
        out.copy(w);
    }
    *words = out.finish();
    extensions.push(Box::new(groups));
    Ok(())
}

const SP: Span = Span::UNDEFINED;
type Expr = Handle<E>;

#[derive(Default)]
struct Wrapper(Function);
impl Wrapper {
    fn expr(&mut self, e: E) -> Expr {
        let h = self.0.expressions.append(e, SP);
        self.0
            .body
            .push(S::Emit(naga::Range::new_from_bounds(h, h)), SP);
        h
    }
    fn op(&mut self, op: B, left: Expr, right: Expr) -> Expr {
        self.expr(E::Binary { op, left, right })
    }
    fn n(&mut self, n: u32) -> Expr {
        self.0.expressions.append(E::Literal(Literal::U32(n)), SP)
    }
    fn input(&mut self, ty: Handle<Type>, bi: Bi) -> Expr {
        let index = self.0.arguments.len() as u32;
        self.0.arguments.push(FunctionArgument {
            name: None,
            ty,
            binding: Some(Binding::BuiltIn(bi)),
        });
        self.0.expressions.append(E::FunctionArgument(index), SP)
    }
}

impl Extension for Groups {
    fn after_import(&self, module: &mut Module) -> Result<(), Error> {
        let ep = &mut module.entry_points[0];
        let [x, y, z] = ep.workgroup_size;
        let total = x
            .checked_mul(y)
            .and_then(|xy| xy.checked_mul(z))
            .ok_or_else(|| invalid("workgroup overflow"))?;
        if total == 0
            || total % 4 != 0
            || (matches!(self, Self::Quads) && (x % 2 != 0 || y % 2 != 0))
        {
            return Err(invalid(
                "compute derivative workgroup does not tile complete quads",
            ));
        }
        let mut inner = std::mem::take(&mut ep.function);
        let uint = module.types.insert(
            Type {
                name: None,
                inner: T::Scalar(Scalar::U32),
            },
            SP,
        );
        let triple = module.types.insert(
            Type {
                name: None,
                inner: T::Vector {
                    size: VectorSize::Tri,
                    scalar: Scalar::U32,
                },
            },
            SP,
        );
        let mut b = Wrapper::default();
        let group = b.input(triple, Bi::WorkGroupId);
        // Our physical thread ordinal is defined by the native quad and
        // lane attributes. Recover the source local indices below. A Metal
        // thread_index_in_threadgroup need not follow this ordering.
        let ordinal = b.input(uint, Bi::LocalInvocationIndex);
        let two = b.n(2);
        let four = b.n(4);
        let q = b.op(B::Divide, ordinal, four);
        let lane = b.op(B::Modulo, ordinal, four);
        let width = b.n(x);
        let height = b.n(y);
        let depth = b.n(z);
        let plane = b.n(x * y);
        let (linear, lx, ly, lz) = match self {
            Self::Linear => {
                let i = ordinal;
                let lx = b.op(B::Modulo, i, width);
                let row = b.op(B::Divide, i, width);
                (
                    i,
                    lx,
                    b.op(B::Modulo, row, height),
                    b.op(B::Divide, i, plane),
                )
            }
            Self::Quads => {
                let quad_width = b.n(x / 2);
                let quad_plane = b.n(x * y / 4);
                let qxy = b.op(B::Modulo, q, quad_plane);
                let qx = b.op(B::Modulo, qxy, quad_width);
                let qy = b.op(B::Divide, qxy, quad_width);
                let dx = b.op(B::Modulo, lane, two);
                let dy = b.op(B::Divide, lane, two);
                let x0 = b.op(B::Multiply, qx, two);
                let y0 = b.op(B::Multiply, qy, two);
                let lx = b.op(B::Add, x0, dx);
                let ly = b.op(B::Add, y0, dy);
                let lz = b.op(B::Divide, q, quad_plane);
                let row = b.op(B::Multiply, ly, width);
                let slice = b.op(B::Multiply, lz, plane);
                let xy = b.op(B::Add, row, lx);
                (b.op(B::Add, slice, xy), lx, ly, lz)
            }
        };
        let local = b.expr(E::Compose {
            ty: triple,
            components: vec![lx, ly, lz],
        });
        let size = b.expr(E::Compose {
            ty: triple,
            components: vec![width, height, depth],
        });
        let origin = b.op(B::Multiply, group, size);
        let global = b.op(B::Add, origin, local);
        let mut arguments = Vec::new();
        for a in &mut inner.arguments {
            let Some(Binding::BuiltIn(bi)) = a.binding.take() else {
                return Err(unsupported("compute derivative entry input"));
            };
            arguments.push(match bi {
                Bi::GlobalInvocationId => global,
                Bi::LocalInvocationId => local,
                Bi::LocalInvocationIndex => linear,
                Bi::WorkGroupId => group,
                Bi::SubgroupInvocationId => lane,
                Bi::NumWorkGroups => b.input(a.ty, bi),
                _ => return Err(unsupported(format!("compute derivative builtin {bi:?}"))),
            });
        }
        let function = module.functions.append(inner, SP);
        b.0.body.push(
            S::Call {
                function,
                arguments,
                result: None,
            },
            SP,
        );
        b.0.body.push(S::Return { value: None }, SP);
        ep.function = b.0;
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let source = &mut *out.msl_source;
        let attr = "[[thread_index_in_threadgroup]]";
        let bad = || unsupported("missing unique Metal quad ordinal input");
        if source.matches(attr).count() != 1
            || source.contains("pf_quad_group")
            || source.contains("pf_quad_lane")
        {
            return Err(bad());
        }
        let at = source.find(attr).ok_or_else(bad)?;
        let name = source[..at]
            .split_whitespace()
            .last()
            .ok_or_else(bad)?
            .to_owned();
        if !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err(bad());
        }
        let old = format!("uint {name} {attr}");
        let start = source.find(&old).ok_or_else(bad)?;
        let body = start + source[start..].find('{').ok_or_else(bad)? + 1;
        source.insert_str(
            body,
            &format!("\n    const uint {name} = 4u * pf_quad_group + pf_quad_lane;"),
        );
        source.replace_range(
            start..start+old.len(),
            "uint pf_quad_group [[quadgroup_index_in_threadgroup]], uint pf_quad_lane [[thread_index_in_quadgroup]]",
        );
        let mode = match self {
            Self::Linear => "linear",
            Self::Quads => "quads",
        };
        let index = "4*quadgroup_index_in_threadgroup+thread_index_in_quadgroup";
        let contract = format!(
            r#"{{"mode":"{mode}","full_workgroups":true,"ir_LocalInvocationIndex":"{index}","ordinary_derivative":"fine"}}"#
        );
        out.requirements
            .insert("compute_derivatives.v1".into(), contract);
        Ok(())
    }
}
