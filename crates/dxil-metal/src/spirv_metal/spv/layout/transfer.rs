//! Carry indices as SSA IDs, including dynamically selected rows/columns.
//! A column of a row-major matrix has no contiguous physical pointer. Only
//! materialize its individual element addresses when the source accesses it.

use super::{invalid, unsupported, BTreeMap, BTreeSet, Error, Layout, Op, Plan, View};

#[derive(Clone)]
pub(super) struct Place {
    root: u32,
    space: u32,
    path: Vec<u32>,
    view: View,
    column: Option<u32>,
}

impl Place {
    pub fn root(root: u32, space: u32, view: View) -> Self {
        Self {
            root,
            space,
            path: Vec::new(),
            view,
            column: None,
        }
    }

    fn args(&self, tail: &[u32]) -> Vec<u32> {
        let mut args = vec![self.root];
        args.extend_from_slice(&self.path);
        args.extend_from_slice(tail);
        args
    }
}

/// A read has an assigned result ID. A write has a source value ID.
#[derive(Clone, Copy)]
enum Transfer {
    Load(u32),
    Store(u32),
}

impl Layout {
    fn plan(&self, p: &Place) -> Result<&Plan, Error> {
        self.plans
            .get(&p.view.physical)
            .ok_or_else(|| invalid("missing block memory view"))
    }

    fn logical_type(&self, p: &Place) -> Result<u32, Error> {
        if p.column.is_none() {
            return Ok(p.view.logical);
        }
        match self.shapes.get(&p.view.logical) {
            Some(super::Shape::Matrix(col, _)) => Ok(*col),
            _ => Err(invalid("matrix column type")),
        }
    }

    fn child(&mut self, p: &Place, i: u32) -> Result<Place, Error> {
        let mut q = p.clone();
        let (child, padded) = match self.plan(p)? {
            Plan::Fields(fields) => {
                let n = self
                    .constants
                    .get(&i)
                    .ok_or_else(|| invalid("nonconstant block member index"))?;
                (
                    *fields
                        .get(*n as usize)
                        .ok_or_else(|| invalid("block member index out of range"))?,
                    false,
                )
            }
            Plan::Elements {
                element, padded, ..
            } => (*element, *padded),
            Plan::Matrix {
                row_major: true,
                scalar,
                padded,
                ..
            } => {
                if p.column.is_none() {
                    q.column = Some(i);
                    return Ok(q);
                }
                (*scalar, *padded)
            }
            Plan::Matrix { vector, padded, .. } => (*vector, *padded),
        };
        q.path.push(i);
        if padded {
            q.path.push(self.index(0)?);
        }
        if let Some(col) = q.column.take() {
            q.path.push(col);
        }
        q.view = child;
        Ok(q)
    }

    fn address(&mut self, p: &Place) -> Result<u32, Error> {
        if p.column.is_some() {
            return Err(unsupported("non-contiguous matrix column pointer"));
        }
        if p.path.is_empty() {
            return Ok(p.root);
        }
        let ptr = self.pointer(p.space, p.view.physical)?;
        self.body.value(Op::AccessChain, ptr, &p.args(&[]))
    }

