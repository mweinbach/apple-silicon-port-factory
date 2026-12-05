//! Pure SSA operations. The CFG emitter materializes every result at its
//! original program point, including mutable loads used after shader calls.
use super::*;
use spirv::GlslStd450Op as G;

impl Module {
    pub fn construct(&self, t: Id, args: &[Id], constant: bool) -> Result<String> {
        let ty = self.msl_type(t)?;
        let values = args
            .iter()
            .map(|x| format!("v{x}"))
            .collect::<Vec<_>>()
            .join(", ");
        if let Ty::Vector(s, n) = *self.ty(t)? {
            let mut count = 0;
            for &v in args {
                count += match *self.value(v)? {
                    Ty::Vector(e, k) if e == s && !constant => k,
                    _ if self.tid(v)? == s => 1,
                    _ => return Err(invalid("vector component type")),
                };
            }
            ensure(count == n, "vector component count")?;
            return Ok(format!("{ty}({values})"));
        }
        ensure(self.members(t)? as usize == args.len(), "composite arity")?;
        for (i, &v) in args.iter().enumerate() {
            ensure(
                self.tid(v)? == self.child_type(t, i as u32)?,
                "composite member type",
            )?;
        }
        Ok(if matches!(self.ty(t)?, Ty::Matrix(..)) {
            format!("{ty}({values})")
        } else {
            format!("{ty}{{{values}}}")
        })
    }

    pub fn constants_msl(&self) -> Result<String> {
        let mut out = String::new();
        let mut seen = Set::new();
        for i in &self.constants {
            let (t, v) = (i.a[0], i.a[1]);
            let ty = self.msl_type(t)?;
            let args = &i.a[2..];
            self.logical(t)?;
            let need = |ids: &[Id]| {
                ensure(
                    ids.iter().all(|x| seen.contains(x)),
                    "nonconstant or forward constant operand",
                )
            };
            match (i.op, args) {
                (Op::Constant, &[bits]) => {
                    let expr = match self.ty(t)? {
                        Ty::Bool => (bits != 0).to_string(),
                        Ty::U32 => format!("{bits}u"),
                        Ty::I32 | Ty::F32 => format!("as_type<{ty}>({bits}u)"),
                        _ => return Err(invalid("literal type")),
                    };
                    writeln!(out, "const {ty} v{v} = {expr};").unwrap();
                }
                (Op::ConstantComposite | Op::SpecConstantComposite, ids) => {
                    need(ids)?;
                    writeln!(out, "const {ty} v{v} = {};", self.construct(t, ids, true)?).unwrap();
                }
                (Op::ConstantNull, []) => {
                    // Matrix default construction need not zero its columns.
                    writeln!(out, "{ty} v{v};").unwrap();
                    for (_, suffix, _) in self.leaves(t, &self.logical(t)?)? {
                        writeln!(out, "v{v}{suffix} = 0;").unwrap();
                    }
                }
                (Op::Undef, []) => {
                    writeln!(out, "{ty} v{v};").unwrap();
                    for (j, (s, suffix, _)) in
                        self.leaves(t, &self.logical(t)?)?.into_iter().enumerate()
                    {
                        let bits = format!("unspecified({j}u)");
                        let expr = match self.ty(s)? {
                            Ty::Bool => format!("bool({bits} & 1u)"),
                            Ty::U64 => format!("ulong({bits})"),
                            Ty::Pointer(..) => return Err(unsupported("undefined pointer")),
                            _ => format!("as_type<{}>({bits})", self.msl_type(s)?),
                        };
                        writeln!(out, "v{v}{suffix} = {expr};").unwrap();
                    }
                }
                (Op::SpecConstantOp, [op, ids @ ..]) => {
                    need(ids)?;
                    let op =
                        Op::from_u32(*op).ok_or_else(|| unsupported("specialization opcode"))?;
                    ensure(
                        matches!(op, Op::IEqual | Op::INotEqual),
                        "specialization operation",
                    )?;
                    writeln!(out, "const {ty} v{v} = {};", self.expr(op, t, ids)?).unwrap();
                }
                _ => return Err(unsupported(format!("constant {:?}", i.op))),
            }
            seen.insert(v);
        }
        Ok(out)
    }

