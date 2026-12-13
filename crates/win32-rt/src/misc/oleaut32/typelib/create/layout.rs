//! Type layout for Automation records, aliases and virtual interfaces.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Default)]
struct Shape {
    size: u32,
    align: u16,
    vtable: u16,
    levels: u16,
}

impl Shape {
    fn scalar(size: u32) -> Self {
        Self {
            size,
            align: size.clamp(1, 8) as u16,
            ..Self::default()
        }
    }
}

struct Layout<'a> {
    image: &'a mut Library,
    packing: &'a [u16],
    external: &'a [External],
    pointer: u16,
    shapes: Vec<Option<Shape>>,
    pending: Vec<bool>,
}

pub(super) fn apply(lib: &mut Library, packing: &[u16], external: &[External]) -> Hr<()> {
    let count = lib.types.len();
    let mut layout = Layout {
        pointer: if lib.attr.syskind == SYS_WIN64 { 8 } else { 4 },
        image: lib,
        packing,
        external,
        shapes: vec![None; count],
        pending: vec![false; count],
    };
    for i in 0..count {
        layout.shape(i, 0)?;
    }
    Ok(())
}

impl Layout<'_> {
    fn reference(&mut self, href: u32, depth: u32) -> Hr<Shape> {
        if href & 1 == 0 {
            let index = self.image.local_ref(href).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
            return self.shape(index, depth + 1);
        }
        let offset = (href & !3) as usize;
        if offset % 12 != 0 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let reference = self
            .external
            .get(offset / 12)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        let attr = reference.ty;
        let width = if reference.attr.syskind == SYS_WIN64 {
            8
        } else {
            4
        };
        let slots = attr.vtable_size / width;
        Ok(Shape {
            size: attr.instance_size,
            align: attr.alignment.max(1),
            vtable: slots.checked_mul(self.pointer).ok_or(TYPE_E_SIZETOOBIG)?,
            levels: reference.levels,
        })
    }

    fn shape(&mut self, index: usize, depth: u32) -> Hr<Shape> {
        if let Some(layout) = self.shapes[index] {
            return Ok(layout);
        }
        if depth > 64 || self.pending[index] {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        self.pending[index] = true;
        let ty = &self.image.types[index];
        let attr = ty.attr;
        let mut shape = Shape {
            size: attr.instance_size,
            align: attr.alignment,
            ..Shape::default()
        };
        match attr.kind {
            TKIND_ALIAS if ty.data != u32::MAX => {
                let target = self.field(ty.data, depth + 1)?;
                shape.size = target.size;
                shape.align = target.align;
            }
            TKIND_RECORD | TKIND_UNION => {
                let packing = self.packing[index];
                shape.size = 0;
                shape.align = 1;
                for i in 0..attr.vars as usize {
                    let j = i + attr.funcs as usize;
                    let member = &self.image.types[index].members[j];
                    if !matches!(member.detail, Detail::Variable { kind: 0, .. }) {
                        continue;
                    }
                    let field = self.field(member.ty, depth + 1)?;
                    let align = field.align.min(packing);
                    let offset = if attr.kind == TKIND_UNION {
                        0
                    } else {
                        shape
                            .size
                            .checked_next_multiple_of(align as u32)
                            .ok_or(TYPE_E_SIZETOOBIG)?
                    };
                    let end = offset.checked_add(field.size).ok_or(TYPE_E_SIZETOOBIG)?;
                    shape.size = shape.size.max(end);
                    shape.align = shape.align.max(align);
                    self.image.types[index].members[j].detail = Detail::Variable {
                        kind: 0,
                        value: offset,
                    };
                }
                shape.size = shape
                    .size
                    .checked_next_multiple_of(shape.align as u32)
                    .ok_or(TYPE_E_SIZETOOBIG)?;
                if shape.size as usize > MAX_IMAGE {
                    return Err(TYPE_E_SIZETOOBIG);
                }
            }
            TKIND_INTERFACE => {
                if let Some(&(href, _)) = ty.implemented.first() {
                    let base = self.reference(href, depth)?;
                    shape.vtable = base.vtable;
                    shape.levels = base.levels.checked_add(1).ok_or(TYPE_E_SIZETOOBIG)?;
                }
            }
            TKIND_DISPATCH => shape.vtable = 7 * self.pointer,
            _ => (),
        }
        let ty = &mut self.image.types[index];
        let mut used: HashSet<_> = ty
            .members
            .iter()
            .filter_map(|m| (m.id != -1).then_some(m.id))
            .collect();
        let mut max_offset = 0;
        let mut func_overflow = attr.funcs as i32;
        let mut var_overflow = attr.vars as i32;
        for (i, member) in ty.members.iter_mut().enumerate() {
            let (base, slot, next) = match &mut member.detail {
                Detail::Function { vtable_offset, .. } => {
                    // A nonzero supplied offset is preserved across layout.
                    let slot = if *vtable_offset == 0 {
                        shape.vtable
                    } else {
                        *vtable_offset
                    };
                    *vtable_offset = slot;
                    max_offset = max_offset.max(slot);
                    shape.vtable = shape
                        .vtable
                        .checked_add(self.pointer)
                        .ok_or(TYPE_E_SIZETOOBIG)?;
                    (0x6000_0000, i, &mut func_overflow)
                }
                Detail::Variable { .. } => {
                    (0x4000_0000, i - attr.funcs as usize, &mut var_overflow)
                }
            };
            if member.id == -1 {
                let base = base | (shape.levels as i32) << 16;
                let mut id = base + slot as i32;
                while !used.insert(id) {
                    id = base.checked_add(*next).ok_or(TYPE_E_SIZETOOBIG)?;
                    *next += 1;
                }
                member.id = id;
            }
        }
        if max_offset > shape.vtable {
            shape.vtable = max_offset
                .checked_add(self.pointer)
                .ok_or(TYPE_E_SIZETOOBIG)?;
        }
        ty.attr.instance_size = shape.size;
        ty.attr.alignment = shape.align;
        ty.attr.vtable_size = shape.vtable;
        self.pending[index] = false;
        self.shapes[index] = Some(shape);
        Ok(shape)
    }

    fn field(&mut self, code: u32, depth: u32) -> Hr<Shape> {
        if depth > 64 {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        let (vt, payload) = if code & 0x8000_0000 != 0 {
            (code as u16, 0)
        } else {
            let bytes = &self.image.descriptors;
            (
                word(bytes, code as usize).ok_or(TYPE_E_INVDATAREAD)?,
                dword(bytes, code as usize + 4).ok_or(TYPE_E_INVDATAREAD)?,
            )
        };
        match vt {
            16 | 17 => Ok(Shape::scalar(1)),
            2 | 11 | 18 => Ok(Shape::scalar(2)),
            3 | 4 | 10 | 19 | 22 | 23 | 25 => Ok(Shape::scalar(4)),
            5..=7 | 20 | 21 | 64 => Ok(Shape::scalar(8)),
            8 | 9 | 13 | 26 | 27 | 30 | 31 | 37 | 38 => Ok(Shape::scalar(self.pointer as u32)),
            12 => Ok(Shape::scalar(if self.pointer == 8 { 24 } else { 16 })),
            14 => Ok(Shape::scalar(16)),
            28 => {
                let array = self
                    .image
                    .arrays
                    .get(payload as usize..)
                    .ok_or(TYPE_E_INVDATAREAD)?;
                let element = dword(array, 0).ok_or(TYPE_E_INVDATAREAD)?;
                let dimensions = word(array, 4).ok_or(TYPE_E_INVDATAREAD)?;
                let mut count = 1u32;
                for dimension in 0..dimensions as usize {
                    let length = dword(array, 8 + dimension * 8).ok_or(TYPE_E_INVDATAREAD)?;
                    count = count.checked_mul(length).ok_or(TYPE_E_SIZETOOBIG)?;
                }
                let mut shape = self.field(element, depth + 1)?;
                shape.size = shape.size.checked_mul(count).ok_or(TYPE_E_SIZETOOBIG)?;
                Ok(shape)
            }
            29 => self.reference(payload, depth),
            _ => Err(TYPE_E_TYPEMISMATCH),
        }
    }
}
