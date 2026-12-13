// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/effect.c, include/d3dx9effect.h.
// Copyright 2010 Christian Costa, 2011 Rico Schüller.
//! D3DX9 effects and effect compiler. The shared implementation has three
//! distinct effect ABIs. SDK 26 adds DeleteParameterBlock before CloneEffect,
//! SDK 27 adds SetRawValue after CloneEffect. A compiler has a different
//! tail after the same ID3DXBaseEffect prefix. Keep the SDK-specific IIDs
//! coupled to their vtables.

mod binary;
mod exports;
mod handles;
mod model;
mod parameters;
mod runtime;
mod state;
mod syntax;

use self::{
    handles::Handles,
    model::{Initial, Program, Type},
    runtime::Runtime,
};
use super::{
    checked_method, checked_range,
    children::{Object, Out, Session},
    draw_state::DrawState,
    image::D3DXERR_INVALIDDATA,
    mesh_object::Interface,
    surface_load::{run, Hr, Name},
    D3DERR_INVALIDCALL as INVALID,
};
use crate::{
    com::{
        com_add_ref, com_release, guid, qi_helper, register_vtable_once, register_vtable_ptrs,
        ComObj, Guid,
    },
    d3d12::blob,
    types::{E_FAIL, E_POINTER, HRESULT, S_FALSE, S_OK},
};
pub use exports::*;
use std::{
    collections::HashMap,
    ffi::{c_void, CStr, CString},
    ptr::{null, null_mut},
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};

const POOL_IID: Guid = guid("9537ab04-3250-412e-8213-fcd2f8677933");
const COMPILER_IID: Guid = guid("51b8a949-1a31-47e6-bea0-4b30db53f1e0");
const EFFECT_25: Guid = guid("d165ccb1-62b0-4a33-b3fa-a92300305a11");
const EFFECT_26: Guid = guid("c7b17651-5420-490e-8a7f-923675a2d687");
const EFFECT_43: Guid = guid("f6ceb4b3-4e4c-40dd-b883-8d8de5ea0cd5");

type This = *mut ComObj<Fx>;
type Handle = *const u8;
type Slot = Arc<Mutex<Datum>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn read_string(p: *const u8) -> Hr<CString> {
    if p.is_null() {
        return Err(INVALID);
    }
    Name::Ansi(p).check().map_err(|_| INVALID)?;
    Ok(CStr::from_ptr(p.cast()).to_owned())
}

unsafe fn store<T>(p: *mut T, value: T) -> Hr<()> {
    checked_range(p, 1, true)?;
    p.write_unaligned(value);
    Ok(())
}

unsafe fn clear(p: Out) -> Hr<()> {
    if !p.is_null() {
        store(p, null_mut())?;
    }
    Ok(())
}

unsafe fn give(obj: Option<&Interface>, out: Out) -> Hr<()> {
    match obj {
        Some(obj) => obj.give(out),
        None => store(out, null_mut()),
    }
}

#[derive(Clone)]
enum Datum {
    Words(Vec<u32>),
    Text(Option<Arc<CString>>),
    Object(Option<Arc<Interface>>),
}

impl Datum {
    fn words(&self) -> Hr<&[u32]> {
        if let Self::Words(words) = self {
            Ok(words)
        } else {
            Err(INVALID)
        }
    }
    fn words_mut(&mut self) -> Hr<&mut [u32]> {
        if let Self::Words(words) = self {
            Ok(words)
        } else {
            Err(INVALID)
        }
    }
}

type Shared = Mutex<HashMap<(CString, Type), Weak<Mutex<Datum>>>>;
struct Pool {
    state: Arc<Shared>,
    address: usize,
}

// Foreign, stale, and wrong-interface pointers must never be cast to our
// private Rust structures. Look up only live COM identities that we issued.
fn pools() -> MutexGuard<'static, HashMap<usize, Weak<Shared>>> {
    static POOLS: OnceLock<Mutex<HashMap<usize, Weak<Shared>>>> = OnceLock::new();
    lock(POOLS.get_or_init(Default::default))
}
fn programs() -> MutexGuard<'static, HashMap<usize, Weak<Program>>> {
    static PROGRAMS: OnceLock<Mutex<HashMap<usize, Weak<Program>>>> = OnceLock::new();
    lock(PROGRAMS.get_or_init(Default::default))
}
impl Drop for Pool {
    fn drop(&mut self) {
        pools().remove(&self.address);
    }
}

