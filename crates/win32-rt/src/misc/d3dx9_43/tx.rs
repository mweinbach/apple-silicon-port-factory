// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12 dlls/d3dx9_36/shader.c and include/d3dx9shader.h.
// Copyright 2008 Luis Busquets, 2009 Matteo Bruni, 2011 Travis Athougies,
// 2014 Kai Tietz. See LICENSE-LGPL-2.1.
//! TX_1 texture shaders. The constant and bytecode buffers each have
//! stable COM identities. A fill snapshots constants before calling any
//! client lock methods, allowing reentrant setters without deadlock.

mod code;
mod constants;
use self::{code::Code, constants::Constant};
use super::{
    checked_range,
    children::{Object, Out},
    fill,
    image::D3DXERR_INVALIDDATA as INVALID_DATA,
    mesh_object::Interface,
    requirements::Kind,
    shader::{D3DXCONSTANTTABLE_DESC, D3DXCONSTANT_DESC},
    surface_load::{run, Hr, Name},
    D3DERR_INVALIDCALL as INVALID,
};
use crate::{
    com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid},
    d3d12::blob,
    types::{E_POINTER, HRESULT, S_OK},
};
use std::{
    collections::HashMap,
    ffi::CStr,
    ptr::null,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};

pub(super) const TX_1: u32 = code::TX_1;
type Handle = *const u8;
type This = *mut ComObj<Published>;
const IID: Guid = guid("3e3d67f8-aa7a-405d-a857-ba01d4758426");

struct Shader {
    code: Code,
    function: Interface,
    buffer: Interface,
    // Stable address of the vector moved into the constant ID3DXBuffer.
    // Accesses are unaligned because the guest owns byte-oriented memory.
    registers: Mutex<usize>,
}

struct Published {
    shader: Arc<Shader>,
    address: usize,
}

fn registry() -> MutexGuard<'static, HashMap<usize, Weak<Shader>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Weak<Shader>>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

impl Drop for Published {
    fn drop(&mut self) {
        registry().remove(&self.address);
    }
}

unsafe fn shader<'a>(this: This) -> &'a Shader {
    &ComObj::inner(this).shader
}

impl Shader {
    fn handle(&self, id: usize) -> Handle {
        (&self.code.table.constants[id] as *const Constant).cast()
    }
    unsafe fn lookup(&self, parent: Option<usize>, name: Handle) -> Hr<usize> {
        if name.is_null() {
            return Err(INVALID);
        }
        Name::Ansi(name).check().map_err(|_| INVALID)?;
        self.code
            .table
            .lookup(parent, CStr::from_ptr(name.cast()).to_bytes())
            .ok_or(INVALID)
    }
    unsafe fn index(&self, h: Handle) -> Hr<usize> {
        let constants = &self.code.table.constants;
        if let Some(off) = (h as usize).checked_sub(constants.as_ptr() as usize) {
            let stride = std::mem::size_of::<Constant>();
            if off % stride == 0 && off / stride < constants.len() {
                return Ok(off / stride);
            }
        }
        self.lookup(None, h)
    }
    unsafe fn constant(&self, h: Handle) -> Hr<&Constant> {
        Ok(&self.code.table.constants[self.index(h)?])
    }
    unsafe fn edit<T>(&self, f: impl FnOnce(*mut f32) -> T) -> T {
        let guard = self.registers.lock().unwrap_or_else(|e| e.into_inner());
        f(*guard as *mut f32)
    }
    unsafe fn values(&self) -> Vec<f32> {
        self.edit(|ptr| {
            (0..self.code.table.defaults.len())
                .map(|i| ptr.add(i).read_unaligned())
                .collect()
        })
    }
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    if checked_range(iid, 1, false).is_err() || checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID])
}
unsafe extern "win64" fn get_function(this: This, out: Out) -> HRESULT {
    run(|| shader(this).function.give(out))
}
unsafe extern "win64" fn get_buffer(this: This, out: Out) -> HRESULT {
    run(|| shader(this).buffer.give(out))
}
unsafe extern "win64" fn desc(this: This, out: *mut D3DXCONSTANTTABLE_DESC) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let table = &shader(this).code.table;
        out.write_unaligned(D3DXCONSTANTTABLE_DESC {
            Creator: table.creator.as_ptr().cast(),
            Version: TX_1,
            Constants: table.roots.len() as u32,
        });
        Ok(())
    })
}
unsafe extern "win64" fn constant_desc(
    this: This,
    h: Handle,
    out: *mut D3DXCONSTANT_DESC,
    count: *mut u32,
) -> HRESULT {
    run(|| {
        let s = shader(this);
        let c = s.constant(h)?;
        if !count.is_null() {
            checked_range(count, 1, true)?;
        }
        if !out.is_null() {
            checked_range(out, 1, true)?;
            out.write_unaligned(D3DXCONSTANT_DESC {
                Name: c.name.as_ptr().cast(),
                RegisterSet: 2,
                RegisterIndex: c.register as u32,
                RegisterCount: c.registers as u32,
                Class: c.class,
                Type: c.kind,
                Rows: c.rows as u32,
                Columns: c.cols as u32,
                Elements: c.count as u32,
                StructMembers: c.members.len() as u32,
                Bytes: (4 * c.lanes.len()) as u32,
                DefaultValue: if c.has_default {
                    s.code.table.defaults.as_ptr().add(4 * c.register).cast()
                } else {
                    null()
                },
            });
        }
        if !count.is_null() {
            count.write_unaligned(1);
        }
        Ok(())
    })
}

