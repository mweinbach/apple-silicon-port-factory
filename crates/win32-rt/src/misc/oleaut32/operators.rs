//! Binary VARIANT operators adapted from Wine 12.0-rc2,
//! dlls/oleaut32/variant.c and dlls/oleaut32/tests/vartest.c.
//! Copyright 1998 Jean-Claude Cote, 2003 Jon Griffiths, 2005 Daniel Remenak,
//! 2006 Google (Benjamin Arai). LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    And,
    Or,
    Xor,
    Eqv,
    Imp,
}

type Variant = [u8; 24];
type Answer = Result<Variant, i32>;

fn tagged(vt: u16) -> Variant {
    let mut out = [0; 24];
    out[..2].copy_from_slice(&vt.to_le_bytes());
    out
}

// Keep the complement of a byte/word confined to that width. In particular
// VT_BOOL carries the raw signed WORD, even for noncanonical booleans.
fn bits(vt: u16, value: i64) -> Variant {
    let mut out = tagged(vt);
    let width = match vt {
        VT_UI1 => 1,
        VT_I2 | VT_BOOL => 2,
        VT_I4 => 4,
        _ => 8,
    };
    out[8..8 + width].copy_from_slice(&value.to_le_bytes()[..width]);
    out
}

fn real(vt: u16, value: f64) -> Variant {
    let mut out = tagged(vt);
    if vt == VT_R4 {
        out[8..12].copy_from_slice(&(value as f32).to_le_bytes());
    } else {
        out[8..16].copy_from_slice(&value.to_le_bytes());
    }
    out
}

