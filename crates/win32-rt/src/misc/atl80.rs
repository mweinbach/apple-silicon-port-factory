//! ATL 8.0. Adapted from Wine 12.0-rc2 dlls/atl80/atl80.spec,
//! dlls/atl/atl.c and dlls/atl/atl_ax.c, and include/atlbase.h.
//! Copyright 2006 Andrey Turkin, 2012 Stefan Leichter and Jacek Caban
//! for CodeWeavers. LGPL-2.1-or-later.
//! Server registration from dlls/atl80/atl80.c, Copyright 2012 Stefan Leichter.
//! ATL 8–10 share inline pCF and dwRegister fields. ATL 11 replaced them
//! with a pointer to a separate cache, so the COM module entry points differ.

use super::atl::{self, AtlCatMapEntry, AtlObjMapEntry};
use super::ole32::{CoRegisterClassObject, CoRevokeClassObject};
use crate::com::{com_call_qi, ComPtr, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::sync::CriticalSection;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::Mutex;

pub use super::atl::{
    AtlAdvise, AtlAxAttachControl, AtlAxCreateControl, AtlAxCreateControlEx, AtlAxCreateDialogA,
    AtlAxCreateDialogW, AtlAxDialogBoxA, AtlAxDialogBoxW, AtlAxGetControl, AtlAxGetHost,
    AtlComPtrAssign, AtlComQIPtrAssign, AtlCreateTargetDC, AtlDevModeW2A, AtlFreeMarshalStream,
    AtlGetObjectSourceInterface, AtlHiMetricToPixel, AtlInternalQueryInterface,
    AtlMarshalPtrInProc, AtlPixelToHiMetric, AtlRegisterClassCategoriesHelper, AtlSetErrorInfo,
    AtlUnadvise, AtlUnmarshalPtr, AtlWaitWithMessageLoop,
};
// @exports AtlAdvise AtlUnadvise AtlFreeMarshalStream AtlMarshalPtrInProc AtlUnmarshalPtr
// @exports AtlWaitWithMessageLoop AtlSetErrorInfo AtlCreateTargetDC AtlHiMetricToPixel AtlPixelToHiMetric
// @exports AtlDevModeW2A AtlComPtrAssign AtlComQIPtrAssign AtlInternalQueryInterface AtlAxDialogBoxW
// @exports AtlAxDialogBoxA AtlAxCreateDialogW AtlAxCreateDialogA AtlAxCreateControl AtlAxCreateControlEx
// @exports AtlAxAttachControl AtlAxGetControl AtlAxGetHost AtlRegisterClassCategoriesHelper
// @exports AtlGetObjectSourceInterface

pub use super::atl::{
    AtlIPersistPropertyBag_Load, AtlIPersistPropertyBag_Save, AtlIPersistStreamInit_Load,
    AtlIPersistStreamInit_Save,
};
// @exports AtlIPersistStreamInit_Load AtlIPersistStreamInit_Save
// @exports AtlIPersistPropertyBag_Load AtlIPersistPropertyBag_Save

pub use super::atl110::{
    AtlAxCreateControlLic, AtlAxCreateControlLicEx, AtlCallTermFunc, AtlCreateRegistrar,
    AtlLoadTypeLib, AtlModuleAddTermFunc, AtlRegisterTypeLib, AtlUpdateRegistryFromResourceD,
    AtlWinModuleAddCreateWndData, AtlWinModuleExtractCreateWndData, AtlWinModuleInit,
    AtlWinModuleRegisterClassExA, AtlWinModuleRegisterClassExW, AtlWinModuleRegisterWndClassInfoA,
    AtlWinModuleRegisterWndClassInfoW, AtlWinModuleTerm,
};
// @exports AtlUpdateRegistryFromResourceD AtlWinModuleAddCreateWndData AtlWinModuleExtractCreateWndData
// @exports AtlWinModuleRegisterWndClassInfoW AtlWinModuleRegisterWndClassInfoA AtlLoadTypeLib
// @exports AtlModuleAddTermFunc AtlAxCreateControlLic AtlAxCreateControlLicEx AtlCreateRegistrar
// @exports AtlWinModuleRegisterClassExW AtlWinModuleRegisterClassExA AtlCallTermFunc AtlWinModuleInit
// @exports AtlWinModuleTerm AtlRegisterTypeLib

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (10, "AtlAdvise"),
    (11, "AtlUnadvise"),
    (12, "AtlFreeMarshalStream"),
    (13, "AtlMarshalPtrInProc"),
    (14, "AtlUnmarshalPtr"),
    (15, "AtlComModuleGetClassObject"),
    (17, "AtlComModuleRegisterClassObjects"),
    (18, "AtlComModuleRegisterServer"),
    (19, "AtlRegisterTypeLib"),
    (20, "AtlComModuleRevokeClassObjects"),
    (22, "AtlComModuleUnregisterServer"),
    (23, "AtlUpdateRegistryFromResourceD"),
    (24, "AtlWaitWithMessageLoop"),
    (25, "AtlSetErrorInfo"),
    (26, "AtlCreateTargetDC"),
    (27, "AtlHiMetricToPixel"),
    (28, "AtlPixelToHiMetric"),
    (29, "AtlDevModeW2A"),
    (30, "AtlComPtrAssign"),
    (31, "AtlComQIPtrAssign"),
    (32, "AtlInternalQueryInterface"),
    (34, "AtlGetVersion"),
    (35, "AtlAxDialogBoxW"),
    (36, "AtlAxDialogBoxA"),
    (37, "AtlAxCreateDialogW"),
    (38, "AtlAxCreateDialogA"),
    (39, "AtlAxCreateControl"),
    (40, "AtlAxCreateControlEx"),
    (41, "AtlAxAttachControl"),
    (42, "AtlAxWinInit"),
    (43, "AtlWinModuleAddCreateWndData"),
    (44, "AtlWinModuleExtractCreateWndData"),
    (45, "AtlWinModuleRegisterWndClassInfoW"),
    (46, "AtlWinModuleRegisterWndClassInfoA"),
    (47, "AtlAxGetControl"),
    (48, "AtlAxGetHost"),
    (49, "AtlRegisterClassCategoriesHelper"),
    (50, "AtlIPersistStreamInit_Load"),
    (51, "AtlIPersistStreamInit_Save"),
    (52, "AtlIPersistPropertyBag_Load"),
    (53, "AtlIPersistPropertyBag_Save"),
    (54, "AtlGetObjectSourceInterface"),
    (55, "AtlUnRegisterTypeLib"),
    (56, "AtlLoadTypeLib"),
    (58, "AtlModuleAddTermFunc"),
    (59, "AtlAxCreateControlLic"),
    (60, "AtlAxCreateControlLicEx"),
    (61, "AtlCreateRegistrar"),
    (62, "AtlWinModuleRegisterClassExW"),
    (63, "AtlWinModuleRegisterClassExA"),
    (64, "AtlCallTermFunc"),
    (65, "AtlWinModuleInit"),
    (66, "AtlWinModuleTerm"),
];