    fn transfer(&mut self, p: &Place, op: Transfer) -> Result<(), Error> {
        if p.view.plain() {
            let ptr = self.address(p)?;
            return match op {
                Transfer::Load(id) => self.body.push(Op::Load, &[p.view.logical, id, ptr]),
                Transfer::Store(value) => self.body.push(Op::Store, &[ptr, value]),
            };
        }
        let (ty, n, stored) = match self.plan(p)? {
            Plan::Fields(fields) => (p.view.logical, fields.len() as u32, None),
            Plan::Elements { count: Some(n), .. } => (p.view.logical, *n, None),
            Plan::Elements { count: None, .. } => {
                return Err(invalid("whole runtime array transfer"))
            }
            // Gather or scatter the scalar components of a logical column.
            Plan::Matrix { rows, .. } if p.column.is_some() => (self.logical_type(p)?, *rows, None),
            Plan::Matrix {
                row_major,
                padded,
                memory_matrix,
                vector,
                columns,
                rows,
                ..
            } => {
                // A whole matrix. Transfer consecutive stored vectors and
                // transpose once, with the original load/store timing.
                (
                    *memory_matrix,
                    if *row_major { *rows } else { *columns },
                    Some((*vector, *padded, *row_major)),
                )
            }
        };
        if n == 0 || n > u16::MAX as u32 - 3 {
            return Err(unsupported("oversized whole block transfer"));
        }
        let transpose = stored.is_some_and(|(_, _, row)| row);
        let op = match op {
            Transfer::Store(value) if transpose => {
                Transfer::Store(self.body.value(Op::Transpose, ty, &[value])?)
            }
            other => other,
        };
        let mut parts = Vec::new();
        if let Transfer::Load(id) = op {
            parts.extend([ty, if transpose { self.body.id()? } else { id }]);
        }
        for i in 0..n {
            let index = self.index(i)?;
            let q = if let Some((vector, padded, _)) = stored {
                let mut q = p.clone();
                q.view = vector;
                q.path.push(index);
                if padded {
                    q.path.push(self.index(0)?);
                }
                q
            } else {
                self.child(p, index)?
            };
            match op {
                Transfer::Load(_) => {
                    let value = self.body.id()?;
                    self.transfer(&q, Transfer::Load(value))?;
                    parts.push(value);
                }
                Transfer::Store(value) => {
                    let logical = self.logical_type(&q)?;
                    let part = self
                        .body
                        .value(Op::CompositeExtract, logical, &[value, i])?;
                    self.transfer(&q, Transfer::Store(part))?;
                }
            }
        }
        if let Transfer::Load(id) = op {
            self.body.push(Op::CompositeConstruct, &parts)?;
            if transpose {
                self.body
                    .push(Op::Transpose, &[p.view.logical, id, parts[1]])?;
            }
        }
        Ok(())
    }

    pub(super) fn instruction(
        &mut self,
        op: Option<Op>,
        w: &[u32],
        paths: &mut BTreeMap<u32, Place>,
        virtual_ids: &mut BTreeSet<u32>,
    ) -> Result<(), Error> {
        let unsupported_address = || unsupported("unsupported use of a remapped block address");
        match (op, w) {
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, ty, id, base, indices @ ..])
                if paths.contains_key(base) =>
            {
                let mut p = paths[base].clone();
                for (j, &i) in indices.iter().enumerate() {
                    p = self.child(&p, i)?;
                    if p.view.plain() {
                        let mut args = vec![*ty, *id];
                        args.extend(p.args(&indices[j + 1..]));
                        return self.body.push(Op::AccessChain, &args);
                    }
                }
                paths.insert(*id, p);
                virtual_ids.insert(*id);
            }
            (Some(Op::CopyObject), [_, _, id, base]) if paths.contains_key(base) => {
                paths.insert(*id, paths[base].clone());
                virtual_ids.insert(*id);
            }
            (Some(Op::Load), [_, ty, id, ptr, ..]) if paths.contains_key(ptr) => {
                if self.logical_type(&paths[ptr])? != *ty {
                    return Err(invalid("block load result type"));
                }
                self.transfer(&paths[ptr], Transfer::Load(*id))?;
            }
            (Some(Op::Store), [_, ptr, value, ..]) if paths.contains_key(ptr) => {
                self.transfer(&paths[ptr], Transfer::Store(*value))?;
            }
            (Some(Op::ArrayLength), [_, ty, id, ptr, member]) if paths.contains_key(ptr) => {
                let ptr = self.address(&paths[ptr])?;
                self.body.push(Op::ArrayLength, &[*ty, *id, ptr, *member])?;
            }
            (Some(Op::CopyMemory), [_, dst, src, ..])
                if paths.contains_key(dst) || paths.contains_key(src) =>
            {
                let p = paths
                    .get(dst)
                    .or_else(|| paths.get(src))
                    .ok_or_else(unsupported_address)?;
                let ty = self.logical_type(p)?;
                let value = self.body.id()?;
                if let Some(p) = paths.get(src) {
                    self.transfer(p, Transfer::Load(value))?;
                } else {
                    self.body.push(Op::Load, &[ty, value, *src])?;
                }
                if let Some(p) = paths.get(dst) {
                    self.transfer(p, Transfer::Store(value))?;
                } else {
                    self.body.push(Op::Store, &[*dst, value])?;
                }
            }
            // VariablePointers is outside this importer. Reject passing the
            // root itself where a function expects a logical block pointer.
            (Some(Op::FunctionCall), [_, _, _, _, args @ ..])
                if args.iter().any(|id| paths.contains_key(id)) =>
            {
                return Err(unsupported_address())
            }
            _ => self.body.copy(w),
        }
        Ok(())
    }
}
