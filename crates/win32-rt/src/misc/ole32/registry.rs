//! OLE class registration, IEnumOLEVERB and IEnumFORMATETC using virtual HKCR.
//!
//! Adapted from Wine 12.0-rc2 dlls/ole32/{ole2.c,compobj.c,moniker.c},
//! include/{oleidl.idl,ole2.h,objbase.h,winerror.h}.
//! Copyright 1995 Martin von Loewis, 1998 Justin Bradford, 1998-2002 Marcus
//! Meissner, 1999 Francis Beaudet, Noel Borthwick, Sylvain St-Germain,
//! Noomen Hamza and Paul Quinn, 1999-2000 Abey George, 2003 Alexandre
//! Julliard, 2004 Mike Hearn, 2005 Juan Lang, 2005-2007 Robert Shearman
//! and 2011 Adam Martinson for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::clipboard::{new_enumerator, EnumCursor, Format};
use super::{
    guid_string, lookup_progid_clsid, CLSIDFromString, CoTaskMemAlloc, HKEY_CLASSES_ROOT_RAW,
    REGDB_E_CLASSNOTREG,
};
use crate::advapi32::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueW,
};
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr, Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::coml2::{ReadClassStg, StgIsStorageFile, StgOpenStorage};
use crate::strings::{from_wide, to_wide_z};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_FALSE, S_OK};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};

const REGDB_E_READREGDB: HRESULT = 0x8004_0150u32 as i32;
const REGDB_E_WRITEREGDB: HRESULT = 0x8004_0151u32 as i32;
const REGDB_E_KEYMISSING: HRESULT = 0x8004_0152u32 as i32;
const OLEOBJ_E_NOVERBS: HRESULT = 0x8004_0180u32 as i32;
const OLEOBJ_E_INVALIDVERB: HRESULT = 0x8004_0181u32 as i32;
const MK_E_INVALIDEXTENSION: HRESULT = 0x8004_01e6u32 as i32;
const HKCR: HANDLE = HKEY_CLASSES_ROOT_RAW as HANDLE;
const KEY_READ: u32 = 0x20019;
const KEY_WRITE: u32 = 0x20006;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const USERCLASSTYPE_FULL: u32 = 1;

type Hr<T> = Result<T, HRESULT>;

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

unsafe fn class_name(id: *const Guid) -> Hr<String> {
    if id.is_null() || inaccessible(id as usize, size_of::<Guid>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    Ok(guid_string(id.cast()))
}

// Only opened (never predefined) handles are owned here. Cloned enumerators
// keep the key alive independently, while observing live registry changes.
struct Key(usize);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.handle());
        }
    }
}

impl Key {
    fn handle(&self) -> HANDLE {
        self.0 as HANDLE
    }

