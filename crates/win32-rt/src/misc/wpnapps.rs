// Ported from Wine 11.23 dlls/wpnapps/ (LGPL-2.1-or-later)
//! `wpnapps.dll`: WinRT `Windows.UI.Notifications.ToastNotificationManager` and
//! `Windows.UI.Notifications.ToastNotification` activation factories.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IInspectable, IID_IUnknown,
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
// Constants and IIDs (<windows.ui.notifications.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// NotificationSetting
pub const NOTIFICATION_SETTING_ENABLED: i32 = 0;
pub const NOTIFICATION_SETTING_DISABLED_FOR_APPLICATION: i32 = 1;
pub const NOTIFICATION_SETTING_DISABLED_FOR_USER: i32 = 2;
pub const NOTIFICATION_SETTING_DISABLED_BY_GROUP_POLICY: i32 = 3;
pub const NOTIFICATION_SETTING_DISABLED_BY_MANIFEST: i32 = 4;

pub const IID_IToastNotificationManagerStatics: Guid =
    guid("50ac103f-d235-4598-bbef-98fe4d1a3ad4");
pub const IID_IToastNotificationManagerStatics2: Guid =
    guid("7ab93c52-0e48-4750-ba9d-1a4113981847");
pub const IID_IToastNotificationFactory: Guid = guid("04124b20-82c6-4229-b109-fd9ed4662b53");
pub const IID_IToastNotifier: Guid = guid("75927b93-03f3-41ec-91d3-6e5bac1b38e7");
pub const IID_IToastNotificationHistory: Guid = guid("5caddc63-01d3-4c97-986f-0533483fee14");

const CLASS_TOAST_MANAGER: &str = "Windows.UI.Notifications.ToastNotificationManager";
const CLASS_TOAST_NOTIFICATION: &str = "Windows.UI.Notifications.ToastNotification";
const CLASS_TOAST_NOTIFIER: &str = "Windows.UI.Notifications.ToastNotifier";
const CLASS_TOAST_HISTORY: &str = "Windows.UI.Notifications.ToastNotificationHistory";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_IToastNotificationManagerStatics,
            "IToastNotificationManagerStatics",
        );
        name_iid(
            IID_IToastNotificationManagerStatics2,
            "IToastNotificationManagerStatics2",
        );
        name_iid(IID_IToastNotificationFactory, "IToastNotificationFactory");
        name_iid(IID_IToastNotifier, "IToastNotifier");
        name_iid(IID_IToastNotificationHistory, "IToastNotificationHistory");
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
// IToastNotifier (non-agile, matching Wine 11.23 wpnapps/tests/wpnapps.c)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ToastNotifierObj {
    vtbl: *const usize,
    refs: AtomicU32,
    _app_id: String,
}

