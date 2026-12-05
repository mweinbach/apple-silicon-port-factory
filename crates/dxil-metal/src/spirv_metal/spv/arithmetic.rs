//! Implement operations that the pinned reader or MSL writer cannot represent
//! faithfully. These are ordinary typed instructions before IR validation.

use std::collections::{BTreeMap, BTreeSet};

use spirv::GlslStd450Op as G;

use super::{
    edit::{string, Writer},
    instructions, invalid, unsupported, Error, Op,
};

/// Cofactors of a square matrix, indexed [row][column]. Cache each minor so
/// constructing the determinant and adjugate share the same arithmetic.
struct Minors<'a> {
    out: &'a mut Writer,
    scalar: u32,
    elements: [[u32; 4]; 4],
    cache: BTreeMap<(u8, u8), u32>,
}

impl Minors<'_> {
    fn cofactor(&mut self, rows: u8, cols: u8, r: u8, c: u8) -> Result<u32, Error> {
        let sub = self.det(rows ^ (1 << r), cols ^ (1 << c))?;
        let parity = (rows & ((1 << r) - 1)).count_ones() + (cols & ((1 << c) - 1)).count_ones();
        if parity.is_multiple_of(2) {
            Ok(sub)
        } else {
            self.out.value(Op::FNegate, self.scalar, &[sub])
        }
    }
    fn det(&mut self, rows: u8, cols: u8) -> Result<u32, Error> {
        if let Some(&v) = self.cache.get(&(rows, cols)) {
            return Ok(v);
        }
        let r = rows.trailing_zeros() as u8;
        if rows.count_ones() == 1 {
            return Ok(self.elements[r as usize][cols.trailing_zeros() as usize]);
        }
        let mut sum = None;
        for c in 0..4u8 {
            if cols & (1 << c) == 0 {
                continue;
            }
            let cofactor = self.cofactor(rows, cols, r, c)?;
            let term = self.out.value(
                Op::FMul,
                self.scalar,
                &[self.elements[r as usize][c as usize], cofactor],
            )?;
            sum = Some(match sum {
                Some(prev) => self.out.value(Op::FAdd, self.scalar, &[prev, term])?,
                None => term,
            });
        }
        let value = sum.ok_or_else(|| invalid("empty inverse minor"))?;
        self.cache.insert((rows, cols), value);
        Ok(value)
    }
}

fn inverse(
    out: &mut Writer,
    types: &BTreeMap<u32, &[u32]>,
    set: u32,
    ty: u32,
    result: u32,
    x: u32,
) -> Result<(), Error> {
    let bad = || unsupported("MatrixInverse requires a square f32 matrix of order 2 through 4");
    let Some(&&[op, _, column, n]) = types.get(&ty) else {
        return Err(bad());
    };
    if Op::from_u32(op & 65535) != Some(Op::TypeMatrix) || !(2..=4).contains(&n) {
        return Err(bad());
    }
    let Some(&&[op, _, scalar, m]) = types.get(&column) else {
        return Err(bad());
    };
    if Op::from_u32(op & 65535) != Some(Op::TypeVector)
        || n != m
        || !matches!(types.get(&scalar),Some(&&[op,_,32]) if op & 65535==Op::TypeFloat as u32)
    {
        return Err(bad());
    }

    // Divide by the largest magnitude first. Otherwise even a well-conditioned
    // scaled identity can overflow/underflow its determinant. GLSL.std.450
    // leaves singular and poorly conditioned inverses unspecified. Do not
    // substitute an identity or clamp the determinant in those cases.
    let mut elements = [[0; 4]; 4];
    let mut scale = None;
    for c in 0..n {
        for r in 0..n {
            let v = out.value(Op::CompositeExtract, scalar, &[x, c, r])?;
            elements[r as usize][c as usize] = v;
            let a = out.value(Op::ExtInst, scalar, &[set, G::FAbs as u32, v])?;
            scale = Some(match scale {
                Some(prev) => out.value(Op::ExtInst, scalar, &[set, G::FMax as u32, prev, a])?,
                None => a,
            });
        }
    }
    let scale = scale.ok_or_else(bad)?;
    for row in elements.iter_mut().take(n as usize) {
        for v in row.iter_mut().take(n as usize) {
            *v = out.value(Op::FDiv, scalar, &[*v, scale])?;
        }
    }
    let mut minors = Minors {
        out,
        scalar,
        elements,
        cache: BTreeMap::new(),
    };
    let mask = (1u8 << n) - 1;
    let det = minors.det(mask, mask)?;
    let mut matrix = vec![ty, result];
    for c in 0..n as u8 {
        let mut col = Vec::new();
        for r in 0..n as u8 {
            let adj = minors.cofactor(mask, mask, c, r)?;
            let normalized = minors.out.value(Op::FDiv, scalar, &[adj, det])?;
            col.push(minors.out.value(Op::FDiv, scalar, &[normalized, scale])?);
        }
        matrix.push(minors.out.value(Op::CompositeConstruct, column, &col)?);
    }
    minors.out.push(Op::CompositeConstruct, &matrix)
}

