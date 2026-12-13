//! Property sheet extension arrays, adapted from Wine 12.0-rc2
//! dlls/shell32/shellord.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegOpenKeyW};
use crate::com::{com_call_slot, guid, ComPtr, Guid};
use crate::handles::HandleTable;
use crate::kernel32::memory::IsBadStringPtrW;
use crate::misc::{ole32, shcore};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, LPVOID, TRUE};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

// Wine include/shobjidl.idl. Both interfaces inherit directly from IUnknown.
const PROP_SHEET_EXT: Guid = guid("000214e9-0000-0000-c000-000000000046");
const SHELL_EXT_INIT: Guid = guid("000214e8-0000-0000-c000-000000000046");
const CLSCTX_INPROC_SERVER: u32 = 1;
const KEY_ENUMERATE_SUB_KEYS: u32 = 8;

// HPSXA is an opaque handle. Snapshot the Arc instead of AddRef'ing guest
// objects under the table lock. Reentrant destruction revokes the handle
// immediately and defers the final Release until pending calls return.
static ARRAYS: HandleTable<Arc<Vec<ComPtr>>> = HandleTable::new(0x5053_5801, 2);

struct HandlerKey(HANDLE);

impl Drop for HandlerKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

unsafe fn handlers(root: HANDLE, sub: LPCWSTR) -> Option<HandlerKey> {
    if !sub.is_null() && IsBadStringPtrW(sub, usize::MAX) != FALSE {
        return None;
    }
    let mut base = null_mut();
    if RegOpenKeyW(root, sub, &mut base) != err::ERROR_SUCCESS {
        return None;
    }
    // RegOpenKeyW may return the caller's original handle for an empty path.
    let _opened = (base != root).then(|| HandlerKey(base));
    let path = crate::strings::to_wide_z(r"shellex\PropertySheetHandlers");
    let mut key = null_mut();
    let rc = RegOpenKeyExW(base, path.as_ptr(), 0, KEY_ENUMERATE_SUB_KEYS, &mut key);
    (rc == err::ERROR_SUCCESS).then(|| HandlerKey(key))
}

unsafe fn handler_class(key: HANDLE, name: LPCWSTR) -> Option<Guid> {
    let mut clsid = Guid::ZERO;
    let out = (&mut clsid as *mut Guid).cast();
    if ole32::CLSIDFromString(name, out) >= 0 {
        return Some(clsid);
    }
    // A friendly key name can carry the CLSID in its default string value.
    let mut value = [0u16; 39];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    let mut ty = 0;
    if shcore::SHGetValueW(
        key,
        name,
        null(),
        &mut ty,
        value.as_mut_ptr().cast(),
        &mut bytes,
    ) != err::ERROR_SUCCESS
        || !matches!(ty, 1 | 2)
        || bytes % 2 != 0
    {
        return None;
    }
    value[38] = 0;
    (ole32::CLSIDFromString(value.as_ptr(), out) >= 0).then_some(clsid)
}

unsafe fn activate(clsid: &Guid, root: HANDLE, data: LPVOID) -> Option<ComPtr> {
    let mut raw = null_mut();
    if ole32::CoCreateInstance(
        (clsid as *const Guid).cast(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        (&PROP_SHEET_EXT as *const Guid).cast(),
        &mut raw,
    ) < 0
    {
        return None;
    }
    let pages = ComPtr::from_raw(raw)?;
    let init = pages.query_interface(&SHELL_EXT_INIT).ok()?;
    // Initialize receives the original class key and borrowed IDataObject.
    // Only the page interface is retained after a successful Initialize.
    if com_call_slot(init.as_ptr(), 3, 0, data as u64, root as u64) < 0 {
        return None;
    }
    Some(pages)
}

pub unsafe extern "win64" fn SHCreatePropSheetExtArray(
    root: HANDLE,
    sub: LPCWSTR,
    maximum: u32,
) -> HANDLE {
    SHCreatePropSheetExtArrayEx(root, sub, maximum, null_mut())
}

pub(super) unsafe extern "win64" fn SHCreatePropSheetExtArrayEx(
    root: HANDLE,
    sub: LPCWSTR,
    maximum: u32,
    data: LPVOID,
) -> HANDLE {
    if maximum == 0 {
        return null_mut();
    }
    let Some(key) = handlers(root, sub) else {
        return null_mut();
    };
    let mut pages = Vec::new();
    for index in 0..u32::MAX {
        let mut name = [0u16; 64];
        let mut capacity = name.len() as u32;
        match RegEnumKeyExW(
            key.0,
            index,
            name.as_mut_ptr(),
            &mut capacity,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) {
            err::ERROR_SUCCESS => (),
            err::ERROR_MORE_DATA => continue,
            err::ERROR_NO_MORE_ITEMS => break,
            _ => return null_mut(),
        }
        let Some(id) = handler_class(key.0, name.as_ptr()) else {
            continue;
        };
        let Some(extension) = activate(&id, root, data) else {
            continue;
        };
        // Grow only for handlers that loaded and initialized successfully.
        if pages.try_reserve(1).is_err() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return null_mut();
        }
        pages.push(extension);
        if pages.len() == maximum as usize {
            break;
        }
    }
    ARRAYS.insert(Arc::new(pages)) as HANDLE
}

