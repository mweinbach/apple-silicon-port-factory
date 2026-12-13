// SPDX-License-Identifier: LGPL-2.1-or-later
//! Retain a Win64 D3D10_INPUT_ELEMENT_DESC array and its semantic strings.
//! Each input slot has its own running byte offset for APPEND_ALIGNED_ELEMENT.

use super::{check, copied, length, storage, Hr, Point, E_INVALIDARG, E_NOTIMPL};
use std::{ffi::c_void, mem::size_of};

#[derive(Clone, Copy)]
#[repr(C)]
struct Input {
    name: usize,
    index: u32,
    format: u32,
    slot: u32,
    offset: u32,
    class: u32,
    step: u32,
}
const _: () = assert!(size_of::<Input>() == 32);

struct Field {
    name: Vec<u8>,
    index: u32,
    format: u32,
    slot: usize,
    offset: usize,
    size: usize,
}

pub(super) struct Layout {
    inputs: Vec<Input>,
    fields: Vec<Field>,
    pub(super) strides: Vec<u32>,
    position: usize,
}

unsafe fn semantic(p: *const u8) -> Hr<Vec<u8>> {
    let mut value = storage(257)?;
    for i in 0..257 {
        let at = p.wrapping_add(i);
        if i == 0 || at as usize & 4095 == 0 {
            check(at, 1, false)?;
        }
        let b = at.read();
        if b == 0 {
            if i == 0 {
                return Err(E_INVALIDARG);
            }
            value.push(0);
            return Ok(value);
        }
        value.push(b);
    }
    Err(E_INVALIDARG)
}

// Typed, fixed-width, non-depth IA formats. Packed types are preserved
// byte-for-byte. Reject typeless, compressed and per-instance records.
fn width(format: u32) -> Hr<usize> {
    Ok(match format {
        2..=4 => 16,
        6..=8 => 12,
        10..=14 | 16..=18 => 8,
        24..=26 | 28 | 30..=32 | 34..=38 | 41..=43 => 4,
        49..=52 | 54 | 56..=59 => 2,
        61..=64 => 1,
        _ => {
            log::warn!("D3DX10CreateMesh cannot describe DXGI input format {format}");
            return Err(E_NOTIMPL);
        }
    })
}

impl Layout {
    pub(super) unsafe fn parse(input: *const c_void, count: u32, position: *const u8) -> Hr<Self> {
        if count == 0 || count > 16 {
            return Err(E_INVALIDARG);
        }
        let position = if position.is_null() {
            b"POSITION\0".to_vec()
        } else {
            semantic(position)?
        };
        let mut inputs: Vec<Input> = copied(input.cast(), count as usize)?;
        let mut fields: Vec<Field> = storage(count as usize)?;
        let mut strides = [0u32; 16];
        let mut next = [0usize; 16];
        let mut slots = 0usize;
        let mut pos = None;
        for (i, item) in inputs.iter_mut().enumerate() {
            let slot = item.slot as usize;
            if slot >= 16 || item.class > 1 || (item.class == 0 && item.step != 0) {
                return Err(E_INVALIDARG);
            }
            if item.class != 0 {
                log::warn!("D3DX10CreateMesh requires per-vertex input slots");
                return Err(E_NOTIMPL);
            }
            let size = width(item.format)?;
            let name = semantic(item.name as *const u8)?;
            let align = size.min(4);
            let offset = if item.offset == u32::MAX {
                next[slot].next_multiple_of(align)
            } else {
                item.offset as usize
            };
            if offset > 2048 - size || offset % align != 0 {
                return Err(E_INVALIDARG);
            }
            let end = offset + size;
            for old in &fields {
                if old.index == item.index && old.name.eq_ignore_ascii_case(&name)
                    || old.slot == slot && old.offset < end && offset < old.offset + old.size
                {
                    return Err(E_INVALIDARG);
                }
            }
            if item.index == 0 && name.eq_ignore_ascii_case(&position) {
                if !matches!(item.format, 2 | 6) {
                    log::warn!("D3DX10CreateMesh requires FLOAT3 or FLOAT4 positions");
                    return Err(E_NOTIMPL);
                }
                pos = Some(i);
            }
            next[slot] = end;
            strides[slot] = strides[slot].max(end as u32);
            slots = slots.max(slot + 1);
            item.name = name.as_ptr() as usize;
            fields.push(Field {
                name,
                index: item.index,
                format: item.format,
                slot,
                offset,
                size,
            });
        }
        let strides = strides[..slots].to_vec();
        if strides.contains(&0) {
            return Err(E_INVALIDARG);
        }
        Ok(Self {
            inputs,
            fields,
            strides,
            position: pos.ok_or(E_INVALIDARG)?,
        })
    }

    pub(super) fn description(&self) -> (*const c_void, u32) {
        (self.inputs.as_ptr().cast(), self.inputs.len() as u32)
    }

    pub(super) fn position_slot(&self) -> usize {
        self.fields[self.position].slot
    }

    pub(super) fn points(&self, bytes: &[u8], count: u32) -> Hr<Vec<Point>> {
        let f = &self.fields[self.position];
        let stride = self.strides[f.slot] as usize;
        if bytes.len() != length(count, stride)? {
            return Err(E_INVALIDARG);
        }
        let mut points = storage(count as usize)?;
        for v in bytes.chunks_exact(stride) {
            let component = |offset: usize| {
                let i = f.offset + offset;
                f32::from_le_bytes(v[i..i + 4].try_into().unwrap())
            };
            let (x, y, z) = (component(0), component(4), component(8));
            if ![x, y, z].into_iter().all(f32::is_finite) {
                return Err(E_INVALIDARG);
            }
            points.push(Point { x, y, z });
        }
        Ok(points)
    }

    pub(super) fn convert(&self, old: &Layout, src: &[Vec<u8>], count: u32) -> Hr<Vec<Vec<u8>>> {
        let mut dst = storage(self.strides.len())?;
        for &stride in &self.strides {
            let n = length(count, stride as usize)?;
            let mut data = storage(n)?;
            data.resize(n, 0);
            dst.push(data);
        }
        for field in &self.fields {
            let original = old
                .fields
                .iter()
                .find(|f| f.index == field.index && f.name.eq_ignore_ascii_case(&field.name))
                .ok_or(E_INVALIDARG)?;
            if original.format != field.format {
                log::warn!(
                    "ID3DX10Mesh::CloneMesh cannot convert DXGI {} to {}",
                    original.format,
                    field.format
                );
                return Err(E_NOTIMPL);
            }
            let from = old.strides[original.slot] as usize;
            let to = self.strides[field.slot] as usize;
            for (incoming, outgoing) in src[original.slot]
                .chunks_exact(from)
                .zip(dst[field.slot].chunks_exact_mut(to))
            {
                outgoing[field.offset..field.offset + field.size]
                    .copy_from_slice(&incoming[original.offset..original.offset + original.size]);
            }
        }
        Ok(dst)
    }
}
