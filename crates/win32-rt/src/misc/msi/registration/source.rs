//! Windows Installer source lists. Adapted from Wine 12.0-rc2 dlls/msi/source.c,
//! Copyright 2005 Aric Stewart for CodeWeavers, LGPL-2.1-or-later.
//! Sources are strings in the emulated registry. No path, URL, volume or
//! installer package is opened by these functions.
mod patches;

use super::*;
use crate::advapi32::{registry_create_inheriting, RegDeleteValueW, RegSetValueExW};
use std::cell::RefCell;

type ResultCode<T> = Result<T, u32>;
const ERROR_UNKNOWN_PATCH: u32 = 1647;
const ERROR_BAD_USERNAME: u32 = 2202;
const PATCH: u32 = 0x4000_0000;
const NETWORK: u32 = 1;
const URL: u32 = 2;
const MEDIA: u32 = 4;
const LAST: &str = "LastUsedSource";

// Source-list insertion and removal may renumber multiple registry values.
// Serialise those changes and snapshots, without taking the MSI handle lock.
static LIST_LOCK: Mutex<()> = Mutex::new(());

fn status(rc: u32) -> ResultCode<()> {
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc)
    }
}

// The disk API accepts a DWORD, but Windows records disk names as
// signed decimal (Wine 12 tests/source.c also checks 0 and -1). Network
// and URL indices are positive and are never reinterpreted as disk IDs.
fn entry_name(kind: u32, id: u32) -> String {
    if kind == MEDIA {
        (id as i32).to_string()
    } else {
        id.to_string()
    }
}

fn entry_id(kind: u32, name: &str) -> Option<u32> {
    let value = if kind == MEDIA {
        name.parse::<i32>().ok()? as u32
    } else {
        name.parse::<u32>().ok()?
    };
    ((kind == MEDIA || value != 0) && entry_name(kind, value) == name).then_some(value)
}

