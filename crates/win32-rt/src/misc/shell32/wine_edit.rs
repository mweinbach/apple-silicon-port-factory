//! SHELL32 #747. The public contract is documented in Microsoft Learn
//! (SHLimitInputEdit, IItemNameLimits::GetValidCharacters and GetMaxLength).
//! The ABI follows Wine 12.0-rc2 include/shlobj.h and include/shobjidl.idl.
//! Wine's dlls/shell32/shlfolder.c implementation is a stub. The desktop
//! tests here adapt dlls/shell32/tests/shlfolder.c, Copyright 2004 Vitaliy
//! Margolen. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{accessible, checked_units};
use crate::com::{com_call_qi, com_call_slot_raw, guid, ComPtr, Guid};
use crate::misc::ole32::CoTaskMemFree;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use crate::user32::{controls, message::SendMessageW, window, wm};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

const IID_ITEM_NAME_LIMITS: Guid = guid("1df0d7f1-b267-4d28-8b10-12e23202a5c4");

struct NameLimits {
    allowed: Option<Vec<u16>>,
    denied: Option<Vec<u16>>,
    maximum: usize,
}

unsafe fn readable_interface(interface: *mut c_void, slots: usize) -> bool {
    let table = interface.cast::<*const usize>();
    accessible(table, 1, false) && accessible(table.read_unaligned(), slots, false)
}

// The SDK requires ownership of each successful GetValidCharacters output
// to pass to the caller. Bound reads by the actual CoTaskMem allocation.
unsafe fn characters(ptr: LPWSTR) -> Result<Option<Vec<u16>>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = crate::heap::size(ptr.cast()).ok_or(E_INVALIDARG)?;
    let limit = (bytes / 2).min(DEFAULT_MAX_STR_LEN);
    let chars = checked_units(ptr, limit);
    CoTaskMemFree(ptr.cast());
    let chars = chars.map_err(|_| E_INVALIDARG)?;
    if chars.len() >= limit {
        Err(E_INVALIDARG)
    } else {
        Ok(Some(chars))
    }
}

