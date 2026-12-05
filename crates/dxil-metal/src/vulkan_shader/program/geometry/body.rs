//! Lower the validated, structured Naga function. Materialize every SSA
//! value at its Emit statement, including loads before subsequent writes.
//! Track whole-field writes on all incoming paths. OpEmitVertex consumes
//! every output. OpEndPrimitive changes only the strip.

use super::{
    import::{id, Module},
    layout::{count, value_type, Layout},
    *,
};
use naga::{
    BinaryOperator as Bin, Expression as E, Handle, Literal, MathFunction as Math, Statement as St,
    TypeInner as T,
};
use spirv::StorageClass as S;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

type Expr = Handle<E>;
type Written = BTreeSet<String>;

fn literal(l: Literal) -> Result<String> {
    match l {
        Literal::F32(v) => Ok(format!("as_type<float>({}u)", v.to_bits())),
        Literal::I32(v) => Ok(format!("as_type<int>({}u)", v as u32)),
        Literal::U32(v) => Ok(format!("{v}u")),
        Literal::Bool(v) => Ok(v.to_string()),
        _ => Err(unsupported("literal")),
    }
}

fn construct(m: &Module, ty: Handle<naga::Type>, args: Vec<String>) -> Result<String> {
    let name = m.ty(ty)?;
    let args = args.join(", ");
    Ok(
        if matches!(m.ir.types[ty].inner, T::Struct { .. } | T::Array { .. }) {
            format!("{name}{{{args}}}")
        } else {
            format!("{name}({args})")
        },
    )
}

fn constant(m: &Module, h: Expr) -> Result<String> {
    match &m.ir.global_expressions[h] {
        E::Literal(l) => literal(*l),
        E::Constant(c) => constant(m, m.ir.constants[*c].init),
        E::Compose { ty, components } => construct(
            m,
            *ty,
            components
                .iter()
                .map(|&c| constant(m, c))
                .collect::<Result<_>>()?,
        ),
        _ => Err(unsupported("constant expression")),
    }
}

#[derive(Clone, Copy)]
enum Root {
    Local,
    Input,
    Output,
    Resource,
    Emit,
    End,
}

struct Place {
    root: Root,
    name: String,
    // Every logical field this access may select. The outer primitive
    // vertex axis uses [v]. A vector component reads its enclosing field.
    keys: Vec<String>,
    whole: bool,
}

struct Index {
    msl: String,
    choices: Option<u32>,
    component: bool,
}

struct Writer<'a> {
    m: &'a Module,
    layout: &'a Layout,
    declarations: String,
    // A never-written VS field can pass through direct copies, provided
    // nobody observes it. Never manufacture a value for it.
    absent: BTreeSet<Expr>,
    writes: BTreeMap<String, bool>,
    complete: Option<Written>,
    reads: Written,
}

