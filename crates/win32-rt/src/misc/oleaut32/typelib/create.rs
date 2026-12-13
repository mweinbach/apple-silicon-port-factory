//! Mutable Automation library and type builders.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod edit;
mod encode;
mod layout;
mod legacy;
mod read;
mod write;

pub(super) use read::LiveCompiler;

use super::metadata::Subject;
use super::*;
use crate::kernel32::{file, memory::inaccessible};
use std::sync::MutexGuard;

const IID_CREATE_LIB: Guid = guid("00020406-0000-0000-C000-000000000046");
const IID_CREATE_LIB2: Guid = guid("0002040F-0000-0000-C000-000000000046");
const IID_CREATE_INFO: Guid = guid("00020405-0000-0000-C000-000000000046");
const IID_CREATE_INFO2: Guid = guid("0002040E-0000-0000-C000-000000000046");
const IID_DISPATCH: Guid = guid("00020400-0000-0000-C000-000000000046");
const TYPE_E_NAMECONFLICT: HRESULT = 0x8002_802du32 as i32;
const TYPE_E_DUPLICATEID: HRESULT = 0x8002_88c6u32 as i32;
const TYPE_E_IOERROR: HRESULT = 0x8002_8ca2u32 as i32;
const TYPE_E_INCONSISTENTPROPFUNCS: HRESULT = 0x8002_9c83u32 as i32;
const MAX_IMAGE: usize = 256 * 1024 * 1024;

type Hr<T> = Result<T, HRESULT>;

// All create and read interfaces remain stable for the lifetime of the
// builder. Readers pin an immutable revision, so no builder lock is held
// across calls into a guest implementation, invocation or file I/O.
#[repr(C)]
struct View {
    vtable: *const usize,
    builder: *mut Builder,
    // Builder HREFTYPEs never change. Resolve the index against the exact
    // revision being read or edited, including after an earlier deletion.
    href: Option<u32>,
    published: AtomicU32,
}

struct Views {
    create: View,
    read: View,
}

impl Views {
    fn new(builder: *mut Builder, href: Option<u32>) -> Self {
        let library = href.is_none();
        Self {
            create: View {
                vtable: if library {
                    library_creator()
                } else {
                    type_creator()
                },
                builder,
                href,
                published: AtomicU32::new(0),
            },
            read: View {
                vtable: if library {
                    read::library()
                } else {
                    read::type_info()
                },
                builder,
                href,
                published: AtomicU32::new(0),
            },
        }
    }

    fn select(&self, create: bool) -> *mut View {
        let view = if create { &self.create } else { &self.read };
        std::ptr::from_ref(view).cast_mut()
    }

    fn publish(&self, create: bool) -> *mut View {
        let view = if create { &self.create } else { &self.read };
        view.owner().refs.fetch_add(1, Ordering::AcqRel);
        if view.href.is_some() {
            view.published.fetch_add(1, Ordering::AcqRel);
        }
        self.select(create)
    }

