//! Technique sequencing, state-manager dispatch and parameter blocks.
//! Slots are from IDirect3DDevice9 and ID3DXEffectStateManager in Wine 12
//! include/d3d9.h and d3dx9effect.h. The latter is by Christian Costa,
//! LGPL-2.1-or-later.

use super::*;
use model::{convert, Assignment, Value};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Runtime {
    pub technique: Option<usize>,
    pub ranges: HashMap<usize, std::ops::Range<u32>>,
    pass: Option<usize>,
    saved: Option<DrawState>,
    captured: HashSet<(u32, u32)>,
    manager: Option<Interface>,
    lost: bool,
}

impl Runtime {
    unsafe fn apply(&mut self, fx: &Fx, pass: usize, commit: bool) -> Hr<()> {
        let ti = self.technique.ok_or(INVALID)?;
        let pass_data = fx.p.techniques[ti].passes.get(pass).ok_or(INVALID)?;
        let dev = fx.device()?;
        for (si, a) in pass_data.states.iter().enumerate() {
            if commit && !matches!(a.value, Value::Parameter(_)) {
                continue;
            }
            let mut owner = None;
            let value = match &a.value {
                Value::Constant(word) => *word as u64,
                Value::Parameter(id) => {
                    if self.ranges.get(id).is_some_and(|range| !range.contains(&0)) {
                        continue;
                    }
                    match fx.value(*id) {
                        Datum::Words(words) => {
                            convert(words[0], fx.p.params[*id].ty.kind, a.state.kind) as u64
                        }
                        Datum::Object(ptr) => {
                            owner = ptr;
                            owner.as_ref().map_or(0, |obj| obj.ptr() as u64)
                        }
                        Datum::Text(_) => return Err(INVALID),
                    }
                }
                Value::Shader(_) => fx.shaders.get(&(ti, pass, si)).ok_or(INVALID)?.ptr() as u64,
            };
            self.set(dev, a, value)?;
            drop(owner);
        }
        Ok(())
    }

    unsafe fn set(&mut self, device: &Interface, a: &Assignment, value: u64) -> Hr<()> {
        let target = self.manager.as_ref().unwrap_or(device);
        let managed = self.manager.is_some();
        let key = a.state.key as u64;
        let index = a.index as u64;
        let op = a.state.op;
        // Save each touched key only once, even if CommitChanges is used
        // inside a per-object draw loop.
        if !managed && self.captured.insert((op, a.index)) {
            let snapshot = self.saved.as_mut().ok_or(INVALID)?;
            let settings = &[(a.state.key, value as u32)];
            match op {
                0..=102 => return snapshot.render(device, settings),
                103..=120 => return snapshot.stage(device, 67, a.index, settings),
                165..=177 => return snapshot.stage(device, 69, a.index, settings),
                _ => (),
            }
        }
        let slot = |dev, manager| if managed { manager } else { dev };
        match op {
            0..=102 => target.request(slot(57, 7), [key, value]),
            103..=120 => target.request(slot(67, 9), [index, key, value]),
            122 => target.request(slot(89, 12), [value]),
            146 => target.request(slot(92, 13), [value]),
            147 => target.request(slot(107, 17), [value]),
            164 => target.request(slot(65, 8), [index, value]),
            165..=177 => target.request(slot(69, 10), [index, key, value]),
            _ => Err(INVALID),
        }
    }
}

unsafe extern "win64" fn pool(this: This, out: Out) -> HRESULT {
    run(|| give(ComObj::inner(this).pool.as_ref(), out))
}
unsafe extern "win64" fn select(this: This, h: Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let ti = fx.technique(h)?;
        fx.state.edit(|s| {
            if s.saved.is_some() {
                return Err(INVALID);
            }
            s.technique = Some(ti);
            Ok(())
        })
    })
}
unsafe extern "win64" fn current(this: This) -> Handle {
    let fx = ComObj::inner(this);
    fx.state
        .edit(|s| Ok(s.technique.map_or(null(), |ti| fx.handles.technique(ti))))
        .unwrap_or(null())
}

fn valid(fx: &Fx, ti: usize) -> Hr<()> {
    let t = fx.p.techniques.get(ti).ok_or(INVALID)?;
    for (pi, p) in t.passes.iter().enumerate() {
        for (si, s) in p.states.iter().enumerate() {
            if matches!(s.value, Value::Shader(_)) && !fx.shaders.contains_key(&(ti, pi, si)) {
                return Err(E_FAIL);
            }
            s.check(&fx.p).map_err(|_| E_FAIL)?;
        }
    }
    Ok(())
}

