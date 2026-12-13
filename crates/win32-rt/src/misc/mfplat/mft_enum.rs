//! `IMFActivate` COM implementation and `MFTEnumEx` transform enumerator for `mfplat.dll`.
//! Local registration, enumeration flags, and CLSID activation adapted from
//! Wine 12.0-rc2 `dlls/mfplat/main.c`, Copyright 2014 Austin English, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_slot, guid, read_guid,
    register_vtable, write_null_out, ComPtr, Guid,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use super::IID_IMFActivate;

const HRESULT_NOT_FOUND: HRESULT = 0x8007_0490u32 as HRESULT;
const IID_IMF_TRANSFORM: Guid = guid("bf94c121-5b05-4e6f-8000-ba598961414d");
pub const MFT_ENUM_ADAPTER_LUID: Guid = guid("1d39518c-e220-4da8-a07f-ba172552d6b1");
pub const MFT_PROCESS_LOCAL_ATTRIBUTE: Guid = guid("543186e4-4649-4e65-b588-4aa352aff379");
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// Standard MFT attribute GUIDs (mfapi.h).
pub const MFT_FRIENDLY_NAME_ATTRIBUTE: Guid = guid("314ffbae-5b41-4c95-9c19-4e7d586face3");
pub const MF_TRANSFORM_CATEGORY_ATTRIBUTE: Guid = guid("ceabba49-506d-4757-a6ff-66c184987e4e");
pub const MFT_TRANSFORM_CLSID_ATTRIBUTE: Guid = guid("6821c42b-65a4-4e82-99bc-9a88205ecd0c");
pub const MF_TRANSFORM_FLAGS_ATTRIBUTE: Guid = guid("9359bb7e-6275-46c4-a025-1c01e45f1a86");

// MFT_ENUM_FLAG values (mfapi.h).
pub const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x0000_0001;
pub const MFT_ENUM_FLAG_ASYNCMFT: u32 = 0x0000_0002;
pub const MFT_ENUM_FLAG_HARDWARE: u32 = 0x0000_0004;
pub const MFT_ENUM_FLAG_FIELDOFUSE: u32 = 0x0000_0008;
pub const MFT_ENUM_FLAG_LOCALMFT: u32 = 0x0000_0010;
pub const MFT_ENUM_FLAG_TRANSCODE_ONLY: u32 = 0x0000_0020;
const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x0000_0040;
const MFT_MODELS: u32 = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_HARDWARE;

fn with_default_model(flags: u32) -> u32 {
    if flags & MFT_MODELS == 0 {
        flags | MFT_ENUM_FLAG_SYNCMFT
    } else {
        flags
    }
}

/// `MFT_REGISTER_TYPE_INFO` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MftRegisterTypeInfo {
    pub guid_major_type: Guid,
    pub guid_subtype: Guid,
}

const _: () = assert!(std::mem::size_of::<MftRegisterTypeInfo>() == 32);

pub type ActivateFactory =
    Arc<dyn Fn(&Guid, *mut *mut c_void) -> HRESULT + Send + Sync + 'static>;

pub type ActivateFactoryWithAttrs =
    Arc<dyn Fn(*mut c_void, &Guid, *mut *mut c_void) -> HRESULT + Send + Sync + 'static>;

#[derive(Clone)]
enum ActivateFactoryKind {
    Transform,
    LocalTransform(ActivateFactory),
    Simple(ActivateFactory),
    WithAttrs(ActivateFactoryWithAttrs),
}

impl ActivateFactoryKind {
    fn is_transform(&self) -> bool {
        matches!(self, Self::Transform | Self::LocalTransform(_))
    }
}

#[derive(Clone)]
pub(super) struct RegisteredMft {
    pub clsid: Guid,
    pub category: Guid,
    pub adapter_luid: Option<[u8; 8]>,
    pub friendly_name: String,
    pub flags: u32,
    pub input_types: Vec<MftRegisterTypeInfo>,
    pub output_types: Vec<MftRegisterTypeInfo>,
    pub factory: Option<ActivateFactory>,
}

fn mft_registry() -> &'static Mutex<Vec<RegisteredMft>> {
    static REG: OnceLock<Mutex<Vec<RegisteredMft>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalKey {
    Factory(usize),
    Clsid(Guid),
}

