//! Optional passes run after entry selection and Naga's typed override evaluation.
//! Do not rewrite floating point operations, move loads or infer access from MSL text.

use naga::{
    compact::{compact, KeepUnused},
    valid::{Capabilities, GlobalUse, ModuleInfo, ValidationFlags, Validator},
    Block, Expression, ImageClass, Literal, Module, Statement, StorageAccess, SwitchCase,
    SwitchValue, TypeInner,
};

use crate::{Error, ErrorCode};

/// Counts for the optional passes only. Entry selection and specialization also
/// compact the module in the reference path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptimizationReport {
    /// Ifs resolved and switches with unreachable cases removed.
    pub branches_folded: usize,
    pub functions_removed: usize,
    pub globals_removed: usize,
    pub expressions_removed: usize,
    pub write_only_textures: usize,
}

fn expression_count(module: &Module) -> usize {
    module
        .functions
        .iter()
        .map(|(_, f)| f.expressions.len())
        .sum::<usize>()
        + module.entry_points[0].function.expressions.len()
}

// process_overrides can leave a reference to a resolved module constant here.
fn literal(
    expr: &Expression,
    constants: &naga::Arena<naga::Constant>,
    globals: &naga::Arena<Expression>,
    types: &naga::UniqueArena<naga::Type>,
) -> Option<Literal> {
    let mut e = expr;
    while let Expression::Constant(c) = *e {
        e = &globals[constants[c].init];
    }
    match e {
        Expression::Literal(v) => Some(*v),
        Expression::ZeroValue(ty) => match types[*ty].inner {
            TypeInner::Scalar(naga::Scalar::BOOL) => Some(Literal::Bool(false)),
            TypeInner::Scalar(naga::Scalar::I32) => Some(Literal::I32(0)),
            TypeInner::Scalar(naga::Scalar::U32) => Some(Literal::U32(0)),
            _ => None,
        },
        _ => None,
    }
}

fn prune_switch(cases: &mut Vec<SwitchCase>, value: Literal) -> bool {
    let target = match value {
        Literal::I32(v) => SwitchValue::I32(v),
        Literal::U32(v) => SwitchValue::U32(v),
        _ => return false,
    };
    // Validated switches have a default and cannot fall through the final case.
    // Keep the switch itself as a break target, including inside enclosing loops.
    let start = cases
        .iter()
        .position(|c| c.value == target)
        .unwrap_or_else(|| {
            cases
                .iter()
                .position(|c| c.value == SwitchValue::Default)
                .unwrap()
        });
    let end = start + cases[start..].iter().position(|c| !c.fall_through).unwrap() + 1;
    if start == 0 && end == cases.len() {
        return false;
    }
    cases.truncate(end);
    cases.drain(..start);
    if !cases.iter().any(|c| c.value == SwitchValue::Default) {
        cases[0].value = SwitchValue::Default;
    }
    true
}

fn fold(
    block: &mut Block,
    value: &impl Fn(naga::Handle<Expression>) -> Option<Literal>,
    count: &mut usize,
) {
    for statement in block.iter_mut() {
        match statement {
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                if let Some(Literal::Bool(take)) = value(*condition) {
                    let selected = if take { accept } else { reject };
                    fold(selected, value, count);
                    // Keep the lexical scope and all statements in the chosen arm.
                    *statement = Statement::Block(std::mem::take(selected));
                    *count += 1;
                } else {
                    fold(accept, value, count);
                    fold(reject, value, count);
                }
            }
            Statement::Block(inner) => fold(inner, value, count),
            Statement::Loop {
                body, continuing, ..
            } => {
                fold(body, value, count);
                fold(continuing, value, count);
            }
            Statement::Switch { selector, cases } => {
                if value(*selector).is_some_and(|v| prune_switch(cases, v)) {
                    *count += 1;
                }
                for case in cases {
                    fold(&mut case.body, value, count);
                }
            }
            _ => {}
        }
    }
}

fn revalidate(module: &Module, caps: Capabilities, pass: &str) -> Result<ModuleInfo, Error> {
    Validator::new(ValidationFlags::all(), caps)
        .validate_resolved_overrides(module)
        .map_err(|e| Error::Convert {
            code: ErrorCode::UnableToVerifyModule,
            message: format!("IR after {pass}: {e:?}"),
        })
}

pub(super) fn optimize(
    module: &mut Module,
    mut info: ModuleInfo,
    caps: Capabilities,
    keep: KeepUnused,
) -> Result<(ModuleInfo, OptimizationReport), Error> {
    let mut report = OptimizationReport::default();
    let before = (
        module.functions.len(),
        module.global_variables.len(),
        expression_count(module),
    );
    for f in module
        .functions
        .iter_mut()
        .map(|(_, f)| f)
        .chain(std::iter::once(&mut module.entry_points[0].function))
    {
        fold(
            &mut f.body,
            &|h| {
                literal(
                    &f.expressions[h],
                    &module.constants,
                    &module.global_expressions,
                    &module.types,
                )
            },
            &mut report.branches_folded,
        );
        // Names otherwise keep expressions from discarded arms (including call
        // results) alive. Keep direct named globals used for interface declarations.
        f.named_expressions
            .retain(|h, _| matches!(f.expressions[*h], Expression::GlobalVariable(_)));
    }
    compact(module, keep);
    report.functions_removed = before.0 - module.functions.len();
    report.globals_removed = before.1 - module.global_variables.len();
    report.expressions_removed = before.2 - expression_count(module);
    if report.branches_folded > 0
        || report.functions_removed > 0
        || report.globals_removed > 0
        || report.expressions_removed > 0
    {
        info = revalidate(module, caps, "branch folding and dead code removal")?;
    }

    // The writer propagates global image types into callees. Leave a type
    // alone if any function takes it explicitly, since changing just the
    // global in that case could break the callee's argument type.
    for (h, var) in module.global_variables.iter_mut() {
        let usage = info.get_entry_point(0)[h];
        if !usage.contains(GlobalUse::WRITE)
            || usage.intersects(GlobalUse::READ | GlobalUse::ATOMIC)
        {
            continue;
        }
        let TypeInner::Image {
            dim,
            arrayed,
            class: ImageClass::Storage { format, access },
        } = module.types[var.ty].inner
        else {
            continue;
        };
        if access != StorageAccess::LOAD | StorageAccess::STORE
            || module
                .functions
                .iter()
                .any(|(_, f)| f.arguments.iter().any(|arg| arg.ty == var.ty))
        {
            continue;
        }
        let ty = naga::Type {
            name: None,
            inner: TypeInner::Image {
                dim,
                arrayed,
                class: ImageClass::Storage {
                    format,
                    access: StorageAccess::STORE,
                },
            },
        };
        var.ty = module.types.insert(ty, module.types.get_span(var.ty));
        report.write_only_textures += 1;
    }
    if report.write_only_textures > 0 {
        info = revalidate(module, caps, "write-only storage texture narrowing")?;
    }
    Ok((info, report))
}
