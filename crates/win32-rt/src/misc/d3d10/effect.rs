//! D3D10 effect interfaces for FX10 data and empty-pass techniques.
//! ABI, pool ownership and descriptors follow Wine 12 dlls/d3d10/effect.c,
//! copyright 2009 Henri Verbeet for CodeWeavers and 2009 Rico Schüller
//! (LGPL-2.1-or-later), and include/d3d10effect.idl.

use super::{IID_ID3D10Effect, IID_ID3D10EffectPool, D3D10_EFFECT_DESC, D3D10_STATE_BLOCK_MASK};
use crate::com::{
    com_add_ref, com_release, register_vtable_once, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::d3d12::blob;
use crate::misc::d3dcompiler_47::fx::Program;
use crate::misc::d3dx9_43::{checked_method, checked_range};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

mod variables;
use variables::{invalid_variable, Variable};

type Object = *mut c_void;
type This = *mut ComObj<Effect>;

fn writable<T>(p: *mut T) -> bool {
    checked_range(p, 1, true).is_ok()
}
unsafe fn write<T>(out: *mut T, value: T) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(value);
    S_OK
}
fn cstring(s: &str) -> CString {
    CString::new(s).expect("validated FX10 name")
}
fn text_ptr(s: &CString) -> LPCSTR {
    if s.is_empty() {
        std::ptr::null()
    } else {
        s.as_ptr().cast()
    }
}

unsafe fn identifier<'a>(ptr: LPCSTR) -> Option<&'a [u8]> {
    if ptr.is_null() {
        return None;
    }
    for n in 0..256 {
        let c = ptr.wrapping_add(n);
        if n == 0 || (c as usize & 4095) == 0 {
            checked_range(c, (4096 - (c as usize & 4095)).min(256 - n), false).ok()?;
        }
        if c.read() == 0 {
            return Some(std::slice::from_raw_parts(ptr, n));
        }
    }
    None
}

fn object<T>(value: &T) -> Object {
    std::ptr::from_ref(value).cast_mut().cast()
}

#[repr(C)]
struct Pool {
    table: *const usize,
    owner: This,
}

struct Effect {
    device: ComPtr,
    pool: Option<Pool>,
    parent: Option<ComPtr>,
    program: Program,
    buffers: Vec<Box<Variable>>,
    techniques: Vec<Technique>,
    optimized: AtomicBool,
}

fn live() -> &'static Mutex<HashMap<usize, usize>> {
    static MAP: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    MAP.get_or_init(Mutex::default)
}

impl Drop for Effect {
    fn drop(&mut self) {
        let mut active = live().lock().unwrap();
        let primary = std::ptr::from_ref(self) as usize - std::mem::offset_of!(ComObj<Self>, inner);
        active.remove(&primary);
        if let Some(pool) = &self.pool {
            active.remove(&(object(pool) as usize));
        }
    }
}

impl Effect {
    fn parent(&self) -> Option<&Self> {
        self.parent
            .as_ref()
            .map(|p| unsafe { ComObj::inner(p.as_ptr() as This) })
    }
    fn buffers(&self) -> impl Iterator<Item = &Variable> {
        self.buffers
            .iter()
            .chain(self.parent().into_iter().flat_map(|p| &p.buffers))
            .map(Box::as_ref)
    }
    fn variables(&self) -> impl Iterator<Item = &Variable> {
        self.buffers().flat_map(|b| b.members.iter())
    }
    fn variable_count(&self) -> u32 {
        self.buffers.iter().map(|b| b.members.len() as u32).sum()
    }
}

unsafe fn query(this: This, iid: *const Guid, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    if checked_range(iid, 1, false).is_err() {
        return E_INVALIDARG;
    }
    let id = iid.read_unaligned();
    let (expected, ptr) = match &ComObj::inner(this).pool {
        Some(pool) => (IID_ID3D10EffectPool, object(pool)),
        None => (IID_ID3D10Effect, this.cast()),
    };
    if id != expected && id != IID_IUnknown {
        out.write_unaligned(null_mut());
        return E_NOINTERFACE;
    }
    ComObj::add_ref(this);
    out.write_unaligned(ptr);
    S_OK
}

