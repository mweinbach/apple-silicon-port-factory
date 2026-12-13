//! Local access to an IPropertySet snapshot. Only objects published by
//! windows.storage.applicationdata participate. Retained values are cloned
//! under the map lock and all guest AddRef/Release calls run after unlock.

use super::*;
use crate::com::ComPtr;
use crate::misc::combase::{current_apartment_id, ApartmentId};
use std::sync::{LazyLock, Weak};

pub(super) const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as HRESULT;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    Agile,
    Apartment(ApartmentId),
    Thread(std::thread::ThreadId),
}
impl Owner {
    pub(super) fn current() -> Self {
        current_apartment_id().map_or_else(
            || Self::Thread(std::thread::current().id()),
            Self::Apartment,
        )
    }
    pub(super) fn allows(self) -> bool {
        self == Self::Agile || self == Self::current()
    }
}

/// A WinRT server registered without custom attributes still exposes
/// an owned, immutable IMapView<HSTRING, IInspectable> to callers.
pub(in crate::misc) unsafe fn empty_view() -> *mut c_void {
    create_map_view(Vec::new(), Owner::Agile)
}

type Registry = Mutex<HashMap<usize, Weak<PropertySetData>>>;
static SETS: LazyLock<Registry> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn register(interface: *mut c_void, set: &Arc<PropertySetData>) {
    SETS.lock()
        .unwrap()
        .insert(interface as usize, Arc::downgrade(set));
}

pub(super) fn unregister(interface: *mut c_void) {
    SETS.lock().unwrap().remove(&(interface as usize));
}

fn open(interface: *mut c_void) -> Result<Arc<PropertySetData>, HRESULT> {
    if interface.is_null() {
        return Err(E_INVALIDARG);
    }
    let data = SETS
        .lock()
        .unwrap()
        .get(&(interface as usize))
        .and_then(Weak::upgrade)
        .ok_or(E_NOINTERFACE)?;
    if !data.owner.allows() {
        return Err(RPC_E_WRONG_THREAD);
    }
    Ok(data)
}

pub(in crate::misc) type Values = HashMap<String, Option<ComPtr>>;

pub(in crate::misc) unsafe fn snapshot(interface: *mut c_void) -> Result<Values, HRESULT> {
    let data = open(interface)?;
    let entries = data.entries.lock().unwrap().clone();
    let mut result = Values::new();
    result
        .try_reserve(entries.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for (key, value) in entries {
        result.insert(key, value.and_then(|entry| ComPtr::retain(entry.as_ptr())));
    }
    Ok(result)
}

pub(in crate::misc) fn replace(interface: *mut c_void, values: Values) -> Result<(), HRESULT> {
    let data = open(interface)?;
    let mut replacement = HashMap::new();
    replacement
        .try_reserve(values.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for (key, value) in values {
        replacement.insert(
            key,
            value.map(|owned| RetainedCom::from_owned(owned.into_raw())),
        );
    }
    let previous = std::mem::replace(&mut *data.entries.lock().unwrap(), replacement);
    drop(previous);
    Ok(())
}

pub(in crate::misc) unsafe fn non_agile() -> *mut c_void {
    create_property_set_for(Owner::current())
}