pub(in crate::spirv_metal) fn lower(words: &mut Vec<u32>) -> Result<(), Error> {
    let mut glsl = BTreeSet::new();
    let mut has_inverse = false;
    let mut mod_types = BTreeSet::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::ExtInstImport), [_, id, rest @ ..]) if string(rest)? == "GLSL.std.450" => {
                glsl.insert(*id);
            }
            (Some(Op::ExtInst), [_, _, _, set, n, ..])
                if glsl.contains(set) && *n == G::MatrixInverse as u32 =>
            {
                has_inverse = true
            }
            (Some(Op::SMod), [_, ty, ..]) => {
                mod_types.insert(*ty);
            }
            _ => {}
        }
    }
    if !has_inverse && mod_types.is_empty() {
        return Ok(());
    }
    let mut types = BTreeMap::new();
    let mut bool_ty = None;
    let mut bool_vectors = BTreeMap::new();
    let mut mod_info = BTreeMap::new();
    let mut out = Writer::new(words);
    for (_, op, w) in instructions(words) {
        if op.is_some_and(Op::is_type) && w.len() >= 2 {
            types.insert(w[1], w);
        }
        match (op, w) {
            (Some(Op::TypeBool), [_, id]) => bool_ty = Some(*id),
            (Some(Op::TypeVector), [_, id, base, n]) if Some(*base) == bool_ty => {
                bool_vectors.insert(*n, *id);
            }
            (Some(Op::Function), _) if !mod_types.is_empty() => {
                let boolean = if let Some(b) = bool_ty {
                    b
                } else {
                    let b = out.id()?;
                    out.push(Op::TypeBool, &[b])?;
                    b
                };
                for ty in std::mem::take(&mut mod_types) {
                    let (scalar, predicate) = match types.get(&ty) {
                        Some(&&[op, _, base, n]) if op & 65535 == Op::TypeVector as u32 => {
                            let b = if let Some(&id) = bool_vectors.get(&n) {
                                id
                            } else {
                                let id = out.id()?;
                                out.push(Op::TypeVector, &[id, boolean, n])?;
                                bool_vectors.insert(n, id);
                                id
                            };
                            (base, b)
                        }
                        _ => (ty, boolean),
                    };
                    if !matches!(types.get(&scalar),Some(&&[op,_,_,1]) if op & 65535==Op::TypeInt as u32)
                    {
                        return Err(unsupported(
                            "OpSMod requires a signed scalar or vector result",
                        ));
                    }
                    let zero = out.value(Op::ConstantNull, ty, &[])?;
                    mod_info.insert(ty, (predicate, zero));
                }
            }
            (Some(Op::SMod), [_, ty, id, x, y]) => {
                // Naga's SMod reader computes floor(float(x)/float(y)).
                // Stay in the integer domain. Adjust the truncating remainder
                // only when nonzero and opposite in sign to the divisor.
                let &(pred, zero) = mod_info
                    .get(ty)
                    .ok_or_else(|| invalid("OpSMod outside a function"))?;
                let rem = out.value(Op::SRem, *ty, &[*x, *y])?;
                let signs = out.value(Op::BitwiseXor, *ty, &[rem, *y])?;
                let opposite = out.value(Op::SLessThan, pred, &[signs, zero])?;
                let nonzero = out.value(Op::INotEqual, pred, &[rem, zero])?;
                let candidate = out.value(Op::Select, *ty, &[opposite, *y, zero])?;
                let add = out.value(Op::Select, *ty, &[nonzero, candidate, zero])?;
                out.push(Op::IAdd, &[*ty, *id, rem, add])?;
                continue;
            }
            (Some(Op::ExtInst), [_, ty, id, set, n, x])
                if glsl.contains(set) && *n == G::MatrixInverse as u32 =>
            {
                inverse(&mut out, &types, *set, *ty, *id, *x)?;
                continue;
            }
            _ => {}
        }
        out.copy(w);
    }
    *words = out.finish();
    Ok(())
}