    unsafe fn open(root: HANDLE, path: &str, access: u32, missing: HRESULT) -> Hr<Self> {
        let mut handle = null_mut();
        match RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, access, &mut handle) {
            0 if !handle.is_null() => Ok(Self(handle as usize)),
            2 => Err(missing),
            _ => Err(REGDB_E_READREGDB),
        }
    }

    unsafe fn class(id: *const Guid, access: u32) -> Hr<Self> {
        Self::open(
            HKCR,
            &format!("CLSID\\{}", class_name(id)?),
            access,
            REGDB_E_CLASSNOTREG,
        )
    }

    unsafe fn subkey(&self, name: &str) -> Hr<Self> {
        Self::open(self.handle(), name, KEY_READ, REGDB_E_KEYMISSING)
    }

    unsafe fn query(&self, name: *const u16, data: *mut u8, bytes: &mut u32) -> Hr<u32> {
        let mut ty = 0;
        if RegQueryValueExW(self.handle(), name, null_mut(), &mut ty, data, bytes) != 0 {
            return Err(REGDB_E_READREGDB);
        }
        Ok(ty)
    }

    // Keep the original UTF-16 code units. REG_SZ need not contain the
    // terminating NUL, so never pass its raw bytes to an unbounded reader.
    unsafe fn text(&self) -> Hr<Vec<u16>> {
        self.text_value(null())
    }

    unsafe fn text_value(&self, name: *const u16) -> Hr<Vec<u16>> {
        let mut bytes = 0;
        self.query(name, null_mut(), &mut bytes)?;
        if bytes == 0 || bytes % 2 != 0 {
            return Err(REGDB_E_READREGDB);
        }
        let count = bytes as usize / 2;
        let mut data = Vec::<u16>::new();
        data.try_reserve_exact(count + 1)
            .map_err(|_| E_OUTOFMEMORY)?;
        data.resize(count + 1, 0);
        let kind = self.query(name, data.as_mut_ptr().cast(), &mut bytes)?;
        if !matches!(kind, REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ) || bytes % 2 != 0 {
            return Err(REGDB_E_READREGDB);
        }
        let end = data.iter().position(|&u| u == 0).unwrap_or(count);
        data.truncate(end);
        Ok(data)
    }

    unsafe fn status(&self) -> Option<u32> {
        let mut data = [0u16; 20];
        let mut bytes = size_of_val(&data) as u32;
        match self
            .query(null(), data.as_mut_ptr().cast(), &mut bytes)
            .ok()?
        {
            REG_DWORD if bytes == 4 => Some(u32::from(data[0]) | u32::from(data[1]) << 16),
            REG_SZ | REG_MULTI_SZ | REG_EXPAND_SZ if bytes % 2 == 0 => {
                Some(decimal(&data[..bytes as usize / 2], false))
            }
            _ => None,
        }
    }

    unsafe fn entry_name(&self, index: u32, value: bool) -> Hr<Option<Vec<u16>>> {
        let mut name = [0u16; 256];
        let mut count = name.len() as u32;
        let status = if value {
            RegEnumValueW(
                self.handle(),
                index,
                name.as_mut_ptr(),
                &mut count,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        } else {
            RegEnumKeyExW(
                self.handle(),
                index,
                name.as_mut_ptr(),
                &mut count,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match status {
            0 => Ok(Some(name[..count as usize].to_vec())),
            259 => Ok(None), // ERROR_NO_MORE_ITEMS
            _ => Err(REGDB_E_READREGDB),
        }
    }
}

// ISurrogate::LoadDllServer is only appropriate for an explicitly registered
// DllSurrogate. Accept an empty REG_SZ (the default surrogate), but never
// pass an arbitrary registry string to the activation or library loader.
pub(in crate::misc) unsafe fn has_dll_surrogate(class: &Guid) -> bool {
    let saved = crate::teb::last_error();
    let result = (|| -> Hr<bool> {
        let key = Key::class(class, KEY_READ)?;
        let mut appid = key.text_value(to_wide_z("AppID").as_ptr())?;
        if appid.len() != 38 || appid[0] != b'{' as u16 || appid[37] != b'}' as u16 {
            return Ok(false);
        }
        appid.push(0);
        let mut id = Guid::ZERO;
        if CLSIDFromString(appid.as_ptr(), (&mut id as *mut Guid).cast()) != S_OK {
            return Ok(false);
        }
        let app = Key::open(
            HKCR,
            &format!("AppID\\{}", class_name(&id)?),
            KEY_READ,
            REGDB_E_KEYMISSING,
        )?;
        let mut bytes = 0;
        let kind = app.query(to_wide_z("DllSurrogate").as_ptr(), null_mut(), &mut bytes)?;
        Ok(matches!(kind, REG_SZ | REG_EXPAND_SZ) && bytes % 2 == 0)
    })();
    crate::teb::set_last_error(saved);
    result.unwrap_or(false)
}

// wcstol/wcstoul in base 10 accept an initial sign and stop at the first
// nondigit. A DWORD is 32 bits on Win64, as is the signed verb identifier.
fn decimal(mut text: &[u16], signed: bool) -> u32 {
    while matches!(text.first(), Some(9..=13 | 32)) {
        text = &text[1..];
    }
    let negative = text.first() == Some(&45);
    if matches!(text.first(), Some(43 | 45)) {
        text = &text[1..];
    }
    let mut value = 0u64;
    for &unit in text {
        if !(48..=57).contains(&unit) {
            break;
        }
        value = value * 10 + u64::from(unit - 48);
        if value > u64::from(u32::MAX) {
            return if !signed {
                u32::MAX
            } else if negative {
                i32::MIN as u32
            } else {
                i32::MAX as u32
            };
        }
    }
    let value = if negative {
        -(value as i64)
    } else {
        value as i64
    };
    if signed {
        value.clamp(i32::MIN as i64, i32::MAX as i64) as u32
    } else {
        value as u32
    }
}

unsafe fn task_string(data: &[u16]) -> Hr<*mut u16> {
    let out = CoTaskMemAlloc((data.len() + 1) * 2).cast::<u16>();
    if out.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    // An IMallocSpy may prefix the returned task allocation by an odd
    // number of bytes. Copy UTF-16 as bytes and terminate unaligned.
    std::ptr::copy_nonoverlapping(
        data.as_ptr().cast::<u8>(),
        out.cast::<u8>(),
        std::mem::size_of_val(data),
    );
    out.add(data.len()).write_unaligned(0);
    Ok(out)
}

pub unsafe extern "win64" fn OleGetAutoConvert(old: *const Guid, new: *mut Guid) -> HRESULT {
    if !writable(new) {
        return E_INVALIDARG;
    }
    let result = Key::class(old, KEY_READ).and_then(|key| key.subkey("AutoConvertTo"));
    let key = match result {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let mut text = match key.text() {
        Ok(value) if value.len() <= 38 => value,
        Err(E_OUTOFMEMORY) => return E_OUTOFMEMORY,
        _ => return REGDB_E_KEYMISSING,
    };
    text.push(0);
    CLSIDFromString(text.as_ptr(), new.cast())
}

pub unsafe extern "win64" fn OleSetAutoConvert(old: *const Guid, new: *const Guid) -> HRESULT {
    let key = match Key::class(old, KEY_READ | KEY_WRITE) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let value = match class_name(new) {
        Ok(value) => to_wide_z(&value),
        Err(hr) => return hr,
    };
    if RegSetValueW(
        key.handle(),
        to_wide_z("AutoConvertTo").as_ptr(),
        REG_SZ,
        value.as_ptr(),
        value.len() as u32 * 2,
    ) == 0
    {
        S_OK
    } else {
        REGDB_E_WRITEREGDB
    }
}

unsafe fn user_type(id: *const Guid, form: u32) -> Hr<*mut u16> {
    let class = Key::class(id, KEY_READ)?;
    if form != USERCLASSTYPE_FULL {
        if let Ok(aux) = class.subkey(&format!("AuxUserType\\{}", form as i32)) {
            match aux.text() {
                Ok(value) => return task_string(&value),
                Err(E_OUTOFMEMORY) => return Err(E_OUTOFMEMORY),
                Err(_) => {}
            }
        }
    }
    task_string(&class.text()?)
}

pub unsafe extern "win64" fn OleRegGetUserType(
    id: *const Guid,
    form: u32,
    out: *mut *mut u16,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    match user_type(id, form) {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn OleRegGetMiscStatus(
    id: *const Guid,
    aspect: u32,
    out: *mut u32,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(0);
    let key = match Key::class(id, KEY_READ).and_then(|key| key.subkey("MiscStatus")) {
        Ok(key) => key,
        Err(REGDB_E_KEYMISSING) => return S_OK,
        Err(hr) => return hr,
    };
    let specific = key
        .subkey(&(aspect as i32).to_string())
        .ok()
        .and_then(|sub| sub.status());
    out.write_unaligned(specific.or_else(|| key.status()).unwrap_or(0));
    S_OK
}

#[repr(C)]
struct OleVerb {
    id: i32,
    padding: u32,
    name: *mut u16,
    menu_flags: u32,
    attributes: u32,
}

struct Verbs {
    key: Arc<Key>,
    index: EnumCursor,
}

type Enum = ComObj<Verbs>;
const IID_IENUMOLEVERB: Guid = guid("00000104-0000-0000-c000-000000000046");

unsafe extern "win64" fn verb_qi(
    this: *mut Enum,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IENUMOLEVERB])
}

unsafe fn verb_at(
    key: &Key,
    index: u32,
    allocate: &mut impl FnMut(&[u16]) -> Hr<*mut u16>,
) -> Hr<Option<OleVerb>> {
    let Some(name) = key.entry_name(index, false)? else {
        return Ok(None);
    };
    let text = key
        .subkey(&String::from_utf16_lossy(&name))
        .map_err(|_| REGDB_E_READREGDB)?
        .text()?;
    let mut fields = text.splitn(3, |&u| u == b',' as u16);
    let label = fields.next().ok_or(OLEOBJ_E_INVALIDVERB)?;
    let flags = fields.next().ok_or(OLEOBJ_E_INVALIDVERB)?;
    let attributes = fields.next().ok_or(OLEOBJ_E_INVALIDVERB)?;
    Ok(Some(OleVerb {
        id: decimal(&name, true) as i32,
        padding: 0,
        name: allocate(label)?,
        menu_flags: decimal(flags, true),
        attributes: decimal(attributes, true),
    }))
}

unsafe extern "win64" fn verb_next(
    this: *mut Enum,
    count: u32,
    out: *mut OleVerb,
    fetched: *mut u32,
) -> HRESULT {
    verb_next_with_allocator(this, count, out, fetched, |text| task_string(text))
}

unsafe fn verb_next_with_allocator(
    this: *mut Enum,
    count: u32,
    out: *mut OleVerb,
    fetched: *mut u32,
    mut allocate: impl FnMut(&[u16]) -> Hr<*mut u16>,
) -> HRESULT {
    if !fetched.is_null() {
        if !writable(fetched) {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    }
    if this.is_null() || (count != 0 && out.is_null()) {
        return E_POINTER;
    }
    // The task allocator can release the caller's last reference.
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let verbs = Enum::inner(this);
    for n in 0..count {
        let entry = out.wrapping_add(n as usize);
        if !writable(entry) {
            return E_POINTER;
        }
        // Live registry entries have no fixed snapshot length. Reserve
        // one DWORD index at a time before IMallocSpy can reenter Next,
        // Skip or Reset. Rollback preserves an intervening cursor change.
        let range = verbs.index.reserve(1, u32::MAX as usize);
        if range.count == 0 {
            return S_FALSE;
        }
        let verb = match verb_at(&verbs.key, range.start as u32, &mut allocate) {
            Ok(Some(verb)) => verb,
            result => {
                verbs.index.rollback(&range);
                return result.err().unwrap_or(S_FALSE);
            }
        };
        if !writable(entry) || (!fetched.is_null() && !writable(fetched)) {
            verbs.index.rollback(&range);
            super::CoTaskMemFree(verb.name.cast());
            return E_POINTER;
        }
        entry.write_unaligned(verb);
        if !fetched.is_null() {
            fetched.write_unaligned(n + 1);
        }
    }
    S_OK
}

unsafe extern "win64" fn verb_skip(this: *mut Enum, count: u32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    // Like Wine, advance without querying the registry for a count.
    Enum::inner(this).index.reserve(count, u32::MAX as usize);
    S_OK
}

unsafe extern "win64" fn verb_reset(this: *mut Enum) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    Enum::inner(this).index.reset();
    S_OK
}

unsafe extern "win64" fn verb_clone(this: *mut Enum, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_POINTER;
    }
    let verbs = Enum::inner(this);
    let index = verbs.index.position();
    out.write_unaligned(verb_enumerator(verbs.key.clone(), index));
    S_OK
}

fn verb_enumerator(key: Arc<Key>, index: usize) -> *mut c_void {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            verb_qi as *const () as usize,
            com_add_ref::<Verbs> as *const () as usize,
            com_release::<Verbs> as *const () as usize,
            verb_next as *const () as usize,
            verb_skip as *const () as usize,
            verb_reset as *const () as usize,
            verb_clone as *const () as usize,
        ]
    });
    Enum::new(
        table,
        Verbs {
            key,
            index: EnumCursor::new(index),
        },
    )
    .cast()
}