unsafe fn create_toast_notifier(app_id: String, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(ToastNotifierObj {
        vtbl: toast_notifier_vtbl(),
        refs: AtomicU32::new(1),
        _app_id: app_id,
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tn_qi(
    this: *mut ToastNotifierObj,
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
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IToastNotifier {
        tn_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn tn_add_ref(this: *mut ToastNotifierObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn tn_release(this: *mut ToastNotifierObj) -> u32 {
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

unsafe extern "win64" fn tn_get_iids(
    this: *mut ToastNotifierObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IToastNotifier], count_out, iids_out)
}

unsafe extern "win64" fn tn_get_runtime_class_name(
    this: *mut ToastNotifierObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_TOAST_NOTIFIER, class_name)
}

unsafe extern "win64" fn tn_get_trust_level(
    this: *mut ToastNotifierObj,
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

unsafe extern "win64" fn tn_show(
    _this: *mut ToastNotifierObj,
    _notification: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn tn_hide(
    _this: *mut ToastNotifierObj,
    _notification: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn tn_get_setting(
    this: *mut ToastNotifierObj,
    setting: *mut i32,
) -> HRESULT {
    if setting.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(setting, NOTIFICATION_SETTING_DISABLED_FOR_APPLICATION);
    S_OK
}

unsafe extern "win64" fn tn_add_to_schedule(
    _this: *mut ToastNotifierObj,
    _scheduled: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn tn_remove_from_schedule(
    _this: *mut ToastNotifierObj,
    _scheduled: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn tn_get_scheduled(
    _this: *mut ToastNotifierObj,
    notifications: *mut *mut c_void,
) -> HRESULT {
    write_null_out(notifications);
    E_NOTIMPL
}

fn toast_notifier_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tn_qi as *const () as usize,
            tn_add_ref as *const () as usize,
            tn_release as *const () as usize,
            tn_get_iids as *const () as usize,
            tn_get_runtime_class_name as *const () as usize,
            tn_get_trust_level as *const () as usize,
            tn_show as *const () as usize,
            tn_hide as *const () as usize,
            tn_get_setting as *const () as usize,
            tn_add_to_schedule as *const () as usize,
            tn_remove_from_schedule as *const () as usize,
            tn_get_scheduled as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IToastNotificationHistory
// ---------------------------------------------------------------------------

#[repr(C)]
struct ToastHistoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe fn create_toast_history(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(ToastHistoryObj {
        vtbl: toast_history_vtbl(),
        refs: AtomicU32::new(1),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn th_qi(
    this: *mut ToastHistoryObj,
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
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IToastNotificationHistory {
        th_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn th_add_ref(this: *mut ToastHistoryObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn th_release(this: *mut ToastHistoryObj) -> u32 {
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

unsafe extern "win64" fn th_get_iids(
    this: *mut ToastHistoryObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IToastNotificationHistory], count_out, iids_out)
}

unsafe extern "win64" fn th_get_runtime_class_name(
    this: *mut ToastHistoryObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_TOAST_HISTORY, class_name)
}

unsafe extern "win64" fn th_get_trust_level(
    this: *mut ToastHistoryObj,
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

unsafe extern "win64" fn th_remove_group(_this: *mut ToastHistoryObj, _group: usize) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_remove_group_with_id(
    _this: *mut ToastHistoryObj,
    _group: usize,
    _id: usize,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_remove_grouped_tag_with_id(
    _this: *mut ToastHistoryObj,
    _tag: usize,
    _group: usize,
    _id: usize,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_remove_grouped_tag(
    _this: *mut ToastHistoryObj,
    _tag: usize,
    _group: usize,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_remove(_this: *mut ToastHistoryObj, _tag: usize) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_clear(_this: *mut ToastHistoryObj) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn th_clear_with_id(_this: *mut ToastHistoryObj, _id: usize) -> HRESULT {
    E_NOTIMPL
}

fn toast_history_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            th_qi as *const () as usize,
            th_add_ref as *const () as usize,
            th_release as *const () as usize,
            th_get_iids as *const () as usize,
            th_get_runtime_class_name as *const () as usize,
            th_get_trust_level as *const () as usize,
            th_remove_group as *const () as usize,
            th_remove_group_with_id as *const () as usize,
            th_remove_grouped_tag_with_id as *const () as usize,
            th_remove_grouped_tag as *const () as usize,
            th_remove as *const () as usize,
            th_clear as *const () as usize,
            th_clear_with_id as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ToastNotificationManager Activation Factory (triple-vtable:
// IActivationFactory + IToastNotificationManagerStatics + Statics2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ToastManagerFactory {
    factory_vtbl: *const usize,
    statics1_vtbl: *const usize,
    statics2_vtbl: *const usize,
    refs: AtomicU32,
}

impl ToastManagerFactory {
    unsafe fn from_statics1(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics1_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_statics2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics2_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn tm_fac_qi(
    this: *mut ToastManagerFactory,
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
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IActivationFactory {
        tm_fac_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IToastNotificationManagerStatics {
        tm_fac_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics1_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    if iid == IID_IToastNotificationManagerStatics2 {
        tm_fac_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics2_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn tm_fac_add_ref(this: *mut ToastManagerFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn tm_fac_release(this: *mut ToastManagerFactory) -> u32 {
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

unsafe extern "win64" fn tm_fac_get_iids(
    this: *mut ToastManagerFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IToastNotificationManagerStatics,
            IID_IToastNotificationManagerStatics2,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn tm_fac_get_runtime_class_name(
    this: *mut ToastManagerFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_TOAST_MANAGER, class_name)
}

unsafe extern "win64" fn tm_fac_get_trust_level(
    this: *mut ToastManagerFactory,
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

unsafe extern "win64" fn tm_fac_activate_instance(
    _this: *mut ToastManagerFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn tm_s1_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    tm_fac_qi(ToastManagerFactory::from_statics1(iface), riid, ppv)
}
unsafe extern "win64" fn tm_s1_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tm_fac_add_ref(ToastManagerFactory::from_statics1(iface)) }
}
unsafe extern "win64" fn tm_s1_release(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tm_fac_release(ToastManagerFactory::from_statics1(iface)) }
}
unsafe extern "win64" fn tm_s1_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_iids(ToastManagerFactory::from_statics1(iface), count_out, iids_out)
}
unsafe extern "win64" fn tm_s1_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_runtime_class_name(ToastManagerFactory::from_statics1(iface), class_name)
}
unsafe extern "win64" fn tm_s1_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_trust_level(ToastManagerFactory::from_statics1(iface), trust_level)
}
unsafe extern "win64" fn tm_s1_create_toast_notifier(
    _iface: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn tm_s1_create_toast_notifier_with_id(
    iface: *mut c_void,
    app_id: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(out);
        return E_INVALIDARG;
    }
    create_toast_notifier(hstring_to_rust(app_id), out)
}
unsafe extern "win64" fn tm_s1_get_template_content(
    _iface: *mut c_void,
    _template_type: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn tm_s2_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    tm_fac_qi(ToastManagerFactory::from_statics2(iface), riid, ppv)
}
unsafe extern "win64" fn tm_s2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tm_fac_add_ref(ToastManagerFactory::from_statics2(iface)) }
}
unsafe extern "win64" fn tm_s2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tm_fac_release(ToastManagerFactory::from_statics2(iface)) }
}
unsafe extern "win64" fn tm_s2_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_iids(ToastManagerFactory::from_statics2(iface), count_out, iids_out)
}
unsafe extern "win64" fn tm_s2_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_runtime_class_name(ToastManagerFactory::from_statics2(iface), class_name)
}
unsafe extern "win64" fn tm_s2_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tm_fac_get_trust_level(ToastManagerFactory::from_statics2(iface), trust_level)
}
unsafe extern "win64" fn tm_s2_get_history(
    iface: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(out);
        return E_INVALIDARG;
    }
    create_toast_history(out)
}

fn tm_fac_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tm_fac_qi as *const () as usize,
            tm_fac_add_ref as *const () as usize,
            tm_fac_release as *const () as usize,
            tm_fac_get_iids as *const () as usize,
            tm_fac_get_runtime_class_name as *const () as usize,
            tm_fac_get_trust_level as *const () as usize,
            tm_fac_activate_instance as *const () as usize,
        ]
    })
}

fn tm_s1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tm_s1_qi as *const () as usize,
            tm_s1_add_ref as *const () as usize,
            tm_s1_release as *const () as usize,
            tm_s1_get_iids as *const () as usize,
            tm_s1_get_runtime_class_name as *const () as usize,
            tm_s1_get_trust_level as *const () as usize,
            tm_s1_create_toast_notifier as *const () as usize,
            tm_s1_create_toast_notifier_with_id as *const () as usize,
            tm_s1_get_template_content as *const () as usize,
        ]
    })
}

fn tm_s2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tm_s2_qi as *const () as usize,
            tm_s2_add_ref as *const () as usize,
            tm_s2_release as *const () as usize,
            tm_s2_get_iids as *const () as usize,
            tm_s2_get_runtime_class_name as *const () as usize,
            tm_s2_get_trust_level as *const () as usize,
            tm_s2_get_history as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ToastNotification Activation Factory (IActivationFactory + IToastNotificationFactory)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ToastNotifFactory {
    act_vtbl: *const usize,
    notif_fac_vtbl: *const usize,
    refs: AtomicU32,
}

impl ToastNotifFactory {
    unsafe fn from_notif_fac(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, notif_fac_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn tnf_act_qi(
    this: *mut ToastNotifFactory,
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
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IActivationFactory {
        tnf_act_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IToastNotificationFactory {
        tnf_act_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).notif_fac_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn tnf_act_add_ref(this: *mut ToastNotifFactory) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn tnf_act_release(this: *mut ToastNotifFactory) -> u32 {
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

unsafe extern "win64" fn tnf_act_get_iids(
    this: *mut ToastNotifFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_iids_out(
        &[IID_IActivationFactory, IID_IToastNotificationFactory],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn tnf_act_get_runtime_class_name(
    this: *mut ToastNotifFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_hstring_out(CLASS_TOAST_NOTIFICATION, class_name)
}

unsafe extern "win64" fn tnf_act_get_trust_level(
    this: *mut ToastNotifFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if trust_level.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn tnf_act_activate_instance(
    _this: *mut ToastNotifFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn tnf_nf_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    tnf_act_qi(ToastNotifFactory::from_notif_fac(iface), riid, ppv)
}
unsafe extern "win64" fn tnf_nf_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tnf_act_add_ref(ToastNotifFactory::from_notif_fac(iface)) }
}
unsafe extern "win64" fn tnf_nf_release(iface: *mut c_void) -> u32 {
    if iface.is_null() { 0 } else { tnf_act_release(ToastNotifFactory::from_notif_fac(iface)) }
}
unsafe extern "win64" fn tnf_nf_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tnf_act_get_iids(ToastNotifFactory::from_notif_fac(iface), count_out, iids_out)
}
unsafe extern "win64" fn tnf_nf_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tnf_act_get_runtime_class_name(ToastNotifFactory::from_notif_fac(iface), class_name)
}
unsafe extern "win64" fn tnf_nf_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() { return E_INVALIDARG; }
    tnf_act_get_trust_level(ToastNotifFactory::from_notif_fac(iface), trust_level)
}
unsafe extern "win64" fn tnf_nf_create_toast_notification(
    _iface: *mut c_void,
    _content: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

fn tnf_act_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tnf_act_qi as *const () as usize,
            tnf_act_add_ref as *const () as usize,
            tnf_act_release as *const () as usize,
            tnf_act_get_iids as *const () as usize,
            tnf_act_get_runtime_class_name as *const () as usize,
            tnf_act_get_trust_level as *const () as usize,
            tnf_act_activate_instance as *const () as usize,
        ]
    })
}

fn tnf_nf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tnf_nf_qi as *const () as usize,
            tnf_nf_add_ref as *const () as usize,
            tnf_nf_release as *const () as usize,
            tnf_nf_get_iids as *const () as usize,
            tnf_nf_get_runtime_class_name as *const () as usize,
            tnf_nf_get_trust_level as *const () as usize,
            tnf_nf_create_toast_notification as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported wpnapps.dll entry points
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
    let name = hstring_to_rust(class_id);
    if name == CLASS_TOAST_MANAGER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(ToastManagerFactory {
            factory_vtbl: tm_fac_vtbl(),
            statics1_vtbl: tm_s1_vtbl(),
            statics2_vtbl: tm_s2_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    if name == CLASS_TOAST_NOTIFICATION {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(ToastNotifFactory {
            act_vtbl: tnf_act_vtbl(),
            notif_fac_vtbl: tnf_nf_vtbl(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_IAgileObject};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn toast_notification_manager_and_history() {
        unsafe {
            let cname = rust_to_hstring(CLASS_TOAST_MANAGER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut s1: *mut c_void = std::ptr::null_mut();
            let mut s2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(factory, &IID_IToastNotificationManagerStatics, &mut s1),
                S_OK
            );
            assert_eq!(
                com_call_qi(factory, &IID_IToastNotificationManagerStatics2, &mut s2),
                S_OK
            );

            // CreateToastNotifierWithId (slot 7) returns non-agile IToastNotifier
            let aumid = rust_to_hstring("PortFactory.Test.App").unwrap();
            let mut notifier: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    s1,
                    7,
                    aumid as u64,
                    &mut notifier as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            WindowsDeleteString(aumid);
            assert!(!notifier.is_null());

            let mut agile: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(notifier, &IID_IAgileObject, &mut agile),
                E_NOINTERFACE
            );
            let mut setting: i32 = -1;
            assert_eq!(
                com_call_slot(notifier, 8, &mut setting as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(setting, NOTIFICATION_SETTING_DISABLED_FOR_APPLICATION);
            com_call_release(notifier);

            // IToastNotificationManagerStatics2::get_History (slot 6)
            let mut history: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(s2, 6, &mut history as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!history.is_null());
            com_call_release(history);

            com_call_release(s2);
            com_call_release(s1);
            com_call_release(factory);

            // ToastNotification factory
            let nname = rust_to_hstring(CLASS_TOAST_NOTIFICATION).unwrap();
            let mut nfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(nname, &mut nfac), S_OK);
            WindowsDeleteString(nname);
            let mut tnf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(nfac, &IID_IToastNotificationFactory, &mut tnf),
                S_OK
            );
            com_call_release(tnf);
            com_call_release(nfac);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_wpnapps_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("wpnapps.dll", name).is_some(),
                "missing wpnapps.dll export {name}"
            );
        }
    }
}
