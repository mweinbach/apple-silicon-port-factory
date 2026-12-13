//! Read-only Installer patch registration. Adapted from Wine 12.0-rc2
//! dlls/msi/{msi.c,registry.c,action.c} and include/msi.h. Copyright
//! 2002-2005 Mike McCormack and 2004-2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later. All names and cached-package paths are registry
//! data. No patch, source or installer package is opened or applied.

use super::product::{dword, visit_products, Scope};
use super::*;
use std::cell::RefCell;
use std::collections::HashSet;

const ERROR_UNKNOWN_PATCH: u32 = 1647;
const APPLIED: u32 = 1;
const SUPERSEDED: u32 = 2;
const OBSOLETED: u32 = 4;
const REGISTERED: u32 = 8;
const ALL: u32 = APPLIED | SUPERSEDED | OBSOLETED | REGISTERED;

impl Scope {
    pub(super) fn cached_patch(&self, patch: &str) -> Option<Key> {
        Key::open(
            HKLM,
            &format!(r"{INSTALLER}\UserData\{}\Patches\{patch}", self.sid),
        )
    }

    pub(super) fn association(&self, product: &str, patch: &str) -> Option<Key> {
        state::user_product(&self.sid, product, &format!(r"Patches\{patch}"))
    }

    fn property(&self, product: &str, patch: &str, attr: &str) -> Result<String, u32> {
        // Installer data is keyed first by installed product, then by patch.
        // A cached patch alone is insufficient to establish this association.
        self.installed_properties(product)
            .ok_or(ERROR_UNKNOWN_PRODUCT)?;
        let applied = self
            .association(product, patch)
            .ok_or(ERROR_UNKNOWN_PATCH)?;
        if attr == "Transforms" {
            let key = self
                .product(product)
                .and_then(|key| Key::open(key.0, "Patches"))
                .ok_or(ERROR_UNKNOWN_PATCH)?;
            return Ok(key.text(patch)?.unwrap_or_default());
        }
        let data = self.cached_patch(patch).ok_or(ERROR_UNKNOWN_PATCH)?;
        let (key, name) = match attr {
            "LocalPackage" => (&data, self.cache_name()),
            "InstallDate" => (&applied, "Installed"),
            "Uninstallable" | "State" | "DisplayName" | "MoreInfoURL" => (&applied, attr),
            _ => return Err(ERROR_UNKNOWN_PROPERTY),
        };
        match key.text(name) {
            Ok(value) => Ok(value.unwrap_or_default()),
            // Installer also stores State and Uninstallable as REG_DWORD.
            Err(ERROR_BAD_CONFIGURATION) if matches!(name, "State" | "Uninstallable") => {
                dword(key, name)?
                    .map(|n| n.to_string())
                    .ok_or(ERROR_BAD_CONFIGURATION)
            }
            Err(error) => Err(error),
        }
    }
}

// Patch APIs copy a truncated, NUL-terminated prefix on short buffers.
// The ANSI Ex functions report UTF-16 bytes on probes/short buffers (see
// Wine tests/msi.c). Never report less space than the guest UTF-8 ACP needs.
unsafe fn patch_output<T: Text>(
    value: &str,
    dst: *mut T,
    len: *mut u32,
    extended: bool,
) -> Result<(), u32> {
    if len.is_null() {
        return if dst.is_null() {
            Ok(())
        } else {
            Err(ERROR_INVALID_PARAMETER)
        };
    }
    let data = T::encode(value);
    let mut needed = data.len();
    if !dst.is_null() {
        let capacity = len.read_unaligned() as usize;
        if capacity != 0 {
            let n = (capacity - 1).min(needed);
            std::ptr::copy_nonoverlapping(
                data.as_ptr().cast::<u8>(),
                dst.cast::<u8>(),
                n * std::mem::size_of::<T>(),
            );
            dst.add(n).write_unaligned(T::default());
        }
        if capacity > needed {
            len.write_unaligned(needed as u32);
            return Ok(());
        }
    }
    if extended && std::mem::size_of::<T>() == 1 {
        needed = needed.max(value.encode_utf16().count() * 2);
    }
    len.write_unaligned(needed as u32);
    if dst.is_null() {
        Ok(())
    } else {
        Err(ERROR_MORE_DATA)
    }
}