impl Key {
    fn open_source(root: HANDLE, path: &str, write: bool) -> ResultCode<Self> {
        let mut key = null_mut();
        let access = if write { 0x2001f } else { 0x20019 };
        let rc = unsafe { install137::open_key(root, path, access, &mut key) };
        status(rc)?;
        Ok(Key(key))
    }
    fn subkey(&self, name: &str, create: bool) -> ResultCode<Self> {
        if !create {
            return Self::open_source(self.0, name, false);
        }
        install137::reject_offline_write()?;
        let mut key = null_mut();
        let rc = unsafe {
            registry_create_inheriting(self.0, to_wide_z(name).as_ptr(), 0x2001f, &mut key)
        };
        status(rc)?;
        Ok(Key(key))
    }
    fn set_text(&self, name: &str, text: &str, ty: u32) -> ResultCode<()> {
        let data = to_wide_z(text);
        let bytes = u32::try_from(data.len() * 2).map_err(|_| ERROR_INVALID_PARAMETER)?;
        status(unsafe {
            RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                ty,
                data.as_ptr().cast(),
                bytes,
            )
        })
    }
    fn remove(&self, name: &str) -> ResultCode<()> {
        match unsafe { RegDeleteValueW(self.0, to_wide_z(name).as_ptr()) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            rc => status(rc),
        }
    }
    fn numbered(&self, kind: u32) -> ResultCode<BTreeMap<u32, String>> {
        let mut values = BTreeMap::new();
        for index in 0..=u32::MAX {
            let name = match self.name(index) {
                Ok(name) => name,
                Err(ERROR_NO_MORE_ITEMS) => break,
                Err(ERROR_MORE_DATA) => continue, // unrelated registry metadata
                Err(e) => return Err(e),
            };
            let Some(id) = entry_id(kind, &name) else {
                continue;
            };
            let data = self.text(&name)?.ok_or(ERROR_BAD_CONFIGURATION)?;
            values.insert(id, data);
        }
        Ok(values)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Location {
    name: String,
    root: usize,
    patch: Option<patches::Owner>,
}

impl Location {
    unsafe fn new<T: Text>(
        raw: *const T,
        sid: *const T,
        context: u32,
        flags: u32,
    ) -> ResultCode<Self> {
        let code = T::input(raw)
            .and_then(|s| packed(&s))
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let requested = T::input(sid);
        let (mode, user) = Context::resolve(context, requested.as_deref())?;
        Ok(Self::registration(mode, &user, &code, flags & PATCH != 0))
    }

    fn registration(mode: Context, user: &str, code: &str, patch: bool) -> Self {
        // Machine patch metadata lives under CurrentVersion\Installer,
        // distinct from the Classes\Installer branch used by products.
        let (root, name) = match (mode, patch) {
            (Context::Machine, true) => (HKLM, format!(r"{INSTALLER}\Patches\{code}")),
            (_, true) => Context::User.key(user, "Patches", code),
            (_, false) => mode.key(user, "Products", code),
        };
        Self {
            name,
            root: root as usize,
            patch: patch.then(|| patches::Owner::new(mode, user, code)),
        }
    }

    fn open(&self, write: bool) -> ResultCode<Key> {
        // An absent product must never be registered by a source-list call.
        let product =
            Key::open_source(self.root as HANDLE, &self.name, false).map_err(|e| match e {
                ERROR_FILE_NOT_FOUND => {
                    if self.patch.is_some() {
                        ERROR_UNKNOWN_PATCH
                    } else {
                        ERROR_UNKNOWN_PRODUCT
                    }
                }
                _ => e,
            })?;
        Key::open_source(product.0, "SourceList", write).map_err(|e| {
            if e == ERROR_FILE_NOT_FOUND {
                ERROR_BAD_CONFIGURATION
            } else {
                e
            }
        })
    }
}

fn kind(flags: u32) -> ResultCode<(&'static str, char)> {
    match flags & !PATCH {
        NETWORK => Ok(("Net", '\\')),
        URL => Ok(("URL", '/')),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
fn validate_flags(flags: u32) -> ResultCode<()> {
    if flags & !PATCH != 0 {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}
fn normalize(text: &str, slash: char) -> ResultCode<String> {
    if text.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut result = text.to_owned();
    if !result.ends_with(slash) {
        result.push(slash);
    }
    Ok(result)
}
fn same(left: &str, right: &str, slash: char) -> bool {
    if slash == '\\' {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

// LastUsedSource stores the unnormalised caller spelling alongside a
// one-based position. A move or removal must not leave the marker pointing
// at another entry. Ignore unrelated and malformed legacy markers.
enum LastChange {
    Keep,
    Clear,
    Move(String),
}

fn last_change(
    source: &Key,
    slash: char,
    old: &BTreeMap<u32, String>,
    list: &[String],
) -> ResultCode<LastChange> {
    let prefix = if slash == '\\' { "n;" } else { "u;" };
    let raw = source.text(LAST)?;
    let Some((index, spelling)) = raw
        .as_deref()
        .and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.split_once(';'))
    else {
        return Ok(LastChange::Keep);
    };
    let (Ok(index), Ok(path)) = (index.parse::<u32>(), normalize(spelling, slash)) else {
        return Ok(LastChange::Keep);
    };
    if !old.values().any(|s| same(s, &path, slash)) {
        return Ok(LastChange::Keep);
    }
    Ok(match list.iter().position(|s| same(s, &path, slash)) {
        Some(pos) if pos + 1 == index as usize => LastChange::Keep,
        Some(pos) => LastChange::Move(format!("{prefix}{};{spelling}", pos + 1)),
        None => LastChange::Clear,
    })
}

fn modify(source: &Key, flags: u32, value: &str, index: u32, remove: bool) -> ResultCode<u32> {
    let (branch, slash) = kind(flags)?;
    let value = normalize(value, slash)?;
    let key = if remove {
        match Key::open_source(source.0, branch, true) {
            Ok(k) => k,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(0),
            Err(e) => return Err(e),
        }
    } else {
        source.subkey(branch, true)?
    };
    let old = key.numbered(flags & !PATCH)?;
    let mut list: Vec<_> = old.values().cloned().collect();
    let prior = list.iter().position(|s| same(s, &value, slash));
    if remove && prior.is_none() {
        return Ok(0);
    }
    // Adding an existing source with index zero retains its position and
    // spelling. Compact sparse registrations even in this case so the
    // returned LastUsedSource index names an actual one-based value.
    let position = if let (false, 0, Some(i)) = (remove, index, prior) {
        i
    } else {
        if let Some(i) = prior {
            list.remove(i);
        }
        let i = if index == 0 {
            list.len()
        } else {
            (index as usize - 1).min(list.len())
        };
        if !remove {
            list.insert(i, value);
        }
        i
    };
    let last = last_change(source, slash, &old, &list)?;
    for (i, item) in list.iter().enumerate() {
        let n = i as u32 + 1;
        if old.get(&n) != Some(item) {
            key.set_text(&n.to_string(), item, 2)?;
        }
    }
    for &n in old.keys() {
        if n as usize > list.len() {
            key.remove(&n.to_string())?;
        }
    }
    match last {
        LastChange::Keep => (),
        LastChange::Clear => source.remove(LAST)?,
        LastChange::Move(text) => source.set_text(LAST, &text, 1)?,
    }
    Ok(position as u32 + 1)
}

// A sizing probe or short buffer must not advance an enumeration. Keep the
// cursor per thread and list kind so different guests can enumerate in parallel.
#[derive(Default)]
struct Cursor(Option<(Location, u32, u32)>);
thread_local! {
    static SOURCES:RefCell<Cursor>=RefCell::default();
    static DISKS:RefCell<Cursor>=RefCell::default();
}
fn enumerate(
    location: &Location,
    flags: u32,
    index: u32,
    advance: bool,
    read: impl FnOnce() -> ResultCode<()>,
) -> ResultCode<()> {
    let cursor = if flags & !PATCH == MEDIA {
        &DISKS
    } else {
        &SOURCES
    };
    cursor.with(|slot| {
        if index == 0 {
            slot.borrow_mut().0 = None;
        } else if !slot
            .borrow()
            .0
            .as_ref()
            .is_some_and(|(old, opt, next)| old == location && *opt == flags && *next == index)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        read()?;
        if advance {
            slot.borrow_mut().0 = Some((location.clone(), flags, index.saturating_add(1)));
        }
        Ok(())
    })
}

unsafe fn enum_sources<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    index: u32,
    out: *mut T,
    len: *mut u32,
) -> ResultCode<()> {
    let (branch, _) = kind(flags)?;
    if !out.is_null() && len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    enumerate(
        &location,
        flags,
        index,
        !out.is_null() || len.is_null(),
        || {
            let root = location.open(false)?;
            let key = root.subkey(branch, false).map_err(|e| {
                if e == ERROR_FILE_NOT_FOUND {
                    ERROR_NO_MORE_ITEMS
                } else {
                    e
                }
            })?;
            let name = index.checked_add(1).ok_or(ERROR_NO_MORE_ITEMS)?.to_string();
            let value = key.text(&name)?.ok_or(ERROR_NO_MORE_ITEMS)?;
            output(&value, out, len)
        },
    )
}

unsafe fn edit_source<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    source: *const T,
    index: u32,
    remove: bool,
) -> ResultCode<()> {
    kind(flags)?;
    let value = T::input(source)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = install137::ContextPin::acquire(true)?;
    let root = if remove {
        location.open(true)?
    } else {
        location.open_for_add()?
    };
    if remove && location.remove_unowned_patch(&root, flags, Some(&value))? {
        return Ok(());
    }
    modify(&root, flags, &value, index, remove)?;
    Ok(())
}

unsafe fn get_info<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    property: *const T,
    out: *mut T,
    len: *mut u32,
) -> ResultCode<()> {
    validate_flags(flags)?;
    if !out.is_null() && len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = T::input(property).ok_or(ERROR_INVALID_PARAMETER)?;
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = location.open(false)?;
    let text = match name.as_str() {
        "PackageName" => root.text(&name)?.unwrap_or_default(),
        "MediaPackagePath" | "DiskPrompt" => {
            let name = if name == "MediaPackagePath" {
                "MediaPackage"
            } else {
                "DiskPrompt"
            };
            match root.subkey("Media", false) {
                Ok(key) => key.text(name)?.unwrap_or_default(),
                Err(ERROR_FILE_NOT_FOUND) => String::new(),
                Err(e) => return Err(e),
            }
        }
        LAST | "LastUsedType" => {
            let raw = root.text(LAST)?.unwrap_or_default();
            let mut parts = raw.splitn(3, ';');
            let ty = parts.next().unwrap_or_default();
            let _index = parts.next();
            let path = parts.next().unwrap_or_default();
            if name == LAST {
                path.to_owned()
            } else if matches!(ty, "n" | "u" | "m") {
                ty.to_owned()
            } else {
                String::new()
            }
        }
        _ => return Err(ERROR_UNKNOWN_PROPERTY),
    };
    output(&text, out, len)
}

unsafe fn set_info<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    property: *const T,
    value: *const T,
) -> ResultCode<()> {
    let name = T::input(property).ok_or(ERROR_INVALID_PARAMETER)?;
    let value = T::input(value).ok_or(ERROR_UNKNOWN_PROPERTY)?;
    if name == LAST {
        kind(flags)?;
    } else {
        validate_flags(flags)?;
    }
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = install137::ContextPin::acquire(true)?;
    let root = location.open(true)?;
    match name.as_str() {
        "PackageName" => root.set_text(&name, &value, 1),
        "MediaPackagePath" | "DiskPrompt" => {
            let name = if name == "MediaPackagePath" {
                "MediaPackage"
            } else {
                "DiskPrompt"
            };
            root.subkey("Media", true)?.set_text(name, &value, 1)
        }
        LAST => {
            let n = modify(&root, flags, &value, 0, false)?;
            let kind = if flags & NETWORK != 0 { 'n' } else { 'u' };
            root.set_text(LAST, &format!("{kind};{n};{value}"), 1)
        }
        _ => Err(ERROR_UNKNOWN_PROPERTY),
    }
}

unsafe fn force<T: Text>(code: *const T, sid: *const T, ctx: u32, flags: u32) -> ResultCode<()> {
    validate_flags(flags)?;
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = install137::ContextPin::acquire(true)?;
    location.open(true)?.remove(LAST)
}

unsafe fn edit_media<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    disk: u32,
    label: *const T,
    prompt: *const T,
    remove: bool,
) -> ResultCode<()> {
    validate_flags(flags)?;
    let label = T::input(label);
    let prompt = T::input(prompt);
    if label.as_deref() == Some("") || prompt.as_deref() == Some("") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = install137::ContextPin::acquire(true)?;
    let root = location.open(true)?;
    let name = entry_name(MEDIA, disk);
    if remove {
        return match Key::open_source(root.0, "Media", true) {
            Ok(key) => {
                let current = key.text(&name)?.is_some()
                    && root
                        .text(LAST)?
                        .is_some_and(|s| s.starts_with(&format!("m;{name};")));
                key.remove(&name)?;
                if current {
                    root.remove(LAST)?;
                }
                Ok(())
            }
            Err(ERROR_FILE_NOT_FOUND) => Ok(()),
            Err(e) => Err(e),
        };
    }
    let value = format!(
        "{};{}",
        label.unwrap_or_default(),
        prompt.unwrap_or_default()
    );
    root.subkey("Media", true)?.set_text(&name, &value, 1)
}