    fn in_use(&self) -> bool {
        self.create.published.load(Ordering::Acquire) != 0
            || self.read.published.load(Ordering::Acquire) != 0
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Format {
    Msft,
    Sltg,
}

struct Builder {
    format: Format,
    refs: AtomicU32,
    views: Views,
    state: Mutex<Edit>,
}

struct Edit {
    // A Vec can move, but an already-published COM interface cannot.
    views: Vec<Box<Views>>,
    revision: Option<Arc<ComPtr>>,
    draft: Draft,
}

struct Draft {
    image: Library,
    file: String,
    packing: Vec<u16>,
    // HREFTYPEs handed out before a deletion must not be reused for
    // different types. Serialized files receive compact offsets on save.
    next_href: u32,
    external: Vec<External>,
}

// While authoring a library we also need the imported slot counts and
// record layouts. The MSFT import table itself carries only the identity.
#[derive(Clone)]
struct External {
    attr: LibAttr,
    ty: TypeAttr,
    levels: u16,
    index: u32,
    name: String,
}

impl Draft {
    fn revision(&self) -> Hr<Library> {
        let source = &self.image;
        let mut lib = Library::new(source.attr, source.doc.clone(), source.types.clone());
        lib.help_file = source.help_file.clone();
        lib.origin = Some(Arc::from(self.file.as_str()));
        lib.metadata = source.metadata.clone();
        lib.dispatch_ref = source.dispatch_ref;
        lib.method_pointer_size = if source.attr.syskind == SYS_WIN64 {
            8
        } else {
            4
        };
        lib.descriptors.clone_from(&source.descriptors);
        lib.arrays.clone_from(&source.arrays);
        lib.values.clone_from(&source.values);
        lib.imports.clone_from(&source.imports);
        layout::apply(&mut lib, &self.packing, &self.external)?;
        Ok(lib)
    }
}

impl View {
    fn owner(&self) -> &Builder {
        unsafe { &*self.builder }
    }

    fn edit(&self) -> MutexGuard<'_, Edit> {
        self.owner()
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn position(&self, image: &Library) -> Hr<usize> {
        // Local types are appended with ascending, unique references. A
        // deletion never changes their order, even in an older revision.
        match self.href {
            None => Ok(usize::MAX),
            Some(href) => image
                .types
                .binary_search_by_key(&href, |ty| ty.href)
                .map_err(|_| TYPE_E_ELEMENTNOTFOUND),
        }
    }

    fn modify(&self, op: impl FnOnce(&mut Draft, usize) -> Hr<()>) -> HRESULT {
        let mut state = self.edit();
        let index = match self.position(&state.draft.image) {
            Ok(index) => index,
            Err(hr) => return hr,
        };
        let result = op(&mut state.draft, index);
        let old = state.revision.take();
        drop(state);
        drop(old);
        result.map_or_else(|hr| hr, |_| S_OK)
    }

    fn revision(&self) -> Hr<Arc<ComPtr>> {
        let mut state = self.edit();
        if let Some(current) = &state.revision {
            return Ok(current.clone());
        }
        let image = state.draft.revision()?;
        let object = ComObj::new(library_vtable(), image);
        let current = Arc::new(unsafe { ComPtr::from_raw(object.cast()) }.ok_or(E_OUTOFMEMORY)?);
        state.revision = Some(current.clone());
        Ok(current)
    }

    fn interface(&self, index: usize, create: bool) -> Hr<*mut View> {
        if index == usize::MAX {
            return Ok(self.owner().views.publish(create));
        }
        // Keep the edit lock until the reference is visible to DeleteTypeInfo.
        let state = self.edit();
        Ok(state
            .views
            .get(index)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?
            .publish(create))
    }

    unsafe fn return_interface(
        &self,
        index: usize,
        create: bool,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !writable(out, 1) {
            return E_INVALIDARG;
        }
        match self.interface(index, create) {
            Ok(object) => {
                out.write_unaligned(object.cast());
                S_OK
            }
            Err(hr) => hr,
        }
    }
}

pub unsafe extern "win64" fn CreateTypeLib(
    syskind: u32,
    filename: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    new_library(Format::Sltg, syskind, filename, out)
}

pub unsafe extern "win64" fn CreateTypeLib2(
    syskind: u32,
    filename: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    new_library(Format::Msft, syskind, filename, out)
}

unsafe fn new_library(
    format: Format,
    syskind: u32,
    filename: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    if filename.is_null() || !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    match (format, syskind) {
        (Format::Msft, SYS_WIN32 | SYS_WIN64) | (Format::Sltg, SYS_WIN32) => (),
        (Format::Sltg, SYS_WIN64) => {
            log::warn!(
                "CreateTypeLib requires a Win32 SLTG target, SYS_WIN64 requires CreateTypeLib2"
            );
            return E_NOTIMPL;
        }
        _ => return E_INVALIDARG,
    }
    let file = match edit::text(filename) {
        Ok(file) => file.to_string(),
        Err(hr) => return hr,
    };
    let attr = LibAttr {
        guid: Guid::ZERO,
        syskind,
        lcid: 0,
        major: 0,
        minor: 0,
        flags: 0,
    };
    let doc = Documentation {
        name: None,
        description: None,
        context: 0,
    };
    let draft = Draft {
        image: Library::new(attr, doc, Vec::new()),
        file,
        packing: Vec::new(),
        next_href: 0,
        external: Vec::new(),
    };
    let builder = Box::new(Builder {
        format,
        refs: AtomicU32::new(1),
        views: Views::new(null_mut(), None),
        state: Mutex::new(Edit {
            views: Vec::new(),
            revision: None,
            draft,
        }),
    });
    let owner = Box::into_raw(builder);
    (*owner).views.create.builder = owner;
    (*owner).views.read.builder = owner;
    out.write_unaligned((&raw mut (*owner).views.create).cast());
    S_OK
}

unsafe extern "win64" fn query(
    this: *mut View,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let iid = match query_iid(iid, out) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let view = &*this;
    let library = view.href.is_none();
    if view.owner().format == Format::Sltg && matches!(iid, IID_CREATE_LIB2 | IID_CREATE_INFO2) {
        return crate::types::E_NOINTERFACE;
    }
    let create = match (iid, library) {
        (IID_CREATE_LIB | IID_CREATE_LIB2, true) | (IID_CREATE_INFO | IID_CREATE_INFO2, false) => {
            true
        }
        (IID_TYPE_LIB | IID_TYPE_LIB2, true)
        | (IID_TYPE_INFO | IID_TYPE_INFO2, false)
        | (crate::com::IID_IUnknown, _) => false,
        (IID_TYPE_COMP, _) => return read::live_comp(this, out),
        _ => return crate::types::E_NOINTERFACE,
    };
    if library {
        return view.return_interface(usize::MAX, create, out);
    }
    let state = view.edit();
    let index = match view.position(&state.draft.image) {
        Ok(index) => index,
        Err(hr) => return hr,
    };
    out.write_unaligned(state.views[index].publish(create).cast());
    S_OK
}

unsafe extern "win64" fn retain(this: *mut View) -> u32 {
    if (*this).href.is_some() {
        (*this).published.fetch_add(1, Ordering::AcqRel);
    }
    (*this).owner().refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release(this: *mut View) -> u32 {
    let owner = (*this).builder;
    if (*this).href.is_some() {
        (*this).published.fetch_sub(1, Ordering::AcqRel);
    }
    let left = (*owner).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(owner));
    }
    left
}

unsafe extern "win64" fn add_type(
    this: *mut View,
    name: *const u16,
    kind: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || name.is_null() || kind > TKIND_UNION {
        return E_INVALIDARG;
    }
    let name = match edit::identifier(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let view = &*this;
    let mut state = view.edit();
    let index = state.views.len();
    if index >= u16::MAX as usize {
        return TYPE_E_SIZETOOBIG;
    }
    let draft = &mut state.draft;
    let lib = &mut draft.image;
    if lib.types.iter().any(|ty| matches_name(&ty.doc.name, &name)) {
        return TYPE_E_NAMECONFLICT;
    }
    let href = draft.next_href;
    if href >= 1 << 24 {
        return TYPE_E_SIZETOOBIG;
    }
    draft.next_href += INFO_SIZE as u32;
    let ptr_size = if lib.attr.syskind == SYS_WIN64 { 8 } else { 4 };
    let instance_size = match kind {
        TKIND_ENUM | TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS => ptr_size,
        TKIND_MODULE => 2,
        _ => 0,
    };
    lib.types.push(TypeInfo {
        attr: TypeAttr {
            kind,
            lcid: lib.attr.lcid,
            alignment: 4,
            instance_size,
            ..TypeAttr::default()
        },
        doc: Documentation {
            name: Some(name),
            description: None,
            context: 0,
        },
        href,
        data: u32::MAX,
        dll: None,
        implemented: Vec::new(),
        members: Vec::new(),
    });
    draft.packing.push(8);
    state
        .views
        .push(Box::new(Views::new(view.builder, Some(href))));
    let new_type = state.views[index].publish(true);
    let old = state.revision.take();
    drop(state);
    drop(old);
    out.write_unaligned(new_type.cast());
    S_OK
}

unsafe extern "win64" fn save(this: *mut View) -> HRESULT {
    let state = (*this).edit();
    let mut image = match state.draft.revision() {
        Ok(lib) => lib,
        Err(hr) => return hr,
    };
    let external = state.draft.external.clone();
    let path = state.draft.file.clone();
    drop(state);
    // Both on-disk formats lack a mapping for the old schema, SCODE and
    // MOPS fields. Do not silently discard live descriptors or truncate an
    // existing file when persistence would lose metadata.
    if image.metadata.attached.values().any(|m| !m.is_empty())
        || image.types.iter().any(|ty| ty.attr.idl.vt != 0)
    {
        log::warn!("ICreateTypeLib::SaveAllChanges cannot persist schema, IDLDESC, MOPS or SCODE extensions");
        return E_NOTIMPL;
    }
    image.compact_references();
    let bytes = match (*this).owner().format {
        Format::Msft => write::serialize(&image, &external),
        Format::Sltg => legacy::serialize(&image, &external),
    };
    match bytes.and_then(|bytes| write::save(&path, &bytes)) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

fn library_creator() -> *const usize {
    static VTABLE: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            add_type as *const () as usize,
            edit::set_name as *const () as usize,
            edit::set_version as *const () as usize,
            edit::set_guid as *const () as usize,
            edit::set_doc as *const () as usize,
            edit::set_help_file as *const () as usize,
            edit::set_help_context as *const () as usize,
            edit::set_lcid as *const () as usize,
            edit::set_lib_flags as *const () as usize,
            save as *const () as usize,
            edit::delete_type as *const () as usize,
            edit::set_custom as *const () as usize,
            edit::set_help_string_context as *const () as usize,
            edit::set_help_dll as *const () as usize,
        ]
    })
}