pub unsafe extern "win64" fn AtlGetVersion(_reserved: *mut c_void) -> DWORD {
    0x0800
}

// The ATL 8 export accepts an HINSTANCE, unlike ATL 3's module form.
// Microsoft ATL, Registry and TypeLib Global Functions, AtlUnRegisterTypeLib.
pub unsafe extern "win64" fn AtlUnRegisterTypeLib(inst: HINSTANCE, index: LPCWSTR) -> HRESULT {
    atl::atl_unregister_typelib_impl(inst, index)
}

pub unsafe extern "win64" fn AtlAxWinInit() -> BOOL {
    atl::atl_ax_win_init_with_names(
        &["AtlAxWin80", "AtlAxWinLic80"],
        atl::CS_GLOBALCLASS | atl::CS_DBLCLKS,
    )
}

// _ATL_COM_MODULE70, _ATL_VER < _ATL_VER_110. Never reinterpret an inline
// pCF as _ATL_OBJMAP_CACHE*. The caller owns the array and all its entries.
#[repr(C)]
pub struct InlineComModule {
    pub cb_size: u32,
    pub inst: HINSTANCE,
    pub first: *const *mut AtlObjMapEntry,
    pub last: *const *mut AtlObjMapEntry,
    pub cs_obj_map: CriticalSection,
}