struct LocalMftEntry {
    key: LocalKey,
    mft: RegisteredMft,
}

fn local_mft_registry() -> &'static Mutex<Vec<LocalMftEntry>> {
    static REG: OnceLock<Mutex<Vec<LocalMftEntry>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

fn copy_types(
    count: u32,
    ptr: *const MftRegisterTypeInfo,
) -> Result<Vec<MftRegisterTypeInfo>, HRESULT> {
    if count != 0 && ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut types = Vec::new();
    for index in 0..count as usize {
        let ty = read_type_info(ptr.wrapping_add(index))?.ok_or(E_INVALIDARG)?;
        types.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        types.push(ty);
    }
    Ok(types)
}

pub(super) unsafe fn mft_register_local(
    class_factory: *mut c_void,
    clsid: *const Guid,
    category: *const Guid,
    name: *const u16,
    flags: u32,
    input_count: u32,
    input: *const MftRegisterTypeInfo,
    output_count: u32,
    output: *const MftRegisterTypeInfo,
) -> HRESULT {
    let Some(category) = read_guid(category) else {
        return E_INVALIDARG;
    };
    let key = if !class_factory.is_null() {
        LocalKey::Factory(class_factory as usize)
    } else if let Some(id) = read_guid(clsid) {
        LocalKey::Clsid(id)
    } else {
        return crate::types::E_FAIL;
    };
    let input_types = match copy_types(input_count, input) {
        Ok(types) => types,
        Err(hr) => return hr,
    };
    let output_types = match copy_types(output_count, output) {
        Ok(types) => types,
        Err(hr) => return hr,
    };
    let friendly_name = if name.is_null() {
        String::new()
    } else {
        crate::strings::read_wide_z(name, 32768)
    };
    let (clsid, factory) = match key {
        LocalKey::Clsid(id) => (id, None),
        LocalKey::Factory(_) => {
            let Some(owner) = ComPtr::retain(class_factory) else {
                return E_INVALIDARG;
            };
            let factory: ActivateFactory = Arc::new(move |riid, ppv| {
                // IClassFactory::CreateInstance(NULL, riid, ppv)
                unsafe {
                    com_call_slot(
                        owner.as_ptr(),
                        3,
                        0,
                        (riid as *const Guid) as u64,
                        ppv as u64,
                    )
                }
            });
            (Guid::ZERO, Some(factory))
        }
    };
    let entry = LocalMftEntry {
        key,
        mft: RegisteredMft {
            clsid,
            category,
            // Neither process-local registration ABI carries adapter
            // affinity. A hardware flag by itself does not identify a GPU.
            adapter_luid: None,
            friendly_name,
            flags: with_default_model(flags),
            input_types,
            output_types,
            factory,
        },
    };
    // A change to one registration must not evict unrelated CLSIDs just
    // because both have null IClassFactory pointers.
    let previous = {
        let mut registry = local_mft_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if registry.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        let previous = registry
            .iter()
            .position(|item| item.key == key)
            .map(|i| registry.remove(i));
        registry.push(entry);
        previous
    };
    drop(previous); // May invoke a guest IClassFactory::Release.
    S_OK
}

fn unregister_local(key: Option<LocalKey>) -> HRESULT {
    let mut registry = local_mft_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(key) = key {
        let Some(index) = registry.iter().position(|item| item.key == key) else {
            return HRESULT_NOT_FOUND;
        };
        let removed = registry.remove(index);
        drop(registry);
        drop(removed);
    } else {
        let removed = std::mem::take(&mut *registry);
        drop(registry);
        drop(removed);
    }
    S_OK
}

pub(super) fn mft_unregister_local(factory: *mut c_void) -> HRESULT {
    unregister_local((!factory.is_null()).then_some(LocalKey::Factory(factory as usize)))
}

pub(super) fn mft_unregister_local_by_clsid(clsid: Guid) -> HRESULT {
    unregister_local(Some(LocalKey::Clsid(clsid)))
}

// ============================================================================
// IMFActivate (inherits IMFAttributes, slots 33..36)
// ============================================================================

