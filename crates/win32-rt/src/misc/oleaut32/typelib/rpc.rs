//! Private descriptor visitor for rpcrt4's in-process type-info factories.
//!
//! A Win64 caller can copy a vtable. Only an address published by info_at
//! with a nonzero reference count is eligible for the native path.

use super::*;
use std::sync::LazyLock;

#[derive(Clone, Copy)]
struct Published {
    parent: usize,
    index: usize,
    dual: bool,
}

static LIVE: LazyLock<Mutex<HashMap<usize, Published>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// Publication and the zero-reference transition share the same short-lived
// lock. Never call the visitor, release the library or invoke COM under it.
pub(super) unsafe fn publish(info: *mut Info, parent: *mut Lib, index: usize, dual: bool) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    ComObj::add_ref(parent);
    (*info).refs.fetch_add(1, Ordering::AcqRel);
    live.insert(
        info as usize,
        Published {
            parent: parent as usize,
            index,
            dual,
        },
    );
}

pub(super) unsafe fn remove_reference(info: *mut Info) -> u32 {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let remaining = (*info).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        live.remove(&(info as usize));
    }
    remaining
}

struct Pin {
    info: *mut Info,
    entry: Published,
}

impl Drop for Pin {
    fn drop(&mut self) {
        unsafe {
            remove_reference(self.info);
            image::release(self.entry.parent as *mut Lib);
        }
    }
}

// ICreateTypeInfo::AddRefTypeInfo can reuse a loaded native library by
// filename. Verify its identity using the same publication record as the RPC
// visitor. Foreign implementations must go through the registry.
pub(super) fn published_origin(address: usize, container: usize, index: u32) -> Option<Arc<str>> {
    let pin = Pin::acquire(address)?;
    if pin.entry.parent != container || pin.entry.index != index as usize {
        return None;
    }
    let library = unsafe { ComObj::inner(pin.entry.parent as *mut Lib) };
    library.origin.clone()
}

impl Pin {
    fn acquire(address: usize) -> Option<Self> {
        let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let entry = *live.get(&address)?;
        // A published reference holds the parent, and therefore the Info
        // allocation, until remove_reference executes under this lock.
        let info = address as *mut Info;
        unsafe {
            ComObj::add_ref(entry.parent as *mut Lib);
            (*info).refs.fetch_add(1, Ordering::AcqRel);
        }
        Some(Self { info, entry })
    }

    fn inspect<T>(
        &self,
        inspect: impl FnOnce(usize, usize, usize, &[usize]) -> Result<T, HRESULT>,
    ) -> Result<T, HRESULT> {
        let lib = unsafe { ComObj::inner(self.entry.parent as *mut Lib) };
        let ty = &lib.types[self.entry.index];
        let attr = ty.attr;
        let library = lib.attr;
        if self.entry.dual
            || library.syskind != SYS_WIN64
            || attr.kind != TKIND_INTERFACE
            || attr.flags & TYPEFLAG_FDUAL != 0
            || !(1..=29).contains(&attr.funcs)
            || attr.impl_types != 1
            || attr.vtable_size != (attr.funcs + 3) * 8
        {
            return Err(E_NOTIMPL);
        }
        let [(href, _)] = ty.implemented.as_slice() else {
            return Err(E_NOTIMPL);
        };
        // Deliberately use local_ref rather than the normal hierarchy walk.
        // RPC inspection must not activate an import or read another file.
        let parent = lib.local_ref(*href).ok_or(E_NOTIMPL)?;
        let base = lib.types[parent].attr;
        if base.guid != crate::com::IID_IUnknown
            || base.kind != TKIND_INTERFACE
            || base.flags & TYPEFLAG_FDUAL != 0
            || base.funcs != 3
            || base.impl_types != 0
            || base.vtable_size != 24
        {
            return Err(E_NOTIMPL);
        }
        let mut descriptions = Vec::with_capacity(attr.funcs as usize);
        let methods = ty
            .members
            .get(..attr.funcs as usize)
            .ok_or(TYPE_E_INVDATAREAD)?;
        for (index, member) in methods.iter().enumerate() {
            let Detail::Function { params, .. } = &member.detail else {
                return Err(TYPE_E_INVDATAREAD);
            };
            if params.len() > 7 || params.iter().any(|p| p.default.is_some()) {
                return Err(E_NOTIMPL);
            }
            let desc = member.function(lib, false)?.attach(
                lib.metadata
                    .attached
                    .get(&metadata::Subject::Function(self.entry.index, index)),
            )?;
            descriptions.push(desc);
        }
        descriptions.sort_unstable_by_key(|desc| desc.value.offset);
        let mut addresses = Vec::with_capacity(descriptions.len());
        for (i, desc) in descriptions.iter().enumerate() {
            if desc.value.offset as usize != (i + 3) * 8 {
                return Err(TYPE_E_INVDATAREAD);
            }
            addresses.push(std::ptr::from_ref(&desc.value) as usize);
        }
        // The copies and all nested descriptor allocations belong to this
        // scope, including if the inspector rejects a method or re-enters.
        inspect(
            &raw const attr as usize,
            &raw const base as usize,
            &raw const library as usize,
            &addresses,
        )
    }
}

/// None denotes a foreign or expired address. A live native object always
/// produces Some, including a failure for unsupported RPC signatures.
pub(in crate::misc) fn with_rpc_type_info<T>(
    address: usize,
    inspect: impl FnOnce(usize, usize, usize, &[usize]) -> Result<T, HRESULT>,
) -> Option<Result<T, HRESULT>> {
    let pin = Pin::acquire(address)?;
    Some(pin.inspect(inspect))
}
