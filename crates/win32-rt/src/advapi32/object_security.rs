//! Security descriptors for guest registry keys, service records, files and
//! local synchronization objects. These are process-local metadata. They
//! never grant host file privileges or change the host ACL or ownership.
//!
//! Contract and allocation layout from Wine 12.0-rc2 dlls/advapi32/security.c,
//! dlls/kernelbase/{security,registry}.c, dlls/sechost/service.c and
//! include/{aclapi,accctrl,winnt}.h. Copyright the Wine project authors,
//! including Marcus Meissner, Juergen Schmied and Robert Reif.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    descriptor, guest_io as io, pack_relative_parts, parse_acl_bytes, serialize_acl,
    token_primary_group_sid, token_user_sid, ParsedAce, ServiceEntry, ServiceHandleObj,
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, ACL_REVISION, ERROR_INVALID_SECURITY_DESCR,
    SE_DACL_DEFAULTED, SE_DACL_PRESENT, SE_GROUP_DEFAULTED, SE_OWNER_DEFAULTED, TRUSTEE_IS_NAME,
    TRUSTEE_IS_SID,
};
use crate::kernel32::file;
use crate::types::{err::*, BOOL, HANDLE, LPCSTR, LPCWSTR};
use crate::{handles, heap};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::unix::fs::MetadataExt;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, Weak};

const SE_FILE_OBJECT: u32 = 1;
const SE_SERVICE: u32 = 2;
const SE_REGISTRY_KEY: u32 = 4;
const SE_KERNEL_OBJECT: u32 = 6;
const OWNER: u32 = 1;
const GROUP: u32 = 2;
const DACL: u32 = 4;
const SACL: u32 = 8;
const PROTECTED: u32 = 0x8000_0000;
const UNPROTECTED: u32 = 0x2000_0000;
const SE_DACL_PROTECTED: u16 = 0x1000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const ERROR_INVALID_OWNER: u32 = 1307;
const ERROR_INVALID_PRIMARY_GROUP: u32 = 1308;
const ERROR_BAD_PROVIDER: u32 = 1204;

const ACTRL_ACCESS_ALLOWED: u32 = 1;
const ACTRL_ACCESS_DENIED: u32 = 2;
const ACTRL_ACCESS_PROTECTED: u32 = 1;
const OBJECT_INHERIT_ACE: u8 = 0x01;
const CONTAINER_INHERIT_ACE: u8 = 0x02;
const NO_PROPAGATE_INHERIT_ACE: u8 = 0x04;
const INHERIT_ONLY_ACE: u8 = 0x08;
const INHERITED_ACE: u8 = 0x10;
const INHERIT_BITS: u8 =
    OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | NO_PROPAGATE_INHERIT_ACE | INHERIT_ONLY_ACE;
const CREATOR_OWNER_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
const CREATOR_GROUP_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 1, 0, 0, 0];
const FILE_GENERIC_MAP: [u32; 4] = [0x0012_0089, 0x0012_0116, 0x0012_00a0, 0x001f_01ff];
const KEY_GENERIC_MAP: [u32; 4] = [0x0002_0019, 0x0002_0006, 0x0002_0019, 0x000f_003f];
const TREE_SEC_INFO_SET: u32 = 1;
const TREE_SEC_INFO_RESET: u32 = 2;
const TREE_SEC_INFO_RESET_KEEP_EXPLICIT: u32 = 3;
const PROGRESS_CANCEL_OPERATION: u32 = 4;
const MAX_TREE_NODES: usize = 4096;

#[repr(C)]
struct ActrlTrustee {
    multiple: *mut u8,
    operation: u32,
    form: u32,
    kind: u32,
    padding: u32,
    name: *mut u8,
}

#[repr(C)]
struct ActrlAccessEntry {
    trustee: ActrlTrustee,
    access_flags: u32,
    access: u32,
    prov_specific_access: u32,
    inheritance: u32,
    inherit_property: *mut u8,
}

#[repr(C)]
struct ActrlAccessEntryList {
    count: u32,
    padding: u32,
    entries: *mut ActrlAccessEntry,
}

#[repr(C)]
struct ActrlPropertyEntry {
    property: *mut u8,
    access_entry_list: *mut ActrlAccessEntryList,
    list_flags: u32,
    padding: u32,
}

#[repr(C)]
struct ActrlAlist {
    count: u32,
    padding: u32,
    property_access_list: *mut ActrlPropertyEntry,
}

const _: () = {
    assert!(std::mem::size_of::<ActrlTrustee>() == 32);
    assert!(std::mem::offset_of!(ActrlTrustee, name) == 24);
    assert!(std::mem::size_of::<ActrlAccessEntry>() == 56);
    assert!(std::mem::offset_of!(ActrlAccessEntry, access_flags) == 32);
    assert!(std::mem::offset_of!(ActrlAccessEntry, inherit_property) == 48);
    assert!(std::mem::size_of::<ActrlAccessEntryList>() == 16);
    assert!(std::mem::size_of::<ActrlPropertyEntry>() == 24);
    assert!(std::mem::size_of::<ActrlAlist>() == 16);
};