unsafe extern "win64" fn constant(this: This, parent: Handle, index: u32) -> Handle {
    let s = shader(this);
    let list = if parent.is_null() {
        &s.code.table.roots
    } else if let Ok(c) = s.constant(parent) {
        &c.members
    } else {
        return null();
    };
    list.get(index as usize).map_or(null(), |&i| s.handle(i))
}
unsafe extern "win64" fn named(this: This, parent: Handle, name: Handle) -> Handle {
    let s = shader(this);
    let parent = if parent.is_null() {
        None
    } else if let Ok(i) = s.index(parent) {
        Some(i)
    } else {
        return null();
    };
    s.lookup(parent, name).map_or(null(), |i| s.handle(i))
}
unsafe extern "win64" fn element(this: This, h: Handle, index: u32) -> Handle {
    let s = shader(this);
    let Ok(i) = s.index(h) else { return null() };
    let c = &s.code.table.constants[i];
    if index == 0 && c.count == 1 {
        return s.handle(i);
    }
    c.elements
        .get(index as usize)
        .map_or(null(), |&id| s.handle(id))
}
unsafe extern "win64" fn defaults(this: This) -> HRESULT {
    let s = shader(this);
    s.edit(|ptr| {
        for (i, &v) in s.code.table.defaults.iter().enumerate() {
            ptr.add(i).write_unaligned(v);
        }
    });
    S_OK
}

fn float(word: u32, kind: u32) -> f32 {
    match kind {
        1 => u8::from(word != 0) as f32,
        2 => word as i32 as f32,
        _ => f32::from_bits(word),
    }
}
fn typed(v: f32, kind: u32) -> f32 {
    match kind {
        1 => u8::from(v != 0.) as f32,
        2 => v as i32 as f32,
        _ => v,
    }
}

unsafe fn write(this: This, h: Handle, kind: u32, src: *const u32, n: usize) -> HRESULT {
    run(|| {
        let s = shader(this);
        let c = s.constant(h)?;
        if kind == 0 && n < c.lanes.len() {
            return Err(INVALID);
        }
        let count = n.min(c.lanes.len());
        checked_range(src, count, false)?;
        // src may point into the same live constant buffer.
        let src: Vec<_> = (0..count).map(|i| src.add(i).read_unaligned()).collect();
        s.edit(|ptr| {
            for (&(lane, dst), word) in c.lanes.iter().zip(src) {
                let v = float(word, if kind == 0 { dst } else { kind });
                ptr.add(lane).write_unaligned(typed(v, dst));
            }
        });
        Ok(())
    })
}
unsafe extern "win64" fn set_value(this: This, h: Handle, data: *const u32, bytes: u32) -> HRESULT {
    write(this, h, 0, data, bytes as usize / 4)
}
unsafe extern "win64" fn set_bool(this: This, h: Handle, b: i32) -> HRESULT {
    write(this, h, 1, &(b as u32), 1)
}
unsafe extern "win64" fn set_int(this: This, h: Handle, i: i32) -> HRESULT {
    write(this, h, 2, &(i as u32), 1)
}
unsafe extern "win64" fn set_float(this: This, h: Handle, x: f32) -> HRESULT {
    write(this, h, 3, &x.to_bits(), 1)
}
crate::win64_bridge!(fn set_float(This,Handle,f32)->HRESULT);
unsafe extern "win64" fn set_array<const KIND: u32>(
    this: This,
    h: Handle,
    data: *const u32,
    n: u32,
) -> HRESULT {
    write(this, h, KIND, data, n as usize)
}

unsafe fn set_rows(
    this: This,
    h: Handle,
    src: *const f32,
    count: u32,
    matrix: bool,
    transpose: bool,
    indirect: bool,
) -> HRESULT {
    run(|| {
        let s = shader(this);
        let c = s.constant(h)?;
        let n = count as usize;
        if n > c.count || (matrix && !matches!(c.class, 2 | 3)) || (!matrix && c.class > 1) {
            return Err(INVALID);
        }
        let stride = if matrix { 16 } else { 4 };
        let pointers = src.cast::<*const f32>();
        if indirect {
            checked_range(pointers, n, false)?;
        } else {
            checked_range(src, stride * n, false)?;
        }
        let mut values = Vec::new();
        for i in 0..n {
            let elem = if indirect {
                let data = pointers.add(i).read_unaligned();
                checked_range(data, stride, false)?;
                data
            } else {
                src.add(i * stride)
            };
            for row in 0..c.rows {
                for col in 0..c.cols {
                    let offset = if transpose {
                        4 * col + row
                    } else {
                        4 * row + col
                    };
                    values.push(elem.add(offset).read_unaligned());
                }
            }
        }
        s.edit(|ptr| {
            for (&(lane, kind), v) in c.lanes.iter().zip(values) {
                ptr.add(lane).write_unaligned(typed(v, kind));
            }
        });
        Ok(())
    })
}

