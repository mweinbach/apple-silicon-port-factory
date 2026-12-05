//! Separate logical values from Vulkan block memory when they differ from
//! Metal aggregates. Naga 30's MSL writer drops explicit array strides. Its
//! SPIR-V reader can transpose at address formation, before intervening
//! stores, and does not scatter stores to row-major columns.
//!
//! Give memory its own types. A padded element has a final scalar at the
//! requested end. A non-native matrix is an array of its stored vectors.
//! Rewrite only paths through changed memory types. Whole-value transfers
//! visit the original members at the original load/store. The added padding
//! fields are never sources or destinations of those transfers.
//! This leaves descriptor numbers, offsets and logical SSA types intact.

mod transfer;
mod types;

use std::collections::{BTreeMap, BTreeSet};

use spirv::StorageClass;

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op, D};
use transfer::Place;
use types::{Major, Shape, View};

type Inst = (Op, Vec<u32>);

struct Layout {
    body: Writer,
    declarations: Vec<Inst>,
    annotations: Vec<Inst>,
    shapes: BTreeMap<u32, Shape>,
    offsets: BTreeMap<(u32, u32), u32>,
    matrices: BTreeMap<(u32, u32), Major>,
    strides: BTreeMap<u32, u32>,
    constants: BTreeMap<u32, u32>,
    index_ids: BTreeMap<u32, u32>,
    uint: Option<u32>,
    pointers: BTreeMap<(u32, u32), u32>,
    pointees: BTreeMap<u32, (u32, u32)>,
    mapped: BTreeMap<(u32, Major), View>,
    plans: BTreeMap<u32, Plan>,
    clones: BTreeMap<u32, BTreeSet<u32>>,
    retained: BTreeSet<u32>,
}

enum Plan {
    Fields(Vec<View>),
    Elements {
        element: View,
        count: Option<u32>,
        padded: bool,
    },
    Matrix {
        row_major: bool,
        padded: bool,
        memory_matrix: u32,
        vector: View,
        scalar: View,
        columns: u32,
        rows: u32,
    },
}

fn host(space: u32) -> bool {
    matches!(
        StorageClass::from_u32(space),
        Some(StorageClass::Uniform | StorageClass::StorageBuffer | StorageClass::PushConstant)
    )
}

impl Layout {
    fn read(words: &[u32]) -> Self {
        let mut s = Self {
            body: Writer::new(words),
            declarations: Vec::new(),
            annotations: Vec::new(),
            shapes: BTreeMap::new(),
            offsets: BTreeMap::new(),
            matrices: BTreeMap::new(),
            strides: BTreeMap::new(),
            constants: BTreeMap::new(),
            index_ids: BTreeMap::new(),
            uint: None,
            pointers: BTreeMap::new(),
            pointees: BTreeMap::new(),
            mapped: BTreeMap::new(),
            plans: BTreeMap::new(),
            clones: BTreeMap::new(),
            retained: BTreeSet::new(),
        };
        let mut ints = BTreeSet::new();
        for (_, op, w) in instructions(words) {
            match (op, w) {
                (Some(Op::TypeInt), [_, id, 32, sign]) => {
                    ints.insert(*id);
                    if *sign == 0 {
                        s.uint = Some(*id);
                    }
                    s.shapes.insert(*id, Shape::Scalar(4));
                }
                (Some(Op::TypeInt | Op::TypeFloat), [_, id, bits, ..]) => {
                    s.shapes.insert(*id, Shape::Scalar(bits / 8));
                }
                (Some(Op::TypeVector), [_, id, t, n]) => {
                    s.shapes.insert(*id, Shape::Vector(*t, *n));
                }
                (Some(Op::TypeMatrix), [_, id, t, n]) => {
                    s.shapes.insert(*id, Shape::Matrix(*t, *n));
                }
                (Some(Op::TypeStruct), [_, id, fields @ ..]) => {
                    s.shapes.insert(*id, Shape::Struct(fields.to_vec()));
                }
                (Some(Op::TypeArray), [_, id, t, n]) => {
                    s.shapes.insert(*id, Shape::Array(*t, Some(*n)));
                }
                (Some(Op::TypeRuntimeArray), [_, id, t]) => {
                    s.shapes.insert(*id, Shape::Array(*t, None));
                }
                (Some(Op::TypePointer), [_, id, space, t]) => {
                    s.pointers.insert((*space, *t), *id);
                    s.pointees.insert(*id, (*space, *t));
                }
                (Some(Op::Constant), [_, t, id, n]) if ints.contains(t) => {
                    s.constants.insert(*id, *n);
                    if s.uint == Some(*t) {
                        s.index_ids.insert(*n, *id);
                    }
                }
                (Some(Op::ConstantNull), [_, t, id]) if ints.contains(t) => {
                    s.constants.insert(*id, 0);
                }
                (Some(Op::Decorate), [_, id, d, n]) if *d == D::ArrayStride as u32 => {
                    s.strides.insert(*id, *n);
                }
                (Some(Op::MemberDecorate), [_, id, i, d, n]) if *d == D::Offset as u32 => {
                    s.offsets.insert((*id, *i), *n);
                }
                (Some(Op::MemberDecorate), [_, id, i, d, n]) if *d == D::MatrixStride as u32 => {
                    s.matrices.entry((*id, *i)).or_default().stride = Some(*n);
                }
                (Some(Op::MemberDecorate), [_, id, i, d]) if *d == D::RowMajor as u32 => {
                    s.matrices.entry((*id, *i)).or_default().row = true;
                }
                _ => {}
            }
        }
        s
    }

