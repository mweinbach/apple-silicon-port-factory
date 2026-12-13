// VC11 and VC12 _Tss_* have a per-DLL table of 1000 keys. The
// _Thrd_create trampoline drains the thread's values before broadcasting
// deferred condition variables. _Thrd_exit also drains, while the lower
// level _Thrd_start just calls the supplied entry point.
//
// The indices, pass count, order and wrapper distinction follow the
// corresponding x64 CRT exports. Generation tags prevent a value left on
// a different thread from reaching a new key's destructor after deletion.

use super::super::ThrdT;
use crate::thread::defer_lock;
use std::{cell::RefCell, ffi::c_void, sync::Mutex};

const CAPACITY: usize = 1000;
const ERROR: i32 = 4;

#[derive(Clone, Copy)]
struct Key {
    active: bool,
    generation: usize,
    destructor: usize,
}
struct Registry {
    scheduled: bool,
    keys: [Key; CAPACITY],
}

static REGISTRY: [Mutex<Registry>; 2] = [const {
    Mutex::new(Registry {
        scheduled: false,
        keys: [Key {
            active: false,
            generation: 0,
            destructor: 0,
        }; CAPACITY],
    })
}; 2];

#[derive(Default, Clone, Copy)]
struct Value {
    generation: usize,
    address: usize,
}

thread_local! {
    static VALUES: [RefCell<Vec<Value>>; 2] = const { [const { RefCell::new(Vec::new()) }; 2] };
}

const fn index(v: u16) -> usize {
    match v {
        110 => 0,
        120 => 1,
        _ => unreachable!(),
    }
}

pub(in crate::misc) unsafe extern "win64" fn create<const V: u16>(
    out: *mut i32,
    destructor: usize,
) -> i32 {
    if out.is_null() {
        return ERROR;
    }
    let mut registry = defer_lock(&REGISTRY[index(V)]);
    if !registry.scheduled {
        let ptr = cleanup::<V> as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        if crate::ucrt::runtime::_crt_atexit(ptr) != 0 {
            return ERROR;
        }
        registry.scheduled = true;
    }
    let Some(id) = registry.keys.iter().position(|k| !k.active) else {
        return ERROR;
    };
    let key = &mut registry.keys[id];
    key.generation = key.generation.wrapping_add(1);
    key.destructor = destructor;
    key.active = true;
    out.write_unaligned(id as i32);
    0
}

pub(in crate::misc) unsafe extern "win64" fn delete<const V: u16>(id: i32) -> i32 {
    let mut registry = defer_lock(&REGISTRY[index(V)]);
    let Some(key) = registry.keys.get_mut(id as usize) else {
        return ERROR;
    };
    key.active = false;
    key.destructor = 0;
    0
}

fn key<const V: u16>(id: usize) -> Option<Key> {
    defer_lock(&REGISTRY[index(V)])
        .keys
        .get(id)
        .copied()
        .filter(|k| k.active)
}

pub(in crate::misc) unsafe extern "win64" fn get<const V: u16>(id: i32) -> usize {
    let Some(key) = key::<V>(id as usize) else {
        return 0;
    };
    VALUES.with(|storage| {
        storage[index(V)]
            .borrow()
            .get(id as usize)
            .filter(|value| value.generation == key.generation)
            .map_or(0, |value| value.address)
    })
}

pub(in crate::misc) unsafe extern "win64" fn set<const V: u16>(id: i32, address: usize) -> i32 {
    let Some(key) = key::<V>(id as usize) else {
        return ERROR;
    };
    VALUES.with(|storage| {
        let mut values = storage[index(V)].borrow_mut();
        if values.is_empty() {
            if values.try_reserve_exact(CAPACITY).is_err() {
                return ERROR;
            }
            values.resize(CAPACITY, Value::default());
        }
        values[id as usize] = Value {
            generation: key.generation,
            address,
        };
        0
    })
}

