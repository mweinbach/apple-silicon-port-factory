//! Read interfaces exposed by the mutable Automation builders.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

impl View {
    unsafe fn read_library(&self, operation: impl FnOnce(*mut Lib) -> HRESULT) -> HRESULT {
        let current = match self.revision() {
            Ok(lib) => lib,
            Err(hr) => return hr,
        };
        operation(current.as_ptr().cast())
    }

    unsafe fn read_type(&self, operation: impl FnOnce(*mut Info) -> HRESULT) -> HRESULT {
        self.read_library(|lib| {
            let index = match self.position(ComObj::inner(lib)) {
                Ok(index) => index,
                Err(hr) => return hr,
            };
            let info = info_at(lib, index, false);
            let hr = operation(info);
            info_release(info);
            hr
        })
    }

    // Translate an ITypeInfo from a pinned revision back to the live
    // identity of its builder. Imported and dual views own their references.
    unsafe fn live_type(&self, lib: *mut Lib, info: *mut Info) -> *mut c_void {
        if !info.is_null() && (*info).parent == lib && !(*info).dual_view {
            let state = self.edit();
            if let Some(index) = state.draft.image.local_ref((*info).ty().href) {
                let view = state.views[index].publish(false);
                drop(state);
                info_release(info);
                return view.cast();
            }
        }
        info.cast()
    }
}

// Retain the builder, not a particular revision. A type-scoped compiler
// additionally keeps that type alive until its final COM reference drops.
pub(in super::super) struct LiveCompiler(*mut View);

impl Drop for LiveCompiler {
    fn drop(&mut self) {
        unsafe { release(self.0) };
    }
}

impl LiveCompiler {
    fn view(&self) -> &View {
        unsafe { &*self.0 }
    }

    fn from_published(view: *mut View) -> *mut c_void {
        ComObj::new(compiler_vtable(), Compiler::Live(Self(view))).cast()
    }

    pub(in super::super) fn library_scope(&self) -> bool {
        self.view().href.is_none()
    }

    pub(in super::super) unsafe fn query(&self, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
        query(self.0, iid, out)
    }

    pub(in super::super) fn nested(&self, href: u32) -> Option<*mut c_void> {
        let state = self.view().edit();
        let index = state.draft.image.local_ref(href)?;
        Some(Self::from_published(state.views[index].publish(false)))
    }

    pub(in super::super) unsafe fn bind_type(
        &self,
        name: &str,
        out: *mut *mut c_void,
        compiler: *mut *mut c_void,
    ) -> HRESULT {
        let state = self.view().edit();
        if let Some(index) = state
            .draft
            .image
            .types
            .iter()
            .position(|ty| matches_name(&ty.doc.name, name))
        {
            let views = &state.views[index];
            out.write_unaligned(views.publish(false).cast());
            compiler.write_unaligned(Self::from_published(views.publish(false)));
        }
        S_OK
    }

    pub(in super::super) unsafe fn bind(
        &self,
        name: &str,
        flags: u16,
        out: *mut *mut c_void,
        kind: *mut u32,
        binding: *mut *mut c_void,
    ) -> HRESULT {
        let view = self.view();
        // Resolve the member in one pinned revision, keeping its descriptor
        // valid independently of subsequent mutation. Only local owners are
        // translated back to live interfaces.
        view.read_library(|lib| {
            let mut owner = null_mut();
            let hr = if self.library_scope() {
                bind_library(lib, name, flags, &mut owner, kind, binding, Some(self))
            } else {
                let index = match view.position(ComObj::inner(lib)) {
                    Ok(index) => index,
                    Err(hr) => return hr,
                };
                let info = info_at(lib, index, false);
                let hr = bind_member(info, name, flags, false, &mut owner, kind, binding);
                info_release(info);
                hr
            };
            if hr >= 0 && !owner.is_null() {
                out.write_unaligned(view.live_type(lib, owner.cast()));
            }
            hr
        })
    }
}

pub(super) unsafe extern "win64" fn live_comp(this: *mut View, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    retain(this);
    out.write_unaligned(LiveCompiler::from_published(this));
    S_OK
}

unsafe extern "win64" fn count(this: *mut View) -> u32 {
    (*this).edit().views.len() as u32
}

unsafe extern "win64" fn type_by_index(
    this: *mut View,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    (*this).return_interface(index as usize, false, out)
}