const _: () = {
    assert!(std::mem::size_of::<InlineComModule>() == 72);
    assert!(std::mem::offset_of!(InlineComModule, first) == 16);
    assert!(std::mem::size_of::<AtlObjMapEntry>() == 72);
    assert!(std::mem::offset_of!(AtlObjMapEntry, v1.p_cf) == 32);
    assert!(std::mem::offset_of!(AtlObjMapEntry, v1.dw_register) == 40);
    assert!(std::mem::offset_of!(AtlObjMapEntry, pfn_get_category_map) == 56);
};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
static FACTORY_CACHE: Mutex<()> = Mutex::new(());

unsafe fn walk_map(
    module: *const InlineComModule,
    mut visit: impl FnMut(*mut AtlObjMapEntry) -> Result<bool, HRESULT>,
) -> Result<bool, HRESULT> {
    if module.is_null() {
        return Err(E_INVALIDARG);
    }
    let first = addr_of!((*module).first).read_unaligned();
    let last = addr_of!((*module).last).read_unaligned();
    let Some(bytes) = (last as usize).checked_sub(first as usize) else {
        return Err(E_INVALIDARG);
    };
    if bytes % 8 != 0
        || (bytes != 0 && first.is_null())
        || inaccessible(first as usize, bytes, false).is_some()
    {
        return Err(E_INVALIDARG);
    }
    for index in 0..bytes / 8 {
        let entry = first.add(index).read_unaligned();
        if entry.is_null() {
            continue;
        }
        if inaccessible(entry as usize, std::mem::size_of::<AtlObjMapEntry>(), false).is_some() {
            return Err(E_INVALIDARG);
        }
        if visit(entry)? {
            return Ok(true);
        }
    }
    Ok(false)
}

