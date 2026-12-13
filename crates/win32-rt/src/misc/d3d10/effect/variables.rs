//! Borrowed ID3D10EffectVariable, type, scalar, vector and cbuffer views.
//! Slots and conversions follow Wine 12 dlls/d3d10/effect.c, copyright
//! 2009 Henri Verbeet for CodeWeavers and 2009 Rico Schüller (LGPL-2.1-or-later).

use super::*;
use crate::misc::d3d10core::{D3D10_BUFFER_DESC, D3D10_SUBRESOURCE_DATA};
use crate::misc::d3dcompiler_47::fx::{Buffer, Numeric};
use std::sync::Arc;

type Var = *const Variable;
type Type = *const *const usize;

#[repr(C)]
pub(super) struct Variable {
    table: *const usize,
    type_table: *const usize,
    pub(super) name: CString,
    pub(super) semantic: CString,
    type_name: CString,
    numeric: Option<Numeric>,
    offset: u32,
    size: u32,
    bind: u32,
    pool: bool,
    parent: Var,
    pub(super) members: Vec<Variable>,
    device: Object,
    data: Arc<Mutex<Storage>>,
}
struct Storage {
    bytes: Vec<u8>,
    revision: u64,
    uploaded: u64,
    native: Option<Arc<ComPtr>>,
    external: Option<Arc<ComPtr>>,
}
#[repr(C)]
struct Desc {
    name: LPCSTR,
    semantic: LPCSTR,
    flags: u32,
    annotations: u32,
    offset: u32,
    bind: u32,
}
#[repr(C)]
struct TypeDesc {
    name: LPCSTR,
    class: u32,
    ty: u32,
    elements: u32,
    members: u32,
    rows: u32,
    columns: u32,
    packed: u32,
    unpacked: u32,
    stride: u32,
}
const _: () = assert!(std::mem::size_of::<Desc>() == 32 && std::mem::size_of::<TypeDesc>() == 48);

impl Variable {
    pub(super) fn buffer(b: &Buffer, pool: bool, device: Object) -> Box<Self> {
        let mut bytes = vec![0; b.size as usize];
        for m in &b.members {
            if let Some(init) = &m.default {
                let offset = m.offset as usize;
                bytes[offset..offset + init.len()].copy_from_slice(init);
            }
        }
        let data = Arc::new(Mutex::new(Storage {
            bytes,
            revision: 1,
            uploaded: 0,
            native: None,
            external: None,
        }));
        let mut result = Box::new(Self {
            table: var_table(None),
            type_table: type_table(),
            name: cstring(&b.name),
            semantic: CString::default(),
            type_name: cstring("cbuffer"),
            numeric: None,
            offset: 0,
            size: b.size,
            bind: b.bind,
            pool,
            parent: std::ptr::null(),
            members: Vec::new(),
            device,
            data: data.clone(),
        });

        let parent = &*result as Var;
        result.members = b
            .members
            .iter()
            .map(|m| Self {
                table: var_table(Some(m.ty)),
                type_table: type_table(),
                name: cstring(&m.name),
                semantic: cstring(&m.semantic),
                type_name: cstring(&m.ty.name()),
                numeric: Some(m.ty),
                offset: m.offset,
                size: m.ty.columns * 4,
                bind: u32::MAX,
                pool,
                parent,
                members: Vec::new(),
                device,
                data: data.clone(),
            })
            .collect();
        result
    }
    fn type_ptr(&self) -> Object {
        object(&self.type_table)
    }
    unsafe fn of_type<'a>(this: Type) -> &'a Self {
        &*this.byte_sub(std::mem::offset_of!(Self, type_table)).cast()
    }
    unsafe fn member(&self, name: LPCSTR, semantic: bool) -> Option<&Self> {
        let name = identifier(name)?;
        self.members.iter().find(|v| {
            if semantic {
                !name.is_empty() && v.semantic.as_bytes().eq_ignore_ascii_case(name)
            } else {
                v.name.as_bytes() == name
            }
        })
    }
}

