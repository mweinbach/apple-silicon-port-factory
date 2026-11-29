// Ported from Wine 11.23 dlls/windows.applicationmodel/ (LGPL-2.1-or-later)
//! windows.applicationmodel.dll: WinRT `Windows.ApplicationModel.Package`
//! (`IPackageStatics`, `IPackage`, `IPackageId`, `IVectorView<Package*>`) and
//! `Windows.ApplicationModel.DesignMode` (`IDesignModeStatics`, `IDesignModeStatics2`).

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_storage::{create_storage_folder, IID_IStorageFolder};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;

const RC_PACKAGE: &str = "Windows.ApplicationModel.Package";
const RC_PACKAGE_ID: &str = "Windows.ApplicationModel.PackageId";
const RC_DESIGN_MODE: &str = "Windows.ApplicationModel.DesignMode";

// Exact WinRT IIDs from Wine 11.23 IDLs
pub(crate) const IID_IPackageStatics: Guid = guid("4e534bdf-2960-4878-97a4-9624deb72f2d");
pub(crate) const IID_IPackage: Guid = guid("163c792f-bd75-413c-bf23-b1fe7b95d825");
pub(crate) const IID_IPackageId: Guid = guid("1adb665e-37c7-4790-9980-dd7ae74e8bb2");
pub(crate) const IID_IDesignModeStatics: Guid = guid("2c3893cc-f81a-4e7a-b857-76a80887e185");
pub(crate) const IID_IDesignModeStatics2: Guid = guid("80cf8137-b064-4858-bec8-3eba22357535");

// UUIDv5 PIIDs for IVectorView<Package*> / IIterable<Package*> / IIterator<Package*>
const IID_IVectorView_Package: Guid = guid("0263c4d4-195c-5dc5-a7ca-6806ceca420b");
const IID_IIterable_Package: Guid = guid("69ad6aa7-0c49-5f27-a5eb-ef4d59467b6d");
const IID_IIterator_Package: Guid = guid("0217f069-025c-5ee6-a87f-e782e3b623ae");

const PROCESSOR_ARCHITECTURE_X64: i32 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
struct PackageVersion {
    major: u16,
    minor: u16,
    build: u16,
    revision: u16,
}

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

// ============================================================================
// Empty IVectorView<Package*> + IIterable<Package*> + IIterator<Package*>
// ============================================================================