unsafe extern "win64" fn type_by_guid(
    this: *mut View,
    id: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(id, 1) {
        return E_INVALIDARG;
    }
    let id = id.read_unaligned();
    let state = (*this).edit();
    let index = state
        .draft
        .image
        .types
        .iter()
        .position(|ty| ty.attr.guid == id);
    match index {
        None => TYPE_E_ELEMENTNOTFOUND,
        Some(i) => {
            out.write_unaligned(state.views[i].publish(false).cast());
            S_OK
        }
    }
}

unsafe extern "win64" fn find_name(
    this: *mut View,
    name: *mut u16,
    _hash: u32,
    infos: *mut *mut c_void,
    ids: *mut i32,
    found: *mut u16,
) -> HRESULT {
    (*this).read_library(|lib| {
        find_names(ComObj::inner(lib), name, infos, ids, found, |index| {
            (*this).live_type(lib, info_at(lib, index, false))
        })
    })
}

unsafe extern "win64" fn referenced(this: *mut View, href: u32, out: *mut *mut c_void) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    (*this).read_type(|info| {
        let mut referenced = null_mut();
        let hr = info_ref_info(info, href, &mut referenced);
        if hr >= 0 {
            referenced = (*this).live_type((*info).parent, referenced.cast());
        }
        out.write_unaligned(referenced);
        hr
    })
}

unsafe extern "win64" fn containing(
    this: *mut View,
    out: *mut *mut c_void,
    index: *mut u32,
) -> HRESULT {
    if !optional_output(out) || !optional_output(index) {
        return E_INVALIDARG;
    }
    if !index.is_null() {
        let position = match (*this).position(&(*this).edit().draft.image) {
            Ok(position) => position,
            Err(hr) => return hr,
        };
        index.write_unaligned(position as u32);
    }
    if out.is_null() {
        return S_OK;
    }
    (*this).return_interface(usize::MAX, false, out)
}

unsafe extern "win64" fn release_lib_attr(_this: *mut View, attr: *mut LibAttr) {
    lib_release_attr(null_mut(), attr);
}

unsafe extern "win64" fn release_attr(_this: *mut View, attr: *mut TypeAttr) {
    info_release_attr(null_mut(), attr);
}

unsafe extern "win64" fn release_func(_this: *mut View, desc: *mut FuncDesc) {
    info_release_func(null_mut(), desc);
}

unsafe extern "win64" fn release_var(_this: *mut View, desc: *mut VarDesc) {
    info_release_var(null_mut(), desc);
}

// The two read vtables share their implementations and descriptor
// lifetimes with loaded libraries. Keep each callback's Win64 prototype.
macro_rules! read_method {
    ($name:ident, $scope:ident, $call:path, $( $arg:ident : $ty:ty ),* $(,)?) => {
        pub(super) unsafe extern "win64" fn $name(this: *mut View, $( $arg: $ty ),*) -> HRESULT {
            (*this).$scope(|current| $call(current, $( $arg ),*))
        }
    };
}
read_method!(library_kind, read_library, lib_kind, index: u32, out: *mut u32);
read_method!(library_attr, read_library, lib_attr, out: *mut *mut LibAttr);
read_method!(library_doc, read_library, lib_doc, index: i32, name: *mut *mut u16, description: *mut *mut u16, context: *mut u32, file: *mut *mut u16);
read_method!(library_is_name, read_library, lib_is_name, name: *mut u16, _hash: u32, out: *mut i32);
read_method!(library_custom, read_library, metadata::lib_custom, id: *const Guid, out: *mut u8);
read_method!(library_statistics, read_library, metadata::lib_statistics, names: *mut u32, characters: *mut u32);
read_method!(library_help, read_library, metadata::lib_help, index: i32, _lcid: u32, text: *mut *mut u16, context: *mut u32, dll: *mut *mut u16);
read_method!(library_all, read_library, metadata::lib_all, out: *mut u8);

pub(super) fn library() -> *const usize {
    static VTABLE: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            count as *const () as usize,
            type_by_index as *const () as usize,
            library_kind as *const () as usize,
            type_by_guid as *const () as usize,
            library_attr as *const () as usize,
            live_comp as *const () as usize,
            library_doc as *const () as usize,
            library_is_name as *const () as usize,
            find_name as *const () as usize,
            release_lib_attr as *const () as usize,
            library_custom as *const () as usize,
            library_statistics as *const () as usize,
            library_help as *const () as usize,
            library_all as *const () as usize,
        ]
    })
}