unsafe extern "win64" fn type_desc(this: Type, out: *mut TypeDesc) -> HRESULT {
    let v = Variable::of_type(this);
    let (class, ty, rows, columns, packed, stride) = match v.numeric {
        Some(n) => (
            u32::from(n.columns > 1),
            [0, 3, 2, 19, 1][n.base as usize],
            1,
            n.columns,
            v.size,
            16,
        ),
        None => (4, 26, 0, 0, v.members.iter().map(|m| m.size).sum(), v.size),
    };
    write(
        out,
        TypeDesc {
            name: text_ptr(&v.type_name),
            class,
            ty,
            elements: 0,
            members: v.members.len() as u32,
            rows,
            columns,
            packed,
            unpacked: v.size,
            stride,
        },
    )
}
unsafe extern "win64" fn type_index(this: Type, index: u32) -> Object {
    Variable::of_type(this)
        .members
        .get(index as usize)
        .map_or_else(invalid_type, Variable::type_ptr)
}
unsafe extern "win64" fn type_name(this: Type, name: LPCSTR) -> Object {
    Variable::of_type(this)
        .member(name, false)
        .map_or_else(invalid_type, Variable::type_ptr)
}
unsafe extern "win64" fn type_semantic(this: Type, name: LPCSTR) -> Object {
    Variable::of_type(this)
        .member(name, true)
        .map_or_else(invalid_type, Variable::type_ptr)
}
unsafe extern "win64" fn member_name(this: Type, index: u32) -> LPCSTR {
    Variable::of_type(this)
        .members
        .get(index as usize)
        .map_or(std::ptr::null(), |v| text_ptr(&v.name))
}
unsafe extern "win64" fn member_semantic(this: Type, index: u32) -> LPCSTR {
    Variable::of_type(this)
        .members
        .get(index as usize)
        .map_or(std::ptr::null(), |v| text_ptr(&v.semantic))
}
fn type_table() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            valid as *const () as usize,
            type_desc as *const () as usize,
            type_index as *const () as usize,
            type_name as *const () as usize,
            type_semantic as *const () as usize,
            member_name as *const () as usize,
            member_semantic as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn no_type(_this: Object) -> Object {
    invalid_type()
}
unsafe extern "win64" fn no_name(_this: Object) -> LPCSTR {
    std::ptr::null()
}
fn invalid_type() -> Object {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    static TOKEN: OnceLock<usize> = OnceLock::new();
    object(TOKEN.get_or_init(|| {
        register_vtable_once(&TABLE, || {
            [
                invalid as *const () as usize,
                fail as *const () as usize,
                no_type as *const () as usize,
                no_type as *const () as usize,
                no_type as *const () as usize,
                no_name as *const () as usize,
                no_name as *const () as usize,
            ]
        }) as usize
    }))
}
pub(super) fn invalid_variable() -> Object {
    static TABLE: OnceLock<[usize; 41]> = OnceLock::new();
    static TOKEN: OnceLock<usize> = OnceLock::new();
    object(TOKEN.get_or_init(|| {
        register_vtable_once(&TABLE, || {
            let mut slots = [fail as *const () as usize; 41];
            slots[0] = invalid as *const () as usize;
            slots[1] = no_type as *const () as usize;
            slots[3..23].fill(no_variable as *const () as usize);
            slots
        }) as usize
    }))
}

