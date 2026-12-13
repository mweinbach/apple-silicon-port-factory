//! Installed component and client enumeration from guest MSI UserData.
//! Adapted from Wine 12.0-rc2 dlls/msi/{registry.c,action.c}, copyright
//! 2002-2005 Mike McCormack and 2004-2005 Aric Stewart for CodeWeavers,
//! LGPL-2.1-or-later. Extended client enumeration follows Microsoft Learn
//! MsiEnumClientsExW, including its optional SID length and output fields.
use super::*;
use std::cell::RefCell;
use std::ptr::null;

// Installer holds a reference to permanent components using an all-zero
// value name. That reference does not identify an installed application.
const PERMANENT: &str = "00000000000000000000000000000000";

pub(super) fn client_codes(key: &Key) -> Result<Vec<String>, u32> {
    let mut result = Vec::new();
    for index in 0..=u32::MAX {
        let code = match key.name(index) {
            Ok(code) => code,
            Err(ERROR_NO_MORE_ITEMS) => break,
            Err(ERROR_MORE_DATA) => return Err(ERROR_BAD_CONFIGURATION),
            Err(error) => return Err(error),
        };
        if code.is_empty() || code == PERMANENT {
            continue;
        }
        if code.len() != 32 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        result.push(code);
    }
    Ok(result)
}

// Both user contexts share a Components key. A managed instance has a
// separate product registration or ManagedLocalPackage. A bare user
// component key enumerates in the unmanaged context, as in Wine's tests.
pub(super) fn client_contexts(sid: &str, product: &str) -> Result<u32, u32> {
    if sid == LOCAL_SYSTEM {
        return Ok(4);
    }
    let registered = |context: Context| {
        let (root, path) = context.key(sid, "Products", product);
        Key::open(root, &path).is_some()
    };
    let mut mask =
        u32::from(registered(Context::Managed)) | (u32::from(registered(Context::User)) << 1);
    if mask == 0 {
        if let Some(props) = state::user_product(sid, product, "InstallProperties") {
            if props.text("ManagedLocalPackage")?.is_some() {
                mask |= 1;
            }
            if props.text("LocalPackage")?.is_some() {
                mask |= 2;
            }
        }
    }
    Ok(if mask == 0 { 2 } else { mask })
}

#[derive(PartialEq, Eq)]
struct Query {
    // A packed component selects the client APIs. Otherwise enumerate
    // the component keys themselves, including unreferenced components.
    component: Option<String>,
    user: Option<String>,
    contexts: u32,
    extended: bool,
}

struct Item {
    guid: String,
    context: u32,
}

impl Query {
    fn new(
        component: Option<&str>,
        sid: Option<&str>,
        contexts: u32,
        extended: bool,
    ) -> Result<Self, u32> {
        let component = component
            .map(|id| packed(id).ok_or(ERROR_INVALID_PARAMETER))
            .transpose()?;
        let requested = enumeration_user(sid, contexts)?;
        let user = if contexts & 3 == 0 {
            None
        } else {
            Some(Context::resolve(2, requested)?.1)
        };
        Ok(Self {
            component,
            user,
            contexts,
            extended,
        })
    }

    fn add(&self, items: &mut Vec<Item>, code: &str, mask: u32) -> Result<(), u32> {
        for context in [1, 2, 4] {
            if self.contexts & mask & context == 0 {
                continue;
            }
            items.push(Item {
                guid: unpacked(code).ok_or(ERROR_BAD_CONFIGURATION)?,
                context,
            });
            if !self.extended {
                break;
            }
        }
        Ok(())
    }

    fn items(&self) -> Result<Vec<Item>, u32> {
        let mut items = Vec::new();
        let machine = (self.contexts & 4 != 0).then_some(LOCAL_SYSTEM);
        for sid in self.user.as_deref().into_iter().chain(machine) {
            let Some(components) =
                Key::open(HKLM, &format!(r"{INSTALLER}\UserData\{sid}\Components"))
            else {
                continue;
            };
            if let Some(component) = &self.component {
                let Some(key) = Key::open(components.0, component) else {
                    continue;
                };
                for code in client_codes(&key)? {
                    let contexts = client_contexts(sid, &code)?;
                    self.add(&mut items, &code, contexts)?;
                }
                // The legacy API takes clients from the user registration
                // when present and otherwise consults the machine.
                if !self.extended {
                    break;
                }
                continue;
            }
            for code in components.packed_subkeys() {
                let code = code?;
                let contexts = if sid == LOCAL_SYSTEM {
                    4
                } else {
                    let Some(key) = Key::open(components.0, &code) else {
                        continue;
                    };
                    let mut mask = 0;
                    for client in client_codes(&key)? {
                        mask |= client_contexts(sid, &client)?;
                        if mask == 3 {
                            break;
                        }
                    }
                    if mask == 0 {
                        2
                    } else {
                        mask
                    }
                };
                self.add(&mut items, &code, contexts)?;
            }
        }
        if !self.extended && self.component.is_some() && items.is_empty() {
            return Err(ERROR_UNKNOWN_COMPONENT);
        }
        Ok(items)
    }
}

