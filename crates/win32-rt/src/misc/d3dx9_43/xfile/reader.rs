// SPDX-License-Identifier: LGPL-2.1-or-later
// ID3DXFile methods and Win64 layouts adapted from Wine 12.0-rc2
// dlls/d3dx9_36/xfile.c and include/d3dx9xof.h.
// Copyright 2011 Dylan Smith, 2012 Christian Costa. See LICENSE-LGPL-2.1.
//! A file owns a template dictionary. Enumerations retain the file and a
//! snapshot of the document, and outstanding data interfaces retain their
//! enumeration. Repeated GetChild calls share one live COM identity.

use super::super::{checked_range, surface_load::Name};
use super::parser::{self, Document};
use super::templates::{self, Templates};
use super::{
    guid, xerr, Guid, Hr, Node, BAD_VALUE, E_NOTIMPL, E_OUTOFMEMORY, FILE_NOT_FOUND, MAX_BYTES,
    MAX_NAME, MAX_NODES, NOT_FOUND, RESOURCE_NOT_FOUND,
};
use crate::com::{name_iid, register_vtable_once, IID_IUnknown};
use crate::types::{E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;
const FILE: Guid = guid("cef08cf9-7b4f-4429-9624-2a690a933201");
const ENUM: Guid = guid("cef08cfc-7b4f-4429-9624-2a690a933201");
const DATA: Guid = guid("cef08cfd-7b4f-4429-9624-2a690a933201");
const BAD_OBJECT: HRESULT = xerr(900);
const NO_MORE_OBJECTS: HRESULT = xerr(915);

#[derive(Clone)]
enum Value {
    File(Arc<Mutex<Arc<Templates>>>),
    Enumeration(usize, Arc<Document>),
    Data(usize, Arc<Node>),
}

impl Value {
    fn iid(&self) -> Guid {
        match self {
            Self::File(_) => FILE,
            Self::Enumeration(..) => ENUM,
            Self::Data(..) => DATA,
        }
    }

    fn parent(&self) -> Option<usize> {
        match self {
            Self::File(_) => None,
            Self::Enumeration(owner, _) | Self::Data(owner, _) => Some(*owner),
        }
    }

    fn identity(&self) -> Option<(usize, usize)> {
        match self {
            Self::Data(owner, node) => Some((*owner, Arc::as_ptr(node) as usize)),
            _ => None,
        }
    }

    fn vtable(&self) -> *const usize {
        static FILE_VT: OnceLock<[usize; 7]> = OnceLock::new();
        static ENUM_VT: OnceLock<[usize; 8]> = OnceLock::new();
        static DATA_VT: OnceLock<[usize; 12]> = OnceLock::new();
        match self {
            Self::File(_) => register_vtable_once(&FILE_VT, || {
                name_iid(FILE, "ID3DXFile");
                [
                    query as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    create_enum as *const () as usize,
                    create_save as *const () as usize,
                    register_templates as *const () as usize,
                    register_enum_templates as *const () as usize,
                ]
            }),
            Self::Enumeration(..) => register_vtable_once(&ENUM_VT, || {
                name_iid(ENUM, "ID3DXFileEnumObject");
                [
                    query as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    get_parent as *const () as usize,
                    child_count as *const () as usize,
                    child as *const () as usize,
                    by_id as *const () as usize,
                    by_name as *const () as usize,
                ]
            }),
            Self::Data(..) => register_vtable_once(&DATA_VT, || {
                name_iid(DATA, "ID3DXFileData");
                [
                    query as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    get_parent as *const () as usize,
                    get_name as *const () as usize,
                    get_id as *const () as usize,
                    lock as *const () as usize,
                    unlock as *const () as usize,
                    get_type as *const () as usize,
                    is_reference as *const () as usize,
                    child_count as *const () as usize,
                    child as *const () as usize,
                ]
            }),
        }
    }
}

// Only the immutable interface slot is exposed to a guest. Resolve "this"
// through the table before borrowing any Rust state. The table owns no
// guest buffers and no table lock is held across parsing or file I/O.
struct Entry {
    _interface: Box<usize>,
    refs: u32,
    value: Value,
}

#[derive(Default)]
struct Objects {
    entries: HashMap<usize, Entry>,
    by_node: HashMap<(usize, usize), usize>,
}

fn objects() -> std::sync::MutexGuard<'static, Objects> {
    static TABLE: OnceLock<Mutex<Objects>> = OnceLock::new();
    TABLE.get_or_init(Default::default).lock().unwrap()
}