struct EmptyPkgIter;
static EMPTY_PKG_ITER_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn pkg_iter_qi(
    this: *mut ComObj<EmptyPkgIter>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IIterator_Package])
}
unsafe extern "win64" fn pkg_iter_get_iids(
    _this: *mut ComObj<EmptyPkgIter>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IIterator_Package])
}
unsafe extern "win64" fn pkg_iter_get_class_name(
    _this: *mut ComObj<EmptyPkgIter>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IIterator`1<Package>")
}
unsafe extern "win64" fn pkg_iter_get_trust_level(
    _this: *mut ComObj<EmptyPkgIter>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkg_iter_get_current(
    _this: *mut ComObj<EmptyPkgIter>,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_BOUNDS
}
unsafe extern "win64" fn pkg_iter_get_has_current(
    _this: *mut ComObj<EmptyPkgIter>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn pkg_iter_move_next(
    _this: *mut ComObj<EmptyPkgIter>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn pkg_iter_get_many(
    _this: *mut ComObj<EmptyPkgIter>,
    _cap: u32,
    _items: *mut *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe fn create_empty_pkg_iter() -> *mut c_void {
    let vtbl = register_vtable_once(&EMPTY_PKG_ITER_VTBL, || {
        [
            pkg_iter_qi as *const () as usize,
            com_add_ref::<EmptyPkgIter> as *const () as usize,
            com_release::<EmptyPkgIter> as *const () as usize,
            pkg_iter_get_iids as *const () as usize,
            pkg_iter_get_class_name as *const () as usize,
            pkg_iter_get_trust_level as *const () as usize,
            pkg_iter_get_current as *const () as usize,
            pkg_iter_get_has_current as *const () as usize,
            pkg_iter_move_next as *const () as usize,
            pkg_iter_get_many as *const () as usize,
        ]
    });
    ComObj::new(vtbl, EmptyPkgIter) as *mut c_void
}

#[repr(C)]
struct EmptyPkgVecObj {
    vtbl_vec: *const usize,
    vtbl_iter: *const usize,
    refcount: AtomicU32,
}

static EMPTY_PKG_VEC_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static EMPTY_PKG_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl EmptyPkgVecObj {
    unsafe fn from_vec(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_iterable(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_iter)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IVectorView_Package
        {
            std::ptr::addr_of_mut!((*this).vtbl_vec) as *mut c_void
        } else if iid == IID_IIterable_Package {
            std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn pkg_vec_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EmptyPkgVecObj::qi_impl(EmptyPkgVecObj::from_vec(this), riid, ppv)
}
unsafe extern "win64" fn pkg_vec_add_ref(this: *mut c_void) -> u32 {
    (*EmptyPkgVecObj::from_vec(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn pkg_vec_release(this: *mut c_void) -> u32 {
    EmptyPkgVecObj::release_impl(EmptyPkgVecObj::from_vec(this))
}
unsafe extern "win64" fn pkg_vec_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IVectorView_Package, IID_IIterable_Package])
}
unsafe extern "win64" fn pkg_vec_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IVectorView`1<Package>")
}
unsafe extern "win64" fn pkg_vec_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkg_vec_get_at(
    _this: *mut c_void,
    _idx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_BOUNDS
}
unsafe extern "win64" fn pkg_vec_get_size(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn pkg_vec_index_of(
    _this: *mut c_void,
    _val: *mut c_void,
    idx: *mut u32,
    found: *mut u8,
) -> HRESULT {
    if !idx.is_null() {
        std::ptr::write_unaligned(idx, 0);
    }
    if !found.is_null() {
        std::ptr::write_unaligned(found, 0);
    }
    S_OK
}
unsafe extern "win64" fn pkg_vec_get_many(
    _this: *mut c_void,
    _start: u32,
    _cap: u32,
    _items: *mut *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn pkg_iterable_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EmptyPkgVecObj::qi_impl(EmptyPkgVecObj::from_iterable(this), riid, ppv)
}
unsafe extern "win64" fn pkg_iterable_add_ref(this: *mut c_void) -> u32 {
    (*EmptyPkgVecObj::from_iterable(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn pkg_iterable_release(this: *mut c_void) -> u32 {
    EmptyPkgVecObj::release_impl(EmptyPkgVecObj::from_iterable(this))
}
unsafe extern "win64" fn pkg_iterable_first(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_empty_pkg_iter());
    S_OK
}

unsafe fn create_empty_pkg_vec() -> *mut c_void {
    let vtbl_vec = register_vtable_once(&EMPTY_PKG_VEC_VTBL, || {
        [
            pkg_vec_qi as *const () as usize,
            pkg_vec_add_ref as *const () as usize,
            pkg_vec_release as *const () as usize,
            pkg_vec_get_iids as *const () as usize,
            pkg_vec_get_class_name as *const () as usize,
            pkg_vec_get_trust_level as *const () as usize,
            pkg_vec_get_at as *const () as usize,
            pkg_vec_get_size as *const () as usize,
            pkg_vec_index_of as *const () as usize,
            pkg_vec_get_many as *const () as usize,
        ]
    });
    let vtbl_iter = register_vtable_once(&EMPTY_PKG_ITERABLE_VTBL, || {
        [
            pkg_iterable_qi as *const () as usize,
            pkg_iterable_add_ref as *const () as usize,
            pkg_iterable_release as *const () as usize,
            pkg_vec_get_iids as *const () as usize,
            pkg_vec_get_class_name as *const () as usize,
            pkg_vec_get_trust_level as *const () as usize,
            pkg_iterable_first as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(EmptyPkgVecObj {
        vtbl_vec,
        vtbl_iter,
        refcount: AtomicU32::new(1),
    })) as *mut c_void
}

// ============================================================================
// IPackageId
// ============================================================================

struct PackageIdData {
    name: String,
    publisher: String,
    publisher_id: String,
    version: PackageVersion,
}

static PACKAGE_ID_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

unsafe extern "win64" fn pkg_id_qi(
    this: *mut ComObj<PackageIdData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IPackageId])
}
unsafe extern "win64" fn pkg_id_get_iids(
    _this: *mut ComObj<PackageIdData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IPackageId])
}
unsafe extern "win64" fn pkg_id_get_class_name(
    _this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_PACKAGE_ID)
}
unsafe extern "win64" fn pkg_id_get_trust_level(
    _this: *mut ComObj<PackageIdData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkg_id_get_name(
    this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).name)
}
unsafe extern "win64" fn pkg_id_get_version(
    this: *mut ComObj<PackageIdData>,
    out: *mut PackageVersion,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).version);
    S_OK
}
unsafe extern "win64" fn pkg_id_get_architecture(
    _this: *mut ComObj<PackageIdData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, PROCESSOR_ARCHITECTURE_X64);
    S_OK
}
unsafe extern "win64" fn pkg_id_get_resource_id(
    _this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "")
}
unsafe extern "win64" fn pkg_id_get_publisher(
    this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).publisher)
}
unsafe extern "win64" fn pkg_id_get_publisher_id(
    this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).publisher_id)
}
unsafe extern "win64" fn pkg_id_get_full_name(
    this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    let d = ComObj::inner(this);
    let v = d.version;
    let full = format!(
        "{}_{}.{}.{}.{}_x64__{}",
        d.name, v.major, v.minor, v.build, v.revision, d.publisher_id
    );
    write_hstring(out, &full)
}
unsafe extern "win64" fn pkg_id_get_family_name(
    this: *mut ComObj<PackageIdData>,
    out: *mut usize,
) -> HRESULT {
    let d = ComObj::inner(this);
    let family = format!("{}_{}", d.name, d.publisher_id);
    write_hstring(out, &family)
}