pub(in crate::misc::msi) fn component_codes(component: Option<&str>) -> Result<Vec<String>, u32> {
    let query = Query::new(component, None, ALL_CONTEXTS, false)?;
    // The automation StringList has no SID or context. Retain the first
    // occurrence when the same component is installed in both contexts.
    let mut seen = std::collections::HashSet::new();
    Ok(query
        .items()?
        .into_iter()
        .map(|item| item.guid)
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

// Keep one snapshot per enumeration family and calling thread. Consecutive
// indexes see a stable order even if the registry changes. Index zero always
// starts a fresh enumeration. A probe may be repeated at the same index.
struct Cursor {
    query: Query,
    items: Vec<Item>,
    next: u32,
    probe: bool,
}

thread_local! {
    static COMPONENTS: RefCell<Option<Cursor>> = const { RefCell::new(None) };
    static CLIENTS: RefCell<Option<Cursor>> = const { RefCell::new(None) };
}

unsafe fn enumerate<T: Text>(
    component: Option<*const T>,
    sid: *const T,
    contexts: u32,
    index: u32,
    code: *mut T,
    installed_context: *mut u32,
    owner: *mut T,
    len: *mut u32,
    extended: bool,
) -> Result<(), u32> {
    if (!extended && code.is_null()) || (!owner.is_null() && len.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let component = component
        .map(|ptr| T::input(ptr).ok_or(ERROR_INVALID_PARAMETER))
        .transpose()?;
    let query = Query::new(
        component.as_deref(),
        T::input(sid).as_deref(),
        contexts,
        extended,
    )?;
    let tls = if query.component.is_some() {
        &CLIENTS
    } else {
        &COMPONENTS
    };
    tls.with(|slot| {
        let mut slot = slot.borrow_mut();
        if index == 0 {
            *slot = None;
            let items = query.items()?;
            *slot = Some(Cursor {
                query,
                items,
                next: 0,
                probe: false,
            });
        } else if !slot.as_ref().is_some_and(|c| {
            c.query == query
                && (index == c.next || (c.probe && index.checked_add(1) == Some(c.next)))
        }) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let cursor = slot.as_mut().ok_or(ERROR_INVALID_PARAMETER)?;
        let Some(item) = cursor.items.get(index as usize) else {
            *slot = None;
            return Err(ERROR_NO_MORE_ITEMS);
        };
        let sid = if item.context == 4 {
            ""
        } else {
            cursor
                .query
                .user
                .as_deref()
                .ok_or(ERROR_BAD_CONFIGURATION)?
        };
        output(&item.guid, code, &mut 39)?;
        if !installed_context.is_null() {
            installed_context.write_unaligned(item.context);
        }
        output(sid, owner, len)?;
        cursor.next = index.saturating_add(1);
        cursor.probe = owner.is_null() && !len.is_null();
        Ok(())
    })
}

unsafe fn legacy<T: Text>(component: Option<*const T>, index: u32, code: *mut T) -> u32 {
    enumerate(
        component,
        null(),
        ALL_CONTEXTS,
        index,
        code,
        null_mut(),
        null_mut(),
        null_mut(),
        false,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumComponentsA(index: u32, code: LPSTR) -> u32 {
    legacy(None, index, code)
}

pub unsafe extern "win64" fn MsiEnumComponentsW(index: u32, code: LPWSTR) -> u32 {
    legacy(None, index, code)
}

pub unsafe extern "win64" fn MsiEnumClientsA(component: LPCSTR, index: u32, product: LPSTR) -> u32 {
    legacy(Some(component), index, product)
}

pub unsafe extern "win64" fn MsiEnumClientsW(
    component: LPCWSTR,
    index: u32,
    product: LPWSTR,
) -> u32 {
    legacy(Some(component), index, product)
}

pub unsafe extern "win64" fn MsiEnumComponentsExA(
    sid: LPCSTR,
    contexts: u32,
    index: u32,
    code: LPSTR,
    installed_context: *mut u32,
    owner: LPSTR,
    len: *mut u32,
) -> u32 {
    enumerate(
        None,
        sid,
        contexts,
        index,
        code,
        installed_context,
        owner,
        len,
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumComponentsExW(
    sid: LPCWSTR,
    contexts: u32,
    index: u32,
    code: LPWSTR,
    installed_context: *mut u32,
    owner: LPWSTR,
    len: *mut u32,
) -> u32 {
    enumerate(
        None,
        sid,
        contexts,
        index,
        code,
        installed_context,
        owner,
        len,
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumClientsExA(
    component: LPCSTR,
    sid: LPCSTR,
    contexts: u32,
    index: u32,
    product: LPSTR,
    installed_context: *mut u32,
    owner: LPSTR,
    len: *mut u32,
) -> u32 {
    enumerate(
        Some(component),
        sid,
        contexts,
        index,
        product,
        installed_context,
        owner,
        len,
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumClientsExW(
    component: LPCWSTR,
    sid: LPCWSTR,
    contexts: u32,
    index: u32,
    product: LPWSTR,
    installed_context: *mut u32,
    owner: LPWSTR,
    len: *mut u32,
) -> u32 {
    enumerate(
        Some(component),
        sid,
        contexts,
        index,
        product,
        installed_context,
        owner,
        len,
        true,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    const COMPONENT: &str = "{3E13C481-447D-45F7-BB28-097BF0B7803C}";
    const FIRST: &str = "{0EDC1B59-9938-49F8-B47E-31AE786B7B57}";
    const SECOND: &str = "{FF8624F5-2674-4743-B32A-3284E4034D29}";

    fn component_path(sid: &str) -> String {
        let code = packed(COMPONENT).unwrap();
        format!(r"{INSTALLER}\UserData\{sid}\Components\{code}")
    }

    #[test]
    fn client_enumeration_retries_unaligned_user_outputs_and_keeps_context_filters() {
        let sid = user_sid().unwrap();
        let wide_sid = to_wide_z(&sid);
        let component = to_wide_z(COMPONENT);
        let ansi = format!("{COMPONENT}\0");
        let managed = packed(FIRST).unwrap();
        let user = packed(SECOND).unwrap();
        let mut bytes = [0xccu8; 226];
        unsafe {
            let product = bytes.as_mut_ptr().add(1).cast::<u16>();
            let output_sid = bytes.as_mut_ptr().add(81).cast::<u16>();
            let context = bytes.as_mut_ptr().add(211).cast::<u32>();
            let len = bytes.as_mut_ptr().add(217).cast::<u32>();
            let get = |mask, index, text, n| {
                MsiEnumClientsExW(
                    component.as_ptr(),
                    wide_sid.as_ptr(),
                    mask,
                    index,
                    product,
                    context,
                    text,
                    n,
                )
            };
            assert_eq!(get(2, 0, output_sid, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(get(4, 0, null_mut(), len), ERROR_INVALID_PARAMETER);
            assert_eq!(get(0, 0, null_mut(), len), ERROR_INVALID_PARAMETER);
            assert_eq!(get(2, 0, null_mut(), len), ERROR_NO_MORE_ITEMS);
            assert_eq!(bytes, [0xcc; 226]);

            let _managed = Fixture::new(HKLM, Context::Managed.key(&sid, "Products", &managed).1);
            let _user = Fixture::new(HKCU, Context::User.key("", "Products", &user).1);
            let clients = Fixture::with_value(component_path(&sid), &managed, r"C:\managed");
            clients.set(&user, 1, r"C:\user");
            let _machine = Fixture::with_value(component_path(LOCAL_SYSTEM), &user, r"C:\machine");
            assert_eq!(get(1, 0, null_mut(), len), ERROR_SUCCESS);
            assert_eq!(read_wide_z(product, 39), FIRST);
            assert_eq!(context.read_unaligned(), 1);
            assert_eq!(len.read_unaligned() as usize, sid.len());
            assert_eq!(get(1, 0, output_sid, len), ERROR_MORE_DATA);
            assert_eq!(output_sid.read_unaligned(), 0xcccc);
            len.write_unaligned(64);
            assert_eq!(get(1, 0, output_sid, len), ERROR_SUCCESS);
            assert_eq!(read_wide_z(output_sid, 64), sid);
            let mut snapshot = component_codes(Some(COMPONENT)).unwrap();
            snapshot.sort();
            let mut expected = [FIRST.to_owned(), SECOND.to_owned()];
            expected.sort();
            assert_eq!(snapshot, expected);
            assert_eq!(get(1, 2, null_mut(), len), ERROR_INVALID_PARAMETER);
            assert_eq!(get(1, 1, null_mut(), len), ERROR_NO_MORE_ITEMS);

            len.write_unaligned(64);
            assert_eq!(get(2, 0, output_sid, len), ERROR_SUCCESS);
            assert_eq!(read_wide_z(product, 39), SECOND);
            assert_eq!(context.read_unaligned(), 2);
            assert_eq!(
                MsiEnumClientsExA(
                    ansi.as_ptr(),
                    null(),
                    4,
                    0,
                    product.cast(),
                    context,
                    output_sid.cast(),
                    len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(product.cast(), 39), SECOND);
            assert_eq!(context.read_unaligned(), 4);
            assert_eq!(len.read_unaligned(), 0);
            assert_eq!(output_sid.cast::<u8>().read(), 0);
            assert_eq!(
                (bytes[0], bytes[79], bytes[209], bytes[215], bytes[221]),
                (0xcc, 0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn permanent_component_reference_does_not_become_a_client_or_product() {
        let component = format!("{COMPONENT}\0");
        let input = component.as_ptr();
        let mut out = [0xabu8; 39];
        unsafe {
            let get = |index, dst| MsiEnumClientsA(input, index, dst);
            assert_eq!(get(0, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(get(0, out.as_mut_ptr()), ERROR_UNKNOWN_COMPONENT);
            let clients = Fixture::with_value(component_path(LOCAL_SYSTEM), PERMANENT, r"C:\file");
            assert_eq!(get(0, out.as_mut_ptr()), ERROR_UNKNOWN_COMPONENT);
            assert_eq!(get(1, out.as_mut_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                MsiGetProductCodeA(input, out.as_mut_ptr()),
                ERROR_UNKNOWN_COMPONENT
            );
            assert_eq!(out, [0xab; 39]);

            clients.set(&packed(FIRST).unwrap(), 1, r"C:\file");
            assert_eq!(get(0, out.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(read_ansi_z(out.as_ptr(), 39), FIRST);
            assert_eq!(get(1, out.as_mut_ptr()), ERROR_NO_MORE_ITEMS);
            assert_eq!(MsiGetProductCodeA(input, out.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(read_ansi_z(out.as_ptr(), 39), FIRST);
            clients.set(&packed(SECOND).unwrap(), 1, r"C:\file");
            assert_eq!(get(1, out.as_mut_ptr()), ERROR_INVALID_PARAMETER);
            let mut seen = Vec::new();
            for index in [0, 1] {
                assert_eq!(get(index, out.as_mut_ptr()), ERROR_SUCCESS);
                seen.push(read_ansi_z(out.as_ptr(), 39));
            }
            seen.sort();
            assert_eq!(seen, [FIRST, SECOND]);
            assert_eq!(get(2, out.as_mut_ptr()), ERROR_NO_MORE_ITEMS);
            clients.set("malformed", 1, "invalid");
            assert_eq!(get(0, out.as_mut_ptr()), ERROR_BAD_CONFIGURATION);
        }
    }

    #[test]
    fn installed_components_enumerate_machine_and_user_instances_without_file_probes() {
        let sid = user_sid().unwrap();
        let user_product = packed(FIRST).unwrap();
        let mut guid = [0u8; 39];
        let mut owner = [0u8; 96];
        let mut ctx = 0u32;
        unsafe {
            let _machine = Fixture::new(HKLM, component_path(LOCAL_SYSTEM));
            let _user = Fixture::with_value(component_path(&sid), &user_product, "unused");
            assert_eq!(MsiEnumComponentsA(0, null_mut()), ERROR_INVALID_PARAMETER);
            let mut seen = Vec::new();
            for index in 0..=u32::MAX {
                let mut n = owner.len() as u32;
                let rc = MsiEnumComponentsExA(
                    b"S-1-1-0\0".as_ptr(),
                    7,
                    index,
                    guid.as_mut_ptr(),
                    &mut ctx,
                    owner.as_mut_ptr(),
                    &mut n,
                );
                if rc == ERROR_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(rc, ERROR_SUCCESS);
                if read_ansi_z(guid.as_ptr(), 39) == COMPONENT {
                    let user = read_ansi_z(owner.as_ptr(), owner.len());
                    assert_eq!(user.len(), n as usize);
                    seen.push((ctx, user));
                }
            }
            assert_eq!(seen, [(2, sid.clone()), (4, String::new())]);
            assert_eq!(
                component_codes(None)
                    .unwrap()
                    .iter()
                    .filter(|code| code.as_str() == COMPONENT)
                    .count(),
                1
            );

            let _managed = Fixture::new(
                HKLM,
                Context::Managed.key(&sid, "Products", &user_product).1,
            );
            let mut found = false;
            for index in 0..=u32::MAX {
                let mut out = [0u16; 39];
                let rc = MsiEnumComponentsExW(
                    null(),
                    1,
                    index,
                    out.as_mut_ptr(),
                    &mut ctx,
                    null_mut(),
                    null_mut(),
                );
                if rc == ERROR_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(rc, ERROR_SUCCESS);
                assert_eq!(ctx, 1);
                found |= read_wide_z(out.as_ptr(), 39) == COMPONENT;
            }
            assert!(found);
            assert_eq!(
                MsiEnumComponentsExA(
                    b"S-1-5-18\0".as_ptr(),
                    7,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
        }
    }
}