fn type_creator() -> *const usize {
    static VTABLE: OnceLock<[usize; 41]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            edit::set_guid as *const () as usize,
            edit::set_type_flags as *const () as usize,
            edit::set_doc as *const () as usize,
            edit::set_help_context as *const () as usize,
            edit::set_version as *const () as usize,
            edit::add_reference as *const () as usize,
            edit::add_function as *const () as usize,
            edit::add_impl as *const () as usize,
            edit::set_impl_flags as *const () as usize,
            edit::set_alignment as *const () as usize,
            edit::set_schema as *const () as usize,
            edit::add_variable as *const () as usize,
            edit::set_function_names as *const () as usize,
            edit::set_variable_name as *const () as usize,
            edit::set_alias as *const () as usize,
            edit::set_entry as *const () as usize,
            edit::set_func_doc as *const () as usize,
            edit::set_var_doc as *const () as usize,
            edit::set_func_context as *const () as usize,
            edit::set_var_context as *const () as usize,
            edit::set_mops as *const () as usize,
            edit::set_idl as *const () as usize,
            edit::layout as *const () as usize,
            edit::delete_func as *const () as usize,
            edit::delete_func_by_id as *const () as usize,
            edit::delete_var as *const () as usize,
            edit::delete_var_by_id as *const () as usize,
            edit::delete_impl as *const () as usize,
            edit::set_custom as *const () as usize,
            edit::set_func_custom as *const () as usize,
            edit::set_param_custom as *const () as usize,
            edit::set_var_custom as *const () as usize,
            edit::set_impl_custom as *const () as usize,
            edit::set_help_string_context as *const () as usize,
            edit::set_func_string_context as *const () as usize,
            edit::set_var_string_context as *const () as usize,
            edit::invalidate as *const () as usize,
            edit::set_name as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests;