impl Writer<'_> {
    fn expr(&self, h: Expr) -> &E {
        &self.m.ir.functions[self.m.function].expressions[h]
    }
    fn ty(&self, h: Expr) -> &T {
        self.m.info[self.m.function][h]
            .ty
            .inner_with(&self.m.ir.types)
    }
    fn type_name(&self, h: Expr) -> Result<String> {
        match self.m.info[self.m.function][h].ty.handle() {
            Some(t) => self.m.ty(t),
            None => value_type(self.ty(h)),
        }
    }
    fn value(&self, h: Expr) -> Result<String> {
        if self.absent.contains(&h) {
            return Err(unsupported("observable unwritten upstream value"));
        }
        match *self.expr(h) {
            E::Literal(l) => literal(l),
            E::Constant(c) => constant(self.m, self.m.ir.constants[c].init),
            _ => Ok(format!("e{}", h.index())),
        }
    }
    fn index(&self, base: Expr, h: Option<Expr>, literal: Option<u32>) -> Result<Index> {
        let t = match *self.ty(base) {
            T::Pointer { base, .. } => &self.m.ir.types[base].inner,
            _ => self.ty(base),
        };
        let fixed = literal.or_else(|| {
            h.and_then(|h| {
                let expr = match *self.expr(h) {
                    E::Constant(c) => &self.m.ir.global_expressions[self.m.ir.constants[c].init],
                    _ => self.expr(h),
                };
                match *expr {
                    E::Literal(Literal::U32(n)) => Some(n),
                    E::Literal(Literal::I32(n)) => Some(n as u32),
                    _ => None,
                }
            })
        });
        let n = match *t {
            T::Struct { ref members, .. } => {
                let i = fixed
                    .filter(|&i| (i as usize) < members.len())
                    .ok_or_else(|| invalid("struct index"))?;
                return Ok(Index {
                    msl: format!(".m{i}"),
                    choices: None,
                    component: false,
                });
            }
            T::Array { size, .. } => count(size)?,
            T::Vector { size, .. }
            | T::ValuePointer {
                size: Some(size), ..
            } => size as u32,
            T::Matrix { columns, .. } => columns as u32,
            _ => return Err(unsupported("index base")),
        };
        let component = matches!(t, T::Vector { .. } | T::ValuePointer { size: Some(_), .. });
        match fixed {
            Some(i) if i < n => Ok(Index {
                msl: format!("[{i}]"),
                choices: None,
                component,
            }),
            Some(_) => Err(unsupported("out-of-range constant index")),
            // The contract requires in-range accesses. Bound the Metal
            // access even for a source invocation outside that contract.
            None => Ok(Index {
                msl: format!(
                    "[min(uint({}), {}u)]",
                    self.value(h.ok_or_else(|| invalid("index"))?)?,
                    n - 1
                ),
                choices: Some(n),
                component,
            }),
        }
    }
    fn place(&self, h: Expr) -> Result<Place> {
        match *self.expr(h) {
            E::LocalVariable(v) => {
                let name = format!("l{}", v.index());
                Ok(Place {
                    root: Root::Local,
                    keys: vec![name.clone()],
                    whole: true,
                    name,
                })
            }
            E::GlobalVariable(g) => {
                let var = id(&self.m.ir.global_variables[g].name)?;
                let root = if var == self.m.emit {
                    Root::Emit
                } else if var == self.m.end {
                    Root::End
                } else {
                    match self.m.storage.get(&var) {
                        Some(S::Input) => Root::Input,
                        Some(S::Output) => Root::Output,
                        Some(S::PushConstant | S::Uniform) => Root::Resource,
                        _ => return Err(unsupported("global access")),
                    }
                };
                let name = format!("s.g{}", g.index());
                Ok(Place {
                    root,
                    keys: vec![name.clone()],
                    whole: true,
                    name,
                })
            }
            E::Access { base, .. } | E::AccessIndex { base, .. } => {
                let mut p = self.place(base)?;
                let index = match *self.expr(h) {
                    E::Access { index, .. } => self.index(base, Some(index), None)?,
                    E::AccessIndex { index, .. } => self.index(base, None, Some(index))?,
                    _ => unreachable!(),
                };
                let vertex_axis = self.m.modes.is_some()
                    && matches!(p.root, Root::Input)
                    && matches!(self.expr(base), E::GlobalVariable(_));
                p.name.push_str(&index.msl);
                if index.component || !matches!(p.root, Root::Input | Root::Output) {
                    p.whole = false;
                } else if vertex_axis {
                    p.keys[0].push_str("[v]");
                } else if let Some(n) = index.choices {
                    p.keys = p
                        .keys
                        .iter()
                        .flat_map(|base| (0..n).map(move |j| format!("{base}[{j}]")))
                        .collect();
                } else {
                    for key in &mut p.keys {
                        key.push_str(&index.msl);
                    }
                }
                Ok(p)
            }
            _ => Err(unsupported("indirect pointer")),
        }
    }

    fn load(&mut self, h: Expr, ptr: Expr, written: &Written) -> Result<Option<String>> {
        let p = self.place(ptr)?;
        match p.root {
            Root::Input | Root::Output => {
                // Whole aggregate loads and mixed defined/unspecified
                // dynamic selections cannot be represented by one value.
                let mut defined = None;
                for key in &p.keys {
                    let io = self
                        .layout
                        .fields
                        .get(key)
                        .ok_or_else(|| unsupported(format!("interface load {key}")))?;
                    self.reads.insert(key.clone());
                    if !io.input && (!written.contains(key) || self.writes.get(key) != Some(&true))
                    {
                        return Err(unsupported("read of unwritten output"));
                    }
                    if defined
                        .replace(io.field.defined)
                        .is_some_and(|v| v != io.field.defined)
                    {
                        return Err(unsupported("dynamic selection of unspecified input"));
                    }
                }
                if defined == Some(false) {
                    self.absent.insert(h);
                    return Ok(None);
                }
            }
            Root::Local if !written.contains(&p.keys[0]) => {
                return Err(unsupported("read of uninitialized local"))
            }
            Root::Local | Root::Resource => {}
            _ => return Err(invalid("read from event")),
        }
        Ok(Some(p.name))
    }

    fn expression(&mut self, h: Expr, written: &Written) -> Result<Option<String>> {
        if matches!(self.ty(h), T::Pointer { .. } | T::ValuePointer { .. }) {
            return Ok(None);
        }
        let v = |x| self.value(x);
        let text = match self.expr(h) {
            E::Load { pointer } => return self.load(h, *pointer, written),
            E::Compose { ty, components } => construct(
                self.m,
                *ty,
                components.iter().map(|&c| v(c)).collect::<Result<_>>()?,
            )?,
            E::Splat { value, .. } => format!("{}({})", self.type_name(h)?, v(*value)?),
            E::Access { base, index } => {
                format!(
                    "{}{}",
                    v(*base)?,
                    self.index(*base, Some(*index), None)?.msl
                )
            }
            E::AccessIndex { base, index } => {
                format!(
                    "{}{}",
                    v(*base)?,
                    self.index(*base, None, Some(*index))?.msl
                )
            }
            E::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let lanes: String = pattern[..*size as usize]
                    .iter()
                    .map(|c| b"xyzw"[*c as usize] as char)
                    .collect();
                format!("{}.{}", v(*vector)?, lanes)
            }
            E::Unary { op, expr } => {
                let op = match op {
                    naga::UnaryOperator::Negate => "-",
                    naga::UnaryOperator::LogicalNot => "!",
                    _ => return Err(unsupported("unary op")),
                };
                format!("{op}({})", v(*expr)?)
            }
            E::Binary { op, left, right } => {
                let symbol = match op {
                    Bin::Add => "+",
                    Bin::Subtract => "-",
                    Bin::Multiply => "*",
                    Bin::Divide => "/",
                    Bin::Equal => "==",
                    Bin::NotEqual => "!=",
                    Bin::Less => "<",
                    Bin::LessEqual => "<=",
                    Bin::Greater => ">",
                    Bin::GreaterEqual => ">=",
                    Bin::And => "&",
                    Bin::InclusiveOr => "|",
                    Bin::ExclusiveOr => "^",
                    _ => return Err(unsupported(format!("binary {op:?}"))),
                };
                let (a, b) = (v(*left)?, v(*right)?);
                // SPIR-V integer arithmetic wraps. Avoid signed C++ overflow.
                if matches!(op, Bin::Add | Bin::Subtract | Bin::Multiply)
                    && self.ty(h).scalar_kind() == Some(naga::ScalarKind::Sint)
                {
                    let t = self.type_name(h)?;
                    format!("as_type<{t}>(as_type<u{t}>({a}) {symbol} as_type<u{t}>({b}))")
                } else {
                    format!("({a} {symbol} {b})")
                }
            }
            E::Math {
                fun,
                arg,
                arg1,
                arg2: None,
                arg3: None,
            } => {
                let f = match fun {
                    Math::Abs => "abs",
                    Math::Sin => "precise::sin",
                    Math::Cos => "precise::cos",
                    Math::Normalize => "precise::normalize",
                    Math::Cross => "cross",
                    Math::Dot => "dot",
                    Math::Transpose => "transpose",
                    Math::Inverse if self.type_name(h)? == "float4x4" => "pf_inverse",
                    _ => return Err(unsupported(format!("math {fun:?}"))),
                };
                let mut args = v(*arg)?;
                if let Some(b) = arg1 {
                    write!(args, ", {}", v(*b)?).unwrap();
                }
                format!("{f}({args})")
            }
            E::As { expr, convert, .. } => {
                let t = self.type_name(h)?;
                let cast = if convert.is_some() {
                    t
                } else {
                    format!("as_type<{t}>")
                };
                format!("{cast}({})", v(*expr)?)
            }
            e => return Err(unsupported(format!("expression {e:?}"))),
        };
        Ok(Some(text))
    }

    fn snapshot(&mut self, written: &Written) {
        if let Some(all) = &mut self.complete {
            all.retain(|k| written.contains(k));
        } else {
            self.complete = Some(written.clone());
        }
    }

    fn store(
        &mut self,
        code: &mut String,
        ptr: Expr,
        value: Expr,
        written: &mut Written,
    ) -> Result<()> {
        let p = self.place(ptr)?;
        match p.root {
            Root::Emit => {
                self.snapshot(written);
                written.retain(|key| !key.starts_with("s."));
                code.push_str("  append(stream, s);\n");
                return Ok(());
            }
            Root::End => {
                code.push_str("  stream.strip = 0;\n");
                return Ok(());
            }
            Root::Output
                if p.whole && p.keys.len() == 1 && self.layout.fields.contains_key(&p.keys[0]) =>
            {
                let key = &p.keys[0];
                let defined = !self.absent.contains(&value);
                if self
                    .writes
                    .insert(key.clone(), defined)
                    .is_some_and(|v| v != defined)
                {
                    return Err(unsupported("mixed defined and unspecified writes"));
                }
                written.insert(key.clone());
                if !defined {
                    return Ok(());
                }
            }
            Root::Local if p.whole => {
                written.insert(p.keys[0].clone());
            }
            _ => {
                return Err(unsupported(format!(
                    "store to unsupported or partial field {}",
                    p.name
                )))
            }
        }
        writeln!(code, "  {} = {};", p.name, self.value(value)?).unwrap();
        Ok(())
    }

    // None means control cannot fall through. At a join only facts from
    // every reaching path survive. At loop boundaries conservatively forget
    // output writes (an earlier iteration may have emitted).
    fn block(
        &mut self,
        code: &mut String,
        block: &naga::Block,
        mut written: Written,
    ) -> Result<Option<Written>> {
        for st in block.iter() {
            match st {
                St::Emit(range) => {
                    for h in range.clone() {
                        if let Some(value) = self.expression(h, &written)? {
                            writeln!(
                                self.declarations,
                                "  {} e{};",
                                self.type_name(h)?,
                                h.index()
                            )
                            .unwrap();
                            writeln!(code, "  e{} = {value};", h.index()).unwrap();
                        }
                    }
                }
                St::Store { pointer, value } => self.store(code, *pointer, *value, &mut written)?,
                St::Block(b) => match self.block(code, b, written)? {
                    Some(w) => written = w,
                    None => return Ok(None),
                },
                St::If {
                    condition,
                    accept,
                    reject,
                } => {
                    writeln!(code, "  if ({}) {{", self.value(*condition)?).unwrap();
                    let a = self.block(code, accept, written.clone())?;
                    code.push_str("  } else {\n");
                    let b = self.block(code, reject, written)?;
                    code.push_str("  }\n");
                    written = match (a, b) {
                        (Some(a), Some(b)) => a.intersection(&b).cloned().collect(),
                        (Some(w), None) | (None, Some(w)) => w,
                        (None, None) => return Ok(None),
                    };
                }
                St::Loop {
                    body,
                    continuing,
                    break_if,
                } => {
                    written.retain(|key| !key.starts_with("s."));
                    let mut inner = String::new();
                    self.block(&mut inner, body, written.clone())?;
                    // Continue executes the continuing block before the next
                    // iteration. SSA temporaries above keep prior values live.
                    code.push_str(
                        "  for (bool first = true; ; first = false) {\n    if (!first) {\n",
                    );
                    self.block(code, continuing, written.clone())?;
                    if let Some(cond) = break_if {
                        writeln!(code, "      if ({}) break;", self.value(*cond)?).unwrap();
                    }
                    code.push_str("    }\n");
                    code.push_str(&inner);
                    code.push_str("  }\n");
                }
                St::Break => {
                    code.push_str("  break;\n");
                    return Ok(None);
                }
                St::Continue => {
                    code.push_str("  continue;\n");
                    return Ok(None);
                }
                St::Return { value: None } => {
                    if self.m.modes.is_none() {
                        self.snapshot(&written);
                    }
                    code.push_str("  return;\n");
                    return Ok(None);
                }
                _ => return Err(unsupported("control flow or effect")),
            }
        }
        Ok(Some(written))
    }
}

