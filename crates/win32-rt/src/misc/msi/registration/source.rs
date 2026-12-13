//! Windows Installer source lists. Adapted from Wine 12.0-rc2 dlls/msi/source.c,
//! Copyright 2005 Aric Stewart for CodeWeavers, LGPL-2.1-or-later.
//! Sources are strings in the emulated registry. No path, URL, volume or
//! installer package is opened by these functions.
use super::*;
use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
use std::cell::RefCell;

type ResultCode<T> = Result<T, u32>;
const ERROR_UNKNOWN_PATCH: u32 = 1647;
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

impl Key {
    fn open_source(root: HANDLE, path: &str, write: bool) -> ResultCode<Self> {
        let mut key = null_mut();
        let access = if write { 0x2001f } else { 0x20019 };
        let rc = unsafe { RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, access, &mut key) };
        status(rc)?;
        Ok(Key(key))
    }
    fn subkey(&self, name: &str, create: bool) -> ResultCode<Self> {
        if !create {
            return Self::open_source(self.0, name, false);
        }
        let mut key = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                null_mut(),
                0,
                0x2001f,
                null_mut(),
                &mut key,
                null_mut(),
            )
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
    fn numbered(&self) -> ResultCode<BTreeMap<u32, String>> {
        let mut values = BTreeMap::new();
        for index in 0..=u32::MAX {
            let name = match self.name(index) {
                Ok(name) => name,
                Err(ERROR_NO_MORE_ITEMS) => break,
                Err(ERROR_MORE_DATA) => continue, // unrelated registry metadata
                Err(e) => return Err(e),
            };
            let Ok(id) = name.parse::<u32>() else {
                continue;
            };
            if name != id.to_string() {
                continue;
            }
            let data = self.text(&name)?.ok_or(ERROR_BAD_CONFIGURATION)?;
            values.insert(id, data);
        }
        Ok(values)
    }
}

trait Text: Copy + Default {
    unsafe fn input(ptr: *const Self) -> Option<String>;
    fn encode(value: &str) -> Vec<Self>;
}
impl Text for u8 {
    unsafe fn input(p: LPCSTR) -> Option<String> {
        crate::strings::from_ansi_opt(p)
    }
    fn encode(value: &str) -> Vec<Self> {
        value.as_bytes().to_vec()
    }
}
impl Text for u16 {
    unsafe fn input(p: LPCWSTR) -> Option<String> {
        crate::strings::from_wide_opt(p)
    }
    fn encode(value: &str) -> Vec<Self> {
        value.encode_utf16().collect()
    }
}

unsafe fn output<T: Text>(value: &str, dst: *mut T, len: *mut u32) -> ResultCode<()> {
    if len.is_null() {
        return if dst.is_null() {
            Ok(())
        } else {
            Err(ERROR_INVALID_PARAMETER)
        };
    }
    let mut data = T::encode(value);
    let capacity = len.read_unaligned() as usize;
    len.write_unaligned(data.len() as u32);
    if dst.is_null() {
        return Ok(());
    }
    if capacity <= data.len() {
        return Err(ERROR_MORE_DATA);
    }
    data.push(T::default());
    std::ptr::copy_nonoverlapping(
        data.as_ptr().cast::<u8>(),
        dst.cast::<u8>(),
        std::mem::size_of_val(data.as_slice()),
    );
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
struct Location {
    name: String,
    root: usize,
    patch: bool,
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
        let patch = flags & PATCH != 0;
        let (root, name) = if patch && context != 4 {
            Context::User.key(&user, "Patches", &code)
        } else {
            mode.key(&user, if patch { "Patches" } else { "Products" }, &code)
        };
        Ok(Self {
            name,
            root: root as usize,
            patch,
        })
    }

    fn open(&self, write: bool) -> ResultCode<Key> {
        // An absent product must never be registered by a source-list call.
        let product =
            Key::open_source(self.root as HANDLE, &self.name, false).map_err(|e| match e {
                ERROR_FILE_NOT_FOUND => {
                    if self.patch {
                        ERROR_UNKNOWN_PATCH
                    } else {
                        ERROR_UNKNOWN_PRODUCT
                    }
                }
                _ => e,
            })?;
        let source = Key::open_source(product.0, "SourceList", write).map_err(|e| {
            if e == ERROR_FILE_NOT_FOUND {
                ERROR_BAD_CONFIGURATION
            } else {
                e
            }
        })?;
        // Patch registration and its ownership rules are not modeled. Reading
        // an existing registration is safe, but never partially modify one.
        if self.patch && write {
            return Err(ERROR_FUNCTION_FAILED);
        }
        Ok(source)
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
    let old = key.numbered()?;
    let mut list: Vec<_> = old.values().cloned().collect();
    let prior = list.iter().position(|s| same(s, &value, slash));
    if remove && prior.is_none() {
        return Ok(0);
    }
    if !remove && index == 0 {
        if let Some(i) = prior {
            return Ok((i + 1) as u32);
        }
    }
    if let Some(i) = prior {
        list.remove(i);
    }
    let position = if index == 0 {
        list.len()
    } else {
        (index as usize - 1).min(list.len())
    };
    if !remove {
        list.insert(position, value);
    }
    for (i, item) in list.iter().enumerate() {
        let n = i as u32 + 1;
        if old.get(&n) != Some(item) {
            key.set_text(&n.to_string(), item, 2)?;
        }
    }
    for &n in old.keys() {
        if n == 0 || n as usize > list.len() {
            key.remove(&n.to_string())?;
        }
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
    let root = location.open(true)?;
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
    let root = location.open(true)?;
    let name = disk.to_string();
    if remove {
        return match Key::open_source(root.0, "Media", true) {
            Ok(key) => key.remove(&name),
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
        let values = key.numbered()?;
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
