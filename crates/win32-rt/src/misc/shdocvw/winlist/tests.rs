use super::*;
use std::ptr::null;

const ITEM: [u8; 6] = [4, 0, 0x24, 0x42, 0, 0];
const COOKIE: i32 = 0x8bee_0b1au32 as i32;

unsafe fn is_location(variant: *const u8) -> bool {
    if variant.is_null() || variant.cast::<u16>().read_unaligned() != 0x2011 {
        return false;
    }
    let data = variant.add(8).cast::<*mut u8>().read_unaligned();
    let mut bound = 0;
    if oleaut32::SafeArrayGetUBound(data, 1, &mut bound) != S_OK || bound != 5 {
        return false;
    }
    for (index, expected) in ITEM.iter().enumerate() {
        let mut byte = 0u8;
        if oleaut32::SafeArrayGetElement(data, &(index as i32), addr_of_mut!(byte).cast()) != S_OK
            || byte != *expected
        {
            return false;
        }
    }
    true
}

type List = ComObj<AtomicU32>;
type Factory = ComObj<ComPtr>;

unsafe extern "win64" fn query_list(
    this: *mut List,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_SHELL_WINDOWS, ieframe::IID_IWebBrowserApp],
    )
}

unsafe extern "win64" fn query_class(
    this: *mut Factory,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IClassFactory])
}

unsafe extern "win64" fn make_list(
    this: *mut Factory,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null()
        || read_guid(iid) != Some(IID_SHELL_WINDOWS)
        || !get_shell_windows(TRUE).is_null()
    {
        return E_INVALIDARG;
    }
    out.write_unaligned(Factory::inner(this).clone().into_raw());
    S_OK
}

unsafe extern "win64" fn pending(
    this: *mut List,
    thread: u32,
    location: *const u8,
    root: *const u16,
    kind: i32,
    cookie: *mut i32,
) -> HRESULT {
    if thread != 0xbbee || !is_location(location) || root.read_unaligned() != 0 || kind != 0 {
        return E_FAIL;
    }
    List::inner(this).store(1, Ordering::Release);
    cookie.write_unaligned(COOKIE);
    S_OK
}