read_method!(type_attr, read_type, info_attr, out: *mut *mut TypeAttr);
read_method!(type_func, read_type, info_func, index: u32, out: *mut *mut FuncDesc);
read_method!(type_var, read_type, info_var, index: u32, out: *mut *mut VarDesc);
read_method!(type_names, read_type, info_names, id: i32, names: *mut *mut u16, limit: u32, count: *mut u32);
read_method!(type_ref, read_type, info_ref, index: u32, out: *mut u32);
read_method!(type_flags, read_type, info_flags, index: u32, out: *mut i32);
read_method!(type_ids, read_type, info_ids, names: *const *const u16, count: u32, ids: *mut i32);
read_method!(type_invoke, read_type, info_invoke, instance: *mut c_void, id: i32, flags: u16, params: *mut u8, result: *mut u8, exception: *mut u8, arg_error: *mut u32);
read_method!(type_doc, read_type, info_doc, id: i32, name: *mut *mut u16, description: *mut *mut u16, context: *mut u32, file: *mut *mut u16);
read_method!(type_entry, read_type, info_entry, id: i32, flags: u32, dll: *mut *mut u16, name: *mut *mut u16, ordinal: *mut u16);
read_method!(type_address, read_type, info_address, id: i32, flags: u32, out: *mut *const c_void);
read_method!(type_create, read_type, info_create, outer: *mut c_void, iid: *const Guid, out: *mut *mut c_void);
read_method!(type_mops, read_type, info_mops, _id: i32, out: *mut *mut u16);
read_method!(type_kind, read_type, metadata::info_kind, out: *mut u32);
read_method!(type_type_flags, read_type, metadata::info_type_flags, out: *mut u32);
read_method!(type_func_index, read_type, metadata::info_func_index, id: i32, invoke: u32, out: *mut u32);
read_method!(type_var_index, read_type, metadata::info_var_index, id: i32, out: *mut u32);
read_method!(type_custom, read_type, metadata::info_custom, id: *const Guid, out: *mut u8);
read_method!(type_func_custom, read_type, metadata::info_func_custom, index: u32, id: *const Guid, out: *mut u8);
read_method!(type_param_custom, read_type, metadata::info_param_custom, index: u32, arg: u32, id: *const Guid, out: *mut u8);
read_method!(type_var_custom, read_type, metadata::info_var_custom, index: u32, id: *const Guid, out: *mut u8);
read_method!(type_impl_custom, read_type, metadata::info_impl_custom, index: u32, id: *const Guid, out: *mut u8);
read_method!(type_help, read_type, metadata::info_help, id: i32, _lcid: u32, text: *mut *mut u16, context: *mut u32, dll: *mut *mut u16);
read_method!(type_all, read_type, metadata::info_all, out: *mut u8);
read_method!(type_all_func, read_type, metadata::info_all_func, index: u32, out: *mut u8);
read_method!(type_all_param, read_type, metadata::info_all_param, index: u32, arg: u32, out: *mut u8);
read_method!(type_all_var, read_type, metadata::info_all_var, index: u32, out: *mut u8);
read_method!(type_all_impl, read_type, metadata::info_all_impl, index: u32, out: *mut u8);

pub(super) fn type_info() -> *const usize {
    static VTABLE: OnceLock<[usize; 37]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            type_attr as *const () as usize,
            live_comp as *const () as usize,
            type_func as *const () as usize,
            type_var as *const () as usize,
            type_names as *const () as usize,
            type_ref as *const () as usize,
            type_flags as *const () as usize,
            type_ids as *const () as usize,
            type_invoke as *const () as usize,
            type_doc as *const () as usize,
            type_entry as *const () as usize,
            referenced as *const () as usize,
            type_address as *const () as usize,
            type_create as *const () as usize,
            type_mops as *const () as usize,
            containing as *const () as usize,
            release_attr as *const () as usize,
            release_func as *const () as usize,
            release_var as *const () as usize,
            type_kind as *const () as usize,
            type_type_flags as *const () as usize,
            type_func_index as *const () as usize,
            type_var_index as *const () as usize,
            type_custom as *const () as usize,
            type_func_custom as *const () as usize,
            type_param_custom as *const () as usize,
            type_var_custom as *const () as usize,
            type_impl_custom as *const () as usize,
            type_help as *const () as usize,
            type_all as *const () as usize,
            type_all_func as *const () as usize,
            type_all_param as *const () as usize,
            type_all_var as *const () as usize,
            type_all_impl as *const () as usize,
        ]
    })
}