    pub fn component_path(&self, mut t: Id, path: &[u32]) -> Result<(Id, String)> {
        ensure(!path.is_empty(), "empty component path")?;
        let mut suffix = String::new();
        for &i in path {
            suffix.push_str(&self.field(t, i)?);
            t = self.child_type(t, i)?;
        }
        Ok((t, suffix))
    }
    fn lanes(&self, t: Id) -> Result<(&Ty, u32)> {
        match *self.ty(t)? {
            Ty::Vector(s, n) => Ok((self.ty(s)?, n)),
            Ty::Bool | Ty::I32 | Ty::U32 | Ty::F32 => Ok((self.ty(t)?, 1)),
            _ => Err(unsupported("expected 32-bit scalar/vector")),
        }
    }
    pub fn is_f32(&self, v: Id, n: u32) -> Result<bool> {
        Ok(self.lanes(self.tid(v)?)? == (&Ty::F32, n))
    }
    pub fn is_int(&self, v: Id, n: u32) -> Result<bool> {
        let (s, k) = self.lanes(self.tid(v)?)?;
        Ok(n == k && matches!(s, Ty::I32 | Ty::U32))
    }
    fn ext(&self, t: Id, set: Id, op: u32, ids: &[Id]) -> Result<String> {
        ensure(
            self.glsl.contains(&set),
            "unrecognized extended instruction set",
        )?;
        let op = G::from_u32(op).ok_or_else(|| unsupported("GLSL.std.450 opcode"))?;
        let (name, arity) = match op {
            G::FAbs => ("fabs", 1),
            G::Sin => ("sin", 1),
            G::Cos => ("cos", 1),
            G::Sqrt => ("sqrt", 1),
            G::Log => ("log", 1),
            G::Pow => ("pow", 2),
            G::FMin | G::NMin => ("fmin", 2),
            G::FMax | G::NMax => ("fmax", 2),
            G::Length => ("length", 1),
            G::Normalize => ("normalize", 1),
            G::Reflect => ("reflect", 2),
            G::Cross => ("cross", 2),
            G::FMix => ("mix", 3),
            _ => return Err(unsupported(format!("GLSL.std.450 {op:?}"))),
        };
        ensure(ids.len() == arity, "extended instruction arity")?;
        let input = self.tid(ids[0])?;
        let (s, n) = self.lanes(input)?;
        ensure(
            s == &Ty::F32 && (op != G::Cross || n == 3),
            "extended instruction input",
        )?;
        ensure(
            !matches!(op, G::Length | G::Normalize | G::Reflect) || n > 1,
            "vector operation requires vector",
        )?;
        ensure(
            if op == G::Length {
                self.ty(t)? == &Ty::F32
            } else {
                t == input
            },
            "extended instruction result",
        )?;
        for &x in ids {
            ensure(self.tid(x)? == input, "extended instruction argument")?;
        }
        let args = ids
            .iter()
            .map(|x| format!("v{x}"))
            .collect::<Vec<_>>()
            .join(",");
        Ok(format!("metal::{name}({args})"))
    }

