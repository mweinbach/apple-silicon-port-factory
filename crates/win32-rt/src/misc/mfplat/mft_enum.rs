//! `IMFActivate` COM implementation and `MFTEnumEx` transform enumerator for `mfplat.dll`.

use std::ffi::c_void;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable, write_null_out, Guid,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use super::IID_IMFActivate;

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
const MFT_ENUM_TYPE_MASK: u32 = MFT_ENUM_FLAG_SYNCMFT
    | MFT_ENUM_FLAG_ASYNCMFT
    | MFT_ENUM_FLAG_HARDWARE
    | MFT_ENUM_FLAG_FIELDOFUSE
    | MFT_ENUM_FLAG_LOCALMFT
    | MFT_ENUM_FLAG_TRANSCODE_ONLY;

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
    Simple(ActivateFactory),
    WithAttrs(ActivateFactoryWithAttrs),
}

#[derive(Clone)]
pub(super) struct RegisteredMft {
    pub clsid: Guid,
    pub category: Guid,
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

struct LocalClassFactoryOwner(usize);
impl Drop for LocalClassFactoryOwner {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

#[derive(Clone)]
struct LocalMftEntry {
    factory_key: usize,
    _owner: Arc<LocalClassFactoryOwner>,
    mft: RegisteredMft,
}

fn local_mft_registry() -> &'static Mutex<Vec<LocalMftEntry>> {
    static REG: OnceLock<Mutex<Vec<LocalMftEntry>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register a process-local MFT `IClassFactory` so `MFTEnumEx` discovers it.
/// Based on Wine 11.23 `dlls/mfplat/main.c` `MFTRegisterLocal` (LGPL-2.1-or-later).
pub(super) unsafe fn mft_register_local(
    p_class_factory: *mut c_void,
    guid_category: *const Guid,
    psz_name: *const u16,
    flags: u32,
    c_input_types: u32,
    p_input_types: *const MftRegisterTypeInfo,
    c_output_types: u32,
    p_output_types: *const MftRegisterTypeInfo,
) -> HRESULT {
    if p_class_factory.is_null() || guid_category.is_null() {
        return E_INVALIDARG;
    }
    if (c_input_types > 0 && p_input_types.is_null())
        || (c_output_types > 0 && p_output_types.is_null())
    {
        return E_INVALIDARG;
    }
    let Some(cat) = read_guid(guid_category) else {
        return E_POINTER;
    };

    let mut inputs = Vec::with_capacity(c_input_types as usize);
    for i in 0..c_input_types as usize {
        match read_type_info(p_input_types.add(i)) {
            Ok(Some(ti)) => inputs.push(ti),
            Ok(None) => return E_INVALIDARG,
            Err(hr) => return hr,
        }
    }
    let mut outputs = Vec::with_capacity(c_output_types as usize);
    for i in 0..c_output_types as usize {
        match read_type_info(p_output_types.add(i)) {
            Ok(Some(ti)) => outputs.push(ti),
            Ok(None) => return E_INVALIDARG,
            Err(hr) => return hr,
        }
    }

    let friendly_name = if psz_name.is_null() {
        String::new()
    } else {
        crate::strings::read_wide_z(psz_name, 512)
    };

    com_call_add_ref(p_class_factory);
    let factory_key = p_class_factory as usize;
    let owner = Arc::new(LocalClassFactoryOwner(factory_key));
    let owner_cb = Arc::clone(&owner);
    let activate_fn: ActivateFactory = Arc::new(move |riid, ppv| {
        let cf = owner_cb.0 as *mut c_void;
        // IClassFactory::CreateInstance(NULL, riid, ppv) = slot 3
        unsafe { com_call_slot(cf, 3, 0, (riid as *const Guid) as u64, ppv as u64) }
    });

    let effective_flags = flags | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SYNCMFT;
    let entry = LocalMftEntry {
        factory_key,
        _owner: owner,
        mft: RegisteredMft {
            clsid: Guid::ZERO,
            category: cat,
            friendly_name,
            flags: effective_flags,
            input_types: inputs,
            output_types: outputs,
            factory: Some(activate_fn),
        },
    };
    local_mft_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(entry);
    S_OK
}

/// Unregister a previously registered local MFT `IClassFactory` (or all local MFTs when NULL).
/// Based on Wine 11.23 `dlls/mfplat/main.c` `MFTUnregisterLocal` (LGPL-2.1-or-later).
pub(super) unsafe fn mft_unregister_local(p_class_factory: *mut c_void) -> HRESULT {
    let mut removed = Vec::new();
    {
        let mut reg = local_mft_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if p_class_factory.is_null() {
            removed.extend(reg.drain(..));
        } else {
            let key = p_class_factory as usize;
            let mut i = 0;
            while i < reg.len() {
                if reg[i].factory_key == key {
                    removed.push(reg.remove(i));
                } else {
                    i += 1;
                }
            }
        }
    }
    drop(removed);
    S_OK
}

// ============================================================================
// IMFActivate (inherits IMFAttributes, slots 33..36)
// ============================================================================

struct ActivateState {
    factory: Option<ActivateFactoryKind>,
    /// Cached AddRef'd active COM instance (released on `ShutdownObject` or `Drop`, cleared on `DetachObject`).
    instance: usize,
}

#[repr(C)]
struct ActivateObj {
    hdr: AttrHeader,
    state: Mutex<ActivateState>,
}

impl Drop for ActivateObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let inst = st.instance;
        st.instance = 0;
        if inst != 0 {
            unsafe { com_call_release(inst as *mut c_void) };
        }
    }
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

    let (cached, factory) = {
        let st = a.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.instance != 0 {
            com_call_add_ref(st.instance as *mut c_void);
            (Some(st.instance), None)
        } else {
            (None, st.factory.clone())
        }
    };

