//! Logical call variables are packed scalar words. Vulkan buffer views keep
//! their byte offsets, array strides and matrix orientation, including when a
//! pointer addresses a single column of a row-major matrix.
use super::*;
use spirv::Decoration as D;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Layout {
    Bool,
    I32,
    U32,
    F32,
    U64,
    Address,
    Vector {
        count: u32,
        stride: u32,
        element: Box<Layout>,
    },
    Matrix {
        count: u32,
        stride: u32,
        column: Box<Layout>,
    },
    Array {
        count: u32,
        stride: u32,
        element: Box<Layout>,
    },
    Struct {
        members: Vec<(u32, Layout)>,
    },
}

impl Layout {
    /// Minimum extent. A runtime array (count zero) contributes its offset.
    pub fn bytes(&self) -> Result<u32> {
        let n = match self {
            Self::U64 | Self::Address => 8,
            Self::Struct { members } => {
                let mut size = 0;
                for (offset, field) in members {
                    size = size.max(u64::from(*offset) + u64::from(field.bytes()?));
                }
                size
            }
            Self::Array { count: 0, .. } => 0,
            Self::Array {
                count,
                stride,
                element,
            }
            | Self::Vector {
                count,
                stride,
                element,
            }
            | Self::Matrix {
                count,
                stride,
                column: element,
            } => {
                u64::from(count.saturating_sub(1)) * u64::from(*stride)
                    + u64::from(element.bytes()?)
            }
            _ => 4,
        };
        n.try_into()
            .map_err(|_| unsupported("buffer type exceeds 4 GiB"))
    }
    pub(super) fn indexed(&self) -> Result<(u32, u32, &Self)> {
        match self {
            Self::Array {
                count,
                stride,
                element,
            }
            | Self::Vector {
                count,
                stride,
                element,
            }
            | Self::Matrix {
                count,
                stride,
                column: element,
            } => Ok((*count, *stride, element)),
            _ => Err(invalid("indexing a non-array")),
        }
    }
    pub(super) fn child(&self, i: u32) -> Result<(u32, &Self)> {
        if let Self::Struct { members } = self {
            return members
                .get(i as usize)
                .map(|(o, t)| (*o, t))
                .ok_or_else(|| invalid("member index"));
        }
        let (count, stride, child) = self.indexed()?;
        ensure(count == 0 || i < count, "constant index out of bounds")?;
        Ok((
            i.checked_mul(stride)
                .ok_or_else(|| invalid("index overflows layout"))?,
            child,
        ))
    }
    pub(super) fn has_address(&self) -> bool {
        match self {
            Self::Address => true,
            Self::Array { element, .. } => element.has_address(),
            Self::Struct { members } => members.iter().any(|(_, m)| m.has_address()),
            _ => false,
        }
    }
    pub(super) fn words(&self) -> Result<u32> {
        let n = self.bytes()? / 4;
        ensure(
            (1..=1024).contains(&n),
            "logical value size outside 1..1024 words",
        )?;
        Ok(n)
    }
}