unsafe extern "win64" fn navigate(this: *mut List, cookie: i32, location: *const u8) -> HRESULT {
    if !is_location(location) || cookie != COOKIE || List::inner(this).load(Ordering::Acquire) != 1
    {
        return E_INVALIDARG;
    }
    List::inner(this).store(2, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn find(
    this: *mut List,
    location: *const u8,
    root: *const u16,
    kind: i32,
    window: *mut i32,
    flags: i32,
    dispatch: *mut *mut c_void,
) -> HRESULT {
    if !is_location(location) || root.read_unaligned() != 0 || kind != 0 || flags != 1 {
        return E_FAIL;
    }
    if List::inner(this).load(Ordering::Acquire) != 2 {
        return S_FALSE;
    }
    window.write_unaligned(0x43);
    List::add_ref(this);
    dispatch.write_unaligned(this.cast());
    S_OK
}

unsafe extern "win64" fn remove(this: *mut List, cookie: i32) -> HRESULT {
    if cookie != COOKIE {
        return S_FALSE;
    }
    terminate(); // The slot caller must retain a reference across this call.
    List::inner(this).store(0, Ordering::Release);
    S_OK
}

#[test]
fn winlist_dispatches_only_to_a_live_registered_shell_windows_factory() {
    static WIN: OnceLock<[usize; 18]> = OnceLock::new();
    static CLASS: OnceLock<[usize; 5]> = OnceLock::new();
    let vtbl = register_vtable_once(&WIN, || {
        let mut slots = [0usize; 18];
        slots[0] = query_list as *const () as usize;
        slots[1] = com_add_ref::<AtomicU32> as *const () as usize;
        slots[2] = com_release::<AtomicU32> as *const () as usize;
        slots[11] = pending as *const () as usize;
        slots[12] = remove as *const () as usize;
        slots[13] = navigate as *const () as usize;
        slots[15] = find as *const () as usize;
        slots
    });
    let factory_vtbl = register_vtable_once(&CLASS, || {
        [
            query_class as *const () as usize,
            com_add_ref::<ComPtr> as *const () as usize,
            com_release::<ComPtr> as *const () as usize,
            make_list as *const () as usize,
            0,
        ]
    });
    unsafe {
        terminate();
        assert_eq!(WinList_Init(), 0);
        assert!(get_shell_windows(FALSE).is_null());
        let list = List::new(vtbl, AtomicU32::new(0));
        let class = Factory::new(factory_vtbl, ComPtr::retain(list.cast()).unwrap());
        let mut registration = 0;
        assert_eq!(
            ole32::CoRegisterClassObject(
                SHELL_WINDOWS.to_bytes().as_ptr(),
                class.cast(),
                CLSCTX_LOCAL_SERVER,
                1,
                &mut registration
            ),
            S_OK
        );
        assert!(get_shell_windows(FALSE).is_null());
        assert_eq!(WinList_Init(), 1);
        assert_eq!(ole32::CoRevokeClassObject(registration), S_OK);
        assert_eq!(Factory::release(class), 0);
        let active = get_shell_windows(FALSE);
        assert_eq!(active, list.cast());
        let (mut window, mut browser) = (17, list.cast::<c_void>());
        let mut bytes = [0xab; 6];
        let cookie = bytes.as_mut_ptr().add(1).cast::<i32>();
        let location = ITEM.as_ptr();
        assert_eq!(register_pending(0xbbee, location, 0, cookie), S_OK);
        assert_eq!(
            (bytes[0], cookie.read_unaligned(), bytes[5]),
            (0xab, COOKIE, 0xab)
        );
        assert_eq!(find_folder(location, 0, &mut window, &mut browser), S_FALSE);
        assert_eq!((window, browser), (0, null_mut()));
        assert_eq!(notify_location(active, COOKIE, location), S_OK);
        assert_eq!(find_folder(location, 0, &mut window, &mut browser), S_OK);
        assert_eq!((window, browser), (0x43, list.cast()));
        com_call_release(browser);
        com_call_release(active);
        assert_eq!(revoke(COOKIE + 1), S_FALSE);
        assert_eq!(revoke(COOKIE), S_OK);
        assert!(get_shell_windows(FALSE).is_null());
        assert_eq!(List::inner(list).load(Ordering::Acquire), 0);
        assert_eq!(List::release(list), 0);
        assert_eq!(
            register_pending(0xbbee, location, 0, cookie),
            REGDB_E_CLASSNOTREG
        );
        assert_eq!(cookie.read_unaligned(), COOKIE);
        assert_eq!(register_pending(0, null(), 0, cookie), E_INVALIDARG);
        assert_eq!(register_pending(0, location, 0, null_mut()), E_POINTER);
        assert_eq!(notify_location(null_mut(), COOKIE, location), E_POINTER);
    }
}

#[test]
fn private_window_list_and_pidl_helpers_have_no_named_aliases() {
    for (ordinal, name, address) in [
        (111, "WinList_Terminate", terminate as *const ()),
        (
            177,
            "WinList_NotifyNewLocation",
            notify_location as *const (),
        ),
        (178, "WinList_FindFolderWindow", find_folder as *const ()),
        (
            179,
            "WinList_GetShellWindows",
            get_shell_windows as *const (),
        ),
        (
            180,
            "WinList_RegisterPending",
            register_pending as *const (),
        ),
        (181, "WinList_Revoke", revoke as *const ()),
        (219, "IEILIsEqual", equal as *const ()),
    ] {
        assert_eq!(
            crate::lookup_ordinal("shdocvw.dll", ordinal),
            Some(address),
            "{ordinal}"
        );
        assert_eq!(crate::lookup("shdocvw.dll", name), None);
        assert_eq!(crate::lookup("shdocvw.dll", &format!("#{ordinal}")), None);
    }
    let mut bytes = [0u8; 7];
    bytes[1..].copy_from_slice(&ITEM);
    unsafe {
        assert_eq!(equal(bytes.as_ptr().add(1), ITEM.as_ptr(), 0), TRUE);
        bytes[4] ^= 1;
        assert_eq!(equal(bytes.as_ptr().add(1), ITEM.as_ptr(), 0), FALSE);
        assert_eq!(equal([1, 0].as_ptr(), ITEM.as_ptr(), 1), FALSE);
    }
}
