//! Resolve components already registered in the guest's Windows Installer
//! database. No installer, host registry or executable is invoked.
//! Adapted from Wine 12.0-rc2 dlls/msi/{msi.c,registry.c,assembly.c}.
//! Copyright 2002-2005 Mike McCormack, 2005 Aric Stewart and 2010 Hans
//! Leidekker for CodeWeavers. LGPL-2.1-or-later.
//!
//! See Microsoft Learn MsiProvideComponentW, MsiProvideQualifiedComponentExW
//! and MsiProvideAssemblyW for the mode-specific key-file checks, and
//! Microsoft's US6418554B1 for the descriptor argument-offset contract.

use super::*;
use std::collections::HashSet;

const DEFAULT: u32 = 0;
const EXISTING: u32 = (-1_i32) as u32;
const NODETECTION: u32 = (-2_i32) as u32;
const NO_SOURCE: u32 = (-3_i32) as u32;
const NODETECTION_ANY: u32 = (-4_i32) as u32;
const ERROR_INSTALL_SOURCE_ABSENT: u32 = 1612;
const ERROR_INSTALL_NOTUSED: u32 = 1634;

struct Target {
    product: String,
    feature: String,
    component: String,
}

impl Target {
    fn descriptor(units: &[u16]) -> Result<(Self, usize), u32> {
        let (product, feature, component, used) = descriptor::advertised_target(units)?;
        Ok((
            Self {
                product,
                feature,
                component,
            },
            used as usize,
        ))
    }