pub unsafe extern "win64" fn SHDestroyPropSheetExtArray(array: HANDLE) {
    drop(ARRAYS.remove(array as usize));
}

// The extension receives a native callback and a token that is valid only
// for the duration of its AddPages or ReplacePage method. A retained token
// cannot be dereferenced as an expired stack pointer or used by a later call.
struct PageCall {
    callback: usize,
    parameter: isize,
    replace: bool,
    claimed: AtomicBool,
    accepted: AtomicU32,
}
static CALLS: HandleTable<Arc<PageCall>> = HandleTable::new(0x5053_5802, 2);

unsafe extern "win64" fn relay(page: HANDLE, token: isize) -> BOOL {
    let Some(call) = CALLS.get_cloned(token as usize) else {
        return FALSE;
    };
    if call.replace && call.claimed.swap(true, Ordering::AcqRel) {
        return FALSE;
    }
    let accepted = crate::call_guest8(
        call.callback,
        page as u64,
        call.parameter as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if accepted != FALSE {
        call.accepted.fetch_add(1, Ordering::Relaxed);
        TRUE
    } else {
        // ReplacePage may propose another page after a rejection.
        call.claimed.store(false, Ordering::Release);
        FALSE
    }
}

unsafe fn collect_pages(
    array: HANDLE,
    replace: Option<u32>,
    callback: usize,
    parameter: isize,
) -> u32 {
    if callback == 0 {
        return 0;
    }
    let Some(pages) = ARRAYS.get_cloned(array as usize) else {
        return 0;
    };
    let proc = relay as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    crate::debug_assert_guest_callable(proc, "shell32 property sheet callback");
    let mut total = 0u32;
    for extension in pages.iter() {
        let call = Arc::new(PageCall {
            callback,
            parameter,
            replace: replace.is_some(),
            claimed: AtomicBool::new(false),
            accepted: AtomicU32::new(0),
        });
        let token = CALLS.insert(call.clone());
        match replace {
            Some(id) => com_call_slot(
                extension.as_ptr(),
                4,
                u64::from(id),
                proc as u64,
                token as u64,
            ),
            None => com_call_slot(extension.as_ptr(), 3, proc as u64, token as u64, 0),
        };
        drop(CALLS.remove(token));
        // The count comes from the page callback. A handler can propose
        // several pages or return an HRESULT encoding its page preference.
        total = total.saturating_add(call.accepted.load(Ordering::Acquire));
    }
    total
}

pub unsafe extern "win64" fn SHAddFromPropSheetExtArray(
    array: HANDLE,
    callback: usize,
    parameter: isize,
) -> u32 {
    collect_pages(array, None, callback, parameter)
}

pub unsafe extern "win64" fn SHReplaceFromPropSheetExtArray(
    array: HANDLE,
    page_id: u32,
    callback: usize,
    parameter: isize,
) -> u32 {
    collect_pages(array, Some(page_id), callback, parameter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW};
    use crate::com::{self, ComObj};
    use crate::strings::to_wide_z;
    use crate::types::{E_FAIL, E_NOINTERFACE, HRESULT, S_OK};
    use std::sync::{Mutex, OnceLock};

    #[test]
    fn public_and_private_property_sheet_entries_use_win64_pointer_widths() {
        let add: unsafe extern "win64" fn(HANDLE, usize, isize) -> u32 = SHAddFromPropSheetExtArray;
        let create: unsafe extern "win64" fn(HANDLE, LPCWSTR, u32) -> HANDLE =
            SHCreatePropSheetExtArray;
        let destroy: unsafe extern "win64" fn(HANDLE) = SHDestroyPropSheetExtArray;
        let replace: unsafe extern "win64" fn(HANDLE, u32, usize, isize) -> u32 =
            SHReplaceFromPropSheetExtArray;
        let extended: unsafe extern "win64" fn(HANDLE, LPCWSTR, u32, LPVOID) -> HANDLE =
            SHCreatePropSheetExtArrayEx;
        for (ordinal, name, entry) in [
            (167, "SHAddFromPropSheetExtArray", add as *const ()),
            (168, "SHCreatePropSheetExtArray", create as *const ()),
            (169, "SHDestroyPropSheetExtArray", destroy as *const ()),
            (170, "SHReplaceFromPropSheetExtArray", replace as *const ()),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(entry));
            assert_eq!(crate::lookup_ordinal("shell32.dll", ordinal), Some(entry));
        }
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 194),
            Some(extended as *const ())
        );
        assert!(crate::lookup("shell32.dll", "SHCreatePropSheetExtArrayEx").is_none());
    }

    #[derive(Default)]
    struct Events {
        created: AtomicU32,
        released: AtomicU32,
        no_init: AtomicBool,
        fail_next: AtomicBool,
        initialized: Mutex<Vec<(usize, usize, usize)>>,
        offered: Mutex<Vec<(Option<u32>, [BOOL; 3])>>,
        retained: Mutex<(usize, isize)>,
    }

    type Factory = *mut ComObj<Arc<Events>>;
    type Pages = *mut ComObj<Extension>;

    #[repr(C)]
    struct Extension {
        init_table: *const usize,
        events: Arc<Events>,
    }
    impl Drop for Extension {
        fn drop(&mut self) {
            self.events.released.fetch_add(1, Ordering::Relaxed);
        }
    }

    unsafe extern "win64" fn pages_qi(this: Pages, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        if iid.read_unaligned() == SHELL_EXT_INIT {
            if ComObj::inner(this).events.no_init.load(Ordering::Relaxed) {
                out.write_unaligned(null_mut());
                return E_NOINTERFACE;
            }
            ComObj::add_ref(this);
            out.write_unaligned(std::ptr::addr_of_mut!((*this).inner.init_table).cast());
            S_OK
        } else {
            com::qi_helper(this, iid, out, &[PROP_SHEET_EXT])
        }
    }

    unsafe fn owner(init: LPVOID) -> Pages {
        init.cast::<u8>()
            .sub(std::mem::offset_of!(ComObj<Extension>, inner))
            .cast()
    }
    unsafe extern "win64" fn init_qi(this: LPVOID, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        pages_qi(owner(this), iid, out)
    }
    unsafe extern "win64" fn init_addref(this: LPVOID) -> u32 {
        ComObj::add_ref(owner(this))
    }
    unsafe extern "win64" fn init_release(this: LPVOID) -> u32 {
        ComObj::release(owner(this))
    }
    unsafe extern "win64" fn initialize(
        this: LPVOID,
        folder: LPVOID,
        data: LPVOID,
        root: HANDLE,
    ) -> HRESULT {
        let events = &ComObj::inner(owner(this)).events;
        events
            .initialized
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((folder as usize, data as usize, root as usize));
        if events.fail_next.swap(false, Ordering::Relaxed) {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe fn offer(this: Pages, id: Option<u32>, callback: usize, token: isize) -> HRESULT {
        let events = &ComObj::inner(this).events;
        *events.retained.lock().unwrap_or_else(|e| e.into_inner()) = (callback, token);
        let responses = [1, 2, 3].map(|number| {
            crate::call_guest8(
                callback,
                0x1234_5678_0000 + number,
                token as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL
        });
        events
            .offered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, responses));
        S_OK
    }
    unsafe extern "win64" fn add_pages(this: Pages, callback: usize, token: isize) -> HRESULT {
        offer(this, None, callback, token)
    }
    unsafe extern "win64" fn replace_page(
        this: Pages,
        page: u32,
        callback: usize,
        token: isize,
    ) -> HRESULT {
        offer(this, Some(page), callback, token)
    }
    unsafe extern "win64" fn factory_qi(
        this: Factory,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        com::qi_helper(this, iid, out, &[com::IID_IClassFactory])
    }
    unsafe extern "win64" fn create(
        this: Factory,
        outer: LPVOID,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if !outer.is_null() || iid.read_unaligned() != PROP_SHEET_EXT {
            return E_NOINTERFACE;
        }
        static PAGES: OnceLock<[usize; 5]> = OnceLock::new();
        static INIT: OnceLock<[usize; 4]> = OnceLock::new();
        let table = com::register_vtable_once(&PAGES, || {
            [
                pages_qi as *const () as usize,
                com::com_add_ref::<Extension> as *const () as usize,
                com::com_release::<Extension> as *const () as usize,
                add_pages as *const () as usize,
                replace_page as *const () as usize,
            ]
        });
        let init_table = com::register_vtable_once(&INIT, || {
            [
                init_qi as *const () as usize,
                init_addref as *const () as usize,
                init_release as *const () as usize,
                initialize as *const () as usize,
            ]
        });
        let events = ComObj::inner(this).clone();
        events.created.fetch_add(1, Ordering::Relaxed);
        out.write_unaligned(ComObj::new(table, Extension { init_table, events }).cast());
        S_OK
    }

    const USER_HIVE: HANDLE = 0x8000_0001usize as HANDLE;
    struct Registration {
        key: HANDLE,
        name: Vec<u16>,
        events: Arc<Events>,
        cookie: u32,
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            unsafe {
                if self.cookie != 0 {
                    ole32::CoRevokeClassObject(self.cookie);
                }
                RegCloseKey(self.key);
                RegDeleteTreeW(USER_HIVE, self.name.as_ptr());
            }
        }
    }
    impl Registration {
        unsafe fn new() -> Self {
            let suffix = crate::misc::guid_string(crate::misc::new_guid().as_ptr());
            let name = to_wide_z(&format!("PSXA-{suffix}"));
            let mut key = null_mut();
            let mut disposition = 0;
            assert_eq!(
                RegCreateKeyExW(
                    USER_HIVE,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut key,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            Self {
                key,
                name,
                cookie: 0,
                events: Arc::new(Events::default()),
            }
        }
        unsafe fn subkey(&self, name: &str) -> HandlerKey {
            let mut handle = null_mut();
            assert_eq!(
                RegCreateKeyW(self.key, to_wide_z(name).as_ptr(), &mut handle),
                0
            );
            HandlerKey(handle)
        }
        unsafe fn register(&mut self) {
            static FACTORY: OnceLock<[usize; 5]> = OnceLock::new();
            let table = com::register_vtable_once(&FACTORY, || {
                [
                    factory_qi as *const () as usize,
                    com::com_add_ref::<Arc<Events>> as *const () as usize,
                    com::com_release::<Arc<Events>> as *const () as usize,
                    create as *const () as usize,
                    0,
                ]
            });
            let factory = ComObj::new(table, self.events.clone());
            let clsid = crate::misc::new_guid();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid.as_ptr(),
                    factory.cast(),
                    1,
                    1,
                    &mut self.cookie
                ),
                S_OK
            );
            assert_eq!(ComObj::release(factory), 1);
            let text = crate::misc::guid_string(clsid.as_ptr());
            let value = to_wide_z(&text);
            let base = r"kind\shellex\PropertySheetHandlers";
            self.subkey(&format!(r"{base}\{text}"));
            self.subkey(&format!(r"{base}\bad"));
            // A valid friendly registration and one too long for Wine's
            // 64-character key-name buffer. Only the first is eligible.
            for name in [String::from("alias"), "x".repeat(64)] {
                let key = self.subkey(&format!(r"{base}\{name}"));
                assert_eq!(
                    RegSetValueExW(
                        key.0,
                        null(),
                        0,
                        1,
                        value.as_ptr().cast(),
                        (value.len() * 2) as u32
                    ),
                    0
                );
            }
        }
    }

    #[derive(Default)]
    struct Recipient {
        pages: Vec<usize>,
        destroy: HANDLE,
    }
    unsafe extern "win64" fn receive(page: HANDLE, parameter: isize) -> BOOL {
        let user = &mut *(parameter as *mut Recipient);
        user.pages.push(page as usize);
        let destroy = std::mem::replace(&mut user.destroy, null_mut());
        if !destroy.is_null() {
            SHDestroyPropSheetExtArray(destroy);
        }
        ((page as usize & 0xf) != 1) as BOOL
    }
    fn recipient_callback() -> usize {
        let callback = receive as *const () as usize;
        com::register_vtable_ptrs(&[callback]);
        callback
    }

    #[test]
    fn missing_keys_fail_but_empty_handler_keys_are_valid_and_keep_the_borrowed_root() {
        unsafe {
            let registration = Registration::new();
            let root = registration.key;
            assert!(SHCreatePropSheetExtArray(root, null(), 1).is_null());
            registration.subkey(r"shellex\PropertySheetHandlers");
            assert!(SHCreatePropSheetExtArray(root, null(), 0).is_null());
            for path in [null(), [0u16].as_ptr()] {
                let array = SHCreatePropSheetExtArray(root, path, 1);
                assert!(!array.is_null());
                assert_eq!(
                    SHAddFromPropSheetExtArray(array, recipient_callback(), 0),
                    0
                );
                SHDestroyPropSheetExtArray(array);
                SHDestroyPropSheetExtArray(array);
            }
            assert_eq!(SHAddFromPropSheetExtArray(null_mut(), 0, 0), 0);
            assert_eq!(SHReplaceFromPropSheetExtArray(null_mut(), 1, 0, 0), 0);
        }
    }

    #[test]
    fn class_factory_discovers_both_key_forms_and_counts_only_accepted_pages() {
        unsafe {
            let mut registration = Registration::new();
            registration.register();
            let root = registration.key;
            let events = &registration.events;
            let path = to_wide_z("kind");
            let array = SHCreatePropSheetExtArray(root, path.as_ptr(), 8);
            assert!(!array.is_null());
            assert_eq!(events.created.load(Ordering::Relaxed), 2);
            assert_eq!(
                *events.initialized.lock().unwrap(),
                [(0, 0, root as usize); 2]
            );
            assert_eq!(events.released.load(Ordering::Relaxed), 0);
            let mut recipient = Recipient::default();
            let parameter = &mut recipient as *mut Recipient as isize;
            let callback = recipient_callback();
            assert_eq!(SHAddFromPropSheetExtArray(array, 0, parameter), 0);
            assert_eq!(SHAddFromPropSheetExtArray(array, callback, parameter), 4);
            assert_eq!(
                recipient.pages,
                [0x1234_5678_0001, 0x1234_5678_0002, 0x1234_5678_0003].repeat(2)
            );
            let (late, token) = *events.retained.lock().unwrap();
            assert_eq!(
                crate::call_guest8(late, 2, token as u64, 0, 0, 0, 0, 0, 0) as BOOL,
                FALSE
            );
            recipient.pages.clear();
            assert_eq!(
                SHReplaceFromPropSheetExtArray(array, 0xfedc_ba98, callback, parameter),
                2
            );
            assert_eq!(
                recipient.pages,
                [0x1234_5678_0001, 0x1234_5678_0002].repeat(2)
            );
            let add = (None, [FALSE, TRUE, TRUE]);
            let replace = (Some(0xfedc_ba98), [FALSE, TRUE, FALSE]);
            assert_eq!(
                *events.offered.lock().unwrap(),
                [add, add, replace, replace]
            );
            SHDestroyPropSheetExtArray(array);
            assert_eq!(events.released.load(Ordering::Relaxed), 2);
            assert_eq!(SHAddFromPropSheetExtArray(array, callback, parameter), 0);
        }
    }

    #[test]
    fn failed_initializers_do_not_consume_capacity_and_nested_destroy_releases_after_callbacks() {
        unsafe {
            let mut registration = Registration::new();
            registration.register();
            let root = registration.key;
            let events = &registration.events;
            let path = to_wide_z("kind");
            events.no_init.store(true, Ordering::Relaxed);
            let empty = SHCreatePropSheetExtArray(root, path.as_ptr(), 1);
            assert!(!empty.is_null());
            assert_eq!(events.created.load(Ordering::Relaxed), 2);
            assert_eq!(events.released.load(Ordering::Relaxed), 2);
            assert!(events.initialized.lock().unwrap().is_empty());
            SHDestroyPropSheetExtArray(empty);
            events.no_init.store(false, Ordering::Relaxed);
            events.fail_next.store(true, Ordering::Relaxed);
            let mut marker = 0usize;
            let data = (&mut marker as *mut usize).cast();
            let array = SHCreatePropSheetExtArrayEx(root, path.as_ptr(), 1, data);
            assert!(!array.is_null());
            assert_eq!(events.created.load(Ordering::Relaxed), 4);
            assert_eq!(
                *events.initialized.lock().unwrap(),
                [(0, data as usize, root as usize); 2]
            );
            assert_eq!(events.released.load(Ordering::Relaxed), 3);
            let mut recipient = Recipient {
                pages: vec![],
                destroy: array,
            };
            let callback = recipient_callback();
            let parameter = &mut recipient as *mut Recipient as isize;
            assert_eq!(SHAddFromPropSheetExtArray(array, callback, parameter), 2);
            assert!(recipient.destroy.is_null());
            assert_eq!(recipient.pages.len(), 3);
            assert_eq!(events.released.load(Ordering::Relaxed), 4);
            assert_eq!(SHAddFromPropSheetExtArray(array, callback, parameter), 0);
        }
    }
}