pub unsafe extern "win64" fn OleRegEnumVerbs(id: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let key = match Key::class(id, KEY_READ).and_then(|key| key.subkey("Verb")) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    match key.entry_name(0, false) {
        Ok(Some(_)) => {
            out.write_unaligned(verb_enumerator(Arc::new(key), 0));
            S_OK
        }
        Ok(None) => OLEOBJ_E_NOVERBS,
        Err(hr) => hr,
    }
}

// Registry enumeration is not guaranteed to be numeric. Both FileType
// and DataFormats use numbered entries. Recognize numbered string values
// and the default values of numbered subkeys.
unsafe fn numbered_entries(key: &Key) -> Hr<Vec<(u32, String)>> {
    let mut records = Vec::new();
    for named in [true, false] {
        let mut index = 0u32;
        while let Some(mut name) = key.entry_name(index, named)? {
            index = index.checked_add(1).ok_or(REGDB_E_READREGDB)?;
            if name.is_empty() || !name.iter().all(|c| (48..=57).contains(c)) {
                continue;
            }
            let label = String::from_utf16(&name).map_err(|_| REGDB_E_READREGDB)?;
            let number = label.parse::<u32>().map_err(|_| REGDB_E_READREGDB)?;
            let raw = if named {
                name.push(0);
                key.text_value(name.as_ptr())?
            } else {
                key.subkey(&label)?.text()?
            };
            let row = String::from_utf16(&raw).map_err(|_| REGDB_E_READREGDB)?;
            records.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            records.push((number, row));
        }
    }
    records.sort_unstable_by_key(|row| row.0);
    if records.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(REGDB_E_READREGDB);
    }
    Ok(records)
}

