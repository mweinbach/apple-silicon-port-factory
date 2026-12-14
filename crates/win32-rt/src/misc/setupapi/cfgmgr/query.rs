//! Device queries project the same live devices and properties as CM_*.
//! Win64 layouts and validation adapted from Wine 12.0-rc2
//! dlls/cfgmgr32/devobject.c, dlls/cfgmgr32/tests/cfgmgr32.c and
//! include/{devquery,devquerydef,devpropdef,devfiltertypes}.h.
//! Copyright (C) 2023 Mohamad Al-Jaf, 2025 Vibhav Pant, 2010 Maarten
//! Lankhorst for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use std::mem::size_of;
use std::ptr::null;

mod software;
pub use software::*;
mod async_query;
pub use async_query::*;
mod filter;
mod inventory;
use inventory::Subject;
mod output;
use output::Output;

type Fallible<T> = Result<T, HRESULT>;

const INTERFACE: u32 = 1;
const CONTAINER: u32 = 2;
const DEVICE_NODE: u32 = 3;
const INTERFACE_CLASS_OBJECT: u32 = 4;
const SETUP_CLASS: u32 = 7;
const INTERFACE_DISPLAY: u32 = 8;
const CONTAINER_DISPLAY: u32 = 9;
const ALL_PROPERTIES: u32 = 2;
const LOCALIZE: u32 = 4;
const FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const MAX_INPUT_ITEMS: u32 = 65536;
const MAX_RESULT_BYTES: usize = 64 * 1024 * 1024;

// All input addresses can be unaligned. Field addresses in externally visible
// records have the width of Win64 pointers, including in callback payloads.
#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
#[repr(C)]
struct Composite {
    fmtid: [u8; 16],
    pid: u32,
    store: u32,
    locale: usize,
}

impl Composite {
    fn system((fmtid, pid): Key) -> Self {
        Self {
            fmtid,
            pid,
            store: 0,
            locale: 0,
        }
    }

    fn key(self) -> Key {
        (self.fmtid, self.pid)
    }

