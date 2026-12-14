//! Resolve MSI component clients and feature names from the guest registry.
//! Adapted from Wine 12.0-rc2 dlls/msi/registry.c and dlls/msi/msi.c.
//! Copyright 2002-2005 Mike McCormack and 2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later.

pub(super) mod advertise;
pub(super) mod maintenance;
pub(super) mod servicing;
pub(super) mod sid_change;
pub(super) mod transaction;
mod transforms;
// Installation context, canonical SID and packed product code.
type Instance = (u32, String, String);
mod directory;
pub use directory::MsiCreateAndVerifyInstallerDirectory;
mod usage;
pub(super) use usage::record_feature_use;
pub use usage::{
    MsiGetFeatureUsageA, MsiGetFeatureUsageW, MsiUseFeatureA, MsiUseFeatureExA, MsiUseFeatureExW,
    MsiUseFeatureW,
};
mod queries;
pub(super) use queries::{qualifier_descriptor, qualifiers};
pub use queries::{
    MsiEnumComponentQualifiersA, MsiEnumComponentQualifiersW, MsiGetUserInfoA, MsiGetUserInfoW,
    MsiIsProductElevatedA, MsiIsProductElevatedW,
};
pub(super) mod state;
pub use state::{MsiQueryComponentStateA, MsiQueryComponentStateW};
mod source;
pub use source::{
    MsiSourceListAddMediaDiskA, MsiSourceListAddMediaDiskW, MsiSourceListAddSourceA,
    MsiSourceListAddSourceExA, MsiSourceListAddSourceExW, MsiSourceListAddSourceW,
    MsiSourceListClearAllA, MsiSourceListClearAllExA, MsiSourceListClearAllExW,
    MsiSourceListClearAllW, MsiSourceListClearMediaDiskA, MsiSourceListClearMediaDiskW,
    MsiSourceListClearSourceA, MsiSourceListClearSourceW, MsiSourceListEnumMediaDisksA,
    MsiSourceListEnumMediaDisksW, MsiSourceListEnumSourcesA, MsiSourceListEnumSourcesW,
    MsiSourceListForceResolutionA, MsiSourceListForceResolutionExA,
    MsiSourceListForceResolutionExW, MsiSourceListForceResolutionW, MsiSourceListGetInfoA,
    MsiSourceListGetInfoW, MsiSourceListSetInfoA, MsiSourceListSetInfoW,
};

use super::*;
use crate::advapi32::{
    ConvertSidToStringSidW, GetTokenInformation, OpenProcessToken, RegCloseKey, RegEnumKeyExW,
    RegEnumValueW, RegGetValueW,
};
use std::ptr::null_mut;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const INSTALLER: &str = r"Software\Microsoft\Windows\CurrentVersion\Installer";
const LOCAL_SYSTEM: &str = "S-1-5-18";
const ERROR_INSTALL_FAILURE: u32 = 1603;
const ERROR_BAD_CONFIGURATION: u32 = 1610;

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

unsafe fn output<T: Text>(value: &str, dst: *mut T, len: *mut u32) -> Result<(), u32> {
    if len.is_null() {
        return if dst.is_null() {
            Ok(())
        } else {
            Err(ERROR_INVALID_PARAMETER)
        };
    }
    let mut data = T::encode(value);
    if dst.is_null() {
        len.write_unaligned(data.len() as u32);
        return Ok(());
    }
    let capacity = len.read_unaligned() as usize;
    len.write_unaligned(data.len() as u32);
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

// The MSI packed GUID representation reverses each of the first three
// fields, then swaps the two hex digits of each remaining byte. It is its
// own inverse on 32-character hex strings.
fn permute(digits: &mut [u8; 32]) {
    digits[..8].reverse();
    digits[8..12].reverse();
    digits[12..16].reverse();
    for pair in digits[16..].chunks_exact_mut(2) {
        pair.reverse();
    }
}

fn packed(guid: &str) -> Option<String> {
    if !is_valid_guid_braced(guid) {
        return None;
    }
    let mut digits = [0u8; 32];
    for (dst, value) in digits
        .iter_mut()
        .zip(guid.bytes().filter(|c| c.is_ascii_hexdigit()))
    {
        *dst = value.to_ascii_uppercase();
    }
    permute(&mut digits);
    String::from_utf8(digits.to_vec()).ok()
}

fn unpacked(name: &str) -> Option<String> {
    let mut digits: [u8; 32] = name.as_bytes().try_into().ok()?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    permute(&mut digits);
    digits.make_ascii_uppercase();
    let s = std::str::from_utf8(&digits).ok()?;
    Some(format!(
        "{{{}-{}-{}-{}-{}}}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    ))
}

struct Key(HANDLE);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn wide_value(&self, name: &str, types: &[u32]) -> Result<Option<Vec<u16>>, u32> {
        let name = to_wide_z(name);
        let mut size = 0;
        let mut ty = 0;
        let query = |data: *mut u8, size: &mut u32, ty: &mut u32| unsafe {
            crate::advapi32::RegQueryValueExW(self.0, name.as_ptr(), null_mut(), ty, data, size)
        };
        match query(null_mut(), &mut size, &mut ty) {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_SUCCESS => (),
            e => return Err(e),
        }
        if !types.contains(&ty) || size % 2 != 0 || size > 1024 * 1024 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let mut data = vec![0u16; size as usize / 2];
        let rc = query(data.as_mut_ptr().cast(), &mut size, &mut ty);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        if !types.contains(&ty) || size % 2 != 0 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        data.truncate(size as usize / 2);
        Ok(Some(data))
    }

    // Keep the terminator in the returned list so descriptor parsers can
    // borrow individual NUL-terminated items. Do not silently hide later
    // registrations after a premature empty item. Zero padding is harmless.
    fn multi_text(&self, name: &str) -> Result<Option<Vec<u16>>, u32> {
        let Some(mut data) = self.wide_value(name, &[7])? else {
            return Ok(None);
        };
        let end = data
            .windows(2)
            .position(|pair| pair == [0, 0])
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        if (end != 0 && data[0] == 0) || data[end + 2..].iter().any(|&unit| unit != 0) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        data.truncate(end + 2);
        Ok(Some(data))
    }

    fn sized_text(&self, name: &str) -> Result<Option<(String, u32)>, u32> {
        let Some(data) = self.wide_value(name, &[1, 2])? else {
            return Ok(None);
        };
        // REG_SZ and REG_EXPAND_SZ hold one string. Keep the actual
        // byte count for MsiQueryComponentState, allowing zero padding.
        // Never let a truncated or lossy name select a different package,
        // registered component or source during a later lookup.
        let n = data.iter().position(|&u| u == 0).unwrap_or(data.len());
        if data[n..].iter().any(|&unit| unit != 0) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let text = String::from_utf16(&data[..n]).map_err(|_| ERROR_BAD_CONFIGURATION)?;
        Ok(Some((text, (data.len() * 2) as u32)))
    }

    fn text(&self, name: &str) -> Result<Option<String>, u32> {
        Ok(self.sized_text(name)?.map(|(s, _)| s))
    }
    fn open(root: HANDLE, path: &str) -> Option<Self> {
        let mut key = null_mut();
        let status = unsafe { install137::open_key(root, path, 0x20119, &mut key) };
        (status == ERROR_SUCCESS).then(|| Self(key))
    }

    fn name(&self, index: u32) -> Result<String, u32> {
        self.value_name(index, &mut [0u16; 39])
    }

    // Installer's Products and Components subkeys are packed GUIDs. Skip
    // malformed or unrelated siblings without interpreting them as codes.
    fn packed_subkeys(&self) -> impl Iterator<Item = Result<String, u32>> + '_ {
        let mut indices = 0..=u32::MAX;
        std::iter::from_fn(move || loop {
            let mut name = [0u16; 33];
            let mut len = name.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    self.0,
                    indices.next()?,
                    name.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            match rc {
                ERROR_NO_MORE_ITEMS => return None,
                ERROR_MORE_DATA => continue,
                ERROR_SUCCESS if len != 32 => continue,
                ERROR_SUCCESS => (),
                error => return Some(Err(error)),
            }
            let code = String::from_utf16_lossy(&name[..32]);
            if code.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(Ok(code));
            }
        })
    }

    fn value_name(&self, index: u32, name: &mut [u16]) -> Result<String, u32> {
        let mut len = name.len() as u32;
        let status = unsafe {
            RegEnumValueW(
                self.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(status);
        }
        Ok(String::from_utf16_lossy(&name[..len as usize]))
    }
}

// Match the user identity exposed to guest installers. No host accounts or
// credentials are opened, and every temporary token and string is released.
fn user_sid() -> Option<String> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(crate::kernel32::process::GetCurrentProcess(), 8, &mut token) == FALSE {
            return None;
        }
        // TOKEN_USER followed by the largest Windows SID (SECURITY_MAX_SID_SIZE).
        let mut buf = [0u8; 16 + 68];
        let mut used = 0;
        let ok = GetTokenInformation(token, 1, buf.as_mut_ptr(), buf.len() as u32, &mut used);
        crate::kernel32::threads::CloseHandle(token);
        if ok == FALSE {
            return None;
        }
        let sid = buf.as_ptr().cast::<*const u8>().read_unaligned();
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == FALSE {
            return None;
        }
        let result = read_wide_z(text, 256);
        crate::kernel32::memory::LocalFree(text.cast());
        Some(result)
    }
}

