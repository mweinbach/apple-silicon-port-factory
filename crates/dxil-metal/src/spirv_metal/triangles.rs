//! Fragment inputs indexed by the pre-raster triangle. Apple documents
//! vertex_value for Apple10+, and on Apple9 a bare perspective barycentric
//! input failed the unequal-W readback. Use only the verified affine builtin.
//! The caller must supply one complete record per draw-local primitive ID.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use naga::{
    AddressSpace, ArraySize, BinaryOperator as B, Binding, BuiltIn, Expression as E, Function,
    FunctionArgument, GlobalVariable, Handle, Interpolation, Literal, Module, ResourceBinding,
    Scalar, ScalarKind, Span, Statement as S, StorageAccess, Type, TypeInner as T, VectorSize,
};

use super::{unsupported, BindingPlan, MetalSlot};
use crate::Error;

/// One triangle in Vulkan primitive order. `metal_lane[i]` names the Metal
/// affine coordinate for Vulkan vertex i, accounting for any provoking-vertex
/// reorder. Attributes contain raw 32-bit lanes in Vulkan order. Unused
/// vector lanes are ignored. The clip W values are used only for perspective.
#[derive(Clone, Debug)]
pub struct Triangle {
    pub metal_lane: [u32; 3],
    pub clip_w: [f32; 3],
    pub attributes: BTreeMap<u32, [[u32; 4]; 3]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriangleAttribute {
    pub location: u32,
    pub offset_words: u32,
    pub kind: ScalarKind,
    pub lanes: u8,
}

/// Extra fragment resources outside the Vulkan descriptor namespace. Bind
/// the packed words at `buffer` and their byte count at `sizes_buffer` word
/// `size_index`. Rebind per draw/instance if the same Metal primitive ID
/// would otherwise refer to different pre-raster data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriangleTable {
    pub buffer: u8,
    pub sizes_buffer: u8,
    pub size_index: u32,
    pub words_per_primitive: u32,
    pub perspective: bool,
    pub attributes: Vec<TriangleAttribute>,
}

fn bad(why: &str) -> Error {
    Error::InvalidInput(format!("triangle table: {why}"))
}

impl TriangleTable {
    /// Pack complete records for a triangle list. Never infer original values
    /// from post-interpolation data. Supply finite nonzero W for perspective.
    pub fn pack(&self, triangles: &[Triangle]) -> Result<Vec<u32>, Error> {
        let count = triangles
            .len()
            .checked_mul(self.words_per_primitive as usize)
            .filter(|&n| n > 0 && n <= u32::MAX as usize / 4)
            .ok_or_else(|| bad("empty or oversized table"))?;
        let mut words = Vec::with_capacity(count);
        for t in triangles {
            let mut order = t.metal_lane;
            order.sort_unstable();
            if order != [0, 1, 2] {
                return Err(bad("vertex order is not a permutation"));
            }
            words.extend(t.metal_lane);
            if self.perspective {
                if t.clip_w.iter().any(|w| !w.is_finite() || *w == 0.) {
                    return Err(bad("invalid clip W"));
                }
                words.extend(t.clip_w.map(f32::to_bits));
            }
            for a in &self.attributes {
                let values = t
                    .attributes
                    .get(&a.location)
                    .ok_or_else(|| bad("missing per-vertex location"))?;
                if !(1..=4).contains(&a.lanes) {
                    return Err(bad("invalid vector width"));
                }
                for vertex in values {
                    words.extend(&vertex[..a.lanes as usize]);
                }
            }
        }
        if words.len() != count {
            return Err(bad("record size mismatch"));
        }
        Ok(words)
    }

    pub fn set_size(&self, words: &[u32], sizes: &mut [u32]) -> Result<(), Error> {
        if words.is_empty()
            || self.words_per_primitive == 0
            || !words
                .len()
                .is_multiple_of(self.words_per_primitive as usize)
        {
            return Err(bad("expected whole records"));
        }
        *sizes
            .get_mut(self.size_index as usize)
            .ok_or_else(|| bad("missing sizes word"))? =
            u32::try_from(std::mem::size_of_val(words)).map_err(|_| bad("oversized table"))?;
        Ok(())
    }

    pub(super) fn requirement(&self, alias: Option<u32>) -> String {
        let mut fields = String::new();
        for a in &self.attributes {
            if !fields.is_empty() {
                fields.push(',');
            }
            write!(
                fields,
                r#"{{"location":{},"offset_words":{},"scalar":"{:?}","lanes":{}}}"#,
                a.location, a.offset_words, a.kind, a.lanes
            )
            .unwrap();
        }
        let alias = alias.map_or_else(|| "null".into(), |n| n.to_string());
        let w = if self.perspective { "3" } else { "null" };
        format!(
            r#"{{"topology":"triangle_list","index":"primitive_id","buffer":{},"sizes_buffer":{},"size_index":{},"words_per_primitive":{},"vulkan_to_metal_lane_offset_words":0,"clip_w_offset_words":{w},"ir_affine_location":{alias},"per_vertex":[{fields}],"incomplete_record":"discard"}}"#,
            self.buffer, self.sizes_buffer, self.size_index, self.words_per_primitive
        )
    }
}