pub(super) fn lower(m: &Module, layout: &Layout) -> Result<(StageInfo, String)> {
    let f = &m.ir.functions[m.function];
    let mut w = Writer {
        m,
        layout,
        declarations: String::new(),
        absent: BTreeSet::new(),
        writes: BTreeMap::new(),
        complete: None,
        reads: Written::new(),
    };
    let mut written = Written::new();
    for (h, v) in f.local_variables.iter() {
        let name = format!("l{}", h.index());
        write!(w.declarations, "  {} {name}", m.ty(v.ty)?).unwrap();
        if let Some(init) = v.init {
            let value = w.value(init)?;
            write!(w.declarations, " = {value}").unwrap();
            written.insert(name);
        }
        w.declarations.push_str(";\n");
    }
    let mut code = String::new();
    if let Some(end) = w.block(&mut code, &f.body, written)? {
        if m.modes.is_none() {
            w.snapshot(&end);
        }
    }
    let mut info = m.stage.clone();
    for (key, io) in &layout.fields {
        let mut field = io.field.clone();
        if io.input {
            if field.semantic != Semantic::PointSize || w.reads.contains(key) {
                info.inputs.push(field);
            }
            continue;
        }
        let stored = w.writes.get(key).copied();
        if field.semantic == Semantic::PointSize && stored.is_none() {
            continue;
        }
        if w.complete.as_ref().is_some_and(|all| !all.contains(key)) {
            // A never-written VS varying may flow only through checked
            // uninterpreted copies. An emit never inherits an earlier write.
            if info.stage != Source::Vertex || stored.is_some() {
                return Err(unsupported(format!(
                    "missing fresh write to {:?}",
                    field.semantic
                )));
            }
            field.defined = false;
        } else {
            field.defined = stored.unwrap_or(true);
        }
        // The unit-size policy only applies when the shader omits a size.
        // An explicit copy of an unwritten value cannot select that policy.
        if field.semantic == Semantic::PointSize && !field.defined {
            return Err(unsupported("unspecified emitted point size"));
        }
        info.outputs.push(field);
    }
    info.inputs.sort_by_key(|f| f.semantic);
    info.outputs.sort_by_key(|f| f.semantic);
    match info.stage {
        Source::Geometry
            if !info
                .outputs
                .iter()
                .any(|f| f.semantic == Semantic::Position && f.defined) =>
        {
            return Err(unsupported("geometry needs a defined position"))
        }
        Source::Fragment
            if !matches!(
                info.outputs.as_slice(),
                [Field {
                    semantic: Semantic::Location(0),
                    scalar: Scalar::F32,
                    lanes: 4,
                    defined: true,
                    ..
                }]
            ) =>
        {
            return Err(unsupported("fragment must write float4 location 0"))
        }
        _ => {}
    }
    w.declarations.push_str(&code);
    Ok((info, w.declarations))
}
