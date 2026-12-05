//! Naga's SPIR-V reader resolves image reads and writes through a global or
//! function argument. Looking through a descriptor subscript returns the
//! *table* type. Pass the selected image as a typed argument instead. Keep
//! all data operands, evaluation points and image operand bits intact for
//! the common importer's checks.

use super::*;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Operation {
    op: Op,
    result: u32,
    params: Vec<u32>,
    mask: Option<u32>,
    root: u32,
}

impl Operation {
    fn emit(&self, out: &mut Writer, ty: u32, func: u32) -> Result<(), Error> {
        out.push(Op::Function, &[self.result, func, 0, ty])?;
        let mut operands = Vec::new();
        for &param in &self.params {
            operands.push(out.value(Op::FunctionParameter, param, &[])?);
        }
        let label = out.id()?;
        out.push(Op::Label, &[label])?;
        // The selector is used after import to reconstruct the global access.
        operands.remove(0);
        if self.op == Op::ImageWrite {
            operands.extend(self.mask);
            out.push(self.op, &operands)?;
            out.push(Op::Return, &[])?;
        } else {
            if let Some(mask) = self.mask {
                operands.insert(2, mask)
            }
            let result = out.value(self.op, self.result, &operands)?;
            out.push(Op::ReturnValue, &[result])?;
        }
        out.push(Op::FunctionEnd, &[])
    }
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    roots: &BTreeSet<u32>,
    d: &Declarations,
) -> Result<BTreeMap<String, ResourceBinding>, Error> {
    let mut sources = BTreeMap::new();
    if roots.is_empty()
        || !instructions(words)
            .any(|(_, op, _)| matches!(op, Some(Op::ImageRead | Op::ImageFetch | Op::ImageWrite)))
    {
        return Ok(sources);
    }
    let mut types = BTreeSet::new();
    let mut results = BTreeMap::new();
    let mut void = None;
    let mut body = false;
    let mut selected = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut out = Writer::new(words);
    let mut helpers = BTreeMap::new();
    let mut calls = BTreeMap::new();
    for (at, op, w) in instructions(words) {
        let Some(op) = op else { continue };
        if op.is_type() {
            if let Some(&ty) = w.get(1) {
                types.insert(ty);
                if op == Op::TypeVoid {
                    void = Some(ty)
                }
            }
            continue;
        }
        body |= op == Op::Function;
        // Only value-producing instructions can start with a type ID
        // inside a valid function. Exclude global annotations and type
        // declarations, which may start with a target type ID instead.
        if (body || op.is_constant() || op == Op::Undef)
            && w.len() >= 3
            && types.contains(&w[1])
            && results.insert(w[2], w[1]).is_some()
        {
            return Err(invalid("duplicate image operand ID"));
        }
        match (op, w) {
            (Op::Name, [_, _, s @ ..]) => {
                names.insert(crate::spirv_metal::spv::edit::string(s)?);
            }
            (Op::AccessChain | Op::InBoundsAccessChain, [_, _, id, root, index])
                if roots.contains(root) =>
            {
                selected.insert(*id, (*root, *index));
            }
            (Op::Load | Op::CopyObject | Op::Image | Op::SampledImage, [_, _, id, src, ..])
                if selected.contains_key(src) =>
            {
                selected.insert(*id, selected[src]);
            }
            (Op::ImageRead | Op::ImageFetch | Op::ImageWrite, _) => {
                let store = op == Op::ImageWrite;
                if !w
                    .get(if store { 1 } else { 3 })
                    .is_some_and(|id| selected.contains_key(id))
                {
                    continue;
                }
                let (result, id, args) = if store {
                    (
                        void.ok_or_else(|| invalid("missing void type"))?,
                        out.id()?,
                        &w[1..],
                    )
                } else {
                    (w[1], w[2], &w[3..])
                };
                let mut args = args.to_vec();
                let literal = if store { 3 } else { 2 };
                if args.len() < literal || (store && args.len() > 4) {
                    return Err(invalid("malformed image operation"));
                }
                let mask = (args.len() > literal).then(|| args.remove(literal));
                let (root, index) = selected[&args[0]];
                let needed = if store {
                    StorageAccess::STORE
                } else {
                    StorageAccess::LOAD
                };
                if d.access.get(&root).is_some_and(|a| !a.contains(needed)) {
                    return Err(invalid("image operation violates source access"));
                }
                args.insert(0, index);
                let params =
                    args.iter()
                        .map(|id| {
                            results.get(id).copied().ok_or_else(|| {
                                invalid(format!("missing image operand type for %{id}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                let operation = Operation {
                    op,
                    result,
                    params,
                    mask,
                    root,
                };
                let (_, func) = match helpers.entry(operation) {
                    std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        *e.insert((out.id()?, out.id()?))
                    }
                };
                let mut call = vec![result, id, func];
                call.extend(args);
                calls.insert(at, call);
            }
            _ => {}
        }
    }
    if calls.is_empty() {
        return Ok(sources);
    }
    let mut emitted = false;
    let mut named = false;
    for (at, op, w) in instructions(words) {
        if !named && op.is_some_and(Op::is_annotation) {
            for (operation, &(_, func)) in &helpers {
                let root = operation.root;
                let name = format!("pf_image_access_{func}");
                if names.contains(&name) {
                    return Err(unsupported("image helper name collision"));
                }
                let mut bytes = name.as_bytes().to_vec();
                bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
                let mut args = vec![func];
                args.extend(
                    bytes
                        .chunks_exact(4)
                        .map(|c| u32::from_le_bytes(c.try_into().unwrap())),
                );
                out.push(Op::Name, &args)?;
                sources.insert(
                    name,
                    ResourceBinding {
                        group: d.sets[&root],
                        binding: d.bindings[&root],
                    },
                );
            }
            named = true;
        }
        if !emitted && op == Some(Op::Function) {
            for (operation, &(ty, _)) in &helpers {
                let mut args = vec![ty, operation.result];
                args.extend(&operation.params);
                out.push(Op::TypeFunction, &args)?;
            }
            for (operation, &(ty, func)) in &helpers {
                operation.emit(&mut out, ty, func)?
            }
            emitted = true;
        }
        if let Some(args) = calls.get(&at) {
            out.push(Op::FunctionCall, args)?
        } else {
            out.copy(w)
        }
    }
    *words = out.finish();
    Ok(sources)
}

// Naga validation requires storage writes to be rooted at a global. Its
// MSL writer also needs the global to choose the image access qualifier.
// Reconnect the parsed instruction to precisely that table. The SPIR-V
// importer puts globals before arguments and arguments before their uses.
// Reuse the image argument's position for the selected element, keeping all
// imported coordinate projections and the original evaluation order.
pub(in crate::spirv_metal::extensions::arrays) fn restore(
    module: &mut naga::Module,
    sources: &BTreeMap<String, ResourceBinding>,
) -> Result<(), Error> {
    use naga::{Expression as E, Span, Statement as S, TypeInner as T};
    if sources.is_empty() {
        return Ok(());
    }
    let mut callees = BTreeMap::new();
    let mismatch = || invalid("unexpected imported image helper");
    for (handle, f) in module.functions.iter_mut() {
        let Some(rb) = f.name.as_ref().and_then(|name| sources.get(name)) else {
            continue;
        };
        let (global, g) = module
            .global_variables
            .iter()
            .find(|(_, g)| g.binding == Some(*rb))
            .ok_or_else(mismatch)?;
        let T::BindingArray { base: element, .. } = module.types[g.ty].inner else {
            return Err(mismatch());
        };
        if f.arguments.get(1).map(|a| a.ty) != Some(element) {
            return Err(mismatch());
        }
        let find = |expr: E| {
            f.expressions
                .iter()
                .find_map(|(h, e)| (*e == expr).then_some(h))
                .ok_or_else(mismatch)
        };
        let base = find(E::GlobalVariable(global))?;
        let index = find(E::FunctionArgument(0))?;
        let image = find(E::FunctionArgument(1))?;
        if base >= image || index >= image {
            return Err(mismatch());
        }
        f.arguments.remove(1);
        f.expressions[image] = E::Access { base, index };
        for (_, e) in f.expressions.iter_mut() {
            if let E::FunctionArgument(i) = e {
                if *i > 1 {
                    *i -= 1
                }
            }
        }
        let mut emit = naga::Block::new();
        emit.push(
            S::Emit(naga::Range::new_from_bounds(image, image)),
            Span::UNDEFINED,
        );
        f.body.splice(0..0, emit);
        callees.insert(handle, global);
    }
    if callees.len() != sources.len() {
        return Err(mismatch());
    }
    for f in module
        .functions
        .iter_mut()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter_mut().map(|e| &mut e.function))
    {
        let mut blocks = vec![&mut f.body];
        while let Some(block) = blocks.pop() {
            for s in block.iter_mut() {
                match s {
                    S::Block(b) => blocks.push(b),
                    S::If { accept, reject, .. } => blocks.extend([accept, reject]),
                    S::Loop {
                        body, continuing, ..
                    } => blocks.extend([body, continuing]),
                    S::Switch { cases, .. } => blocks.extend(cases.iter_mut().map(|c| &mut c.body)),
                    S::Call {
                        function,
                        arguments,
                        ..
                    } if callees.contains_key(function) => {
                        let image = *arguments.get(1).ok_or_else(mismatch)?;
                        let base = match f.expressions[image] {
                            E::Access { base, index } if index == arguments[0] => base,
                            E::AccessIndex { base, index } => {
                                let value = match f.expressions[arguments[0]] {
                                    E::Constant(c) => {
                                        &module.global_expressions[module.constants[c].init]
                                    }
                                    ref expr => expr,
                                };
                                match *value {
                                    E::Literal(naga::Literal::U32(n)) if n == index => base,
                                    E::Literal(naga::Literal::I32(n))
                                        if n >= 0 && n as u32 == index =>
                                    {
                                        base
                                    }
                                    _ => return Err(mismatch()),
                                }
                            }
                            _ => return Err(mismatch()),
                        };
                        if !matches!(f.expressions[base],E::GlobalVariable(h) if h==callees[function])
                        {
                            return Err(mismatch());
                        }
                        arguments.remove(1);
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