fn per_vertex(b: &Option<Binding>) -> Option<u32> {
    match *b {
        Some(Binding::Location {
            location,
            interpolation: Some(Interpolation::PerVertex),
            ..
        }) => Some(location),
        _ => None,
    }
}

pub(super) fn needed(module: &Module) -> bool {
    module.entry_points[0].function.arguments.iter().any(|a| {
        matches!(
            a.binding,
            Some(Binding::BuiltIn(BuiltIn::Barycentric { .. }))
        ) || per_vertex(&a.binding).is_some()
    })
}

type Expr = Handle<E>;
type Ty = Handle<Type>;
const SP: Span = Span::UNDEFINED;

struct Builder {
    f: Function,
    data: Expr,
    start: Expr,
}

impl Builder {
    fn expr(&mut self, e: E) -> Expr {
        let h = self.f.expressions.append(e, SP);
        self.f
            .body
            .push(S::Emit(naga::Range::new_from_bounds(h, h)), SP);
        h
    }
    fn number(&mut self, n: u32) -> Expr {
        self.f.expressions.append(E::Literal(Literal::U32(n)), SP)
    }
    fn binary(&mut self, op: B, left: Expr, right: Expr) -> Expr {
        self.expr(E::Binary { op, left, right })
    }
    fn read(&mut self, n: u32, kind: ScalarKind) -> Expr {
        let offset = self.number(n);
        let index = self.binary(B::Add, self.start, offset);
        let pointer = self.expr(E::Access {
            base: self.data,
            index,
        });
        let expr = self.expr(E::Load { pointer });
        if kind == ScalarKind::Uint {
            expr
        } else {
            self.expr(E::As {
                expr,
                kind,
                convert: None,
            })
        }
    }
    fn arg(&mut self, arg: FunctionArgument) -> Expr {
        let index = self.f.arguments.len() as u32;
        self.f.arguments.push(arg);
        self.f.expressions.append(E::FunctionArgument(index), SP)
    }
    fn weights(&mut self, affine: Expr, ty: Ty, perspective: bool) -> Expr {
        let mut components = Vec::new();
        for i in 0..3 {
            let index = self.read(i, ScalarKind::Uint);
            let v = self.expr(E::Access {
                base: affine,
                index,
            });
            components.push(if perspective {
                let w = self.read(3 + i, ScalarKind::Float);
                self.binary(B::Divide, v, w)
            } else {
                v
            });
        }
        if perspective {
            // Vulkan's perspective-correct barycentric coordinate is
            // (b_i/w_i) / sum_j(b_j/w_j). b_i is affine, before division.
            let sum = self.binary(B::Add, components[0], components[1]);
            let sum = self.binary(B::Add, sum, components[2]);
            for x in &mut components {
                *x = self.binary(B::Divide, *x, sum);
            }
        }
        self.expr(E::Compose { ty, components })
    }
    fn attribute(
        &mut self,
        module: &Module,
        ty: Ty,
        location: u32,
        table: &mut TriangleTable,
    ) -> Result<Expr, Error> {
        let T::Array {
            base,
            size: ArraySize::Constant(n),
            ..
        } = module.types[ty].inner
        else {
            return Err(bad("expected a vertex array"));
        };
        if n.get() != 3 {
            return Err(bad("expected three vertices"));
        }
        let (scalar, lanes) = match module.types[base].inner {
            T::Scalar(s) => (s, 1),
            T::Vector { size, scalar } => (scalar, size as u8),
            _ => return Err(unsupported("per-vertex aggregate element")),
        };
        if scalar.width != 4
            || !matches!(
                scalar.kind,
                ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
            )
        {
            return Err(unsupported(
                "per-vertex data requires 32-bit scalar/vector elements",
            ));
        }
        table.attributes.push(TriangleAttribute {
            location,
            offset_words: table.words_per_primitive,
            kind: scalar.kind,
            lanes,
        });
        let mut vertices = Vec::new();
        for _ in 0..3 {
            let mut components = Vec::new();
            for _ in 0..lanes {
                components.push(self.read(table.words_per_primitive, scalar.kind));
                table.words_per_primitive += 1;
            }
            vertices.push(if lanes == 1 {
                components[0]
            } else {
                self.expr(E::Compose {
                    ty: base,
                    components,
                })
            });
        }
        Ok(self.expr(E::Compose {
            ty,
            components: vertices,
        }))
    }
}

pub(super) struct Adapted {
    pub module: Module,
    table: TriangleTable,
    binding: ResourceBinding,
}

