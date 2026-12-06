//! Fuse a single-use, same-block fast fmul into one fast fadd or fsub.
//! Keep the verified SSA and its original locations for all analyses. Only
//! emission omits the temporary. Nothing speculates a memory operation.
use super::{emit::value, ir::*, optimize::Optimization, stream, Result};
use std::collections::BTreeMap;

// DXIL.rst, "Precise qualifier" and "Shader Flags". The DXC bitcode
// dialect encodes UnsafeAlgebra alone (HLSL) or with the other four fast
// flags. A subset such as NoNaNs does not grant refactoring permission.
fn fast(flags: u32) -> bool {
    matches!(flags, 1 | 31)
}

pub(super) fn allowed(module: &stream::Block, flags: u64) -> bool {
    const ATTACHMENTS: u64 = 16;
    // Until the importer preserves per-instruction attachments, decline
    // the entire function if it carries any, including dx.precise.
    flags & 3 == 0
        && module.children(ATTACHMENTS).next().is_none()
        && module
            .children(crate::bitcode::FUNCTION_BLOCK)
            .all(|body| body.children(ATTACHMENTS).next().is_none())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    Add,
    SubtractAddend,
    SubtractProduct,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Fused {
    x: Id,
    y: Id,
    z: Id,
    sign: Sign,
}

impl Fused {
    pub(super) fn expression(self, ir: &Shader) -> Result<String> {
        let x = value(ir, self.x)?;
        let y = value(ir, self.y)?;
        let z = value(ir, self.z)?;
        Ok(match self.sign {
            Sign::Add => format!("fma({x}, {y}, {z})"),
            Sign::SubtractAddend => format!("fma({x}, {y}, -({z}))"),
            Sign::SubtractProduct => format!("fma(-({x}), {y}, {z})"),
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Action {
    Product,
    Sum(Fused),
}

pub(super) fn derive(ir: &Shader, changes: &mut Vec<Optimization>) -> BTreeMap<Id, Action> {
    let mut actions = BTreeMap::new();
    if !ir.can_fuse_products || ir.disable_optimizations {
        return actions;
    }
    let mut uses = vec![0u8; ir.values.len()];
    for b in &ir.blocks {
        for id in b
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(b.exit.operand())
        {
            uses[id] = uses[id].saturating_add(1);
        }
    }
    for block in &ir.blocks {
        let mut products = BTreeMap::new();
        for i in &block.code {
            let (Some(id), Op::Binary { code, flags }) = (i.result, &i.op) else {
                continue;
            };
            if ir.values[id].ty != FLOAT || !fast(*flags) {
                continue;
            }
            let [a, b] = i.args[..] else { continue };
            if *code == 2 && uses[id] == 1 {
                products.insert(id, (a, b));
                continue;
            }
            if !matches!(*code, 0 | 1) {
                continue;
            }
            let (product, (x, y), z, right) = if let Some(&pair) = products.get(&a) {
                (a, pair, b, false)
            } else if let Some(&pair) = products.get(&b) {
                (b, pair, a, true)
            } else {
                continue;
            };
            let sign = if *code == 0 {
                Sign::Add
            } else if right {
                Sign::SubtractProduct
            } else {
                Sign::SubtractAddend
            };
            actions.insert(product, Action::Product);
            actions.insert(id, Action::Sum(Fused { x, y, z, sign }));
            changes.push(Optimization {
                pass: "fuse_products",
                block: i.loc.block,
                instruction: Some(i.loc.instruction),
                value: Some(id),
                reason: format!(
                    "contract single-use fast product v{product} with its fast consumer"
                ),
            });
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn do_not_cross_a_block_or_another_use() {
        let pair = |mul, add, split, shared| {
            let mut ir = Shader {
                values: (0..6)
                    .map(|_| Value {
                        ty: FLOAT,
                        data: Data::Result,
                    })
                    .collect(),
                can_fuse_products: true,
                blocks: vec![Block::default()],
                ..Default::default()
            };
            let op = |id, code, flags, args: Vec<Id>| Inst {
                loc: Location {
                    block: 0,
                    instruction: id,
                },
                result: Some(id),
                op: Op::Binary { code, flags },
                args,
            };
            ir.blocks[0].code.push(op(3, 2, mul, vec![0, 1]));
            if split {
                ir.blocks[0].exit = Exit::Jump(1);
                ir.blocks.push(Block::default());
            }
            let block = ir.blocks.last_mut().unwrap();
            block.code.push(op(4, 0, add, vec![2, 3]));
            if shared {
                block.code.push(op(5, 0, add, vec![0, 3]));
            }
            ir
        };
        let n = |ir: &Shader| derive(ir, &mut Vec::new()).len();
        for mul in [0, 1, 2, 30, 31] {
            for add in [0, 1, 2, 30, 31] {
                assert_eq!(
                    n(&pair(mul, add, false, false)),
                    if fast(mul) && fast(add) { 2 } else { 0 }
                );
            }
        }
        assert_eq!(n(&pair(31, 31, true, false)), 0);
        assert_eq!(n(&pair(31, 31, false, true)), 0);
        let mut ir = pair(31, 31, false, false);
        ir.disable_optimizations = true;
        assert_eq!(n(&ir), 0);
        ir.disable_optimizations = false;
        ir.can_fuse_products = false;
        assert_eq!(n(&ir), 0);
        ir.can_fuse_products = true;
        ir.values[3].ty = MIN_FLOAT;
        assert_eq!(n(&ir), 0);
    }

    #[test]
    fn refactoring_needs_both_permissions() {
        let module = stream::Block::default();
        for flags in 0..32 {
            assert_eq!(fast(flags), flags == 1 || flags == 31);
        }
        assert!(allowed(&module, 16));
        for flags in 1..=3 {
            assert!(!allowed(&module, 16 | flags));
        }
    }
}