#[derive(Clone, Copy)]
enum Context {
    Managed,
    Machine,
    User,
}

impl Context {
    fn resolve(context: u32, requested: Option<&str>) -> Result<(Self, String), u32> {
        if requested.is_some_and(|s| s.eq_ignore_ascii_case(LOCAL_SYSTEM)) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        match context {
            4 if requested.is_none() => Ok((Self::Machine, LOCAL_SYSTEM.to_owned())),
            1 | 2 => {
                let current = user_sid().ok_or(ERROR_ACCESS_DENIED)?;
                if requested.is_some_and(|s| !current.eq_ignore_ascii_case(s)) {
                    return Err(ERROR_ACCESS_DENIED);
                }
                Ok((
                    if context == 1 {
                        Self::Managed
                    } else {
                        Self::User
                    },
                    current,
                ))
            }
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }
    fn key(&self, user: &str, kind: &str, code: &str) -> (HANDLE, String) {
        match self {
            Context::Managed => (
                HKLM,
                format!(r"{INSTALLER}\Managed\{user}\Installer\{kind}\{code}"),
            ),
            Context::Machine => (HKLM, format!(r"Software\Classes\Installer\{kind}\{code}")),
            Context::User => (HKCU, format!(r"Software\Microsoft\Installer\{kind}\{code}")),
        }
    }
}

// Product, component and patch enumerators share the context bitmask
// rules. The guest's only user account is its current user.
const ALL_CONTEXTS: u32 = 1 | 2 | 4;

fn enumeration_user(user: Option<&str>, contexts: u32) -> Result<Option<&str>, u32> {
    if contexts == 0
        || contexts & !ALL_CONTEXTS != 0
        || (contexts == 4 && user.is_some())
        || user.is_some_and(|s| s.eq_ignore_ascii_case(LOCAL_SYSTEM))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(user.filter(|s| !s.eq_ignore_ascii_case("S-1-1-0")))
}

fn context(user: &str, product: &str) -> Option<Context> {
    [Context::Managed, Context::Machine, Context::User]
        .into_iter()
        .find(|ctx| {
            if user.is_empty() && !matches!(ctx, Context::Machine) {
                return false;
            }
            let (root, path) = ctx.key(user, "Products", product);
            Key::open(root, &path).is_some()
        })
}

pub(super) fn component_product(component: &str) -> Result<String, u32> {
    let code = packed(component).ok_or(ERROR_INVALID_PARAMETER)?;
    let user = user_sid().unwrap_or_default();
    let key = [user.as_str(), LOCAL_SYSTEM]
        .into_iter()
        .filter(|sid| !sid.is_empty())
        .find_map(|sid| {
            Key::open(
                HKLM,
                &format!(r"{INSTALLER}\UserData\{sid}\Components\{code}"),
            )
        })
        .ok_or(ERROR_UNKNOWN_COMPONENT)?;
    let clients = component::client_codes(&key)?;
    if clients.is_empty() {
        return Err(ERROR_UNKNOWN_COMPONENT);
    }
    for name in &clients {
        // A single client identifies its product directly. With multiple
        // clients, prefer a product that is actually registered.
        if clients.len() == 1 || context(&user, name).is_some() {
            return unpacked(name).ok_or(ERROR_BAD_CONFIGURATION);
        }
    }
    Err(ERROR_INSTALL_FAILURE)
}

pub unsafe extern "win64" fn MsiGetProductCodeW(component: LPCWSTR, product: LPWSTR) -> u32 {
    if component.is_null() || product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match component_product(&read_wide_z(component, 39)) {
        Ok(code) => {
            write_wide_z(product, 39, &code);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiGetProductCodeA(component: LPCSTR, product: LPSTR) -> u32 {
    if component.is_null() || product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match component_product(&read_ansi_z(component, 39)) {
        Ok(code) => {
            write_ansi_z(product, 39, &code);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

// The automation lists are independent snapshots. Their iteration must
// not advance or reset the calling thread's public MSI enumeration cursors.
fn collect_pairs(
    mut read: impl FnMut(u32) -> Result<(String, String), u32>,
) -> Result<Vec<(String, String)>, u32> {
    let mut values = Vec::new();
    for index in 0..=u32::MAX {
        let pair = match read(index) {
            Ok(pair) => pair,
            Err(ERROR_NO_MORE_ITEMS) => break,
            Err(error) => return Err(error),
        };
        values.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
        values.push(pair);
    }
    Ok(values)
}

struct Features {
    names: Option<Key>,
    root: HANDLE,
    parents: String,
    _pin: install137::ContextPin,
}

impl Features {
    fn open(product: &str) -> Result<Self, u32> {
        let pin = install137::ContextPin::acquire(false)?;
        let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
        let user = user_sid().unwrap_or_default();
        let ctx = context(&user, &code).ok_or(ERROR_UNKNOWN_PRODUCT)?;
        let sid = if matches!(ctx, Context::Machine) {
            LOCAL_SYSTEM
        } else {
            user.as_str()
        };
        let path = format!(r"{INSTALLER}\UserData\{sid}\Products\{code}\Features");
        let (root, parents) = ctx.key(&user, "Features", &code);
        // A direct advertisement has no installed component list. In that
        // case the advertisement branch itself enumerates the features.
        let names = Key::open(HKLM, &path).or_else(|| {
            if state::user_product(sid, &code, "InstallProperties").is_none() {
                Key::open(root, &parents)
            } else {
                None
            }
        });
        Ok(Self {
            names,
            root,
            parents,
            _pin: pin,
        })
    }

    fn entry(&self, index: u32) -> Result<(String, String), u32> {
        let name = self
            .names
            .as_ref()
            .ok_or(ERROR_NO_MORE_ITEMS)?
            .name(index)?;
        let mut parent = [0u16; 40];
        let mut size = std::mem::size_of_val(&parent) as u32;
        let mut key = null_mut();
        let status = unsafe { install137::open_key(self.root, &self.parents, 0x20119, &mut key) };
        let status = if status == ERROR_SUCCESS {
            let key = Key(key);
            unsafe { RegGetValueW(
                key.0,
                std::ptr::null(),
                to_wide_z(&name).as_ptr(),
                2,
                null_mut(),
                parent.as_mut_ptr().cast(),
                &mut size,
            ) }
        } else {
            status
        };
        let parent = match status {
            ERROR_SUCCESS => {
                // An optional 0x06 prefix marks an absent feature.
                let len = parent.iter().position(|&c| c == 0).unwrap_or(parent.len());
                let text = String::from_utf16_lossy(&parent[..len]);
                text.strip_prefix('\u{6}').unwrap_or(&text).to_owned()
            }
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => String::new(),
            // An invalid value type, unreadable key, or oversized parent is not
            // evidence that this is a top-level feature.
            e => return Err(e),
        };
        if parent.encode_utf16().count() > 38 {
            return Err(ERROR_MORE_DATA);
        }
        Ok((name, parent))
    }
}

pub(super) fn feature(product: &str, index: u32) -> Result<(String, String), u32> {
    Features::open(product)?.entry(index)
}

// The installed component list drops advertised features. A descriptor
// with no feature name must still be unambiguous across both lists.
pub(super) fn sole_feature(product: &str) -> Result<String, u32> {
    let list = Features::open(product)?;
    let advertised = Key::open(list.root, &list.parents);
    let mut name: Option<String> = None;
    for key in [list.names, advertised].into_iter().flatten() {
        let current = match key.name(0) {
            Err(ERROR_NO_MORE_ITEMS) => continue,
            other => other?,
        };
        if key.name(1) != Err(ERROR_NO_MORE_ITEMS)
            || name.as_ref().is_some_and(|prev| !prev.eq_ignore_ascii_case(&current))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        name = Some(current);
    }
    name.ok_or(ERROR_INVALID_PARAMETER)
}

pub(super) fn features(product: &str) -> Result<Vec<(String, String)>, u32> {
    let list = Features::open(product)?;
    collect_pairs(|index| list.entry(index))
}

pub(super) mod component;
pub(super) use component::component_codes;
pub(super) mod filelist;
pub(super) mod patch;
pub(super) use patch::patches;
pub(super) mod product;
pub(super) mod provide;

#[cfg(test)]
pub(in crate::misc::msi) mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};

    const COMPONENT: &str = "{B91A458E-E80C-4661-B71E-88395125AA80}";
    const PRODUCT: &str = "{AF108F34-7E61-439D-A70D-367C9C73D50D}";
    const PRODUCT_KEY: &str = "43F801FA16E7D9347AD063C7C9375DD0";
    const COMPONENT_KEY: &str = "E854A19BC08E16647BE188931552AA08";

    pub(in crate::misc::msi) struct Fixture {
        hive: HANDLE,
        path: String,
        pub(super) key: Key,
    }

    impl Fixture {
        pub(in crate::misc::msi) unsafe fn new(hive: HANDLE, path: String) -> Self {
            let mut raw = null_mut();
            let mut disposition = 0;
            assert_eq!(
                RegCreateKeyExW(
                    hive,
                    to_wide_z(&path).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut raw,
                    &mut disposition
                ),
                ERROR_SUCCESS
            );
            let key = Key(raw);
            assert_eq!(disposition, 1, "test key must be freshly created");
            Self { hive, path, key }
        }

        // Keep the whole array alive for the test. Arrays drop in index
        // order, so remove InstallProperties before the parent product.
        pub(in crate::misc::msi) unsafe fn machine_product(
            product: &str,
            local_package: &str,
        ) -> [Self; 3] {
            let code = packed(product).expect("test product GUID");
            let published = Self::new(HKLM, Context::Machine.key("", "Products", &code).1);
            let path = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{code}");
            let user_data = Self::new(HKLM, path.clone());
            let properties = Self::with_value(
                format!(r"{path}\InstallProperties"),
                "LocalPackage",
                local_package,
            );
            properties.dword("WindowsInstaller", 1);
            [properties, user_data, published]
        }

        // Pair with a live machine_product and drop this array first.
        // Index 0 owns the per-product State value.
        pub(in crate::misc::msi) unsafe fn machine_patch(
            product: &str,
            patch: &str,
            local_package: &str,
        ) -> [Self; 3] {
            let product = packed(product).expect("test product GUID");
            let patch = packed(patch).expect("test patch GUID");
            let data = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}");
            let branch = format!(r"{data}\Products\{product}\Patches");
            let list = Self::new(HKLM, branch.clone());
            list.set("AllPatches", 7, &format!("{patch}\0"));
            let association = Self::new(HKLM, format!(r"{branch}\{patch}"));
            association.dword("State", 1);
            let cache = Self::with_value(
                format!(r"{data}\Patches\{patch}"),
                "LocalPackage",
                local_package,
            );
            [association, list, cache]
        }

        pub(in crate::misc::msi) unsafe fn set(&self, name: &str, ty: u32, text: &str) {
            let data = to_wide_z(text);
            assert_eq!(
                RegSetValueExW(
                    self.key.0,
                    to_wide_z(name).as_ptr(),
                    0,
                    ty,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32
                ),
                ERROR_SUCCESS
            );
        }

        pub(in crate::misc::msi) unsafe fn dword(&self, name: &str, value: u32) {
            assert_eq!(
                RegSetValueExW(
                    self.key.0,
                    to_wide_z(name).as_ptr(),
                    0,
                    4,
                    value.to_le_bytes().as_ptr(),
                    4
                ),
                ERROR_SUCCESS
            );
        }

        pub(in crate::misc::msi) unsafe fn with_value(
            path: String,
            key_name: &str,
            text: &str,
        ) -> Self {
            let fixture = Self::new(HKLM, path);
            fixture.set(key_name, 1, text);
            fixture
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegDeleteKeyW(self.hive, to_wide_z(&self.path).as_ptr());
            }
        }
    }

    #[test]
    fn registration_ordinals_match_named_handlers_and_win64_signatures() {
        use super::component::{
            MsiEnumClientsA, MsiEnumClientsExA, MsiEnumClientsExW, MsiEnumClientsW,
            MsiEnumComponentsA, MsiEnumComponentsExA, MsiEnumComponentsExW, MsiEnumComponentsW,
        };
        use super::filelist::{MsiGetPatchFileListA, MsiGetPatchFileListW};
        use super::patch::{
            MsiEnumPatchesA, MsiEnumPatchesExA, MsiEnumPatchesExW, MsiEnumPatchesW,
            MsiGetPatchInfoA, MsiGetPatchInfoExA, MsiGetPatchInfoExW, MsiGetPatchInfoW,
        };
        macro_rules! check {
            ($slot:literal, $name:ident, ($($arg:ty),*) -> $result:ty) => {{
                let handler: unsafe extern "win64" fn($($arg),*) -> $result = $name;
                let address = Some(handler as *const ());
                assert_eq!(crate::lookup("msi.dll", stringify!($name)), address);
                assert_eq!(crate::lookup_ordinal("msi.dll", $slot), address);
            }};
        }
        check!(282, MsiGetPatchFileListA, (LPCSTR, LPCSTR, *mut u32, *mut *mut MSIHANDLE) -> u32);
        check!(283, MsiGetPatchFileListW, (LPCWSTR, LPCWSTR, *mut u32, *mut *mut MSIHANDLE) -> u32);
        check!(36, MsiEnumClientsA, (LPCSTR, u32, LPSTR) -> u32);
        check!(37, MsiEnumClientsW, (LPCWSTR, u32, LPWSTR) -> u32);
        check!(40, MsiEnumComponentsA, (u32, LPSTR) -> u32);
        check!(41, MsiEnumComponentsW, (u32, LPWSTR) -> u32);
        check!(289, MsiEnumComponentsExA, (LPCSTR, u32, u32, LPSTR, *mut u32, LPSTR, *mut u32) -> u32);
        check!(290, MsiEnumComponentsExW, (LPCWSTR, u32, u32, LPWSTR, *mut u32, LPWSTR, *mut u32) -> u32);
        check!(291, MsiEnumClientsExA, (LPCSTR, LPCSTR, u32, u32, LPSTR, *mut u32, LPSTR, *mut u32) -> u32);
        check!(292, MsiEnumClientsExW, (LPCWSTR, LPCWSTR, u32, u32, LPWSTR, *mut u32, LPWSTR, *mut u32) -> u32);
        check!(38, MsiEnumComponentQualifiersA, (LPCSTR, u32, LPSTR, *mut u32, LPSTR, *mut u32) -> u32);
        check!(39, MsiEnumComponentQualifiersW, (LPCWSTR, u32, LPWSTR, *mut u32, LPWSTR, *mut u32) -> u32);
        check!(59, MsiGetFeatureUsageA, (LPCSTR, LPCSTR, *mut u32, *mut u16) -> u32);
        check!(60, MsiGetFeatureUsageW, (LPCWSTR, LPCWSTR, *mut u32, *mut u16) -> u32);
        check!(81, MsiGetUserInfoA, (LPCSTR, LPSTR, *mut u32, LPSTR, *mut u32, LPSTR, *mut u32) -> i32);
        check!(82, MsiGetUserInfoW, (LPCWSTR, LPWSTR, *mut u32, LPWSTR, *mut u32, LPWSTR, *mut u32) -> i32);
        check!(154, MsiUseFeatureA, (LPCSTR, LPCSTR) -> INSTALLSTATE);
        check!(155, MsiUseFeatureW, (LPCWSTR, LPCWSTR) -> INSTALLSTATE);
        check!(178, MsiGetPatchInfoA, (LPCSTR, LPCSTR, LPSTR, *mut u32) -> u32);
        check!(179, MsiGetPatchInfoW, (LPCWSTR, LPCWSTR, LPWSTR, *mut u32) -> u32);
        check!(180, MsiEnumPatchesA, (LPCSTR, u32, LPSTR, LPSTR, *mut u32) -> u32);
        check!(181, MsiEnumPatchesW, (LPCWSTR, u32, LPWSTR, LPWSTR, *mut u32) -> u32);
        check!(192, MsiUseFeatureExA, (LPCSTR, LPCSTR, u32, u32) -> INSTALLSTATE);
        check!(193, MsiUseFeatureExW, (LPCWSTR, LPCWSTR, u32, u32) -> INSTALLSTATE);
        check!(208, MsiSourceListClearAllA, (LPCSTR, LPCSTR, u32) -> u32);
        check!(209, MsiSourceListClearAllW, (LPCWSTR, LPCWSTR, u32) -> u32);
        check!(210, MsiSourceListAddSourceA, (LPCSTR, LPCSTR, u32, LPCSTR) -> u32);
        check!(211, MsiSourceListAddSourceW, (LPCWSTR, LPCWSTR, u32, LPCWSTR) -> u32);
        check!(212, MsiSourceListForceResolutionA, (LPCSTR, LPCSTR, u32) -> u32);
        check!(213, MsiSourceListForceResolutionW, (LPCWSTR, LPCWSTR, u32) -> u32);
        check!(214, MsiIsProductElevatedA, (LPCSTR, *mut BOOL) -> u32);
        check!(215, MsiIsProductElevatedW, (LPCWSTR, *mut BOOL) -> u32);
        check!(222, MsiCreateAndVerifyInstallerDirectory, (u32) -> u32);
        check!(243, MsiGetPatchInfoExA, (LPCSTR, LPCSTR, LPCSTR, u32, LPCSTR, LPSTR, *mut u32) -> u32);
        check!(244, MsiGetPatchInfoExW, (LPCWSTR, LPCWSTR, LPCWSTR, u32, LPCWSTR, LPWSTR, *mut u32) -> u32);
        check!(259, MsiSourceListClearAllExA, (LPCSTR, LPCSTR, u32, u32) -> u32);
        check!(260, MsiSourceListClearAllExW, (LPCWSTR, LPCWSTR, u32, u32) -> u32);
        check!(269, MsiEnumPatchesExA, (LPCSTR, LPCSTR, u32, u32, u32, LPSTR, LPSTR, *mut u32, LPSTR, *mut u32) -> u32);
        check!(270, MsiEnumPatchesExW, (LPCWSTR, LPCWSTR, u32, u32, u32, LPWSTR, LPWSTR, *mut u32, LPWSTR, *mut u32) -> u32);
    }

    #[test]
    fn legacy_sources_and_clear_all_keep_other_types_and_media_properties() {
        use std::ptr::null;

        let product = "{4518730A-D5E3-4DFD-AC72-EA6133F77118}";
        let ansi = format!("{product}\0");
        let wide = to_wide_z(product);
        let (a, w) = (ansi.as_ptr(), wide.as_ptr());
        let root = format!(
            r"Software\Classes\Installer\Products\{}",
            packed(product).unwrap()
        );
        let net = b"D:\\Setup\0".as_ptr();
        let last = "LastUsedSource";
        unsafe {
            assert_eq!(
                MsiSourceListAddSourceA(a, null(), 0, net),
                ERROR_UNKNOWN_PRODUCT
            );
            assert_eq!(
                MsiSourceListAddSourceA(a, null(), 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSourceListForceResolutionW(w, null(), 1),
                ERROR_INVALID_PARAMETER
            );
            let _product = Fixture::new(HKLM, root.clone());
            assert_eq!(
                MsiSourceListClearAllA(a, null(), 0),
                ERROR_BAD_CONFIGURATION
            );
            let src = format!(r"{root}\SourceList");
            let list = Fixture::with_value(src.clone(), "PackageName", "test.msi");
            let network = Fixture::with_value(format!(r"{src}\Net"), "other", "preserve");
            let url = Fixture::with_value(format!(r"{src}\URL"), "1", "https://example.invalid/");
            let media = Fixture::with_value(format!(r"{src}\Media"), "DiskPrompt", "Insert");
            // Index 0 is a valid disk ID but outside both source lists.
            network.set("0", 1, "network metadata");
            url.set("0", 1, "URL metadata");
            media.set("0", 1, "label0;prompt0");
            media.set("17", 1, "label;prompt");
            list.set(last, 1, "u;1;https://example.invalid/");
            assert_eq!(MsiSourceListAddSourceA(a, null(), 0, net), ERROR_SUCCESS);
            assert_eq!(
                MsiSourceListAddSourceW(
                    w,
                    to_wide_z("").as_ptr(),
                    0,
                    to_wide_z(r"E:\setup").as_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                network.key.text("1").unwrap().as_deref(),
                Some("D:\\Setup\\")
            );
            assert_eq!(
                network.key.text("2").unwrap().as_deref(),
                Some("E:\\setup\\")
            );
            assert_eq!(
                MsiSourceListClearAllExA(a, null(), 4, 3),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSourceListClearAllExA(a, null(), 4, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSourceListClearAllExA(a, b"S-1-5-18\0".as_ptr(), 4, 1),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSourceListClearAllA(a, null(), 42),
                ERROR_INVALID_PARAMETER
            );
            assert!(network.key.text("1").unwrap().is_some());
            assert_eq!(MsiSourceListClearAllW(w, null(), 0), ERROR_SUCCESS);
            assert_eq!(network.key.text("1"), Ok(None));
            assert_eq!(network.key.text("2"), Ok(None));
            assert_eq!(
                network.key.text("other").unwrap().as_deref(),
                Some("preserve")
            );
            assert!(url.key.text("1").unwrap().is_some());
            assert!(list.key.text(last).unwrap().is_some());
            assert_eq!(MsiSourceListForceResolutionA(a, null(), 0), ERROR_SUCCESS);
            assert_eq!(list.key.text(last), Ok(None));
            assert!(url.key.text("1").unwrap().is_some());
            list.set(last, 1, "u;1;https://example.invalid/");
            assert_eq!(MsiSourceListClearAllExA(a, null(), 4, 2), ERROR_SUCCESS);
            assert_eq!(list.key.text(last), Ok(None));
            assert_eq!(url.key.text("1"), Ok(None));
            assert!(media.key.text("17").unwrap().is_some());
            assert_eq!(MsiSourceListClearAllExW(w, null(), 4, 4), ERROR_SUCCESS);
            assert_eq!(media.key.text("0"), Ok(None));
            assert_eq!(media.key.text("17"), Ok(None));
            assert_eq!(
                network.key.text("0").unwrap().as_deref(),
                Some("network metadata")
            );
            assert_eq!(url.key.text("0").unwrap().as_deref(), Some("URL metadata"));
            assert_eq!(
                media.key.text("DiskPrompt").unwrap().as_deref(),
                Some("Insert")
            );
            assert_eq!(
                list.key.text("PackageName").unwrap().as_deref(),
                Some("test.msi")
            );
            network.set("5", 2, r"D:\Setup\");
            assert_eq!(
                MsiSourceListSetInfoA(a, null(), 4, 1, b"LastUsedSource\0".as_ptr(), net),
                ERROR_SUCCESS
            );
            assert_eq!(network.key.text("5"), Ok(None));
            assert_eq!(
                network.key.text("1").unwrap().as_deref(),
                Some(r"D:\Setup\")
            );
            assert_eq!(
                list.key.text(last).unwrap().as_deref(),
                Some(r"n;1;D:\Setup")
            );
            assert_eq!(MsiSourceListClearAllA(a, null(), 0), ERROR_SUCCESS);
            assert_eq!(list.key.text(last), Ok(None));
        }
    }

    #[test]
    fn product_management_and_registration_data_are_context_specific() {
        use std::ptr::null;

        let product = "{C4A20128-214D-4D6E-932C-1486D10F2F32}";
        let code = packed(product).unwrap();
        let ansi = format!("{product}\0");
        let a = ansi.as_ptr();
        let mut input = [0xccu8; 80];
        let mut out = [0xccu8; 96];
        unsafe {
            let w = input.as_mut_ptr().add(1).cast::<u16>();
            write_wide_z(w, 39, product);
            let result = out.as_mut_ptr().add(1).cast::<BOOL>();
            let owner = out.as_mut_ptr().add(7).cast::<u16>();
            let org = out.as_mut_ptr().add(31).cast::<u16>();
            let id = out.as_mut_ptr().add(55).cast::<u16>();
            let n = out.as_mut_ptr().add(81).cast::<u32>();
            let m = out.as_mut_ptr().add(85).cast::<u32>();
            let k = out.as_mut_ptr().add(89).cast::<u32>();
            assert_eq!(
                MsiIsProductElevatedW(null(), result),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiIsProductElevatedA(a, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(MsiIsProductElevatedW(w, result), ERROR_UNKNOWN_PRODUCT);
            assert_eq!(MsiGetUserInfoW(w, owner, null_mut(), org, m, id, k), -2);
            assert_eq!(MsiGetUserInfoW(w, owner, n, org, m, id, k), -1);
            assert_eq!(out, [0xcc; 96]);

            let _machine = Fixture::new(HKLM, Context::Machine.key("", "Products", &code).1);
            assert_eq!(MsiIsProductElevatedA(a, result), ERROR_SUCCESS);
            assert_eq!(result.read_unaligned(), TRUE);
            assert_eq!(MsiGetUserInfoW(w, owner, n, org, m, id, k), 0);
            assert_eq!(n.read_unaligned(), 0xcccccccc);
            let properties = Fixture::new(
                HKLM,
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{code}\InstallProperties"),
            );
            n.write_unaligned(12);
            m.write_unaligned(12);
            k.write_unaligned(12);
            assert_eq!(MsiGetUserInfoW(w, owner, n, org, m, id, k), 0);
            assert_eq!((n.read_unaligned(), m.read_unaligned()), (11, 12));
            properties.set("RegOwner", 1, "Zoë");
            properties.set("ProductID", 1, "TEST-1");
            n.write_unaligned(3);
            assert_eq!(MsiGetUserInfoW(w, owner, n, org, m, id, k), -3);
            assert_eq!(owner.read_unaligned(), 0xcccc);
            assert_eq!((n.read_unaligned(), m.read_unaligned()), (3, 12));
            n.write_unaligned(4);
            assert_eq!(MsiGetUserInfoW(w, owner, n, org, m, id, k), 1);
            assert_eq!(read_wide_z(owner, 12), "Zoë");
            assert_eq!(read_wide_z(org, 12), "");
            assert_eq!(read_wide_z(id, 12), "TEST-1");
            assert_eq!(
                (n.read_unaligned(), m.read_unaligned(), k.read_unaligned()),
                (3, 0, 6)
            );
            properties.set("RegCompany", 1, "Labs");
            assert_eq!(
                MsiGetUserInfoA(a, null_mut(), n, null_mut(), m, null_mut(), k),
                1
            );
            assert_eq!(
                (n.read_unaligned(), m.read_unaligned(), k.read_unaligned()),
                (4, 4, 6)
            );
            // A current-user product must not borrow the machine registration.
            let _user = Fixture::new(HKCU, Context::User.key("", "Products", &code).1);
            assert_eq!(MsiIsProductElevatedW(w, result), ERROR_SUCCESS);
            assert_eq!(result.read_unaligned(), FALSE);
            assert_eq!(
                MsiGetUserInfoA(a, null_mut(), n, null_mut(), m, null_mut(), k),
                0
            );
            let user = user_sid().expect("guest SID");
            let _managed = Fixture::new(HKLM, Context::Managed.key(&user, "Products", &code).1);
            assert_eq!(MsiIsProductElevatedW(w, result), ERROR_SUCCESS);
            assert_eq!(result.read_unaligned(), TRUE);
            assert_eq!((out[0], out[5], out[80], out[93]), (0xcc, 0xcc, 0xcc, 0xcc));
        }
    }

    #[test]
    fn published_qualifiers_decode_only_the_first_registration_and_report_both_lengths() {
        let group = "{98D98E70-37BE-4FFE-A1CC-947EC48F2A62}";
        let code = packed(group).unwrap();
        let ansi = format!("{group}\0");
        let wide = to_wide_z(group);
        let (a, w) = (ansi.as_ptr(), wide.as_ptr());
        let name = "A-long-qualifier-beyond-the-ordinary-38-character-limit";
        let desc = "ViX=a=c2g96NBwOqUwM'Core>{vlQdpRj]=khdQ6uv{EQ";
        let mut bytes = [0xccu8; 224];
        unsafe {
            let q = bytes.as_mut_ptr().add(1);
            let app = bytes.as_mut_ptr().add(161);
            let n = bytes.as_mut_ptr().add(211).cast::<u32>();
            let m = bytes.as_mut_ptr().add(217).cast::<u32>();
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 0, q, n, app, m),
                ERROR_UNKNOWN_COMPONENT
            );
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 0, q, null_mut(), app, m),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(qualifiers(group), Err(ERROR_UNKNOWN_COMPONENT));
            let machine = Fixture::new(HKLM, Context::Machine.key("", "Components", &code).1);
            assert!(qualifiers(group).unwrap().is_empty());
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 0, q, n, app, m),
                ERROR_NO_MORE_ITEMS
            );
            let other = "{vlQdpRj]=khdQ6uv{EQOther<second";
            for malformed in [format!("\0{desc}\0"), format!("{desc}\0\0{other}\0")] {
                machine.set(name, 7, &malformed);
                assert_eq!(qualifiers(group), Err(ERROR_BAD_CONFIGURATION));
                assert_eq!(
                    qualifier_descriptor(group, name, Some(COMPONENT)),
                    Err(ERROR_BAD_CONFIGURATION)
                );
            }
            machine.set(name, 7, &format!("{desc}Ä✓\0{other}\0\0"));
            assert_eq!(
                qualifier_descriptor(group, name, Some(COMPONENT)).unwrap(),
                other
            );
            assert_eq!(qualifier_descriptor(group, name, Some(group)), Err(1611));
            assert_eq!(
                qualifier_descriptor(group, name, None).unwrap(),
                format!("{desc}Ä✓")
            );
            assert_eq!(qualifier_descriptor(group, "unknown", None), Err(1611));
            assert_eq!(
                qualifiers(group).unwrap(),
                [(name.to_owned(), "Ä✓".to_owned())]
            );
            n.write_unaligned(1);
            m.write_unaligned(1);
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 0, q, n, app, m),
                ERROR_MORE_DATA
            );
            assert_eq!(
                (n.read_unaligned(), m.read_unaligned()),
                (name.len() as u32, 5)
            );
            assert_eq!((q.read(), app.read()), (0xcc, 0xcc));
            n.write_unaligned(80);
            m.write_unaligned(20);
            assert_eq!(
                MsiEnumComponentQualifiersW(w, 0, q.cast(), n, app.cast(), m),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(q.cast(), 80), name);
            assert_eq!(read_wide_z(app.cast(), 20), "Ä✓");
            assert_eq!(m.read_unaligned(), 2);
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 1, q, n, null_mut(), null_mut()),
                ERROR_NO_MORE_ITEMS
            );
            let user = Fixture::new(HKCU, Context::User.key("", "Components", &code).1);
            user.set("Local", 7, "ViX=a=c2g96NBwOqUwM'Core<Private\0");
            n.write_unaligned(80);
            m.write_unaligned(20);
            assert_eq!(
                MsiEnumComponentQualifiersA(a, 0, q, n, app, m),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(q, 80), "Local");
            assert_eq!(read_ansi_z(app, 20), "Private");
            assert_eq!(
                qualifiers(group).unwrap(),
                [("Local".to_owned(), "Private".to_owned())]
            );
            for (ty, value) in [(1, desc), (7, desc), (7, "broken\0")] {
                user.set("Local", ty, value);
                assert_eq!(qualifiers(group), Err(ERROR_BAD_CONFIGURATION));
                assert_eq!(
                    MsiEnumComponentQualifiersA(a, 0, q, n, app, m),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!((n.read_unaligned(), m.read_unaligned()), (5, 7));
            }
            assert_eq!(
                (bytes[0], bytes[160], bytes[215], bytes[221]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn source_lists_use_existing_registry_products_and_preserve_size_probe_cursors() {
        use std::ptr::null;
        let product = to_wide_z(PRODUCT);
        let product_a = format!("{PRODUCT}\0");
        let p = product.as_ptr();
        let a = product_a.as_ptr();
        let root = format!(r"Software\Classes\Installer\Products\{PRODUCT_KEY}");
        let mut data = [0xccu8; 128];
        let out = unsafe { data.as_mut_ptr().add(1) };
        let len = unsafe { data.as_mut_ptr().add(119).cast::<u32>() };
        unsafe {
            let path = to_wide_z(r"D:\Second");
            assert_eq!(
                MsiSourceListAddSourceExW(p, null(), 4, 1, path.as_ptr(), 0),
                ERROR_UNKNOWN_PRODUCT
            );
            let _product = Fixture::with_value(root.clone(), "ProductName", "Fixture");
            assert_eq!(
                MsiSourceListAddSourceExW(p, null(), 4, 1, path.as_ptr(), 0),
                1610
            );
            let _source =
                Fixture::with_value(format!(r"{root}\SourceList"), "PackageName", "fixture.msi");
            let _network =
                Fixture::with_value(format!(r"{root}\SourceList\Net"), "1", "D:\\First\\");
            let _urls = Fixture::with_value(
                format!(r"{root}\SourceList\URL"),
                "1",
                "https://example.invalid/source/",
            );
            assert_eq!(
                MsiSourceListAddSourceExW(p, null(), 4, 1, path.as_ptr(), 1),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListAddSourceExW(p, null(), 4, 1, path.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListAddSourceExW(p, null(), 4, 3, path.as_ptr(), 0),
                ERROR_INVALID_PARAMETER
            );
            len.write_unaligned(0);
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 1, 0, null_mut(), len),
                ERROR_SUCCESS
            );
            assert_eq!(len.read_unaligned(), 10);
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 1, 0, out, len),
                ERROR_MORE_DATA
            );
            assert_eq!(out.read(), 0xcc);
            len.write_unaligned(32);
            assert_eq!(
                MsiSourceListEnumSourcesW(p, null(), 4, 1, 0, out.cast(), len),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out.cast(), 32), "D:\\Second\\");
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 1, 1, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 32), "D:\\First\\");
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 1, 2, out, len),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(
                MsiSourceListClearSourceW(p, null(), 4, 1, path.as_ptr()),
                ERROR_SUCCESS
            );
            len.write_unaligned(32);
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 1, 0, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 32), "D:\\First\\");
            let property = b"LastUsedSource\0".as_ptr();
            let url = b"https://example.invalid/source/\0".as_ptr();
            assert_eq!(
                MsiSourceListSetInfoA(a, null(), 4, 2, property, url),
                ERROR_SUCCESS
            );
            len.write_unaligned(80);
            assert_eq!(
                MsiSourceListGetInfoA(a, null(), 4, 0, property, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 80), "https://example.invalid/source/");
            assert_eq!(
                MsiSourceListGetInfoA(a, null(), 4, 0, b"LastUsedType\0".as_ptr(), out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 80), "u");
            assert_eq!(
                MsiSourceListForceResolutionExA(a, null(), 4, 0),
                ERROR_SUCCESS
            );
            len.write_unaligned(80);
            assert_eq!(
                MsiSourceListGetInfoA(a, null(), 4, 0, property, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(len.read_unaligned(), 0);
            len.write_unaligned(80);
            assert_eq!(
                MsiSourceListEnumSourcesA(a, null(), 4, 2, 0, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 80), "https://example.invalid/source/");
            assert_eq!(
                MsiSourceListGetInfoA(a, null(), 4, 0, b"Undefined\0".as_ptr(), out, len),
                ERROR_UNKNOWN_PROPERTY
            );
            assert_eq!(
                MsiSourceListGetInfoA(a, b"S-1-5-18\0".as_ptr(), 4, 0, property, out, len),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((data[0], data[123]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn media_sources_distinguish_numbered_disks_from_source_properties() {
        use std::ptr::null;
        let product = format!("{PRODUCT}\0");
        let p = product.as_ptr();
        let root = format!(r"Software\Classes\Installer\Products\{PRODUCT_KEY}");
        unsafe {
            let _product = Fixture::with_value(root.clone(), "ProductName", "Fixture");
            let _source =
                Fixture::with_value(format!(r"{root}\SourceList"), "PackageName", "fixture.msi");
            let _media =
                Fixture::with_value(format!(r"{root}\SourceList\Media"), "DiskPrompt", "Prompt");
            assert_eq!(
                MsiSourceListAddMediaDiskA(
                    p,
                    null(),
                    4,
                    0,
                    7,
                    b"Disc 7\0".as_ptr(),
                    b"Insert disc\0".as_ptr()
                ),
                ERROR_SUCCESS
            );
            let mut label = [0xccu8; 32];
            let mut prompt = [0xccu8; 32];
            let (mut n, mut m, mut disk) = (1, 1, 0);
            assert_eq!(
                MsiSourceListEnumMediaDisksA(
                    p,
                    null(),
                    4,
                    0,
                    0,
                    &mut disk,
                    label.as_mut_ptr(),
                    &mut n,
                    prompt.as_mut_ptr(),
                    &mut m
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((disk, n, m, label[0], prompt[0]), (7, 6, 11, 0xcc, 0xcc));
            n += 1;
            m += 1;
            assert_eq!(
                MsiSourceListEnumMediaDisksA(
                    p,
                    null(),
                    4,
                    0,
                    0,
                    &mut disk,
                    label.as_mut_ptr(),
                    &mut n,
                    prompt.as_mut_ptr(),
                    &mut m
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(label.as_ptr(), 32), "Disc 7");
            assert_eq!(read_ansi_z(prompt.as_ptr(), 32), "Insert disc");
            assert_eq!(
                MsiSourceListClearMediaDiskA(p, null(), 4, 0, 7),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListEnumMediaDisksA(
                    p,
                    null(),
                    4,
                    0,
                    0,
                    &mut disk,
                    label.as_mut_ptr(),
                    &mut n,
                    prompt.as_mut_ptr(),
                    &mut m
                ),
                ERROR_NO_MORE_ITEMS
            );
            m = 32;
            assert_eq!(
                MsiSourceListGetInfoA(
                    p,
                    null(),
                    4,
                    0,
                    b"DiskPrompt\0".as_ptr(),
                    prompt.as_mut_ptr(),
                    &mut m
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(prompt.as_ptr(), 32), "Prompt");
            // The public disk ID remains unsigned even when the registry
            // stores it under a signed decimal value name.
            assert_eq!(
                MsiSourceListAddMediaDiskA(p, null(), 4, 0, u32::MAX, b"Side\0".as_ptr(), null()),
                ERROR_SUCCESS
            );
            assert_eq!(_media.key.text("-1").unwrap().as_deref(), Some("Side;"));
            assert_eq!(_media.key.text("4294967295").unwrap(), None);
            assert_eq!(
                MsiSourceListEnumMediaDisksA(
                    p,
                    null(),
                    4,
                    0,
                    0,
                    &mut disk,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disk, u32::MAX);
            assert_eq!(
                MsiSourceListClearMediaDiskA(p, null(), 4, 0, u32::MAX),
                ERROR_SUCCESS
            );
            assert_eq!(_media.key.text("-1").unwrap(), None);
            _media.set("-2147483648", 1, "Side;Next");
            _media.set("-01", 1, "Metadata");
            assert_eq!(MsiSourceListClearAllExA(p, null(), 4, 4), ERROR_SUCCESS);
            assert_eq!(_media.key.text("-2147483648").unwrap(), None);
            assert_eq!(_media.key.text("-01").unwrap().as_deref(), Some("Metadata"));
        }
    }

    #[test]
    fn component_and_feature_queries_distinguish_advertised_source_and_absent_states() {
        use std::ptr::null;
        let product = format!("{PRODUCT}\0");
        let component = format!("{COMPONENT}\0");
        let p = product.as_ptr();
        let c = component.as_ptr();
        let feature = b"Tools\0".as_ptr();
        let mut bytes = [0xccu8; 6];
        let out = unsafe { bytes.as_mut_ptr().add(1).cast::<INSTALLSTATE>() };
        unsafe {
            assert_eq!(
                MsiQueryComponentStateA(p, null(), 4, c, out),
                ERROR_UNKNOWN_PRODUCT
            );
            assert_eq!(bytes, [0xcc; 6]);
            let _product = Fixture::with_value(
                format!(r"Software\Classes\Installer\Products\{PRODUCT_KEY}"),
                "ProductName",
                "Fixture",
            );
            assert_eq!(MsiQueryProductStateA(p), INSTALLSTATE_ADVERTISED);
            let malformed = format!("({})\0", &PRODUCT[1..37]);
            assert_eq!(
                MsiQueryProductStateA(malformed.as_ptr()),
                INSTALLSTATE_UNKNOWN
            );
            assert_eq!(
                MsiQueryComponentStateA(p, null(), 4, c, out),
                ERROR_UNKNOWN_COMPONENT
            );
            assert_eq!(out.read_unaligned(), INSTALLSTATE_UNKNOWN);
            let _install = Fixture::with_value(
                format!(
                    r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{PRODUCT_KEY}\InstallProperties"
                ),
                "LocalPackage",
                r"S:\Package\fixture.msi",
            );
            let _parent = Fixture::with_value(
                format!(r"Software\Classes\Installer\Features\{PRODUCT_KEY}"),
                "Tools",
                "Core",
            );
            assert_eq!(MsiQueryFeatureStateA(p, feature), INSTALLSTATE_ADVERTISED);
            assert_eq!(
                MsiQueryFeatureStateExA(p, null(), 4, b"missing\0".as_ptr(), out),
                ERROR_UNKNOWN_FEATURE
            );
            let _features = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{PRODUCT_KEY}\Features"),
                "Tools",
                "{vlQdpRj]=khdQ6uv{EQ\u{2}Core",
            );
            assert_eq!(MsiQueryFeatureStateA(p, feature), INSTALLSTATE_ADVERTISED);
            {
                let _source = Fixture::with_value(
                    format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{COMPONENT_KEY}"),
                    PRODUCT_KEY,
                    r"01bin\tool.dll",
                );
                assert_eq!(MsiQueryComponentStateA(p, null(), 4, c, out), ERROR_SUCCESS);
                assert_eq!(out.read_unaligned(), INSTALLSTATE_SOURCE);
                assert_eq!(
                    MsiQueryFeatureStateExA(p, null(), 4, feature, out),
                    ERROR_SUCCESS
                );
                assert_eq!(out.read_unaligned(), INSTALLSTATE_SOURCE);
            }
            let dir = std::env::temp_dir().join(format!("pf-msi-status-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\MsiStatus", &dir);
            let _local = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{COMPONENT_KEY}"),
                PRODUCT_KEY,
                r"S:\MsiStatus\tool.txt",
            );
            let mut buf = [0u8; 64];
            let mut len = 64;
            assert_eq!(
                MsiGetComponentPathA(p, c, buf.as_mut_ptr(), &mut len),
                INSTALLSTATE_ABSENT
            );
            assert_eq!(read_ansi_z(buf.as_ptr(), 64), r"S:\MsiStatus\tool.txt");
            std::fs::write(dir.join("tool.txt"), "present").unwrap();
            len = 64;
            assert_eq!(
                MsiLocateComponentA(c, buf.as_mut_ptr(), &mut len),
                INSTALLSTATE_LOCAL
            );
            len = 64;
            assert_eq!(
                MsiGetComponentPathExA(p, c, b"s-1-1-0\0".as_ptr(), 7, buf.as_mut_ptr(), &mut len),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(MsiQueryFeatureStateA(p, feature), INSTALLSTATE_LOCAL);
            assert_eq!(
                MsiQueryComponentStateW(
                    to_wide_z(PRODUCT).as_ptr(),
                    null(),
                    4,
                    to_wide_z(COMPONENT).as_ptr(),
                    out
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out.read_unaligned(), INSTALLSTATE_LOCAL);
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            // Registered names are still returned for absent components.
            // A root alias or a symlink cannot supply evidence of installation.
            std::os::unix::fs::symlink("tool.txt", dir.join("alias.txt")).unwrap();
            {
                let _alias = crate::path::tests::scoped_mount_for_test(
                    r"T:\RootAlias",
                    std::path::Path::new("/"),
                );
                for path in [r"S:\MsiStatus\alias.txt", r"T:\RootAlias\"] {
                    _local.set(PRODUCT_KEY, 1, path);
                    len = 64;
                    assert_eq!(
                        MsiGetComponentPathA(p, c, buf.as_mut_ptr(), &mut len),
                        INSTALLSTATE_ABSENT
                    );
                    assert_eq!(read_ansi_z(buf.as_ptr(), 64), path);
                }
            }
            _local.set(PRODUCT_KEY, 1, r"S:\MsiStatus\tool.txt");
            std::fs::remove_file(dir.join("alias.txt")).unwrap();
            std::fs::remove_file(dir.join("tool.txt")).unwrap();
            std::fs::remove_dir(dir).unwrap();
            drop(_parent);
            let _absent = Fixture::with_value(
                format!(r"Software\Classes\Installer\Features\{PRODUCT_KEY}"),
                "Tools",
                "\u{6}Core",
            );
            assert_eq!(MsiQueryFeatureStateA(p, feature), INSTALLSTATE_ABSENT);
        }
    }

    #[test]
    fn registered_paths_reject_unpaired_surrogates_and_allow_zero_padding() {
        let code = "{DA0795B5-6793-443A-9CDC-4750C9F6AD0F}";
        let path = r"P:\Cache\Renée.msi";
        unsafe {
            let registration = Fixture::machine_product(code, path);
            let props = &registration[0];
            let mut units = to_wide_z(path);
            units.extend_from_slice(&[0, 0]);
            let write = |units: &[u16]| {
                assert_eq!(
                    RegSetValueExW(
                        props.key.0,
                        to_wide_z("LocalPackage").as_ptr(),
                        0,
                        1,
                        units.as_ptr().cast(),
                        std::mem::size_of_val(units) as u32
                    ),
                    ERROR_SUCCESS
                );
            };
            write(&units);
            assert_eq!(product::open_product(code).unwrap()["LocalPackage"], path);
            for invalid in [0xd800, 0xdc00] {
                units[10] = invalid;
                write(&units);
                assert_eq!(product::open_product(code), Err(ERROR_BAD_CONFIGURATION));
            }
        }
    }

    #[test]
    fn feature_parent_distinguishes_absence_wrong_type_and_oversize() {
        unsafe {
            let _product = Fixture::with_value(
                format!(r"Software\Classes\Installer\Products\{PRODUCT_KEY}"),
                "ProductName",
                "Fixture",
            );
            let _features = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{PRODUCT_KEY}\Features"),
                "Tools",
                "",
            );
            assert_eq!(
                feature(PRODUCT, 0).unwrap(),
                ("Tools".into(), String::new())
            );
            let path = format!(r"Software\Classes\Installer\Features\{PRODUCT_KEY}");
            let _parent = Fixture::with_value(path.clone(), "Tools", "Core");
            let mut raw = null_mut();
            assert_eq!(
                crate::advapi32::RegOpenKeyExW(HKLM, to_wide_z(&path).as_ptr(), 0, 0x2001f, &mut raw),
                ERROR_SUCCESS
            );
            let key = Key(raw);
            let product = format!("{PRODUCT}\0");
            let product_w = to_wide_z(PRODUCT);
            for (value, expected) in [
                ("x".repeat(38), ERROR_SUCCESS),
                (format!("\u{6}{}", "x".repeat(38)), ERROR_SUCCESS),
                ("x".repeat(39), ERROR_MORE_DATA),
                ("x".repeat(40), ERROR_MORE_DATA),
                ("x".repeat(255), ERROR_MORE_DATA),
            ] {
                let data = to_wide_z(&value);
                assert_eq!(
                    RegSetValueExW(
                        key.0,
                        to_wide_z("Tools").as_ptr(),
                        0,
                        1,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32
                    ),
                    ERROR_SUCCESS
                );
                let mut name = [0xccu8; 80];
                let mut parent = [0xccu8; 80];
                assert_eq!(
                    MsiEnumFeaturesA(product.as_ptr(), 0, name.as_mut_ptr(), parent.as_mut_ptr()),
                    expected
                );
                if expected == ERROR_SUCCESS {
                    assert_eq!(read_ansi_z(parent.as_ptr(), 39), "x".repeat(38));
                } else {
                    assert_eq!((name[0], parent[0]), (0xcc, 0xcc));
                }
                name.fill(0xcc);
                parent.fill(0xcc);
                assert_eq!(
                    MsiEnumFeaturesW(
                        product_w.as_ptr(),
                        0,
                        name.as_mut_ptr().add(1).cast(),
                        parent.as_mut_ptr().add(1).cast()
                    ),
                    expected
                );
                if expected == ERROR_SUCCESS {
                    assert_eq!(
                        read_wide_z(parent.as_ptr().add(1).cast(), 39),
                        "x".repeat(38)
                    );
                } else {
                    assert_eq!((name[1], parent[1]), (0xcc, 0xcc));
                }
                assert_eq!((name[79], parent[79]), (0xcc, 0xcc));
            }
            let dword = 1u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(key.0, to_wide_z("Tools").as_ptr(), 0, 4, dword.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(features(PRODUCT), Err(1630));
            assert_eq!(feature(PRODUCT, 0).unwrap_err(), 1630); // ERROR_UNSUPPORTED_TYPE
        }
    }

    #[test]
    fn installer_automation_lists_read_the_same_registered_instances() {
        use crate::misc::msi::automation::list_snapshot;
        const PRODUCT: &str = "{AF108F35-7E61-439D-A70D-367C9C73D50D}";
        const COMPONENT: &str = "{B91A4590-E80C-4661-B71E-88395125AA80}";
        const PATCH: &str = "{79200CC2-7A39-4D16-BCC8-422ABAFDE55E}";
        const UPGRADE: &str = "{434DC04E-E157-47DF-B560-2A05126AC834}";
        let product_key = packed(PRODUCT).unwrap();
        let component_key = packed(COMPONENT).unwrap();
        let data = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}");
        unsafe {
            let _product = Fixture::machine_product(PRODUCT, r"P:\Cache\items.msi");
            let _patch = Fixture::machine_patch(PRODUCT, PATCH, r"P:\Cache\items.msp");
            let _upgrade = Fixture::with_value(
                Context::Machine
                    .key("", "UpgradeCodes", &packed(UPGRADE).unwrap())
                    .1,
                &product_key,
                "",
            );
            let published = Fixture::with_value(
                Context::Machine.key("", "Features", &product_key).1,
                "Core",
                "",
            );
            let names = Fixture::with_value(
                format!(r"{data}\Products\{product_key}\Features"),
                "Core",
                "~vlQdpRj]=khdQ6uv{EQ",
            );
            let _component = Fixture::with_value(
                format!(r"{data}\Components\{component_key}"),
                &product_key,
                r"P:\App\tool.exe",
            );
            let qualifiers = Fixture::new(
                HKLM,
                Context::Machine.key("", "Components", &component_key).1,
            );
            qualifiers.set(
                "Editor",
                7,
                "WiX=a=c2g96NBwOqUwM'Core>~vlQdpRj]=khdQ6uv{EQOpen\0",
            );

            assert!(list_snapshot("Products", &[])
                .unwrap()
                .iter()
                .any(|p| p == PRODUCT));
            assert!(list_snapshot("Components", &[])
                .unwrap()
                .iter()
                .any(|c| c == COMPONENT));
            assert_eq!(
                list_snapshot("ComponentClients", &[COMPONENT]).unwrap(),
                [PRODUCT]
            );
            assert_eq!(
                list_snapshot("ComponentQualifiers", &[COMPONENT]).unwrap(),
                ["Editor"]
            );
            assert_eq!(list_snapshot("Patches", &[PRODUCT]).unwrap(), [PATCH]);
            assert_eq!(
                list_snapshot("RelatedProducts", &[UPGRADE]).unwrap(),
                [PRODUCT]
            );
            let before = list_snapshot("Features", &[PRODUCT]).unwrap();
            published.set("Tools", 1, "Core");
            names.set("Tools", 1, "\u{2}Core");
            let mut after = list_snapshot("Features", &[PRODUCT]).unwrap();
            after.sort();
            assert_eq!(before, ["Core"]);
            assert_eq!(after, ["Core", "Tools"]);
        }
    }

    #[test]
    fn msi_machine_component_registration_and_implicit_feature() {
        assert_eq!(packed(PRODUCT).as_deref(), Some(PRODUCT_KEY));
        assert_eq!(unpacked(COMPONENT_KEY).as_deref(), Some(COMPONENT));
        assert_eq!(unpacked("not-a-product"), None);
        assert_eq!(features(PRODUCT), Err(ERROR_UNKNOWN_PRODUCT));
        assert_eq!(patches(PRODUCT), Err(ERROR_UNKNOWN_PRODUCT));
        assert_eq!(
            component_codes(Some(COMPONENT)),
            Err(ERROR_UNKNOWN_COMPONENT)
        );
        unsafe {
            let mut out = [0xccu8; 80];
            let out_w = out.as_mut_ptr().add(1).cast::<u16>();
            let component = to_wide_z(COMPONENT);
            assert_eq!(
                MsiGetProductCodeW(component.as_ptr(), out_w),
                ERROR_UNKNOWN_COMPONENT
            );
            assert_eq!(out, [0xcc; 80]);
            let _component = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{COMPONENT_KEY}"),
                PRODUCT_KEY,
                r"C:\App\component",
            );
            assert_eq!(MsiGetProductCodeW(component.as_ptr(), out_w), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out_w, 39), PRODUCT);
            assert!(component_codes(None)
                .unwrap()
                .iter()
                .any(|id| id == COMPONENT));
            assert_eq!(component_codes(Some(COMPONENT)).unwrap(), [PRODUCT]);
            assert_eq!((out[0], out[79]), (0xcc, 0xcc));
            let _product = Fixture::with_value(
                format!(r"Software\Classes\Installer\Products\{PRODUCT_KEY}"),
                "ProductName",
                "Fixture",
            );
            assert!(features(PRODUCT).unwrap().is_empty());
            assert!(patches(PRODUCT).unwrap().is_empty());
            let _features = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{PRODUCT_KEY}\Features"),
                "Tools",
                "",
            );
            let _parent = Fixture::with_value(
                format!(r"Software\Classes\Installer\Features\{PRODUCT_KEY}"),
                "Tools",
                "Core",
            );
            let snapshot = features(PRODUCT).unwrap();
            assert_eq!(snapshot, [("Tools".to_owned(), "Core".to_owned())]);
            let mut feature = [0u8; 39];
            let mut parent = [0u8; 39];
            let product = format!("{PRODUCT}\0");
            assert_eq!(
                MsiEnumFeaturesA(
                    product.as_ptr(),
                    0,
                    feature.as_mut_ptr(),
                    parent.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(feature.as_ptr(), 39), "Tools");
            assert_eq!(read_ansi_z(parent.as_ptr(), 39), "Core");
            assert_eq!(
                MsiEnumFeaturesA(product.as_ptr(), 1, feature.as_mut_ptr(), null_mut()),
                ERROR_NO_MORE_ITEMS
            );
            feature.fill(0xcc);
            let mut consumed = 0;
            assert_eq!(
                MsiDecomposeDescriptorA(
                    b"ViX=a=c2g96NBwOqUwM'<\0".as_ptr(),
                    null_mut(),
                    feature.as_mut_ptr(),
                    null_mut(),
                    &mut consumed
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(feature.as_ptr(), 39), "Tools");
            assert_eq!(consumed, 21);
            _features.set("Optional", 1, "");
            _parent.set("Optional", 1, "\u{6}Tools");
            assert!(features(PRODUCT)
                .unwrap()
                .contains(&("Optional".into(), "Tools".into())));
            assert_eq!(snapshot.len(), 1);
        }
    }
}