unsafe extern "win64" fn pool_query(
    this: *mut ComObj<Pool>,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    if checked_range(iid, 1, false).is_err() || checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[POOL_IID])
}

pub unsafe extern "win64" fn D3DXCreateEffectPool(out: Out) -> HRESULT {
    static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
    run(|| {
        checked_range(out, 1, true)?;
        let table = register_vtable_once(&TABLE, || {
            [
                pool_query as *const () as usize,
                com_add_ref::<Pool> as *const () as usize,
                com_release::<Pool> as *const () as usize,
            ]
        });
        let object = ComObj::new(
            table,
            Pool {
                state: Arc::default(),
                address: 0,
            },
        );
        (*object).inner.address = object as usize;
        pools().insert(object as usize, Arc::downgrade(&(*object).inner.state));
        out.write_unaligned(object.cast());
        Ok(())
    })
}

#[derive(Default)]
struct Blocks {
    pending: Option<HashMap<usize, Datum>>,
    saved: HashMap<usize, Box<HashMap<usize, Datum>>>,
}

struct Fx {
    address: usize,
    sdk: u8,
    flags: u32,
    p: Arc<Program>,
    handles: Handles,
    device: Option<Interface>,
    pool: Option<Interface>,
    values: Vec<Slot>,
    shaders: HashMap<(usize, usize, usize), Interface>,
    state: Session<Runtime>,
    blocks: Mutex<Blocks>,
    literals: Mutex<Vec<bool>>,
    source: Vec<u8>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        programs().remove(&self.address);
    }
}

impl Fx {
    fn compiler(&self) -> bool {
        self.sdk == 0
    }
    fn iid(&self) -> Guid {
        match self.sdk {
            0 => COMPILER_IID,
            1..=25 => EFFECT_25,
            26 => EFFECT_26,
            _ => EFFECT_43,
        }
    }
    fn device(&self) -> Hr<&Interface> {
        self.device.as_ref().ok_or(INVALID)
    }
    fn value(&self, i: usize) -> Datum {
        lock(&self.values[i]).clone()
    }

    // Mutations made during BeginParameterBlock are recorded, not applied.
    // Defer dropping a replaced object until every lock has been released:
    // its guest Release may call back into the effect.
    fn change(&self, i: usize, f: impl FnOnce(&mut Datum) -> Hr<()>) -> Hr<()> {
        let mut blocks = lock(&self.blocks);
        let mut active = lock(&self.values[i]);
        let mut next = blocks
            .pending
            .as_ref()
            .and_then(|b| b.get(&i))
            .unwrap_or(&*active)
            .clone();
        f(&mut next)?;
        let old = if let Some(pending) = blocks.pending.as_mut() {
            pending.insert(i, next)
        } else {
            Some(std::mem::replace(&mut *active, next))
        };
        drop(active);
        drop(blocks);
        drop(old);
        Ok(())
    }