unsafe extern "win64" fn qi(this: This, iid: *const Guid, out: *mut Object) -> HRESULT {
    query(this, iid, out)
}
unsafe extern "win64" fn pool_qi(pool: *const Pool, iid: *const Guid, out: *mut Object) -> HRESULT {
    query((*pool).owner, iid, out)
}
unsafe extern "win64" fn pool_add(pool: *const Pool) -> u32 {
    ComObj::add_ref((*pool).owner)
}
unsafe extern "win64" fn pool_release(pool: *const Pool) -> u32 {
    ComObj::release((*pool).owner)
}
unsafe extern "win64" fn as_effect(pool: *const Pool) -> This {
    (*pool).owner
}
fn pool_table() -> *const usize {
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            pool_qi as *const () as usize,
            pool_add as *const () as usize,
            pool_release as *const () as usize,
            as_effect as *const () as usize,
        ]
    })
}
unsafe extern "win64" fn valid(ptr: Object) -> BOOL {
    i32::from(!ptr.is_null())
}
unsafe extern "win64" fn is_pool(this: This) -> BOOL {
    i32::from(ComObj::inner(this).pool.is_some())
}
unsafe extern "win64" fn get_device(this: This, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let device = ComObj::inner(this).device.clone();
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(device.into_raw());
    S_OK
}

unsafe extern "win64" fn describe(this: This, out: *mut D3D10_EFFECT_DESC) -> HRESULT {
    let e = ComObj::inner(this);
    write(
        out,
        D3D10_EFFECT_DESC {
            is_child_effect: i32::from(e.parent.is_some()),
            constant_buffers: e.buffers.len() as u32,
            shared_constant_buffers: e.parent().map_or(0, |p| p.buffers.len() as u32),
            global_variables: e.variable_count(),
            shared_global_variables: e.parent().map_or(0, Effect::variable_count),
            techniques: e.techniques.len() as u32,
        },
    )
}