// https://learn.microsoft.com/en-us/windows/win32/com/dataformats
unsafe fn registered_formats(key: &Key, direction: u32) -> Hr<Vec<Format>> {
    let records = numbered_entries(key)?;
    let mut selected = Vec::new();
    selected
        .try_reserve_exact(records.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for (index, row) in &records {
        // A registered clipboard name can contain commas. Parse the
        // three numeric masks from the right, preserving the name.
        let mut parts = row.rsplitn(4, ',').map(str::trim);
        let mut mask = |valid: u32| -> Hr<u32> {
            let n = parts
                .next()
                .and_then(|p| p.parse::<u32>().ok())
                .ok_or(REGDB_E_READREGDB)?;
            if n == 0 || n & !valid != 0 {
                return Err(REGDB_E_READREGDB);
            }
            Ok(n)
        };
        let flags = mask(3)?;
        let tymed = mask(0x7f)?;
        let aspect = mask(0xf)?;
        let name = parts
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(REGDB_E_READREGDB)?;
        if flags & direction == 0 {
            continue;
        }
        let cf = if name.bytes().all(|ch| ch.is_ascii_digit()) {
            name.parse::<u16>()
                .ok()
                .filter(|&cf| cf != 0)
                .ok_or(REGDB_E_READREGDB)?
        } else if name
            .strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            log::warn!("OleRegEnumFormatEtc cannot interpret a signed clipboard identifier at GetSet index {index}");
            return Err(REGDB_E_READREGDB);
        } else {
            0
        };
        selected.push((
            name,
            Format {
                cf,
                target: Vec::new(),
                aspect,
                index: -1,
                tymed,
            },
        ));
    }

    // Delay registering clipboard atoms until all selected rows validate.
    let mut formats = Vec::new();
    formats
        .try_reserve_exact(selected.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for (name, mut format) in selected {
        if format.cf == 0 {
            let atom = crate::user32::misc::RegisterClipboardFormatW(to_wide_z(name).as_ptr());
            if !(0xc000..=0xffff).contains(&atom) {
                return Err(REGDB_E_READREGDB);
            }
            format.cf = atom as u16;
        }
        formats.push(format);
    }
    Ok(formats)
}

pub unsafe extern "win64" fn OleRegEnumFormatEtc(
    id: *const Guid,
    direction: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if !matches!(direction, 1 | 2) {
        return E_INVALIDARG;
    }
    let result = Key::class(id, KEY_READ)
        .and_then(|key| key.subkey(r"DataFormats\GetSet"))
        .and_then(|key| registered_formats(&key, direction));
    match result {
        Ok(formats) => {
            out.write_unaligned(new_enumerator(Arc::new(formats), 0));
            S_OK
        }
        Err(hr) => hr,
    }
}

const MAX_CCH: usize = 32768;

// Snapshot guest strings before any COM calls. Check each 4 KiB guest
// page independently, including a possibly odd-addressed final WCHAR.
pub(in crate::misc) unsafe fn checked_filename(filename: *const u16) -> Hr<Vec<u16>> {
    if filename.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut units = Vec::new();
    while units.len() < MAX_CCH {
        let p = filename.wrapping_add(units.len());
        let count = ((4096 - (p as usize & 4095)) / 2).clamp(1, MAX_CCH - units.len());
        if inaccessible(p as usize, count * 2, false).is_some() {
            return Err(E_POINTER);
        }
        for i in 0..count {
            let unit = p.add(i).read_unaligned();
            units.push(unit);
            if unit == 0 {
                return Ok(units);
            }
        }
    }
    Err(MK_E_INVALIDEXTENSION)
}

// coml2 also serves host callers and may fall back to a raw host path.
// Only probe storage after resolving a local, mounted, regular guest file.
// Check both the requested name and the expanded absolute path, and keep
// symlinks from turning a mounted path into an unmounted host read.
pub(in crate::misc) fn mounted_file(name: &str) -> bool {
    mounted_path(name).is_some()
}

fn mounted_path(name: &str) -> Option<std::path::PathBuf> {
    let local = |s: &str| {
        !crate::path::is_unc_path(s)
            && !crate::path::is_volume_guid_path(s)
            && crate::path::device_name(s).is_none()
            && !s.starts_with(r"\\.\")
    };
    if name.is_empty() || !local(name) || !local(&crate::path::absolute(name)) {
        return None;
    }
    let path = crate::path::to_host(name)?.canonicalize().ok()?;
    if !path.is_file() || !local(&crate::path::to_win(&path)?) {
        return None;
    }
    Some(path)
}

// The FileType key uses signed decimal or hexadecimal offsets, a length,
// an optional mask and a hexadecimal comparison value. Negative offsets
// count back from EOF. Check ranges before reading, and never allocate a
// buffer based on the declared match length.
// https://learn.microsoft.com/en-us/windows/win32/com/filetype-key
fn matches_span(file: &std::fs::File, length: u64, row: &str) -> bool {
    use std::os::unix::fs::FileExt;
    fn number(text: &str) -> Option<u64> {
        if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).ok()
        } else {
            text.parse().ok()
        }
    }
    fn octet(text: &[u8], pos: usize) -> Option<u8> {
        let hi = char::from(text[2 * pos]).to_digit(16)?;
        let lo = char::from(text[2 * pos + 1]).to_digit(16)?;
        Some(((hi << 4) | lo) as u8)
    }
    let mut cols = row.split(',').map(str::trim);
    let (Some(offset), Some(count), Some(mask), Some(value), None) = (
        cols.next(),
        cols.next(),
        cols.next(),
        cols.next(),
        cols.next(),
    ) else {
        return false;
    };
    let begin = if let Some(back) = offset.strip_prefix('-') {
        number(back).and_then(|distance| length.checked_sub(distance))
    } else {
        number(offset)
    };
    let (Some(begin), Some(count)) = (begin, number(count)) else {
        return false;
    };
    if count == 0
        || begin.checked_add(count).is_none_or(|end| end > length)
        || count.checked_mul(2) != Some(value.len() as u64)
        || (!mask.is_empty() && mask.len() != value.len())
    {
        return false;
    }
    let mut buf = [0u8; 4096];
    let mut cursor = 0;
    while cursor < count as usize {
        let size = (count as usize - cursor).min(buf.len());
        if file
            .read_exact_at(&mut buf[..size], begin + cursor as u64)
            .is_err()
        {
            return false;
        }
        for (i, &byte) in buf[..size].iter().enumerate() {
            let bits = if mask.is_empty() {
                0xff
            } else if let Some(bits) = octet(mask.as_bytes(), cursor + i) {
                bits
            } else {
                return false;
            };
            if octet(value.as_bytes(), cursor + i) != Some(byte & bits) {
                return false;
            }
        }
        cursor += size;
    }
    true
}

// https://learn.microsoft.com/en-us/windows/win32/api/objbase/nf-objbase-getclassfile
// Evaluate all numbered rows for a class as one conjunction. A partial
// match or malformed record cannot establish a class.
unsafe fn file_type_class(host: &std::path::Path) -> Option<Guid> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let root = Key::open(HKCR, "FileType", KEY_READ, REGDB_E_KEYMISSING).ok()?;
    let before = host.metadata().ok()?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .ok()?;
    let actual = file.metadata().ok()?;
    if !actual.is_file()
        || before.dev() != actual.dev()
        || before.ino() != actual.ino()
        || host.canonicalize().ok()?.as_path() != host
    {
        return None;
    }
    let mut index = 0u32;
    while let Ok(Some(name)) = root.entry_name(index, false) {
        index = index.checked_add(1)?;
        let label = String::from_utf16_lossy(&name);
        let Some(bytes) = super::parse_guid_str_braced(&label) else {
            continue;
        };
        let Ok(rows) = root.subkey(&label).and_then(|key| numbered_entries(&key)) else {
            continue;
        };
        if !rows.is_empty()
            && rows
                .iter()
                .all(|(_, row)| matches_span(&file, actual.len(), row))
        {
            return Some(Guid::from_bytes(bytes));
        }
    }
    None
}

unsafe fn extension_progid(file: *const u16) -> Option<String> {
    let mut extension = null();
    if crate::kernel32::string::PathCchFindExtension(file, MAX_CCH, &mut extension) < 0 {
        return None;
    }
    let extension = from_wide(extension);
    if extension.len() < 2 || extension.contains(['\\', '/']) {
        return None;
    }
    let Ok(progid) =
        Key::open(HKCR, &extension, KEY_READ, MK_E_INVALIDEXTENSION).and_then(|key| key.text())
    else {
        return None;
    };
    let progid = String::from_utf16(&progid).ok()?;
    (!progid.is_empty() && !progid.contains(['/', '\\'])).then_some(progid)
}

pub(in crate::misc) unsafe fn package_on_file_drop(file: *const u16) -> bool {
    extension_progid(file).is_some_and(|progid| {
        Key::open(HKCR, &progid, KEY_READ, REGDB_E_KEYMISSING)
            .and_then(|key| key.subkey("PackageOnFileDrop"))
            .is_ok()
    })
}