    fn declare(&mut self, op: Op, tail: &[u32]) -> Result<u32, Error> {
        let id = self.body.id()?;
        let mut args = vec![id];
        args.extend_from_slice(tail);
        self.declarations.push((op, args));
        Ok(id)
    }

    fn pointer(&mut self, space: u32, ty: u32) -> Result<u32, Error> {
        if let Some(&id) = self.pointers.get(&(space, ty)) {
            return Ok(id);
        }
        let id = self.declare(Op::TypePointer, &[space, ty])?;
        self.pointers.insert((space, ty), id);
        Ok(id)
    }

    fn index(&mut self, n: u32) -> Result<u32, Error> {
        if let Some(&id) = self.index_ids.get(&n) {
            return Ok(id);
        }
        let ty = match self.uint {
            Some(t) => t,
            None => {
                let t = self.declare(Op::TypeInt, &[32, 0])?;
                self.uint = Some(t);
                t
            }
        };
        let id = self.body.id()?;
        self.declarations.push((Op::Constant, vec![ty, id, n]));
        self.index_ids.insert(n, id);
        self.constants.insert(id, n);
        Ok(id)
    }

    // Preserve names, block kind, memory permissions and every member offset
    // on physical copies. Matrix layout decorations follow actual matrices
    // only. The logical aggregate no longer has a host layout obligation.
    fn copy_metadata(&mut self, words: &[u32]) -> (Vec<Inst>, BTreeSet<usize>) {
        let mut names = Vec::new();
        let mut skip = BTreeSet::new();
        for (at, op, w) in instructions(words) {
            let Some(op @ (Op::Name | Op::MemberName | Op::Decorate | Op::MemberDecorate)) = op
            else {
                continue;
            };
            let Some(copies) = w.get(1).and_then(|t| self.clones.get(t)) else {
                continue;
            };
            let matrix = op == Op::MemberDecorate
                && w.get(3).is_some_and(|&d| {
                    matches!(
                        D::from_u32(d),
                        Some(D::MatrixStride | D::ColMajor | D::RowMajor)
                    )
                });
            // A struct containing a runtime array must remain a block even
            // when no global uses that original declaration anymore.
            let block = op == Op::Decorate
                && w.get(2)
                    .is_some_and(|&d| matches!(D::from_u32(d), Some(D::Block | D::BufferBlock)));
            if op.is_annotation() && !block && !self.retained.contains(&w[1]) {
                skip.insert(at);
            }
            for &copy in copies {
                if matrix {
                    let Some(Plan::Fields(fields)) = self.plans.get(&copy) else {
                        continue;
                    };
                    if !fields.get(w[2] as usize).is_some_and(View::plain) {
                        continue;
                    }
                }
                // ArrayStride is specified on the new array at construction.
                if op == Op::Decorate && w.get(2) == Some(&(D::ArrayStride as u32)) {
                    continue;
                }
                let mut args = w[1..].to_vec();
                args[0] = copy;
                if op.is_annotation() {
                    self.annotations.push((op, args));
                } else {
                    names.push((op, args));
                }
            }
        }
        (names, skip)
    }
}