unsafe fn enum_media<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
    index: u32,
    disk: *mut u32,
    label: *mut T,
    label_len: *mut u32,
    prompt: *mut T,
    prompt_len: *mut u32,
) -> ResultCode<()> {
    validate_flags(flags)?;
    if (!label.is_null() && label_len.is_null()) || (!prompt.is_null() && prompt_len.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let advance =
        !label.is_null() || !prompt.is_null() || (label_len.is_null() && prompt_len.is_null());
    enumerate(&location, flags | MEDIA, index, advance, || {
        let root = location.open(false)?;
        let key = root.subkey("Media", false).map_err(|e| {
            if e == ERROR_FILE_NOT_FOUND {
                ERROR_NO_MORE_ITEMS
            } else {
                e
            }
        })?;
        let values = key.numbered(MEDIA)?;
        let (&id, data) = values
            .iter()
            .nth(index as usize)
            .ok_or(ERROR_NO_MORE_ITEMS)?;
        let (a, b) = data.split_once(';').unwrap_or((data, ""));
        if !disk.is_null() {
            disk.write_unaligned(id);
        }
        let first = output(a, label, label_len);
        let second = output(b, prompt, prompt_len);
        first.and(second)
    })
}

// MsiSourceListClearAllEx removes the selected source type. Numbered
// entries share the Media key with properties such as DiskPrompt. Never
// remove that metadata, the package name, or a different source type.
fn clear_branch(source: &Key, kind: u32) -> ResultCode<()> {
    let (branch, prefix) = match kind {
        NETWORK => ("Net", "n;"),
        URL => ("URL", "u;"),
        MEDIA => ("Media", "m;"),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let current = source.text(LAST)?.is_some_and(|v| v.starts_with(prefix));
    match Key::open_source(source.0, branch, true) {
        Ok(key) => {
            // Read the complete set before deleting. Enumeration indexes
            // shift after each removal and the IDs need not be contiguous.
            let entries = key.numbered(kind)?;
            for id in entries.keys() {
                key.remove(&entry_name(kind, *id))?;
            }
        }
        Err(ERROR_FILE_NOT_FOUND) => (),
        Err(e) => return Err(e),
    }
    if current {
        source.remove(LAST)?;
    }
    Ok(())
}

unsafe fn clear_all<T: Text>(
    code: *const T,
    sid: *const T,
    ctx: u32,
    flags: u32,
) -> ResultCode<()> {
    let kind = flags & !PATCH;
    if !matches!(kind, NETWORK | URL | MEDIA) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let location = Location::new(code, sid, ctx, flags)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = install137::ContextPin::acquire(true)?;
    let root = location.open(true)?;
    if location.remove_unowned_patch(&root, flags, None)? {
        return Ok(());
    }
    clear_branch(&root, kind)
}

// The pre-3.0 entry points take a SAM-compatible user name, not a SID.
// A null/empty name selects only the machine. A named current user selects
// their unmanaged registration first, then their managed registration.
// No domain lookup or modification of another user's registration.
fn legacy_location(product: &str, account: &str) -> ResultCode<Location> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    if account.is_empty() {
        return Ok(Location::registration(
            Context::Machine,
            LOCAL_SYSTEM,
            &code,
            false,
        ));
    }
    let mut sam = [0u16; 512];
    let mut n = sam.len() as u32;
    let saved = crate::teb::last_error();
    let ok = unsafe { crate::misc::secur32::GetUserNameExW(2, sam.as_mut_ptr(), &mut n) };
    crate::teb::set_last_error(saved);
    if ok == 0 {
        return Err(ERROR_BAD_USERNAME);
    }
    let current = sam.get(..n as usize).ok_or(ERROR_BAD_USERNAME)?;
    user_location(&code, account, &String::from_utf16_lossy(current))
}

fn user_location(code: &str, account: &str, current: &str) -> ResultCode<Location> {
    if !current.eq_ignore_ascii_case(account) {
        return Err(ERROR_BAD_USERNAME);
    }
    let sid = user_sid().ok_or(ERROR_ACCESS_DENIED)?;
    let unmanaged = Location::registration(Context::User, &sid, code, false);
    match Key::open_source(HKCU, &unmanaged.name, false) {
        Ok(_) => Ok(unmanaged),
        Err(ERROR_FILE_NOT_FOUND) => {
            Ok(Location::registration(Context::Managed, &sid, code, false))
        }
        Err(e) => Err(e),
    }
}

unsafe fn legacy<T: Text>(
    code: *const T,
    user: *const T,
    reserved: u32,
    action: impl FnOnce(&Key) -> ResultCode<()>,
) -> ResultCode<()> {
    if reserved != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let product = T::input(code).ok_or(ERROR_INVALID_PARAMETER)?;
    let account = T::input(user).unwrap_or_default();
    let _pin = install137::ContextPin::acquire(true)?;
    let location = legacy_location(&product, &account)?;
    let _guard = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    action(&location.open(true)?)
}

unsafe fn legacy_add<T: Text>(
    code: *const T,
    user: *const T,
    reserved: u32,
    source: *const T,
) -> ResultCode<()> {
    let value = T::input(source)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    legacy(code, user, reserved, |root| {
        modify(root, NETWORK, &value, 0, false).map(|_| ())
    })
}

pub unsafe extern "win64" fn MsiSourceListClearAllA(
    code: LPCSTR,
    user: LPCSTR,
    reserved: u32,
) -> u32 {
    legacy(code, user, reserved, |root| clear_branch(root, NETWORK))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearAllW(
    code: LPCWSTR,
    user: LPCWSTR,
    reserved: u32,
) -> u32 {
    legacy(code, user, reserved, |root| clear_branch(root, NETWORK))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddSourceA(
    code: LPCSTR,
    user: LPCSTR,
    reserved: u32,
    source: LPCSTR,
) -> u32 {
    legacy_add(code, user, reserved, source)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddSourceW(
    code: LPCWSTR,
    user: LPCWSTR,
    reserved: u32,
    source: LPCWSTR,
) -> u32 {
    legacy_add(code, user, reserved, source)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListForceResolutionA(
    code: LPCSTR,
    user: LPCSTR,
    reserved: u32,
) -> u32 {
    legacy(code, user, reserved, |root| root.remove(LAST))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListForceResolutionW(
    code: LPCWSTR,
    user: LPCWSTR,
    reserved: u32,
) -> u32 {
    legacy(code, user, reserved, |root| root.remove(LAST))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearAllExA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
) -> u32 {
    clear_all(code, sid, ctx, flags)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearAllExW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
) -> u32 {
    clear_all(code, sid, ctx, flags)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddSourceExA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    source: LPCSTR,
    index: u32,
) -> u32 {
    edit_source(code, sid, ctx, flags, source, index, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddSourceExW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    source: LPCWSTR,
    index: u32,
) -> u32 {
    edit_source(code, sid, ctx, flags, source, index, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearSourceA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    source: LPCSTR,
) -> u32 {
    edit_source(code, sid, ctx, flags, source, 0, true)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearSourceW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    source: LPCWSTR,
) -> u32 {
    edit_source(code, sid, ctx, flags, source, 0, true)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListEnumSourcesA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    index: u32,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    enum_sources(code, sid, ctx, flags, index, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListEnumSourcesW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    index: u32,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    enum_sources(code, sid, ctx, flags, index, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListGetInfoA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    property: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    get_info(code, sid, ctx, flags, property, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListGetInfoW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    property: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    get_info(code, sid, ctx, flags, property, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListSetInfoA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    property: LPCSTR,
    value: LPCSTR,
) -> u32 {
    set_info(code, sid, ctx, flags, property, value)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListSetInfoW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    property: LPCWSTR,
    value: LPCWSTR,
) -> u32 {
    set_info(code, sid, ctx, flags, property, value)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddMediaDiskA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    disk: u32,
    label: LPCSTR,
    prompt: LPCSTR,
) -> u32 {
    edit_media(code, sid, ctx, flags, disk, label, prompt, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListAddMediaDiskW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    disk: u32,
    label: LPCWSTR,
    prompt: LPCWSTR,
) -> u32 {
    edit_media(code, sid, ctx, flags, disk, label, prompt, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearMediaDiskA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    disk: u32,
) -> u32 {
    edit_media(
        code,
        sid,
        ctx,
        flags,
        disk,
        std::ptr::null(),
        std::ptr::null(),
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListClearMediaDiskW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    disk: u32,
) -> u32 {
    edit_media(
        code,
        sid,
        ctx,
        flags,
        disk,
        std::ptr::null(),
        std::ptr::null(),
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListEnumMediaDisksA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
    index: u32,
    disk: *mut u32,
    label: LPSTR,
    label_len: *mut u32,
    prompt: LPSTR,
    prompt_len: *mut u32,
) -> u32 {
    enum_media(
        code, sid, ctx, flags, index, disk, label, label_len, prompt, prompt_len,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListEnumMediaDisksW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
    index: u32,
    disk: *mut u32,
    label: LPWSTR,
    label_len: *mut u32,
    prompt: LPWSTR,
    prompt_len: *mut u32,
) -> u32 {
    enum_media(
        code, sid, ctx, flags, index, disk, label, label_len, prompt, prompt_len,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListForceResolutionExA(
    code: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    flags: u32,
) -> u32 {
    force(code, sid, ctx, flags).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiSourceListForceResolutionExW(
    code: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    flags: u32,
) -> u32 {
    force(code, sid, ctx, flags).err().unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    #[test]
    fn legacy_account_selection_keeps_managed_user_and_machine_lists_separate() {
        const PRODUCT: &str = "{A97AAD1A-A826-48D9-BD96-5CCE71D29B9B}";
        const CURRENT: &str = r"Guest\Account";
        let code = packed(PRODUCT).unwrap();
        let sid = user_sid().unwrap();
        let select = |account: &str| {
            user_location(&code, account, CURRENT)?
                .open(false)?
                .text("PackageName")
        };
        let install = |mode: Context, name: &str| unsafe {
            let (root, path) = mode.key(&sid, "Products", &code);
            let product = Fixture::new(root, path.clone());
            let list = Fixture::new(root, format!(r"{path}\SourceList"));
            list.set("PackageName", 1, name);
            [list, product]
        };
        let _machine = install(Context::Machine, "machine.msi");
        assert_eq!(select(CURRENT), Err(ERROR_UNKNOWN_PRODUCT));
        assert_eq!(select(r"Guest\Unknown"), Err(ERROR_BAD_USERNAME));
        assert_eq!(select("Account"), Err(ERROR_BAD_USERNAME));
        let _managed = install(Context::Managed, "managed.msi");
        assert_eq!(select(CURRENT), Ok(Some("managed.msi".to_owned())));
        {
            let _user = install(Context::User, "user.msi");
            assert_eq!(select(r"gUEst\ACCOUNT"), Ok(Some("user.msi".to_owned())));
            let machine = legacy_location(PRODUCT, "").unwrap().open(false).unwrap();
            assert_eq!(
                machine.text("PackageName"),
                Ok(Some("machine.msi".to_owned()))
            );
        }
        assert_eq!(select(CURRENT), Ok(Some("managed.msi".to_owned())));
    }
}
