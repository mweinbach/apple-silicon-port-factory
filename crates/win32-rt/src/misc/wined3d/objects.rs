//! Opaque WineD3D object pointers. The registry distinguishes an API reference
//! (visible in incref/decref) from a temporary pin while an API call is in flight.
//! No guest-supplied object pointer is dereferenced as a Rust object.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

struct Entry {
    refs: u32,
    data: Arc<dyn Any + Send + Sync>,
}

static OBJECTS: LazyLock<Mutex<HashMap<usize, Entry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn create<T: Send + 'static>(value: T) -> usize {
    let data = Arc::new(Mutex::new(value));
    let id = Arc::as_ptr(&data) as usize;
    OBJECTS.lock().unwrap().insert(id, Entry { refs: 1, data });
    id
}

pub(super) fn is<T: Send + 'static>(id: usize) -> bool {
    OBJECTS
        .lock()
        .unwrap()
        .get(&id)
        .is_some_and(|e| e.data.is::<Mutex<T>>())
}

pub(super) fn access<T: Send + 'static, R>(id: usize, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let data = OBJECTS.lock().unwrap().get(&id)?.data.clone();
    let object = data.downcast_ref::<Mutex<T>>()?;
    let _defer = Defer::new();
    let mut guard = object.lock().unwrap();
    Some(f(&mut guard))
}

pub(super) fn instances<T: Send + 'static>() -> Vec<usize> {
    OBJECTS
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(&key, entry)| entry.data.is::<Mutex<T>>().then_some(key))
        .collect()
}

pub(super) fn retain<T: Send + 'static>(id: usize) -> u32 {
    increment(id, |e| e.data.is::<Mutex<T>>())
}

fn increment(id: usize, check: impl FnOnce(&Entry) -> bool) -> u32 {
    let mut map = OBJECTS.lock().unwrap();
    let Some(e) = map.get_mut(&id) else { return 0 };
    if !check(e) || e.refs == u32::MAX {
        return 0;
    }
    e.refs += 1;
    e.refs
}

pub(super) fn release<T: Send + 'static>(id: usize) -> u32 {
    decrement(id, |e| e.data.is::<Mutex<T>>())
}

fn decrement(id: usize, check: impl FnOnce(&Entry) -> bool) -> u32 {
    let mut map = OBJECTS.lock().unwrap();
    let Some(e) = map.get_mut(&id) else { return 0 };
    if !check(e) {
        return 0;
    }
    e.refs -= 1;
    if e.refs != 0 {
        return e.refs;
    }
    let retired = map.remove(&id);
    drop(map);
    drop(retired);
    0
}

/// A counted reference held by another object, e.g. a bound view.
#[derive(Debug)]
pub(super) struct Owned(usize);
impl Owned {
    // Keep the field private. Capturing its numeric value alone in a deferred
    // closure would release the reference as soon as recording returns.
    pub(super) fn key(&self) -> usize {
        self.0
    }
    /// Transfer the initial API reference returned by an object creator.
    pub(super) fn adopt<T: Send + 'static>(key: usize) -> Option<Self> {
        is::<T>(key).then(|| Self(key))
    }
    pub(super) fn into_key(self) -> usize {
        let key = self.key();
        std::mem::forget(self);
        key
    }
    pub(super) fn new<T: Send + 'static>(value: T) -> Self {
        Self(create(value))
    }
    pub(super) fn acquire<T: Send + 'static>(id: usize) -> Option<Self> {
        (retain::<T>(id) != 0).then(|| Self(id))
    }
}

impl Clone for Owned {
    fn clone(&self) -> Self {
        if increment(self.0, |_| true) != 0 {
            Self(self.0)
        } else {
            Self(0)
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        decrement(self.0, |_| true);
    }
}

pub(super) fn id(value: &Option<Owned>) -> usize {
    value.as_ref().map_or(0, |v| v.0)
}

// Replacing the last reference in a state can destroy an object. Deliver
// callbacks only after unlocking all objects, including in nested updates.
thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static PENDING: RefCell<Vec<(usize,usize)>> = const { RefCell::new(Vec::new()) };
}

struct Defer;
impl Defer {
    fn new() -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self
    }
}
impl Drop for Defer {
    fn drop(&mut self) {
        let outer = DEPTH.with(|d| {
            d.set(d.get() - 1);
            d.get() == 0
        });
        if outer {
            let pending = PENDING.with(|q| std::mem::take(&mut *q.borrow_mut()));
            for (func, parent) in pending {
                unsafe {
                    crate::call_guest8(func, parent as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Parent {
    pub(super) addr: usize,
    destroyed: usize,
}
impl Parent {
    pub(super) unsafe fn new(addr: usize, ops: usize) -> Option<Self> {
        let destroyed = if ops == 0 { 0 } else { read::<usize>(ops)? };
        Some(Self { addr, destroyed })
    }
    pub(super) fn replace(&mut self, new: Self) {
        // A setter transfers responsibility for the destruction callback.
        self.destroyed = 0;
        *self = new;
    }
}
impl Drop for Parent {
    fn drop(&mut self) {
        if self.destroyed != 0 {
            let _defer = Defer::new();
            PENDING.with(|q| q.borrow_mut().push((self.destroyed, self.addr)));
        }
    }
}

pub(super) fn valid(address: usize, bytes: usize, write: bool) -> bool {
    bytes == 0
        || (address > 0xffff
            && address.checked_add(bytes).is_some()
            && crate::kernel32::memory::inaccessible(address, bytes, write).is_none())
}
pub(super) fn output<T>(address: usize) -> bool {
    valid(address, std::mem::size_of::<T>(), true)
}
pub(super) unsafe fn read<T: Copy>(address: usize) -> Option<T> {
    valid(address, std::mem::size_of::<T>(), false).then(|| (address as *const T).read_unaligned())
}
pub(super) unsafe fn write<T: Copy>(address: usize, value: T) {
    if output::<T>(address) {
        (address as *mut T).write_unaligned(value);
    }
}
pub(super) unsafe fn array<T: Copy>(address: usize, n: u32, max: u32) -> Option<Vec<T>> {
    if n > max
        || !valid(
            address,
            (n as usize).checked_mul(std::mem::size_of::<T>())?,
            false,
        )
    {
        return None;
    }
    Some(
        (0..n)
            .map(|i| (address as *const T).add(i as usize).read_unaligned())
            .collect(),
    )
}
pub(super) unsafe fn store<T: Copy>(address: usize, values: &[T]) -> bool {
    if !valid(address, std::mem::size_of_val(values), true) {
        return false;
    }
    for (i, v) in values.iter().enumerate() {
        (address as *mut T).add(i).write_unaligned(*v);
    }
    true
}