fn validate(op: Op, [left, right]: [u16; 2]) -> Result<(), i32> {
    let flags = left & !VT_TYPEMASK;
    if flags != 0 || right & !VT_TYPEMASK != 0 {
        if op == Op::Sub && flags == right & !VT_TYPEMASK && flags & VT_ARRAY != 0 {
            return Err(DISP_E_TYPEMISMATCH);
        }
        return Err(DISP_E_BADVARTYPE);
    }
    if op == Op::Sub
        && (right == VT_RECORD || left == VT_RECORD && (right <= VT_UI1 || right == VT_I8))
    {
        return Err(DISP_E_TYPEMISMATCH);
    }
    for vt in [left, right] {
        match vt {
            VT_EMPTY..=VT_DISPATCH | VT_BOOL | VT_DECIMAL | VT_UI1 | VT_I8 => {}
            VT_I1 | VT_UI2 | VT_UI4 | VT_UI8 | VT_INT | VT_UINT
                if !matches!(op, Op::Add | Op::Mul | Op::Sub) => {}
            VT_ERROR if matches!(op, Op::Sub | Op::Div) => {}
            _ => return Err(DISP_E_BADVARTYPE),
        }
    }
    // VarSub diagnoses unsupported VARTYPEs before coercion. An ERROR
    // value paired with an invalid type must produce BADVARTYPE in either order.
    if left == VT_ERROR || right == VT_ERROR {
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(())
}

fn arithmetic_type(op: Op, tags: [u16; 2]) -> Result<u16, i32> {
    if tags.contains(&VT_NULL) {
        return Ok(VT_NULL);
    }
    if op == Op::Div && tags[1] == VT_EMPTY {
        return Err(DISP_E_BADVARTYPE);
    }
    if tags.contains(&VT_DECIMAL) {
        return Ok(VT_DECIMAL);
    }
    if op == Op::Div {
        if tags.contains(&VT_R4)
            && !tags
                .iter()
                .any(|&vt| matches!(vt, VT_I4 | VT_I8 | VT_CY | VT_DATE | VT_BSTR | VT_R8))
        {
            return Ok(VT_R4);
        }
        // VarDiv has no arithmetic result type for two extended integer
        // inputs. Do not silently produce an empty result in that case.
        if !tags
            .iter()
            .any(|&vt| matches!(vt, VT_I2..=VT_BSTR | VT_BOOL | VT_UI1 | VT_I8))
        {
            return Err(DISP_E_BADVARTYPE);
        }
        return Ok(VT_R8);
    }
    if op == Op::Add && matches!(tags, [VT_BSTR, VT_EMPTY | VT_BSTR] | [VT_EMPTY, VT_BSTR]) {
        return Ok(VT_BSTR);
    }
    if tags.contains(&VT_DATE) {
        return Ok(if op == Op::Mul || op == Op::Sub && tags == [VT_DATE; 2] {
            VT_R8
        } else {
            VT_DATE
        });
    }
    // Currency outranks real numbers for addition and subtraction only.
    if tags.contains(&VT_CY) {
        if op == Op::Mul && tags.iter().any(|&vt| matches!(vt, VT_R4 | VT_R8 | VT_BSTR)) {
            return Ok(VT_R8);
        }
        return Ok(VT_CY);
    }
    if tags.contains(&VT_BSTR) || tags.contains(&VT_R8) {
        return Ok(VT_R8);
    }
    if tags.contains(&VT_R4) {
        return Ok(if tags.contains(&VT_I4) || tags.contains(&VT_I8) {
            VT_R8
        } else {
            VT_R4
        });
    }
    if tags.contains(&VT_I8) {
        return Ok(VT_I8);
    }
    if tags.contains(&VT_I4) {
        return Ok(VT_I4);
    }
    if tags.contains(&VT_I2) || tags.contains(&VT_BOOL) || tags == [VT_EMPTY; 2] {
        return Ok(VT_I2);
    }
    Ok(VT_UI1)
}

fn integer_math(op: Op, mut vt: u16, a: i64, b: i64) -> Variant {
    // VarSub uses the destination's width directly. Add and Mul widen the
    // result on overflow, skipping I8 unless one operand was already I8.
    if op == Op::Sub {
        return bits(vt, a.wrapping_sub(b));
    }
    let n = if op == Op::Add {
        a.checked_add(b)
    } else {
        a.checked_mul(b)
    };
    let Some(n) = n else {
        let wide = if op == Op::Add {
            a as f64 + b as f64
        } else {
            a as f64 * b as f64
        };
        return real(VT_R8, wide);
    };
    if vt == VT_UI1 && u8::try_from(n).is_err() {
        vt = VT_I2;
    }
    if vt == VT_I2 && i16::try_from(n).is_err() {
        vt = VT_I4;
    }
    if vt == VT_I4 && i32::try_from(n).is_err() {
        return real(VT_R8, n as f64);
    }
    bits(vt, n)
}

unsafe fn arithmetic(op: Op, tags: [u16; 2], inputs: [*const u8; 2]) -> Answer {
    let vt = arithmetic_type(op, tags)?;
    if vt == VT_NULL {
        return Ok(tagged(VT_NULL));
    }
    if vt == VT_BSTR {
        // Preserve embedded NULs and odd byte lengths. VarCat allocates a
        // distinct result, including for an empty operand.
        let mut out = [0; 24];
        let hr = VarCat(inputs[0], inputs[1], out.as_mut_ptr());
        return if hr < 0 { Err(hr) } else { Ok(out) };
    }
    let operand = |i: usize| match read_variant_value(inputs[i], tags[i])? {
        CoercedVal::Str(s) => automation_string_value(&s, 0x0400, 0, VT_R8),
        value => Ok(value),
    };
    let (a, b) = (operand(0)?, operand(1)?);
    match vt {
        VT_DECIMAL => {
            let (x, y) = (coerced_to_decimal(&a)?, coerced_to_decimal(&b)?);
            let result = match op {
                Op::Add => x.add(y),
                Op::Sub => x.add(DecVal { neg: !y.neg, ..y }),
                Op::Mul => x.multiply(y),
                Op::Div => x.divide(y),
                _ => return Err(DISP_E_BADVARTYPE),
            }?;
            let mut out = [0; 24];
            result.write_to_variant(out.as_mut_ptr());
            Ok(out)
        }
        VT_CY => {
            let (x, y) = (coerced_to_cy(&a)?, coerced_to_cy(&b)?);
            let mut value = 0;
            let hr = match op {
                Op::Add => VarCyAdd(x, y, &mut value),
                Op::Sub => VarCySub(x, y, &mut value),
                Op::Mul => VarCyMul(x, y, &mut value),
                _ => return Err(DISP_E_BADVARTYPE),
            };
            if hr < 0 {
                Err(hr)
            } else {
                Ok(bits(VT_CY, value))
            }
        }
        VT_UI1 | VT_I2 | VT_I4 | VT_I8 => Ok(integer_math(
            op,
            vt,
            coerced_to_i64(&a)?,
            coerced_to_i64(&b)?,
        )),
        _ => {
            let to_real = |value: &CoercedVal| {
                if op == Op::Sub
                    && vt == VT_DATE
                    && !matches!(
                        value,
                        CoercedVal::Date(_) | CoercedVal::Str(_) | CoercedVal::Cy(_)
                    )
                {
                    coerced_to_date(value)
                } else {
                    coerced_to_f64(value)
                }
            };
            let (x, y) = (to_real(&a)?, to_real(&b)?);
            if op == Op::Div && y == 0.0 {
                return Err(if x == 0.0 {
                    DISP_E_OVERFLOW
                } else {
                    DISP_E_DIVBYZERO
                });
            }
            let value = match op {
                Op::Add => x + y,
                Op::Sub if vt == VT_R4 => f64::from(x as f32 - y as f32),
                Op::Div if vt == VT_R4 => f64::from(x as f32 / y as f32),
                Op::Sub => x - y,
                Op::Mul => x * y,
                Op::Div => x / y,
                _ => return Err(DISP_E_BADVARTYPE),
            };
            if !value.is_finite() && x.is_finite() && y.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            if vt == VT_R4 && matches!(op, Op::Add | Op::Mul) && value.abs() > f32::MAX as f64 {
                return Ok(real(VT_R8, value));
            }
            // The next type after DATE in VarAdd's priority table is DECIMAL.
            if vt == VT_DATE
                && op == Op::Add
                && coerced_to_date(&CoercedVal::Float(value, Precision::Double)).is_err()
            {
                let mut out = [0; 24];
                DecVal::from_float(value, Precision::Double)?.write_to_variant(out.as_mut_ptr());
                return Ok(out);
            }
            Ok(real(vt, value))
        }
    }
}

fn logic_type(op: Op, tags: [u16; 2]) -> Result<u16, i32> {
    if tags.contains(&VT_I8) {
        if tags.contains(&VT_INT) {
            // Implication is asymmetric here as well as in its NULL rules.
            match op {
                Op::Imp if tags[0] == VT_INT => {}
                Op::Imp | Op::And => return Err(DISP_E_BADVARTYPE),
                _ => return Err(DISP_E_TYPEMISMATCH),
            }
        }
        return Ok(VT_I8);
    }
    if tags
        .iter()
        .any(|&vt| !matches!(vt, VT_EMPTY | VT_NULL | VT_BOOL | VT_BSTR | VT_UI1 | VT_I2))
    {
        return Ok(VT_I4);
    }
    if matches!(tags, [VT_UI1, VT_UI1 | VT_NULL] | [VT_NULL, VT_UI1]) {
        return Ok(VT_UI1);
    }
    if tags
        .iter()
        .any(|&vt| matches!(vt, VT_EMPTY | VT_I2 | VT_UI1))
    {
        return Ok(VT_I2);
    }
    Ok(VT_BOOL)
}

unsafe fn logic_operand(
    op: Op,
    tags: [u16; 2],
    i: usize,
    input: *const u8,
) -> Result<(u16, CoercedVal), i32> {
    let vt = tags[i];
    if vt == VT_NULL {
        return Ok((VT_NULL, CoercedVal::Empty));
    }
    if vt == VT_BSTR
        && op == Op::Or
        && matches!(tags[1 - i], VT_EMPTY | VT_NULL)
        && input.add(8).cast::<*const u16>().read_unaligned().is_null()
    {
        return Err(DISP_E_BADVARTYPE);
    }
    let value = read_variant_value(input, vt)?;
    let CoercedVal::Str(text) = value else {
        return Ok((vt, value));
    };
    let value = automation_string_value(&text, 0x0400, VAR_LOCALBOOL, VT_BOOL)?;
    // Xor/Eqv force numeric strings through I4 *before* choosing a width.
    // Or treats the first string as a Boolean, even when it is numeric.
    if matches!(op, Op::Xor | Op::Eqv) && matches!(value, CoercedVal::Str(_)) {
        let n = i32::try_from(coerced_to_i64(&value)?).map_err(|_| DISP_E_OVERFLOW)?;
        return Ok((VT_I4, CoercedVal::I64(i64::from(n))));
    }
    if matches!(value, CoercedVal::Bool(_))
        || tags.contains(&VT_NULL)
        || op == Op::Or && (i == 0 || tags[0] == VT_EMPTY)
    {
        let b = if coerced_to_bool(&value)? { -1 } else { 0 };
        return Ok((VT_BOOL, CoercedVal::Bool(b)));
    }
    Ok((VT_BSTR, value))
}

fn logic_word(vt: u16, source: u16, value: &CoercedVal) -> Result<i64, i32> {
    // VariantChangeType reinterprets same-width unsigned values, whereas
    // widening a UI4 into I8 must preserve all 32 bits as a positive number.
    match (vt, value) {
        (VT_BOOL, CoercedVal::Bool(b)) => return Ok(i64::from(*b)),
        (VT_I4, CoercedVal::U64(n)) if matches!(source, VT_UI4 | VT_UINT) => {
            return Ok(*n as i32 as i64)
        }
        (VT_I8, CoercedVal::U64(n)) => return Ok(*n as i64),
        _ => {}
    }
    let mut word = 0i64;
    // The operations only consume the low bits of the selected width.
    unsafe {
        write_scalar(value, vt, (&mut word as *mut i64).cast())?;
    }
    Ok(word)
}

// In "value Imp Null" this test precedes integer conversion. A fractional
// number which rounds to -1 is still distinct from -1 here.
fn all_ones(vt: u16, value: &CoercedVal) -> bool {
    match value {
        CoercedVal::Empty => false,
        CoercedVal::I64(n) => *n == -1,
        CoercedVal::U64(n) => {
            *n == match vt {
                VT_UI1 => u8::MAX as u64,
                VT_UI2 => u16::MAX as u64,
                VT_UI4 | VT_UINT => u32::MAX as u64,
                _ => u64::MAX,
            }
        }
        CoercedVal::Bool(n) => *n == -1,
        CoercedVal::Date(n) | CoercedVal::Float(n, _) => *n == -1.0,
        CoercedVal::Cy(n) => *n == -10_000,
        // VarImp checks the high limb of a DECIMAL.
        CoercedVal::Dec(d) => (d.mantissa >> 64) == u128::from(u32::MAX),
        CoercedVal::Str(_) => false, // Already converted to BOOL with a NULL peer.
    }
}

unsafe fn logic(op: Op, tags: [u16; 2], inputs: [*const u8; 2]) -> Answer {
    if tags == [VT_NULL; 2] || tags.contains(&VT_NULL) && matches!(op, Op::Xor | Op::Eqv) {
        return Ok(tagged(VT_NULL));
    }
    let (l, a) = logic_operand(op, tags, 0, inputs[0])?;
    let (r, b) = logic_operand(op, tags, 1, inputs[1])?;
    let vt = logic_type(op, [l, r])?;
    if l == VT_NULL || r == VT_NULL {
        let (source, other) = if l == VT_NULL { (r, &b) } else { (l, &a) };
        // Three-valued logic depends on the unrounded source, not the
        // coerced integer. NULL Imp n follows the same rule as NULL Or n.
        return match op {
            Op::And if !coerced_to_bool(other)? => Ok(bits(vt, 0)),
            Op::Imp if r == VT_NULL && !all_ones(l, &a) => Ok(bits(vt, !logic_word(vt, l, &a)?)),
            Op::Imp if r == VT_NULL => Ok(tagged(VT_NULL)),
            Op::Imp | Op::Or if coerced_to_bool(other)? => {
                Ok(bits(vt, logic_word(vt, source, other)?))
            }
            _ => Ok(tagged(VT_NULL)),
        };
    }
    let (x, y) = (logic_word(vt, l, &a)?, logic_word(vt, r, &b)?);
    let value = match op {
        Op::And => x & y,
        Op::Or => x | y,
        Op::Xor => x ^ y,
        Op::Eqv => !(x ^ y),
        Op::Imp => !x | y,
        _ => return Err(DISP_E_BADVARTYPE),
    };
    Ok(bits(vt, value))
}

unsafe fn evaluate(op: Op, mut inputs: [*const u8; 2], fetched: &mut [Variant; 2]) -> Answer {
    let mut tags = inputs.map(|p| p.cast::<u16>().read_unaligned());
    validate(op, tags)?;
    // These operators short-circuit NULL without invoking a default property.
    if tags.contains(&VT_NULL) && matches!(op, Op::Add | Op::Sub | Op::Xor | Op::Eqv) {
        return Ok(tagged(VT_NULL));
    }
    for (i, temp) in fetched.iter_mut().enumerate() {
        if tags[i] == VT_DISPATCH {
            let obj = inputs[i].add(8).cast::<*mut c_void>().read_unaligned();
            let hr = dispatch::default_value(obj, 0x0400, temp.as_mut_ptr());
            if hr < 0 {
                return Err(hr);
            }
            inputs[i] = temp.as_ptr();
            tags[i] = inputs[i].cast::<u16>().read_unaligned();
            if tags[i] == VT_DISPATCH {
                return Err(DISP_E_TYPEMISMATCH);
            }
            validate(op, tags)?;
        }
    }
    match op {
        Op::Add | Op::Sub | Op::Mul | Op::Div => arithmetic(op, tags, inputs),
        _ => logic(op, tags, inputs),
    }
}

unsafe fn binary(op: Op, left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let mut fetched = [[0; 24]; 2];
    let result = evaluate(op, [left, right], &mut fetched);
    for temp in &mut fetched {
        if temp[..2] != [0, 0] {
            VariantClear(temp.as_mut_ptr());
        }
    }
    let alias = std::ptr::eq(left, out) || std::ptr::eq(right, out);
    match result {
        Ok(value) => {
            // Only an in-place destination is also an owned input. An ordinary
            // output may be uninitialized and must not be VariantClear'ed.
            if alias && matches!(out.cast::<u16>().read_unaligned(), VT_BSTR | VT_DISPATCH) {
                VariantClear(out);
            }
            out.cast::<Variant>().write_unaligned(value);
            crate::types::S_OK
        }
        Err(hr) => {
            if !alias && matches!(op, Op::Add | Op::Mul) {
                out.cast::<u16>().write_unaligned(VT_EMPTY);
                out.add(8).cast::<i32>().write_unaligned(0);
            } else if !alias && op == Op::Div && matches!(hr, DISP_E_DIVBYZERO | DISP_E_OVERFLOW) {
                out.cast::<u16>().write_unaligned(VT_EMPTY);
            }
            hr
        }
    }
}

pub unsafe extern "win64" fn VarAdd(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Add, left, right, out)
}