    if let Some(inst) = cached {
        let hr = com_call_qi(inst as *mut c_void, &iid, ppv);
        com_call_release(inst as *mut c_void);
        return hr;
    }

    let Some(factory) = factory else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let mut created: *mut c_void = std::ptr::null_mut();
    let hr = match factory {
        ActivateFactoryKind::Simple(f) => f(&iid, &mut created),
        ActivateFactoryKind::WithAttrs(f) => f(this as *mut c_void, &iid, &mut created),
    };
    if hr < 0 || created.is_null() {
        return if hr < 0 { hr } else { CLASS_E_CLASSNOTAVAILABLE };
    }

    // Cache one reference on the IMFActivate so subsequent ActivateObject calls return the
    // same instance until DetachObject or ShutdownObject is invoked.
    let replaced = {
        let mut st = a.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.instance == 0 {
            com_call_add_ref(created);
            st.instance = created as usize;
            None
        } else {
            com_call_add_ref(st.instance as *mut c_void);
            Some(st.instance)
        }
    };
    if let Some(existing) = replaced {
        com_call_release(created);
        let qhr = com_call_qi(existing as *mut c_void, &iid, ppv);
        com_call_release(existing as *mut c_void);
        return qhr;
    }

    std::ptr::write_unaligned(ppv, created);
    S_OK
}

const IID_IMF_SHUTDOWN: Guid = guid("97ec2ea4-0dc0-433c-8f1f-b08d4717bc33");

unsafe extern "win64" fn act_shutdown_object(this: usize) -> HRESULT {
    let Some(a) = act_ref(this) else {
        return E_INVALIDARG;
    };
    let inst = {
        let mut st = a.state.lock().unwrap_or_else(|e| e.into_inner());
        let p = st.instance;
        st.instance = 0;
        p
    };
    if inst != 0 {
        let mut sd: *mut c_void = std::ptr::null_mut();
        if com_call_qi(inst as *mut c_void, &IID_IMF_SHUTDOWN, &mut sd) == S_OK && !sd.is_null() {
            // IMFShutdown::Shutdown is vtable slot 3.
            let _ = com_call_slot(sd, 3, 0, 0, 0);
            com_call_release(sd);
        }
        com_call_release(inst as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn act_detach_object(this: usize) -> HRESULT {
    let Some(a) = act_ref(this) else {
        return E_INVALIDARG;
    };
    let inst = {
        let mut st = a.state.lock().unwrap_or_else(|e| e.into_inner());
        let p = st.instance;
        st.instance = 0;
        p
    };
    if inst != 0 {
        com_call_release(inst as *mut c_void);
    }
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

pub(crate) unsafe fn create_activate_with_attrs_factory(
    factory: ActivateFactoryWithAttrs,
) -> *mut c_void {
    let obj = Box::new(ActivateObj {
        hdr: AttrHeader {
            vtbl: activate_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        state: Mutex::new(ActivateState {
            factory: Some(ActivateFactoryKind::WithAttrs(factory)),
            instance: 0,
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

unsafe fn create_mft_activate(entry: &RegisteredMft) -> *mut c_void {
    let obj = Box::new(ActivateObj {
        hdr: AttrHeader {
            vtbl: activate_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        state: Mutex::new(ActivateState {
            factory: entry.factory.clone().map(ActivateFactoryKind::Simple),
            instance: 0,
        }),
    });
    let raw = Box::into_raw(obj) as *mut c_void;
    // Populate standard MFT attributes via IMFAttributes vtable slots:
    // SetUINT32 = slot 21, SetGUID = slot 24, SetString = slot 25.
    let _ = com_call_slot(
        raw,
        24,
        (&MFT_TRANSFORM_CLSID_ATTRIBUTE as *const Guid) as u64,
        (&entry.clsid as *const Guid) as u64,
        0,
    );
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
    let zero = Guid::default();
    list.iter().any(|t| {
        let major_ok = filter.guid_major_type == zero || t.guid_major_type == filter.guid_major_type;
        let sub_ok = filter.guid_subtype == zero || t.guid_subtype == filter.guid_subtype;
        major_ok && sub_ok
    })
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

    // Per Microsoft Learn MFTEnumEx: if none of the MFT type bits are set, default to SYNCMFT.
    let type_mask = if (flags & MFT_ENUM_TYPE_MASK) == 0 {
        MFT_ENUM_FLAG_SYNCMFT
    } else {
        flags & MFT_ENUM_TYPE_MASK
    };

    let mut matches: Vec<RegisteredMft> = {
        let reg = mft_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.iter()
            .filter(|e| {
                e.category == cat
                    && (e.flags & type_mask) != 0
                    && in_filter.as_ref().is_none_or(|f| type_matches(&e.input_types, f))
                    && out_filter.as_ref().is_none_or(|f| type_matches(&e.output_types, f))
            })
            .cloned()
            .collect()
    };
    {
        let local_reg = local_mft_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for entry in local_reg.iter() {
            let e = &entry.mft;
            if e.category == cat
                && (e.flags & type_mask) != 0
                && in_filter.as_ref().is_none_or(|f| type_matches(&e.input_types, f))
                && out_filter.as_ref().is_none_or(|f| type_matches(&e.output_types, f))
            {
                matches.push(e.clone());
            }
        }
    }

    if matches.is_empty() {
        return S_OK;
    }

    let byte_len = match matches.len().checked_mul(std::mem::size_of::<*mut c_void>()) {
        Some(n) => n,
        None => return E_OUTOFMEMORY,
    };
    let arr = CoTaskMemAlloc(byte_len) as *mut *mut c_void;
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, entry) in matches.iter().enumerate() {
        let act = create_mft_activate(entry);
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