    unsafe fn create(
        sdk: u8,
        flags: u32,
        p: Arc<Program>,
        device: Object,
        pool: Object,
        source: Vec<u8>,
        original: Option<&Self>,
        out: Out,
    ) -> Hr<()> {
        let shared = if pool.is_null() {
            None
        } else {
            Some(
                pools()
                    .get(&(pool as usize))
                    .and_then(Weak::upgrade)
                    .ok_or(INVALID)?,
            )
        };
        let pool = if shared.is_some() {
            Some(Interface::retain(pool)?)
        } else {
            None
        };
        let mut shaders = HashMap::new();
        let device = if sdk == 0 {
            None
        } else {
            let device = Interface::retain(device)?;
            for (ti, t) in p.techniques.iter().enumerate() {
                for (pi, pass) in t.passes.iter().enumerate() {
                    for (si, a) in pass.states.iter().enumerate() {
                        if let model::Value::Shader(code) = &a.value {
                            let mut raw = null_mut();
                            let slot = if a.state.kind == 15 { 106 } else { 91 };
                            device
                                .request(slot, [code.as_ptr() as u64, &mut raw as *mut _ as u64])?;
                            shaders.insert((ti, pi, si), Interface::adopt(raw)?);
                        }
                    }
                }
            }
            Some(device)
        };
        let mut values = Vec::with_capacity(p.params.len());
        for (i, param) in p.params.iter().enumerate() {
            let slot = Arc::new(Mutex::new(if let Some(other) = original {
                other.value(i)
            } else {
                match &param.initial {
                    Initial::Words(w) => Datum::Words(w.clone()),
                    Initial::Text(t) => Datum::Text(Some(Arc::new(t.clone()))),
                    Initial::Null if param.ty.kind == 4 => Datum::Text(None),
                    Initial::Null => Datum::Object(None),
                }
            }));
            if let Some(shared) = shared.as_ref().filter(|_| param.flags & 1 != 0) {
                let mut entries = lock(shared);
                let key = (param.name.clone(), param.ty);
                if let Some(previous) = entries.get(&key).and_then(Weak::upgrade) {
                    values.push(previous);
                    continue;
                }
                entries.retain(|_, entry| entry.strong_count() != 0);
                entries.insert(key, Arc::downgrade(&slot));
            }
            values.push(slot);
        }
        let handles = Handles::new(&p, sdk == 0);
        let literals = Mutex::new(p.params.iter().map(|param| param.flags & 2 != 0).collect());
        let mut runtime = Runtime::default();
        if !p.techniques.is_empty() {
            runtime.technique = Some(0);
        }
        let value = Self {
            address: 0,
            sdk,
            flags,
            p,
            handles,
            values,
            device,
            pool,
            state: Session::new(runtime),
            shaders,
            blocks: Mutex::default(),
            source,
            literals,
        };
        checked_range(out, 1, true)?;
        let object = ComObj::new(table(sdk), value);
        (*object).inner.address = object as usize;
        if sdk != 0 {
            programs().insert(object as usize, Arc::downgrade(&(*object).inner.p));
        }
        out.write_unaligned(object.cast());
        Ok(())
    }
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    if checked_range(iid, 1, false).is_err() || checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[ComObj::inner(this).iid()])
}