pub(in crate::spirv_metal) fn lower(words: &mut Vec<u32>) -> Result<(), Error> {
    if !instructions(words).any(|(_, op, w)| match (op, w) {
        (Some(Op::Decorate), [_, _, d, _]) => *d == D::ArrayStride as u32,
        (Some(Op::MemberDecorate), [_, _, _, d, ..]) => {
            matches!(D::from_u32(*d), Some(D::MatrixStride | D::RowMajor))
        }
        _ => false,
    }) {
        return Ok(());
    }
    let mut s = Layout::read(words);
    let mut globals = Vec::new();
    let mut paths = BTreeMap::new();
    let mut virtual_ids = BTreeSet::new();
    let mut function = false;
    for (_, op, w) in instructions(words) {
        if op == Some(Op::Function) {
            if paths.is_empty() {
                return Ok(());
            }
            function = true;
        }
        if function {
            s.instruction(op, w, &mut paths, &mut virtual_ids)?;
        } else if let (Some(Op::Variable), [_, ptr, id, space, ..]) = (op, w) {
            let mut global = w.to_vec();
            if host(*space) {
                let &(actual, ty) = s
                    .pointees
                    .get(ptr)
                    .ok_or_else(|| invalid("unknown block pointer"))?;
                if actual != *space {
                    return Err(invalid("block pointer storage class"));
                }
                let view = s.view(ty, Major::default(), 0)?;
                if !view.plain() {
                    if w.len() != 4 {
                        return Err(unsupported("initializer on a remapped block"));
                    }
                    global[1] = s.pointer(*space, view.physical)?;
                    paths.insert(*id, Place::root(*id, *space, view));
                }
            }
            globals.push(global);
        }
    }
    if paths.is_empty() {
        return Ok(());
    }
    let (names, skip) = s.copy_metadata(words);
    let body = s.body.finish();
    let mut out = Writer::new(&body);
    let mut names = Some(names);
    let mut inserted = false;
    for (at, op, w) in instructions(words) {
        if op == Some(Op::Function) {
            break;
        }
        let annotations = op.is_some_and(|op| op.is_annotation() || op.is_type());
        if annotations || op == Some(Op::ModuleProcessed) {
            for (op, args) in names.take().unwrap_or_default() {
                out.push(op, &args)?;
            }
        }
        if !inserted && annotations {
            for (op, args) in &s.annotations {
                out.push(*op, args)?;
            }
            inserted = true;
        }
        if op == Some(Op::Variable) || skip.contains(&at) {
            continue;
        }
        if w.get(1).is_some_and(|id| virtual_ids.contains(id)) {
            match op {
                Some(Op::Name) => continue,
                Some(Op::Decorate) if w.get(2) == Some(&(D::RelaxedPrecision as u32)) => continue,
                Some(Op::Decorate) => {
                    return Err(unsupported("decoration on a virtual block address"))
                }
                _ => {}
            }
        }
        out.copy(w);
    }
    for (op, args) in s.declarations {
        out.push(op, &args)?;
    }
    for w in globals {
        out.copy(&w);
    }
    out.copy(&body[5..]);
    *words = out.finish();
    Ok(())
}