unsafe fn make_factory(entry: *mut AtlObjMapEntry, get: usize) -> Result<ComPtr, HRESULT> {
    let create = addr_of!((*entry).v1.pfn_create_instance).read_unaligned();
    let mut object = null_mut();
    let hr = crate::call_guest8(
        get,
        create as u64,
        &IID_IUnknown as *const _ as u64,
        &mut object as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(object).ok_or(E_NOINTERFACE)
}

pub unsafe extern "win64" fn AtlComModuleGetClassObject(
    module: *mut InlineComModule,
    clsid: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(target) = Guid::read(clsid) else {
        return E_INVALIDARG;
    };
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let mut status = CLASS_E_CLASSNOTAVAILABLE;
    let result = walk_map(module, |entry| {
        let id = addr_of!((*entry).v1.pclsid).read_unaligned();
        let get = addr_of!((*entry).v1.pfn_get_class_object).read_unaligned();
        if get == 0 || Guid::read(id) != Some(target) {
            return Ok(false);
        }
        let slot = addr_of_mut!((*entry).v1.p_cf);
        let mut factory = {
            let _guard = FACTORY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            slot.read_unaligned()
        };
        if factory.is_null() {
            if inaccessible(slot as usize, 8, true).is_some() {
                return Err(E_INVALIDARG);
            }
            // A factory callback may look up another class. Race only the
            // installation step and release a losing reference outside the lock.
            let created = make_factory(entry, get)?;
            {
                let _guard = FACTORY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                factory = slot.read_unaligned();
                if factory.is_null() {
                    factory = created.into_raw();
                    slot.write_unaligned(factory);
                }
            }
        }
        status = com_call_qi(factory, iid, out);
        Ok(true)
    });
    result.map_or_else(|hr| hr, |_| status)
}

pub unsafe extern "win64" fn AtlComModuleRegisterClassObjects(
    module: *mut InlineComModule,
    context: DWORD,
    flags: DWORD,
) -> HRESULT {
    // Windows returns S_FALSE for an empty map (dlls/atl100/tests/atl.c).
    let mut status = S_FALSE;
    let result = walk_map(module, |entry| {
        let get = addr_of!((*entry).v1.pfn_get_class_object).read_unaligned();
        if get == 0 {
            return Ok(false);
        }
        let id = addr_of!((*entry).v1.pclsid).read_unaligned();
        let cookie = addr_of_mut!((*entry).v1.dw_register);
        if id.is_null() || inaccessible(cookie as usize, 4, true).is_some() {
            return Err(E_INVALIDARG);
        }
        let factory = make_factory(entry, get)?;
        let hr = CoRegisterClassObject(id.cast(), factory.as_ptr(), context, flags, cookie);
        if hr < 0 {
            return Err(hr);
        }
        status = hr;
        Ok(false)
    });
    result.map_or_else(|hr| hr, |_| status)
}

pub unsafe extern "win64" fn AtlComModuleRevokeClassObjects(
    module: *mut InlineComModule,
) -> HRESULT {
    walk_map(module, |entry| {
        let slot = addr_of_mut!((*entry).v1.dw_register);
        let cookie = slot.read_unaligned();
        if cookie != 0 {
            if inaccessible(slot as usize, 4, true).is_some() {
                return Err(E_INVALIDARG);
            }
            let hr = CoRevokeClassObject(cookie);
            if hr < 0 {
                return Err(hr);
            }
            slot.write_unaligned(0);
        }
        Ok(false)
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn change_server(
    module: *mut InlineComModule,
    typelib: BOOL,
    clsid: *const Guid,
    register: BOOL,
) -> HRESULT {
    let filter = Guid::read(clsid);
    let operation = walk_map(module, |entry| {
        let id = addr_of!((*entry).v1.pclsid).read_unaligned();
        if id.is_null() || (filter.is_some() && filter != Guid::read(id)) {
            return Ok(false);
        }
        let update = addr_of!((*entry).v1.pfn_update_registry).read_unaligned();
        let categories = addr_of!((*entry).pfn_get_category_map).read_unaligned();
        if update == 0 {
            return Err(E_INVALIDARG);
        }
        let update_registry = || {
            let hr = crate::call_guest8(update, register as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
            if hr < 0 {
                Err(hr)
            } else {
                Ok(())
            }
        };
        if register != FALSE {
            update_registry()?;
        }
        if categories != 0 {
            let map =
                crate::call_guest8(categories, 0, 0, 0, 0, 0, 0, 0, 0) as *const AtlCatMapEntry;
            let hr = AtlRegisterClassCategoriesHelper(id, map, register);
            if hr < 0 {
                return Err(hr);
            }
        }
        if register == FALSE {
            update_registry()?;
        }
        Ok(false)
    });
    if let Err(hr) = operation {
        return hr;
    }
    if typelib == FALSE {
        return S_OK;
    }
    let inst = addr_of!((*module).inst).read_unaligned();
    if register != FALSE {
        AtlRegisterTypeLib(inst, null())
    } else {
        atl::atl_unregister_typelib_impl(inst, null())
    }
}

pub unsafe extern "win64" fn AtlComModuleRegisterServer(
    module: *mut InlineComModule,
    typelib: BOOL,
    clsid: *const Guid,
) -> HRESULT {
    change_server(module, typelib, clsid, TRUE)
}

pub unsafe extern "win64" fn AtlComModuleUnregisterServer(
    module: *mut InlineComModule,
    typelib: BOOL,
    clsid: *const Guid,
) -> HRESULT {
    change_server(module, typelib, clsid, FALSE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, guid};
    use crate::misc::{atl100, atl110, atl90};
    use std::sync::atomic::{AtomicU32, Ordering};

    const CLASS: Guid = guid("943a229b-ac59-4e8a-a3d2-1343b29992e1");
    static CREATED: AtomicU32 = AtomicU32::new(0);
    static ORDER: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    unsafe extern "win64" fn update(register: BOOL) -> HRESULT {
        ORDER.lock().unwrap().push(register as u32);
        S_OK
    }

    unsafe extern "win64" fn categories() -> *const AtlCatMapEntry {
        ORDER.lock().unwrap().push(2);
        null()
    }

    unsafe extern "win64" fn factory(
        create: usize,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if create != 0x1234 || Guid::read(iid) != Some(IID_IUnknown) {
            return E_INVALIDARG;
        }
        CREATED.fetch_add(1, Ordering::Relaxed);
        super::super::ole32::CreateStreamOnHGlobal(null_mut(), TRUE, out)
    }

    #[test]
    fn inline_factory_cache_cookie_and_registration_order() {
        unsafe {
            for p in [
                update as *const () as usize,
                categories as *const () as usize,
                factory as *const () as usize,
            ] {
                crate::register_native_va(p as u64, p);
            }
            let mut module: InlineComModule = std::mem::zeroed();
            module.cb_size = std::mem::size_of_val(&module) as u32;
            assert_eq!(AtlComModuleRegisterClassObjects(&mut module, 1, 1), S_FALSE);
            assert_eq!(AtlComModuleRevokeClassObjects(null_mut()), E_INVALIDARG);
            let mut bytes = [0u8; 74];
            let entry = bytes.as_mut_ptr().add(1).cast::<AtlObjMapEntry>();
            addr_of_mut!((*entry).v1.pclsid).write_unaligned(&CLASS);
            addr_of_mut!((*entry).v1.pfn_get_class_object)
                .write_unaligned(factory as *const () as usize);
            addr_of_mut!((*entry).v1.pfn_create_instance).write_unaligned(0x1234);
            addr_of_mut!((*entry).v1.pfn_update_registry)
                .write_unaligned(update as *const () as usize);
            addr_of_mut!((*entry).pfn_get_category_map)
                .write_unaligned(categories as *const () as usize);
            let entries = [null_mut(), entry];
            module.first = entries.as_ptr();
            module.last = module.first.add(entries.len());
            let mut first = null_mut();
            let mut second = null_mut();
            CREATED.store(0, Ordering::Relaxed);
            assert_eq!(
                AtlComModuleGetClassObject(&mut module, &CLASS, &IID_IUnknown, &mut first),
                S_OK
            );
            assert_eq!(
                atl90::AtlComModuleGetClassObject(&mut module, &CLASS, &IID_IUnknown, &mut second),
                S_OK
            );
            assert_eq!(first, second);
            assert_eq!(first, addr_of!((*entry).v1.p_cf).read_unaligned());
            assert_eq!(CREATED.load(Ordering::Relaxed), 1);
            com_call_release(first);
            com_call_release(second);
            assert_eq!(
                atl100::AtlComModuleRegisterClassObjects(&mut module, 1, 1),
                S_OK
            );
            assert_eq!(CREATED.load(Ordering::Relaxed), 2);
            assert_ne!(addr_of!((*entry).v1.dw_register).read_unaligned(), 0);
            assert_eq!(AtlComModuleRevokeClassObjects(&mut module), S_OK);
            assert_eq!(addr_of!((*entry).v1.dw_register).read_unaligned(), 0);
            assert_eq!(com_call_release(first), 0);
            ORDER.lock().unwrap().clear();
            assert_eq!(
                AtlComModuleRegisterServer(&mut module, FALSE, &Guid::ZERO),
                S_OK
            );
            assert!(ORDER.lock().unwrap().is_empty());
            assert_eq!(AtlComModuleRegisterServer(&mut module, FALSE, &CLASS), S_OK);
            assert_eq!(
                atl100::AtlComModuleUnregisterServer(&mut module, FALSE, null()),
                S_OK
            );
            assert_eq!(*ORDER.lock().unwrap(), [1, 2, 2, 0]);
            assert_eq!(bytes[73], 0);
            module.last = module.first.wrapping_sub(1);
            assert_eq!(AtlComModuleRevokeClassObjects(&mut module), E_INVALIDARG);
        }
    }

    #[test]
    fn type_library_resource_selector_is_checked_before_loading() {
        unsafe {
            let bad: Vec<_> = "\\..\\file.tlb\0".encode_utf16().collect();
            let name = crate::lookup("atl80.dll", "AtlUnRegisterTypeLib").unwrap();
            assert_eq!(crate::lookup_ordinal("atl80.dll", 55), Some(name));
            let unregister: unsafe extern "win64" fn(HINSTANCE, LPCWSTR) -> HRESULT =
                std::mem::transmute(name);
            assert_eq!(unregister(null_mut(), bad.as_ptr()), E_INVALIDARG);
            assert_eq!(unregister(null_mut(), std::ptr::dangling()), E_POINTER);
        }
    }

    #[test]
    fn atl_versions_use_distinct_exports_and_settings() {
        unsafe {
            type Version = unsafe extern "win64" fn(*mut c_void) -> DWORD;
            for (name, version, f, slots) in [
                ("atl80.dll", 0x800, AtlGetVersion as Version, ORDINALS),
                (
                    "atl90.dll",
                    0x900,
                    atl90::AtlGetVersion as Version,
                    atl90::ORDINALS,
                ),
                (
                    "atl100.dll",
                    0xa00,
                    atl100::AtlGetVersion as Version,
                    atl100::ORDINALS,
                ),
                (
                    "atl110.dll",
                    0xb00,
                    atl110::AtlGetVersion as Version,
                    atl110::ORDINALS,
                ),
            ] {
                assert_eq!(f(null_mut()), version);
                // Rust can emit multiple local copies of a tiny version
                // handler. Compare the two actual resolver paths and call
                // the resolved ABI, including for the older ATL DLLs.
                let version_slot = crate::lookup_ordinal(name, 34).expect("missing AtlGetVersion");
                assert_eq!(crate::lookup(name, "AtlGetVersion"), Some(version_slot));
                let version_fn: Version = std::mem::transmute(version_slot);
                assert_eq!(version_fn(null_mut()), version, "{name} #34");
                for &(ordinal, export) in slots {
                    let addr =
                        crate::lookup(name, export).unwrap_or_else(|| panic!("{name}!{export}"));
                    assert_eq!(
                        crate::lookup_ordinal(name, ordinal),
                        Some(addr),
                        "{name}!{export}"
                    );
                }
            }
            assert_eq!(
                crate::lookup_ordinal("atl80.dll", 18),
                Some(crate::lookup("atl80.dll", "AtlComModuleRegisterServer").unwrap())
            );
            assert!(crate::lookup("atl90.dll", "AtlComModuleRegisterServer").is_none());
            assert!(crate::lookup("atl100.dll", "AtlRegisterTypeLib").is_none());
            assert!(crate::lookup("atl80.dll", "AtlSetPerUserRegistration").is_none());
            let mut each = [0u8; 3];
            assert_eq!(atl90::AtlSetPerUserRegistration(1), S_OK);
            assert_eq!(atl100::AtlSetPerUserRegistration(0), S_OK);
            assert_eq!(
                atl90::AtlGetPerUserRegistration(each.as_mut_ptr().add(1)),
                S_OK
            );
            assert_eq!(
                atl100::AtlGetPerUserRegistration(each.as_mut_ptr().add(2)),
                S_OK
            );
            assert_eq!(each, [0, 1, 0]);
            assert_eq!(atl90::AtlSetPerUserRegistration(0), S_OK);
            assert_eq!(atl100::AtlGetPerUserRegistration(null_mut()), E_POINTER);
        }
    }
}