    fn resolve(&self, mode: u32) -> Result<String, u32> {
        let product = packed(&self.product).ok_or(ERROR_INVALID_PARAMETER)?;
        let requested = if self.component.is_empty() {
            None
        } else {
            Some(packed(&self.component).ok_or(ERROR_INVALID_PARAMETER)?)
        };
        if self.feature.is_empty() || self.feature.encode_utf16().count() > 38 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let reinstall = !matches!(mode, DEFAULT | EXISTING | NODETECTION | NO_SOURCE);
        if reinstall && mode & !0x7ff != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let current = user_sid().unwrap_or_default();
        let ctx = state::product_context(&current, &product).ok_or(ERROR_UNKNOWN_PRODUCT)?;
        let user = if matches!(ctx, Context::Machine) {
            LOCAL_SYSTEM
        } else {
            &current
        };
        let (root, features) = ctx.key(user, "Features", &product);
        let features = Key::open(root, &features).ok_or(ERROR_UNKNOWN_FEATURE)?;
        let keys = state::user_product(user, &product, "Features");
        let missing = if mode == DEFAULT {
            ERROR_INSTALL_FAILURE
        } else {
            ERROR_FILE_NOT_FOUND
        };
        let mut visited = HashSet::new();
        let mut feature = self.feature.clone();
        let mut result = None;
        loop {
            if !visited.insert(feature.to_ascii_uppercase()) {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            let parent = features.text(&feature)?.ok_or(ERROR_UNKNOWN_FEATURE)?;
            if reinstall {
                // Explicit REINSTALLMODE bits require performing a repair,
                // even if an existing file could satisfy a normal lookup.
                log::warn!("msi!MsiProvideComponent: cannot reinstall feature with mode {mode:#x}");
                return Err(ERROR_INSTALL_FAILURE);
            }
            if parent.starts_with('\u{6}') {
                return Err(missing);
            }
            let data = keys
                .as_ref()
                .ok_or(missing)?
                .text(&feature)?
                .ok_or(missing)?;
            let ids: Vec<u16> = data.encode_utf16().take_while(|&ch| ch != 2).collect();
            if ids.len() % 20 != 0 {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            let mut found = false;
            for id in ids.chunks_exact(20) {
                let code = descriptor::decode_guid(id)
                    .and_then(|s| packed(&s))
                    .ok_or(ERROR_BAD_CONFIGURATION)?;
                let selected = visited.len() == 1
                    && !found
                    && requested.as_ref().is_none_or(|name| *name == code);
                if !selected && mode != DEFAULT && mode != NO_SOURCE {
                    continue;
                }
                let key = Key::open(
                    HKLM,
                    &format!(r"{INSTALLER}\UserData\{user}\Components\{code}"),
                )
                .ok_or(missing)?;
                let (path, size) = key.sized_text(&product)?.ok_or(missing)?;
                if size == 0 || path.is_empty() {
                    return Err(ERROR_INSTALL_NOTUSED);
                }
                let bytes = path.as_bytes();
                if bytes.len() > 2
                    && bytes[0].is_ascii_digit()
                    && bytes[1].is_ascii_digit()
                    && bytes[2] != b':'
                {
                    // A source registration starts with a two-digit media ID.
                    // Never expose that encoding as a usable local path.
                    return Err(ERROR_INSTALL_SOURCE_ABSENT);
                }
                if matches!(mode, EXISTING | DEFAULT) && !feature::installed_path_exists(&path) {
                    return Err(missing);
                }
                if selected {
                    result = Some(path);
                    found = true;
                }
            }
            if visited.len() == 1 && !found {
                return Err(ERROR_UNKNOWN_COMPONENT);
            }
            if mode != DEFAULT || parent.is_empty() {
                break;
            }
            feature = parent;
        }
        result.ok_or(ERROR_UNKNOWN_COMPONENT)
    }

    unsafe fn provide<T: Text>(&self, mode: u32, out: *mut T, len: *mut u32) -> Result<(), u32> {
        if !out.is_null() && len.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let path = self.resolve(mode)?;
        output(&path, out, len)?;
        record_feature_use(&self.product, &self.feature, mode);
        Ok(())
    }
}

unsafe fn provide<T: Text>(
    product: *const T,
    feature: *const T,
    component: *const T,
    mode: u32,
    out: *mut T,
    len: *mut u32,
) -> Result<(), u32> {
    let target = Target {
        product: T::input(product).ok_or(ERROR_INVALID_PARAMETER)?,
        feature: T::input(feature).ok_or(ERROR_INVALID_PARAMETER)?,
        component: T::input(component)
            .filter(|s| !s.is_empty())
            .ok_or(ERROR_INVALID_PARAMETER)?,
    };
    target.provide(mode, out, len)
}

unsafe fn from_descriptor<T: Text>(
    input: *const T,
    out: *mut T,
    len: *mut u32,
    args: *mut u32,
) -> Result<(), u32> {
    let value = T::input(input).ok_or(ERROR_INVALID_PARAMETER)?;
    let units: Vec<_> = value.encode_utf16().take(79).collect();
    let (target, used) = Target::descriptor(&units)?;
    target.provide(DEFAULT, out, len)?;
    if !args.is_null() {
        // Offset is in input characters (ACP bytes or UTF-16 code units).
        let prefix = String::from_utf16_lossy(&units[..used]);
        args.write_unaligned(T::encode(&prefix).len() as u32);
    }
    Ok(())
}

unsafe fn qualified<T: Text>(
    group: *const T,
    qualifier: *const T,
    mode: u32,
    product: *const T,
    unused1: u32,
    unused2: u32,
    out: *mut T,
    len: *mut u32,
) -> Result<(), u32> {
    if unused1 != 0 || unused2 != 0 || (!out.is_null() && len.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let group = T::input(group).ok_or(ERROR_INVALID_PARAMETER)?;
    let qualifier = T::input(qualifier).ok_or(ERROR_INVALID_PARAMETER)?;
    let product = T::input(product);
    if product.as_ref().is_some_and(|s| !is_valid_guid_braced(s)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let descriptor = qualifier_descriptor(&group, &qualifier, product.as_deref())?;
    let units: Vec<_> = descriptor.encode_utf16().take(79).collect();
    let (target, _) = Target::descriptor(&units)?;
    target.provide(mode, out, len)
}

unsafe fn assembly<T: Text>(
    name: *const T,
    app: *const T,
    mode: u32,
    info: u32,
    out: *mut T,
    len: *mut u32,
) -> Result<(), u32> {
    let name = T::input(name)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let app = match T::input(app) {
        None => "Global".to_owned(),
        Some(s)
            if s.as_bytes().get(1) == Some(&b':')
                && matches!(s.as_bytes().get(2), Some(b'/' | b'\\')) =>
        {
            s.replace(['/', '\\'], "|")
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let kind = match info {
        0 => "Assemblies",
        1 => "Win32Assemblies",
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if !out.is_null() && len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut failure = ERROR_UNKNOWN_COMPONENT;
    for ctx in [Context::User, Context::Machine] {
        let (root, path) = ctx.key("", kind, &app);
        let Some(key) = Key::open(root, &path) else {
            continue;
        };
        let Some(data) = key.multi_text(&name)? else {
            continue;
        };
        if data.len() < 3 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        for item in data[..data.len() - 2].rsplit(|&c| c == 0) {
            let (target, _) = Target::descriptor(item).map_err(|_| ERROR_BAD_CONFIGURATION)?;
            if mode != NODETECTION_ANY {
                return target.provide(mode, out, len);
            }
            match target.provide(NODETECTION, out, len) {
                Err(
                    ERROR_UNKNOWN_PRODUCT
                    | ERROR_UNKNOWN_FEATURE
                    | ERROR_UNKNOWN_COMPONENT
                    | ERROR_FILE_NOT_FOUND,
                ) => {
                    failure = ERROR_FILE_NOT_FOUND;
                }
                result => return result,
            }
        }
    }
    Err(failure)
}

pub unsafe extern "win64" fn MsiProvideComponentA(
    product: LPCSTR,
    feature: LPCSTR,
    component: LPCSTR,
    mode: u32,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    provide(product, feature, component, mode, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiProvideComponentW(
    product: LPCWSTR,
    feature: LPCWSTR,
    component: LPCWSTR,
    mode: u32,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    provide(product, feature, component, mode, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiProvideComponentFromDescriptorA(
    descriptor: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    args: *mut u32,
) -> u32 {
    from_descriptor(descriptor, out, len, args)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiProvideComponentFromDescriptorW(
    descriptor: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    args: *mut u32,
) -> u32 {
    from_descriptor(descriptor, out, len, args)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiProvideQualifiedComponentExA(
    group: LPCSTR,
    qualifier: LPCSTR,
    mode: u32,
    product: LPCSTR,
    unused1: u32,
    unused2: u32,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    qualified(group, qualifier, mode, product, unused1, unused2, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiProvideQualifiedComponentExW(
    group: LPCWSTR,
    qualifier: LPCWSTR,
    mode: u32,
    product: LPCWSTR,
    unused1: u32,
    unused2: u32,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    qualified(group, qualifier, mode, product, unused1, unused2, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiProvideQualifiedComponentA(
    group: LPCSTR,
    qualifier: LPCSTR,
    mode: u32,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    MsiProvideQualifiedComponentExA(group, qualifier, mode, std::ptr::null(), 0, 0, out, len)
}
pub unsafe extern "win64" fn MsiProvideQualifiedComponentW(
    group: LPCWSTR,
    qualifier: LPCWSTR,
    mode: u32,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    MsiProvideQualifiedComponentExW(group, qualifier, mode, std::ptr::null(), 0, 0, out, len)
}

pub unsafe extern "win64" fn MsiProvideAssemblyA(
    name: LPCSTR,
    app: LPCSTR,
    mode: u32,
    info: u32,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    assembly(name, app, mode, info, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiProvideAssemblyW(
    name: LPCWSTR,
    app: LPCWSTR,
    mode: u32,
    info: u32,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    assembly(name, app, mode, info, out, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use std::ptr::null;

    const PRODUCT: &str = "{DBE50321-728F-4E98-8040-352748C9AE11}";
    const FEATURE: &str = "PvTest";
    const COMPONENT: &str = "{871DB65E-22EE-4DAE-8D01-66CFCD17518D}";
    const GROUP: &str = "{8BB215FE-2497-468D-B77B-14DEE113A911}";
    const PRODUCT_ID: &str = "dT?bog)0=AE2-[0O8)c(";
    const COMPONENT_ID: &str = "3o6LS1e.{@B6u\x60kAT]KU";
    const PATH: &str = r"P:\Provision\fixture.dll";

    #[test]
    fn provision_resolves_registration_checks_key_file_and_reads_advertisements() {
        let product = packed(PRODUCT).unwrap();
        let component = packed(COMPONENT).unwrap();
        let group = packed(GROUP).unwrap();
        let root = std::env::temp_dir().join(format!("pf-msi-provide-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"P:\Provision", &root);
        let descriptor = format!("{PRODUCT_ID}{FEATURE}>{COMPONENT_ID}");
        let product_w = to_wide_z(PRODUCT);
        let feature_w = to_wide_z(FEATURE);
        let component_w = to_wide_z(COMPONENT);
        let mut data = [0xcdu8; 136];
        unsafe {
            let len = data.as_mut_ptr().add(1).cast::<u32>();
            let out = data.as_mut_ptr().add(5).cast::<u16>();
            let args = data.as_mut_ptr().add(131).cast::<u32>();
            let fetch = |mode| {
                MsiProvideComponentW(
                    product_w.as_ptr(),
                    feature_w.as_ptr(),
                    component_w.as_ptr(),
                    mode,
                    out,
                    len,
                )
            };
            len.write_unaligned(63);
            assert_eq!(fetch(EXISTING), ERROR_UNKNOWN_PRODUCT);
            assert_eq!(fetch(2), ERROR_UNKNOWN_PRODUCT);
            let _product = Fixture::new(
                HKLM,
                format!(r"Software\Classes\Installer\Products\{product}"),
            );
            assert_eq!(fetch(EXISTING), ERROR_UNKNOWN_FEATURE);
            let features = Fixture::with_value(
                format!(r"Software\Classes\Installer\Features\{product}"),
                FEATURE,
                "",
            );
            assert_eq!(fetch(EXISTING), ERROR_FILE_NOT_FOUND);
            let registered = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{product}\Features"),
                FEATURE,
                COMPONENT_ID,
            );
            let location = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{component}"),
                &product,
                PATH,
            );
            assert_eq!(fetch(EXISTING), ERROR_FILE_NOT_FOUND);
            assert_eq!(len.read_unaligned(), 63);
            assert_eq!(fetch(NODETECTION), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out, 63), PATH);
            assert_eq!(len.read_unaligned() as usize, PATH.len());
            assert_eq!(fetch(NO_SOURCE), ERROR_MORE_DATA);
            location.set(&product, 1, r"01files\fixture.dll");
            assert_eq!(fetch(NO_SOURCE), ERROR_INSTALL_SOURCE_ABSENT);
            location.set(&product, 1, PATH);
            std::fs::write(root.join("fixture.dll"), b"fixture").unwrap();
            len.write_unaligned(63);
            assert_eq!(fetch(0x800), ERROR_INVALID_PARAMETER);
            assert_eq!(fetch(2), ERROR_INSTALL_FAILURE);
            assert_eq!(len.read_unaligned(), 63);
            assert_eq!(std::fs::read(root.join("fixture.dll")).unwrap(), b"fixture");
            assert_eq!(fetch(EXISTING), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out, 63), PATH);
            len.write_unaligned(63);
            let command = to_wide_z(&format!("{descriptor} /option"));
            assert_eq!(
                MsiProvideComponentFromDescriptorW(command.as_ptr(), out, len, args),
                ERROR_SUCCESS
            );
            assert_eq!(args.read_unaligned() as usize, descriptor.len());
            assert_eq!(read_wide_z(out, 63), PATH);
            len.write_unaligned(63);
            out.write_unaligned(0);
            assert_eq!(
                crate::advapi32::CommandLineFromMsiDescriptor(command.as_ptr(), out, len),
                ERROR_SUCCESS
            );
            assert_eq!(len.read_unaligned() as usize, PATH.encode_utf16().count());
            assert_eq!(read_wide_z(out, 63), PATH);
            let published = Fixture::new(
                HKLM,
                format!(r"Software\Classes\Installer\Components\{group}"),
            );
            published.set(
                "Provider",
                7,
                &format!("{PRODUCT_ID}{FEATURE}<payload > test\0"),
            );
            let group_a = format!("{GROUP}\0");
            let product_a = format!("{PRODUCT}\0");
            let mut ansi = [0xcdu8; 64];
            len.write_unaligned(64);
            assert_eq!(
                MsiProvideQualifiedComponentExA(
                    group_a.as_ptr(),
                    b"Provider\0".as_ptr(),
                    EXISTING,
                    product_a.as_ptr(),
                    1,
                    0,
                    ansi.as_mut_ptr(),
                    len
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiProvideQualifiedComponentExA(
                    group_a.as_ptr(),
                    b"Provider\0".as_ptr(),
                    EXISTING,
                    product_a.as_ptr(),
                    0,
                    0,
                    ansi.as_mut_ptr(),
                    len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(ansi.as_ptr(), ansi.len()), PATH);
            let app = r"P:\Provision\private.exe";
            let app_key = app.replace('\\', "|");
            let assembly = Fixture::new(
                HKLM,
                format!(r"Software\Classes\Installer\Win32Assemblies\{app_key}"),
            );
            assembly.set("test.assembly", 7, &format!("{descriptor}\0"));
            len.write_unaligned(63);
            assert_eq!(
                MsiProvideAssemblyW(
                    to_wide_z("test.assembly").as_ptr(),
                    to_wide_z(app).as_ptr(),
                    EXISTING,
                    1,
                    out,
                    len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out, 63), PATH);
            assert_eq!(
                MsiProvideAssemblyA(
                    b"test.assembly\0".as_ptr(),
                    null(),
                    NODETECTION,
                    2,
                    null_mut(),
                    len
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(data[0], 0xcd);
            assert_eq!(data[135], 0xcd);
            registered.set(FEATURE, 1, "invalid");
            assert_eq!(fetch(NODETECTION), ERROR_BAD_CONFIGURATION);
            registered.set(FEATURE, 1, COMPONENT_ID);
            features.set(FEATURE, 1, FEATURE);
            assert_eq!(fetch(DEFAULT), ERROR_BAD_CONFIGURATION);
            std::fs::remove_file(root.join("fixture.dll")).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn provide_exports_have_the_wine_slots_and_exact_output_pointer_types() {
        macro_rules! check {
            ($slot:literal, $name:ident, $($arg:ty),*) => {{
                let handler: unsafe extern "win64" fn($($arg),*) -> u32 = $name;
                let address = Some(handler as *const ());
                assert_eq!(crate::lookup("msi.dll", stringify!($name)), address);
                assert_eq!(crate::lookup_ordinal("msi.dll", $slot), address);
            }}
        }
        check!(
            104,
            MsiProvideComponentA,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            u32,
            LPSTR,
            *mut u32
        );
        check!(
            105,
            MsiProvideComponentFromDescriptorA,
            LPCSTR,
            LPSTR,
            *mut u32,
            *mut u32
        );
        check!(
            106,
            MsiProvideComponentFromDescriptorW,
            LPCWSTR,
            LPWSTR,
            *mut u32,
            *mut u32
        );
        check!(
            107,
            MsiProvideComponentW,
            LPCWSTR,
            LPCWSTR,
            LPCWSTR,
            u32,
            LPWSTR,
            *mut u32
        );
        check!(
            108,
            MsiProvideQualifiedComponentA,
            LPCSTR,
            LPCSTR,
            u32,
            LPSTR,
            *mut u32
        );
        check!(
            109,
            MsiProvideQualifiedComponentW,
            LPCWSTR,
            LPCWSTR,
            u32,
            LPWSTR,
            *mut u32
        );
        check!(
            202,
            MsiProvideQualifiedComponentExA,
            LPCSTR,
            LPCSTR,
            u32,
            LPCSTR,
            u32,
            u32,
            LPSTR,
            *mut u32
        );
        check!(
            203,
            MsiProvideQualifiedComponentExW,
            LPCWSTR,
            LPCWSTR,
            u32,
            LPCWSTR,
            u32,
            u32,
            LPWSTR,
            *mut u32
        );
        check!(
            225,
            MsiProvideAssemblyA,
            LPCSTR,
            LPCSTR,
            u32,
            u32,
            LPSTR,
            *mut u32
        );
        check!(
            226,
            MsiProvideAssemblyW,
            LPCWSTR,
            LPCWSTR,
            u32,
            u32,
            LPWSTR,
            *mut u32
        );
    }
}