unsafe fn limits(folder: *mut c_void, name: LPCWSTR) -> Result<NameLimits, HRESULT> {
    if !readable_interface(folder, 3) {
        return Err(E_INVALIDARG);
    }
    let mut raw = null_mut();
    let hr = com_call_qi(folder, &IID_ITEM_NAME_LIMITS, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if !readable_interface(raw, 3) {
        return Err(E_NOINTERFACE);
    }
    let iface = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    if !readable_interface(iface.as_ptr(), 5) {
        return Err(E_NOINTERFACE);
    }
    let mut valid: LPWSTR = null_mut();
    let mut invalid: LPWSTR = null_mut();
    let hr = com_call_slot_raw(
        iface.as_ptr(),
        3,
        &[
            (&mut valid as *mut LPWSTR) as u64,
            (&mut invalid as *mut LPWSTR) as u64,
        ],
    )
    .ok_or(E_NOINTERFACE)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    // A namespace may specify either set, never both. Dispose of both
    // distinct buffers even when a provider violates this requirement.
    let allowed = characters(valid);
    if valid == invalid && !valid.is_null() {
        return Err(E_INVALIDARG);
    }
    let denied = characters(invalid);
    let (allowed, denied) = (allowed?, denied?);
    if allowed.is_some() && denied.is_some() {
        return Err(E_INVALIDARG);
    }
    let mut maximum = 0i32;
    let hr = com_call_slot_raw(
        iface.as_ptr(),
        4,
        &[name as u64, (&mut maximum as *mut i32) as u64],
    )
    .ok_or(E_NOINTERFACE)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    // A zero EM_LIMITTEXT restores USER32's default and cannot express
    // a maximum of zero characters.
    if maximum <= 0 {
        return Err(E_INVALIDARG);
    }
    Ok(NameLimits {
        allowed,
        denied,
        maximum: maximum as usize,
    })
}

pub unsafe extern "win64" fn SHLimitInputEdit(edit: HWND, folder: *mut c_void) -> HRESULT {
    let hwnd = edit as usize;
    let Some(control) = window::get(hwnd) else {
        return E_FAIL;
    };
    if !control.class.name.eq_ignore_ascii_case("Edit") || control.tid != crate::teb::thread_id() {
        return E_FAIL;
    }
    let Some(mut current) = window::internal_text(hwnd) else {
        return E_FAIL;
    };
    current.push(0);
    // No window locks are held across QueryInterface, the two provider
    // methods, or Release. Each callback can pump messages or destroy HWNDs.
    let rules = match limits(folder, current.as_ptr()) {
        Ok(rules) => rules,
        Err(hr) => return hr,
    };
    let live = || window::get(hwnd).is_some_and(|w| Arc::ptr_eq(&w, &control));
    if !live() {
        return E_FAIL;
    }
    let previous = SendMessageW(edit, wm::EM_GETLIMITTEXT, 0, 0);
    if !live() {
        return E_FAIL;
    }
    SendMessageW(edit, wm::EM_LIMITTEXT, rules.maximum, 0);
    // Each message can re-enter a guest subclass. Keep the old filter
    // intact if the subclass rejects the limit or replaces the HWND.
    let applied =
        live() && SendMessageW(edit, wm::EM_GETLIMITTEXT, 0, 0) == rules.maximum as isize && live();
    // USER32 owns the copied sets for the edit's lifetime, including native
    // input, paste and replacement. A second call replaces both sets.
    if !applied || !controls::set_edit_input_filter(hwnd, rules.allowed, rules.denied) {
        if live() && previous > 0 {
            SendMessageW(edit, wm::EM_LIMITTEXT, previous as usize, 0);
        }
        return E_FAIL;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::strings::{read_wide_units_z, to_wide_z};
    use std::cell::RefCell;
    use std::sync::OnceLock;

    struct HiddenEdit(HWND);

    impl HiddenEdit {
        unsafe fn new() -> Self {
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z("EDIT").as_ptr(),
                to_wide_z("").as_ptr(),
                0,
                0,
                0,
                180,
                24,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            Self(hwnd)
        }

        fn value(&self) -> String {
            String::from_utf16_lossy(&window::internal_text(self.0 as usize).unwrap())
        }
    }

    impl Drop for HiddenEdit {
        fn drop(&mut self) {
            unsafe {
                if window::exists(self.0 as usize) {
                    window::DestroyWindow(self.0);
                }
            }
        }
    }

    #[test]
    fn desktop_limits_apply_to_typing_and_replacement_and_allow_repeated_setup() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let entry: unsafe extern "win64" fn(HWND, *mut c_void) -> HRESULT = SHLimitInputEdit;
            let address = entry as *const ();
            assert_eq!(
                crate::lookup("shell32.dll", "SHLimitInputEdit"),
                Some(address)
            );
            assert_eq!(crate::lookup_ordinal("shell32.dll", 747), Some(address));
            let limit: unsafe extern "win64" fn(HWND, *mut c_void) -> HRESULT =
                std::mem::transmute(crate::lookup_ordinal("shell32.dll", 747).unwrap());
            let mut desktop = null_mut();
            assert_eq!(super::super::SHGetDesktopFolder(&mut desktop), S_OK);
            let folder = ComPtr::from_raw(desktop).unwrap();
            assert_eq!(limit(null_mut(), folder.as_ptr()), E_FAIL);
            let edit = HiddenEdit::new();
            assert_eq!(limit(edit.0, null_mut()), E_INVALIDARG);
            let small = crate::heap::alloc(4, true);
            assert!(!small.is_null());
            assert_eq!(limit(edit.0, small), E_INVALIDARG);
            // Also reject an object whose vtable cannot hold IUnknown.
            let mut short_table = small;
            let object = (&mut short_table as *mut *mut c_void).cast();
            assert_eq!(limit(edit.0, object), E_INVALIDARG);
            assert!(crate::heap::free(small));
            assert_eq!(limit(edit.0, folder.as_ptr()), S_OK);
            assert_eq!(limit(edit.0, folder.as_ptr()), S_OK);
            drop(folder);
            let maximum = SendMessageW(edit.0, wm::EM_GETLIMITTEXT, 0, 0);
            assert!((1..=255).contains(&maximum));
            SendMessageW(edit.0, wm::CHAR, b'A' as usize, 0);
            SendMessageW(edit.0, wm::CHAR, b'/' as usize, 0);
            let mixed = to_wide_z(r#"b:c?d|"#);
            SendMessageW(edit.0, wm::EM_REPLACESEL, 1, mixed.as_ptr() as isize);
            assert_eq!(edit.value(), "Abcd");
            SendMessageW(edit.0, wm::EM_SETSEL, 0, -1);
            let invalid = to_wide_z(r#"\/:*?"<>|"#);
            SendMessageW(edit.0, wm::EM_REPLACESEL, 1, invalid.as_ptr() as isize);
            assert_eq!(edit.value(), "Abcd");
            let long = to_wide_z(&"x".repeat(maximum as usize + 1));
            SendMessageW(edit.0, wm::EM_REPLACESEL, 1, long.as_ptr() as isize);
            assert_eq!(edit.value().len(), maximum as usize);
        })
        .join()
        .unwrap();
    }

    struct Provider {
        maximum: i32,
        observed: RefCell<Vec<u16>>,
        destroy: HWND,
    }
    type Object = ComObj<Provider>;

    unsafe extern "win64" fn query(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ITEM_NAME_LIMITS])
    }

    unsafe extern "win64" fn valid(
        _this: *mut Object,
        allowed: *mut LPWSTR,
        denied: *mut LPWSTR,
    ) -> HRESULT {
        allowed.write_unaligned(super::super::alloc_cotask_wide("0123456789"));
        denied.write_unaligned(null_mut());
        S_OK
    }

    unsafe extern "win64" fn maximum(this: *mut Object, name: LPCWSTR, out: *mut i32) -> HRESULT {
        let state = Object::inner(this);
        state.observed.replace(read_wide_units_z(name, 64));
        if !state.destroy.is_null() {
            window::DestroyWindow(state.destroy);
        }
        if state.maximum < 0 {
            return E_NOTIMPL;
        }
        out.write_unaligned(state.maximum);
        S_OK
    }

    fn provider(limit: i32, destroy: HWND) -> *mut Object {
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let vtable = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<Provider> as *const () as usize,
                com_release::<Provider> as *const () as usize,
                valid as *const () as usize,
                maximum as *const () as usize,
            ]
        });
        Object::new(
            vtable,
            Provider {
                maximum: limit,
                observed: RefCell::new(Vec::new()),
                destroy,
            },
        )
    }

    #[test]
    fn namespace_filter_copies_its_allowlist_and_releases_interfaces_before_returning() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let edit = HiddenEdit::new();
            window::SetWindowTextW(edit.0, to_wide_z("abc").as_ptr());
            let object = provider(4, null_mut());
            assert_eq!(SHLimitInputEdit(edit.0, object.cast()), S_OK);
            assert_eq!(Object::ref_count(object), 1);
            assert_eq!(*Object::inner(object).observed.borrow(), [97, 98, 99]);
            assert_eq!(Object::release(object), 0);
            assert_eq!(edit.value(), "abc");
            assert_eq!(SendMessageW(edit.0, wm::EM_GETLIMITTEXT, 0, 0), 4);
            for (value, error) in [(-1, E_NOTIMPL), (0, E_INVALIDARG)] {
                let broken = provider(value, null_mut());
                assert_eq!(SHLimitInputEdit(edit.0, broken.cast()), error);
                assert_eq!(Object::release(broken), 0);
                assert_eq!(SendMessageW(edit.0, wm::EM_GETLIMITTEXT, 0, 0), 4);
            }
            SendMessageW(edit.0, wm::EM_SETSEL, 0, -1);
            let mixed = to_wide_z("a1b2c3456");
            SendMessageW(edit.0, wm::EM_REPLACESEL, 1, mixed.as_ptr() as isize);
            assert_eq!(edit.value(), "1234");
            let reentrant = provider(11, edit.0);
            assert_eq!(SHLimitInputEdit(edit.0, reentrant.cast()), E_FAIL);
            assert_eq!(Object::release(reentrant), 0);
            assert!(!window::exists(edit.0 as usize));
        })
        .join()
        .unwrap();
    }
}
