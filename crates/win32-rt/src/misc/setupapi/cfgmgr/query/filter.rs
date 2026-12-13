//! DEVPROP_FILTER_EXPRESSION decoding and evaluation. Operator layout and
//! validation adapted from Wine 12.0-rc2 include/devfiltertypes.h and
//! dlls/cfgmgr32/{devobject.c,tests/cfgmgr32.c}, Copyright (C) 2023
//! Mohamad Al-Jaf and 2025 Vibhav Pant. LGPL-2.1-or-later.
//! Numeric and list operations follow the documented DEVPROP_OPERATOR rules.

use super::*;
use std::cmp::Ordering;

const NOT: u32 = 0x10000;
const IGNORE_CASE: u32 = 0x20000;
const AND_OPEN: u32 = 0x100000;
const AND_CLOSE: u32 = 0x200000;
const OR_OPEN: u32 = 0x300000;
const OR_CLOSE: u32 = 0x400000;
const NOT_OPEN: u32 = 0x500000;
const NOT_CLOSE: u32 = 0x600000;
const ARRAY_CONTAINS: u32 = 0x10000000;
const ARRAY: u32 = 0x1000;

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Expression {
    operator: u32,
    pad: u32,
    prop: Property,
}

pub(super) const RECORD_SIZE: usize = size_of::<Expression>();
const _: () = assert!(RECORD_SIZE == 56);

enum Instruction {
    Open(u32),
    Close,
    Test {
        operator: u32,
        key: Composite,
        operand: Value,
    },
}

pub(super) struct Filter(Vec<Instruction>);

impl Filter {
    // Parse the complete expression before returning any objects or changing
    // output variables. Flat stacks avoid recursion on nested guest input.
    pub(super) unsafe fn read(count: u32, data: *const u8) -> Fallible<Self> {
        let mut result = Vec::with_capacity(count as usize);
        let mut groups = Vec::new();
        let mut remaining = 16usize * 1024 * 1024;
        for i in 0..count as usize {
            let Expression { operator, prop, .. } =
                data.cast::<Expression>().add(i).read_unaligned();
            if (prop.data == 0) != (prop.size == 0) {
                return Err(E_INVALIDARG);
            }
            match operator {
                AND_OPEN | OR_OPEN | NOT_OPEN => {
                    groups.push((operator, i));
                    result.push(Instruction::Open(operator));
                }
                AND_CLOSE | OR_CLOSE | NOT_CLOSE => {
                    let (open, position) = groups.pop().ok_or(E_INVALIDARG)?;
                    if operator != open + 0x100000 || position + 1 == i {
                        return Err(E_INVALIDARG);
                    }
                    result.push(Instruction::Close);
                }
                _ => {
                    let key = prop.key.validate()?;
                    let comparison = operator & !(NOT | IGNORE_CASE);
                    let mut bytes = Vec::new();
                    match comparison {
                        // Native tests accept NONE but it never matches.
                        0 if operator == 0 => {}
                        1 => {} // EXISTS ignores the operand's type and contents.
                        2..=11 | 0x1000 | 0x2000 | 0x3000 | 0x4000 | ARRAY_CONTAINS => {
                            if comparison == ARRAY_CONTAINS && operator != ARRAY_CONTAINS {
                                return Err(E_INVALIDARG);
                            }
                            let n = prop.size as usize;
                            if n > 65534 || !accessible(prop.data, n, false) {
                                return Err(E_INVALIDARG);
                            }
                            remaining = remaining.checked_sub(n).ok_or(E_OUTOFMEMORY)?;
                            if n != 0 {
                                bytes =
                                    std::slice::from_raw_parts(prop.data as *const u8, n).to_vec();
                            }
                            if !registry::properties::valid_value(prop.ty, &bytes) {
                                return Err(E_INVALIDARG);
                            }
                        }
                        _ => return Err(E_INVALIDARG),
                    }
                    result.push(Instruction::Test {
                        operator,
                        key,
                        operand: (prop.ty, bytes),
                    });
                }
            }
        }
        if !groups.is_empty() {
            return Err(E_INVALIDARG);
        }
        Ok(Self(result))
    }

    pub(super) fn matches(&self, view: &mut View<'_>) -> Fallible<bool> {
        let (mut group, mut result) = (AND_OPEN, true);
        let mut outer = Vec::new();
        for instruction in &self.0 {
            let matched = match instruction {
                Instruction::Open(operator) => {
                    outer.push((group, result));
                    group = *operator;
                    result = group != OR_OPEN;
                    continue;
                }
                Instruction::Close => {
                    // NOT negates the conjunction of its operands.
                    let matched = result ^ (group == NOT_OPEN);
                    (group, result) = outer.pop().ok_or(E_INVALIDARG)?;
                    matched
                }
                Instruction::Test {
                    operator,
                    key,
                    operand,
                } => {
                    if *operator == 0 {
                        false
                    } else {
                        let got = view.get(*key)?;
                        compare(*operator, got, operand)
                    }
                }
            };
            if group == OR_OPEN {
                result |= matched;
            } else {
                result &= matched;
            }
        }
        Ok(result)
    }
}