impl Objects {
    fn retain(&mut self, key: usize) -> Hr<u32> {
        let entry = self.entries.get_mut(&key).ok_or(BAD_OBJECT)?;
        entry.refs = entry.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        Ok(entry.refs)
    }
}

fn publish(value: Value) -> Hr<Object> {
    let vtable = value.vtable();
    let mut table = objects();
    let identity = value.identity();
    if let Some(key) = identity {
        if let Some(&existing) = table.by_node.get(&key) {
            table.retain(existing)?;
            return Ok(existing as Object);
        }
        table.by_node.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    }
    table.entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    if let Some(owner) = value.parent() {
        table.retain(owner)?;
    }
    let mut slot = Box::new(vtable as usize);
    let interface = std::ptr::from_mut(&mut *slot).cast::<c_void>();
    let key = interface as usize;
    table.entries.insert(
        key,
        Entry {
            _interface: slot,
            refs: 1,
            value,
        },
    );
    if let Some(node) = identity {
        table.by_node.insert(node, key);
    }
    Ok(interface)
}

fn get(this: Object) -> Hr<Value> {
    objects()
        .entries
        .get(&(this as usize))
        .map(|e| e.value.clone())
        .ok_or(BAD_OBJECT)
}

fn file(this: Object) -> Hr<Arc<Mutex<Arc<Templates>>>> {
    match get(this)? {
        Value::File(t) => Ok(t),
        _ => Err(BAD_OBJECT),
    }
}

fn enumeration(this: Object) -> Hr<Arc<Document>> {
    match get(this)? {
        Value::Enumeration(_, doc) => Ok(doc),
        _ => Err(BAD_OBJECT),
    }
}

fn data(this: Object) -> Hr<Arc<Node>> {
    match get(this)? {
        Value::Data(_, node) => Ok(node),
        _ => Err(BAD_OBJECT),
    }
}

fn drop_ref(mut key: usize) -> u32 {
    let mut original = true;
    loop {
        let mut table = objects();
        let Some(entry) = table.entries.get_mut(&key) else {
            return 0;
        };
        entry.refs -= 1;
        if entry.refs != 0 {
            return if original { entry.refs } else { 0 };
        }
        let Some(entry) = table.entries.remove(&key) else {
            return 0;
        };
        if let Some(identity) = entry.value.identity() {
            table.by_node.remove(&identity);
        }
        drop(table);
        original = false;
        // Release our one retained parent even when the guest dropped
        // its own reference to the enumeration or file first.
        match entry.value.parent() {
            Some(parent) => key = parent,
            None => break,
        }
    }
    0
}

fn check<T>(p: *const T, count: usize, write: bool) -> Hr<()> {
    checked_range(p, count, write).map_err(|_| E_POINTER)
}