unsafe extern "win64" fn get_type(this: Var) -> Object {
    (*this).type_ptr()
}
unsafe extern "win64" fn describe_var(this: Var, out: *mut Desc) -> HRESULT {
    let v = &*this;
    let explicit = v.bind != u32::MAX;
    write(
        out,
        Desc {
            name: text_ptr(&v.name),
            semantic: text_ptr(&v.semantic),
            flags: u32::from(v.pool) | if explicit { 4 } else { 0 },
            annotations: 0,
            offset: v.offset,
            bind: if explicit { v.bind } else { 0 },
        },
    )
}
unsafe extern "win64" fn var_index(this: Var, index: u32) -> Object {
    (&*this)
        .members
        .get(index as usize)
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn var_name(this: Var, name: LPCSTR) -> Object {
    (*this)
        .member(name, false)
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn var_semantic(this: Var, name: LPCSTR) -> Object {
    (*this)
        .member(name, true)
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn parent(this: Var) -> Object {
    let p = (*this).parent;
    if p.is_null() {
        invalid_variable()
    } else {
        p.cast_mut().cast()
    }
}
unsafe extern "win64" fn identity(this: Object) -> Object {
    this
}

unsafe fn raw(this: Var, ptr: *mut u8, offset: u32, count: u32, get: bool) -> HRESULT {
    let v = &*this;
    if offset > v.size
        || count > v.size - offset
        || checked_range(ptr, count as usize, get).is_err()
    {
        return E_INVALIDARG;
    }
    if count == 0 {
        return S_OK;
    }
    let mut storage = v.data.lock().unwrap();
    let source = storage.bytes.as_mut_ptr().add((v.offset + offset) as usize);
    if get {
        std::ptr::copy(source, ptr, count as usize);
    } else {
        std::ptr::copy(ptr, source, count as usize);
        storage.revision = storage.revision.wrapping_add(1);
    }
    S_OK
}

unsafe extern "win64" fn set_raw(this: Var, p: *mut u8, offset: u32, count: u32) -> HRESULT {
    raw(this, p, offset, count, false)
}
unsafe extern "win64" fn get_raw(this: Var, p: *mut u8, offset: u32, count: u32) -> HRESULT {
    raw(this, p, offset, count, true)
}
fn convert(value: u32, from: u32, to: u32) -> u32 {
    if from == to {
        return value;
    }
    let boolean = if value != 0 { u32::MAX } else { 0 };
    if to == 4 {
        return boolean;
    }
    let value = if from == 4 { boolean } else { value };
    match (from, to) {
        (1, _) => {
            let f = f32::from_bits(value);
            if (-2147483648.0..2147483648.0).contains(&f) {
                f as i32 as u32
            } else {
                i32::MIN as u32
            }
        }
        (_, 1) => (value as i32 as f32).to_bits(),
        _ => value,
    }
}
unsafe extern "win64" fn transfer<const BASE: u32, const GET: bool>(
    this: Var,
    values: *mut u32,
) -> HRESULT {
    let v = &*this;
    let Some(ty) = v.numeric else {
        return E_FAIL;
    };
    if checked_range(values, ty.columns as usize, GET).is_err() {
        return E_INVALIDARG;
    }
    let mut storage = v.data.lock().unwrap();
    for i in 0..ty.columns as usize {
        let word = storage
            .bytes
            .as_mut_ptr()
            .add(v.offset as usize + 4 * i)
            .cast::<u32>();
        if GET {
            values
                .add(i)
                .write_unaligned(convert(word.read_unaligned(), ty.base, BASE));
        } else {
            word.write_unaligned(convert(values.add(i).read_unaligned(), BASE, ty.base));
        }
    }
    if !GET {
        storage.revision = storage.revision.wrapping_add(1);
    }
    S_OK
}
// Array methods on non-array variables address a single value.
unsafe extern "win64" fn array<const BASE: u32, const GET: bool>(
    this: Var,
    values: *mut u32,
    _start: u32,
    count: u32,
) -> HRESULT {
    if count == 0 {
        S_OK
    } else {
        transfer::<BASE, GET>(this, values)
    }
}
unsafe extern "win64" fn set_float(this: Var, value: f32) -> HRESULT {
    transfer::<1, false>(this, &mut value.to_bits())
}
crate::win64_bridge!(fn set_float(Var,f32)->HRESULT);
unsafe extern "win64" fn set_int(this: Var, mut value: u32) -> HRESULT {
    transfer::<2, false>(this, &mut value)
}
unsafe extern "win64" fn set_bool(this: Var, mut value: u32) -> HRESULT {
    transfer::<4, false>(this, &mut value)
}

unsafe extern "win64" fn set_buffer(this: Var, p: Object) -> HRESULT {
    if !p.is_null() && (checked_method(p, 1).is_err() || checked_method(p, 2).is_err()) {
        return E_INVALIDARG;
    }
    let replacement = ComPtr::retain(p).map(Arc::new);
    let old = std::mem::replace(&mut (&*this).data.lock().unwrap().external, replacement);
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_buffer(this: Var, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let v = &*this;
    let (mut cached, pending, revision) = {
        let s = v.data.lock().unwrap();
        let cached = s.external.as_ref().or(s.native.as_ref()).cloned();
        let pending = (s.external.is_none() && s.uploaded != s.revision).then(|| s.bytes.clone());
        (cached, pending, s.revision)
    };
    if let Some(bytes) = pending {
        if bytes.is_empty() {
            return E_FAIL;
        }
        if let Some(resource) = &cached {
            let Ok(update) = checked_method(v.device, 34) else {
                return E_FAIL;
            };
            crate::call_guest8(
                update,
                v.device as u64,
                resource.as_usize() as u64,
                0,
                0,
                bytes.as_ptr() as u64,
                bytes.len() as u64,
                0,
                0,
            );
            v.data.lock().unwrap().uploaded = revision;
        } else {
            let Ok(create) = checked_method(v.device, 71) else {
                return E_FAIL;
            };
            let desc = D3D10_BUFFER_DESC {
                byte_width: v.size,
                bind_flags: 4,
                ..Default::default()
            };
            let init = D3D10_SUBRESOURCE_DATA {
                sys_mem: bytes.as_ptr().cast(),
                sys_mem_pitch: v.size,
                sys_mem_slice_pitch: 0,
            };
            let mut resource: Object = null_mut();
            let hr = crate::call_guest8(
                create,
                v.device as u64,
                &desc as *const _ as u64,
                &init as *const _ as u64,
                &mut resource as *mut _ as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return hr;
            }
            if checked_method(resource, 1).is_err() || checked_method(resource, 2).is_err() {
                return E_FAIL;
            }
            let Some(created) = ComPtr::from_raw(resource) else {
                return E_FAIL;
            };
            let created = Arc::new(created);
            let mut s = v.data.lock().unwrap();
            if s.native.is_none() {
                s.native = Some(Arc::clone(&created));
                s.uploaded = revision;
            }
            cached = s.native.clone();
        }
    }
    let Some(buffer) = cached else {
        return E_FAIL;
    };
    let returned = buffer.as_ref().clone();
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(returned.into_raw());
    S_OK
}

unsafe extern "win64" fn wrong_buffer(_this: Var, _out: Object) -> HRESULT {
    0x8876086cu32 as HRESULT
}

fn var_table(numeric: Option<Numeric>) -> *const usize {
    static BUFFER: OnceLock<[usize; 37]> = OnceLock::new();
    static SCALAR: OnceLock<[usize; 37]> = OnceLock::new();
    static VECTOR: OnceLock<[usize; 37]> = OnceLock::new();
    let (target, cast) = match numeric {
        None => (&BUFFER, 17),
        Some(n) if n.columns == 1 => (&SCALAR, 10),
        Some(_) => (&VECTOR, 11),
    };

    register_vtable_once(target, || {
        let mut slots = [no_variable as *const () as usize; 37];
        slots[0] = valid as *const () as usize;
        slots[1] = get_type as *const () as usize;
        slots[2] = describe_var as *const () as usize;
        slots[5] = var_index as *const () as usize;
        slots[6] = var_name as *const () as usize;
        slots[7] = var_semantic as *const () as usize;
        slots[9] = parent as *const () as usize;
        slots[cast] = identity as *const () as usize;
        slots[23] = set_raw as *const () as usize;
        slots[24] = get_raw as *const () as usize;
        match cast {
            17 => slots[25..29].copy_from_slice(&[
                set_buffer as *const () as usize,
                get_buffer as *const () as usize,
                wrong_buffer as *const () as usize,
                wrong_buffer as *const () as usize,
            ]),
            10 => slots[25..].copy_from_slice(&[
                crate::bridge_entry!(set_float) as usize,
                transfer::<1, true> as *const () as usize,
                array::<1, false> as *const () as usize,
                array::<1, true> as *const () as usize,
                set_int as *const () as usize,
                transfer::<2, true> as *const () as usize,
                array::<2, false> as *const () as usize,
                array::<2, true> as *const () as usize,
                set_bool as *const () as usize,
                transfer::<4, true> as *const () as usize,
                array::<4, false> as *const () as usize,
                array::<4, true> as *const () as usize,
            ]),
            _ => slots[25..].copy_from_slice(&[
                transfer::<4, false> as *const () as usize,
                transfer::<2, false> as *const () as usize,
                transfer::<1, false> as *const () as usize,
                transfer::<4, true> as *const () as usize,
                transfer::<2, true> as *const () as usize,
                transfer::<1, true> as *const () as usize,
                array::<4, false> as *const () as usize,
                array::<2, false> as *const () as usize,
                array::<1, false> as *const () as usize,
                array::<4, true> as *const () as usize,
                array::<2, true> as *const () as usize,
                array::<1, true> as *const () as usize,
            ]),
        }
        slots
    })
}