    pub fn expr(&self, op: Op, t: Id, args: &[Id]) -> Result<String> {
        use Op::*;
        let ty = self.msl_type(t)?;
        let same = |x| ensure(self.tid(x)? == t, format!("{op:?} operand type"));
        let binary = |x, y, s: &str| -> Result<std::string::String> {
            same(x)?;
            same(y)?;
            Ok(format!("(v{x} {s} v{y})"))
        };
        Ok(match (op, args) {
            (ExtInst, [set, k, ids @ ..]) => self.ext(t, *set, *k, ids)?,
            (CompositeConstruct, ids) => self.construct(t, ids, false)?,
            (CompositeExtract, [v, path @ ..]) => {
                let (e, s) = self.component_path(self.tid(*v)?, path)?;
                ensure(e == t, "extract type")?;
                format!("v{v}{s}")
            }
            (VectorShuffle, [x, y, indices @ ..]) => {
                let (s, n) = self.lanes(t)?;
                let (a, p) = self.lanes(self.tid(*x)?)?;
                let (b, q) = self.lanes(self.tid(*y)?)?;
                ensure(
                    s == a && s == b && p > 1 && q > 1 && n > 1 && indices.len() == n as usize,
                    "shuffle shape",
                )?;
                let mut lanes = vec![];
                for &i in indices {
                    ensure(i < p + q, "shuffle lane")?;
                    lanes.push(if i < p {
                        format!("v{x}[{i}]")
                    } else {
                        format!("v{y}[{}]", i - p)
                    });
                }
                format!("{ty}({})", lanes.join(","))
            }
            (CopyObject, &[x]) => {
                same(x)?;
                format!("v{x}")
            }
            (Bitcast, &[x]) => {
                let (a, n) = self.lanes(t)?;
                let (b, m) = self.lanes(self.tid(x)?)?;
                ensure(n == m && a != &Ty::Bool && b != &Ty::Bool, "bitcast lanes")?;
                format!("as_type<{ty}>(v{x})")
            }
            (ConvertUToF | ConvertSToF, &[x]) => {
                let (s, n) = self.lanes(t)?;
                let expected = if op == ConvertUToF { Ty::U32 } else { Ty::I32 };
                ensure(
                    s == &Ty::F32 && self.lanes(self.tid(x)?)? == (&expected, n),
                    "integer conversion type",
                )?;
                format!("{ty}(v{x})")
            }
            (ConvertFToU | ConvertFToS, &[x]) => {
                let (s, n) = self.lanes(t)?;
                let (expected, func) = if op == ConvertFToU {
                    (Ty::U32, "to_u")
                } else {
                    (Ty::I32, "to_i")
                };
                ensure(
                    *s == expected && self.is_f32(x, n)?,
                    "float conversion type",
                )?;
                if n == 1 {
                    format!("{func}(v{x})")
                } else {
                    let lanes = (0..n)
                        .map(|i| format!("{func}(v{x}[{i}])"))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{ty}({lanes})")
                }
            }
            (FNegate, &[x]) => {
                same(x)?;
                ensure(self.lanes(t)?.0 == &Ty::F32, "float negation")?;
                format!("-v{x}")
            }
            (FAdd | FSub | FMul | FDiv, &[x, y]) => {
                ensure(self.lanes(t)?.0 == &Ty::F32, "float arithmetic")?;
                binary(
                    x,
                    y,
                    match op {
                        FAdd => "+",
                        FSub => "-",
                        FMul => "*",
                        _ => "/",
                    },
                )?
            }
            (IAdd | ISub | IMul | BitwiseAnd | BitwiseOr | BitwiseXor, &[x, y]) => {
                let (s, n) = self.lanes(t)?;
                ensure(matches!(s, Ty::I32 | Ty::U32), "integer arithmetic")?;
                let symbol = match op {
                    IAdd => "+",
                    ISub => "-",
                    IMul => "*",
                    BitwiseAnd => "&",
                    BitwiseOr => "|",
                    _ => "^",
                };
                ensure(self.is_int(x, n)? && self.is_int(y, n)?, "integer widths")?;
                let u = if n == 1 {
                    "uint".into()
                } else {
                    format!("uint{n}")
                };
                format!("as_type<{ty}>(as_type<{u}>(v{x}) {symbol} as_type<{u}>(v{y}))")
            }
            (VectorTimesScalar, &[x, y]) => {
                same(x)?;
                ensure(
                    matches!(self.ty(t)?,Ty::Vector(s,_) if self.ty(*s)?==&Ty::F32 && self.tid(y)?==*s),
                    "vector times scalar",
                )?;
                format!("v{x} * v{y}")
            }
            (MatrixTimesVector | VectorTimesMatrix, &[x, y]) => {
                let (matrix, vector) = if op == MatrixTimesVector {
                    (x, y)
                } else {
                    (y, x)
                };
                let Ty::Matrix(col, n) = *self.value(matrix)? else {
                    return Err(invalid("matrix multiply"));
                };
                let rows = self.members(col)?;
                let (input, output) = if op == MatrixTimesVector {
                    (n, rows)
                } else {
                    (rows, n)
                };
                ensure(
                    self.is_f32(vector, input)? && self.lanes(t)? == (&Ty::F32, output),
                    "matrix dimensions",
                )?;
                format!("v{x} * v{y}")
            }
            (Dot, &[x, y]) => {
                ensure(
                    self.ty(t)? == &Ty::F32
                        && self.tid(x)? == self.tid(y)?
                        && matches!(self.value(x)?,Ty::Vector(s,_) if self.ty(*s)?==&Ty::F32),
                    "dot types",
                )?;
                format!("metal::dot(v{x},v{y})")
            }
            (LogicalNot, &[x]) => {
                same(x)?;
                ensure(self.ty(t)? == &Ty::Bool, "logical operand")?;
                format!("!v{x}")
            }
            (LogicalAnd | LogicalOr, &[x, y]) => {
                ensure(self.ty(t)? == &Ty::Bool, "logical operand")?;
                binary(x, y, if op == LogicalAnd { "&&" } else { "||" })?
            }
            (Select, &[b, x, y]) => {
                same(x)?;
                same(y)?;
                ensure(self.value(b)? == &Ty::Bool, "scalar select condition")?;
                format!("v{b} ? v{x} : v{y}")
            }
            (
                IEqual | INotEqual | ULessThan | UGreaterThan | UGreaterThanEqual | ULessThanEqual
                | SLessThan | SGreaterThan | SGreaterThanEqual | SLessThanEqual | FOrdLessThan
                | FOrdGreaterThan | FOrdEqual | FOrdLessThanEqual | FOrdGreaterThanEqual,
                &[x, y],
            ) => {
                ensure(
                    self.ty(t)? == &Ty::Bool && self.tid(x)? == self.tid(y)?,
                    "comparison type",
                )?;
                let input = self.value(x)?;
                let good = match op {
                    IEqual | INotEqual => matches!(input, Ty::I32 | Ty::U32),
                    ULessThan | UGreaterThan | UGreaterThanEqual | ULessThanEqual => {
                        input == &Ty::U32
                    }
                    SLessThan | SGreaterThan | SGreaterThanEqual | SLessThanEqual => {
                        input == &Ty::I32
                    }
                    _ => input == &Ty::F32,
                };
                ensure(good, "comparison signedness/type")?;
                let s = match op {
                    IEqual | FOrdEqual => "==",
                    INotEqual => "!=",
                    ULessThan | SLessThan | FOrdLessThan => "<",
                    UGreaterThan | SGreaterThan | FOrdGreaterThan => ">",
                    ULessThanEqual | SLessThanEqual | FOrdLessThanEqual => "<=",
                    _ => ">=",
                };
                format!("v{x} {s} v{y}")
            }
            _ => return Err(unsupported(format!("operation {op:?} or operands"))),
        })
    }
}
