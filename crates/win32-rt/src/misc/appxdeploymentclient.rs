// Ported from Wine 11.23 dlls/appxdeploymentclient/ (LGPL-2.1-or-later)
//! `appxdeploymentclient.dll`: WinRT `Windows.Management.Deployment.PackageManager`
//! activation factory and AppX deployment client entry points.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants and IIDs (<windows.management.deployment.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub const IID_IPackageManager: Guid = guid("9a7d4b65-5e8f-4fc7-a2e5-7f6925cb8b53");
pub const IID_IPackageManager2: Guid = guid("f7aad08d-0840-46f2-b5d8-cad47693a095");

const CLASS_PACKAGE_MANAGER: &str = "Windows.Management.Deployment.PackageManager";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IPackageManager, "IPackageManager");
        name_iid(IID_IPackageManager2, "IPackageManager2");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// PackageManager instance (dual-vtable: IPackageManager + IPackageManager2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct PackageManagerObj {
    pm1_vtbl: *const usize,
    pm2_vtbl: *const usize,
    refs: AtomicU32,
}

impl PackageManagerObj {
    unsafe fn from_pm2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, pm2_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn pm1_qi(
    this: *mut PackageManagerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IPackageManager
    {
        pm1_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IPackageManager2 {
        pm1_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).pm2_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn pm1_add_ref(this: *mut PackageManagerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pm1_release(this: *mut PackageManagerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn pm1_get_iids(
    this: *mut PackageManagerObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IPackageManager, IID_IPackageManager2], count_out, iids_out)
}

unsafe extern "win64" fn pm1_get_runtime_class_name(
    this: *mut PackageManagerObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_PACKAGE_MANAGER, class_name)
}

unsafe extern "win64" fn pm1_get_trust_level(
    this: *mut PackageManagerObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn pm1_add_package_async(
    _this: *mut PackageManagerObj,
    _uri: *mut c_void,
    _deps: *mut c_void,
    _opts: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_update_package_async(
    _this: *mut PackageManagerObj,
    _uri: *mut c_void,
    _deps: *mut c_void,
    _opts: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_remove_package_async(
    _this: *mut PackageManagerObj,
    _name: usize,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_stage_package_async(
    _this: *mut PackageManagerObj,
    _uri: *mut c_void,
    _deps: *mut c_void,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_register_package_async(
    _this: *mut PackageManagerObj,
    _uri: *mut c_void,
    _deps: *mut c_void,
    _opts: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages(
    _this: *mut PackageManagerObj,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages_by_sid(
    _this: *mut PackageManagerObj,
    _sid: usize,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages_by_name_publisher(
    _this: *mut PackageManagerObj,
    name: usize,
    publisher: usize,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    if name == 0 || publisher == 0 {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages_by_sid_name_publisher(
    _this: *mut PackageManagerObj,
    _sid: usize,
    _name: usize,
    _publisher: usize,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_users(
    _this: *mut PackageManagerObj,
    _name: usize,
    users: *mut *mut c_void,
) -> HRESULT {
    write_null_out(users);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_set_package_state(
    _this: *mut PackageManagerObj,
    _name: usize,
    _state: i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_package_by_full_name(
    _this: *mut PackageManagerObj,
    _name: usize,
    package: *mut *mut c_void,
) -> HRESULT {
    write_null_out(package);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_cleanup_package_for_user_async(
    _this: *mut PackageManagerObj,
    _name: usize,
    _sid: usize,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages_by_family_name(
    _this: *mut PackageManagerObj,
    _family_name: usize,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_packages_by_sid_family_name(
    _this: *mut PackageManagerObj,
    _sid: usize,
    _family_name: usize,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm1_find_package_by_sid_full_name(
    _this: *mut PackageManagerObj,
    _sid: usize,
    _name: usize,
    package: *mut *mut c_void,
) -> HRESULT {
    write_null_out(package);
    E_NOTIMPL
}

// IPackageManager2 delegates + 10 methods
unsafe extern "win64" fn pm2_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    pm1_qi(PackageManagerObj::from_pm2(iface), riid, ppv)
}

unsafe extern "win64" fn pm2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    pm1_add_ref(PackageManagerObj::from_pm2(iface))
}

unsafe extern "win64" fn pm2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    pm1_release(PackageManagerObj::from_pm2(iface))
}

unsafe extern "win64" fn pm2_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    pm1_get_iids(PackageManagerObj::from_pm2(iface), count_out, iids_out)
}

unsafe extern "win64" fn pm2_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    pm1_get_runtime_class_name(PackageManagerObj::from_pm2(iface), class_name)
}

unsafe extern "win64" fn pm2_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    pm1_get_trust_level(PackageManagerObj::from_pm2(iface), trust_level)
}

unsafe extern "win64" fn pm2_remove_package_with_options_async(
    _iface: *mut c_void,
    _name: usize,
    _options: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_stage_package_with_options_async(
    _iface: *mut c_void,
    _uri: *mut c_void,
    _deps: *mut c_void,
    _options: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_register_package_by_full_name_async(
    _iface: *mut c_void,
    _name: usize,
    _deps: *mut c_void,
    _options: u32,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_with_types(
    _iface: *mut c_void,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_by_sid_with_types(
    _iface: *mut c_void,
    _sid: usize,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_by_name_publisher_with_types(
    _iface: *mut c_void,
    _name: usize,
    _publisher: usize,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_by_sid_name_publisher_with_types(
    _iface: *mut c_void,
    _sid: usize,
    _name: usize,
    _publisher: usize,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_by_family_with_types(
    _iface: *mut c_void,
    _family_name: usize,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_find_packages_by_sid_family_with_types(
    _iface: *mut c_void,
    _sid: usize,
    _family_name: usize,
    _types: u32,
    packages: *mut *mut c_void,
) -> HRESULT {
    write_null_out(packages);
    E_NOTIMPL
}

unsafe extern "win64" fn pm2_stage_user_data_async(
    _iface: *mut c_void,
    _name: usize,
    op: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op);
    E_NOTIMPL
}

fn pm1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pm1_qi as *const () as usize,
            pm1_add_ref as *const () as usize,
            pm1_release as *const () as usize,
            pm1_get_iids as *const () as usize,
            pm1_get_runtime_class_name as *const () as usize,
            pm1_get_trust_level as *const () as usize,
            pm1_add_package_async as *const () as usize,
            pm1_update_package_async as *const () as usize,
            pm1_remove_package_async as *const () as usize,
            pm1_stage_package_async as *const () as usize,
            pm1_register_package_async as *const () as usize,
            pm1_find_packages as *const () as usize,
            pm1_find_packages_by_sid as *const () as usize,
            pm1_find_packages_by_name_publisher as *const () as usize,
            pm1_find_packages_by_sid_name_publisher as *const () as usize,
            pm1_find_users as *const () as usize,
            pm1_set_package_state as *const () as usize,
            pm1_find_package_by_full_name as *const () as usize,
            pm1_cleanup_package_for_user_async as *const () as usize,
            pm1_find_packages_by_family_name as *const () as usize,
            pm1_find_packages_by_sid_family_name as *const () as usize,
            pm1_find_package_by_sid_full_name as *const () as usize,
        ]
    })
}

fn pm2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pm2_qi as *const () as usize,
            pm2_add_ref as *const () as usize,
            pm2_release as *const () as usize,
            pm2_get_iids as *const () as usize,
            pm2_get_runtime_class_name as *const () as usize,
            pm2_get_trust_level as *const () as usize,
            pm2_remove_package_with_options_async as *const () as usize,
            pm2_stage_package_with_options_async as *const () as usize,
            pm2_register_package_by_full_name_async as *const () as usize,
            pm2_find_packages_with_types as *const () as usize,
            pm2_find_packages_by_sid_with_types as *const () as usize,
            pm2_find_packages_by_name_publisher_with_types as *const () as usize,
            pm2_find_packages_by_sid_name_publisher_with_types as *const () as usize,
            pm2_find_packages_by_family_with_types as *const () as usize,
            pm2_find_packages_by_sid_family_with_types as *const () as usize,
            pm2_stage_user_data_async as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// PackageManager Activation Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct PackageManagerFactory {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn pm_factory_qi(
    this: *mut PackageManagerFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        pm_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn pm_factory_add_ref(this: *mut PackageManagerFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pm_factory_release(this: *mut PackageManagerFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn pm_factory_get_iids(
    this: *mut PackageManagerFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IActivationFactory], count_out, iids_out)
}

unsafe extern "win64" fn pm_factory_get_runtime_class_name(
    this: *mut PackageManagerFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_PACKAGE_MANAGER, class_name)
}

unsafe extern "win64" fn pm_factory_get_trust_level(
    this: *mut PackageManagerFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn pm_factory_activate_instance(
    _this: *mut PackageManagerFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(PackageManagerObj {
        pm1_vtbl: pm1_vtbl(),
        pm2_vtbl: pm2_vtbl(),
        refs: AtomicU32::new(1),
    }));
    std::ptr::write_unaligned(instance, obj as *mut c_void);
    S_OK
}

fn pm_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pm_factory_qi as *const () as usize,
            pm_factory_add_ref as *const () as usize,
            pm_factory_release as *const () as usize,
            pm_factory_get_iids as *const () as usize,
            pm_factory_get_runtime_class_name as *const () as usize,
            pm_factory_get_trust_level as *const () as usize,
            pm_factory_activate_instance as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported appxdeploymentclient.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    if hstring_to_rust(class_id) == CLASS_PACKAGE_MANAGER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(PackageManagerFactory {
            vtbl: pm_factory_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

// Remaining appxdeploymentclient.spec named exports returning honest E_NOTIMPL.
pub unsafe extern "win64" fn GetApplicability() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxCreateSharedLocalFolder() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxPackageRepositoryRecoverStagedPackages() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxPackageRepositoryRecoverUserInstalls() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRecoverUserInstallsForUpgrade() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxDeletePackageFiles() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRequestRemovePackageForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn IsPackageInstalled() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RDSRecoverRequests() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxPreStageCleanupRunTask() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxPreRegisterPackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ReArmAppxPreStageCleanupTask() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxAddPackageToAllUserStoreForPbr() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetPackageApplicabilityForUserLogon() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxStagePackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxGetPackageInstalledLocation() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxDestagePackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetApplicability2() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxGetStagedPackageFullNameFromFamilyName() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxIsStagedPackageStoreSigned() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RegisterNotification() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UnregisterNotification() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetNotificationPayload() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn NotifyPackageStatusChanged() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn VerifyPackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxPreRegisterAllInboxPackages() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxValidatePackagesWithOptions() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRemovePackageForAllUsers() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RequestContentGroups() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetApplicability4() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RequestContentGroupsForFullTrust() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GeneratePreInstalledPriFiles() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn PopulateProtocolAndFTA() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn FixJunctionsForAppsIfNecessary() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRemovePackageForUserSid() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CreateCanonicalPriFile() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RegisterNotificationForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UnregisterNotificationForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetNotificationPayloadForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxCleanupWCIReparsePoints() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RepairPackageFileAcls() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn EnsurePackageFamilyIsRegisteredBeforeActivation() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxCleanupSystemAppsMigratedToFOD() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxCleanupOrphanPackages() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CheckComCallerHasCapabilities() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetBundleApplicablePackages() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetApplicability5() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DeleteApplicabilityInfoArray() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateAgentCreateDownload() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateAgentGetDownloadRanges() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateAgentCancelAllDownloads() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateDataSourceRegister() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateDataSourceAddRange() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateDataSourceRun() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateDataSourceCancelRun() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetPackageRegistrationStatusForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn IsSharedAppsEnabled() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppInstallerUpdateAllTask() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CheckAppInstallerUpdateAvailability() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateAgentFreeDownloadRanges() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRegisterPackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn IsPackageMetadataUnderSystemMetadata() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetMetadataRootForPackage() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ClientGetAllPackagesToBeInstalledForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ClientDeleteAllPackagesFromMainPackageArray() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetPackageRegistrationStatusForUserAndDefaultAccount() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateAgentGetDownloadingPackageCount() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn PreRegisterPackagesInContainer() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn EnsurePackageFamiliesAreRegisteredInContainer() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RemovePackageFromContainer() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn HasPackageFamilyBeenRegisteredForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CleanupProfileForUser() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxRemoveAllPackagesForUserSid() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxCreateSharedLocalFolderForFamilyName() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxDoesSharedLocalFolderExistForFamilyName() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AppxValidatePackages() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CheckForUpdatesAndWaitForInstallerIfNeeded() -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn package_manager_activation_and_dual_interfaces() {
        unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            let bad = rust_to_hstring("Windows.Unknown.Class").unwrap();
            assert_eq!(DllGetActivationFactory(bad, &mut factory), CLASS_E_CLASSNOTAVAILABLE);
            WindowsDeleteString(bad);

            let cname = rust_to_hstring(CLASS_PACKAGE_MANAGER).unwrap();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(factory, 6, &mut inst as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!inst.is_null());

            let mut pm1: *mut c_void = std::ptr::null_mut();
            let mut pm2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(inst, &IID_IPackageManager, &mut pm1), S_OK);
            assert_eq!(com_call_qi(inst, &IID_IPackageManager2, &mut pm2), S_OK);
            assert_ne!(pm1, pm2);

            // FindPackagesByNamePublisher (slot 13) rejects null name/publisher with E_INVALIDARG
            let mut pkgs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(pm1, 13, 0, 0, &mut pkgs as *mut *mut c_void as u64),
                E_INVALIDARG
            );
            let s = rust_to_hstring("Example").unwrap();
            assert_eq!(
                com_call_slot(pm1, 13, s as u64, s as u64, &mut pkgs as *mut *mut c_void as u64),
                E_NOTIMPL
            );
            WindowsDeleteString(s);

            com_call_release(pm2);
            com_call_release(pm1);
            com_call_release(inst);
            com_call_release(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_appxdeploymentclient_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "AppxGetStagedPackageFullNameFromFamilyName",
            "AppxValidatePackages",
        ] {
            assert!(
                crate::lookup("appxdeploymentclient.dll", name).is_some(),
                "missing appxdeploymentclient.dll export {name}"
            );
        }
    }
}