unsafe extern "win64" fn buffer_index(this: This, index: u32) -> Object {
    ComObj::inner(this)
        .buffers()
        .nth(index as usize)
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn buffer_name(this: This, name: LPCSTR) -> Object {
    identifier(name)
        .and_then(|n| {
            ComObj::inner(this)
                .buffers()
                .find(|v| v.name.as_bytes() == n)
        })
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn variable_index(this: This, index: u32) -> Object {
    ComObj::inner(this)
        .variables()
        .nth(index as usize)
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn variable_name(this: This, name: LPCSTR) -> Object {
    identifier(name)
        .and_then(|n| {
            ComObj::inner(this)
                .variables()
                .find(|v| v.name.as_bytes() == n)
        })
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn variable_semantic(this: This, name: LPCSTR) -> Object {
    identifier(name)
        .and_then(|n| {
            ComObj::inner(this)
                .variables()
                .find(|v| !n.is_empty() && v.semantic.as_bytes().eq_ignore_ascii_case(n))
        })
        .map_or_else(invalid_variable, object)
}
unsafe extern "win64" fn technique_index(this: This, index: u32) -> Object {
    ComObj::inner(this)
        .techniques
        .get(index as usize)
        .map_or_else(invalid_technique, object)
}
unsafe extern "win64" fn technique_name(this: This, name: LPCSTR) -> Object {
    identifier(name)
        .and_then(|n| {
            ComObj::inner(this)
                .techniques
                .iter()
                .find(|v| v.name.as_bytes() == n)
        })
        .map_or_else(invalid_technique, object)
}

unsafe extern "win64" fn optimize(this: This) -> HRESULT {
    ComObj::inner(this).optimized.store(true, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn optimized(this: This) -> BOOL {
    i32::from(ComObj::inner(this).optimized.load(Ordering::Acquire))
}
fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            com_add_ref::<Effect> as *const () as usize,
            com_release::<Effect> as *const () as usize,
            valid as *const () as usize,
            is_pool as *const () as usize,
            get_device as *const () as usize,
            describe as *const () as usize,
            buffer_index as *const () as usize,
            buffer_name as *const () as usize,
            variable_index as *const () as usize,
            variable_name as *const () as usize,
            variable_semantic as *const () as usize,
            technique_index as *const () as usize,
            technique_name as *const () as usize,
            optimize as *const () as usize,
            optimized as *const () as usize,
        ]
    })
}

#[repr(C)]
struct Technique {
    vtbl: *const usize,
    name: CString,
    passes: Vec<Pass>,
}
#[repr(C)]
struct Pass {
    vtbl: *const usize,
    name: CString,
}
#[repr(C)]
struct TechniqueDesc {
    name: LPCSTR,
    passes: u32,
    annotations: u32,
}
#[repr(C)]
struct PassDesc {
    name: LPCSTR,
    annotations: u32,
    signature: *const u8,
    signature_size: usize,
    stencil_ref: u32,
    mask: u32,
    blend: [f32; 4],
}
#[repr(C)]
struct ShaderDesc {
    variable: Object,
    index: u32,
}
const _: () =
    assert!(std::mem::size_of::<TechniqueDesc>() == 16 && std::mem::size_of::<PassDesc>() == 56);

unsafe extern "win64" fn technique_desc(
    this: *const Technique,
    out: *mut TechniqueDesc,
) -> HRESULT {
    let t = &*this;
    write(
        out,
        TechniqueDesc {
            name: text_ptr(&t.name),
            passes: t.passes.len() as u32,
            annotations: 0,
        },
    )
}
unsafe extern "win64" fn pass_index(this: *const Technique, index: u32) -> Object {
    (&*this)
        .passes
        .get(index as usize)
        .map_or_else(invalid_pass, object)
}
unsafe extern "win64" fn pass_name(this: *const Technique, name: LPCSTR) -> Object {
    identifier(name)
        .and_then(|n| {
            (&*this)
                .passes
                .iter()
                .find(|v| !n.is_empty() && v.name.as_bytes() == n)
        })
        .map_or_else(invalid_pass, object)
}

unsafe extern "win64" fn pass_desc(this: *const Pass, out: *mut PassDesc) -> HRESULT {
    write(
        out,
        PassDesc {
            name: text_ptr(&(*this).name),
            annotations: 0,
            signature: std::ptr::null(),
            signature_size: 0,
            stencil_ref: 0,
            mask: 0,
            blend: [0.; 4],
        },
    )
}
unsafe extern "win64" fn shader_desc(_this: *const Pass, out: *mut ShaderDesc) -> HRESULT {
    write(
        out,
        ShaderDesc {
            variable: invalid_variable(),
            index: 0,
        },
    )
}
// An accepted pass has zero assignments. Applying it leaves every stage
// unchanged, and it contributes no additional bits to an accumulated mask.
unsafe extern "win64" fn apply(_this: *const Pass, flags: u32) -> HRESULT {
    if flags != 0 {
        E_INVALIDARG
    } else {
        S_OK
    }
}
unsafe extern "win64" fn mask(_this: Object, out: *mut D3D10_STATE_BLOCK_MASK) -> HRESULT {
    if writable(out) {
        S_OK
    } else {
        E_INVALIDARG
    }
}
unsafe extern "win64" fn invalid(_this: Object) -> BOOL {
    FALSE
}
unsafe extern "win64" fn fail(_this: Object) -> HRESULT {
    E_FAIL
}
unsafe extern "win64" fn no_variable(_this: Object) -> Object {
    invalid_variable()
}
unsafe extern "win64" fn no_pass(_this: Object) -> Object {
    invalid_pass()
}

fn invalid_technique() -> Object {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    static TOKEN: OnceLock<usize> = OnceLock::new();
    object(TOKEN.get_or_init(|| {
        register_vtable_once(&TABLE, || {
            [
                invalid as *const () as usize,
                fail as *const () as usize,
                no_variable as *const () as usize,
                no_variable as *const () as usize,
                no_pass as *const () as usize,
                no_pass as *const () as usize,
                fail as *const () as usize,
            ]
        }) as usize
    }))
}

fn invalid_pass() -> Object {
    static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
    static TOKEN: OnceLock<usize> = OnceLock::new();
    object(TOKEN.get_or_init(|| {
        register_vtable_once(&TABLE, || {
            let mut table = [fail as *const () as usize; 9];
            table[0] = invalid as *const () as usize;
            table[5] = no_variable as *const () as usize;
            table[6] = no_variable as *const () as usize;
            table
        }) as usize
    }))
}
fn techniques(p: &Program) -> Vec<Technique> {
    static TECHNIQUE: OnceLock<[usize; 7]> = OnceLock::new();
    static PASS: OnceLock<[usize; 9]> = OnceLock::new();
    let technique = register_vtable_once(&TECHNIQUE, || {
        [
            valid as *const () as usize,
            technique_desc as *const () as usize,
            no_variable as *const () as usize,
            no_variable as *const () as usize,
            pass_index as *const () as usize,
            pass_name as *const () as usize,
            mask as *const () as usize,
        ]
    });
    let pass = register_vtable_once(&PASS, || {
        [
            valid as *const () as usize,
            pass_desc as *const () as usize,
            shader_desc as *const () as usize,
            shader_desc as *const () as usize,
            shader_desc as *const () as usize,
            no_variable as *const () as usize,
            no_variable as *const () as usize,
            apply as *const () as usize,
            mask as *const () as usize,
        ]
    });
    p.techniques
        .iter()
        .map(|t| Technique {
            vtbl: technique,
            name: cstring(&t.name),
            passes: t
                .passes
                .iter()
                .map(|name| Pass {
                    vtbl: pass,
                    name: cstring(name),
                })
                .collect(),
        })
        .collect()
}

pub(super) unsafe fn create(
    data: *const c_void,
    size: usize,
    flags: u32,
    device: Object,
    parent: Object,
    pool: bool,
    out: *mut Object,
) -> HRESULT {
    if !writable(out)
        || size == 0
        || size > 256 << 20
        || checked_range(data.cast::<u8>(), size, false).is_err()
        || checked_method(device, 1).is_err()
        || checked_method(device, 2).is_err()
    {
        return E_INVALIDARG;
    }
    if !pool && ((flags & 1 != 0) == parent.is_null()) {
        return E_INVALIDARG;
    }
    let parent = if parent.is_null() {
        None
    } else {
        let Some(address) = live().lock().unwrap().get(&(parent as usize)).copied() else {
            return E_INVALIDARG;
        };
        if address == parent as usize {
            return E_INVALIDARG;
        }
        ComPtr::retain(address as Object)
    };
    let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size);
    let program = match Program::decode(bytes) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("D3D10 effect creation failed: {e}");
            return E_FAIL;
        }
    };
    let Some(device) = ComPtr::retain(device) else {
        return E_INVALIDARG;
    };
    let buffers = program
        .buffers
        .iter()
        .map(|b| Variable::buffer(b, pool, device.as_ptr()))
        .collect();
    let techniques = techniques(&program);
    if !writable(out) {
        return E_INVALIDARG;
    }

    let effect = ComObj::new(
        table(),
        Effect {
            device,
            pool: None,
            parent,
            program,
            buffers,
            techniques,
            optimized: AtomicBool::new(false),
        },
    );
    let ptr = if pool {
        let side = (*effect).inner.pool.insert(Pool {
            table: pool_table(),
            owner: effect,
        });
        object(side)
    } else {
        effect.cast()
    };
    {
        let mut registry = live().lock().unwrap();
        registry.insert(effect as usize, effect as usize);
        registry.insert(ptr as usize, effect as usize);
    }
    out.write_unaligned(ptr);
    S_OK
}

