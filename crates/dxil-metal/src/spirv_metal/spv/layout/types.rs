//! Construct a physical block type only along paths that require a different
//! representation. Matrix decorations are per member and can reach through
//! several array levels, so the same logical type can need several views.

use super::{invalid, unsupported, Error, Layout, Op, Plan, D};

#[derive(Clone, PartialEq)]
pub(super) enum Shape {
    Scalar(u32),
    Vector(u32, u32),
    Matrix(u32, u32),
    Array(u32, Option<u32>),
    Struct(Vec<u32>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Major {
    pub row: bool,
    pub stride: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct View {
    pub logical: u32,
    pub physical: u32,
    size: u32,
    align: u32,
    // Use an existing scalar for any end padding. This works for half and
    // 64-bit blocks without adding capabilities or stronger alignment.
    pad: u32,
}

impl View {
    pub fn plain(&self) -> bool {
        self.physical == self.logical
    }
    fn stride(self) -> Result<u32, Error> {
        self.size
            .checked_next_multiple_of(self.align)
            .ok_or_else(overflow)
    }
}

fn overflow() -> Error {
    unsupported("block layout exceeds 32-bit offsets")
}

impl Layout {
    fn vector_or_matrix(&mut self, shape: Shape) -> Result<u32, Error> {
        if let Some((&id, _)) = self.shapes.iter().find(|(_, v)| **v == shape) {
            return Ok(id);
        }
        let id = match shape {
            Shape::Vector(t, n) => self.declare(Op::TypeVector, &[t, n])?,
            Shape::Matrix(t, n) => self.declare(Op::TypeMatrix, &[t, n])?,
            _ => return Err(invalid("expected a vector or matrix")),
        };
        self.shapes.insert(id, shape);
        Ok(id)
    }

    fn offset(&mut self, ty: u32, i: u32, n: u32) {
        self.annotations
            .push((Op::MemberDecorate, vec![ty, i, D::Offset as u32, n]));
    }

    fn array(
        &mut self,
        child: View,
        count: Option<u32>,
        stride: Option<u32>,
    ) -> Result<(u32, bool), Error> {
        let native = child.stride()?;
        let padding = stride.filter(|&n| n != native);
        let element = if let Some(n) = padding {
            if n < native || n % child.align != 0 {
                return Err(unsupported(format!(
                    "non-native block stride {n} for size {} and alignment {}",
                    child.size, child.align
                )));
            }
            let Some(&Shape::Scalar(width)) = self.shapes.get(&child.pad) else {
                return Err(invalid("missing scalar for block padding"));
            };
            let ty = self.declare(Op::TypeStruct, &[child.physical, child.pad])?;
            self.offset(ty, 0, 0);
            self.offset(ty, 1, n - width);
            // If this wrapper is the first struct enclosing a native
            // column-major matrix, its member now owns the decorations.
            if child.plain() {
                let mut base = child.logical;
                while let Some(&Shape::Array(inner, _)) = self.shapes.get(&base) {
                    base = inner;
                }
                if let Some(&Shape::Matrix(col, _)) = self.shapes.get(&base) {
                    let stride = self.view(col, Major::default(), 0)?.stride()?;
                    self.annotations
                        .push((Op::MemberDecorate, vec![ty, 0, D::ColMajor as u32]));
                    self.annotations.push((
                        Op::MemberDecorate,
                        vec![ty, 0, D::MatrixStride as u32, stride],
                    ));
                }
            }
            ty
        } else {
            child.physical
        };
        let ty = match count {
            Some(id) => self.declare(Op::TypeArray, &[element, id])?,
            None => self.declare(Op::TypeRuntimeArray, &[element])?,
        };
        if let Some(n) = stride {
            self.annotations
                .push((Op::Decorate, vec![ty, D::ArrayStride as u32, n]));
        }
        Ok((ty, padding.is_some()))
    }

    pub(super) fn view(&mut self, ty: u32, major: Major, depth: usize) -> Result<View, Error> {
        if let Some(v) = self.mapped.get(&(ty, major)) {
            return Ok(*v);
        }
        if depth > 64 {
            return Err(unsupported("deeply nested block layout"));
        }
        let shape = self
            .shapes
            .get(&ty)
            .cloned()
            .ok_or_else(|| unsupported(format!("unknown block type %{ty}")))?;
        let mut v = View {
            logical: ty,
            physical: ty,
            size: 0,
            align: 1,
            pad: 0,
        };
        match shape {
            Shape::Scalar(n) if matches!(n, 1 | 2 | 4 | 8) => {
                v.size = n;
                v.align = n;
                v.pad = ty;
            }
            Shape::Vector(t, n) if (2..=4).contains(&n) => {
                let s = self.view(t, Major::default(), depth + 1)?;
                if !matches!(self.shapes.get(&t), Some(Shape::Scalar(_))) {
                    return Err(invalid("block vector scalar"));
                }
                v.size = n * s.size;
                v.align = n.next_power_of_two() * s.size;
                v.pad = t;
            }
            Shape::Matrix(col, columns) if (2..=4).contains(&columns) => {
                let Some(&Shape::Vector(t, rows)) = self.shapes.get(&col) else {
                    return Err(invalid("block matrix column"));
                };
                if !(2..=4).contains(&rows) {
                    return Err(invalid("block matrix row count"));
                }
                let (vector, n) = if major.row {
                    (self.vector_or_matrix(Shape::Vector(t, columns))?, rows)
                } else {
                    (col, columns)
                };
                let vector = self.view(vector, Major::default(), depth + 1)?;
                let stride = major.stride.unwrap_or(vector.stride()?);
                v.size = n.checked_mul(stride).ok_or_else(overflow)?;
                v.align = vector.align;
                v.pad = t;
                if major.row || stride != vector.stride()? {
                    let memory_matrix = self.vector_or_matrix(Shape::Matrix(vector.physical, n))?;
                    let scalar = self.view(t, Major::default(), depth + 1)?;
                    let count = self.index(n)?;
                    let (id, padded) = self.array(vector, Some(count), Some(stride))?;
                    v.physical = id;
                    self.plans.insert(
                        id,
                        Plan::Matrix {
                            row_major: major.row,
                            padded,
                            memory_matrix,
                            vector,
                            scalar,
                            columns,
                            rows,
                        },
                    );
                }
            }
            Shape::Array(t, count) => {
                let child = self.view(t, major, depth + 1)?;
                // Descriptor arrays have no ArrayStride. Leave their outer
                // shape intact, including a possible runtime count.
                let stride = self.strides.get(&ty).copied();
                let n = count
                    .map(|id| {
                        self.constants
                            .get(&id)
                            .copied()
                            .ok_or_else(|| unsupported("non-literal block array length"))
                    })
                    .transpose()?;
                let native = child.stride()?;
                v.size = stride
                    .unwrap_or(native)
                    .checked_mul(n.unwrap_or(1))
                    .ok_or_else(overflow)?;
                v.align = child.align;
                v.pad = child.pad;
                if !child.plain() || stride.is_some_and(|s| s != native) {
                    let (id, padded) = self.array(child, count, stride)?;
                    v.physical = id;
                    self.plans.insert(
                        id,
                        Plan::Elements {
                            element: child,
                            count: n,
                            padded,
                        },
                    );
                }
            }
            Shape::Struct(fields) => {
                let mut members = Vec::with_capacity(fields.len());
                for (i, t) in fields.into_iter().enumerate() {
                    let key = (ty, i as u32);
                    let major = self.matrices.get(&key).copied().unwrap_or_default();
                    let child = self.view(t, major, depth + 1)?;
                    let offset = match self.offsets.get(&key) {
                        Some(&n) => n,
                        None => v
                            .size
                            .checked_next_multiple_of(child.align)
                            .ok_or_else(overflow)?,
                    };
                    v.size = offset.checked_add(child.size).ok_or_else(overflow)?;
                    v.align = v.align.max(child.align);
                    v.pad = child.pad;
                    members.push(child);
                }
                v.size = v.stride()?;
                if members.iter().any(|f| !f.plain()) {
                    v.physical = self.declare(
                        Op::TypeStruct,
                        &members.iter().map(|f| f.physical).collect::<Vec<_>>(),
                    )?;
                    self.plans.insert(v.physical, Plan::Fields(members));
                }
            }
            _ => {
                return Err(unsupported(
                    "unsupported block scalar width or vector dimension",
                ))
            }
        }
        if v.plain() {
            self.retained.insert(ty);
        } else if !matches!(self.plans.get(&v.physical), Some(Plan::Matrix { .. })) {
            // Matrix type names and decorations describe the logical matrix.
            self.clones.entry(ty).or_default().insert(v.physical);
        }
        self.mapped.insert((ty, major), v);
        Ok(v)
    }
}