unsafe fn get_info<T: Text>(
    patch: *const T,
    attr: *const T,
    out: *mut T,
    len: *mut u32,
    target: Option<(*const T, *const T, u32)>,
) -> Result<(), u32> {
    if !out.is_null() && len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let patch = T::input(patch)
        .as_deref()
        .and_then(packed)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let attr = T::input(attr).ok_or(ERROR_INVALID_PARAMETER)?;
    let value = if let Some((product, sid, context)) = target {
        let product = T::input(product)
            .as_deref()
            .and_then(packed)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        Scope::new(context, T::input(sid).as_deref())?.property(&product, &patch, &attr)?
    } else {
        if attr != "LocalPackage" {
            return Err(ERROR_UNKNOWN_PROPERTY);
        }
        visit_products(None, None, ALL_CONTEXTS, |scope, product| {
            match scope.property(product, &patch, &attr) {
                Ok(value) => Ok(Some(value)),
                Err(ERROR_UNKNOWN_PRODUCT | ERROR_UNKNOWN_PATCH) => Ok(None),
                Err(e) => Err(e),
            }
        })?
        .ok_or(ERROR_UNKNOWN_PRODUCT)?
    };
    patch_output(&value, out, len, target.is_some())
}

pub unsafe extern "win64" fn MsiGetPatchInfoA(
    patch: LPCSTR,
    attr: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    get_info(patch, attr, out, len, None)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiGetPatchInfoW(
    patch: LPCWSTR,
    attr: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    get_info(patch, attr, out, len, None)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiGetPatchInfoExA(
    patch: LPCSTR,
    product: LPCSTR,
    sid: LPCSTR,
    context: u32,
    attr: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    get_info(patch, attr, out, len, Some((product, sid, context)))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiGetPatchInfoExW(
    patch: LPCWSTR,
    product: LPCWSTR,
    sid: LPCWSTR,
    context: u32,
    attr: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    get_info(patch, attr, out, len, Some((product, sid, context)))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[derive(PartialEq, Eq, Clone)]
struct Search {
    product: Option<String>,
    sid: Option<String>,
    contexts: u32,
    filter: u32,
}

struct Entry {
    patch: String,
    product: String,
    context: u32,
    sid: String,
    transforms: Option<String>,
}

pub(super) fn codes(key: Option<&Key>, name: &str) -> Result<Vec<String>, u32> {
    let Some(key) = key else {
        return Ok(Vec::new());
    };
    let Some(data) = key.multi_text(name)? else {
        return Ok(Vec::new());
    };
    if data.len() == 2 {
        return Ok(Vec::new());
    }
    data[..data.len() - 2]
        .split(|&c| c == 0)
        .map(|s| {
            let code = String::from_utf16_lossy(s).to_ascii_uppercase();
            if code.len() != 32 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            Ok(code)
        })
        .collect()
}

impl Scope {
    fn visit_patches<R>(
        &self,
        code: &str,
        filter: u32,
        extended: bool,
        mut visit: impl FnMut(&str, Option<String>) -> Result<Option<R>, u32>,
    ) -> Result<Option<R>, u32> {
        let published = self.product(code).and_then(|k| Key::open(k.0, "Patches"));
        let data = state::user_product(&self.sid, code, "Patches");
        let mut list = codes(published.as_ref(), "Patches")?;
        let published_count = list.len();
        if extended {
            // AllPatches can include registered but not yet applied
            // instances which have no transform in the advertised list.
            list.extend(codes(data.as_ref(), "AllPatches")?);
        }
        let mut seen = HashSet::new();
        for (position, patch) in list.into_iter().enumerate() {
            let transforms = match &published {
                Some(key) => key.text(&patch)?,
                None => None,
            };
            if (position < published_count && transforms.is_none()) || !seen.insert(patch.clone()) {
                continue;
            }
            let state = match self.association(code, &patch) {
                Some(key) => match dword(&key, "State")? {
                    Some(value @ (APPLIED | SUPERSEDED | OBSOLETED | REGISTERED)) => value,
                    None if self.context == 4 => continue,
                    _ => return Err(ERROR_BAD_CONFIGURATION),
                },
                // Pre-3.0 published transforms predate the State value.
                // Unmanaged records additionally need a cached patch.
                None if position < published_count
                    && (self.context != 2 || self.cached_patch(&patch).is_some()) =>
                {
                    APPLIED
                }
                None => continue,
            };
            if state & filter == 0 {
                continue;
            }
            if let Some(item) = visit(&patch, transforms)? {
                return Ok(Some(item));
            }
        }
        Ok(None)
    }
}

/// The two user installation contexts share one patch source list. A
/// retained installation in either context must protect that list. Do not
/// retire source registrations when the cache and client records disagree.
pub(super) fn source_has_client(sid: &str, patch: &str) -> Result<bool, u32> {
    let (user, contexts) = if sid == LOCAL_SYSTEM {
        (None, 4)
    } else {
        (Some(sid), 3)
    };
    let found = visit_products(None, user, contexts, |scope, product| {
        scope.visit_patches(product, APPLIED, true, |code, _| {
            Ok(code.eq_ignore_ascii_case(patch).then_some(()))
        })
    })?;
    if found.is_some() {
        return Ok(true);
    }
    let data = format!(r"{INSTALLER}\UserData\{sid}");
    if Key::open(HKLM, &format!(r"{data}\Patches\{patch}")).is_some() {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    if let Some(products) = Key::open(HKLM, &format!(r"{data}\Products")) {
        for product in products.packed_subkeys() {
            if state::user_product(sid, &product?, &format!(r"Patches\{patch}")).is_some() {
                return Err(ERROR_BAD_CONFIGURATION);
            }
        }
    }
    Ok(false)
}

/// Scan a single product instance for patch sequencing without disturbing
/// an in-progress guest MsiEnumPatchesEx enumeration. Missing cache entries
/// are errors, since omitting an applied patch would change the sequence.
pub(in crate::misc::msi) fn applied_for(
    product: &str,
    sid: Option<&str>,
    context: u32,
) -> Result<Vec<(String, String)>, u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let scope = Scope::new(context, sid)?;
    if scope.product(&code).is_none() && scope.installed_properties(&code).is_none() {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }
    let mut result = Vec::new();
    let mut known = HashSet::new();
    scope.visit_patches::<()>(&code, APPLIED, true, |patch, _| {
        known.insert(patch.to_owned());
        let cache = scope.cached_patch(patch).ok_or(ERROR_UNKNOWN_PATCH)?;
        let path = cache
            .text(scope.cache_name())?
            .filter(|path| !path.is_empty())
            .ok_or(ERROR_UNKNOWN_PATCH)?;
        result.push((unpacked(patch).ok_or(ERROR_BAD_CONFIGURATION)?, path));
        Ok(None)
    })?;

    // Public enumeration walks the registered lists. Sequencing must
    // additionally refuse an incomplete baseline. A stray APPLIED entry
    // has no reliable position, and a listed entry with neither a state
    // nor a published legacy transform cannot safely be skipped.
    let data = state::user_product(&scope.sid, &code, "Patches");
    if let Some(branch) = &data {
        for item in branch.packed_subkeys() {
            let patch = item?.to_ascii_uppercase();
            if !known.insert(patch.clone()) {
                continue;
            }
            let association = Key::open(branch.0, &patch).ok_or(ERROR_BAD_CONFIGURATION)?;
            if !matches!(
                dword(&association, "State")?,
                Some(SUPERSEDED | OBSOLETED | REGISTERED)
            ) {
                return Err(ERROR_BAD_CONFIGURATION);
            }
        }
    }
    let published = scope
        .product(&code)
        .and_then(|key| Key::open(key.0, "Patches"));
    for (key, name) in [
        (data.as_ref(), "AllPatches"),
        (published.as_ref(), "Patches"),
    ] {
        if codes(key, name)?.iter().any(|p| !known.contains(p)) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
    }
    Ok(result)
}

// Installer.Patches and PatchTransforms read registration metadata only.
// A cache path is unnecessary for enumeration, unlike patch sequencing.
pub(in crate::misc::msi) fn patches(product: &str) -> Result<Vec<(String, String)>, u32> {
    let product = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let mut known = false;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    visit_products::<()>(Some(&product), None, ALL_CONTEXTS, |scope, code| {
        known = true;
        scope.visit_patches::<()>(code, APPLIED, true, |patch, transforms| {
            if seen.insert(patch.to_owned()) {
                let id = unpacked(patch).ok_or(ERROR_BAD_CONFIGURATION)?;
                result.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
                result.push((id, transforms.unwrap_or_default()));
            }
            Ok(None)
        })
    })?;
    if known {
        Ok(result)
    } else {
        Err(ERROR_UNKNOWN_PRODUCT)
    }
}

impl Search {
    fn find(&self, mut index: u32, extended: bool) -> Result<Entry, u32> {
        let mut known_product = false;
        let found = visit_products(
            self.product.as_deref(),
            self.sid.as_deref(),
            self.contexts,
            |scope, code| {
                known_product = true;
                scope.visit_patches(code, self.filter, extended, |patch, transforms| {
                    if index != 0 {
                        index -= 1;
                        return Ok(None);
                    }
                    Ok(Some(Entry {
                        patch: unpacked(patch).ok_or(ERROR_BAD_CONFIGURATION)?,
                        product: unpacked(code).ok_or(ERROR_BAD_CONFIGURATION)?,
                        context: scope.context,
                        sid: if scope.context == 4 {
                            String::new()
                        } else {
                            scope.sid.clone()
                        },
                        transforms,
                    }))
                })
            },
        )?;
        found.ok_or(if !extended && !known_product {
            ERROR_UNKNOWN_PRODUCT
        } else {
            ERROR_NO_MORE_ITEMS
        })
    }
}

unsafe fn enum_patches<T: Text>(
    product: *const T,
    index: u32,
    patch: *mut T,
    transforms: *mut T,
    len: *mut u32,
) -> Result<(), u32> {
    if patch.is_null() || transforms.is_null() || len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let product = T::input(product)
        .as_deref()
        .and_then(packed)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let entry = Search {
        product: Some(product),
        sid: None,
        contexts: ALL_CONTEXTS,
        filter: ALL,
    }
    .find(index, false)?;
    let text = entry.transforms.ok_or(ERROR_BAD_CONFIGURATION)?;
    output(&entry.patch, patch, &mut 39)?;
    // Unlike GetPatchInfo, EnumPatches leaves the input capacity intact
    // on success. On a short buffer return the full required count.
    let mut size = len.read_unaligned();
    if let Err(e) = patch_output(&text, transforms, &mut size, false) {
        len.write_unaligned(size);
        return Err(e);
    }
    Ok(())
}

// MSI requires successive indexes on the calling thread. A size probe can
// be repeated, and ERROR_MORE_DATA must permit retrying the same index.
thread_local! {
    static CURSOR: RefCell<Option<(Search, u32, bool)>> = const { RefCell::new(None) };
}

unsafe fn enum_ex<T: Text>(
    product: *const T,
    sid: *const T,
    contexts: u32,
    filter: u32,
    index: u32,
    patch: *mut T,
    target: *mut T,
    target_context: *mut u32,
    target_sid: *mut T,
    sid_len: *mut u32,
) -> Result<(), u32> {
    if filter == 0 || filter & !ALL != 0 || (!target_sid.is_null() && sid_len.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let product = T::input(product)
        .map(|s| packed(&s).ok_or(ERROR_INVALID_PARAMETER))
        .transpose()?;
    let query = Search {
        product,
        sid: T::input(sid),
        contexts,
        filter,
    };
    CURSOR.with(|cursor| {
        if index == 0 {
            *cursor.borrow_mut() = None;
        } else if !cursor.borrow().as_ref().is_some_and(|(last, i, probe)| {
            *last == query && (i.checked_add(1) == Some(index) || (*probe && *i == index))
        }) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let entry = match query.find(index, true) {
            Ok(entry) => entry,
            Err(e) => {
                *cursor.borrow_mut() = None;
                return Err(e);
            }
        };
        output(&entry.patch, patch, &mut 39)?;
        output(&entry.product, target, &mut 39)?;
        if !target_context.is_null() {
            target_context.write_unaligned(entry.context);
        }
        patch_output(&entry.sid, target_sid, sid_len, true)?;
        *cursor.borrow_mut() = Some((query, index, target_sid.is_null() && !sid_len.is_null()));
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiEnumPatchesA(
    product: LPCSTR,
    index: u32,
    patch: LPSTR,
    transforms: LPSTR,
    len: *mut u32,
) -> u32 {
    enum_patches(product, index, patch, transforms, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumPatchesW(
    product: LPCWSTR,
    index: u32,
    patch: LPWSTR,
    transforms: LPWSTR,
    len: *mut u32,
) -> u32 {
    enum_patches(product, index, patch, transforms, len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumPatchesExA(
    product: LPCSTR,
    sid: LPCSTR,
    contexts: u32,
    filter: u32,
    index: u32,
    patch: LPSTR,
    target: LPSTR,
    target_context: *mut u32,
    target_sid: LPSTR,
    sid_len: *mut u32,
) -> u32 {
    enum_ex(
        product,
        sid,
        contexts,
        filter,
        index,
        patch,
        target,
        target_context,
        target_sid,
        sid_len,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumPatchesExW(
    product: LPCWSTR,
    sid: LPCWSTR,
    contexts: u32,
    filter: u32,
    index: u32,
    patch: LPWSTR,
    target: LPWSTR,
    target_context: *mut u32,
    target_sid: LPWSTR,
    sid_len: *mut u32,
) -> u32 {
    enum_ex(
        product,
        sid,
        contexts,
        filter,
        index,
        patch,
        target,
        target_context,
        target_sid,
        sid_len,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use std::ptr::null;

    const PATCH: &str = "{AB42FE53-A78C-4533-9675-E3306BF3753C}";
    const OTHER: &str = "{399D3122-CD39-4624-8139-EFF185FDA527}";
    const PRODUCT: &str = "{759D18F2-4931-4D3F-983B-765F136B9E76}";

    #[test]
    fn patch_properties_require_installed_product_association_and_cache() {
        let product = packed(PRODUCT).unwrap();
        let patch = packed(PATCH).unwrap();
        let p = format!("{PRODUCT}\0");
        let k = format!("{PATCH}\0");
        let data = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}");
        let package = b"LocalPackage\0".as_ptr();
        let mut output = [0xcdu8; 96];
        unsafe {
            let out = output.as_mut_ptr().add(1);
            let len = output.as_mut_ptr().add(89).cast::<u32>();
            let info = |name| MsiGetPatchInfoExA(k.as_ptr(), p.as_ptr(), null(), 4, name, out, len);
            assert_eq!(info(package), ERROR_UNKNOWN_PRODUCT);
            assert_eq!(
                MsiGetPatchInfoA(k.as_ptr(), null(), out, len),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetPatchInfoA(k.as_ptr(), b"State\0".as_ptr(), out, len),
                ERROR_UNKNOWN_PROPERTY
            );
            let _props = Fixture::new(
                HKLM,
                format!(r"{data}\Products\{product}\InstallProperties"),
            );
            assert_eq!(info(package), ERROR_UNKNOWN_PATCH);
            let cached = Fixture::new(HKLM, format!(r"{data}\Patches\{patch}"));
            cached.set("LocalPackage", 1, r"C:\test.msp");
            assert_eq!(info(package), ERROR_UNKNOWN_PATCH);
            assert_eq!(output, [0xcd; 96]);
            let association =
                Fixture::new(HKLM, format!(r"{data}\Products\{product}\Patches\{patch}"));
            association.set("Installed", 1, "20261212");
            association.dword("State", SUPERSEDED);
            association.dword("Uninstallable", 1);
            for (name, expected) in [
                ("LocalPackage", r"C:\test.msp"),
                ("InstallDate", "20261212"),
                ("State", "2"),
                ("Uninstallable", "1"),
                ("MoreInfoURL", ""),
            ] {
                len.write_unaligned(84);
                assert_eq!(info(format!("{name}\0").as_ptr()), ERROR_SUCCESS);
                assert_eq!(read_ansi_z(out, 84), expected);
                assert_eq!(len.read_unaligned() as usize, expected.len());
            }
            assert_eq!(info(b"Unknown\0".as_ptr()), ERROR_UNKNOWN_PROPERTY);
            assert_eq!(info(b"Transforms\0".as_ptr()), ERROR_UNKNOWN_PATCH);
            assert_eq!(
                MsiGetPatchInfoA(k.as_ptr(), package, out, len),
                ERROR_UNKNOWN_PRODUCT
            );
            let registered = Context::Machine.key("", "Products", &product).1;
            let _published = Fixture::new(HKLM, registered.clone());
            let _transforms =
                Fixture::with_value(format!(r"{registered}\Patches"), &patch, ":fixture");
            assert_eq!(
                MsiGetPatchInfoExA(
                    k.as_ptr(),
                    p.as_ptr(),
                    null(),
                    4,
                    b"Transforms\0".as_ptr(),
                    null_mut(),
                    len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(len.read_unaligned(), 16);
            len.write_unaligned(5);
            assert_eq!(info(b"Transforms\0".as_ptr()), ERROR_MORE_DATA);
            assert_eq!(read_ansi_z(out, 5), ":fix");
            assert_eq!(len.read_unaligned(), 16);
            assert_eq!(
                MsiGetPatchInfoA(k.as_ptr(), package, out, len),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out, 84), r"C:\test.msp");
            assert_eq!(len.read_unaligned(), 11);
            len.write_unaligned(12);
            assert_eq!(
                MsiGetPatchInfoW(
                    to_wide_z(PATCH).as_ptr(),
                    to_wide_z("LocalPackage").as_ptr(),
                    out.cast(),
                    len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out.cast(), 12), r"C:\test.msp");
            assert_eq!((output[0], output[88], output[93]), (0xcd, 0xcd, 0xcd));
        }
    }

    #[test]
    fn enumerating_patches_filters_state_and_keeps_machine_outputs_bounded() {
        let product = packed(PRODUCT).unwrap();
        let patch = packed(PATCH).unwrap();
        let other = packed(OTHER).unwrap();
        let p = to_wide_z(PRODUCT);
        let root = Context::Machine.key("", "Products", &product).1;
        let data = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{product}\Patches");
        let mut bytes = [0xccu8; 228];
        unsafe {
            let found = bytes.as_mut_ptr().add(1).cast::<u16>();
            let target = bytes.as_mut_ptr().add(81).cast::<u16>();
            let sid = bytes.as_mut_ptr().add(161).cast::<u16>();
            let context = bytes.as_mut_ptr().add(215).cast::<u32>();
            let n = bytes.as_mut_ptr().add(221).cast::<u32>();
            let get = |filter, index| {
                MsiEnumPatchesExW(
                    p.as_ptr(),
                    null(),
                    4,
                    filter,
                    index,
                    found,
                    target,
                    context,
                    sid,
                    n,
                )
            };
            assert_eq!(get(0, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(get(ALL, 2), ERROR_INVALID_PARAMETER);
            assert_eq!(get(ALL, 0), ERROR_NO_MORE_ITEMS);
            assert_eq!(
                MsiEnumPatchesW(p.as_ptr(), 0, found, target, n),
                ERROR_UNKNOWN_PRODUCT
            );
            let _product = Fixture::new(HKLM, root.clone());
            let advertised = Fixture::new(HKLM, format!(r"{root}\Patches"));
            advertised.set("Patches", 1, &patch);
            assert_eq!(get(ALL, 0), ERROR_BAD_CONFIGURATION);
            advertised.set("Patches", 7, "bogus\0");
            assert_eq!(get(ALL, 0), ERROR_BAD_CONFIGURATION);
            advertised.set("Patches", 7, &format!("{patch}\0"));
            assert_eq!(get(ALL, 0), ERROR_NO_MORE_ITEMS);
            assert_eq!(bytes, [0xcc; 228]);
            advertised.set(&patch, 1, ":fixture");
            let user_data = Fixture::new(HKLM, data.clone());
            user_data.set("AllPatches", 7, &format!("{patch}\0{other}\0"));
            let first = Fixture::new(HKLM, format!(r"{data}\{patch}"));
            first.dword("State", APPLIED);
            let second = Fixture::new(HKLM, format!(r"{data}\{other}"));
            second.dword("State", REGISTERED);
            n.write_unaligned(25);
            assert_eq!(get(ALL, 0), ERROR_SUCCESS);
            assert_eq!(read_wide_z(found, 39), PATCH);
            assert_eq!(read_wide_z(target, 39), PRODUCT);
            assert_eq!(context.read_unaligned(), 4);
            assert_eq!(sid.read_unaligned(), 0);
            assert_eq!(n.read_unaligned(), 0);
            n.write_unaligned(25);
            assert_eq!(
                patches(PRODUCT).unwrap(),
                [(PATCH.to_owned(), ":fixture".to_owned())]
            );
            assert_eq!(get(ALL, 1), ERROR_SUCCESS);
            assert_eq!(read_wide_z(found, 39), OTHER);
            assert_eq!(get(ALL, 2), ERROR_NO_MORE_ITEMS);
            n.write_unaligned(25);
            assert_eq!(get(REGISTERED, 0), ERROR_SUCCESS);
            assert_eq!(read_wide_z(found, 39), OTHER);
            assert_eq!(get(SUPERSEDED, 0), ERROR_NO_MORE_ITEMS);
            n.write_unaligned(5);
            assert_eq!(
                MsiEnumPatchesW(p.as_ptr(), 0, found, target, n),
                ERROR_MORE_DATA
            );
            assert_eq!(read_wide_z(target, 5), ":fix");
            assert_eq!(n.read_unaligned(), 8);
            n.write_unaligned(25);
            assert_eq!(
                MsiEnumPatchesW(p.as_ptr(), 0, found, target, n),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(target, 25), ":fixture");
            assert_eq!(n.read_unaligned(), 25);
            assert_eq!(
                MsiEnumPatchesW(p.as_ptr(), 1, found, target, n),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(
                (bytes[0], bytes[79], bytes[159], bytes[219], bytes[225]),
                (0xcc, 0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn sequencing_collects_only_cached_applied_patches_and_preserves_the_guest_cursor() {
        const TARGET: &str = "{35F94DB9-F651-4168-89A1-04A89D6D3CE8}";
        let code = packed(TARGET).unwrap();
        let owner = to_wide_z(TARGET);
        let patch = packed(PATCH).unwrap();
        let other = packed(OTHER).unwrap();
        let data = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}");
        let list = format!(r"{data}\Products\{code}\Patches");
        let package = r"C:\Cache\first.msp";
        let mut out = [0u16; 39];
        let scan = || applied_for(TARGET, None, 4);
        assert_eq!(scan(), Err(ERROR_UNKNOWN_PRODUCT));
        unsafe {
            let _installed = Fixture::machine_product(TARGET, r"C:\Cache\base.msi");
            let patches = Fixture::new(HKLM, list.clone());
            assert_eq!(scan(), Ok(Vec::new()));
            patches.set("AllPatches", 7, &format!("{patch}\0{other}\0{patch}\0"));
            let applied = Fixture::new(HKLM, format!(r"{list}\{patch}"));
            let superseded = Fixture::new(HKLM, format!(r"{list}\{other}"));
            applied.dword("State", APPLIED);
            superseded.dword("State", SUPERSEDED);
            let get = |index, dst| {
                MsiEnumPatchesExW(
                    owner.as_ptr(),
                    null(),
                    4,
                    ALL,
                    index,
                    dst,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(get(0, out.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out.as_ptr(), 39), PATCH);
            assert_eq!(scan(), Err(ERROR_UNKNOWN_PATCH));
            let _cached =
                Fixture::with_value(format!(r"{data}\Patches\{patch}"), "LocalPackage", package);
            assert_eq!(scan(), Ok(vec![(PATCH.to_owned(), package.to_owned())]));
            assert_eq!(get(1, out.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out.as_ptr(), 39), OTHER);
            assert_eq!(get(2, out.as_mut_ptr()), ERROR_NO_MORE_ITEMS);
            applied.dword("State", REGISTERED);
            assert_eq!(scan(), Ok(Vec::new()));
        }
        assert_eq!(scan(), Err(ERROR_UNKNOWN_PRODUCT));
    }

    #[test]
    fn sequence_rejects_unindexed_applied_and_dangling_or_malformed_patch_lists() {
        const TARGET: &str = "{1AA02508-B7EB-470F-A370-A2E7F3D2726A}";
        let patch = packed(PATCH).unwrap();
        let other = packed(OTHER).unwrap();
        let scan = || applied_for(TARGET, None, 4);
        unsafe {
            let _installed = Fixture::machine_product(TARGET, r"C:\Cache\base.msi");
            let [state, list, _cache] = Fixture::machine_patch(TARGET, PATCH, r"C:\Cache\fix.msp");
            assert_eq!(scan().unwrap().len(), 1);
            list.set("AllPatches", 7, "\0");
            assert_eq!(scan(), Err(ERROR_BAD_CONFIGURATION));
            state.dword("State", SUPERSEDED);
            assert_eq!(scan(), Ok(Vec::new()));
            list.set("AllPatches", 7, &format!("{patch}\0{other}\0"));
            assert_eq!(scan(), Err(ERROR_BAD_CONFIGURATION));
            list.set("AllPatches", 7, &format!("{patch}\0\0{patch}\0"));
            assert_eq!(scan(), Err(ERROR_BAD_CONFIGURATION));
            list.set("AllPatches", 7, &format!("{patch}\0\0"));
            assert_eq!(scan(), Ok(Vec::new()));
        }
    }

    #[test]
    fn per_user_patch_enumeration_returns_real_sid_and_checks_query_sequence() {
        let user = user_sid().expect("guest SID");
        let product = packed(PRODUCT).unwrap();
        let patch = packed(PATCH).unwrap();
        let p = format!("{PRODUCT}\0");
        let owner = format!("{user}\0");
        let root = Context::Managed.key(&user, "Products", &product).1;
        let mut bytes = [0xabu8; 192];
        unsafe {
            let _prod = Fixture::new(HKLM, root.clone());
            let advertised = Fixture::new(HKLM, format!(r"{root}\Patches"));
            advertised.set("Patches", 7, &format!("{patch}\0"));
            advertised.set(&patch, 1, "test");
            let found = bytes.as_mut_ptr().add(1);
            let sid = bytes.as_mut_ptr().add(43);
            let n = bytes.as_mut_ptr().add(185).cast::<u32>();
            let get = |product, index, dst| {
                MsiEnumPatchesExA(
                    product,
                    owner.as_ptr(),
                    1,
                    APPLIED,
                    index,
                    found,
                    null_mut(),
                    null_mut(),
                    dst,
                    n,
                )
            };
            assert_eq!(get(p.as_ptr(), 0, null_mut()), ERROR_SUCCESS);
            assert_eq!(n.read_unaligned() as usize, user.len() * 2);
            n.write_unaligned(user.len() as u32);
            assert_eq!(get(p.as_ptr(), 0, sid), ERROR_MORE_DATA);
            assert_eq!(read_ansi_z(sid, 140), &user[..user.len() - 1]);
            n.write_unaligned(140);
            assert_eq!(get(p.as_ptr(), 0, sid), ERROR_SUCCESS);
            assert_eq!(read_ansi_z(sid, 140), user);
            assert_eq!(read_ansi_z(found, 39), PATCH);
            assert_eq!(get(null(), 1, sid), ERROR_INVALID_PARAMETER);
            assert_eq!(get(p.as_ptr(), 1, sid), ERROR_NO_MORE_ITEMS);
            assert_eq!(get(p.as_ptr(), 2, sid), ERROR_INVALID_PARAMETER);
            n.write_unaligned(140);
            assert_eq!(get(null(), 0, sid), ERROR_SUCCESS);
            assert_eq!(read_ansi_z(found, 39), PATCH);
            assert_eq!(
                (bytes[0], bytes[40], bytes[184], bytes[189]),
                (0xab, 0xab, 0xab, 0xab)
            );
        }
    }
}