unsafe extern "win64" fn vector(this: This, h: Handle, data: *const f32) -> HRESULT {
    set_rows(this, h, data, 1, false, false, false)
}
unsafe extern "win64" fn vectors(this: This, h: Handle, data: *const f32, count: u32) -> HRESULT {
    set_rows(this, h, data, count, false, false, false)
}
unsafe extern "win64" fn matrix<const T: bool>(this: This, h: Handle, data: *const f32) -> HRESULT {
    set_rows(this, h, data, 1, true, T, false)
}
unsafe extern "win64" fn matrices<const T: bool, const P: bool>(
    this: This,
    h: Handle,
    data: *const f32,
    count: u32,
) -> HRESULT {
    set_rows(this, h, data, count, true, T, P)
}

fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Published> as *const () as usize,
            com_release::<Published> as *const () as usize,
            get_function as *const () as usize,
            get_buffer as *const () as usize,
            desc as *const () as usize,
            constant_desc as *const () as usize,
            constant as *const () as usize,
            named as *const () as usize,
            element as *const () as usize,
            defaults as *const () as usize,
            set_value as *const () as usize,
            set_bool as *const () as usize,
            set_array::<1> as *const () as usize,
            set_int as *const () as usize,
            set_array::<2> as *const () as usize,
            crate::bridge_entry!(set_float) as usize,
            set_array::<3> as *const () as usize,
            vector as *const () as usize,
            vectors as *const () as usize,
            matrix::<false> as *const () as usize,
            matrices::<false, false> as *const () as usize,
            matrices::<false, true> as *const () as usize,
            matrix::<true> as *const () as usize,
            matrices::<true, false> as *const () as usize,
            matrices::<true, true> as *const () as usize,
        ]
    })
}

pub(super) unsafe fn stream_len(src: *const u32) -> Hr<usize> {
    checked_range(src, 1, false)?;
    if src.read_unaligned() != TX_1 {
        return Err(INVALID_DATA);
    }
    let mut count = 1usize;
    while count < 256 * 1024 {
        let p = src.wrapping_add(count);
        checked_range(p, 1, false).map_err(|_| INVALID_DATA)?;
        let op = p.read_unaligned();
        count += 1;
        if op == 0xffff {
            checked_range(src, count, false).map_err(|_| INVALID_DATA)?;
            return Ok(count);
        }
        if op & 0xffff != 0xfffe {
            return Err(INVALID_DATA);
        }
        let len = ((op >> 16) & 0x7fff) as usize;
        if len == 0 {
            return Err(INVALID_DATA);
        }
        count += len;
    }
    Err(INVALID_DATA)
}

pub unsafe extern "win64" fn D3DXCreateTextureShader(function: *const u32, out: Out) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let count = stream_len(function)?;
        let stream: Vec<_> = (0..count)
            .map(|i| function.add(i).read_unaligned())
            .collect();
        let code = Code::parse(&stream).ok_or_else(|| {
            log::warn!("D3DXCreateTextureShader: invalid or unsupported TX_1 program");
            INVALID_DATA
        })?;
        let function = Interface::adopt(blob::new(
            stream.into_iter().flat_map(u32::to_le_bytes).collect(),
        ))?;
        let mut bytes: Vec<_> = code
            .table
            .defaults
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let registers = Mutex::new(bytes.as_mut_ptr() as usize);
        let buffer = Interface::adopt(blob::new(bytes))?;
        let shader = Arc::new(Shader {
            code,
            function,
            buffer,
            registers,
        });
        let object = ComObj::new(
            table(),
            Published {
                shader: shader.clone(),
                address: 0,
            },
        );
        (*object).inner.address = object as usize;
        registry().insert(object as usize, Arc::downgrade(&shader));
        out.write_unaligned(object.cast());
        Ok(())
    })
}

unsafe fn fill_tx(texture: Object, shader: Object, kind: Kind) -> HRESULT {
    run(|| {
        let s = registry()
            .get(&(shader as usize))
            .and_then(Weak::upgrade)
            .ok_or(INVALID)?;
        let evaluator = std::cell::RefCell::new(s.code.evaluator(s.values()));
        fill::evaluate(texture, kind, &|mut coord, mut step| {
            if kind == Kind::Texture {
                coord[2] = 0.;
                step[2] = 0.;
            }
            evaluator.borrow_mut().sample(coord, step)
        })
    })
}

pub unsafe extern "win64" fn D3DXFillTextureTX(texture: Object, shader: Object) -> HRESULT {
    fill_tx(texture, shader, Kind::Texture)
}
pub unsafe extern "win64" fn D3DXFillCubeTextureTX(texture: Object, shader: Object) -> HRESULT {
    fill_tx(texture, shader, Kind::Cube)
}
pub unsafe extern "win64" fn D3DXFillVolumeTextureTX(texture: Object, shader: Object) -> HRESULT {
    fill_tx(texture, shader, Kind::Volume)
}