#[repr(C)]
struct ActivateObj {
    hdr: AttrHeader,
    factory: ActivateFactoryKind,
    // Arc pins the COM reference across callbacks without running guest
    // AddRef or Release under the activation mutex.
    instance: Mutex<Option<Arc<ComPtr>>>,
}

#[inline]
unsafe fn act_ref<'a>(this: usize) -> Option<&'a ActivateObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const ActivateObj))
    }
}

unsafe extern "win64" fn act_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFActivate))
}

unsafe extern "win64" fn act_activate_object(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(a) = act_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };

    let cached = a.instance.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(instance) = cached {
        return com_call_qi(instance.as_ptr(), &iid, ppv);
    }

    let mut created = std::ptr::null_mut();
    let hr = match &a.factory {
        ActivateFactoryKind::Simple(f) => f(&iid, &mut created),
        ActivateFactoryKind::LocalTransform(f) => {
            let hr = f(&IID_IMF_TRANSFORM, &mut created);
            if hr < 0 || created.is_null() {
                return super::MF_E_INVALIDREQUEST;
            }
            hr
        }
        ActivateFactoryKind::WithAttrs(f) => f(this as *mut c_void, &iid, &mut created),
        ActivateFactoryKind::Transform => {
            let mut clsid = Guid::ZERO;
            let hr = com_call_slot(
                this as *mut c_void,
                10,
                (&MFT_TRANSFORM_CLSID_ATTRIBUTE as *const Guid) as u64,
                (&mut clsid as *mut Guid) as u64,
                0,
            );
            if hr < 0 {
                return hr;
            }
            let hr = crate::misc::ole32::CoCreateInstance(
                (&clsid as *const Guid).cast(),
                std::ptr::null_mut(),
                1, // CLSCTX_INPROC_SERVER
                (&IID_IMF_TRANSFORM as *const Guid).cast(),
                &mut created,
            );
            if hr < 0 || created.is_null() {
                return super::MF_E_INVALIDREQUEST;
            }
            hr
        }
    };
    if hr < 0 {
        return hr;
    }
    let Some(created) = ComPtr::from_raw(created) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let created = Arc::new(created);
    let active = {
        let mut cache = a.instance.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(cache.get_or_insert_with(|| Arc::clone(&created)))
    };
    if a.factory.is_transform() || !Arc::ptr_eq(&created, &active) {
        // Transforms are always instantiated as IMFTransform. Query the
        // requested interface on the same object even on the first call.
        return com_call_qi(active.as_ptr(), &iid, ppv);
    }
    com_call_add_ref(active.as_ptr());
    ppv.write_unaligned(active.as_ptr());
    S_OK
}