unsafe fn create_package_id() -> *mut c_void {
    let vtbl = register_vtable_once(&PACKAGE_ID_VTBL, || {
        [
            pkg_id_qi as *const () as usize,
            com_add_ref::<PackageIdData> as *const () as usize,
            com_release::<PackageIdData> as *const () as usize,
            pkg_id_get_iids as *const () as usize,
            pkg_id_get_class_name as *const () as usize,
            pkg_id_get_trust_level as *const () as usize,
            pkg_id_get_name as *const () as usize,
            pkg_id_get_version as *const () as usize,
            pkg_id_get_architecture as *const () as usize,
            pkg_id_get_resource_id as *const () as usize,
            pkg_id_get_publisher as *const () as usize,
            pkg_id_get_publisher_id as *const () as usize,
            pkg_id_get_full_name as *const () as usize,
            pkg_id_get_family_name as *const () as usize,
        ]
    });
    ComObj::new(
        vtbl,
        PackageIdData {
            name: "Application".to_string(),
            publisher: "CN=Publisher".to_string(),
            publisher_id: "0000000000000".to_string(),
            version: PackageVersion { major: 1, minor: 0, build: 0, revision: 0 },
        },
    ) as *mut c_void
}

// ============================================================================
// IPackage
// ============================================================================

struct PackageData;
static PACKAGE_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

fn installed_location_win_path() -> String {
    let cwd = crate::path::cwd();
    if cwd.is_empty() {
        "C:\\".to_string()
    } else {
        cwd
    }
}

unsafe extern "win64" fn pkg_qi(
    this: *mut ComObj<PackageData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IPackage])
}
unsafe extern "win64" fn pkg_get_iids(
    _this: *mut ComObj<PackageData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IPackage])
}
unsafe extern "win64" fn pkg_get_class_name(
    _this: *mut ComObj<PackageData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_PACKAGE)
}
unsafe extern "win64" fn pkg_get_trust_level(
    _this: *mut ComObj<PackageData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkg_get_id(
    _this: *mut ComObj<PackageData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_package_id());
    S_OK
}
unsafe extern "win64" fn pkg_get_installed_location(
    _this: *mut ComObj<PackageData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let folder = create_storage_folder(installed_location_win_path());
    let mut iface = std::ptr::null_mut();
    let hr = com_call_qi(folder, &IID_IStorageFolder, &mut iface);
    com_call_release(folder);
    if hr == S_OK {
        std::ptr::write_unaligned(out, iface);
    }
    hr
}
unsafe extern "win64" fn pkg_get_is_framework(
    _this: *mut ComObj<PackageData>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn pkg_get_dependencies(
    _this: *mut ComObj<PackageData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_empty_pkg_vec());
    S_OK
}

unsafe fn create_package() -> *mut c_void {
    let vtbl = register_vtable_once(&PACKAGE_VTBL, || {
        [
            pkg_qi as *const () as usize,
            com_add_ref::<PackageData> as *const () as usize,
            com_release::<PackageData> as *const () as usize,
            pkg_get_iids as *const () as usize,
            pkg_get_class_name as *const () as usize,
            pkg_get_trust_level as *const () as usize,
            pkg_get_id as *const () as usize,
            pkg_get_installed_location as *const () as usize,
            pkg_get_is_framework as *const () as usize,
            pkg_get_dependencies as *const () as usize,
        ]
    });
    ComObj::new(vtbl, PackageData) as *mut c_void
}