unsafe fn drain<const V: u16>() {
    VALUES.with(|storage| {
        let values = &storage[index(V)];
        for _ in 0..4 {
            let mut called = false;
            // The destructor may read, repopulate or delete any key. Recheck
            // each entry on use and hold no borrow or lock during callbacks.
            let count = values.borrow().len();
            for id in 0..count {
                let value = values.borrow()[id];
                if value.address == 0 {
                    continue;
                }
                let Some(key) = key::<V>(id) else { continue };
                if key.generation != value.generation || key.destructor == 0 {
                    continue;
                }
                values.borrow_mut()[id] = Value::default();
                crate::call_guest8(key.destructor, value.address as u64, 0, 0, 0, 0, 0, 0, 0);
                called = true;
            }
            if !called {
                break;
            }
        }
        *values.borrow_mut() = Vec::new();
    });
}

unsafe extern "win64" fn cleanup<const V: u16>() {
    drain::<V>();
    let mut registry = defer_lock(&REGISTRY[index(V)]);
    registry.scheduled = false;
    for key in &mut registry.keys {
        key.active = false;
        key.destructor = 0;
    }
}

pub(in crate::misc) unsafe extern "win64" fn thread_exit<const V: u16>(code: i32) -> ! {
    drain::<V>();
    crate::ucrt::runtime::_endthreadex(code as u32)
}

struct Job {
    entry: usize,
    arg: usize,
}

unsafe extern "win64" fn run<const V: u16>(arg: *mut c_void) -> u32 {
    // Release the launch allocation before entering guest code, including
    // when the guest calls _Thrd_exit and never returns to this wrapper.
    let Job { entry, arg } = *Box::from_raw(arg.cast::<Job>());
    let result = crate::call_guest8(entry, arg as u64, 0, 0, 0, 0, 0, 0, 0);
    drain::<V>();
    super::threading::cnd_do_broadcast::<V>();
    result as u32
}

pub(in crate::misc) unsafe extern "win64" fn thread_create<const V: u16>(
    thread: *mut ThrdT,
    entry: usize,
    arg: usize,
) -> i32 {
    if thread.is_null() || entry == 0 {
        return ERROR;
    }
    let proc = run::<V> as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    let job = Box::into_raw(Box::new(Job { entry, arg }));
    let status = super::msvcp_win::mpw_thrd_start(thread, proc as *mut c_void, job.cast());
    if status != 0 {
        drop(Box::from_raw(job));
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_versioned_thread_local_bounded_and_deleted_without_destructors() {
        unsafe {
            let mut guarded = [0xa5u8; 6];
            let key = guarded.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(create::<110>(std::ptr::null_mut(), 0), ERROR);
            for id in 0..CAPACITY as i32 {
                assert_eq!(create::<110>(key, 0), 0);
                assert_eq!(key.read_unaligned(), id);
            }
            assert_eq!(create::<110>(key, 0), ERROR);
            assert_eq!(key.read_unaligned(), 999);
            assert_eq!((guarded[0], guarded[5]), (0xa5, 0xa5));
            assert_eq!(create::<120>(key, 0), 0);
            assert_eq!(key.read_unaligned(), 0);
            assert_eq!(set::<110>(0, 42), 0);
            assert_eq!(get::<120>(0), 0);
            assert_eq!(set::<120>(0, 13), 0);
            assert_eq!(get::<110>(0), 42);
            std::thread::spawn(|| {
                assert_eq!(get::<110>(0), 0);
                assert_eq!(set::<110>(0, 27), 0);
                assert_eq!(get::<110>(0), 27);
            })
            .join()
            .unwrap();
            assert_eq!(get::<110>(0), 42);
            assert_eq!(delete::<110>(0), 0);
            assert_eq!(create::<110>(key, 0), 0);
            assert_eq!(key.read_unaligned(), 0);
            assert_eq!(get::<110>(0), 0);
            for id in [-1, 1000, i32::MAX] {
                assert_eq!(get::<110>(id), 0);
                assert_eq!(set::<110>(id, 2), ERROR);
                assert_eq!(delete::<110>(id), ERROR);
            }
            for id in 0..CAPACITY as i32 {
                assert_eq!(delete::<110>(id), 0);
            }
            assert_eq!(delete::<120>(0), 0);
        }
    }
}
