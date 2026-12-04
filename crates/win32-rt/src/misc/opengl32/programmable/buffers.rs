use super::*;
use std::ops::Range;

const ARRAY: u32 = 0x8892;
const ELEMENT: u32 = 0x8893;
const UNIFORM: u32 = 0x8a11;
const STORAGE: u32 = 0x90d2;
pub(super) const MAX_BYTES: usize = 256 << 20;

#[derive(Default)]
pub(super) struct Buffer {
    pub name: Name,
    pub delete: bool,
    created: bool,
    usage: u32,
    pub data: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Binding {
    pub name: Name,
    // glBindBufferBase follows subsequent glBufferData size changes.
    window: Option<Range<usize>>,
}

impl Binding {
    pub fn window(&self, len: usize) -> Result<Range<usize>> {
        let span = self.window.clone().unwrap_or(0..len);
        if span.end > len {
            return Err(reject(
                "indexed buffer range exceeds the current data store",
            ));
        }
        Ok(span)
    }
}

#[derive(Default)]
pub(super) struct Attribute {
    enabled: bool,
    buffer: Name,
    offset: usize,
    stride: usize,
    lanes: usize,
    bytes: bool,
    normalized: bool,
}

impl Attribute {
    fn fetch(&self, sh: &Shared, index: usize) -> Result<[f32; 4]> {
        if !self.enabled {
            return Err(reject("active attributes need enabled buffer arrays"));
        }
        let buffer = sh
            .buffers
            .get(&self.buffer.id)
            .ok_or_else(|| reject("vertex attribute has no array buffer"))?;
        let start = index
            .checked_mul(self.stride)
            .and_then(|n| n.checked_add(self.offset))
            .ok_or_else(|| reject("vertex attribute byte offset overflow"))?;
        let step = if self.bytes { 1 } else { 4 };
        let raw = buffer
            .data
            .get(start..)
            .and_then(|s| s.get(..step * self.lanes))
            .ok_or_else(|| reject(format!("vertex {index} exceeds the attribute buffer")))?;
        let mut value = [0., 0., 0., 1.];
        for (out, src) in value.iter_mut().zip(raw.chunks_exact(step)) {
            *out = if self.bytes {
                src[0] as f32 / if self.normalized { 255. } else { 1. }
            } else {
                f32::from_le_bytes(src.try_into().unwrap())
            };
        }
        Ok(value)
    }
}

#[derive(Default)]
pub(super) struct Vao {
    created: bool,
    pub element: Name,
    attributes: [Attribute; gl::MAX_ATTRIBUTES as usize],
}

impl Vao {
    pub fn indices(&self, sh: &Shared, ty: u32, offset: usize, n: usize) -> Result<Vec<u32>> {
        let step = match ty {
            GL_UNSIGNED_BYTE => 1,
            GL_UNSIGNED_SHORT => 2,
            GL_UNSIGNED_INT => 4,
            _ => return Err(GL_INVALID_ENUM),
        };
        let b = sh
            .buffers
            .get(&self.element.id)
            .ok_or_else(|| reject("programmable glDrawElements needs an element array buffer"))?;
        if n > MAX_BYTES / 4 {
            return Err(GL_OUT_OF_MEMORY);
        }
        let src = b
            .data
            .get(offset..)
            .and_then(|s| s.get(..n * step))
            .ok_or_else(|| reject("index range exceeds the element array buffer"))?;
        Ok(src
            .chunks_exact(step)
            .map(|v| {
                let mut bytes = [0; 4];
                bytes[..step].copy_from_slice(v);
                u32::from_le_bytes(bytes)
            })
            .collect())
    }

    pub fn pack(
        &self,
        sh: &Shared,
        inputs: &[gl::Variable],
        first: u32,
        count: u32,
        indices: Option<&[u32]>,
    ) -> Result<Vec<[f32; 4]>> {
        if inputs.is_empty() || count == 0 {
            return Ok(vec![]);
        }
        let last = if let Some(indices) = indices {
            *indices.iter().max().ok_or(GL_INVALID_OPERATION)?
        } else {
            first.checked_add(count - 1).ok_or(GL_INVALID_OPERATION)?
        };
        // Keep GL vertex IDs, including a nonzero first and sparse elements.
        // Only fetch referenced vertices. A prefix may be outside the array.
        let len = (last as usize + 1) * inputs.len();
        if len > MAX_BYTES / 16 {
            return Err(GL_OUT_OF_MEMORY);
        }
        let mut packed = vec![[0.; 4]; len];
        let mut fill = |i: u32| -> Result<()> {
            for (column, input) in inputs.iter().enumerate() {
                packed[i as usize * inputs.len() + column] =
                    self.attributes[input.location as usize].fetch(sh, i as usize)?;
            }
            Ok(())
        };
        if let Some(indices) = indices {
            for &i in indices {
                fill(i)?;
            }
        } else {
            for i in first..=last {
                fill(i)?;
            }
        }
        Ok(packed)
    }
}

impl State {
    pub(super) fn vao(&self) -> &Vao {
        if self.vao == 0 {
            &self.default_vao
        } else {
            &self.vaos[&self.vao]
        }
    }
    fn vao_mut(&mut self) -> &mut Vao {
        if self.vao == 0 {
            &mut self.default_vao
        } else {
            self.vaos.get_mut(&self.vao).unwrap()
        }
    }
    fn target(&mut self, target: u32) -> Result<&mut Name> {
        match target {
            ARRAY => Ok(&mut self.array),
            ELEMENT => Ok(&mut self.vao_mut().element),
            UNIFORM => Ok(&mut self.uniform),
            STORAGE => Ok(&mut self.storage),
            _ => Err(GL_INVALID_ENUM),
        }
    }
    fn bound<'a>(&mut self, sh: &'a mut Shared, target: u32) -> Result<&'a mut Buffer> {
        sh.buffers
            .get_mut(&self.target(target)?.id)
            .ok_or(GL_INVALID_OPERATION)
    }
}