unsafe fn output(dst: *mut Object, f: impl FnOnce() -> Hr<Object>) -> HRESULT {
    if check(dst, 1, true).is_err() {
        return E_POINTER;
    }
    dst.write_unaligned(null_mut());
    match f() {
        Ok(result) => {
            dst.write_unaligned(result);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write<T>(dst: *mut T, f: impl FnOnce() -> Hr<T>) -> HRESULT {
    if check(dst, 1, true).is_err() {
        return E_POINTER;
    }
    match f() {
        Ok(result) => {
            dst.write_unaligned(result);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe fn create(dst: *mut Object) -> HRESULT {
    output(dst, || publish(Value::File(Default::default())))
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    output(out, || {
        check(iid, 1, false)?;
        let requested = iid.read_unaligned();
        let value = get(this)?;
        if requested != IID_IUnknown && requested != value.iid() {
            return Err(E_NOINTERFACE);
        }
        objects().retain(this as usize)?;
        Ok(this)
    })
}

unsafe extern "win64" fn add_ref(this: Object) -> u32 {
    objects().retain(this as usize).unwrap_or(0)
}

unsafe extern "win64" fn release(this: Object) -> u32 {
    drop_ref(this as usize)
}

unsafe fn snapshot(source: *const u8, length: usize) -> Hr<Vec<u8>> {
    if source.is_null() || length > MAX_BYTES || check(source, length, false).is_err() {
        return Err(BAD_VALUE);
    }
    let mut value = Vec::new();
    value.try_reserve_exact(length).map_err(|_| E_OUTOFMEMORY)?;
    std::ptr::copy_nonoverlapping(source, value.as_mut_ptr(), length);
    value.set_len(length);
    Ok(value)
}

unsafe fn read_source(source: *const c_void, mode: u32) -> Hr<Vec<u8>> {
    if source.is_null() {
        return Err(BAD_VALUE);
    }
    let bytes = match mode {
        0 | 1 => {
            let path = if mode == 0 {
                Name::Ansi(source.cast())
            } else {
                Name::Wide(source.cast())
            };
            path.file_limited(MAX_BYTES).map_err(|hr| {
                if hr == E_OUTOFMEMORY {
                    hr
                } else {
                    FILE_NOT_FOUND
                }
            })?
        }
        2 => {
            // D3DXF_FILELOADRESOURCE has three pointer-sized members.
            check(source.cast::<usize>(), 3, false)?;
            let [module, name, kind] = source.cast::<[usize; 3]>().read_unaligned();
            if name == 0 || kind == 0 {
                return Err(BAD_VALUE);
            }
            Name::Ansi(name as *const u8)
                .resource_types_limited(module as Object, &[kind], MAX_BYTES)
                .map_err(|hr| {
                    if hr == E_OUTOFMEMORY {
                        hr
                    } else {
                        RESOURCE_NOT_FOUND
                    }
                })?
        }
        3 => {
            // D3DXF_FILELOADMEMORY contains a pointer and SIZE_T on Win64.
            check(source.cast::<usize>(), 2, false)?;
            let [ptr, length] = source.cast::<[usize; 2]>().read_unaligned();
            snapshot(ptr as *const u8, length)?
        }
        _ => return Err(BAD_VALUE),
    };
    if bytes.len() > MAX_BYTES {
        return Err(BAD_VALUE);
    }
    Ok(bytes)
}

unsafe extern "win64" fn create_enum(
    this: Object,
    source: *const c_void,
    mode: u32,
    out: *mut Object,
) -> HRESULT {
    output(out, || {
        let templates = file(this)?.lock().unwrap().clone();
        let document = parser::document(&read_source(source, mode)?, templates)?;
        publish(Value::Enumeration(this as usize, Arc::new(document)))
    })
}

unsafe extern "win64" fn create_save(
    this: Object,
    source: *const c_void,
    mode: u32,
    format: u32,
    out: *mut Object,
) -> HRESULT {
    output(out, || {
        file(this)?;
        if source.is_null() || mode > 1 || format > 3 {
            return Err(BAD_VALUE);
        }
        // Like Wine's read-only XOF implementation, this object exposes no
        // writer. In particular do not open or truncate the supplied path.
        log::warn!("ID3DXFile::CreateSaveObject: writing X files is unsupported");
        Err(E_NOTIMPL)
    })
}

fn update(this: Object, f: impl FnOnce(&mut Templates) -> Hr<()>) -> Hr<()> {
    let file = file(this)?;
    let mut state = file.lock().unwrap();
    let mut staged = state.as_ref().clone();
    f(&mut staged)?;
    *state = Arc::new(staged);
    Ok(())
}

unsafe extern "win64" fn register_templates(
    this: Object,
    source: *const u8,
    size: usize,
) -> HRESULT {
    snapshot(source, size)
        .and_then(|bytes| update(this, |t| t.register(&bytes)))
        .err()
        .unwrap_or(S_OK)
}

unsafe extern "win64" fn register_enum_templates(this: Object, source: Object) -> HRESULT {
    if source.is_null() {
        return BAD_VALUE;
    }
    let Ok(doc) = enumeration(source) else {
        log::warn!("ID3DXFile::RegisterEnumTemplates: external enumerators are unsupported");
        return E_NOTIMPL;
    };
    update(this, |t| t.merge(&doc.templates))
        .err()
        .unwrap_or(S_OK)
}

unsafe extern "win64" fn get_parent(this: Object, out: *mut Object) -> HRESULT {
    output(out, || {
        let parent = get(this)?.parent().ok_or(BAD_OBJECT)?;
        objects().retain(parent)?;
        Ok(parent as Object)
    })
}

unsafe extern "win64" fn child_count(this: Object, count: *mut usize) -> HRESULT {
    write(count, || match get(this)? {
        Value::Enumeration(_, doc) => Ok(doc.roots.len()),
        Value::Data(_, node) => Ok(node.children.len()),
        _ => Err(BAD_OBJECT),
    })
}

unsafe extern "win64" fn child(this: Object, id: usize, out: *mut Object) -> HRESULT {
    output(out, || {
        let (parent, node) = match get(this)? {
            Value::Enumeration(_, doc) => (this as usize, doc.roots.get(id).cloned()),
            Value::Data(parent, node) => (parent, node.children.get(id).cloned()),
            _ => return Err(BAD_OBJECT),
        };
        publish(Value::Data(parent, node.ok_or(NO_MORE_OBJECTS)?))
    })
}

unsafe extern "win64" fn by_id(this: Object, id: *const Guid, out: *mut Object) -> HRESULT {
    output(out, || {
        check(id, 1, false)?;
        let doc = enumeration(this)?;
        let node = doc.ids.get(&id.read_unaligned()).ok_or(NOT_FOUND)?;
        publish(Value::Data(this as usize, node.clone()))
    })
}

unsafe fn key(source: *const u8) -> Hr<Vec<u8>> {
    let mut name = Vec::new();
    let mut end = 0;
    for i in 0..=MAX_NAME {
        let address = source.wrapping_add(i);
        if i == end {
            let chunk = (4096 - (address as usize & 4095)).min(MAX_NAME + 1 - i);
            check(address, chunk, false)?;
            end += chunk;
        }
        let c = address.read_unaligned();
        if c == 0 {
            return if name.is_empty() {
                Err(BAD_VALUE)
            } else {
                Ok(name)
            };
        }
        name.push(c);
    }
    Err(BAD_VALUE)
}

unsafe extern "win64" fn by_name(this: Object, name: *const u8, out: *mut Object) -> HRESULT {
    output(out, || {
        let doc = enumeration(this)?;
        let node = doc
            .names
            .get(&key(name)?)
            .and_then(Option::as_ref)
            .ok_or(NOT_FOUND)?;
        publish(Value::Data(this as usize, node.clone()))
    })
}

unsafe extern "win64" fn get_name(this: Object, name: *mut u8, size: *mut usize) -> HRESULT {
    if check(size, 1, true).is_err() {
        return BAD_VALUE;
    }
    let Ok(node) = data(this) else {
        return BAD_OBJECT;
    };
    let required = node.name.len() + 1;
    if !name.is_null() {
        if check(size, 1, false).is_err() {
            return BAD_VALUE;
        }
        let capacity = size.read_unaligned();
        if capacity < required {
            // The unnamed object is a documented special case in Wine's
            // D3DX9 conformance tests. A zero-sized buffer stays untouched.
            if !node.name.is_empty() {
                return BAD_VALUE;
            }
        } else {
            if check(name, required, true).is_err() {
                return BAD_VALUE;
            }
            std::ptr::copy_nonoverlapping(node.name.as_ptr(), name, node.name.len());
            name.add(node.name.len()).write_unaligned(0);
        }
    }
    size.write_unaligned(required);
    S_OK
}

unsafe extern "win64" fn get_id(this: Object, id: *mut Guid) -> HRESULT {
    write(id, || Ok(data(this)?.id))
}

unsafe extern "win64" fn get_type(this: Object, id: *mut Guid) -> HRESULT {
    write(id, || Ok(data(this)?.kind))
}

unsafe extern "win64" fn is_reference(this: Object) -> i32 {
    i32::from(data(this).is_ok_and(|node| node.is_reference))
}

unsafe extern "win64" fn lock(
    this: Object,
    size: *mut usize,
    bytes: *mut *const c_void,
) -> HRESULT {
    if check(size, 1, true).is_err() || check(bytes, 1, true).is_err() {
        return E_POINTER;
    }
    let Ok(node) = data(this) else {
        return BAD_OBJECT;
    };
    size.write_unaligned(node.data.len());
    bytes.write_unaligned(if node.data.is_empty() {
        null()
    } else {
        node.data.as_ptr().cast()
    });
    S_OK
}

unsafe extern "win64" fn unlock(this: Object) -> HRESULT {
    // Immutable bytes remain pinned until the last interface release.
    // D3DX permits repeated Lock and Unlock, even before the first Lock.
    data(this).err().unwrap_or(S_OK)
}

// Hierarchy user-data callbacks receive an independently retainable
// ID3DXFileData. Preserve the whole visible subtree for GetEnum/lookup.
pub(super) fn for_node(node: &Arc<Node>) -> Hr<Object> {
    let templates = match node.dictionary.get() {
        Some(templates) => templates.clone(),
        None => templates::standard()?.clone(),
    };
    let mut document = Document::new(templates);
    document.roots.push(node.clone());
    let mut pending = vec![node];
    let mut visited = 0;
    while let Some(current) = pending.pop() {
        visited += 1;
        if visited > MAX_NODES || current.children.len() > MAX_NODES - visited {
            return Err(BAD_VALUE);
        }
        if !current.is_reference {
            document.index(current)?;
            pending
                .try_reserve(current.children.len())
                .map_err(|_| E_OUTOFMEMORY)?;
            pending.extend(&current.children);
        }
    }
    let file = publish(Value::File(Arc::new(Mutex::new(
        document.templates.clone(),
    ))))?;
    let enumeration = publish(Value::Enumeration(file as usize, Arc::new(document)));
    drop_ref(file as usize);
    let enumeration = enumeration?;
    let result = publish(Value::Data(enumeration as usize, node.clone()));
    drop_ref(enumeration as usize);
    result
}

#[cfg(test)]
mod tests {
    use super::super::{data_for_node, mesh_document, D3DXFileCreate, PARSE_ERROR};
    use super::*;

    unsafe fn make_file() -> Object {
        let mut bytes = [0xccu8; 10];
        let out = bytes.as_mut_ptr().add(1).cast::<Object>();
        assert_eq!(D3DXFileCreate(out), S_OK);
        assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
        let object = out.read_unaligned();
        assert!(!object.is_null());
        object
    }

    unsafe fn from_memory(file: Object, bytes: &[u8], out: *mut Object) -> HRESULT {
        let mut data = [0xccu8; 18];
        let memory = data.as_mut_ptr().add(1);
        memory
            .cast::<[usize; 2]>()
            .write_unaligned([bytes.as_ptr() as usize, bytes.len()]);
        let hr = create_enum(file, memory.cast(), 3, out);
        assert_eq!((data[0], data[17]), (0xcc, 0xcc));
        hr
    }

    unsafe fn method(this: Object, slot: usize) -> usize {
        this.cast::<*const usize>()
            .read_unaligned()
            .add(slot)
            .read_unaligned()
    }

    #[test]
    fn template_registration_is_transactional_and_scoped_to_each_file() {
        const CUSTOM: &[u8] = b"xof 0302txt 0064 template Packet { <34565678-3030-4949-8080-1023456789ab> WORD version; DWORD n; array SWORD pairs[n][2]; STRING label; }";
        const INPUT: &[u8] = br#"xof 0303txt 0032Packet Object {1; 2; -2,3,4,5; "info";}"#;
        unsafe {
            let a = make_file();
            let b = make_file();
            let mut object = null_mut();
            assert_eq!(from_memory(a, INPUT, &mut object), PARSE_ERROR);
            assert!(object.is_null());
            let mut invalid = CUSTOM.to_vec();
            invalid.extend_from_slice(b"template Bad {<bad-guid>}");
            assert_eq!(
                register_templates(a, invalid.as_ptr(), invalid.len()),
                PARSE_ERROR
            );
            assert_eq!(from_memory(a, INPUT, &mut object), PARSE_ERROR);
            let register: unsafe extern "win64" fn(Object, *const u8, usize) -> HRESULT =
                std::mem::transmute(method(a, 5));
            assert_eq!(register(a, CUSTOM.as_ptr(), CUSTOM.len()), S_OK);
            assert_eq!(from_memory(a, INPUT, &mut object), S_OK);
            let mut other = object;
            assert_eq!(from_memory(b, INPUT, &mut other), PARSE_ERROR);
            assert!(other.is_null());
            assert_eq!(register_enum_templates(b, object), S_OK);
            assert_eq!(from_memory(b, INPUT, &mut other), S_OK);
            assert_eq!(release(object), 0);
            assert_eq!(release(a), 0);

            let mut item = null_mut();
            assert_eq!(child(other, 0, &mut item), S_OK);
            assert_eq!(release(b), 1);
            assert_eq!(release(other), 1);
            let mut size = 0;
            let mut bytes = null();
            assert_eq!(unlock(item), S_OK);
            let get: unsafe extern "win64" fn(Object, *mut usize, *mut *const c_void) -> HRESULT =
                std::mem::transmute(method(item, 6));
            assert_eq!(get(item, &mut size, &mut bytes), S_OK);
            assert_eq!(size, 22);
            let p = bytes.cast::<u8>();
            assert_eq!(p.cast::<u16>().read_unaligned(), 1);
            assert_eq!(p.add(2).cast::<u32>().read_unaligned(), 2);
            assert_eq!(p.add(6).cast::<[i16; 4]>().read_unaligned(), [-2, 3, 4, 5]);
            let label = p.add(14).cast::<*const i8>().read_unaligned();
            assert_eq!(std::ffi::CStr::from_ptr(label).to_bytes(), b"info");
            assert_eq!(get(item, &mut size, &mut bytes), S_OK);
            assert_eq!(p, bytes.cast::<u8>());
            assert_eq!(unlock(item), S_OK);
            assert_eq!(unlock(item), S_OK);
            assert_eq!(release(item), 0);
            assert!(get_invalid(other));
            assert!(get_invalid(b));
        }
    }

    fn get_invalid(this: Object) -> bool {
        matches!(get(this), Err(BAD_OBJECT))
    }

    #[test]
    fn identities_references_ids_and_names_survive_early_parent_release() {
        const SOURCE: &[u8] = br#"xof 0303txt 0032
            template Item { <ed05d4f1-45e5-4d7c-bb61-f45ecc664f30> DWORD n; [...] }
            Item Object { <fadfe754-c25b-47c3-9f53-db70f54f8220> 9; }
            Item { 1; {Object} }"#;
        unsafe {
            let file = make_file();
            let mut en = null_mut();
            assert_eq!(from_memory(file, SOURCE, &mut en), S_OK);
            let mut again = null_mut();
            for (value, iid) in [(file, FILE), (en, ENUM)] {
                assert_eq!(query(value, &iid, &mut again), S_OK);
                assert_eq!(again, value);
                release(again);
                assert_eq!(query(value, &IID_IUnknown, &mut again), S_OK);
                assert_eq!(again, value);
                release(again);
                assert_eq!(query(value, &DATA, &mut again), E_NOINTERFACE);
                assert!(again.is_null());
            }
            let mut nbuf = [0x77u8; 10];
            let size = nbuf.as_mut_ptr().add(1).cast::<usize>();
            let count: unsafe extern "win64" fn(Object, *mut usize) -> HRESULT =
                std::mem::transmute(method(en, 4));
            assert_eq!(count(en, size), S_OK);
            assert_eq!(size.read_unaligned(), 2);
            assert_eq!(get_parent(en, &mut again), S_OK);
            assert_eq!(file, again);
            assert_eq!(release(again), 2);
            let mut named = null_mut();
            let mut unnamed = null_mut();
            let mut reference = null_mut();
            assert_eq!(child(en, 0, &mut named), S_OK);
            assert_eq!(child(en, 1, &mut unnamed), S_OK);
            assert_eq!(child(en, usize::MAX, &mut again), NO_MORE_OBJECTS);
            assert!(again.is_null());
            let mut id = Guid::ZERO;
            assert_eq!(get_id(named, &mut id), S_OK);
            assert_eq!(id, guid("fadfe754-c25b-47c3-9f53-db70f54f8220"));
            assert_eq!(by_id(en, &id, &mut again), S_OK);
            assert_eq!(again, named);
            assert_eq!(release(again), 1);
            assert_eq!(by_name(en, c"Object".as_ptr().cast(), &mut again), S_OK);
            assert_eq!(again, named);
            assert_eq!(release(again), 1);
            assert_eq!(
                by_name(en, c"missing".as_ptr().cast(), &mut again),
                NOT_FOUND
            );
            assert!(again.is_null());
            assert_eq!(get_id(unnamed, &mut id), S_OK);
            assert_eq!(id, Guid::ZERO);
            let mut text = [0xccu8; 12];
            assert_eq!(get_name(named, null_mut(), null_mut()), BAD_VALUE);
            assert_eq!(get_name(named, null_mut(), size), S_OK);
            assert_eq!(size.read_unaligned(), 7);
            size.write_unaligned(3);
            assert_eq!(get_name(named, text.as_mut_ptr(), size), BAD_VALUE);
            assert_eq!((size.read_unaligned(), text[0]), (3, 0xcc));
            size.write_unaligned(0);
            assert_eq!(get_name(unnamed, text.as_mut_ptr(), size), S_OK);
            assert_eq!((size.read_unaligned(), text[0]), (1, 0xcc));
            assert_eq!(get_name(unnamed, text.as_mut_ptr(), size), S_OK);
            assert_eq!(text[0], 0);
            let child_at: unsafe extern "win64" fn(Object, usize, *mut Object) -> HRESULT =
                std::mem::transmute(method(unnamed, 11));
            assert_eq!(child_at(unnamed, 0, &mut reference), S_OK);
            assert_ne!(reference, named);
            assert_eq!((is_reference(named), is_reference(reference)), (0, 1));
            assert_eq!(release(file), 1);
            assert_eq!(release(named), 0);
            assert_eq!(release(unnamed), 0);
            assert_eq!(release(en), 1);
            assert_eq!(get_parent(reference, &mut again), S_OK);
            assert_eq!(again, en);
            assert_eq!(release(again), 1);
            let mut raw = [0x77u8; 18];
            let id = raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(get_type(reference, id), S_OK);
            assert_eq!(
                id.read_unaligned(),
                guid("ed05d4f1-45e5-4d7c-bb61-f45ecc664f30")
            );
            assert_eq!((raw[0], raw[17]), (0x77, 0x77));
            size.write_unaligned(text.len());
            assert_eq!(get_name(reference, text.as_mut_ptr(), size), S_OK);
            assert_eq!(&text[..8], b"Object\0\xcc");
            assert_eq!((nbuf[0], nbuf[9]), (0x77, 0x77));
            assert_eq!(release(reference), 0);
            assert!(get_invalid(file));
        }
    }

    #[test]
    fn invalid_sources_and_writer_mode_do_not_publish_objects() {
        unsafe {
            assert_eq!(D3DXFileCreate(null_mut()), E_POINTER);
            let this = make_file();
            let input = b"unused\0";
            let mut out = this;
            assert_eq!(create_enum(this, null(), 3, &mut out), BAD_VALUE);
            assert!(out.is_null());
            assert_eq!(
                create_enum(this, input.as_ptr().cast(), 4, &mut out),
                BAD_VALUE
            );
            let memory = [input.as_ptr() as usize, MAX_BYTES + 1];
            assert_eq!(
                create_enum(this, memory.as_ptr().cast(), 3, &mut out),
                BAD_VALUE
            );
            assert!(out.is_null());
            assert_eq!(register_templates(this, null(), 16), BAD_VALUE);
            assert_eq!(register_templates(this, 1usize as *const u8, 16), BAD_VALUE);
            assert_eq!(register_enum_templates(this, null_mut()), BAD_VALUE);
            assert_eq!(
                create_save(this, input.as_ptr().cast(), 0, 1, &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());
            assert_eq!(release(this), 0);
        }
    }

    #[test]
    fn detached_callback_enumeration_keeps_its_complete_template_dictionary() {
        let roots = mesh_document(
            b"xof 0303txt 0032
            template Extra {<64594c2f-7747-4df5-a6e2-6555841470b7> DWORD value;}
            Frame { Extra child {42;} }
            template Later {<92aaae11-ad92-4e96-804b-97fc206d1b66> Extra; WORD;}
        ",
        )
        .unwrap();
        let data = data_for_node(&roots[0].children[0]).unwrap();
        drop(roots);
        unsafe {
            let mut en = null_mut();
            assert_eq!(get_parent(data, &mut en), S_OK);
            assert_eq!(release(data), 0);
            let file = make_file();
            let mut result = null_mut();
            let bytes = b"xof 0303txt 0032Later {88;;7;}";
            assert_eq!(from_memory(file, bytes, &mut result), PARSE_ERROR);
            assert_eq!(register_enum_templates(file, en), S_OK);
            assert_eq!(release(en), 0);
            assert_eq!(from_memory(file, bytes, &mut result), S_OK);
            assert_eq!(release(file), 1);
            let mut item = null_mut();
            assert_eq!(child(result, 0, &mut item), S_OK);
            assert_eq!(release(result), 1);
            let mut size = 0;
            let mut raw = null();
            assert_eq!(lock(item, &mut size, &mut raw), S_OK);
            assert_eq!(size, 6);
            assert_eq!(raw.cast::<[u8; 6]>().read_unaligned(), [88, 0, 0, 0, 7, 0]);
            assert_eq!(unlock(item), S_OK);
            assert_eq!(release(item), 0);
        }
    }

    #[test]
    fn callback_data_retains_nested_objects_after_the_parser_returns() {
        let roots = mesh_document(b"xof 0303txt 0032Frame root { Mesh child {0;;0;;} }").unwrap();
        let item = data_for_node(&roots[0]).unwrap();
        drop(roots);
        unsafe {
            let mut en = null_mut();
            assert_eq!(get_parent(item, &mut en), S_OK);
            assert_eq!(release(item), 0);
            let mut nested = null_mut();
            assert_eq!(by_name(en, c"child".as_ptr().cast(), &mut nested), S_OK);
            assert_eq!(release(en), 1);
            let mut value = Guid::ZERO;
            assert_eq!(get_type(nested, &mut value), S_OK);
            assert_eq!(value, super::super::MESH);
            assert_eq!(release(nested), 0);
        }
    }
}