// ============================================================================
// Package Activation Factory (IActivationFactory + IPackageStatics)
// ============================================================================

#[repr(C)]
struct PackageFactory {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refcount: AtomicU32,
}

static PKG_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PKG_STATICS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PKG_FACTORY_SINGLETON: OnceLock<usize> = OnceLock::new();

impl PackageFactory {
    unsafe fn from_factory(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_statics(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_IPackageStatics {
            std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn pkg_factory_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PackageFactory::qi_impl(PackageFactory::from_factory(this), riid, ppv)
}
unsafe extern "win64" fn pkg_factory_add_ref(this: *mut c_void) -> u32 {
    (*PackageFactory::from_factory(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn pkg_factory_release(this: *mut c_void) -> u32 {
    (*PackageFactory::from_factory(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn pkg_factory_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IPackageStatics])
}
unsafe extern "win64" fn pkg_factory_get_class_name(
    _this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_PACKAGE)
}
unsafe extern "win64" fn pkg_factory_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkg_factory_activate(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn pkg_statics_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PackageFactory::qi_impl(PackageFactory::from_statics(this), riid, ppv)
}
unsafe extern "win64" fn pkg_statics_add_ref(this: *mut c_void) -> u32 {
    (*PackageFactory::from_statics(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn pkg_statics_release(this: *mut c_void) -> u32 {
    (*PackageFactory::from_statics(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn pkg_statics_get_current(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, create_package());
    S_OK
}

fn package_factory_instance() -> *mut c_void {
    *PKG_FACTORY_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&PKG_FACTORY_VTBL, || {
            [
                pkg_factory_qi as *const () as usize,
                pkg_factory_add_ref as *const () as usize,
                pkg_factory_release as *const () as usize,
                pkg_factory_get_iids as *const () as usize,
                pkg_factory_get_class_name as *const () as usize,
                pkg_factory_get_trust_level as *const () as usize,
                pkg_factory_activate as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&PKG_STATICS_VTBL, || {
            [
                pkg_statics_qi as *const () as usize,
                pkg_statics_add_ref as *const () as usize,
                pkg_statics_release as *const () as usize,
                pkg_factory_get_iids as *const () as usize,
                pkg_factory_get_class_name as *const () as usize,
                pkg_factory_get_trust_level as *const () as usize,
                pkg_statics_get_current as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(PackageFactory {
            vtbl_factory: vtbl_f,
            vtbl_statics: vtbl_s,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// DesignMode Activation Factory (IActivationFactory + IDesignModeStatics + IDesignModeStatics2)
// ============================================================================

#[repr(C)]
struct DesignModeFactory {
    vtbl_factory: *const usize,
    vtbl_s1: *const usize,
    vtbl_s2: *const usize,
    refcount: AtomicU32,
}

static DM_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DM_S1_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DM_S2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DM_SINGLETON: OnceLock<usize> = OnceLock::new();

impl DesignModeFactory {
    unsafe fn from_factory(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_s1(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_s1)) as *mut Self
    }
    unsafe fn from_s2(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_s2)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_IDesignModeStatics {
            std::ptr::addr_of_mut!((*this).vtbl_s1) as *mut c_void
        } else if iid == IID_IDesignModeStatics2 {
            std::ptr::addr_of_mut!((*this).vtbl_s2) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn dm_factory_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DesignModeFactory::qi_impl(DesignModeFactory::from_factory(this), riid, ppv)
}
unsafe extern "win64" fn dm_factory_add_ref(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_factory(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn dm_factory_release(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_factory(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn dm_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_IDesignModeStatics, IID_IDesignModeStatics2],
    )
}
unsafe extern "win64" fn dm_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_DESIGN_MODE)
}
unsafe extern "win64" fn dm_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn dm_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn dm_s1_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DesignModeFactory::qi_impl(DesignModeFactory::from_s1(this), riid, ppv)
}
unsafe extern "win64" fn dm_s1_add_ref(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_s1(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn dm_s1_release(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_s1(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn dm_s2_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DesignModeFactory::qi_impl(DesignModeFactory::from_s2(this), riid, ppv)
}
unsafe extern "win64" fn dm_s2_add_ref(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_s2(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn dm_s2_release(this: *mut c_void) -> u32 {
    (*DesignModeFactory::from_s2(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn dm_get_enabled(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

fn design_mode_factory_instance() -> *mut c_void {
    *DM_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&DM_FACTORY_VTBL, || {
            [
                dm_factory_qi as *const () as usize,
                dm_factory_add_ref as *const () as usize,
                dm_factory_release as *const () as usize,
                dm_get_iids as *const () as usize,
                dm_get_class_name as *const () as usize,
                dm_get_trust_level as *const () as usize,
                dm_activate as *const () as usize,
            ]
        });
        let vtbl_s1 = register_vtable_once(&DM_S1_VTBL, || {
            [
                dm_s1_qi as *const () as usize,
                dm_s1_add_ref as *const () as usize,
                dm_s1_release as *const () as usize,
                dm_get_iids as *const () as usize,
                dm_get_class_name as *const () as usize,
                dm_get_trust_level as *const () as usize,
                dm_get_enabled as *const () as usize,
            ]
        });
        let vtbl_s2 = register_vtable_once(&DM_S2_VTBL, || {
            [
                dm_s2_qi as *const () as usize,
                dm_s2_add_ref as *const () as usize,
                dm_s2_release as *const () as usize,
                dm_get_iids as *const () as usize,
                dm_get_class_name as *const () as usize,
                dm_get_trust_level as *const () as usize,
                dm_get_enabled as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(DesignModeFactory {
            vtbl_factory: vtbl_f,
            vtbl_s1,
            vtbl_s2,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_PACKAGE => Some(com_call_qi(package_factory_instance(), riid, ppv)),
        RC_DESIGN_MODE => Some(com_call_qi(design_mode_factory_instance(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.applicationmodel.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::combase::WindowsDeleteString;
    use crate::misc::windows_storage::IID_IStorageItem;

    #[test]
    fn package_current_id_and_installed_location() {
        unsafe {
            let cls = rust_to_hstring(RC_PACKAGE).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IPackageStatics, &mut statics), S_OK);

            let mut pkg: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 6, &mut pkg as *mut _ as u64, 0, 0), S_OK);
            assert!(!pkg.is_null());

            // get_Id (slot 6)
            let mut pkg_id = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg, 6, &mut pkg_id as *mut _ as u64, 0, 0), S_OK);

            let mut arch = 0i32;
            assert_eq!(com_call_slot(pkg_id, 8, &mut arch as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(arch, PROCESSOR_ARCHITECTURE_X64);

            let mut full = 0usize;
            assert_eq!(com_call_slot(pkg_id, 12, &mut full as *mut _ as u64, 0, 0), S_OK);
            assert!(hstring_to_rust(full).contains("1.0.0.0_x64"));
            WindowsDeleteString(full);

            // get_InstalledLocation (slot 7)
            let mut folder = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg, 7, &mut folder as *mut _ as u64, 0, 0), S_OK);
            let mut item = std::ptr::null_mut();
            assert_eq!(com_call_qi(folder, &IID_IStorageItem, &mut item), S_OK);
            let mut path_hs = 0usize;
            assert_eq!(com_call_slot(item, 12, &mut path_hs as *mut _ as u64, 0, 0), S_OK);
            assert!(!hstring_to_rust(path_hs).is_empty());
            WindowsDeleteString(path_hs);

            // get_Dependencies (slot 9) -> empty IVectorView
            let mut deps = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg, 9, &mut deps as *mut _ as u64, 0, 0), S_OK);
            let mut count = 99u32;
            assert_eq!(com_call_slot(deps, 7, &mut count as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(count, 0);

            com_call_release(deps);
            com_call_release(item);
            com_call_release(folder);
            com_call_release(pkg_id);
            com_call_release(pkg);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn design_mode_disabled() {
        unsafe {
            let cls = rust_to_hstring(RC_DESIGN_MODE).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            for iid in [IID_IDesignModeStatics, IID_IDesignModeStatics2] {
                let mut s = std::ptr::null_mut();
                assert_eq!(com_call_qi(fac, &iid, &mut s), S_OK);
                let mut enabled = 1u8;
                assert_eq!(com_call_slot(s, 6, &mut enabled as *mut _ as u64, 0, 0), S_OK);
                assert_eq!(enabled, 0);
                com_call_release(s);
            }
            com_call_release(fac);
        }
    }

    #[test]
    fn exports_present_in_windows_applicationmodel_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_applicationmodel.dll")
            .expect("windows_applicationmodel.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