unsafe extern "win64" fn act_shutdown_object(this: usize) -> HRESULT {
    let Some(a) = act_ref(this) else {
        return E_INVALIDARG;
    };
    let instance = a.instance.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(instance) = instance {
        if !a.factory.is_transform() {
            if let Ok(shutdown) = instance.query_interface(&super::IID_IMFShutdown) {
                let _ = com_call_slot(shutdown.as_ptr(), 3, 0, 0, 0);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn act_detach_object(this: usize) -> HRESULT {
    let Some(a) = act_ref(this) else {
        return E_INVALIDARG;
    };
    let instance = a.instance.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(instance);
    S_OK
}

pub(super) fn activate_vtable() -> &'static [usize; 36] {
    static VTBL: OnceLock<[usize; 36]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<ActivateObj>(act_qi as *const () as usize);
        let mut full = [0usize; 36];
        full[..33].copy_from_slice(&base);
        full[33] = act_activate_object as *const () as usize;
        full[34] = act_shutdown_object as *const () as usize;
        full[35] = act_detach_object as *const () as usize;
        register_vtable(full)
    })
}

fn create_activate(factory: ActivateFactoryKind) -> *mut c_void {
    let obj = Box::new(ActivateObj {
        hdr: AttrHeader {
            vtbl: activate_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        factory,
        instance: Mutex::new(None),
    });
    Box::into_raw(obj).cast()
}

pub(crate) unsafe fn create_activate_with_attrs_factory(
    factory: ActivateFactoryWithAttrs,
) -> *mut c_void {
    create_activate(ActivateFactoryKind::WithAttrs(factory))
}

pub(super) unsafe fn create_transform_activate(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(create_activate(ActivateFactoryKind::Transform));
    S_OK
}

unsafe fn create_mft_activate(entry: &RegisteredMft, local: bool) -> *mut c_void {
    let raw = create_activate(match &entry.factory {
        Some(f) if local => ActivateFactoryKind::LocalTransform(Arc::clone(f)),
        Some(f) => ActivateFactoryKind::Simple(Arc::clone(f)),
        None => ActivateFactoryKind::Transform,
    });
    if local {
        let _ = com_call_slot(
            raw,
            21,
            (&MFT_PROCESS_LOCAL_ATTRIBUTE as *const Guid) as u64,
            1,
            0,
        );
    }
    if let Some(adapter) = &entry.adapter_luid {
        let _ = com_call_slot(
            raw,
            26,
            (&MFT_ENUM_ADAPTER_LUID as *const Guid) as u64,
            adapter.as_ptr() as u64,
            adapter.len() as u64,
        );
    }
    if !local || entry.factory.is_none() {
        let _ = com_call_slot(
            raw,
            24,
            (&MFT_TRANSFORM_CLSID_ATTRIBUTE as *const Guid) as u64,
            (&entry.clsid as *const Guid) as u64,
            0,
        );
    }
    let _ = com_call_slot(
        raw,
        24,
        (&MF_TRANSFORM_CATEGORY_ATTRIBUTE as *const Guid) as u64,
        (&entry.category as *const Guid) as u64,
        0,
    );
    let _ = com_call_slot(
        raw,
        21,
        (&MF_TRANSFORM_FLAGS_ATTRIBUTE as *const Guid) as u64,
        entry.flags as u64,
        0,
    );
    let name_w = crate::strings::to_wide_z(&entry.friendly_name);
    let _ = com_call_slot(
        raw,
        25,
        (&MFT_FRIENDLY_NAME_ATTRIBUTE as *const Guid) as u64,
        name_w.as_ptr() as u64,
        0,
    );
    raw
}

// ============================================================================
// MFTEnumEx
// ============================================================================

fn type_matches(list: &[MftRegisterTypeInfo], filter: &MftRegisterTypeInfo) -> bool {
    // Wine's mft_is_type_info_match compares both GUIDs byte-for-byte.
    // Only a null type-info pointer means no restriction.
    list.contains(filter)
}

fn read_type_info(ptr: *const MftRegisterTypeInfo) -> Result<Option<MftRegisterTypeInfo>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let mut raw = [0u8; 32];
    if !crate::crash::safe_read(ptr as usize as u64, &mut raw) {
        return Err(E_POINTER);
    }
    let major = Guid::from_bytes(raw[0..16].try_into().unwrap());
    let sub = Guid::from_bytes(raw[16..32].try_into().unwrap());
    Ok(Some(MftRegisterTypeInfo {
        guid_major_type: major,
        guid_subtype: sub,
    }))
}

pub(super) unsafe fn mft_enum_ex(
    guid_category: *const Guid,
    flags: u32,
    p_input_type: *const MftRegisterTypeInfo,
    p_output_type: *const MftRegisterTypeInfo,
    ppp_mft_activate: *mut *mut *mut c_void,
    pnum_mft_activate: *mut u32,
) -> HRESULT {
    mft_enum2(
        guid_category,
        flags,
        p_input_type,
        p_output_type,
        std::ptr::null_mut(),
        ppp_mft_activate,
        pnum_mft_activate,
    )
}

// The SDK specifies an 8-byte LUID blob and requires hardware enumeration
// whenever the caller requests a particular adapter.
// https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mftenum2
unsafe fn requested_adapter(
    attributes: *mut c_void,
    flags: u32,
) -> Result<Option<[u8; 8]>, HRESULT> {
    if attributes.is_null() {
        return Ok(None);
    }
    let mut data = std::ptr::null_mut::<u8>();
    let mut size = 0u32;
    let hr = com_call_slot(
        attributes,
        16, // IMFAttributes::GetAllocatedBlob
        (&MFT_ENUM_ADAPTER_LUID as *const Guid) as u64,
        (&mut data as *mut *mut u8) as u64,
        (&mut size as *mut u32) as u64,
    );
    if hr == super::MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    if hr < 0 {
        return Err(if hr == super::MF_E_INVALIDTYPE {
            E_INVALIDARG
        } else {
            hr
        });
    }
    let result = if flags & MFT_ENUM_FLAG_HARDWARE == 0 || size != 8 || data.is_null() {
        Err(E_INVALIDARG)
    } else {
        Ok(Some(data.cast::<[u8; 8]>().read_unaligned()))
    };
    CoTaskMemFree(data.cast());
    result
}

pub(super) unsafe fn mft_enum2(
    guid_category: *const Guid,
    flags: u32,
    p_input_type: *const MftRegisterTypeInfo,
    p_output_type: *const MftRegisterTypeInfo,
    attributes: *mut c_void,
    ppp_mft_activate: *mut *mut *mut c_void,
    pnum_mft_activate: *mut u32,
) -> HRESULT {
    if !ppp_mft_activate.is_null() {
        std::ptr::write_unaligned(ppp_mft_activate, std::ptr::null_mut());
    }
    if !pnum_mft_activate.is_null() {
        std::ptr::write_unaligned(pnum_mft_activate, 0);
    }
    if ppp_mft_activate.is_null() || pnum_mft_activate.is_null() {
        return E_POINTER;
    }
    if guid_category.is_null() {
        return E_INVALIDARG;
    }
    let mut cat_raw = [0u8; 16];
    if !crate::crash::safe_read(guid_category as usize as u64, &mut cat_raw) {
        return E_POINTER;
    }
    let cat = Guid::from_bytes(cat_raw);
    let in_filter = match read_type_info(p_input_type) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let out_filter = match read_type_info(p_output_type) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    let adapter = match requested_adapter(attributes, flags) {
        Ok(adapter) => adapter,
        Err(hr) => return hr,
    };
    let flags = with_default_model(if flags == 0 {
        MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER
    } else {
        flags
    });
    let matches_filter = |entry: &RegisteredMft| {
        entry.category == cat
            && adapter.is_none_or(|luid| {
                entry.flags & MFT_ENUM_FLAG_HARDWARE != 0 && entry.adapter_luid == Some(luid)
            })
            && with_default_model(entry.flags) & flags & MFT_MODELS != 0
            && entry.flags & !flags & (MFT_ENUM_FLAG_FIELDOFUSE | MFT_ENUM_FLAG_TRANSCODE_ONLY) == 0
            && in_filter
                .as_ref()
                .is_none_or(|f| type_matches(&entry.input_types, f))
            && out_filter
                .as_ref()
                .is_none_or(|f| type_matches(&entry.output_types, f))
    };
    let mut matches: Vec<(RegisteredMft, bool)> = {
        let registry = mft_registry().lock().unwrap_or_else(|e| e.into_inner());
        registry
            .iter()
            .filter(|entry| matches_filter(entry))
            .map(|entry| (entry.clone(), false))
            .collect()
    };
    if flags & MFT_ENUM_FLAG_LOCALMFT != 0 {
        let registry = local_mft_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        matches.extend(
            registry
                .iter()
                .filter(|entry| matches_filter(&entry.mft))
                .map(|entry| (entry.mft.clone(), true)),
        );
    }

    if matches.is_empty() {
        return S_OK;
    }
    if flags & MFT_ENUM_FLAG_SORTANDFILTER != 0 {
        // Preserve registration order within each group.
        matches.sort_by_key(|(_, local)| !*local);
    }

    let byte_len = match matches
        .len()
        .checked_mul(std::mem::size_of::<*mut c_void>())
    {
        Some(n) => n,
        None => return E_OUTOFMEMORY,
    };
    let arr = CoTaskMemAlloc(byte_len) as *mut *mut c_void;
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, (entry, local)) in matches.iter().enumerate() {
        let act = create_mft_activate(entry, *local);
        std::ptr::write_unaligned(arr.add(i), act);
    }
    std::ptr::write_unaligned(ppp_mft_activate, arr);
    std::ptr::write_unaligned(pnum_mft_activate, matches.len() as u32);
    S_OK
}

#[allow(dead_code)]
pub(super) fn register_test_mft(entry: RegisteredMft) {
    mft_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(entry);
}

#[allow(dead_code)]
pub(super) fn unregister_test_mft(clsid: &Guid) {
    mft_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|e| &e.clsid != clsid);
}