pub(super) unsafe fn disassemble(effect: Object, color: BOOL, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let result = {
        let registry = live().lock().unwrap();
        if registry.get(&(effect as usize)).copied() != Some(effect as usize) {
            return E_INVALIDARG;
        }
        ComObj::inner(effect as This)
            .program
            .disassemble(color != 0)
    };
    let mut bytes = result.into_bytes();
    bytes.push(0);
    out.write_unaligned(blob::new(bytes));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::d3dcompiler_47::fx::compile;

    #[test]
    fn effect_reflection_buffer_sharing_and_borrowed_views() {
        unsafe {
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let vtbl = register_vtable_once(&TABLE, || {
                [
                    fail as *const () as usize,
                    com_add_ref::<()> as *const () as usize,
                    com_release::<()> as *const () as usize,
                ]
            });
            let device = ComObj::new(vtbl, ()).cast();
            let data = compile(
                "cbuffer Scene : register(b2) { float weight : COLOR0 = 2.5; }",
                "fx_4_0",
                0,
                false,
            )
            .unwrap();
            let mut pool = null_mut();
            let mut child = 0x1234 as Object;
            let ptr = data.as_ptr().cast();
            assert_eq!(
                create(ptr, 4, 0, device, null_mut(), false, &mut child),
                E_FAIL
            );
            assert_eq!(child as usize, 0x1234);
            assert_eq!(
                create(ptr, data.len(), 0, device, null_mut(), true, &mut pool),
                S_OK
            );
            let pool_effect = as_effect(pool.cast());
            assert_eq!(is_pool(pool_effect), TRUE);
            assert_eq!(
                create(ptr, data.len(), 0, device, pool, false, &mut child),
                E_INVALIDARG
            );
            assert_eq!(child as usize, 0x1234);
            let data = compile("technique10 Main { pass Draw {} }", "fx_4_0", 1, false).unwrap();
            assert_eq!(
                create(
                    data.as_ptr().cast(),
                    data.len(),
                    1,
                    device,
                    pool,
                    false,
                    &mut child
                ),
                S_OK
            );
            assert_eq!(com_call_release(pool), 1);
            let this = child as This;
            let mut desc = [0x5au8; 26];
            let output = desc.as_mut_ptr().add(1).cast::<D3D10_EFFECT_DESC>();
            assert_eq!(describe(this, output), S_OK);
            let info = output.read_unaligned();
            assert_eq!(
                (
                    info.shared_constant_buffers,
                    info.shared_global_variables,
                    info.techniques
                ),
                (1, 1, 1)
            );
            assert_eq!((desc[0], desc[25]), (0x5a, 0x5a));
            let v = variable_semantic(this, c"color0".as_ptr().cast());
            assert_eq!(v, variable_name(pool_effect, c"weight".as_ptr().cast()));
            let mut val = [0x41u8; 6];
            assert_eq!(
                com_call_slot(v, 24, val.as_mut_ptr().add(1) as u64, 0, 4),
                S_OK
            );
            assert_eq!(&val[1..5], &2.5f32.to_le_bytes());
            assert_eq!(com_call_slot(v, 29, 3, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(v, 24, val.as_mut_ptr().add(1) as u64, 1, 4),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(v, 26, val.as_mut_ptr().add(1) as u64, 0, 0),
                S_OK
            );
            assert_eq!(&val[1..5], &3f32.to_le_bytes());
            assert_eq!((val[0], val[5]), (0x41, 0x41));

            let t = technique_name(this, c"Main".as_ptr().cast());
            assert_eq!(technique_index(this, 0), t);
            let p = pass_name(t.cast(), c"Draw".as_ptr().cast());
            assert_eq!(pass_index(t.cast(), 0), p);
            assert_eq!(com_call_slot(p, 7, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(pass_index(t.cast(), 1), 0, 0, 0, 0), FALSE);
            assert_eq!(com_call_release(child), 0);
            assert_eq!(com_call_release(device), 0);
            let mut sentinel = 0x1234 as Object;
            assert_eq!(disassemble(child, 0, &mut sentinel), E_INVALIDARG);
            assert_eq!(sentinel as usize, 0x1234);
        }
    }
}