    fn validate(self) -> Fallible<Self> {
        if self.store > 1 || self.locale != 0 {
            return Err(E_INVALIDARG);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Property {
    key: Composite,
    ty: u32,
    size: u32,
    data: usize,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Object {
    kind: u32,
    pad: u32,
    id: usize,
    count: u32,
    pad2: u32,
    properties: usize,
}

const _: () = assert!(size_of::<Composite>() == 32);
const _: () = assert!(size_of::<Property>() == 48);
const _: () = assert!(size_of::<Object>() == 32);

fn check_pair(count: u32, array: *const u8, width: usize) -> Fallible<()> {
    if (count == 0) != array.is_null() {
        return Err(E_INVALIDARG);
    }
    if count > MAX_INPUT_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    if !accessible(array as usize, count as usize * width, false) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

// An expression can test keys that aren't projected in the result. Cache
// each value for this object so that the comparison and the projected value
// see the same snapshot, even when a guest changes its registry concurrently.
struct View<'a> {
    entry: &'a Subject,
    cache: HashMap<Key, Option<Value>>,
    remaining: usize,
}

impl<'a> View<'a> {
    fn new(entry: &'a Subject) -> Self {
        Self {
            entry,
            cache: HashMap::new(),
            remaining: MAX_RESULT_BYTES,
        }
    }

    fn get(&mut self, key: Composite) -> Fallible<Option<&Value>> {
        if key.store != 0 {
            // This runtime's device property store is system-scoped. Never
            // leak a system property into an explicit user-store request.
            return Ok(None);
        }
        use std::collections::hash_map::Entry;
        let item = match self.cache.entry(key.key()) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let found = self.entry.value(key.key())?;
                self.remaining = self
                    .remaining
                    .checked_sub(found.as_ref().map_or(0, |v| v.1.len()))
                    .ok_or(E_OUTOFMEMORY)?;
                e.insert(found)
            }
        };
        Ok(item.as_ref())
    }
}

// Host-owned data is kept separate from guest-visible Win64 records. The
// guest can inspect a callback payload without changing a future comparison.
type Field = (Composite, Option<Value>);
struct Row {
    kind: u32,
    id: String,
    fields: Vec<Field>,
}

struct Query {
    kind: u32,
    all: bool,
    requested: Vec<Composite>,
    filters: filter::Filter,
}

impl Query {
    unsafe fn read(
        kind: u32,
        flags: u32,
        nkeys: u32,
        keys: *const u8,
        nfilters: u32,
        filters: *const u8,
        nparams: u32,
        params: *const u8,
    ) -> Fallible<Self> {
        // Extended parameters are reserved. Only a single neutral value is
        // stored for each property, so Localize has no language choice to make.
        let all = flags & ALL_PROPERTIES != 0;
        if flags & !(ALL_PROPERTIES | LOCALIZE) != 0
            || all && nkeys != 0
            || nparams != 0
            || !params.is_null()
        {
            return Err(E_INVALIDARG);
        }
        check_pair(nkeys, keys, size_of::<Composite>())?;
        check_pair(nfilters, filters, filter::RECORD_SIZE)?;
        let mut requested = Vec::with_capacity(nkeys as usize);
        for i in 0..nkeys as usize {
            requested.push(
                keys.cast::<Composite>()
                    .add(i)
                    .read_unaligned()
                    .validate()?,
            );
        }
        let filters = filter::Filter::read(nfilters, filters)?;
        Ok(Self {
            kind,
            all,
            requested,
            filters,
        })
    }

    fn rows(&self, entries: &[Subject], selected: impl Fn(&str) -> bool) -> Fallible<Vec<Row>> {
        let mut result = Vec::new();
        let mut remaining = MAX_RESULT_BYTES;
        for entry in entries {
            let mut view = View::new(entry);
            let id = entry.id()?;
            if !selected(&id) || !self.filters.matches(&mut view)? {
                continue;
            }
            let all;
            let requested = if self.all {
                all = entry
                    .keys()?
                    .into_iter()
                    .map(Composite::system)
                    .collect::<Vec<_>>();
                &all
            } else {
                &self.requested
            };
            let mut fields = Vec::new();
            for &key in requested {
                let value = view.get(key)?;
                // A specifically requested, absent property is returned as
                // DEVPROP_TYPE_EMPTY. All-properties queries omit absent keys.
                if value.is_none() && self.all {
                    continue;
                }
                remaining = remaining
                    .checked_sub(size_of::<Field>() + value.map_or(0, |v| v.1.len()))
                    .ok_or(E_OUTOFMEMORY)?;
                fields.push((key, value.cloned()));
            }
            result.push(Row {
                kind: self.kind,
                id,
                fields,
            });
        }
        Ok(result)
    }

    fn results(&self, entries: &[Subject]) -> Fallible<Output> {
        let mut result = Output::new();
        for row in self.rows(entries, |_| true)? {
            result.push(&row)?;
        }
        Ok(result)
    }
}

pub unsafe extern "win64" fn DevGetObjects(
    kind: u32,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    count: *mut u32,
    objects: *mut *const u8,
) -> HRESULT {
    DevGetObjectsEx(
        kind,
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        0,
        null(),
        count,
        objects,
    )
}

pub unsafe extern "win64" fn DevGetObjectsEx(
    kind: u32,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    nparams: u32,
    params: *const u8,
    count: *mut u32,
    objects: *mut *const u8,
) -> HRESULT {
    if !accessible(count as usize, 4, true) || !accessible(objects as usize, 8, true) {
        return E_INVALIDARG;
    }
    let query = match Query::read(kind, flags, nkeys, keys, nfilters, filters, nparams, params) {
        Err(hr) => return hr,
        Ok(q) => q,
    };
    count.write_unaligned(0);
    objects.write_unaligned(null());
    match query
        .inventory()
        .and_then(|entries| query.results(&entries))
    {
        Ok(output) => output.publish(false, count, objects),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn DevGetObjectProperties(
    kind: u32,
    id: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    count: *mut u32,
    props: *mut *const u8,
) -> HRESULT {
    DevGetObjectPropertiesEx(kind, id, flags, nkeys, keys, 0, null(), count, props)
}

pub unsafe extern "win64" fn DevGetObjectPropertiesEx(
    kind: u32,
    id: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nparams: u32,
    params: *const u8,
    count: *mut u32,
    props: *mut *const u8,
) -> HRESULT {
    if flags & !(ALL_PROPERTIES | LOCALIZE) != 0 {
        return E_INVALIDARG;
    }
    if !(1..=12).contains(&kind) {
        return FILE_NOT_FOUND;
    }
    if id.is_null() {
        return E_INVALIDARG;
    }
    let query = match Query::read(kind, flags, nkeys, keys, 0, null(), nparams, params) {
        Err(hr) => return hr,
        Ok(q) => q,
    };
    let Ok(id) =
        crate::kernel32::memory::read_terminated_text(id as usize, true, MAX_INPUT_ITEMS as usize)
    else {
        return E_INVALIDARG;
    };
    let entry = match query.lookup(&id) {
        Ok(entry) => entry,
        Err(hr) => return hr,
    };
    if !accessible(count as usize, 4, true) || !accessible(props as usize, 8, true) {
        return E_INVALIDARG;
    }
    let output = query.results(&[entry]);
    match output {
        Ok(output) => output.publish(true, count, props),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn DevFindProperty(
    key: *const u8,
    store: u32,
    locale: LPCWSTR,
    count: u32,
    props: *const u8,
) -> *const u8 {
    if count == 0
        || !accessible(key as usize, 20, false)
        || !accessible(
            props as usize,
            count as usize * size_of::<Property>(),
            false,
        )
    {
        return null();
    }
    let Some(key) = read_key(key) else {
        return null();
    };
    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    let read_locale =
        |addr| crate::kernel32::memory::read_terminated_text(addr, true, LOCALE_NAME_MAX_LENGTH);
    let locale = if locale.is_null() {
        None
    } else if let Ok(text) = read_locale(locale as usize) {
        Some(text)
    } else {
        return null();
    };
    for index in 0..count as usize {
        let item = props.cast::<Property>().add(index);
        let candidate = item.cast::<Composite>().read_unaligned();
        if candidate.key() != key || candidate.store != store {
            continue;
        }
        let matched = match &locale {
            None => candidate.locale == 0,
            Some(wanted) => {
                candidate.locale != 0
                    && read_locale(candidate.locale)
                        .is_ok_and(|text| text.eq_ignore_ascii_case(wanted))
            }
        };
        if matched {
            return item.cast();
        }
    }
    null()
}

pub extern "win64" fn DevFreeObjects(count: u32, objects: *const u8) {
    output::release(false, count, objects)
}

pub extern "win64" fn DevFreeObjectProperties(count: u32, props: *const u8) {
    output::release(true, count, props)
}

/// Write a batch of `DEVPROPERTY` records to a supported local guest device,
/// interface, setup class, or interface class object (`cfgmgr32!DevSetObjectProperties`).
///
/// Validates the target object and every `DEVPROPERTY` entry before writing any
/// property to the virtual guest registry. Rejects `DEVPROP_STORE_USER`,
/// non-empty locales, derived container objects, and read-only system properties.
pub(crate) unsafe fn dev_set_object_properties(
    kind: u32,
    id: LPCWSTR,
    count: u32,
    props: *const u8,
) -> HRESULT {
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
    if kind == 0 || id.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_pair(count, props, size_of::<Property>()) {
        return hr;
    }
    let query = match Query::read(kind, 0, 0, null(), 0, null(), 0, null()) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let Ok(id_str) =
        crate::kernel32::memory::read_terminated_text(id as usize, true, MAX_INPUT_ITEMS as usize)
    else {
        return E_INVALIDARG;
    };
    if id_str.is_empty() {
        return E_INVALIDARG;
    }
    let subject = match query.lookup(&id_str) {
        Ok(entry) => entry,
        Err(hr) => return hr,
    };
    let target = match &subject {
        Subject::Device(dev) => registry::properties::Target::Device(dev),
        Subject::Interface(dev) => registry::properties::Target::Interface(dev),
        Subject::Class { guid, flags } => registry::properties::Target::Class(*guid, *flags != 0),
        Subject::Container(_) => return E_ACCESSDENIED,
    };

    // Parse and validate every record before mutating guest registry storage.
    let mut staged: Vec<(Key, u32, Vec<u8>)> = Vec::with_capacity(count as usize);
    let mut remaining = MAX_RESULT_BYTES;
    for index in 0..count as usize {
        let item = props.cast::<Property>().add(index).read_unaligned();
        if let Err(hr) = item.key.validate() {
            return hr;
        }
        if item.key.store != 0 {
            return E_NOTIMPL;
        }
        let size = item.size as usize;
        if (size == 0) != (item.data == 0) {
            return E_INVALIDARG;
        }
        if size > remaining {
            return E_OUTOFMEMORY;
        }
        if size > 0 && !accessible(item.data, size, false) {
            return E_INVALIDARG;
        }
        let mut bytes = vec![0u8; size];
        if size > 0 {
            std::ptr::copy_nonoverlapping(item.data as *const u8, bytes.as_mut_ptr(), size);
        }
        remaining -= size;
        let key = item.key.key();
        if key.1 < 2 || key.0 == [0; 16] || !registry::properties::valid_value(item.ty, &bytes) {
            return E_INVALIDARG;
        }
        staged.push((key, item.ty, bytes));
    }

    for (key, ty, bytes) in staged {
        if let Err(cr) = target.set(key, ty, &bytes) {
            return inventory::class_error(cr);
        }
    }
    S_OK
}

#[cfg(test)]
mod tests;