impl Module {
    pub fn logical(&self, t: Id) -> Result<Layout> {
        let layout = self.layout(t, false, None, &mut 0, 0)?;
        layout.words()?;
        if layout.has_address() && layout != Layout::Address {
            return Err(unsupported("aggregate carrying physical pointer values"));
        }
        Ok(layout)
    }
    pub fn external(&self, t: Id) -> Result<Layout> {
        let layout = self.layout(t, true, None, &mut 0, 0)?;
        layout.bytes()?;
        Ok(layout)
    }
    fn layout(
        &self,
        t: Id,
        external: bool,
        matrix: Option<(bool, u32)>,
        nodes: &mut usize,
        depth: u32,
    ) -> Result<Layout> {
        *nodes += 1;
        ensure(
            *nodes <= 4096 && depth <= 24,
            "oversized or deeply nested layout",
        )?;
        let child = |id, mat, nodes: &mut usize| self.layout(id, external, mat, nodes, depth + 1);
        Ok(match *self.ty(t)? {
            Ty::F32 => Layout::F32,
            Ty::I32 => Layout::I32,
            Ty::U32 => Layout::U32,
            Ty::Bool if !external => Layout::Bool,
            Ty::U64 => Layout::U64,
            Ty::Pointer(Sc::PhysicalStorageBuffer, _) if !external && self.physical => {
                Layout::Address
            }
            Ty::Vector(s, count) => Layout::Vector {
                count,
                stride: 4,
                element: Box::new(child(s, None, nodes)?),
            },
            Ty::Matrix(col, count) => {
                let Ty::Vector(_, rows) = *self.ty(col)? else {
                    return Err(invalid("matrix column"));
                };
                let (row_major, step) = if external {
                    matrix.ok_or_else(|| invalid("missing matrix layout"))?
                } else {
                    (false, rows * 4)
                };
                ensure(
                    step % 4 == 0 && step >= 4 * if row_major { count } else { rows },
                    "matrix stride",
                )?;
                Layout::Matrix {
                    count,
                    stride: if row_major { 4 } else { step },
                    column: Box::new(Layout::Vector {
                        count: rows,
                        stride: if row_major { step } else { 4 },
                        element: Box::new(Layout::F32),
                    }),
                }
            }
            Ty::Array(e, count) if external || count != 0 => {
                let element = Box::new(child(e, matrix, nodes)?);
                let stride = if external {
                    self.dec.need(t, D::ArrayStride)?
                } else {
                    element.bytes()?
                };
                ensure(
                    stride != 0 && stride % 4 == 0 && stride >= element.bytes()?,
                    "array stride",
                )?;
                Layout::Array {
                    count,
                    stride,
                    element,
                }
            }
            Ty::Struct(ref fields) => {
                let mut members = vec![];
                let mut next = 0u32;
                for (i, &field) in fields.iter().enumerate() {
                    let i = i as u32;
                    let get = |d| self.dec.member(t, i, d);
                    let offset = if external {
                        get(D::Offset).ok_or_else(|| invalid("missing block member offset"))?
                    } else {
                        next
                    };
                    ensure(offset % 4 == 0, "unaligned block member")?;
                    let matrix = if external {
                        match (get(D::RowMajor), get(D::ColMajor), get(D::MatrixStride)) {
                            (None, None, None) => None,
                            (Some(_), None, Some(n)) => Some((true, n)),
                            (None, Some(_), Some(n)) => Some((false, n)),
                            _ => return Err(invalid("matrix decorations")),
                        }
                    } else {
                        None
                    };
                    let field = child(field, matrix, nodes)?;
                    next = offset
                        .checked_add(field.bytes()?)
                        .ok_or_else(|| invalid("block offset overflow"))?;
                    members.push((offset, field));
                }
                Layout::Struct { members }
            }
            ref other => return Err(unsupported(format!("memory type {other:?}"))),
        })
    }
    pub fn child_type(&self, t: Id, i: u32) -> Result<Id> {
        match self.ty(t)? {
            Ty::Struct(fields) => fields
                .get(i as usize)
                .copied()
                .ok_or_else(|| invalid("struct field")),
            &Ty::Vector(e, n) | &Ty::Matrix(e, n) | &Ty::Array(e, n) if n == 0 || i < n => Ok(e),
            _ => Err(invalid("composite index")),
        }
    }
    pub fn field(&self, t: Id, i: u32) -> Result<String> {
        self.child_type(t, i)?;
        Ok(if matches!(self.ty(t)?, Ty::Struct(_)) {
            format!(".f{i}")
        } else {
            format!("[{i}]")
        })
    }
    pub fn members(&self, t: Id) -> Result<u32> {
        Ok(match self.ty(t)? {
            Ty::Struct(f) => f.len() as u32,
            &Ty::Vector(_, n) | &Ty::Matrix(_, n) | &Ty::Array(_, n) if n > 0 => n,
            _ => return Err(invalid("expected a finite composite")),
        })
    }
    pub fn msl_type(&self, t: Id) -> Result<String> {
        let primitive = match *self.ty(t)? {
            Ty::Void => "void",
            Ty::Bool => "bool",
            Ty::I32 => "int",
            Ty::U32 => "uint",
            Ty::U64 | Ty::Pointer(Sc::PhysicalStorageBuffer, _) => "ulong",
            Ty::F32 => "float",
            Ty::Vector(e, n) => return Ok(format!("{}{n}", self.msl_type(e)?)),
            Ty::Matrix(e, n) => {
                let rows = self.members(e)?;
                return Ok(format!("float{n}x{rows}"));
            }
            Ty::Struct(_) => return Ok(format!("R{}T{t}", self.index)),
            Ty::Array(e, n) if n > 0 => {
                return Ok(format!("metal::array<{}, {n}>", self.msl_type(e)?))
            }
            _ => return Err(unsupported(format!("SSA type {:?}", self.ty(t)?))),
        };
        Ok(primitive.into())
    }

    // Visit leaves in logical order with the independently computed physical
    // byte offsets. Never cast a Vulkan vec3 or struct to an aligned MSL one.
    pub fn leaves(&self, t: Id, layout: &Layout) -> Result<Vec<(Id, String, u32)>> {
        fn visit(
            m: &Module,
            t: Id,
            l: &Layout,
            expr: String,
            off: u32,
            out: &mut Vec<(Id, String, u32)>,
        ) -> Result<()> {
            match l {
                Layout::Array { .. }
                | Layout::Matrix { .. }
                | Layout::Struct { .. }
                | Layout::Vector { .. } => {
                    for i in 0..m.members(t)? {
                        let (delta, child) = l.child(i)?;
                        visit(
                            m,
                            m.child_type(t, i)?,
                            child,
                            expr.clone() + &m.field(t, i)?,
                            off + delta,
                            out,
                        )?;
                    }
                }
                _ => out.push((t, expr, off)),
            }
            Ok(())
        }
        self.logical(t)?;
        layout.bytes()?;
        let mut out = vec![];
        visit(self, t, layout, String::new(), 0, &mut out)?;
        Ok(out)
    }
}