unsafe fn names(n: i32, p: *const u32) -> Result<usize> {
    if n < 0 || n > 0 && p.is_null() {
        return Err(GL_INVALID_VALUE);
    }
    if n > 65536 {
        return Err(GL_OUT_OF_MEMORY);
    }
    Ok(n as usize)
}

pub(super) unsafe extern "win64" fn gen_buffers(n: i32, p: *mut u32) {
    with((), |_, sh| {
        for i in 0..names(n, p)? {
            let name = new_name(&mut sh.next_buffer)?;
            p.add(i).write_unaligned(name.id);
            sh.buffers.insert(
                name.id,
                Buffer {
                    name,
                    usage: 0x88e4,
                    ..Buffer::default()
                },
            );
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn delete_buffers(n: i32, p: *const u32) {
    with((), |state, sh| {
        for i in 0..names(n, p)? {
            let id = p.add(i).read_unaligned();
            let Some(b) = sh.buffers.get_mut(&id).filter(|b| !b.delete) else {
                continue;
            };
            b.delete = true;
            sh.pending = true;
            for target in [ARRAY, ELEMENT, UNIFORM, STORAGE] {
                let bound = state.target(target)?;
                if bound.id == id {
                    *bound = Name::default();
                }
            }
            state.indexed.retain(|_, b| b.name.id != id);
            for a in &mut state.vao_mut().attributes {
                if a.buffer.id == id {
                    a.buffer = Name::default();
                }
            }
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn is_buffer(id: u32) -> u8 {
    with(0, |_, sh| {
        Ok(sh.buffers.get(&id).is_some_and(|b| b.created && !b.delete) as u8)
    })
}

pub(super) unsafe extern "win64" fn bind_buffer(target: u32, id: u32) {
    with((), |state, sh| {
        let binding = state.target(target)?;
        *binding = if id == 0 {
            Name::default()
        } else {
            let b = sh
                .buffers
                .get_mut(&id)
                .filter(|b| !b.delete)
                .ok_or(GL_INVALID_OPERATION)?;
            b.created = true;
            b.name.clone()
        };
        Ok(())
    })
}

fn span(offset: isize, size: isize) -> Result<Range<usize>> {
    if offset < 0 || size < 0 {
        return Err(GL_INVALID_VALUE);
    }
    Ok(offset as usize..offset.checked_add(size).ok_or(GL_INVALID_VALUE)? as usize)
}

fn indexed(target: u32, index: u32, id: u32, range: Option<(isize, isize)>) {
    with((), |state, sh| {
        if !matches!(target, UNIFORM | STORAGE) {
            return Err(GL_INVALID_ENUM);
        }
        if index >= gl::MAX_BLOCK_BINDINGS {
            return Err(GL_INVALID_VALUE);
        }
        let key = (target == STORAGE, index);
        if id == 0 {
            *state.target(target)? = Name::default();
            state.indexed.remove(&key);
        } else {
            let b = sh
                .buffers
                .get(&id)
                .filter(|b| b.created && !b.delete)
                .ok_or(GL_INVALID_OPERATION)?;
            let window = range
                .map(|(offset, size)| {
                    let r = span(offset, size)?;
                    if r.start % 256 != 0 || r.is_empty() || r.end > b.data.len() {
                        return Err(GL_INVALID_VALUE);
                    }
                    Ok(r)
                })
                .transpose()?;
            state.indexed.insert(
                key,
                Binding {
                    name: b.name.clone(),
                    window,
                },
            );
            *state.target(target)? = b.name.clone();
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn bind_base(target: u32, index: u32, id: u32) {
    indexed(target, index, id, None)
}
pub(super) unsafe extern "win64" fn bind_range(
    target: u32,
    index: u32,
    id: u32,
    offset: isize,
    size: isize,
) {
    indexed(target, index, id, Some((offset, size)))
}

pub(super) unsafe extern "win64" fn buffer_data(
    target: u32,
    size: isize,
    p: *const c_void,
    usage: u32,
) {
    with((), |state, sh| {
        let b = state.bound(sh, target)?;
        if !matches!(usage,0x88e0..=0x88e2|0x88e4..=0x88e6|0x88e8..=0x88ea) {
            return Err(GL_INVALID_ENUM);
        }
        if size < 0 {
            return Err(GL_INVALID_VALUE);
        }
        let len = size as usize;
        if len > MAX_BYTES {
            return Err(GL_OUT_OF_MEMORY);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| GL_OUT_OF_MEMORY)?;
        data.resize(len, 0);
        if !p.is_null() {
            ptr::copy_nonoverlapping(p.cast(), data.as_mut_ptr(), len);
        }
        b.data = data;
        b.usage = usage;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn sub_data(
    target: u32,
    offset: isize,
    size: isize,
    p: *const c_void,
) {
    with((), |state, sh| {
        let dst = state
            .bound(sh, target)?
            .data
            .get_mut(span(offset, size)?)
            .ok_or(GL_INVALID_VALUE)?;
        if !dst.is_empty() {
            if p.is_null() {
                return Err(GL_INVALID_VALUE);
            }
            ptr::copy_nonoverlapping(p.cast(), dst.as_mut_ptr(), dst.len());
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn get_sub_data(
    target: u32,
    offset: isize,
    size: isize,
    p: *mut c_void,
) {
    with((), |state, sh| {
        let src = state
            .bound(sh, target)?
            .data
            .get(span(offset, size)?)
            .ok_or(GL_INVALID_VALUE)?;
        if !src.is_empty() {
            if p.is_null() {
                return Err(GL_INVALID_VALUE);
            }
            ptr::copy_nonoverlapping(src.as_ptr(), p.cast(), src.len());
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn buffer_iv(target: u32, pname: u32, p: *mut i32) {
    with((), |state, sh| {
        let b = state.bound(sh, target)?;
        put(
            p,
            match pname {
                0x8764 => b.data.len() as i32,
                0x8765 => b.usage as i32,
                0x88bc => 0, // Mapped
                _ => return Err(GL_INVALID_ENUM),
            },
        )
    })
}

pub(super) unsafe extern "win64" fn gen_vaos(n: i32, p: *mut u32) {
    with((), |state, _| {
        for i in 0..names(n, p)? {
            let id = new_name(&mut state.next_vao)?.id;
            state.vaos.insert(id, Vao::default());
            p.add(i).write_unaligned(id);
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn delete_vaos(n: i32, p: *const u32) {
    with((), |state, _| {
        for i in 0..names(n, p)? {
            let id = p.add(i).read_unaligned();
            state.vaos.remove(&id);
            if state.vao == id {
                state.vao = 0;
            }
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn bind_vao(id: u32) {
    with((), |state, _| {
        if id != 0 {
            state.vaos.get_mut(&id).ok_or(GL_INVALID_OPERATION)?.created = true;
        }
        state.vao = id;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn is_vao(id: u32) -> u8 {
    with(0, |state, _| {
        Ok(state.vaos.get(&id).is_some_and(|v| v.created) as u8)
    })
}

pub(super) unsafe extern "win64" fn attrib_pointer(
    index: u32,
    size: i32,
    ty: u32,
    normalized: u8,
    stride: i32,
    p: *const c_void,
) {
    with((), |state, _| {
        if index >= gl::MAX_ATTRIBUTES || !(1..=4).contains(&size) || stride < 0 {
            return Err(GL_INVALID_VALUE);
        }
        if !matches!(ty, GL_FLOAT | GL_UNSIGNED_BYTE) {
            return Err(GL_INVALID_ENUM);
        }
        if state.array.id == 0 {
            return Err(reject("glVertexAttribPointer needs an array buffer"));
        }
        let buffer = state.array.clone();
        let bytes = ty == GL_UNSIGNED_BYTE;
        let a = &mut state.vao_mut().attributes[index as usize];
        *a = Attribute {
            enabled: a.enabled,
            buffer,
            offset: p as usize,
            lanes: size as usize,
            bytes,
            normalized: normalized != 0,
            stride: if stride == 0 {
                size as usize * if bytes { 1 } else { 4 }
            } else {
                stride as usize
            },
        };
        Ok(())
    })
}

fn enable(index: u32, enabled: bool) {
    with((), |state, _| {
        state
            .vao_mut()
            .attributes
            .get_mut(index as usize)
            .ok_or(GL_INVALID_VALUE)?
            .enabled = enabled;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn enable_attrib(index: u32) {
    enable(index, true)
}
pub(super) unsafe extern "win64" fn disable_attrib(index: u32) {
    enable(index, false)
}