pub unsafe extern "win64" fn VarAnd(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::And, left, right, out)
}

pub unsafe extern "win64" fn VarDiv(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Div, left, right, out)
}

pub unsafe extern "win64" fn VarEqv(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Eqv, left, right, out)
}

pub unsafe extern "win64" fn VarImp(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Imp, left, right, out)
}

pub unsafe extern "win64" fn VarMul(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Mul, left, right, out)
}

pub unsafe extern "win64" fn VarOr(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Or, left, right, out)
}

pub unsafe extern "win64" fn VarSub(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Sub, left, right, out)
}

pub unsafe extern "win64" fn VarXor(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary(Op::Xor, left, right, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Binary = unsafe extern "win64" fn(*const u8, *const u8, *mut u8) -> i32;

    fn run(op: Binary, a: Variant, b: Variant) -> Answer {
        // Three deliberately misaligned 24-byte Win64 VARIANTs with canaries.
        let mut buffer = [0xa5; 74];
        buffer[1..25].copy_from_slice(&a);
        buffer[25..49].copy_from_slice(&b);
        let hr = unsafe {
            let l = buffer.as_mut_ptr().add(1);
            op(l, l.add(24), l.add(48))
        };
        assert_eq!(&buffer[1..25], &a);
        assert_eq!(&buffer[25..49], &b);
        assert_eq!((buffer[0], buffer[73]), (0xa5, 0xa5));
        if hr != 0 {
            Err(hr)
        } else {
            Ok(buffer[49..73].try_into().unwrap())
        }
    }

    #[test]
    fn binary_exports_match_names_ordinals_and_win64_signatures() {
        let entries: [(u16, &str, Binary, i64); 9] = [
            (141, "VarAdd", VarAdd, 9),
            (142, "VarAnd", VarAnd, 2),
            (143, "VarDiv", VarDiv, 2),
            (152, "VarEqv", VarEqv, -6),
            (154, "VarImp", VarImp, -5),
            (156, "VarMul", VarMul, 18),
            (157, "VarOr", VarOr, 7),
            (159, "VarSub", VarSub, 3),
            (167, "VarXor", VarXor, 5),
        ];
        for (ordinal, name, entry, n) in entries {
            let ptr = crate::lookup("oleaut32.dll", name).unwrap();
            assert_eq!(ptr, entry as *const (), "{name}");
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", ordinal), Some(ptr));
            let call: Binary = unsafe { std::mem::transmute(ptr) };
            let expected = if name == "VarDiv" {
                real(VT_R8, 2.0)
            } else {
                bits(VT_I4, n)
            };
            assert_eq!(
                run(call, bits(VT_I4, 6), bits(VT_I4, 3)),
                Ok(expected),
                "{name}"
            );
            let null = std::ptr::null_mut();
            assert_eq!(
                unsafe { call(null, null, null) },
                crate::types::E_INVALIDARG
            );
        }
    }

    #[test]
    fn arithmetic_overflow_promotion_real_date_and_division() {
        let byte = bits(VT_UI1, 255);
        assert_eq!(run(VarAdd, byte, byte), Ok(bits(VT_I2, 510)));
        assert_eq!(run(VarMul, byte, byte), Ok(bits(VT_I4, 65025)));
        assert_eq!(
            run(VarAdd, bits(VT_I2, 32767), bits(VT_BOOL, 1)),
            Ok(bits(VT_I4, 32768))
        );
        assert_eq!(
            run(VarMul, bits(VT_I4, 65536), bits(VT_I4, 65536)),
            Ok(real(VT_R8, 4294967296.0))
        );
        assert_eq!(
            run(VarAdd, bits(VT_I8, i64::MAX), bits(VT_I2, 1)),
            Ok(real(VT_R8, 2f64.powi(63)))
        );
        assert_eq!(
            run(
                VarAdd,
                real(VT_R4, f32::MAX as f64),
                real(VT_R4, f32::MAX as f64)
            ),
            Ok(real(VT_R8, 2.0 * f32::MAX as f64))
        );
        assert_eq!(
            run(VarSub, real(VT_DATE, 4.25), real(VT_DATE, 3.5)),
            Ok(real(VT_R8, 0.75))
        );
        assert_eq!(
            run(VarSub, real(VT_DATE, 4.25), bits(VT_I4, 3)),
            Ok(real(VT_DATE, 1.25))
        );
        assert_eq!(
            run(VarMul, real(VT_DATE, 2.25), bits(VT_I2, 3)),
            Ok(real(VT_R8, 6.75))
        );
        assert_eq!(
            run(VarDiv, real(VT_R4, 3.0), bits(VT_I2, 2)),
            Ok(real(VT_R4, 1.5))
        );
        assert_eq!(
            run(VarDiv, real(VT_R4, 3.0), bits(VT_I4, 2)),
            Ok(real(VT_R8, 1.5))
        );
        assert_eq!(
            run(VarDiv, bits(VT_I4, 3), real(VT_R8, -0.0)),
            Err(DISP_E_DIVBYZERO)
        );
        assert_eq!(
            run(VarDiv, tagged(VT_EMPTY), tagged(VT_I4)),
            Err(DISP_E_OVERFLOW)
        );
        assert_eq!(
            run(VarDiv, tagged(VT_NULL), tagged(VT_EMPTY)),
            Ok(tagged(VT_NULL))
        );
        assert_eq!(
            run(VarDiv, tagged(VT_I2), tagged(VT_EMPTY)),
            Err(DISP_E_BADVARTYPE)
        );
    }

    #[test]
    fn decimal_and_currency_use_scaled_arithmetic() {
        let dec = |n, scale| {
            let mut out = tagged(VT_DECIMAL);
            unsafe {
                DecVal {
                    scale,
                    ..DecVal::from_i64(n)
                }
                .write_to_variant(out.as_mut_ptr());
            }
            out
        };
        assert_eq!(run(VarAdd, dec(-125, 2), bits(VT_I2, 1)), Ok(dec(-25, 2)));
        assert_eq!(run(VarSub, bits(VT_I4, 1), dec(25, 2)), Ok(dec(75, 2)));
        assert_eq!(run(VarMul, dec(5, 1), dec(25, 2)), Ok(dec(125, 3)));
        assert_eq!(run(VarDiv, dec(1, 0), bits(VT_I4, 4)), Ok(dec(25, 2)));
        assert_eq!(run(VarDiv, dec(1, 0), dec(0, 0)), Err(DISP_E_DIVBYZERO));
        assert_eq!(
            run(VarSub, dec(1, 29), dec(1, 0)),
            Err(crate::types::E_INVALIDARG)
        );
        let cy = bits(VT_CY, 12500);
        assert_eq!(run(VarMul, cy, cy), Ok(bits(VT_CY, 15625)));
        assert_eq!(run(VarSub, cy, bits(VT_I2, 2)), Ok(bits(VT_CY, -7500)));
        assert_eq!(run(VarAdd, cy, real(VT_R8, 0.25)), Ok(bits(VT_CY, 15000)));
        assert_eq!(run(VarMul, cy, real(VT_R4, 0.5)), Ok(real(VT_R8, 0.625)));
        assert_eq!(run(VarAdd, bits(VT_CY, i64::MAX), cy), Err(DISP_E_OVERFLOW));
    }

    #[test]
    fn bitwise_widths_and_three_valued_null_logic() {
        let null = tagged(VT_NULL);
        let zero = tagged(VT_I4);
        let five = bits(VT_I4, 5);
        let flag = bits(VT_BOOL, -1);
        assert_eq!(run(VarAnd, null, zero), Ok(zero));
        assert_eq!(run(VarAnd, real(VT_R8, 0.25), null), Ok(null));
        assert_eq!(run(VarOr, null, zero), Ok(null));
        assert_eq!(run(VarOr, five, null), Ok(five));
        assert_eq!(run(VarImp, null, five), Ok(five));
        assert_eq!(run(VarImp, five, null), Ok(bits(VT_I4, -6)));
        assert_eq!(run(VarImp, bits(VT_UI1, 255), null), Ok(null));
        assert_eq!(run(VarImp, bits(VT_CY, -10000), null), Ok(null));
        assert_eq!(run(VarImp, tagged(VT_EMPTY), null), Ok(bits(VT_I2, -1)));
        assert_eq!(run(VarEqv, flag, null), Ok(null));
        assert_eq!(
            run(VarEqv, bits(VT_UI1, 0x0f), bits(VT_UI1, 0x33)),
            Ok(bits(VT_UI1, 0xc3))
        );
        assert_eq!(run(VarAnd, flag, bits(VT_BOOL, 1)), Ok(bits(VT_BOOL, 1)));
        assert_eq!(
            run(VarXor, bits(VT_UINT, 0xffffffff), five),
            Ok(bits(VT_I4, -6))
        );
        assert_eq!(
            run(VarOr, bits(VT_UI4, 0xffffffff), tagged(VT_I8)),
            Ok(bits(VT_I8, 0xffffffff))
        );
        assert_eq!(
            run(VarOr, bits(VT_UI8, 0xffffffff), zero),
            Err(DISP_E_OVERFLOW)
        );
        assert_eq!(run(VarAnd, real(VT_R8, 2.5), flag), Ok(bits(VT_I4, 2)));
        assert_eq!(run(VarXor, real(VT_R8, 3.5), zero), Ok(bits(VT_I4, 4)));
    }

    #[test]
    fn bstr_addition_and_boolean_conversion_preserve_aliases() {
        unsafe {
            let bstr = |units: &[u16]| {
                let p = SysAllocStringLen(units.as_ptr(), units.len() as u32);
                assert!(!p.is_null());
                bits(VT_BSTR, p as i64)
            };
            let mut a = bstr(&[65, 0, 66]);
            let mut b = bstr(&[49, 50]);
            let p = a.as_mut_ptr();
            assert_eq!(VarAdd(p, b.as_ptr(), p), 0);
            let result = p.add(8).cast::<*mut u16>().read_unaligned();
            assert_eq!(SysStringLen(result), 5);
            assert_eq!(
                result.cast::<[u16; 5]>().read_unaligned(),
                [65, 0, 66, 49, 50]
            );
            assert_eq!(VariantClear(p), 0);
            assert_eq!(run(VarMul, b, b), Ok(real(VT_R8, 144.0)));
            assert_eq!(run(VarXor, b, bits(VT_I2, 1)), Ok(bits(VT_I4, 13)));
            assert_eq!(VariantClear(b.as_mut_ptr()), 0);
            let mut text = bstr(&"#TRUE#".encode_utf16().collect::<Vec<_>>());
            assert_eq!(run(VarAnd, text, bits(VT_I2, 7)), Ok(bits(VT_I2, 7)));
            let p = text.as_mut_ptr();
            let saved = text;
            assert_eq!(VarMul(bits(VT_I2, 7).as_ptr(), p, p), DISP_E_TYPEMISMATCH);
            assert_eq!(text, saved);
            assert_eq!(VarImp(bits(VT_BOOL, -1).as_ptr(), p, p), 0);
            assert_eq!(text, bits(VT_BOOL, -1));
        }
    }

    #[test]
    fn invalid_types_and_null_dispatch_fail_before_payload_reads() {
        let bad = bits(VT_I4 | VT_BYREF, 1);
        let int = bits(VT_INT, -1);
        let wide = bits(VT_I8, 3);
        assert_eq!(run(VarMul, bad, wide), Err(DISP_E_BADVARTYPE));
        assert_eq!(
            run(VarSub, tagged(VT_ARRAY | VT_I2), tagged(VT_ARRAY | VT_I4)),
            Err(DISP_E_TYPEMISMATCH)
        );
        assert_eq!(run(VarAdd, tagged(VT_UI4), wide), Err(DISP_E_BADVARTYPE));
        let error = tagged(VT_ERROR);
        assert_eq!(run(VarSub, error, wide), Err(DISP_E_TYPEMISMATCH));
        assert_eq!(run(VarSub, error, int), Err(DISP_E_BADVARTYPE));
        assert_eq!(run(VarSub, int, error), Err(DISP_E_BADVARTYPE));
        assert_eq!(run(VarAnd, wide, int), Err(DISP_E_BADVARTYPE));
        assert_eq!(run(VarOr, wide, int), Err(DISP_E_TYPEMISMATCH));
        assert_eq!(run(VarImp, int, wide), Ok(wide));
        assert_eq!(run(VarImp, wide, int), Err(DISP_E_BADVARTYPE));
        assert_eq!(
            run(VarMul, tagged(VT_DISPATCH), wide),
            Err(DISP_E_TYPEMISMATCH)
        );
        assert_eq!(
            run(VarAdd, tagged(VT_NULL), tagged(VT_DISPATCH)),
            Ok(tagged(VT_NULL))
        );
        let mut out = [0xcd; 24];
        assert_eq!(
            unsafe { VarAdd(bad.as_ptr(), wide.as_ptr(), out.as_mut_ptr()) },
            DISP_E_BADVARTYPE
        );
        assert_eq!(&out[..2], &[0, 0]);
        assert_eq!(&out[8..12], &[0; 4]);
    }
}