unsafe extern "win64" fn validate(this: This, h: Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| valid(fx, fx.technique(h)?))
}
unsafe extern "win64" fn next(this: This, h: Handle, out: *mut Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        checked_range(out, 1, true)?;
        let start = if h.is_null() { 0 } else { fx.technique(h)? + 1 };
        for ti in start..fx.p.techniques.len() {
            if valid(fx, ti).is_ok() {
                return store(out, fx.handles.technique(ti));
            }
        }
        out.write_unaligned(null());
        Err(S_FALSE)
    })
}
unsafe extern "win64" fn used(this: This, param: Handle, tech: Handle) -> i32 {
    let fx = ComObj::inner(this);
    let (Ok(sel), Ok(ti)) = (fx.parameter(param), fx.technique(tech)) else {
        return 0;
    };
    i32::from(
        fx.p.techniques[ti]
            .passes
            .iter()
            .flat_map(|p| &p.states)
            .any(|a| matches!(a.value,Value::Parameter(id) if id==sel.id)),
    )
}
unsafe extern "win64" fn begin(this: This, passes: *mut u32, flags: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        fx.state.edit(|s| {
            if s.saved.is_some() || s.lost {
                return Err(INVALID);
            }
            let ti = s.technique.ok_or(INVALID)?;
            if !passes.is_null() {
                checked_range(passes, 1, true)?
            }
            let save = flags & 1 == 0;
            let state = DrawState::begin(fx.device()?, save, |_| Ok(()))?;
            if !passes.is_null() {
                store(passes, fx.p.techniques[ti].passes.len() as u32)?;
            }
            s.saved = Some(state);
            s.captured.clear();
            Ok(())
        })
    })
}
unsafe extern "win64" fn begin_pass(this: This, index: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        fx.state.edit(|s| {
            if s.saved.is_none() || s.pass.is_some() {
                return Err(INVALID);
            }
            s.apply(fx, index as usize, false)?;
            s.pass = Some(index as usize);
            Ok(())
        })
    })
}
unsafe extern "win64" fn commit(this: This) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        fx.state.edit(|s| {
            if let Some(pass) = s.pass {
                s.apply(fx, pass, true)?;
            }
            Ok(())
        })
    })
}
unsafe extern "win64" fn end_pass(this: This) -> HRESULT {
    run(|| {
        ComObj::inner(this)
            .state
            .edit(|s| s.pass.take().map(|_| ()).ok_or(INVALID))
    })
}

unsafe fn finish(fx: &Fx, s: &mut Runtime) -> Hr<()> {
    s.pass = None;
    s.captured.clear();
    if let Some(saved) = s.saved.take() {
        saved.restore(fx.device()?)?;
    }
    Ok(())
}

unsafe extern "win64" fn end(this: This) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| fx.state.edit(|s| finish(fx, s)))
}
unsafe extern "win64" fn get_device(this: This, out: Out) -> HRESULT {
    run(|| ComObj::inner(this).device()?.give(out))
}
unsafe extern "win64" fn lost(this: This) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        fx.state.edit(|s| {
            finish(fx, s)?;
            s.lost = true;
            Ok(())
        })
    })
}
unsafe extern "win64" fn reset(this: This) -> HRESULT {
    run(|| {
        ComObj::inner(this).state.edit(|s| {
            s.lost = false;
            Ok(())
        })
    })
}

unsafe extern "win64" fn set_manager(this: This, manager: Object) -> HRESULT {
    run(|| {
        ComObj::inner(this).state.edit(|s| {
            s.manager = if manager.is_null() {
                None
            } else {
                Some(Interface::retain(manager)?)
            };
            Ok(())
        })
    })
}
unsafe extern "win64" fn get_manager(this: This, out: Out) -> HRESULT {
    run(|| {
        ComObj::inner(this)
            .state
            .edit(|s| give(s.manager.as_ref(), out))
    })
}
unsafe extern "win64" fn begin_block(this: This) -> HRESULT {
    let mut blocks = lock(&ComObj::inner(this).blocks);
    if blocks.pending.is_some() {
        return INVALID;
    }
    blocks.pending = Some(HashMap::new());
    S_OK
}
unsafe extern "win64" fn end_block(this: This) -> Handle {
    let mut blocks = lock(&ComObj::inner(this).blocks);
    let Some(pending) = blocks.pending.take() else {
        return null();
    };
    let block = Box::new(pending);
    let key = (&*block as *const HashMap<usize, Datum>) as usize;
    blocks.saved.insert(key, block);
    key as Handle
}
unsafe extern "win64" fn apply_block(this: This, handle: Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let changes = lock(&fx.blocks)
            .saved
            .get(&(handle as usize))
            .cloned()
            .ok_or(INVALID)?;
        for (id, value) in *changes {
            fx.change(id, |d| {
                *d = value;
                Ok(())
            })?;
        }
        Ok(())
    })
}

unsafe extern "win64" fn delete_block(this: This, handle: Handle) -> HRESULT {
    let old = lock(&ComObj::inner(this).blocks)
        .saved
        .remove(&(handle as usize));
    if old.is_some() {
        S_OK
    } else {
        INVALID
    }
}

unsafe extern "win64" fn clone_effect(this: This, device: Object, out: Out) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        store(out, null_mut())?;
        if fx.flags & 0x800 != 0 {
            return Err(E_FAIL);
        }
        if device.is_null() {
            return Err(INVALID);
        }
        Fx::create(
            fx.sdk,
            fx.flags,
            fx.p.clone(),
            device,
            fx.pool.as_ref().map_or(null_mut(), Interface::ptr),
            Vec::new(),
            Some(fx),
            out,
        )
    })
}

pub(super) fn append(table: &mut Vec<usize>, sdk: u8) {
    table.extend([
        pool as *const () as usize,
        select as *const () as usize,
        current as *const () as usize,
        validate as *const () as usize,
        next as *const () as usize,
        used as *const () as usize,
        begin as *const () as usize,
        begin_pass as *const () as usize,
        commit as *const () as usize,
        end_pass as *const () as usize,
        end as *const () as usize,
        get_device as *const () as usize,
        lost as *const () as usize,
        reset as *const () as usize,
        set_manager as *const () as usize,
        get_manager as *const () as usize,
        begin_block as *const () as usize,
        end_block as *const () as usize,
        apply_block as *const () as usize,
    ]);
    if sdk >= 26 {
        table.push(delete_block as *const () as usize);
    }
    table.push(clone_effect as *const () as usize);
    if sdk >= 27 {
        table.push(parameters::set_raw as *const () as usize);
    }
}