fn table(sdk: u8) -> *const usize {
    static TABLES: [OnceLock<Box<[usize]>>; 4] = [const { OnceLock::new() }; 4];
    TABLES[match sdk {
        0 => 0,
        1..=25 => 1,
        26 => 2,
        _ => 3,
    }]
    .get_or_init(|| {
        let mut methods = vec![
            query as *const () as usize,
            com_add_ref::<Fx> as *const () as usize,
            com_release::<Fx> as *const () as usize,
        ];
        handles::append(&mut methods);
        parameters::append(&mut methods);
        if sdk == 0 {
            exports::compiler_methods(&mut methods);
        } else {
            runtime::append(&mut methods, sdk);
        }
        register_vtable_ptrs(&methods);
        methods.into_boxed_slice()
    })
    .as_ptr()
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::types::E_NOINTERFACE;
    use std::ptr::addr_of_mut;

    unsafe fn call(obj: Object, slot: usize, args: &[u64]) -> u64 {
        com_call_slot_raw(obj, slot, args).unwrap()
    }
    unsafe fn hr(obj: Object, slot: usize, args: &[u64]) -> HRESULT {
        call(obj, slot, args) as HRESULT
    }
    const SOURCE:&[u8]=b"#define TINT 4\nshared int Tint = TINT; float4 v[2]; technique Main { pass First { AlphaRef=<Tint>; } }\0";
    #[test]
    fn sdk_effect_identity_clone_and_unaligned_data() {
        unsafe {
            let mut device = TestDevice::new();
            let mut effect = null_mut();
            let mut pool = null_mut();
            assert_eq!(D3DXCreateEffectPool(null_mut()), INVALID);
            assert_eq!(D3DXCreateEffectPool(&mut pool), S_OK);
            assert_eq!(
                sdk25::D3DXCreateEffect(
                    device.ptr(),
                    SOURCE.as_ptr().cast(),
                    SOURCE.len() as u32,
                    null(),
                    null_mut(),
                    0,
                    pool,
                    &mut effect,
                    null_mut()
                ),
                S_OK
            );
            let mut same = null_mut();
            assert_eq!(com_call_qi(effect, &EFFECT_43, &mut same), E_NOINTERFACE);
            assert!(same.is_null());
            assert_eq!(com_call_qi(effect, &EFFECT_25, &mut same), S_OK);
            assert_eq!(com_call_release(same), 1);
            let mut copy: Object = null_mut();
            assert_eq!(
                hr(
                    effect,
                    76,
                    &[device.ptr() as u64, addr_of_mut!(copy) as u64]
                ),
                S_OK
            );
            assert_eq!(device.refs(), 3);

            let tint = c"Tint".as_ptr() as u64;
            assert_eq!(hr(copy, 26, &[tint, 13]), S_OK);
            let mut bytes = [0xa5u8; 6];
            let ptr = bytes.as_mut_ptr().add(1);
            assert_eq!(hr(effect, 27, &[tint, ptr as u64]), S_OK);
            assert_eq!(bytes, [0xa5, 13, 0, 0, 0, 0xa5]);
            assert_eq!(hr(effect, 21, &[tint, ptr as u64, 3]), INVALID);
            assert_eq!(bytes, [0xa5, 13, 0, 0, 0, 0xa5]);
            let v = call(effect, 9, &[0, c"v".as_ptr() as u64]);
            let second = call(effect, 11, &[v, 1]);
            assert_ne!(second, 0);
            assert_eq!(call(effect, 11, &[v, 2]), 0);
            assert_eq!(second, call(effect, 9, &[0, c"v[1]".as_ptr() as u64]));
            assert_eq!(hr(effect, 73, &[]), S_OK);
            assert_eq!(hr(effect, 26, &[tint, 37]), S_OK);
            let block = call(effect, 74, &[]);
            assert_ne!(block, 0);
            assert_eq!(hr(copy, 27, &[tint, ptr as u64]), S_OK);
            assert_eq!(bytes[1], 13);
            assert_eq!(hr(effect, 75, &[block]), S_OK);
            assert_eq!(hr(copy, 27, &[tint, ptr as u64]), S_OK);
            assert_eq!(bytes[1], 37);
            assert_eq!(com_call_release(copy), 0);
            assert_eq!(com_call_release(effect), 0);
            assert_eq!(com_call_release(pool), 0);
            assert_eq!(device.refs(), 1);
        }
    }

    #[test]
    fn compiler_binary_diagnostics_and_effect_reload() {
        unsafe {
            let mut device = TestDevice::new();
            let mut compiler = null_mut();
            let mut errors = null_mut();
            assert_eq!(
                D3DXCreateEffectCompiler(
                    c"technique {".as_ptr().cast(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    &mut compiler,
                    &mut errors
                ),
                E_FAIL
            );
            assert!(compiler.is_null());
            assert!(!errors.is_null());
            assert_eq!(com_call_release(errors), 0);
            assert_eq!(
                D3DXCreateEffectCompiler(
                    SOURCE.as_ptr(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    &mut compiler,
                    &mut errors
                ),
                S_OK
            );
            assert!(errors.is_null());
            let mut output: Object = null_mut();
            assert_eq!(hr(compiler, 59, &[0, addr_of_mut!(output) as u64, 0]), S_OK);
            let data = call(output, 3, &[]) as *const c_void;
            let n = call(output, 4, &[]) as u32;
            assert_eq!(data.cast::<u32>().read_unaligned(), binary::MAGIC);
            let mut effect = null_mut();
            assert_eq!(
                sdk43::D3DXCreateEffectEx(
                    device.ptr(),
                    data,
                    n,
                    null(),
                    null_mut(),
                    c"Tint".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut effect,
                    null_mut()
                ),
                INVALID
            );
            assert!(effect.is_null());
            assert_eq!(
                sdk43::D3DXCreateEffect(
                    device.ptr(),
                    data,
                    n,
                    null(),
                    null_mut(),
                    0x20000,
                    null_mut(),
                    &mut effect,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(com_call_release(output), 0);
            assert_eq!(com_call_release(compiler), 0);
            let mut value = 0u32;
            let tint = call(effect, 9, &[0, c"Tint".as_ptr() as u64]);
            assert_eq!(
                hr(
                    effect,
                    27,
                    &[c"Tint".as_ptr() as u64, addr_of_mut!(value) as u64]
                ),
                INVALID
            );
            assert_eq!(hr(effect, 27, &[tint, addr_of_mut!(value) as u64]), S_OK);
            assert_eq!(value, 4);
            assert_eq!(D3DXDisassembleEffect(effect, 0, &mut output), S_OK);
            let txt = CStr::from_ptr(call(output, 3, &[]) as *const i8)
                .to_str()
                .unwrap();
            assert!(txt.contains("technique Main") && txt.contains("AlphaRef = <Tint>"));
            assert_eq!(com_call_release(output), 0);
            assert_eq!(com_call_release(effect), 0);
            assert_eq!(device.refs(), 1);
        }
    }
}
