//! Resolve MSI component clients and feature names from the guest registry.
//! Adapted from Wine 12.0-rc2 dlls/msi/registry.c and dlls/msi/msi.c.
//! Copyright 2002-2005 Mike McCormack and 2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later.

pub(super) mod state;
pub use state::{MsiQueryComponentStateA, MsiQueryComponentStateW};
mod source;
pub use source::{
    MsiSourceListAddMediaDiskA, MsiSourceListAddMediaDiskW, MsiSourceListAddSourceExA,
    MsiSourceListAddSourceExW, MsiSourceListClearMediaDiskA, MsiSourceListClearMediaDiskW,
    MsiSourceListClearSourceA, MsiSourceListClearSourceW, MsiSourceListEnumMediaDisksA,
    MsiSourceListEnumMediaDisksW, MsiSourceListEnumSourcesA, MsiSourceListEnumSourcesW,
    MsiSourceListForceResolutionExA, MsiSourceListForceResolutionExW, MsiSourceListGetInfoA,
    MsiSourceListGetInfoW, MsiSourceListSetInfoA, MsiSourceListSetInfoW,
};

use super::*;
use crate::advapi32::{
    ConvertSidToStringSidW, GetTokenInformation, OpenProcessToken, RegCloseKey, RegEnumValueW,
    RegGetValueW, RegOpenKeyExW,
};
use std::ptr::null_mut;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const INSTALLER: &str = r"Software\Microsoft\Windows\CurrentVersion\Installer";
const LOCAL_SYSTEM: &str = "S-1-5-18";
const ERROR_INSTALL_FAILURE: u32 = 1603;
const ERROR_BAD_CONFIGURATION: u32 = 1610;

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
    fn sized_text(&self, name: &str) -> Result<Option<(String, u32)>, u32> {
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
        if !matches!(ty, 1 | 2) || size % 2 != 0 || size > 1024 * 1024 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let mut data = vec![0u16; size as usize / 2 + 1];
        let rc = query(data.as_mut_ptr().cast(), &mut size, &mut ty);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        if !matches!(ty, 1 | 2) || size % 2 != 0 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let n = data.iter().position(|&u| u == 0).unwrap_or(data.len());
        Ok(Some((String::from_utf16_lossy(&data[..n]), size)))
    }

    fn text(&self, name: &str) -> Result<Option<String>, u32> {
        Ok(self.sized_text(name)?.map(|(s, _)| s))
    }
    fn open(root: HANDLE, path: &str) -> Option<Self> {
        let mut key = null_mut();
        let status = unsafe { RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, 0x20119, &mut key) };
        (status == ERROR_SUCCESS).then(|| Self(key))
    }

    fn name(&self, index: u32) -> Result<String, u32> {
        let mut name = [0u16; 39];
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

fn component_product(component: &str) -> Result<String, u32> {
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
        });
    let Some(key) = key else {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        return state
            .products
            .values()
            .filter(|p| {
                p.components
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case(component))
            })
            .map(|p| p.product_code.clone())
            .min()
            .ok_or(ERROR_UNKNOWN_COMPONENT);
    };
    let first = key.name(0).map_err(|_| ERROR_UNKNOWN_COMPONENT)?;
    let first = unpacked(&first).ok_or(ERROR_UNKNOWN_COMPONENT)?;
    if key.name(1) == Err(ERROR_NO_MORE_ITEMS) {
        return Ok(first);
    }
    // With multiple clients, only a product with an actual registration
    // qualifies. Do not assume the first value names an installed package.
    for index in 0..=u32::MAX {
        let name = match key.name(index) {
            Ok(name) => name,
            Err(ERROR_MORE_DATA) => continue,
            Err(_) => break,
        };
        if let Some(product) = unpacked(&name) {
            if context(&user, &name).is_some() {
                return Ok(product);
            }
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

pub(super) fn feature(product: &str, index: u32) -> Result<(String, String), u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let user = user_sid().unwrap_or_default();
    let Some(ctx) = context(&user, &code) else {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        return Err(
            if state.products.contains_key(&product.to_ascii_uppercase()) {
                ERROR_NO_MORE_ITEMS
            } else {
                ERROR_UNKNOWN_PRODUCT
            },
        );
    };
    let sid = if matches!(ctx, Context::Machine) {
        LOCAL_SYSTEM
    } else {
        user.as_str()
    };
    let path = format!(r"{INSTALLER}\UserData\{sid}\Products\{code}\Features");
    let key = Key::open(HKLM, &path).ok_or(ERROR_NO_MORE_ITEMS)?;
    let name = key.name(index)?;
    let (root, path) = ctx.key(&user, "Features", &code);
    let mut parent = [0u16; 40];
    let mut size = std::mem::size_of_val(&parent) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            to_wide_z(&path).as_ptr(),
            to_wide_z(&name).as_ptr(),
            2,
            null_mut(),
            parent.as_mut_ptr().cast(),
            &mut size,
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};

    const COMPONENT: &str = "{B91A458E-E80C-4661-B71E-88395125AA80}";
    const PRODUCT: &str = "{AF108F34-7E61-439D-A70D-367C9C73D50D}";
    const PRODUCT_KEY: &str = "43F801FA16E7D9347AD063C7C9375DD0";
    const COMPONENT_KEY: &str = "E854A19BC08E16647BE188931552AA08";

    struct Fixture(String);
    impl Fixture {
        unsafe fn with_value(path: String, key_name: &str, text: &str) -> Self {
            let mut raw = null_mut();
            let mut disposition = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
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
            let fixture = Self(path);
            let data = to_wide_z(text);
            assert_eq!(
                RegSetValueExW(
                    key.0,
                    to_wide_z(key_name).as_ptr(),
                    0,
                    1,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32
                ),
                ERROR_SUCCESS
            );
            fixture
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegDeleteKeyW(HKLM, to_wide_z(&self.0).as_ptr());
            }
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
                RegOpenKeyExW(HKLM, to_wide_z(&path).as_ptr(), 0, 0x2001f, &mut raw),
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
            assert_eq!(feature(PRODUCT, 0).unwrap_err(), 1630); // ERROR_UNSUPPORTED_TYPE
        }
    }

    #[test]
    fn msi_machine_component_registration_and_implicit_feature() {
        assert_eq!(packed(PRODUCT).as_deref(), Some(PRODUCT_KEY));
        assert_eq!(unpacked(COMPONENT_KEY).as_deref(), Some(COMPONENT));
        assert_eq!(unpacked("not-a-product"), None);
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
            assert_eq!((out[0], out[79]), (0xcc, 0xcc));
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
            let _parent = Fixture::with_value(
                format!(r"Software\Classes\Installer\Features\{PRODUCT_KEY}"),
                "Tools",
                "Core",
            );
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
        }
    }
}
