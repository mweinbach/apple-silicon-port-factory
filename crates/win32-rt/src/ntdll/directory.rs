//! NT object directories and symbolic links in the guest namespace.
//! Record contracts and enumeration semantics from Wine 12.0-rc2
//! dlls/ntdll/unix/sync.c, tests/om.c and include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999 Alexandre Julliard,
//! 1999-2000 Juergen Schmied, 2003 Eric Pouech and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Filesystem links are unrelated. The target is a counted NT object
//! name and is never opened as a host path.

use super::{
    registry::{counted, read, wide, writable, write},
    sync_objects::{find_named, OBJ_CASE_INSENSITIVE},
    OBJ_INHERIT, OBJ_OPENIF, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_MORE_ENTRIES,
    STATUS_NOT_SUPPORTED, STATUS_NO_MORE_ENTRIES, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_PATH_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH, STATUS_PRIVILEGE_NOT_HELD,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{
    handles::{self, KObject},
    thread,
    types::{HANDLE, NTSTATUS},
};
use std::{
    any::Any,
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

const SYNTAX_BAD: NTSTATUS = 0xc000_003bu32 as i32;
const NAME_TOO_LONG: NTSTATUS = 0xc000_0106u32 as i32;
const BASE: &str = r"\BaseNamedObjects";
const SESSION_BASE: &str = r"\Sessions\1\BaseNamedObjects";
const ROOTS: &[&str] = &[r"\", BASE, r"\Sessions", r"\Sessions\1", SESSION_BASE];
const LINKS: &[(&str, &str)] = &[
    (r"\BaseNamedObjects\Local", SESSION_BASE),
    (r"\BaseNamedObjects\Global", BASE),
];
const DIRECTORY_QUERY: u32 = 1;
const DIRECTORY_TRAVERSE: u32 = 2;
const DIRECTORY_CREATE_OBJECT: u32 = 4;
const DIRECTORY_CREATE_SUBDIRECTORY: u32 = 8;

type Names = HashMap<String, Arc<dyn KObject>>;

// A named entry is distinct from a handle. A restricted open references
// the same node as the creator but retains its own access mask.
struct Node {
    full: String,
    target: Option<String>,
    fixed: bool,
    parent: Option<Arc<Node>>,
    references: AtomicUsize,
}

struct Object {
    node: Arc<Node>,
    grant: u32,
}

fn key(name: &str) -> &str {
    name.strip_prefix(r"\BaseNamedObjects\").unwrap_or(name)
}

fn join(parent: &str, leaf: &str) -> String {
    format!("{}\\{}", parent.trim_end_matches('\\'), leaf)
}

pub(super) fn granted_access(obj: &dyn KObject) -> Option<u32> {
    obj.as_any().downcast_ref::<Object>().map(|value| value.grant)
}

impl KObject for Object {
    fn type_name(&self) -> &'static str {
        if self.node.target.is_some() {
            "SymbolicLink"
        } else {
            "Directory"
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        let mut current = Some(&*self.node);
        while let Some(node) = current {
            node.references.fetch_add(1, Ordering::AcqRel);
            current = node.parent.as_deref();
        }
    }
    fn on_handle_close(&self) {
        let mut current = Some(&*self.node);
        while let Some(node) = current {
            if node.references.fetch_sub(1, Ordering::AcqRel) == 1 && !node.fixed {
                let mut names = thread::defer_lock(handles::named_objects());
                let index = key(&node.full);
                if node.references.load(Ordering::Acquire) == 0
                    && names
                        .get(index)
                        .and_then(|v| v.as_any().downcast_ref::<Object>())
                        .is_some_and(|v| std::ptr::eq(&*v.node, node))
                {
                    names.remove(index);
                }
            }
            current = node.parent.as_deref();
        }
    }
    fn has_open_handles(&self) -> bool {
        self.node.fixed || self.node.references.load(Ordering::Acquire) != 0
    }
}

pub(super) fn name(obj: &dyn KObject) -> Option<String> {
    let obj = obj.as_any().downcast_ref::<Object>()?;
    (!obj.node.full.starts_with('\0')).then(|| obj.node.full.clone())
}

fn get(h: HANDLE, link: bool, right: u32) -> Result<Arc<Object>, NTSTATUS> {
    let Some(obj) = handles::get_as::<Object>(h) else {
        return Err(
            if handles::get(h).is_some()
                || h == handles::CURRENT_PROCESS
                || h == handles::CURRENT_THREAD
            {
                STATUS_OBJECT_TYPE_MISMATCH
            } else {
                STATUS_INVALID_HANDLE
            },
        );
    };
    if obj.node.target.is_some() != link {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    if obj.grant & right != right {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(obj)
}

/// Relative names from the wait, section and completion APIs use the
/// existing Win32 object table only in the session's base directory.
pub(super) fn base_root(root: HANDLE, create: bool) -> Result<(), NTSTATUS> {
    let rights = if create {
        DIRECTORY_CREATE_OBJECT
    } else {
        DIRECTORY_TRAVERSE
    };
    let obj = get(root, false, rights)?;
    if obj.node.full != BASE {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

fn resolve(names: &Names, full: &str, ignore_case: bool) -> Result<Option<Arc<Node>>, NTSTATUS> {
    let equals = |name: &str| full == name || (ignore_case && full.eq_ignore_ascii_case(name));
    let fixed = ROOTS
        .iter()
        .find(|&&root| equals(root))
        .map(|&root| (if root == SESSION_BASE { BASE } else { root }, None))
        .or_else(|| {
            LINKS
                .iter()
                .find(|(name, _)| equals(name))
                .map(|&(name, target)| (name, Some(target.to_owned())))
        });
    if let Some((full, target)) = fixed {
        return Ok(Some(Arc::new(Node {
            full: full.to_owned(),
            target,
            fixed: true,
            parent: None,
            references: AtomicUsize::new(0),
        })));
    }
    let Some(object) = find_named(names, key(full), ignore_case) else {
        return Ok(None);
    };
    let item = object
        .as_any()
        .downcast_ref::<Object>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    Ok(Some(item.node.clone()))
}

struct Attributes {
    flags: u32,
    root: Option<Arc<Object>>,
    text: String,
}

impl Attributes {
    unsafe fn parse(attr: *const c_void) -> Result<Self, NTSTATUS> {
        if attr.is_null() {
            return Ok(Self {
                flags: 0,
                root: None,
                text: String::new(),
            });
        }
        let bytes = read::<48>(attr.cast())?;
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != 48 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        if flags & 0x10 != 0 {
            return Err(STATUS_PRIVILEGE_NOT_HELD);
        }
        if flags & !(OBJ_OPENIF | OBJ_INHERIT | OBJ_CASE_INSENSITIVE | 0x100) != 0
            || bytes[32..].iter().any(|&v| v != 0)
        {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let address = usize::from_le_bytes(bytes[16..24].try_into().unwrap());
        let text = if address == 0 {
            String::new()
        } else {
            counted(address as *const UNICODE_STRING, false)?
        };
        if text.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as HANDLE;
        let root = if root.is_null() {
            if !text.is_empty() && !text.starts_with('\\') {
                return Err(SYNTAX_BAD);
            }
            None
        } else {
            if text.starts_with('\\') {
                return Err(SYNTAX_BAD);
            }
            Some(get(root, false, 0)?)
        };
        Ok(Self { flags, root, text })
    }
}

fn parent_and_leaf<'a>(
    names: &Names,
    root: Option<&Arc<Node>>,
    text: &'a str,
    ignore_case: bool,
    links: &mut usize,
) -> Result<(Arc<Node>, &'a str), NTSTATUS> {
    let mut parent = if let Some(root) = root {
        root.clone()
    } else {
        resolve(names, r"\", false)?.unwrap()
    };
    let parts = if root.is_some() {
        text
    } else {
        text.strip_prefix('\\').ok_or(SYNTAX_BAD)?
    };
    let mut parts = parts.split('\\');
    let leaf = parts.next_back().unwrap();
    for segment in parts {
        if segment.is_empty() {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        let mut child = resolve(names, &join(&parent.full, segment), ignore_case)?
            .ok_or(STATUS_OBJECT_PATH_NOT_FOUND)?;
        if let Some(target) = child.target.as_deref() {
            child = follow(names, target, ignore_case, links)?;
        }
        parent = child;
    }
    if leaf.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    Ok((parent, leaf))
}

fn follow(
    names: &Names,
    target: &str,
    ignore_case: bool,
    links: &mut usize,
) -> Result<Arc<Node>, NTSTATUS> {
    if *links >= 16 || !target.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    }
    *links += 1;
    if target == r"\" {
        return Ok(resolve(names, target, false)?.unwrap());
    }
    let (parent, leaf) = parent_and_leaf(names, None, target, ignore_case, links)?;
    let entry = resolve(names, &join(&parent.full, leaf), ignore_case)?
        .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
    if let Some(next) = entry.target.as_deref() {
        return follow(names, next, ignore_case, links);
    }
    Ok(entry)
}

fn acquire(
    attrs: Attributes,
    access: u32,
    create: bool,
    link: bool,
    target: Option<String>,
) -> Result<(HANDLE, NTSTATUS), NTSTATUS> {
    static ANONYMOUS: AtomicUsize = AtomicUsize::new(0);
    if access & 0x0100_0000 != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    let all = if link { 0x000f_0001 } else { 0x000f_000f };
    let mut grant = access & all;
    if access & 0x1200_0000 != 0 {
        grant = all;
    }
    if access & 0x8000_0000 != 0 {
        grant |= 0x20001;
    }
    if access & 0x4000_0000 != 0 {
        grant |= if link { 0x20000 } else { 0x2000c };
    }
    if access & 0x2000_0000 != 0 {
        grant |= if link { 0x20001 } else { 0x20002 };
    }

    let ignore_case = attrs.flags & OBJ_CASE_INSENSITIVE != 0;
    let mut names = thread::defer_lock(handles::named_objects());
    let (parent, full, found) = if attrs.text.is_empty() {
        if let Some(root) = attrs.root {
            (None, root.node.full.clone(), Some(root.node.clone()))
        } else if create {
            (
                None,
                format!("\0{}", ANONYMOUS.fetch_add(1, Ordering::Relaxed)),
                None,
            )
        } else {
            return Err(SYNTAX_BAD);
        }
    } else if attrs.text == r"\" {
        (None, attrs.text, resolve(&names, r"\", false)?)
    } else {
        let (parent, leaf) = parent_and_leaf(
            &names,
            attrs.root.as_ref().map(|o| &o.node),
            &attrs.text,
            ignore_case,
            &mut 0,
        )?;
        let full = join(&parent.full, leaf);
        if full.encode_utf16().count() > 32766 || full.matches('\\').count() > 256 {
            return Err(NAME_TOO_LONG);
        }
        let mut entry = resolve(&names, &full, ignore_case)?;
        if !link && attrs.flags & 0x100 == 0 {
            if let Some(name) = entry.as_ref().and_then(|n| n.target.as_deref()) {
                entry = Some(follow(&names, name, ignore_case, &mut 0)?);
            }
        }
        if create && entry.is_none() {
            let required = if link {
                DIRECTORY_CREATE_OBJECT
            } else {
                DIRECTORY_CREATE_SUBDIRECTORY
            };
            if attrs
                .root
                .as_ref()
                .is_some_and(|root| root.grant & required == 0)
            {
                return Err(STATUS_ACCESS_DENIED);
            }
        }
        (Some(parent), full, entry)
    };
    let (node, status) = if let Some(node) = found {
        if node.target.is_some() != link {
            return Err(STATUS_OBJECT_TYPE_MISMATCH);
        }
        if create && attrs.flags & OBJ_OPENIF == 0 {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        (
            node,
            if create {
                STATUS_OBJECT_NAME_EXISTS
            } else {
                STATUS_SUCCESS
            },
        )
    } else {
        if !create {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        let node = Arc::new(Node {
            full,
            target,
            parent,
            references: AtomicUsize::new(0),
            fixed: false,
        });
        if node.parent.is_some() {
            names.insert(
                key(&node.full).to_owned(),
                Arc::new(Object {
                    node: node.clone(),
                    grant: 0,
                }),
            );
        }
        (node, STATUS_SUCCESS)
    };
    let flags = if attrs.flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    Ok((
        handles::insert_with_flags(Arc::new(Object { node, grant }), flags),
        status,
    ))
}

unsafe fn connect(
    output: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    create: bool,
    link: bool,
    target: *const UNICODE_STRING,
) -> NTSTATUS {
    if let Err(e) = writable(output.cast(), 8) {
        return e;
    }
    if !create && attr.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let attrs = match Attributes::parse(attr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let target = if create && link {
        match counted(target, false) {
            Err(e) => return e,
            Ok(v) if v.is_empty() || v.contains('\0') => return STATUS_INVALID_PARAMETER,
            Ok(v) => Some(v),
        }
    } else {
        None
    };
    let (handle, status) = match acquire(attrs, access, create, link, target) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = write(output.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return e;
    }
    status
}

pub unsafe extern "win64" fn NtCreateDirectoryObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, true, false, std::ptr::null())
}
pub unsafe extern "win64" fn NtOpenDirectoryObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, false, false, std::ptr::null())
}
pub unsafe extern "win64" fn NtCreateSymbolicLinkObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    target: *const UNICODE_STRING,
) -> NTSTATUS {
    connect(output, access, attributes, true, true, target)
}
pub unsafe extern "win64" fn NtOpenSymbolicLinkObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, false, true, std::ptr::null())
}

pub unsafe extern "win64" fn NtQuerySymbolicLinkObject(
    handle: HANDLE,
    target: *mut UNICODE_STRING,
    length: *mut u32,
) -> NTSTATUS {
    let desc = match read::<16>(target.cast()) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let object = match get(handle, true, 1) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let cap = u16::from_le_bytes(desc[2..4].try_into().unwrap()) as usize;
    let ptr = usize::from_le_bytes(desc[8..].try_into().unwrap()) as *mut u8;
    let mut bytes = wide(object.node.target.as_deref().unwrap());
    let len = bytes.len() as u16;
    bytes.extend([0, 0]);
    if !length.is_null() {
        if let Err(e) = write(length.cast(), &(bytes.len() as u32).to_le_bytes()) {
            return e;
        }
    }
    if cap < bytes.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if let Err(e) = writable(target.cast(), 2)
        .and_then(|_| write(ptr, &bytes))
        .and_then(|_| write(target.cast(), &len.to_le_bytes()))
    {
        return e;
    }
    STATUS_SUCCESS
}

fn children(parent: &str) -> BTreeMap<String, &'static str> {
    let mut entries = BTreeMap::new();
    let mut insert = |full: &str, kind: &'static str| {
        if let Some((directory, leaf)) = full.rsplit_once('\\') {
            if !leaf.is_empty() && directory == parent.trim_end_matches('\\') {
                entries.insert(leaf.to_owned(), kind);
            }
        }
    };
    for name in ROOTS {
        insert(name, "Directory");
    }
    for (link, _) in LINKS {
        insert(link, "SymbolicLink");
    }
    let names = thread::defer_lock(handles::named_objects());
    for (name, obj) in names.iter() {
        if !obj.has_open_handles() {
            continue;
        }
        if let Some(item) = obj.as_any().downcast_ref::<Object>() {
            insert(&item.node.full, item.type_name());
        } else if parent == BASE
            && !name.contains(['\\', '\0'])
            && name.encode_utf16().count() <= 32766
        {
            insert(
                &join(BASE, name),
                super::nt_canonical_object_type_name(obj.type_name()),
            );
        }
    }
    entries
}

pub unsafe extern "win64" fn NtQueryDirectoryObject(
    handle: HANDLE,
    output: *mut c_void,
    size: u32,
    single: u8,
    restart: u8,
    context: *mut u32,
    returned: *mut u32,
) -> NTSTATUS {
    let obj = match get(handle, false, DIRECTORY_QUERY) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if writable(context.cast(), 4).is_err()
        || (!returned.is_null() && writable(returned.cast(), 4).is_err())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let index = if restart != 0 {
        0
    } else {
        match read(context.cast()).map(u32::from_le_bytes) {
            Ok(v) => v as usize,
            Err(e) => return e,
        }
    };
    let entries = children(&obj.node.full);
    let mut records = Vec::new();
    let mut used = 32usize; // terminal pair of zero UNICODE_STRINGs
    let mut status = if index >= entries.len() {
        STATUS_NO_MORE_ENTRIES
    } else {
        STATUS_SUCCESS
    };
    let capacity = size as usize;
    let mut needed = None;
    for (name, kind) in entries.iter().skip(index) {
        let mut name = wide(name);
        let mut kind = wide(kind);
        name.extend([0, 0]);
        kind.extend([0, 0]);
        let next = used + 32 + name.len() + kind.len();
        if next > capacity {
            if single != 0 {
                needed = Some(next);
                status = STATUS_BUFFER_TOO_SMALL;
            } else {
                status = STATUS_MORE_ENTRIES;
            }
            break;
        }
        records.push([name, kind]);
        used = next;
        if single != 0 {
            break;
        }
    }
    if capacity >= 32 {
        let out = output.cast::<u8>();
        if let Err(e) = writable(out, used) {
            return e;
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(used).is_err() {
            return super::STATUS_NO_MEMORY;
        }
        bytes.resize(used, 0u8);
        let mut pool = (records.len() + 1) * 32;
        for (i, text) in records.iter().flatten().enumerate() {
            let desc = &mut bytes[16 * i..16 * i + 16];
            desc[..2].copy_from_slice(&((text.len() - 2) as u16).to_le_bytes());
            desc[2..4].copy_from_slice(&(text.len() as u16).to_le_bytes());
            desc[8..].copy_from_slice(&(out as usize + pool).to_le_bytes());
            bytes[pool..pool + text.len()].copy_from_slice(text);
            pool += text.len();
        }
        if let Err(e) = write(out, &bytes) {
            return e;
        }
    }
    if !returned.is_null() {
        if let Err(e) = write(
            returned.cast(),
            &(needed.unwrap_or(used) as u32).to_le_bytes(),
        ) {
            return e;
        }
    }
    if status >= 0 {
        if let Err(e) = write(
            context.cast(),
            &((index + records.len()) as u32).to_le_bytes(),
        ) {
            return e;
        }
    }
    status
}

pub unsafe extern "win64" fn NtMakePermanentObject(handle: HANDLE) -> NTSTATUS {
    if handles::get(handle).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    // The guest token has no SeCreatePermanentPrivilege.
    STATUS_PRIVILEGE_NOT_HELD
}

pub unsafe extern "win64" fn NtMakeTemporaryObject(handle: HANDLE) -> NTSTATUS {
    let Some(obj) = handles::get(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    if let Some(v) = obj.as_any().downcast_ref::<Object>() {
        if v.node.fixed || v.grant & 0x10000 == 0 {
            return STATUS_ACCESS_DENIED;
        }
        // These objects are temporary from creation. The last close
        // removes the name, even if a transient handle-cache Arc lives on.
        return STATUS_SUCCESS;
    }
    STATUS_NOT_SUPPORTED
}

pub unsafe extern "win64" fn NtOpenPrivateNamespace(
    output: *mut HANDLE,
    _access: u32,
    attributes: *const c_void,
    descriptor: *const c_void,
) -> NTSTATUS {
    if let Err(e) = writable(output.cast(), 8) {
        return e;
    }
    if let Err(e) = Attributes::parse(attributes) {
        return e;
    }
    let header = match read::<16>(descriptor.cast()) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let version = u32::from_le_bytes(header[..4].try_into().unwrap());
    let count = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let size = u32::from_le_bytes(header[8..12].try_into().unwrap());
    let flags = u32::from_le_bytes(header[12..].try_into().unwrap());
    if version != 1 || flags & !1 != 0 || size < 16 || count > (size - 16) / 8 {
        return STATUS_INVALID_PARAMETER;
    }
    if !crate::kernel32::memory::guest_io_accessible(descriptor as usize, size as usize, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    // An ordinary named directory cannot stand in for a namespace
    // identified by a boundary descriptor. No private namespace exists.
    STATUS_OBJECT_NAME_NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn with_name<T>(name: &str, use_name: impl FnOnce(*const UNICODE_STRING) -> T) -> T {
        let mut text: Vec<_> = name.encode_utf16().collect();
        let len = (text.len() * 2) as u16;
        use_name(&UNICODE_STRING {
            len,
            max: len,
            buf: text.as_mut_ptr(),
        })
    }
    fn with_attr<T>(root: HANDLE, name: &str, use_attr: impl FnOnce(*const c_void) -> T) -> T {
        with_name(name, |name| {
            let words = [48usize, root as usize, name as usize, 0x40, 0, 0];
            use_attr(words.as_ptr().cast())
        })
    }

    #[test]
    fn local_lookup_rights_relative_objects_and_lifetime() {
        unsafe {
            let mut base = null_mut();
            with_attr(null_mut(), r"\Sessions\1\BaseNamedObjects", |attrs| {
                assert_eq!(
                    NtOpenDirectoryObject(&mut base, 0xf000f, attrs),
                    STATUS_SUCCESS
                );
            });
            with_attr(base, "NT-Directory-Test", |attrs| {
                let mut directory = null_mut();
                assert_eq!(NtCreateDirectoryObject(&mut directory, 0xf000f, attrs), 0);
                assert_eq!(NtMakePermanentObject(directory), STATUS_PRIVILEGE_NOT_HELD);
                assert_eq!(NtMakeTemporaryObject(directory), 0);
                let mut second = null_mut();
                assert_eq!(
                    NtCreateDirectoryObject(&mut second, 1, attrs),
                    STATUS_OBJECT_NAME_COLLISION
                );
                assert!(second.is_null());
                assert_eq!(NtOpenDirectoryObject(&mut second, 1, attrs), 0);
                assert_eq!(NtMakeTemporaryObject(second), STATUS_ACCESS_DENIED);
                assert!(handles::close(second));
                let mut link = null_mut();
                with_attr(directory, "Alias", |a| {
                    with_name(SESSION_BASE, |target| {
                        assert_eq!(NtCreateSymbolicLinkObject(&mut link, 1, a, target), 0);
                        assert_eq!(NtOpenDirectoryObject(&mut second, 1, a), 0);
                        assert_eq!(name(&*handles::get(second).unwrap()).as_deref(), Some(BASE));
                        assert!(handles::close(second));
                    })
                });
                assert!(handles::close(directory));
                // A live child keeps its parent visible.
                assert_eq!(NtOpenDirectoryObject(&mut second, 1, attrs), 0);
                assert!(handles::close(second));
                assert!(handles::close(link));
                assert_eq!(
                    NtOpenDirectoryObject(&mut second, 1, attrs),
                    STATUS_OBJECT_NAME_NOT_FOUND
                );
            });
            with_attr(base, "RelativeEvent", |attrs| {
                let (mut first, mut second) = (null_mut(), null_mut());
                assert_eq!(
                    super::super::NtCreateEvent(&mut first, 0x1f0003, attrs, 0, 1),
                    0
                );
                assert_eq!(super::super::NtOpenEvent(&mut second, 0x1f0003, attrs), 0);
                assert!(Arc::ptr_eq(
                    &handles::get(first).unwrap(),
                    &handles::get(second).unwrap()
                ));
                assert!(handles::close(first));
                assert!(handles::close(second));
            });
            assert!(handles::close(base));
        }
    }

    #[test]
    fn empty_and_short_directory_records_are_bounded() {
        unsafe {
            let (mut directory, mut link) = (null_mut(), null_mut());
            assert_eq!(
                NtCreateDirectoryObject(&mut directory, 0xf000f, std::ptr::null()),
                0
            );
            let mut data = [0xeau8; 200];
            let out = data.as_mut_ptr().add(1);
            let (mut context, mut size) = (99u32, 0u32);
            assert_eq!(
                NtQueryDirectoryObject(directory, out.cast(), 32, 1, 1, &mut context, &mut size),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!((context, size), (99, 32));
            assert_eq!(data[1..33], [0; 32]);
            with_attr(directory, "xyz", |attrs| {
                with_name(BASE, |target| {
                    assert_eq!(NtCreateSymbolicLinkObject(&mut link, 1, attrs, target), 0);
                })
            });
            let expected = 64 + 8 + 26;
            assert_eq!(
                NtQueryDirectoryObject(directory, out.cast(), 31, 1, 1, &mut context, &mut size),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!((context, size), (99, expected));
            assert_eq!(
                NtQueryDirectoryObject(
                    directory,
                    out.cast(),
                    expected,
                    1,
                    1,
                    &mut context,
                    &mut size
                ),
                0
            );
            assert_eq!((context, size), (1, expected));
            assert_eq!(
                out.add(8).cast::<usize>().read_unaligned(),
                out as usize + 64
            );
            assert_eq!(
                out.add(24).cast::<usize>().read_unaligned(),
                out as usize + 72
            );
            assert_eq!(data[33..65], [0; 32]);
            assert_eq!((data[0], data[99]), (0xea, 0xea));
            let mut target = UNICODE_STRING {
                len: 99,
                max: 1,
                buf: out.cast(),
            };
            assert_eq!(
                NtQuerySymbolicLinkObject(link, &mut target, &mut size),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size as usize, wide(BASE).len() + 2);
            assert_eq!(target.len, 99);
            target.max = size as u16;
            assert_eq!(NtQuerySymbolicLinkObject(link, &mut target, &mut size), 0);
            assert_eq!(counted(&target, false).unwrap(), BASE);
            assert_eq!(
                out.add(target.len as usize).cast::<u16>().read_unaligned(),
                0
            );
            assert!(handles::close(link));
            assert!(handles::close(directory));
        }
    }
}