impl Adapted {
    /// Remove the private descriptor after the ordinary slot and size planner
    /// has checked it. Public descriptors always use the source namespace.
    pub fn resolve(&self, plan: &mut BindingPlan) -> Result<TriangleTable, Error> {
        let index = plan
            .resources
            .iter()
            .position(|r| {
                r.source.space == self.binding.group && r.source.slot == self.binding.binding
            })
            .ok_or_else(|| bad("missing table resource"))?;
        let r = plan.resources.remove(index);
        let MetalSlot::Buffer(buffer) = r.slot else {
            return Err(bad("missing buffer slot"));
        };
        Ok(TriangleTable {
            buffer,
            sizes_buffer: plan
                .sizes_buffer
                .ok_or_else(|| bad("missing sizes binding"))?,
            size_index: r
                .runtime_array
                .ok_or_else(|| bad("missing array size"))?
                .size_index,
            ..self.table.clone()
        })
    }
}

pub(super) fn adapt(original: &Module, alias: Option<u32>) -> Result<Adapted, Error> {
    let mut module = original.clone();
    let mut inner = std::mem::take(&mut module.entry_points[0].function);
    let used = module
        .global_variables
        .iter()
        .filter_map(|(_, v)| v.binding)
        .collect::<BTreeSet<_>>();
    let binding = (0..=u32::MAX)
        .map(|binding| ResourceBinding {
            group: u32::MAX,
            binding,
        })
        .find(|r| !used.contains(r))
        .ok_or_else(|| bad("no internal binding"))?;
    let mut ty = |inner| module.types.insert(Type { name: None, inner }, SP);
    let uint = ty(T::Scalar(Scalar::U32));
    let triple = ty(T::Vector {
        size: VectorSize::Tri,
        scalar: Scalar::F32,
    });
    let array = ty(T::Array {
        base: uint,
        size: ArraySize::Dynamic,
        stride: 4,
    });
    let global = module.global_variables.append(
        GlobalVariable {
            name: Some("triangle_words".into()),
            space: AddressSpace::Storage {
                access: StorageAccess::LOAD,
            },
            binding: Some(binding),
            ty: array,
            init: None,
            memory_decorations: Default::default(),
        },
        SP,
    );
    let mut f = Function::default();
    let data = f.expressions.append(E::GlobalVariable(global), SP);
    let mut b = Builder {
        f,
        data,
        start: data,
    };
    let primitive = b.arg(FunctionArgument {
        name: None,
        ty: uint,
        binding: Some(Binding::BuiltIn(BuiltIn::PrimitiveIndex)),
    });
    let perspective = inner.arguments.iter().any(|a| {
        matches!(
            a.binding,
            Some(Binding::BuiltIn(BuiltIn::Barycentric { perspective: true }))
        )
    });
    let first = if perspective { 6 } else { 3 };
    let mut table = TriangleTable {
        buffer: 0,
        sizes_buffer: 0,
        size_index: 0,
        words_per_primitive: first,
        perspective,
        attributes: Vec::new(),
    };
    let length = b.expr(E::ArrayLength(data));
    // Fill in the record width once all per-vertex fields are known.
    let width = b.number(first);
    let count = b.binary(B::Divide, length, width);
    let outside = b.binary(B::GreaterEqual, primitive, count);
    let mut accept = naga::Block::new();
    accept.push(S::Kill, SP);
    b.f.body.push(
        S::If {
            condition: outside,
            accept,
            reject: naga::Block::new(),
        },
        SP,
    );
    b.start = b.binary(B::Multiply, primitive, width);
    let mut affine = None;
    let mut arguments = Vec::new();
    for a in &mut inner.arguments {
        let binding = a.binding.take();
        let weight = match binding {
            Some(Binding::BuiltIn(BuiltIn::Barycentric { perspective })) => Some(perspective),
            Some(Binding::Location { location, .. }) if Some(location) == alias => Some(false),
            _ => None,
        };
        let value = if let Some(perspective) = weight {
            let input = *affine.get_or_insert_with(|| {
                b.arg(FunctionArgument {
                    name: None,
                    ty: triple,
                    binding: Some(Binding::BuiltIn(BuiltIn::Barycentric {
                        perspective: false,
                    })),
                })
            });
            b.weights(input, a.ty, perspective)
        } else if let Some(location) = per_vertex(&binding) {
            b.attribute(&module, a.ty, location, &mut table)?
        } else if binding == Some(Binding::BuiltIn(BuiltIn::PrimitiveIndex)) {
            primitive
        } else {
            b.arg(FunctionArgument {
                name: a.name.clone(),
                ty: a.ty,
                binding,
            })
        };
        arguments.push(value);
    }
    b.f.expressions[width] = E::Literal(Literal::U32(table.words_per_primitive));
    b.f.result = inner.result.clone();
    if let Some(r) = &mut inner.result {
        r.binding = None;
    }
    let function = module.functions.append(inner, SP);
    let result =
        b.f.result
            .as_ref()
            .map(|_| b.f.expressions.append(E::CallResult(function), SP));
    b.f.body.push(
        S::Call {
            function,
            arguments,
            result,
        },
        SP,
    );
    b.f.body.push(S::Return { value: result }, SP);
    module.entry_points[0].function = b.f;
    Ok(Adapted {
        module,
        table,
        binding,
    })
}