fn compare(operator: u32, actual: Option<&Value>, operand: &Value) -> bool {
    let op = operator & !(NOT | IGNORE_CASE);
    let ignore = operator & IGNORE_CASE != 0;
    let result = match actual {
        None => false,
        Some((ty, _)) if op == 1 => *ty != 0,
        Some((ty, value)) if op == ARRAY_CONTAINS => {
            !operand.1.is_empty()
                && *ty == (operand.0 | ARRAY)
                && operand.0 & ARRAY == 0
                && value
                    .chunks_exact(operand.1.len())
                    .any(|item| item == operand.1)
        }
        Some((DEVPROP_TYPE_STRING_LIST, value))
            if matches!(op, 0x1000 | 0x2000 | 0x3000 | 0x4000)
                && operand.0 == DEVPROP_TYPE_STRING =>
        {
            let target = text(&operand.1, ignore);
            let op = match op {
                0x1000 => 2,
                0x2000 => 9,
                0x3000 => 10,
                _ => 11,
            };
            text(value, ignore)
                .split('\0')
                .filter(|s| !s.is_empty())
                .any(|item| string_match(op, item, &target))
        }
        Some((DEVPROP_TYPE_STRING, value)) if operand.0 == DEVPROP_TYPE_STRING => {
            string_match(op, &text(value, ignore), &text(&operand.1, ignore))
        }
        Some((ty, value)) if *ty == operand.0 && value.len() == operand.1.len() => match op {
            2 => value == &operand.1,
            3..=6 => numeric(*ty, value, &operand.1).is_some_and(|order| match op {
                3 => order.is_gt(),
                4 => order.is_lt(),
                5 => order.is_ge(),
                _ => order.is_le(),
            }),
            7 | 8 if *ty == DEVPROP_TYPE_UINT32 && value.len() == 4 => {
                let a = u32::from_le_bytes(value[..].try_into().unwrap());
                let b = u32::from_le_bytes(operand.1[..].try_into().unwrap());
                (if op == 7 { a & b } else { a | b }) != 0
            }
            _ => false,
        },
        _ => false,
    };
    result ^ (operator & NOT != 0)
}

fn text(data: &[u8], ignore_case: bool) -> String {
    let mut units: Vec<_> = data
        .chunks_exact(2)
        .map(|word| u16::from_le_bytes([word[0], word[1]]))
        .collect();
    if units.last() == Some(&0) {
        units.pop();
    }
    let s = String::from_utf16_lossy(&units);
    if ignore_case {
        s.to_lowercase()
    } else {
        s
    }
}

fn string_match(op: u32, actual: &str, operand: &str) -> bool {
    match op {
        2 => actual == operand,
        9 => actual.starts_with(operand),
        10 => actual.ends_with(operand),
        11 => actual.contains(operand),
        _ => false,
    }
}

// Bytewise comparisons give wrong answers for signed values and for most
// little-endian numeric values. Non-ordered types such as GUIDs do not match.
fn numeric(ty: u32, a: &[u8], b: &[u8]) -> Option<Ordering> {
    macro_rules! cmp {
        ($ty:ty) => {{
            let a = <$ty>::from_le_bytes(a.try_into().ok()?);
            let b = <$ty>::from_le_bytes(b.try_into().ok()?);
            a.partial_cmp(&b)
        }};
    }
    match ty {
        2 => cmp!(i8),
        3 => cmp!(u8),
        4 => cmp!(i16),
        5 => cmp!(u16),
        6 | 24 => cmp!(i32),
        7 | 22 | 23 => cmp!(u32),
        8 | 14 => cmp!(i64),
        9 | 16 => cmp!(u64),
        10 => cmp!(f32),
        11 | 15 => cmp!(f64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons_use_numeric_order_array_elements_and_not_modifiers() {
        let n = (7, 256u32.to_le_bytes().to_vec());
        let one = (7, 1u32.to_le_bytes().to_vec());
        assert!(compare(3, Some(&n), &one));
        assert!(!compare(7, Some(&n), &one));
        assert!(compare(8, Some(&n), &one));
        let negative = (6, (-1i32).to_le_bytes().to_vec());
        assert!(compare(4, Some(&negative), &(6, vec![0; 4])));
        let guid = (13, GUID_HIDCLASS.to_vec());
        assert!(!compare(5, Some(&guid), &guid));
        assert!(compare(5 | NOT, Some(&guid), &guid));
        let array = (7 | ARRAY, [n.1.clone(), one.1.clone()].concat());
        assert!(compare(ARRAY_CONTAINS, Some(&array), &n));
        assert!(!compare(ARRAY_CONTAINS, Some(&array), &negative));
        let val = (18, wide_bytes("Display adapter\0"));
        let search = (18, wide_bytes("DISPLAY\0"));
        assert!(!compare(9, Some(&val), &search));
        assert!(compare(9 | IGNORE_CASE, Some(&val), &search));
        assert!(compare(1 | NOT, None, &search));
    }
}