fn access(info: u32, writing: bool) -> Result<u32, u32> {
    if info & SACL != 0 {
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    let flags = if writing { PROTECTED | UNPROTECTED } else { 0 };
    if info & !(OWNER | GROUP | DACL | flags) != 0
        || info & 7 == 0
        || info & flags != 0 && (info & DACL == 0 || info & flags == flags)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !writing {
        return Ok(READ_CONTROL);
    }
    let mut required = 0;
    if info & (OWNER | GROUP) != 0 {
        required |= WRITE_OWNER;
    }
    if info & DACL != 0 {
        required |= WRITE_DAC;
    }
    Ok(required)
}

/// USER32 window stations and desktops use the same descriptor rights.
pub(crate) fn user_object_access(info: u32, writing: bool) -> Result<u32, u32> {
    access(info, writing)
}

fn authorize(mask: u32, needed: u32) -> Result<(), u32> {
    let have = if mask & 0xe000_0000 != 0 {
        mask | READ_CONTROL
    } else {
        mask
    };
    if have & (0x1000_0000 | 0x0200_0000) == 0 && have & needed != needed {
        Err(ERROR_ACCESS_DENIED)
    } else {
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Security {
    control: u16,
    parts: [Vec<u8>; 4],
}

impl Default for Security {
    fn default() -> Self {
        Self {
            control: SE_OWNER_DEFAULTED | SE_GROUP_DEFAULTED | SE_DACL_PRESENT | SE_DACL_DEFAULTED,
            parts: [
                token_user_sid(),
                token_primary_group_sid(),
                Vec::new(),
                super::TOKEN_DEFAULT_DACL.to_vec(),
            ],
        }
    }
}

impl Security {
    pub(crate) fn read(sd: *const u8, info: u32) -> Result<Self, u32> {
        access(info, true)?;
        if sd.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (control, parts) = descriptor::read_parts(sd).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
        if info & OWNER != 0 && parts[0] != token_user_sid() {
            return Err(ERROR_INVALID_OWNER);
        }
        if info & GROUP != 0
            && !super::token_default_groups()
                .iter()
                .any(|(sid, attrs)| *sid == parts[1] && attrs & super::SE_GROUP_INTEGRITY == 0)
        {
            return Err(ERROR_INVALID_PRIMARY_GROUP);
        }
        if info & DACL != 0 && control & SE_DACL_PRESENT == 0 {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        Ok(Self { control, parts })
    }

    pub(crate) fn merge(&mut self, info: u32, other: &Self) {
        for (field, flag, mask) in [
            (0, OWNER, SE_OWNER_DEFAULTED),
            (1, GROUP, SE_GROUP_DEFAULTED),
            (
                3,
                DACL,
                SE_DACL_PRESENT | SE_DACL_DEFAULTED | SE_DACL_PROTECTED,
            ),
        ] {
            if info & flag != 0 {
                self.control = self.control & !mask | other.control & mask;
                self.parts[field].clone_from(&other.parts[field]);
            }
        }
        if info & PROTECTED != 0 {
            self.control |= SE_DACL_PROTECTED;
        } else if info & UNPROTECTED != 0 {
            self.control &= !SE_DACL_PROTECTED;
        }
    }

    pub(crate) fn selected(&self, info: u32) -> Vec<u8> {
        let mut only = Self {
            control: 0,
            parts: Default::default(),
        };
        only.merge(info, self);
        pack_relative_parts(only.control, &only.parts, &[0, 1, 3])
    }
}

// Birth time distinguishes a recreated file even when the inode was recycled.
// Metadata follows renames and hardlinks, and is never written to disk.
#[derive(Hash, PartialEq, Eq)]
struct FileId(u64, u64, std::time::SystemTime);
static FILES: LazyLock<Mutex<HashMap<FileId, Security>>> = LazyLock::new(Default::default);
type KernelEntry = (Weak<dyn handles::KObject>, Security);
static OBJECTS: Mutex<Vec<KernelEntry>> = Mutex::new(Vec::new());

enum Object {
    File(FileId, bool),
    Service(Arc<ServiceEntry>),
    Key(HANDLE),
    NamedKey(String),
    Kernel(Arc<dyn handles::KObject>),
}

impl Object {
    fn file(meta: std::fs::Metadata) -> Result<Self, u32> {
        if !meta.is_dir() && !meta.is_file() {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let birth = meta.created().map_err(|_| ERROR_NOT_SUPPORTED)?;
        Ok(Self::File(
            FileId(meta.dev(), meta.ino(), birth),
            meta.is_dir(),
        ))
    }

    fn handle(handle: HANDLE, kind: u32, required: u32) -> Result<Self, u32> {
        if handle.is_null() {
            return Err(ERROR_INVALID_HANDLE);
        }
        match kind {
            SE_FILE_OBJECT => {
                let file = file::get_file(handle).ok_or(ERROR_INVALID_HANDLE)?;
                if !matches!(file.kind, file::FileKind::Disk | file::FileKind::Dir) {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                authorize(file.access, required)?;
                Self::file(file.file().metadata().map_err(io::io_error)?)
            }
            SE_REGISTRY_KEY => Ok(Self::Key(handle)),
            SE_SERVICE => {
                let obj =
                    handles::get_as::<ServiceHandleObj>(handle).ok_or(ERROR_INVALID_HANDLE)?;
                authorize(obj.access, required)?;
                Ok(Self::Service(obj.entry.clone()))
            }
            SE_KERNEL_OBJECT => {
                if file::get_file(handle).is_some() {
                    return Self::handle(handle, SE_FILE_OBJECT, required);
                }
                let obj = handles::get(handle).ok_or(ERROR_INVALID_HANDLE)?;
                if let Some(token) = obj.as_any().downcast_ref::<super::TokenObj>() {
                    authorize(token.access, required)?;
                } else if !obj.as_any().is::<handles::Event>()
                    && !obj.as_any().is::<handles::Semaphore>()
                    && !obj.as_any().is::<handles::MutexObj>()
                {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                Ok(Self::Kernel(obj))
            }
            _ => Err(ERROR_NOT_SUPPORTED),
        }
    }

    unsafe fn named(raw: *const u8, wide: bool, kind: u32, required: u32) -> Result<Self, u32> {
        let name = io::name(raw, wide, 32768)?;
        if name.is_empty() {
            return Err(ERROR_INVALID_NAME);
        }
        match kind {
            SE_FILE_OBJECT => {
                let host = io::local_path(&name, required != READ_CONTROL)?;
                Self::file(host.symlink_metadata().map_err(io::io_error)?)
            }
            SE_REGISTRY_KEY => {
                let (root, rest) = name.split_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
                let root = match root.to_ascii_uppercase().as_str() {
                    "CLASSES_ROOT" => 0,
                    "CURRENT_USER" => 1,
                    "MACHINE" => 2,
                    "USERS" => 3,
                    _ => return Err(ERROR_INVALID_PARAMETER),
                };
                let base = super::resolve_key_with_access(
                    (super::HKEY_CLASSES_ROOT + root) as HANDLE,
                    required,
                )?;
                Ok(Self::NamedKey(super::join_reg_path(&base, rest)))
            }
            SE_SERVICE => super::services()
                .lock()
                .unwrap()
                .get(&name.to_ascii_lowercase())
                .cloned()
                .map(Self::Service)
                .ok_or(super::ERROR_SERVICE_DOES_NOT_EXIST),
            _ => Err(ERROR_NOT_SUPPORTED),
        }
    }

    fn run(self, info: u32, update: Option<Security>) -> Result<Security, u32> {
        let mutate = |value: &mut Security| {
            if let Some(changes) = &update {
                value.merge(info, changes);
            }
            value.clone()
        };
        match self {
            Self::Service(entry) => {
                let mut slot = entry.security.lock().unwrap();
                Ok(mutate(slot.get_or_insert_with(Security::default)))
            }
            Self::File(id, _) => {
                let mut files = FILES.lock().unwrap();
                if update.is_none() {
                    return Ok(files.get(&id).cloned().unwrap_or_default());
                }
                if files.len() >= 4096 && !files.contains_key(&id) {
                    return Err(ERROR_NOT_ENOUGH_QUOTA);
                }
                Ok(mutate(files.entry(id).or_default()))
            }
            Self::Kernel(obj) => {
                let weak = Arc::downgrade(&obj);
                let mut table = OBJECTS.lock().unwrap();
                table.retain(|(k, _)| k.strong_count() != 0);
                if let Some((_, value)) = table.iter_mut().find(|(k, _)| k.ptr_eq(&weak)) {
                    Ok(mutate(value))
                } else {
                    let value = mutate(&mut Security::default());
                    if update.is_some() {
                        table.push((weak, value.clone()));
                    }
                    Ok(value)
                }
            }
            key => {
                let mut registry = super::registry().lock().unwrap();
                let name = match key {
                    Self::Key(handle) => {
                        super::resolve_key_with_access(handle, access(info, update.is_some())?)?
                    }
                    Self::NamedKey(name) => name,
                    _ => unreachable!(),
                };
                if !registry.keys.contains_key(&name) {
                    return Err(ERROR_FILE_NOT_FOUND);
                }
                if update.is_none() {
                    return Ok(registry
                        .metadata
                        .get(&name)
                        .and_then(|record| record.security.clone())
                        .unwrap_or_default());
                }
                let value = mutate(
                    registry
                        .metadata
                        .entry(name.clone())
                        .or_default()
                        .security
                        .get_or_insert_with(Security::default),
                );
                registry.record_write(&name);
                let fired = registry.take_triggered(&[&name], super::REG_NOTIFY_CHANGE_SECURITY);
                drop(registry);
                super::signal_reg_events(fired);
                Ok(value)
            }
        }
    }

    unsafe fn query(
        self,
        info: u32,
        buffer: *mut u8,
        capacity: u32,
        size: *mut u32,
    ) -> Result<(), u32> {
        io::output(size)?;
        let data = self.run(info, None)?.selected(info);
        let need = data.len() as u32;
        if !buffer.is_null() && capacity >= need {
            io::check(buffer as usize, data.len(), true)?;
        }
        io::write(size.cast(), &need.to_le_bytes())?;
        if buffer.is_null() || capacity < need {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        io::write(buffer, &data)
    }
}

pub unsafe extern "win64" fn GetFileSecurityA(
    name: LPCSTR,
    info: u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> BOOL {
    io::boolean(
        access(info, false)
            .and_then(|mask| Object::named(name, false, SE_FILE_OBJECT, mask))
            .and_then(|object| object.query(info, out, capacity, size)),
    )
}

pub unsafe extern "win64" fn GetFileSecurityW(
    name: LPCWSTR,
    info: u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> BOOL {
    io::boolean(
        access(info, false)
            .and_then(|mask| Object::named(name.cast(), true, SE_FILE_OBJECT, mask))
            .and_then(|object| object.query(info, out, capacity, size)),
    )
}

pub unsafe extern "win64" fn GetKernelObjectSecurity(
    handle: HANDLE,
    info: u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> BOOL {
    io::boolean(
        access(info, false)
            .and_then(|mask| Object::handle(handle, SE_KERNEL_OBJECT, mask))
            .and_then(|object| object.query(info, out, capacity, size)),
    )
}

pub unsafe extern "win64" fn QueryServiceObjectSecurity(
    handle: HANDLE,
    info: u32,
    out: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> BOOL {
    io::boolean(
        access(info, false)
            .and_then(|mask| Object::handle(handle, SE_SERVICE, mask))
            .and_then(|object| object.query(info, out, capacity, size)),
    )
}

pub unsafe extern "win64" fn RegGetKeySecurity(
    handle: HANDLE,
    info: u32,
    out: *mut u8,
    size: *mut u32,
) -> u32 {
    io::status(access(info, false).and_then(|mask| {
        let object = Object::handle(handle, SE_REGISTRY_KEY, mask)?;
        let capacity = u32::from_le_bytes(io::read(size.cast())?);
        object.query(info, out, capacity, size)
    }))
}

fn update(object: Object, info: u32, sd: *const u8) -> Result<(), u32> {
    let value = Security::read(sd, info)?;
    object.run(info, Some(value)).map(|_| ())
}

pub unsafe extern "win64" fn SetFileSecurityA(name: LPCSTR, info: u32, sd: *const u8) -> BOOL {
    io::boolean(
        access(info, true)
            .and_then(|mask| Object::named(name, false, SE_FILE_OBJECT, mask))
            .and_then(|object| update(object, info, sd)),
    )
}

pub unsafe extern "win64" fn SetFileSecurityW(name: LPCWSTR, info: u32, sd: *const u8) -> BOOL {
    io::boolean(
        access(info, true)
            .and_then(|mask| Object::named(name.cast(), true, SE_FILE_OBJECT, mask))
            .and_then(|object| update(object, info, sd)),
    )
}

pub unsafe extern "win64" fn SetKernelObjectSecurity(
    handle: HANDLE,
    info: u32,
    sd: *const u8,
) -> BOOL {
    io::boolean(
        access(info, true)
            .and_then(|mask| Object::handle(handle, SE_KERNEL_OBJECT, mask))
            .and_then(|object| update(object, info, sd)),
    )
}

pub unsafe extern "win64" fn SetServiceObjectSecurity(
    handle: HANDLE,
    info: u32,
    sd: *const u8,
) -> BOOL {
    io::boolean(
        access(info, true)
            .and_then(|mask| Object::handle(handle, SE_SERVICE, mask))
            .and_then(|object| update(object, info, sd)),
    )
}

pub unsafe extern "win64" fn RegSetKeySecurity(handle: HANDLE, info: u32, sd: *const u8) -> u32 {
    io::status(access(info, true).and_then(|mask| {
        if sd.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        update(Object::handle(handle, SE_REGISTRY_KEY, mask)?, info, sd)
    }))
}

type Part = *mut c_void;
type Out = *mut Part;

// The component pointers borrow from the LocalFree-compatible output buffer.
// Wine accepts NULL for the buffer slot if all requested components were
// supplied. This leaves no separately recoverable base pointer for LocalFree.
unsafe fn publish(object: Object, info: u32, fields: [Out; 4], sd: Out) -> Result<(), u32> {
    if !sd.is_null() {
        io::output(sd)?;
    }
    for (ptr, bit) in fields.into_iter().zip([OWNER, GROUP, SACL, DACL]) {
        if !ptr.is_null() {
            io::output(ptr)?;
        } else if sd.is_null() && info & bit != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    let data = object.run(info, None)?.selected(info);
    let base = heap::alloc(data.len(), false).cast::<u8>();
    if base.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), base, data.len());
    for (field, bytes) in fields.into_iter().zip(data[4..20].chunks_exact(4)) {
        if !field.is_null() {
            let offset = u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
            let pointer = if offset == 0 {
                null_mut()
            } else {
                base.add(offset)
            };
            io::write(field.cast(), &(pointer as usize).to_le_bytes())?;
        }
    }
    if !sd.is_null() {
        io::write(sd.cast(), &(base as usize).to_le_bytes())?;
    }
    Ok(())
}

fn build_applied_security(info: u32, fields: [Part; 4]) -> Result<Security, u32> {
    // Build an absolute descriptor in private storage and use the same
    // snapshot validation as SetFileSecurity, including a present NULL DACL.
    let mut sd = [0u8; 40];
    sd[0] = 1;
    if info & DACL != 0 {
        sd[2] = SE_DACL_PRESENT as u8;
    }
    for (i, field) in fields.into_iter().enumerate() {
        if info & [OWNER, GROUP, SACL, DACL][i] != 0 {
            sd[8 + 8 * i..16 + 8 * i].copy_from_slice(&(field as usize).to_le_bytes());
        }
    }
    Security::read(sd.as_ptr(), info)
}

fn apply(object: Object, info: u32, fields: [Part; 4]) -> Result<(), u32> {
    let value = build_applied_security(info, fields)?;
    object.run(info, Some(value)).map(|_| ())
}

pub unsafe extern "win64" fn GetSecurityInfo(
    handle: HANDLE,
    kind: u32,
    info: u32,
    owner: Out,
    group: Out,
    dacl: Out,
    sacl: Out,
    sd: Out,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::handle(handle, kind, mask))
            .and_then(|object| publish(object, info, [owner, group, sacl, dacl], sd)),
    )
}

pub unsafe extern "win64" fn SetSecurityInfo(
    handle: HANDLE,
    kind: u32,
    info: u32,
    owner: Part,
    group: Part,
    dacl: Part,
    sacl: Part,
) -> u32 {
    io::status(
        access(info, true)
            .and_then(|mask| Object::handle(handle, kind, mask))
            .and_then(|object| apply(object, info, [owner, group, sacl, dacl])),
    )
}

pub unsafe extern "win64" fn GetNamedSecurityInfoA(
    name: LPCSTR,
    kind: u32,
    info: u32,
    owner: Out,
    group: Out,
    dacl: Out,
    sacl: Out,
    sd: Out,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::named(name, false, kind, mask))
            .and_then(|object| publish(object, info, [owner, group, sacl, dacl], sd)),
    )
}

pub unsafe extern "win64" fn GetNamedSecurityInfoW(
    name: LPCWSTR,
    kind: u32,
    info: u32,
    owner: Out,
    group: Out,
    dacl: Out,
    sacl: Out,
    sd: Out,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::named(name.cast(), true, kind, mask))
            .and_then(|object| publish(object, info, [owner, group, sacl, dacl], sd)),
    )
}

pub unsafe extern "win64" fn SetNamedSecurityInfoA(
    name: LPCSTR,
    kind: u32,
    info: u32,
    owner: Part,
    group: Part,
    dacl: Part,
    sacl: Part,
) -> u32 {
    io::status(
        access(info, true)
            .and_then(|mask| Object::named(name, false, kind, mask))
            .and_then(|object| apply(object, info, [owner, group, sacl, dacl])),
    )
}

pub unsafe extern "win64" fn SetNamedSecurityInfoW(
    name: LPCWSTR,
    kind: u32,
    info: u32,
    owner: Part,
    group: Part,
    dacl: Part,
    sacl: Part,
) -> u32 {
    io::status(
        access(info, true)
            .and_then(|mask| Object::named(name.cast(), true, kind, mask))
            .and_then(|object| apply(object, info, [owner, group, sacl, dacl])),
    )
}

fn sid_to_account_name(data: &[u8]) -> Option<(String, u32)> {
    if data == token_user_sid() {
        let name = crate::process::get_env("USERNAME").filter(|n| !n.is_empty())?;
        return Some((name, 1)); // TRUSTEE_IS_USER
    }
    let (name, domain, usage) = super::names::known_sid(data)?;
    let full = if domain.is_empty() {
        name.to_owned()
    } else {
        format!(r"{domain}\{name}")
    };
    Some((full, usage))
}

unsafe fn encode_account_string(text: &str, wide: bool) -> Result<Vec<u8>, u32> {
    let units = crate::strings::to_wide_z(text);
    if wide {
        Ok(units.into_iter().flat_map(u16::to_le_bytes).collect())
    } else {
        Ok(crate::kernel32::string::wide_to_mb(0, 0, &units, None)?.0)
    }
}

unsafe fn build_actrl_access(value: &Security, wide: bool) -> Result<*mut c_void, u32> {
    let list_flags = if value.control & SE_DACL_PROTECTED != 0 {
        ACTRL_ACCESS_PROTECTED
    } else {
        0
    };
    if value.parts[3].is_empty() {
        // NULL DACL: one whole-object property entry with a NULL access entry list.
        let total = std::mem::size_of::<ActrlAlist>() + std::mem::size_of::<ActrlPropertyEntry>();
        let base = heap::alloc(total, true).cast::<u8>();
        if base.is_null() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let prop = base.add(std::mem::size_of::<ActrlAlist>()).cast::<ActrlPropertyEntry>();
        base.cast::<ActrlAlist>().write_unaligned(ActrlAlist {
            count: 1,
            padding: 0,
            property_access_list: prop,
        });
        prop.write_unaligned(ActrlPropertyEntry {
            property: null_mut(),
            access_entry_list: null_mut(),
            list_flags,
            padding: 0,
        });
        return Ok(base.cast());
    }

    let (_, aces) = parse_acl_bytes(value.parts[3].as_ptr())?;
    struct EntryData {
        form: u32,
        kind: u32,
        payload: Vec<u8>,
        access_flags: u32,
        access: u32,
        inheritance: u32,
    }
    let mut rows = Vec::with_capacity(aces.len());
    for ace in &aces {
        let access_flags = match ace.ace_type {
            ACCESS_ALLOWED_ACE_TYPE | 5 => ACTRL_ACCESS_ALLOWED,
            ACCESS_DENIED_ACE_TYPE | 6 => ACTRL_ACCESS_DENIED,
            other => {
                log::warn!("GetSecurityInfoEx: unsupported DACL ACE type {other}");
                return Err(ERROR_NOT_SUPPORTED);
            }
        };
        let (sid, mask) = match ace.ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE => (ace.sid.as_slice(), ace.mask),
            5 | 6 => {
                let spec = super::trustee::object_ace(ace)?;
                (spec.sid, spec.mask)
            }
            _ => unreachable!(),
        };
        let (form, kind, payload) = if let Some((name, usage)) = sid_to_account_name(sid) {
            (TRUSTEE_IS_NAME, usage, encode_account_string(&name, wide)?)
        } else {
            (TRUSTEE_IS_SID, 0, sid.to_vec())
        };
        rows.push(EntryData {
            form,
            kind,
            payload,
            access_flags,
            access: mask,
            inheritance: (ace.ace_flags & 0x1f) as u32,
        });
    }

    let header_len = std::mem::size_of::<ActrlAlist>()
        + std::mem::size_of::<ActrlPropertyEntry>()
        + std::mem::size_of::<ActrlAccessEntryList>();
    let entries_len = rows
        .len()
        .checked_mul(std::mem::size_of::<ActrlAccessEntry>())
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut total = header_len
        .checked_add(entries_len)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut offsets = Vec::with_capacity(rows.len());
    for row in &rows {
        let off = total.next_multiple_of(8);
        total = off
            .checked_add(row.payload.len())
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        offsets.push(off);
    }

    let base = heap::alloc(total, true).cast::<u8>();
    if base.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let prop_ptr = base
        .add(std::mem::size_of::<ActrlAlist>())
        .cast::<ActrlPropertyEntry>();
    let list_ptr = base
        .add(std::mem::size_of::<ActrlAlist>() + std::mem::size_of::<ActrlPropertyEntry>())
        .cast::<ActrlAccessEntryList>();
    let entries_ptr = if rows.is_empty() {
        null_mut()
    } else {
        base.add(header_len).cast::<ActrlAccessEntry>()
    };

    base.cast::<ActrlAlist>().write_unaligned(ActrlAlist {
        count: 1,
        padding: 0,
        property_access_list: prop_ptr,
    });
    prop_ptr.write_unaligned(ActrlPropertyEntry {
        property: null_mut(),
        access_entry_list: list_ptr,
        list_flags,
        padding: 0,
    });
    list_ptr.write_unaligned(ActrlAccessEntryList {
        count: rows.len() as u32,
        padding: 0,
        entries: entries_ptr,
    });

    for (idx, (row, off)) in rows.into_iter().zip(offsets).enumerate() {
        let payload_ptr = base.add(off);
        if !row.payload.is_empty() {
            std::ptr::copy_nonoverlapping(row.payload.as_ptr(), payload_ptr, row.payload.len());
        }
        entries_ptr.add(idx).write_unaligned(ActrlAccessEntry {
            trustee: ActrlTrustee {
                multiple: null_mut(),
                operation: 0,
                form: row.form,
                kind: row.kind,
                padding: 0,
                name: payload_ptr,
            },
            access_flags: row.access_flags,
            access: row.access,
            prov_specific_access: 0,
            inheritance: row.inheritance,
            inherit_property: null_mut(),
        });
    }
    Ok(base.cast())
}

// Extended local security queries marshal OWNER/GROUP names and whole-object
// DACL ACTRL_ACCESS lists into LocalFree-compatible buffers. Property-specific
// names belong only to Active Directory (SE_DS_OBJECT) and are rejected here.
#[allow(clippy::too_many_arguments)]
unsafe fn extended(
    object: Object,
    info: u32,
    wide: bool,
    provider: *const u8,
    property: *const u8,
    access_out: Out,
    owner: Out,
    group: Out,
) -> Result<(), u32> {
    if !provider.is_null() && !io::name(provider, wide, 32768)?.is_empty() {
        return Err(ERROR_BAD_PROVIDER);
    }
    if !property.is_null() {
        let prop = io::name(property, wide, 32768)?;
        if !prop.is_empty() {
            log::warn!(
                "GetSecurityInfoEx: property-specific security ({prop}) is not supported for non-DS objects"
            );
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    if info & DACL != 0 {
        io::output(access_out)?;
    }
    for (index, slot) in [owner, group].into_iter().enumerate() {
        if info & (1 << index) != 0 {
            io::output(slot)?;
        }
    }
    let value = object.run(info, None)?;
    let mut name_outputs = Vec::new();
    for (index, slot) in [owner, group].into_iter().enumerate() {
        if info & (1 << index) == 0 {
            continue;
        }
        let (name, _) = sid_to_account_name(&value.parts[index]).ok_or(super::ERROR_NONE_MAPPED)?;
        name_outputs.push((slot, encode_account_string(&name, wide)?));
    }
    let mut ready = Vec::new();
    let free_all = |items: Vec<(Out, *mut c_void)>| {
        for (_, item) in items {
            heap::free(item);
        }
    };
    if info & DACL != 0 {
        let actrl = build_actrl_access(&value, wide)?;
        ready.push((access_out, actrl));
    }
    for (slot, data) in name_outputs {
        let ptr = heap::alloc(data.len(), false);
        if ptr.is_null() {
            free_all(ready);
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast(), data.len());
        ready.push((slot, ptr));
    }
    let mut iter = ready.into_iter();
    while let Some((slot, ptr)) = iter.next() {
        if let Err(e) = io::write(slot.cast(), &(ptr as usize).to_le_bytes()) {
            // Free only allocations not yet handed to caller slots.
            heap::free(ptr);
            for (_, item) in iter {
                heap::free(item);
            }
            return Err(e);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn GetNamedSecurityInfoExA(
    name: LPCSTR,
    kind: u32,
    info: u32,
    provider: LPCSTR,
    property: LPCSTR,
    access_out: Out,
    _audit: Out,
    owner: *mut *mut u8,
    group: *mut *mut u8,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::named(name, false, kind, mask))
            .and_then(|object| {
                extended(
                    object,
                    info,
                    false,
                    provider,
                    property,
                    access_out,
                    owner.cast(),
                    group.cast(),
                )
            }),
    )
}

pub unsafe extern "win64" fn GetNamedSecurityInfoExW(
    name: LPCWSTR,
    kind: u32,
    info: u32,
    provider: LPCWSTR,
    property: LPCWSTR,
    access_out: Out,
    _audit: Out,
    owner: *mut *mut u16,
    group: *mut *mut u16,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::named(name.cast(), true, kind, mask))
            .and_then(|object| {
                extended(
                    object,
                    info,
                    true,
                    provider.cast(),
                    property.cast(),
                    access_out,
                    owner.cast(),
                    group.cast(),
                )
            }),
    )
}

pub unsafe extern "win64" fn GetSecurityInfoExA(
    handle: HANDLE,
    kind: u32,
    info: u32,
    provider: LPCSTR,
    property: LPCSTR,
    access_out: Out,
    _audit: Out,
    owner: *mut *mut u8,
    group: *mut *mut u8,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::handle(handle, kind, mask))
            .and_then(|object| {
                extended(
                    object,
                    info,
                    false,
                    provider,
                    property,
                    access_out,
                    owner.cast(),
                    group.cast(),
                )
            }),
    )
}

pub unsafe extern "win64" fn GetSecurityInfoExW(
    handle: HANDLE,
    kind: u32,
    info: u32,
    provider: LPCWSTR,
    property: LPCWSTR,
    access_out: Out,
    _audit: Out,
    owner: *mut *mut u16,
    group: *mut *mut u16,
) -> u32 {
    io::status(
        access(info, false)
            .and_then(|mask| Object::handle(handle, kind, mask))
            .and_then(|object| {
                extended(
                    object,
                    info,
                    true,
                    provider.cast(),
                    property.cast(),
                    access_out,
                    owner.cast(),
                    group.cast(),
                )
            }),
    )
}

fn map_generic_rights(mask: u32, map: [u32; 4]) -> u32 {
    let mut out = mask;
    for (i, specific) in map.into_iter().enumerate() {
        if mask & (0x8000_0000 >> i) != 0 {
            out |= specific;
        }
    }
    out & !0xf000_0000
}

fn replace_ace(ace: &ParsedAce, old_sid: &[u8], flags: u8, mask: u32, identity: &[u8]) -> ParsedAce {
    let mut copy = ace.clone();
    copy.ace_flags = flags;
    copy.mask = mask;
    copy.sid = identity.to_vec();
    if let Some(raw) = copy.raw_body.as_mut() {
        let sid_offset =
            old_sid.as_ptr() as usize - ace.raw_body.as_ref().unwrap().as_ptr() as usize;
        raw[..4].copy_from_slice(&mask.to_le_bytes());
        raw.truncate(sid_offset);
        raw.extend_from_slice(identity);
    }
    copy
}

fn derive_inherited_dacl(
    parent_dacl: &[u8],
    child: &Security,
    is_container: bool,
    map: [u32; 4],
    keep_explicit: bool,
) -> Result<Vec<u8>, u32> {
    let (child_rev, explicit) = if keep_explicit && !child.parts[3].is_empty() {
        let (rev, aces) = unsafe { parse_acl_bytes(child.parts[3].as_ptr()) }?;
        let kept: Vec<_> = aces
            .into_iter()
            .filter(|ace| ace.ace_flags & INHERITED_ACE == 0)
            .collect();
        (rev, kept)
    } else {
        (ACL_REVISION, Vec::new())
    };

    if parent_dacl.is_empty() {
        return if explicit.is_empty() && (!keep_explicit || child.parts[3].is_empty()) {
            Ok(Vec::new())
        } else {
            serialize_acl(child_rev, &explicit)
        };
    }

    let (parent_rev, parent_aces) = unsafe { parse_acl_bytes(parent_dacl.as_ptr()) }?;
    let mut inherited = Vec::new();
    for ace in parent_aces {
        let bits = ace.ace_flags;
        let propagate = is_container
            && bits & NO_PROPAGATE_INHERIT_ACE == 0
            && bits & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) != 0;
        let effective = bits
            & if is_container {
                CONTAINER_INHERIT_ACE
            } else {
                OBJECT_INHERIT_ACE
            }
            != 0;
        if !propagate && !effective {
            continue;
        }
        let (sid, mask) = match ace.ace_type {
            0..=2 => (ace.sid.as_slice(), ace.mask),
            5..=7 => {
                let spec = super::trustee::object_ace(&ace)?;
                (spec.sid, spec.mask)
            }
            other => {
                log::warn!("TreeSetNamedSecurityInfo: unsupported ACE type {other} during inheritance");
                return Err(ERROR_NOT_SUPPORTED);
            }
        };
        let mappable = mask & 0xf000_0000 != 0 || sid == CREATOR_OWNER_SID || sid == CREATOR_GROUP_SID;
        if effective {
            let mut flags = (bits & !INHERIT_BITS) | INHERITED_ACE;
            if propagate && !mappable {
                flags |= bits & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE);
            }
            let identity = if sid == CREATOR_OWNER_SID {
                child.parts[0].as_slice()
            } else if sid == CREATOR_GROUP_SID {
                child.parts[1].as_slice()
            } else {
                sid
            };
            if identity.is_empty() {
                return Err(if sid == CREATOR_OWNER_SID {
                    ERROR_INVALID_OWNER
                } else {
                    ERROR_INVALID_PRIMARY_GROUP
                });
            }
            inherited.push(replace_ace(
                &ace,
                sid,
                flags,
                map_generic_rights(mask, map),
                identity,
            ));
        }
        if propagate && (!effective || mappable) {
            let mut next = ace;
            next.ace_flags |= INHERIT_ONLY_ACE | INHERITED_ACE;
            inherited.push(next);
        }
    }

    let mut combined = explicit;
    combined.append(&mut inherited);
    serialize_acl(parent_rev.max(child_rev), &combined)
}

#[allow(clippy::too_many_arguments)]
fn update_descendant_security(
    current: &mut Security,
    incoming: &Security,
    parent: &Security,
    info: u32,
    action: u32,
    is_container: bool,
    map: [u32; 4],
    parent_blocked: bool,
) -> Result<bool, u32> {
    if info & (OWNER | GROUP) != 0 {
        current.merge(info & (OWNER | GROUP), incoming);
    }
    if info & DACL == 0 {
        return Ok(false);
    }
    if action == TREE_SEC_INFO_SET && (parent_blocked || current.control & SE_DACL_PROTECTED != 0) {
        return Ok(true);
    }
    if action != TREE_SEC_INFO_SET {
        current.control &= !SE_DACL_PROTECTED;
    }
    let keep_explicit = action != TREE_SEC_INFO_RESET;
    let dacl = derive_inherited_dacl(&parent.parts[3], current, is_container, map, keep_explicit)?;
    current.parts[3] = dacl;
    current.control = (current.control & !SE_DACL_DEFAULTED) | SE_DACL_PRESENT;
    Ok(false)
}

fn parse_registry_tree_root(raw_name: &str, required: u32) -> Result<String, u32> {
    let (root, rest) = raw_name.split_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
    let root = match root.to_ascii_uppercase().as_str() {
        "CLASSES_ROOT" => 0,
        "CURRENT_USER" => 1,
        "MACHINE" => 2,
        "USERS" => 3,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let base = super::resolve_key_with_access((super::HKEY_CLASSES_ROOT + root) as HANDLE, required)?;
    Ok(super::join_reg_path(&base, rest))
}

unsafe fn invoke_tree_progress(
    progress: usize,
    name_ptr: LPCWSTR,
    status: u32,
    setting: &mut u32,
    args: Part,
) -> bool {
    if progress != 0 && (*setting == 2 || (*setting == 3 && status != 0)) && !name_ptr.is_null() {
        crate::call_guest8(
            progress,
            name_ptr as u64,
            status as u64,
            setting as *mut u32 as u64,
            args as u64,
            u64::from(status == 0),
            0,
            0,
            0,
        );
    }
    *setting == PROGRESS_CANCEL_OPERATION
}

// Propagates security descriptors across guest registry subtrees and bounded
// guest directory trees with MS-DTYP §2.5.3.4 ACE inheritance. Process-local
// metadata only; host POSIX permissions and ACLs are never modified.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn TreeSetNamedSecurityInfoW(
    name: LPCWSTR,
    kind: u32,
    info: u32,
    owner: Part,
    group: Part,
    dacl: Part,
    sacl: Part,
    action: u32,
    progress: usize,
    mut setting: u32,
    args: Part,
) -> u32 {
    if !matches!(action, TREE_SEC_INFO_SET..=TREE_SEC_INFO_RESET_KEEP_EXPLICIT)
        || !matches!(kind, SE_FILE_OBJECT | SE_REGISTRY_KEY)
        || (progress != 0
            && (!matches!(setting, 1..=3)
                || !crate::kernel32::threadpool::valid_callback(progress)))
        || [(OWNER, owner), (GROUP, group), (DACL, dacl), (SACL, sacl)]
            .iter()
            .any(|&(flag, ptr)| info & flag != 0 && ptr.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }

    let mask = match access(info, true) {
        Ok(m) => m,
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };
    let incoming = match build_applied_security(info, [owner, group, sacl, dacl]) {
        Ok(s) => s,
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };
    let raw_name = match io::name(name.cast(), true, 32768) {
        Ok(n) if !n.is_empty() => n,
        Ok(_) => {
            invoke_tree_progress(progress, name, ERROR_INVALID_NAME, &mut setting, args);
            return ERROR_INVALID_NAME;
        }
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };

    if kind == SE_REGISTRY_KEY {
        let root_key = match parse_registry_tree_root(&raw_name, mask) {
            Ok(k) => k,
            Err(e) => {
                invoke_tree_progress(progress, name, e, &mut setting, args);
                return e;
            }
        };
        let nodes = {
            let reg = super::registry().lock().unwrap();
            if !reg.keys.contains_key(&root_key) {
                drop(reg);
                invoke_tree_progress(progress, name, ERROR_FILE_NOT_FOUND, &mut setting, args);
                return ERROR_FILE_NOT_FOUND;
            }
            let mut list: Vec<(String, Option<usize>, String)> =
                vec![(root_key, None, raw_name.clone())];
            let mut cursor = 0;
            while cursor < list.len() {
                let (key_path, _, display) = list[cursor].clone();
                let mut children = super::direct_subkeys(&reg, &key_path);
                children.sort_unstable();
                for child in children {
                    if list.len() >= MAX_TREE_NODES {
                        drop(reg);
                        invoke_tree_progress(
                            progress,
                            name,
                            ERROR_NOT_ENOUGH_QUOTA,
                            &mut setting,
                            args,
                        );
                        return ERROR_NOT_ENOUGH_QUOTA;
                    }
                    let child_key = super::join_reg_path(&key_path, &child);
                    let child_display = format!(r"{display}\{child}");
                    list.push((child_key, Some(cursor), child_display));
                }
                cursor += 1;
            }
            list
        };

        let mut applied: Vec<Option<Security>> = vec![None; nodes.len()];
        let mut blocked = vec![false; nodes.len()];
        let mut final_error = ERROR_SUCCESS;

        for (idx, (key_path, parent_idx, display)) in nodes.iter().enumerate() {
            let (status, fired) = {
                let mut reg = super::registry().lock().unwrap();
                if !reg.keys.contains_key(key_path) {
                    (ERROR_FILE_NOT_FOUND, Vec::new())
                } else {
                    let mut sec = reg
                        .metadata
                        .get(key_path)
                        .and_then(|m| m.security.clone())
                        .unwrap_or_default();
                    let update_res = match parent_idx {
                        None => {
                            sec.merge(info, &incoming);
                            Ok(false)
                        }
                        Some(pidx) => match applied[*pidx].as_ref() {
                            Some(parent_sec) => update_descendant_security(
                                &mut sec,
                                &incoming,
                                parent_sec,
                                info,
                                action,
                                true,
                                KEY_GENERIC_MAP,
                                blocked[*pidx],
                            ),
                            None => Err(ERROR_GEN_FAILURE),
                        },
                    };
                    match update_res {
                        Ok(is_blocked) => {
                            blocked[idx] = is_blocked;
                            reg.metadata.entry(key_path.clone()).or_default().security =
                                Some(sec.clone());
                            reg.record_write(key_path);
                            let events = reg.take_triggered(
                                &[key_path.as_str()],
                                super::REG_NOTIFY_CHANGE_SECURITY,
                            );
                            applied[idx] = Some(sec);
                            (ERROR_SUCCESS, events)
                        }
                        Err(e) => (e, Vec::new()),
                    }
                }
            };
            super::signal_reg_events(fired);
            if status != ERROR_SUCCESS && final_error == ERROR_SUCCESS {
                final_error = status;
            }
            let wide_name = crate::strings::to_wide_z(display);
            let ptr = if idx == 0 { name } else { wide_name.as_ptr() };
            if invoke_tree_progress(progress, ptr, status, &mut setting, args) {
                break;
            }
        }
        return final_error;
    }

    // SE_FILE_OBJECT: collect bounded guest-local file/directory tree without following symlinks.
    let host_root = match io::local_path(&raw_name, true) {
        Ok(p) => p,
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };
    let root_meta = match host_root.symlink_metadata().map_err(io::io_error) {
        Ok(m) => m,
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };
    let (root_id, root_is_dir) = match Object::file(root_meta) {
        Ok(Object::File(id, is_dir)) => (id, is_dir),
        Ok(_) => unreachable!(),
        Err(e) => {
            invoke_tree_progress(progress, name, e, &mut setting, args);
            return e;
        }
    };

    struct FileNode {
        id: FileId,
        is_dir: bool,
        parent_idx: Option<usize>,
        host_path: std::path::PathBuf,
        display: String,
    }
    let mut nodes = vec![FileNode {
        id: root_id,
        is_dir: root_is_dir,
        parent_idx: None,
        host_path: host_root,
        display: raw_name,
    }];
    let mut cursor = 0;
    while cursor < nodes.len() {
        if nodes[cursor].is_dir {
            let dir_path = nodes[cursor].host_path.clone();
            let dir_display = nodes[cursor].display.clone();
            let read_dir = match std::fs::read_dir(&dir_path).map_err(io::io_error) {
                Ok(rd) => rd,
                Err(e) => {
                    invoke_tree_progress(progress, name, e, &mut setting, args);
                    return e;
                }
            };
            let mut entries = Vec::new();
            for entry in read_dir {
                match entry {
                    Ok(ent) => entries.push(ent),
                    Err(e) => {
                        let err = io::io_error(e);
                        invoke_tree_progress(progress, name, err, &mut setting, args);
                        return err;
                    }
                }
            }
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let child_path = entry.path();
                let Ok(meta) = child_path.symlink_metadata() else {
                    continue;
                };
                if meta.is_symlink() || (!meta.is_file() && !meta.is_dir()) {
                    continue;
                }
                let Ok(Object::File(child_id, child_is_dir)) = Object::file(meta) else {
                    continue;
                };
                if nodes.len() >= MAX_TREE_NODES {
                    invoke_tree_progress(
                        progress,
                        name,
                        ERROR_NOT_ENOUGH_QUOTA,
                        &mut setting,
                        args,
                    );
                    return ERROR_NOT_ENOUGH_QUOTA;
                }
                let child_name = entry.file_name().to_string_lossy().into_owned();
                let child_display = if dir_display.ends_with('\\') {
                    format!("{dir_display}{child_name}")
                } else {
                    format!(r"{dir_display}\{child_name}")
                };
                nodes.push(FileNode {
                    id: child_id,
                    is_dir: child_is_dir,
                    parent_idx: Some(cursor),
                    host_path: child_path,
                    display: child_display,
                });
            }
        }
        cursor += 1;
    }

    let mut applied: Vec<Option<Security>> = vec![None; nodes.len()];
    let mut blocked = vec![false; nodes.len()];
    let mut final_error = ERROR_SUCCESS;

    for (idx, node) in nodes.into_iter().enumerate() {
        let status = {
            let mut files = FILES.lock().unwrap();
            if files.len() >= 4096 && !files.contains_key(&node.id) {
                ERROR_NOT_ENOUGH_QUOTA
            } else {
                let mut sec = files.get(&node.id).cloned().unwrap_or_default();
                let update_res = match node.parent_idx {
                    None => {
                        sec.merge(info, &incoming);
                        Ok(false)
                    }
                    Some(pidx) => match applied[pidx].as_ref() {
                        Some(parent_sec) => update_descendant_security(
                            &mut sec,
                            &incoming,
                            parent_sec,
                            info,
                            action,
                            node.is_dir,
                            FILE_GENERIC_MAP,
                            blocked[pidx],
                        ),
                        None => Err(ERROR_GEN_FAILURE),
                    },
                };
                match update_res {
                    Ok(is_blocked) => {
                        blocked[idx] = is_blocked;
                        files.insert(node.id, sec.clone());
                        applied[idx] = Some(sec);
                        ERROR_SUCCESS
                    }
                    Err(e) => e,
                }
            }
        };
        if status != ERROR_SUCCESS && final_error == ERROR_SUCCESS {
            final_error = status;
        }
        let wide_name = crate::strings::to_wide_z(&node.display);
        let ptr = if idx == 0 { name } else { wide_name.as_ptr() };
        if invoke_tree_progress(progress, ptr, status, &mut setting, args) {
            break;
        }
    }
    final_error
}