pub unsafe extern "win64" fn GetClassFile(filename: *const u16, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let units = match checked_filename(filename) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let name = String::from_utf16_lossy(&units[..units.len() - 1]);
    let file = units.as_ptr();
    if let Some(host) = mounted_path(&name) {
        if StgIsStorageFile(file) == S_OK {
            let mut storage = null_mut();
            let hr = StgOpenStorage(file, null_mut(), 0x20, null(), 0, &mut storage);
            if hr < 0 {
                return hr;
            }
            let Some(owner) = ComPtr::from_raw(storage) else {
                return E_POINTER;
            };
            return ReadClassStg(owner.as_ptr(), out);
        }
        if let Some(class) = file_type_class(&host) {
            out.write_unaligned(class);
            return S_OK;
        }
    }
    let Some(progid) = extension_progid(file) else {
        return MK_E_INVALIDEXTENSION;
    };
    match lookup_progid_clsid(&progid) {
        Some(bytes) => {
            out.write_unaligned(Guid::from_bytes(bytes));
            S_OK
        }
        None => MK_E_INVALIDEXTENSION,
    }
}

// During conversion the caller always sees the original class until both
// metadata writes succeed. A failure of either write restores the old class.
pub unsafe extern "win64" fn OleDoAutoConvert(storage: *mut c_void, out: *mut Guid) -> HRESULT {
    use crate::misc::combase::interface::method;
    use crate::misc::coml2::WriteClassStg;

    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(Guid::ZERO);
    if storage.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = method(storage, 17) {
        return hr;
    }
    let mut old = Guid::ZERO;
    let hr = ReadClassStg(storage, &mut old);
    if hr < 0 {
        return hr;
    }
    out.write_unaligned(old);
    let mut new = Guid::ZERO;
    let hr = OleGetAutoConvert(&old, &mut new);
    if hr < 0 {
        return hr;
    }
    // Preflight SetClass, OpenStream and CreateStream before changing
    // metadata. A missing method must not leave the storage half converted.
    for slot in [15, 4, 3] {
        if let Err(hr) = method(storage, slot) {
            return hr;
        }
    }
    let hr = WriteClassStg(storage, &new);
    if hr < 0 {
        return hr;
    }

    let mut format = 0;
    let mut old_type = null_mut();
    if super::ReadFmtUserTypeStg(storage, &mut format, &mut old_type) < 0 {
        format = 0;
    }
    let mut new_type = null_mut();
    OleRegGetUserType(&new, USERCLASSTYPE_FULL, &mut new_type);
    let mut hr = super::WriteFmtUserTypeStg(storage, format, new_type);
    super::CoTaskMemFree(new_type.cast());
    let changed_format = hr >= 0;
    if changed_format {
        hr = super::SetConvertStg(storage, 1);
    }
    if hr < 0 {
        // WriteFmtUserTypeStg derives its CompObj header and ProgID from
        // the current storage class. Restore that class before the label.
        let restore = WriteClassStg(storage, &old);
        if restore < 0 {
            log::warn!("OleDoAutoConvert could not restore the storage class ({restore:#x}) after failure {hr:#x}");
        }
        if changed_format {
            let restore = super::WriteFmtUserTypeStg(storage, format, old_type);
            if restore < 0 {
                log::warn!("OleDoAutoConvert could not restore the original format ({restore:#x}) after failure {hr:#x}");
            }
        }
    } else {
        out.write_unaligned(new);
    }
    super::CoTaskMemFree(old_type.cast());
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetKeyValueW};
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::coml2::{GetConvertStg, StgCreateDocfile, WriteClassStg};
    use crate::misc::ole32::{CoTaskMemFree, ReadFmtUserTypeStg, WriteFmtUserTypeStg};

    fn random_id() -> Guid {
        Guid::from_bytes(crate::misc::new_guid())
    }

    // Only keys freshly created in the process-local guest registry are
    // writable and removable by a fixture. There is no host registry access.
    struct Fixture {
        path: Vec<u16>,
        key: Key,
    }

    impl Fixture {
        unsafe fn create(path: &str) -> Self {
            let mut key = null_mut();
            let mut created = 0;
            let path = to_wide_z(path);
            assert_eq!(
                RegCreateKeyExW(
                    HKCR,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut key,
                    &mut created
                ),
                0
            );
            let key = Key(key as usize);
            assert_eq!(created, 1);
            Self { path, key }
        }

        unsafe fn class(id: &Guid) -> Self {
            Self::create(&format!("CLSID\\{}", class_name(id).unwrap()))
        }

        unsafe fn set(&self, sub: &str, text: &str) {
            let value = to_wide_z(text);
            assert_eq!(
                RegSetValueW(
                    self.key.handle(),
                    to_wide_z(sub).as_ptr(),
                    REG_SZ,
                    value.as_ptr(),
                    value.len() as u32 * 2
                ),
                0
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegDeleteTreeW(HKCR, self.path.as_ptr());
            }
        }
    }

    #[test]
    fn ole_registry_exports_and_missing_class_errors() {
        let get: unsafe extern "win64" fn(*const Guid, *mut Guid) -> HRESULT = OleGetAutoConvert;
        let set: unsafe extern "win64" fn(*const Guid, *const Guid) -> HRESULT = OleSetAutoConvert;
        let convert: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT = OleDoAutoConvert;
        let ty: unsafe extern "win64" fn(*const Guid, u32, *mut *mut u16) -> HRESULT =
            OleRegGetUserType;
        let status: unsafe extern "win64" fn(*const Guid, u32, *mut u32) -> HRESULT =
            OleRegGetMiscStatus;
        let verbs: unsafe extern "win64" fn(*const Guid, *mut *mut c_void) -> HRESULT =
            OleRegEnumVerbs;
        let file: unsafe extern "win64" fn(*const u16, *mut Guid) -> HRESULT = GetClassFile;
        for (name, addr) in [
            ("OleGetAutoConvert", get as *const ()),
            ("OleSetAutoConvert", set as *const ()),
            ("OleDoAutoConvert", convert as *const ()),
            ("OleRegGetUserType", ty as *const ()),
            ("OleRegGetMiscStatus", status as *const ()),
            ("OleRegEnumVerbs", verbs as *const ()),
            ("GetClassFile", file as *const ()),
        ] {
            assert_eq!(crate::lookup("ole32.dll", name), Some(addr));
        }
        unsafe {
            let id = random_id();
            let mut out = id;
            let mut name = std::ptr::dangling_mut::<u16>();
            let mut bits = u32::MAX;
            assert_eq!(set(&id, &Guid::ZERO), REGDB_E_CLASSNOTREG);
            assert_eq!(get(&id, &mut out), REGDB_E_CLASSNOTREG);
            assert_eq!(out, id);
            assert_eq!(ty(&id, 1, &mut name), REGDB_E_CLASSNOTREG);
            assert!(name.is_null());
            assert_eq!(status(&id, 1, &mut bits), REGDB_E_CLASSNOTREG);
            assert_eq!(bits, 0);
            assert_eq!(ty(&id, 1, null_mut()), E_INVALIDARG);
            assert_eq!(convert(null_mut(), &mut out), E_INVALIDARG);
            assert_eq!(out, Guid::ZERO);
            out = id;
            assert_eq!(convert(std::ptr::dangling_mut(), &mut out), E_POINTER);
            assert_eq!(out, Guid::ZERO);
        }
    }

    #[test]
    fn registered_formats_filter_order_snapshot_and_failure() {
        use crate::misc::ole32::clipboard::FormatEtc;
        let enumerate: unsafe extern "win64" fn(*const Guid, u32, *mut *mut c_void) -> HRESULT =
            OleRegEnumFormatEtc;
        assert_eq!(
            crate::lookup("ole32.dll", "OleRegEnumFormatEtc"),
            Some(enumerate as *const ())
        );
        unsafe {
            let id = random_id();
            let mut out = std::ptr::dangling_mut::<u8>().cast::<c_void>();
            assert_eq!(enumerate(&id, 1, &mut out), REGDB_E_CLASSNOTREG);
            assert!(out.is_null());
            let class = Fixture::class(&id);
            assert_eq!(enumerate(&id, 1, &mut out), REGDB_E_KEYMISSING);
            assert!(out.is_null());
            assert_eq!(enumerate(&id, 3, &mut out), E_INVALIDARG);
            assert_eq!(enumerate(&id, 1, null_mut()), E_INVALIDARG);
            class.set(r"DataFormats\GetSet\10", "13, 1, 1, 3");
            class.set(r"DataFormats\GetSet\0", "8,1,1,2");
            let named = to_wide_z("Format, custom, 5, 5, 1");
            assert_eq!(
                RegSetKeyValueW(
                    class.key.handle(),
                    to_wide_z(r"DataFormats\GetSet").as_ptr(),
                    to_wide_z("2").as_ptr(),
                    REG_SZ,
                    named.as_ptr().cast(),
                    (named.len() * 2) as u32
                ),
                0
            );
            assert_eq!(enumerate(&id, 1, &mut out), S_OK);
            let getter = ComPtr::from_raw(out).unwrap();
            assert_eq!(enumerate(&id, 2, &mut out), S_OK);
            let setter = ComPtr::from_raw(out).unwrap();
            for invalid in [
                "0,1,1,1",
                "13,1,1,0",
                "13,1,128,1",
                "13,0,1,1",
                "bad,1",
                "-3,1,32,1",
            ] {
                class.set(r"DataFormats\GetSet\10", invalid);
                assert_eq!(enumerate(&id, 1, &mut out), REGDB_E_READREGDB);
                assert!(out.is_null());
            }
            drop(class);
            let mut bytes = [0xa5u8; 98];
            let rows = bytes.as_mut_ptr().add(1).cast::<FormatEtc>();
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(
                    getter.as_ptr(),
                    3,
                    3,
                    rows as u64,
                    (&raw mut fetched) as u64
                ),
                S_FALSE
            );
            assert_eq!(fetched, 2);
            let custom = rows.read_unaligned();
            assert_eq!(
                custom.cf,
                crate::user32::misc::RegisterClipboardFormatW(to_wide_z("Format, custom").as_ptr())
                    as u16
            );
            assert_eq!((custom.aspect, custom.tymed, custom.index), (5, 5, -1));
            assert!(custom.ptd.is_null());
            assert_eq!(rows.add(1).read_unaligned().cf, 13);
            assert_eq!((bytes[0], bytes[65], bytes[97]), (0xa5, 0xa5, 0xa5));
            assert_eq!(
                com_call_slot(
                    setter.as_ptr(),
                    3,
                    2,
                    rows as u64,
                    (&raw mut fetched) as u64
                ),
                S_OK
            );
            assert_eq!(fetched, 2);
            assert_eq!(
                (rows.read_unaligned().cf, rows.add(1).read_unaligned().cf),
                (8, 13)
            );
            assert_eq!(com_call_slot(getter.as_ptr(), 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(getter.as_ptr(), 4, 1, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(getter.as_ptr(), 6, (&raw mut out) as u64, 0, 0),
                S_OK
            );
            let copy = ComPtr::from_raw(out).unwrap();
            for item in [copy.as_ptr(), getter.as_ptr()] {
                assert_eq!(com_call_slot(item, 3, 1, rows as u64, 0), S_OK);
                assert_eq!(rows.read_unaligned().cf, 13);
            }
        }
    }

    #[test]
    fn ole_user_type_aspect_and_extension_lookup() {
        unsafe {
            let id = random_id();
            let class = Fixture::class(&id);
            let mut bits = u32::MAX;
            assert_eq!(OleRegGetMiscStatus(&id, 1, &mut bits), S_OK);
            assert_eq!(bits, 0);
            let mut name = null_mut();
            assert_eq!(OleRegGetUserType(&id, 1, &mut name), REGDB_E_READREGDB);
            class.set("", "Résumé document");
            class.set("AuxUserType\\2", "Résumé");
            for (kind, expected) in [
                (1, "Résumé document"),
                (2, "Résumé"),
                (3, "Résumé document"),
            ] {
                assert_eq!(OleRegGetUserType(&id, kind, &mut name), S_OK);
                assert_eq!(from_wide(name), expected);
                CoTaskMemFree(name.cast());
            }
            class.set("MiscStatus", "  +257 trailing");
            let specific = 0x8000_2000u32;
            assert_eq!(
                RegSetKeyValueW(
                    class.key.handle(),
                    to_wide_z("MiscStatus\\4").as_ptr(),
                    null(),
                    REG_DWORD,
                    (&specific as *const u32).cast(),
                    4
                ),
                0
            );
            assert_eq!(OleRegGetMiscStatus(&id, 2, &mut bits), S_OK);
            assert_eq!(bits, 257);
            assert_eq!(OleRegGetMiscStatus(&id, 4, &mut bits), S_OK);
            assert_eq!(bits, specific);

            let suffix = class_name(&id).unwrap();
            let extension = format!(".test{suffix}");
            let progid = format!("Test.Document.{suffix}");
            let ext = Fixture::create(&extension);
            let doc = Fixture::create(&progid);
            ext.set("", &progid);
            doc.set("CLSID", &suffix);
            let mut bytes = [0xa5; 18];
            let out = bytes.as_mut_ptr().add(1).cast::<Guid>();
            let file = to_wide_z(&format!("Q:\\missing\\file{extension}"));
            assert!(!package_on_file_drop(file.as_ptr()));
            doc.set("PackageOnFileDrop", "");
            assert!(package_on_file_drop(file.as_ptr()));
            assert_eq!(GetClassFile(file.as_ptr(), out), S_OK);
            assert_eq!(out.read_unaligned(), id);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            assert_eq!(
                GetClassFile(to_wide_z("Q:\\folder.ext\\file.").as_ptr(), out),
                MK_E_INVALIDEXTENSION
            );
            drop(ext);
            assert_eq!(GetClassFile(file.as_ptr(), out), MK_E_INVALIDEXTENSION);
        }
    }

    #[test]
    fn package_on_drop_must_not_bind_the_registered_document_server() {
        unsafe {
            let id = random_id();
            let suffix = class_name(&id).unwrap();
            let extension = format!(".package{suffix}");
            let progid = format!("Test.Package.{suffix}");
            let ext = Fixture::create(&extension);
            let doc = Fixture::create(&progid);
            ext.set("", &progid);
            doc.set("CLSID", &suffix);
            doc.set("PackageOnFileDrop", "");
            let filename = to_wide_z(&format!(r"Q:\missing\drop{extension}"));
            let mut storage = null_mut();
            assert_eq!(StgCreateDocfile(null(), 0x1012, 0, &mut storage), S_OK);
            let _owner = ComPtr::from_raw(storage).unwrap();
            assert_eq!(WriteClassStg(storage, &id), S_OK);
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                crate::misc::ole32::OleCreateFromFile(
                    &Guid::ZERO,
                    filename.as_ptr(),
                    &crate::com::IID_IUnknown,
                    0,
                    null(),
                    null_mut(),
                    storage,
                    &mut out
                ),
                0x8004_000au32 as i32
            );
            assert!(out.is_null());
            let mut after = Guid::ZERO;
            assert_eq!(ReadClassStg(storage, &mut after), S_OK);
            assert_eq!(after, id);
        }
    }

    #[test]
    fn ole_verb_enum_ownership_live_changes_and_independent_cursors() {
        unsafe {
            assert_eq!(size_of::<OleVerb>(), 24);
            let id = random_id();
            let class = Fixture::class(&id);
            let mut object = null_mut();
            assert_eq!(OleRegEnumVerbs(&id, &mut object), REGDB_E_KEYMISSING);
            class.set("Verb", "");
            assert_eq!(OleRegEnumVerbs(&id, &mut object), OLEOBJ_E_NOVERBS);
            class.set("Verb\\-2", "&Edit, 17,2");
            assert_eq!(OleRegEnumVerbs(&id, &mut object), S_OK);
            let mut other = null_mut();
            assert_eq!(com_call_qi(object, &IID_IENUMOLEVERB, &mut other), S_OK);
            assert_eq!(other, object);
            assert_eq!(com_call_release(other), 1);
            let mut bytes = [0xccu8; 50];
            let out = bytes.as_mut_ptr().add(1).cast::<OleVerb>();
            let mut fetched = 99u32;
            let count = &mut fetched as *mut u32 as u64;
            assert_eq!(com_call_slot(object, 3, 2, out as u64, count), S_FALSE);
            assert_eq!(fetched, 1);
            let item = out.read_unaligned();
            assert_eq!((item.id, item.menu_flags, item.attributes), (-2, 17, 2));
            assert_eq!(from_wide(item.name), "&Edit");
            CoTaskMemFree(item.name.cast());
            assert_eq!(bytes[0], 0xcc);
            assert!(bytes[25..].iter().all(|&b| b == 0xcc));

            assert_eq!(
                com_call_slot(object, 6, &mut other as *mut _ as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(object, 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(other, 3, 1, out as u64, count), S_FALSE);
            assert_eq!(fetched, 0);
            class.set("Verb\\-2", "malformed,1");
            assert_eq!(
                com_call_slot(object, 3, 1, out as u64, count),
                OLEOBJ_E_INVALIDVERB
            );
            assert_eq!(fetched, 0);
            class.set("Verb\\-2", "Repaired,0,0");
            assert_eq!(com_call_slot(object, 3, 1, out as u64, 0), S_OK);
            let item = out.read_unaligned();
            assert_eq!(from_wide(item.name), "Repaired");
            CoTaskMemFree(item.name.cast());
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_slot(other, 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(other, 4, 1, 0, 0), S_OK);
            assert_eq!(com_call_slot(other, 3, 1, out as u64, count), S_FALSE);
            assert_eq!(com_call_release(other), 0);
        }
    }

    #[test]
    fn verb_allocation_preserves_reentrant_cursor_and_retains_enumerator() {
        unsafe {
            let id = random_id();
            let class = Fixture::class(&id);
            class.set("Verb\\0", "First,0,1");
            class.set("Verb\\1", "Second,1,2");
            let mut raw = null_mut();
            assert_eq!(OleRegEnumVerbs(&id, &mut raw), S_OK);
            let iter = raw.cast::<Enum>();
            let mut fetched = 42;
            let mut bytes = [0xa5u8; 26];
            let out = bytes.as_mut_ptr().add(1).cast::<OleVerb>();
            for reset in [false, true] {
                assert_eq!(
                    verb_next_with_allocator(iter, 1, out, &mut fetched, |label| {
                        assert_eq!(String::from_utf16_lossy(label), "First");
                        if reset {
                            assert_eq!(verb_reset(iter), S_OK);
                            assert_eq!(verb_skip(iter, 1), S_OK);
                        }
                        Err(E_OUTOFMEMORY)
                    }),
                    E_OUTOFMEMORY
                );
                assert_eq!(fetched, 0);
                assert_eq!(bytes, [0xa5; 26]);
                assert_eq!(Enum::inner(iter).index.position(), usize::from(reset));
            }
            // The successful call drops the caller's reference inside the
            // allocator. Its returned string remains owned by the caller.
            assert_eq!(
                verb_next_with_allocator(iter, 1, out, &mut fetched, |label| {
                    assert_eq!(com_call_release(raw), 1);
                    task_string(label)
                }),
                S_OK
            );
            assert_eq!(fetched, 1);
            let row = out.read_unaligned();
            assert_eq!(row.id, 1);
            assert_eq!(from_wide(row.name), "Second");
            CoTaskMemFree(row.name.cast());
            assert_eq!((bytes[0], bytes[25]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn ole_auto_convert_updates_class_and_preserves_clipboard_format() {
        unsafe {
            let (old, new) = (random_id(), random_id());
            let _old_class = Fixture::class(&old);
            let new_class = Fixture::class(&new);
            new_class.set("", "Converted document");
            let mut storage = null_mut();
            assert_eq!(StgCreateDocfile(null(), 0x1012, 0, &mut storage), S_OK);
            let _owner = ComPtr::from_raw(storage).unwrap();
            assert_eq!(WriteClassStg(storage, &old), S_OK);
            assert_eq!(
                WriteFmtUserTypeStg(storage, 1, to_wide_z("Original").as_ptr()),
                S_OK
            );
            let mut out = Guid::ZERO;
            assert_eq!(OleDoAutoConvert(storage, &mut out), REGDB_E_KEYMISSING);
            assert_eq!(out, old);
            assert_eq!(OleSetAutoConvert(&old, &new), S_OK);
            assert_eq!(OleGetAutoConvert(&old, &mut out), S_OK);
            assert_eq!(out, new);
            assert_eq!(OleDoAutoConvert(storage, &mut out), S_OK);
            assert_eq!(out, new);
            let mut actual = Guid::ZERO;
            assert_eq!(ReadClassStg(storage, &mut actual), S_OK);
            assert_eq!(actual, new);
            assert_eq!(GetConvertStg(storage), S_OK);
            let mut format = 0;
            let mut name = null_mut();
            assert_eq!(ReadFmtUserTypeStg(storage, &mut format, &mut name), S_OK);
            assert_eq!(
                (format, from_wide(name)),
                (1, "Converted document".to_string())
            );
            CoTaskMemFree(name.cast());
        }
    }

    #[test]
    fn ole_class_file_reads_root_clsid_without_an_extension() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("object"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }

        unsafe {
            let id = random_id();
            let tag = class_name(&id).unwrap();
            let dir = std::env::temp_dir().join(format!("ole-{tag}"));
            std::fs::create_dir(&dir).unwrap();
            let scratch = Scratch(dir);
            let local = scratch.0.canonicalize().unwrap();
            let drive = format!("Q:\\Ole-{tag}");
            let _mount = crate::path::tests::scoped_mount_for_test(&drive, &local);
            let name = to_wide_z(&format!("{drive}\\object"));
            let mut storage = null_mut();
            assert_eq!(
                StgCreateDocfile(name.as_ptr(), 0x1012, 0, &mut storage),
                S_OK
            );
            let owner = ComPtr::from_raw(storage).unwrap();
            assert_eq!(WriteClassStg(storage, &id), S_OK);
            drop(owner);
            let before = std::fs::read(local.join("object")).unwrap();
            // A matching signature must never override a structured
            // storage's root CLSID.
            let signature_id = random_id();
            let pattern =
                Fixture::create(&format!(r"FileType\{}", class_name(&signature_id).unwrap()));
            pattern.set("0", "0,4,,D0CF11E0");
            let mut out = Guid::ZERO;
            assert_eq!(GetClassFile(name.as_ptr(), &mut out), S_OK);
            assert_eq!(out, id);
            assert_eq!(std::fs::read(local.join("object")).unwrap(), before);

            // For a non-compound file both numbered rows must match.
            let plain = [0xab, 0xcd, 0x12, 0x34, 0xfe, 0xfe, 0xfe, 0xfe];
            std::fs::write(local.join("object"), plain).unwrap();
            pattern.set("0", "0x0, 0x4, F0FF0FFF, A0CD0234");
            let tail = to_wide_z("-4,4,,FEFEFEFE");
            assert_eq!(
                RegSetKeyValueW(
                    pattern.key.handle(),
                    null(),
                    to_wide_z("1").as_ptr(),
                    REG_SZ,
                    tail.as_ptr().cast(),
                    (tail.len() * 2) as u32
                ),
                0
            );
            assert_eq!(GetClassFile(name.as_ptr(), &mut out), S_OK);
            assert_eq!(out, signature_id);
            for mismatch in [
                "0, 4,,ABCD1235",
                "-9,1,,AA",
                "0,2,FF,A0CD",
                "1,1,,GH",
                "0,0,,",
                "0,18446744073709551615,,",
                "0xFFFFFFFFFFFFFFFF,1,,00",
            ] {
                pattern.set("0", mismatch);
                out = id;
                assert_eq!(GetClassFile(name.as_ptr(), &mut out), MK_E_INVALIDEXTENSION);
                assert_eq!(out, id);
            }
            assert_eq!(std::fs::read(local.join("object")).unwrap(), plain);
            assert!(!mounted_file(r"\\server\share\object"));
            assert!(!mounted_file("NUL"));
        }
    }

    #[test]
    fn ole_auto_convert_rolls_back_on_a_truncated_ole_stream() {
        unsafe {
            let (old, new) = (random_id(), random_id());
            let _old_class = Fixture::class(&old);
            let new_class = Fixture::class(&new);
            new_class.set("", "Replacement");
            assert_eq!(OleSetAutoConvert(&old, &new), S_OK);
            let mut storage = null_mut();
            assert_eq!(StgCreateDocfile(null(), 0x1012, 0, &mut storage), S_OK);
            let _owner = ComPtr::from_raw(storage).unwrap();
            assert_eq!(WriteClassStg(storage, &old), S_OK);
            assert_eq!(
                WriteFmtUserTypeStg(storage, 1, to_wide_z("Original").as_ptr()),
                S_OK
            );

            // IStorage::CreateStream with no header forces SetConvertStg to
            // fail after writing the new CompObj. The previous name survives.
            let mut stream = null_mut::<c_void>();
            let name = to_wide_z("\u{1}Ole");
            let args = [
                name.as_ptr() as u64,
                0x1012,
                0,
                0,
                &mut stream as *mut _ as u64,
            ];
            let hr = crate::com::com_call_slot_raw(storage, 3, &args).unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            drop(ComPtr::from_raw(stream).unwrap());
            let mut out = Guid::ZERO;
            assert!(OleDoAutoConvert(storage, &mut out) < 0);
            assert_eq!(out, old);
            let mut actual = Guid::ZERO;
            assert_eq!(ReadClassStg(storage, &mut actual), S_OK);
            assert_eq!(actual, old);
            let mut format = 0;
            let mut name = null_mut();
            assert_eq!(ReadFmtUserTypeStg(storage, &mut format, &mut name), S_OK);
            assert_eq!((format, from_wide(name)), (1, "Original".to_string()));
            CoTaskMemFree(name.cast());

            // The restored stream must not retain the replacement class
            // even though ReadFmtUserTypeStg ignores the reserved header.
            use crate::misc::ole32::ole_storage::{read_exact, storage_stream};
            let stream = storage_stream(storage, "\u{1}CompObj", 0, false).unwrap();
            let mut header = [0u8; 28];
            read_exact(&stream, &mut header).unwrap();
            assert_eq!(&header[12..], &old.to_bytes());
        }
    }
}