pub unsafe extern "win64" fn TreeResetNamedSecurityInfoW(
    name: LPCWSTR,
    kind: u32,
    info: u32,
    owner: Part,
    group: Part,
    dacl: Part,
    sacl: Part,
    keep: BOOL,
    progress: usize,
    setting: u32,
    args: Part,
) -> u32 {
    TreeSetNamedSecurityInfoW(
        name,
        kind,
        info,
        owner,
        group,
        dacl,
        sacl,
        if keep == 0 { 2 } else { 3 },
        progress,
        setting,
        args,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{advapi32 as api, strings::to_wide_z, teb};
    use std::ptr::null;
    const ACL: [u8; 12] = [2, 0, 12, 0, 0, 0, 0, 0, 0xab, 0xcd, 0xef, 0xff];

    fn descriptor_with_acl() -> Vec<u8> {
        pack_relative_parts(
            SE_DACL_PRESENT,
            &[vec![], vec![], vec![], ACL.to_vec()],
            &[3],
        )
    }

    #[test]
    fn file_queries_and_updates_share_metadata_without_changing_the_file() {
        let dir = std::env::temp_dir().join(format!("object-security-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\FileSec", &dir);
        let target = dir.join("data.txt");
        std::fs::write(&target, b"contents").unwrap();
        let original = target.metadata().unwrap();
        let path = to_wide_z(r"Q:\FileSec\data.txt");
        let ansi = b"Q:\\FileSec\\data.txt\0".as_ptr();
        unsafe {
            let mut n = 0;
            assert_eq!(GetFileSecurityW(path.as_ptr(), 7, null_mut(), 0, &mut n), 0);
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut storage = vec![0xab; n as usize + 2];
            let out = storage.as_mut_ptr().add(1);
            assert_eq!(GetFileSecurityA(ansi, 7, out, n - 1, &mut n), 0);
            assert!(storage.iter().all(|&b| b == 0xab));
            assert_eq!(GetFileSecurityW(path.as_ptr(), 7, out, n, &mut n), 1);
            let (_, parts) = descriptor::read_parts(out).unwrap();
            assert_eq!(parts[0], token_user_sid());
            assert_eq!(parts[1], token_primary_group_sid());
            assert_eq!(storage[0], 0xab);
            assert_eq!(storage[n as usize + 1], 0xab);
            assert_eq!(
                SetFileSecurityA(ansi, DACL, descriptor_with_acl().as_ptr()),
                1
            );
            let (mut group, mut acl, mut base) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GetNamedSecurityInfoW(
                    path.as_ptr(),
                    SE_FILE_OBJECT,
                    GROUP | DACL,
                    null_mut(),
                    &mut group,
                    &mut acl,
                    null_mut(),
                    &mut base
                ),
                0
            );
            assert_eq!(group.cast::<u8>(), base.cast::<u8>().add(20));
            assert_eq!(
                acl.cast::<u8>(),
                base.cast::<u8>().add(20 + token_primary_group_sid().len())
            );
            assert_eq!(descriptor::read_parts(base.cast()).unwrap().1[3], ACL);
            assert!(heap::free(base));
            let before = n;
            assert_eq!(GetFileSecurityW(path.as_ptr(), SACL, out, n, &mut n), 0);
            assert_eq!(teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(n, before);
            assert_eq!(SetFileSecurityW(path.as_ptr(), OWNER, [0; 40].as_ptr()), 0);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            let next = dir.join("other.txt");
            std::fs::rename(&target, &next).unwrap();
            assert_eq!(
                GetFileSecurityA(b"Q:\\FileSec\\other.txt\0".as_ptr(), DACL, out, n, &mut n),
                1
            );
            assert_eq!(descriptor::read_parts(out).unwrap().1[3], ACL);
            assert_eq!(std::fs::read(&next).unwrap(), b"contents");
            assert_eq!(next.metadata().unwrap().mode(), original.mode());
            std::fs::remove_file(next).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn key_security_tracks_renames_access_grants_and_retirement() {
        let root = 0x8000_0001usize as HANDLE;
        let first = to_wide_z("ServiceKeySecurityTest");
        let second = to_wide_z("ServiceKeySecurityMoved");
        unsafe {
            let mut handle = null_mut();
            let mut disposition = 0;
            assert_eq!(
                api::RegCreateKeyExW(
                    root,
                    first.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut handle,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            let mut weaker = null_mut();
            assert_eq!(
                api::RegOpenKeyExW(root, first.as_ptr(), 0, 0x20019, &mut weaker),
                0
            );
            let source = descriptor_with_acl();
            assert_eq!(
                RegSetKeySecurity(weaker, DACL, source.as_ptr()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RegSetKeySecurity(handle, DACL, source.as_ptr()), 0);
            assert_eq!(api::RegRenameKey(handle, null(), second.as_ptr()), 0);
            let mut size = 0;
            assert_eq!(
                RegGetKeySecurity(weaker, DACL, null_mut(), &mut size),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(size as usize, source.len());
            let mut bytes = vec![0; size as usize];
            assert_eq!(
                RegGetKeySecurity(weaker, DACL, bytes.as_mut_ptr(), &mut size),
                0
            );
            assert_eq!(bytes, source);
            assert_eq!(api::RegDeleteKeyW(root, second.as_ptr()), 0);
            assert_eq!(
                RegGetKeySecurity(weaker, DACL, null_mut(), &mut size),
                api::ERROR_KEY_DELETED
            );
            assert_eq!(api::RegCloseKey(weaker), 0);
            assert_eq!(api::RegCloseKey(handle), 0);
        }
    }

    #[test]
    fn kernel_and_service_handles_are_type_checked_and_independent() {
        let event = handles::insert(Arc::new(handles::Event::new(true, false, None)));
        let service = handles::insert(Arc::new(ServiceHandleObj {
            entry: Arc::new(ServiceEntry::new(
                "test".into(),
                String::new(),
                String::new(),
                16,
                3,
                1,
            )),
            access: READ_CONTROL | WRITE_DAC,
        }));
        let mut output = [0u8; 128];
        let mut size = 0x44556677;
        unsafe {
            let sd = descriptor_with_acl();
            assert_eq!(SetKernelObjectSecurity(event, DACL, sd.as_ptr()), 1);
            assert_eq!(
                QueryServiceObjectSecurity(event, DACL, output.as_mut_ptr(), 128, &mut size),
                0
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(size, 0x44556677);
            assert_eq!(
                QueryServiceObjectSecurity(service, DACL, output.as_mut_ptr(), 128, &mut size),
                1
            );
            assert_ne!(size as usize, sd.len());
            assert_eq!(SetServiceObjectSecurity(service, DACL, sd.as_ptr()), 1);
            assert_eq!(
                QueryServiceObjectSecurity(service, DACL, output.as_mut_ptr(), 128, &mut size),
                1
            );
            assert_eq!(&output[..size as usize], sd);
            assert_eq!(
                GetKernelObjectSecurity(event, DACL, output.as_mut_ptr(), 128, &mut size),
                1
            );
            assert_eq!(&output[..size as usize], sd);
            assert!(handles::close(event));
            assert!(handles::close(service));
            assert_eq!(
                GetKernelObjectSecurity(event, DACL, output.as_mut_ptr(), 128, &mut size),
                0
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn extended_security_marshals_dacl_actrl_and_rejects_non_ds_properties() {
        let event = handles::insert(Arc::new(handles::Event::new(true, false, None)));
        let everyone = api::build_sid(1, &[0]);
        let dacl = serialize_acl(
            ACL_REVISION,
            &[
                ParsedAce {
                    ace_type: ACCESS_DENIED_ACE_TYPE,
                    ace_flags: 0,
                    mask: 0x0001_0000,
                    sid: everyone.clone(),
                    raw_body: None,
                },
                ParsedAce {
                    ace_type: ACCESS_ALLOWED_ACE_TYPE,
                    ace_flags: OBJECT_INHERIT_ACE,
                    mask: 0x0010_0001,
                    sid: token_user_sid(),
                    raw_body: None,
                },
            ],
        )
        .unwrap();
        let sd = pack_relative_parts(
            SE_DACL_PRESENT | SE_DACL_PROTECTED,
            &[vec![], vec![], vec![], dacl],
            &[3],
        );
        unsafe {
            assert_eq!(SetKernelObjectSecurity(event, DACL | PROTECTED, sd.as_ptr()), 1);
            let mut actrl: Part = null_mut();
            let mut group: *mut u16 = null_mut();
            let prop = to_wide_z("SomeAdProperty");
            assert_eq!(
                GetSecurityInfoExW(
                    event,
                    SE_KERNEL_OBJECT,
                    DACL,
                    null(),
                    prop.as_ptr(),
                    &mut actrl,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_NOT_SUPPORTED
            );
            assert!(actrl.is_null());
            assert_eq!(
                GetSecurityInfoExW(
                    event,
                    SE_KERNEL_OBJECT,
                    GROUP | DACL,
                    null(),
                    null(),
                    &mut actrl,
                    null_mut(),
                    null_mut(),
                    &mut group,
                ),
                ERROR_SUCCESS
            );
            assert!(!actrl.is_null() && !group.is_null());
            let alist = actrl.cast::<ActrlAlist>().read_unaligned();
            assert_eq!(alist.count, 1);
            let prop_entry = alist.property_access_list.read_unaligned();
            assert!(prop_entry.property.is_null());
            assert_eq!(prop_entry.list_flags, ACTRL_ACCESS_PROTECTED);
            let list = prop_entry.access_entry_list.read_unaligned();
            assert_eq!(list.count, 2);
            let first = list.entries.read_unaligned();
            assert_eq!(first.access_flags, ACTRL_ACCESS_DENIED);
            assert_eq!(first.access, 0x0001_0000);
            assert_eq!(first.trustee.form, TRUSTEE_IS_NAME);
            assert_eq!(
                crate::strings::from_wide(first.trustee.name.cast()),
                "Everyone"
            );
            let second = list.entries.add(1).read_unaligned();
            assert_eq!(second.access_flags, ACTRL_ACCESS_ALLOWED);
            assert_eq!(second.access, 0x0010_0001);
            assert_eq!(second.inheritance, OBJECT_INHERIT_ACE as u32);
            assert!(heap::free(actrl));
            assert!(heap::free(group.cast()));
            assert!(handles::close(event));
        }
    }

    #[test]
    fn tree_security_propagates_inheritance_respects_protection_and_keeps_explicit() {
        let root = 0x8000_0001usize as HANDLE;
        let parent_rel = to_wide_z("TreeSecParent");
        let child_rel = to_wide_z(r"TreeSecParent\Child");
        let tree_root = to_wide_z(r"CURRENT_USER\TreeSecParent");
        let tree_child = to_wide_z(r"CURRENT_USER\TreeSecParent\Child");
        let everyone = api::build_sid(1, &[0]);
        let users = api::build_sid(5, &[32, 545]);
        let inheritable_dacl = serialize_acl(
            ACL_REVISION,
            &[ParsedAce {
                ace_type: ACCESS_ALLOWED_ACE_TYPE,
                ace_flags: CONTAINER_INHERIT_ACE,
                mask: 0x8000_0000, // GENERIC_READ -> KEY_READ
                sid: everyone.clone(),
                raw_body: None,
            }],
        )
        .unwrap();
        let explicit_child_dacl = serialize_acl(
            ACL_REVISION,
            &[ParsedAce {
                ace_type: ACCESS_ALLOWED_ACE_TYPE,
                ace_flags: 0,
                mask: 0x0002_0006, // KEY_WRITE explicit
                sid: users.clone(),
                raw_body: None,
            }],
        )
        .unwrap();
        unsafe {
            let (mut hp, mut hc, mut disp) = (null_mut(), null_mut(), 0);
            assert_eq!(
                api::RegCreateKeyExW(
                    root,
                    parent_rel.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut hp,
                    &mut disp,
                ),
                0
            );
            assert_eq!(
                api::RegCreateKeyExW(
                    root,
                    child_rel.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut hc,
                    &mut disp,
                ),
                0
            );
            // Protect child with an explicit ACE.
            assert_eq!(
                SetNamedSecurityInfoW(
                    tree_child.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL | PROTECTED,
                    null_mut(),
                    null_mut(),
                    explicit_child_dacl.as_ptr() as Part,
                    null_mut(),
                ),
                0
            );
            // TREE_SEC_INFO_SET must not overwrite a protected child DACL.
            assert_eq!(
                TreeSetNamedSecurityInfoW(
                    tree_root.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    inheritable_dacl.as_ptr() as Part,
                    null_mut(),
                    TREE_SEC_INFO_SET,
                    0,
                    1,
                    null_mut(),
                ),
                0
            );
            let (mut child_dacl, mut base) = (null_mut(), null_mut());
            assert_eq!(
                GetNamedSecurityInfoW(
                    tree_child.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    &mut child_dacl,
                    null_mut(),
                    &mut base,
                ),
                0
            );
            let (_, aces) = parse_acl_bytes(child_dacl.cast()).unwrap();
            assert_eq!(aces.len(), 1);
            assert_eq!(aces[0].sid, users);
            assert!(heap::free(base));

            // TREE_SEC_INFO_RESET_KEEP_EXPLICIT unprotects child, preserves explicit ACE,
            // and appends inherited KEY_READ ACE from parent.
            assert_eq!(
                TreeResetNamedSecurityInfoW(
                    tree_root.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    inheritable_dacl.as_ptr() as Part,
                    null_mut(),
                    1,
                    0,
                    1,
                    null_mut(),
                ),
                0
            );
            assert_eq!(
                GetNamedSecurityInfoW(
                    tree_child.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    &mut child_dacl,
                    null_mut(),
                    &mut base,
                ),
                0
            );
            let (_, aces) = parse_acl_bytes(child_dacl.cast()).unwrap();
            assert_eq!(aces.len(), 3);
            assert_eq!(aces[0].sid, users);
            assert_eq!(aces[0].ace_flags & INHERITED_ACE, 0);
            assert_eq!(aces[1].sid, everyone);
            assert_eq!(aces[1].mask, KEY_GENERIC_MAP[0]);
            assert_ne!(aces[1].ace_flags & INHERITED_ACE, 0);
            assert_eq!(aces[1].ace_flags & INHERIT_ONLY_ACE, 0);
            assert_eq!(aces[2].sid, everyone);
            assert_eq!(aces[2].mask, 0x8000_0000);
            assert_ne!(aces[2].ace_flags & INHERIT_ONLY_ACE, 0);
            assert_ne!(aces[2].ace_flags & INHERITED_ACE, 0);
            assert!(heap::free(base));

            // TREE_SEC_INFO_RESET drops child's explicit ACE and keeps only inherited ACEs.
            assert_eq!(
                TreeResetNamedSecurityInfoW(
                    tree_root.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    inheritable_dacl.as_ptr() as Part,
                    null_mut(),
                    0,
                    0,
                    1,
                    null_mut(),
                ),
                0
            );
            assert_eq!(
                GetNamedSecurityInfoW(
                    tree_child.as_ptr(),
                    SE_REGISTRY_KEY,
                    DACL,
                    null_mut(),
                    null_mut(),
                    &mut child_dacl,
                    null_mut(),
                    &mut base,
                ),
                0
            );
            let (_, aces) = parse_acl_bytes(child_dacl.cast()).unwrap();
            assert_eq!(aces.len(), 2);
            assert_eq!(aces[0].sid, everyone);
            assert_eq!(aces[0].mask, KEY_GENERIC_MAP[0]);
            assert_ne!(aces[0].ace_flags & INHERITED_ACE, 0);
            assert_ne!(aces[1].ace_flags & INHERIT_ONLY_ACE, 0);
            assert!(heap::free(base));

            assert_eq!(api::RegCloseKey(hc), 0);
            assert_eq!(api::RegCloseKey(hp), 0);
            assert_eq!(api::RegDeleteKeyW(root, child_rel.as_ptr()), 0);
            assert_eq!(api::RegDeleteKeyW(root, parent_rel.as_ptr()), 0);
        }
    }
}
