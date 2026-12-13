//! `IMFActivate` COM implementation and `MFTEnumEx` transform enumerator for `mfplat.dll`.
//! Registration, registry queries, plug-in ordering, and CLSID activation adapted from
//! Wine 12.0-rc2 `dlls/mfplat/main.c`, Copyright 2014 Austin English, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::advapi32::{
    RegCloseKey, RegCreateKeyW, RegDeleteKeyW, RegEnumKeyExW, RegOpenKeyW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::com::{
    com_call_add_ref, com_call_qi, com_call_slot, guid, read_guid,
    register_vtable, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::ole32::{parse_guid_str, CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::{read_wide_units_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::err::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_OK};

use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore, AttributeBlob};
use super::IID_IMFActivate;

const HRESULT_NO_MORE_ITEMS: HRESULT = 0x8007_0103u32 as HRESULT;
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

const MFT_CODEC_MERIT_ATTRIBUTE: Guid = guid("88a7cb15-7b07-4a34-9128-e64c6703c4d3");
const MFT_INPUT_TYPES: Guid = guid("4276c9b1-759d-4bf3-9cd0-0d723d138f96");
const MFT_OUTPUT_TYPES: Guid = guid("8eae8cf3-a44f-4306-ba5c-bf5dda242818");

// MFT_ENUM_FLAG values (mfapi.h).
pub const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x0000_0001;
pub const MFT_ENUM_FLAG_ASYNCMFT: u32 = 0x0000_0002;
pub const MFT_ENUM_FLAG_HARDWARE: u32 = 0x0000_0004;
pub const MFT_ENUM_FLAG_FIELDOFUSE: u32 = 0x0000_0008;
pub const MFT_ENUM_FLAG_LOCALMFT: u32 = 0x0000_0010;
pub const MFT_ENUM_FLAG_TRANSCODE_ONLY: u32 = 0x0000_0020;
const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x0000_0040;
// The three policy modes in mfapi.h also include SORTANDFILTER. Test
// only their distinct bits so ordinary sorting and ALL remain usable.
// APPROVED_ONLY = 0xc0, WEB_ONLY = 0x140, WEB_ONLY_EDGEMODE = 0x240.
const MFT_RESTRICTED_POLICY_BITS: u32 = 0x80 | 0x100 | 0x200;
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

impl RegisteredMft {
    fn matches(
        &self,
        flags: u32,
        input: Option<&MftRegisterTypeInfo>,
        output: Option<&MftRegisterTypeInfo>,
    ) -> bool {
        with_default_model(self.flags) & flags & MFT_MODELS != 0
            && self.flags & !flags & (MFT_ENUM_FLAG_FIELDOFUSE | MFT_ENUM_FLAG_TRANSCODE_ONLY) == 0
            && input.is_none_or(|f| type_matches(&self.input_types, f))
            && output.is_none_or(|f| type_matches(&self.output_types, f))
    }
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
    // Registry values and IMFAttributes::SetBlob both take UINT32 byte
    // counts, including for process-local registrations. Reject overflow
    // before reading the first record from the guest.
    count
        .checked_mul(std::mem::size_of::<MftRegisterTypeInfo>() as u32)
        .ok_or(E_INVALIDARG)?;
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

// Machine registrations use the runtime's virtual HKCR. As on Windows, one
// CLSID owns the metadata and may appear under several category keys. The
// separate MFTRegisterLocal list is never consulted by MFTGetInfo or MFTEnum.
const TRANSFORMS: &str = r"MediaFoundation\Transforms";
const CATEGORIES: &str = r"MediaFoundation\Transforms\Categories";
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const HR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;

fn registry_name(id: Guid) -> String {
    let braced = unsafe { crate::misc::guid_string(id.to_bytes().as_ptr()) };
    braced[1..37].to_ascii_lowercase()
}

fn registry_status(status: u32) -> Result<(), HRESULT> {
    if status == 0 {
        Ok(())
    } else {
        Err((0x8007_0000 | (status & 0xffff)) as HRESULT)
    }
}

struct TransformKey(HANDLE);

impl Drop for TransformKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl TransformKey {
    fn open(path: &str, create: bool) -> Result<Self, HRESULT> {
        let mut key = null_mut();
        let path = to_wide_z(path);
        let status = unsafe {
            if create {
                RegCreateKeyW(HKCR, path.as_ptr(), &mut key)
            } else {
                RegOpenKeyW(HKCR, path.as_ptr(), &mut key)
            }
        };
        registry_status(status)?;
        Ok(Self(key))
    }

    fn delete(path: &str) -> Result<(), HRESULT> {
        let status = unsafe { RegDeleteKeyW(HKCR, to_wide_z(path).as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        registry_status(status)
    }

    fn guid_subkeys(&self) -> Result<Vec<Guid>, HRESULT> {
        let mut entries = Vec::new();
        let mut name = [0u16; 37];
        for index in 0..=u32::MAX {
            let mut size = name.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &mut size,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            match status {
                ERROR_NO_MORE_ITEMS => break,
                ERROR_MORE_DATA => continue, // Not a GUID.
                _ => registry_status(status)?,
            }
            if size != 36 {
                continue;
            }
            let text = String::from_utf16_lossy(&name[..36]);
            if let Some(raw) = parse_guid_str(&text) {
                entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                entries.push(Guid::from_bytes(raw));
            }
        }
        Ok(entries)
    }

    fn write(&self, name: &str, kind: u32, data: &[u8]) -> Result<(), HRESULT> {
        let size = u32::try_from(data.len()).map_err(|_| E_INVALIDARG)?;
        registry_status(unsafe {
            RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                kind,
                data.as_ptr(),
                size,
            )
        })
    }

    fn read(&self, name: &str, kind: u32) -> Result<Vec<u8>, HRESULT> {
        let name = to_wide_z(name);
        let mut ty = 0;
        let mut size = 0;
        let mut bytes = Vec::<u8>::new();
        loop {
            let data = if bytes.is_empty() {
                null_mut()
            } else {
                bytes.as_mut_ptr()
            };
            let status = unsafe {
                RegQueryValueExW(self.0, name.as_ptr(), null_mut(), &mut ty, data, &mut size)
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(Vec::new());
            }
            if status != ERROR_MORE_DATA {
                registry_status(status)?;
                if ty != kind {
                    return Ok(Vec::new());
                }
                if size as usize <= bytes.len() {
                    bytes.truncate(size as usize);
                    return Ok(bytes);
                }
            }
            let target = size as usize;
            if target <= bytes.len() {
                return Err(E_FAIL);
            }
            bytes
                .try_reserve_exact(target - bytes.len())
                .map_err(|_| E_OUTOFMEMORY)?;
            bytes.resize(target, 0);
        }
    }

    fn name(&self) -> Result<Vec<u16>, HRESULT> {
        let data = self.read("", REG_SZ)?;
        let mut name = Vec::new();
        if data.len() % 2 == 0 && !data.is_empty() {
            name.try_reserve_exact(data.len() / 2 + 1)
                .map_err(|_| E_OUTOFMEMORY)?;
            for pair in data.chunks_exact(2) {
                let c = u16::from_le_bytes([pair[0], pair[1]]);
                if c == 0 {
                    break;
                }
                name.push(c);
            }
            name.push(0);
        }
        Ok(name)
    }

    fn types(&self, name: &str) -> Result<Vec<MftRegisterTypeInfo>, HRESULT> {
        let data = self.read(name, REG_BINARY)?;
        let mut types = Vec::new();
        let stride = std::mem::size_of::<MftRegisterTypeInfo>();
        if data.len() % stride == 0 {
            types
                .try_reserve_exact(data.len() / stride)
                .map_err(|_| E_OUTOFMEMORY)?;
            for record in data.chunks_exact(stride) {
                // The two GUIDs contain no padding and permit any bit pattern.
                types.push(unsafe {
                    record
                        .as_ptr()
                        .cast::<MftRegisterTypeInfo>()
                        .read_unaligned()
                });
            }
        }
        Ok(types)
    }
}

fn registered_types_bytes(types: &[MftRegisterTypeInfo]) -> &[u8] {
    // MFT_REGISTER_TYPE_INFO consists of two adjacent 16-byte GUIDs.
    unsafe { std::slice::from_raw_parts(types.as_ptr().cast(), std::mem::size_of_val(types)) }
}

struct MftSelection {
    entry: RegisteredMft,
    local: bool,
    // This is the untrusted registry value used for enumeration. It is
    // not a certificate or a verification of a hardware codec's merit.
    merit: Option<u32>,
}

fn decode_attributes(bytes: &[u8]) -> Result<ComPtr, HRESULT> {
    unsafe {
        let mut attrs = null_mut();
        let hr = super::MFCreateAttributes(&mut attrs, 0);
        if hr < 0 {
            return Err(hr);
        }
        let attrs = ComPtr::from_raw(attrs).ok_or(E_OUTOFMEMORY)?;
        if !bytes.is_empty() {
            let hr = super::MFInitAttributesFromBlob(
                attrs.as_ptr(),
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            if hr < 0 {
                return Err(hr);
            }
        }
        Ok(attrs)
    }
}

fn registered_entries(category: Guid, include_metadata: bool) -> Result<Vec<MftSelection>, HRESULT> {
    let key = TransformKey::open(&format!(r"{CATEGORIES}\{}", registry_name(category)), false)?;
    let mut entries = Vec::new();
    for clsid in key.guid_subkeys()? {
        let key =
            match TransformKey::open(&format!(r"{TRANSFORMS}\{}", registry_name(clsid)), false) {
                Err(HR_FILE_NOT_FOUND) => continue,
                result => result?,
            };
        let flags = key.read("MFTFlags", REG_DWORD)?;
        let flags = flags
            .as_slice()
            .try_into()
            .map(u32::from_le_bytes)
            .unwrap_or(0);
        let name = key.name()?;
        let friendly_name = String::from_utf16_lossy(name.strip_suffix(&[0]).unwrap_or(&name));
        entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let mut merit = None;
        let mut adapter_luid = None;
        if include_metadata {
            let bytes = key.read("Attributes", REG_BINARY)?;
            if !bytes.is_empty() {
                // Optional metadata is independent of the registered type
                // arrays. Ignore a malformed attribute blob for enumeration.
                let attrs = match decode_attributes(&bytes) {
                    Ok(attrs) => Some(attrs),
                    Err(E_OUTOFMEMORY) => return Err(E_OUTOFMEMORY),
                    Err(_) => None,
                };
                if let Some(attrs) = attrs {
                    let mut value = 0u32;
                    let hr = unsafe {
                        com_call_slot(
                            attrs.as_ptr(),
                            7, // IMFAttributes::GetUINT32
                            (&MFT_CODEC_MERIT_ATTRIBUTE as *const Guid) as u64,
                            (&mut value as *mut u32) as u64,
                            0,
                        )
                    };
                    if hr == S_OK {
                        merit = Some(value);
                    }
                    if flags & MFT_ENUM_FLAG_HARDWARE != 0 {
                        adapter_luid = unsafe { requested_adapter(attrs.as_ptr(), flags) }
                            .unwrap_or(None);
                    }
                }
            }
        }
        entries.push(MftSelection {
            entry: RegisteredMft {
                clsid,
                category,
                friendly_name,
                flags,
                input_types: key.types("InputTypes")?,
                output_types: key.types("OutputTypes")?,
                adapter_luid,
                factory: None,
            },
            local: false,
            merit,
        });
    }
    Ok(entries)
}

unsafe fn registration_types(
    count: u32,
    types: *const MftRegisterTypeInfo,
) -> Result<Vec<MftRegisterTypeInfo>, HRESULT> {
    // Unlike local registration, an omitted array (even with nonzero count)
    // leaves that value unchanged when replacing the registration.
    if types.is_null() {
        return Ok(Vec::new());
    }
    copy_types(count, types)
}

pub(super) unsafe fn mft_register(
    clsid: *const Guid,
    category: *const Guid,
    name: *const u16,
    flags: u32,
    input_count: u32,
    input: *const MftRegisterTypeInfo,
    output_count: u32,
    output: *const MftRegisterTypeInfo,
    attributes: *mut c_void,
) -> HRESULT {
    let (Some(clsid), Some(category)) = (read_guid(clsid), read_guid(category)) else {
        return E_POINTER;
    };
    if name.is_null() {
        return E_INVALIDARG;
    }
    let register = || -> Result<(), HRESULT> {
        let mut name = read_wide_units_z(name, DEFAULT_MAX_STR_LEN);
        if name.len() == DEFAULT_MAX_STR_LEN {
            return Err(E_INVALIDARG);
        }
        name.push(0);
        let input = registration_types(input_count, input)?;
        let output = registration_types(output_count, output)?;
        // Snapshot external attributes before writing any keys. A foreign
        // IMFAttributes implementation is allowed to re-enter registration.
        let mut bytes = Vec::new();
        if !attributes.is_null() {
            let blob = AttributeBlob::snapshot(attributes)?;
            bytes
                .try_reserve_exact(blob.size as usize)
                .map_err(|_| E_OUTOFMEMORY)?;
            bytes.resize(blob.size as usize, 0);
            let hr = blob.write(bytes.as_mut_ptr(), blob.size);
            if hr < 0 {
                return Err(hr);
            }
        }

        let id = registry_name(clsid);
        let key = TransformKey::open(&format!(r"{TRANSFORMS}\{id}"), true)?;
        key.write(
            "",
            REG_SZ,
            std::slice::from_raw_parts(name.as_ptr().cast(), name.len() * 2),
        )?;
        if !input.is_empty() {
            key.write("InputTypes", REG_BINARY, registered_types_bytes(&input))?;
        }
        if !output.is_empty() {
            key.write("OutputTypes", REG_BINARY, registered_types_bytes(&output))?;
        }
        if !bytes.is_empty() {
            key.write("Attributes", REG_BINARY, &bytes)?;
        }
        if flags != 0 {
            key.write("MFTFlags", REG_DWORD, &flags.to_le_bytes())?;
        }
        TransformKey::open(
            &format!(r"{CATEGORIES}\{}\{id}", registry_name(category)),
            true,
        )?;
        Ok(())
    };
    register().map_or_else(|hr| hr, |_| S_OK)
}

pub(super) unsafe fn mft_unregister(clsid: *const Guid) -> HRESULT {
    let Some(clsid) = read_guid(clsid) else {
        return E_POINTER;
    };
    let id = registry_name(clsid);
    let unregister = || -> Result<(), HRESULT> {
        TransformKey::delete(&format!(r"{TRANSFORMS}\{id}"))?;
        let categories = match TransformKey::open(CATEGORIES, false) {
            Err(HR_FILE_NOT_FOUND) => return Ok(()),
            result => result?,
        };
        for category in categories.guid_subkeys()? {
            TransformKey::delete(&format!(r"{CATEGORIES}\{}\{id}", registry_name(category)))?;
        }
        Ok(())
    };
    unregister().map_or_else(|hr| hr, |_| S_OK)
}

// Hold task-allocated results until every requested output has succeeded.
struct TaskArray<T>(*mut T);

impl<T: Copy> TaskArray<T> {
    unsafe fn copy(data: &[T]) -> Result<Self, HRESULT> {
        if data.is_empty() {
            return Ok(Self(null_mut()));
        }
        let size = std::mem::size_of_val(data);
        let ptr = CoTaskMemAlloc(size).cast::<T>();
        if ptr.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), ptr.cast::<u8>(), size);
        Ok(Self(ptr))
    }

    unsafe fn publish(self, out: *mut *mut T) {
        out.write_unaligned(self.0);
        std::mem::forget(self);
    }
}

impl<T> Drop for TaskArray<T> {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}

pub(super) unsafe fn mft_get_info(
    clsid: *const Guid,
    name: *mut *mut u16,
    input: *mut *mut MftRegisterTypeInfo,
    input_count: *mut u32,
    output: *mut *mut MftRegisterTypeInfo,
    output_count: *mut u32,
    attributes: *mut *mut c_void,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid) else {
        return E_POINTER;
    };
    if (!input.is_null() && input_count.is_null()) || (!output.is_null() && output_count.is_null())
    {
        return E_INVALIDARG;
    }
    let get = || -> Result<(), HRESULT> {
        let key = TransformKey::open(&format!(r"{TRANSFORMS}\{}", registry_name(clsid)), false)?;
        let get_types = |label, requested| {
            let types = if requested {
                key.types(label)?
            } else {
                Vec::new()
            };
            Ok::<_, HRESULT>((TaskArray::copy(&types)?, types.len() as u32))
        };
        let names = if name.is_null() {
            None
        } else {
            Some(TaskArray::copy(&key.name()?)?)
        };
        let (input_types, n_in) = get_types("InputTypes", !input.is_null())?;
        let (output_types, n_out) = get_types("OutputTypes", !output.is_null())?;
        if !attributes.is_null() {
            let bytes = key.read("Attributes", REG_BINARY)?;
            let attrs = decode_attributes(&bytes)?;
            attributes.write_unaligned(attrs.into_raw());
        }
        if let Some(names) = names {
            names.publish(name);
        }
        if !input.is_null() {
            input_types.publish(input);
        }
        if !output.is_null() {
            output_types.publish(output);
        }
        // Windows zeroes count-only outputs. Counts report returned arrays.
        if !input_count.is_null() {
            input_count.write_unaligned(n_in);
        }
        if !output_count.is_null() {
            output_count.write_unaligned(n_out);
        }
        Ok(())
    };
    get().map_or_else(|hr| hr, |_| S_OK)
}

// Legacy enumeration accepts two reserved parameters, and returns CLSIDs of
// synchronous, non-restricted machine transforms only.
pub(super) unsafe fn mft_enum(
    category: *const Guid,
    _flags: u32,
    input: *const MftRegisterTypeInfo,
    output: *const MftRegisterTypeInfo,
    _attributes: *mut c_void,
    clsids: *mut *mut Guid,
    count: *mut u32,
) -> HRESULT {
    if clsids.is_null() || count.is_null() {
        return E_INVALIDARG;
    }
    clsids.write_unaligned(null_mut());
    count.write_unaligned(0);
    let Some(category) = read_guid(category) else {
        return E_POINTER;
    };
    let enumerate = || -> Result<(), HRESULT> {
        let input = read_type_info(input)?;
        let output = read_type_info(output)?;
        let mut ids = Vec::new();
        let entries = registered_entries(category, false).map_err(|hr| {
            if hr == HR_FILE_NOT_FOUND {
                E_FAIL
            } else {
                hr
            }
        })?;
        for MftSelection { entry, .. } in entries {
            if entry.matches(MFT_ENUM_FLAG_SYNCMFT, input.as_ref(), output.as_ref()) {
                ids.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                ids.push(entry.clsid);
            }
        }
        TaskArray::copy(&ids)?.publish(clsids);
        count.write_unaligned(ids.len() as u32);
        Ok(())
    };
    enumerate().map_or_else(|hr| hr, |_| S_OK)
}

// IMFPluginControl, Wine 12.0-rc2 include/mfobjects.idl (Copyright 2015
// Jacek Caban for CodeWeavers, LGPL-2.1-or-later). Policy is process-wide.
// There is one list per MF_Plugin_Type. Selection by type must never let a
// media-source policy hide a transform with the same CLSID. Current SDKs
// also include MatchOutputType and Other (MF_Plugin_Type 2 and 3).
// https://learn.microsoft.com/windows/win32/api/mfobjects/nn-mfobjects-imfplugincontrol
const IID_PLUGIN_CONTROL: Guid = guid("5c6c44bf-1db6-435b-9249-e8cd10fdec96");

#[derive(Default)]
struct PluginList {
    preferred: Vec<(Vec<u16>, Guid)>,
    disabled: Vec<Guid>,
}

impl PluginList {
    fn preferred_for(&self, filter: Option<&MftRegisterTypeInfo>) -> Vec<Guid> {
        self.preferred.iter().filter_map(|(selector, clsid)| {
            if let Some(filter) = filter {
                let key = String::from_utf16(selector).ok()?;
                if parse_guid_str(&key)? != filter.guid_subtype.to_bytes() {
                    return None;
                }
            }
            Some(*clsid)
        }).collect()
    }
}

#[repr(C)]
struct PluginControl {
    vtable: &'static [usize; 9],
    refs: AtomicU32,
    lists: [Mutex<PluginList>; 4],
}

fn plugin_control() -> &'static PluginControl {
    static CONTROL: OnceLock<PluginControl> = OnceLock::new();
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    CONTROL.get_or_init(|| PluginControl {
        vtable: VTABLE.get_or_init(|| {
            register_vtable([
                plugin_qi as *const () as usize,
                plugin_add_ref as *const () as usize,
                plugin_release as *const () as usize,
                plugin_get_preferred as *const () as usize,
                plugin_get_preferred_index as *const () as usize,
                plugin_set_preferred as *const () as usize,
                plugin_is_disabled as *const () as usize,
                plugin_get_disabled_index as *const () as usize,
                plugin_set_disabled as *const () as usize,
            ])
        }),
        refs: AtomicU32::new(0),
        lists: Default::default(),
    })
}

fn plugin_list(kind: u32) -> Option<std::sync::MutexGuard<'static, PluginList>> {
    Some(
        plugin_control()
            .lists
            .get(kind as usize)?
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    )
}

pub(super) unsafe fn get_plugin_control(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = plugin_control() as *const PluginControl as *mut c_void;
    plugin_add_ref(obj);
    out.write_unaligned(obj);
    S_OK
}

unsafe extern "win64" fn plugin_qi(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_PLUGIN_CONTROL {
        return E_NOINTERFACE;
    }
    plugin_add_ref(this);
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn plugin_add_ref(_this: *mut c_void) -> u32 {
    plugin_control()
        .refs
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
}

unsafe extern "win64" fn plugin_release(_this: *mut c_void) -> u32 {
    // The permanent singleton owns the lists even when no interface is held.
    plugin_control()
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        .unwrap_or(0)
        .saturating_sub(1)
}

unsafe extern "win64" fn plugin_get_preferred(
    _this: *mut c_void,
    kind: u32,
    selector: *const u16,
    out: *mut Guid,
) -> HRESULT {
    if selector.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let selector = read_wide_units_z(selector, DEFAULT_MAX_STR_LEN);
    let Some(list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    let Some((_, clsid)) = list.preferred.iter().find(|(key, _)| *key == selector) else {
        return HRESULT_NOT_FOUND;
    };
    out.write_unaligned(*clsid);
    S_OK
}

unsafe extern "win64" fn plugin_get_preferred_index(
    _this: *mut c_void,
    kind: u32,
    index: u32,
    selector: *mut *mut u16,
    out: *mut Guid,
) -> HRESULT {
    if selector.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    selector.write_unaligned(null_mut());
    let Some(list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    let Some((mut text, clsid)) = list.preferred.get(index as usize).cloned() else {
        return HRESULT_NO_MORE_ITEMS;
    };
    drop(list);
    text.push(0);
    let text = match TaskArray::copy(&text) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    text.publish(selector);
    out.write_unaligned(clsid);
    S_OK
}

unsafe extern "win64" fn plugin_set_preferred(
    _this: *mut c_void,
    kind: u32,
    selector: *const u16,
    clsid: *const Guid,
) -> HRESULT {
    if selector.is_null() {
        return E_INVALIDARG;
    }
    let selector = read_wide_units_z(selector, DEFAULT_MAX_STR_LEN);
    let Some(mut list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    let index = list.preferred.iter().position(|(key, _)| *key == selector);
    match (index, read_guid(clsid)) {
        (Some(index), Some(id)) => list.preferred[index].1 = id,
        (Some(index), None) => {
            list.preferred.remove(index);
        }
        (None, Some(id)) => {
            if list.preferred.try_reserve(1).is_err() {
                return E_OUTOFMEMORY;
            }
            list.preferred.push((selector, id));
        }
        (None, None) => {}
    }
    S_OK
}

unsafe extern "win64" fn plugin_is_disabled(
    _this: *mut c_void,
    kind: u32,
    clsid: *const Guid,
) -> HRESULT {
    let Some(id) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let Some(list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    if list.disabled.contains(&id) {
        S_OK
    } else {
        HRESULT_NOT_FOUND
    }
}

unsafe extern "win64" fn plugin_get_disabled_index(
    _this: *mut c_void,
    kind: u32,
    index: u32,
    out: *mut Guid,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    let Some(id) = list.disabled.get(index as usize) else {
        return HRESULT_NO_MORE_ITEMS;
    };
    out.write_unaligned(*id);
    S_OK
}

unsafe extern "win64" fn plugin_set_disabled(
    _this: *mut c_void,
    kind: u32,
    clsid: *const Guid,
    disabled: i32,
) -> HRESULT {
    let Some(id) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let Some(mut list) = plugin_list(kind) else {
        return E_INVALIDARG;
    };
    if disabled == 0 {
        list.disabled.retain(|entry| *entry != id);
    } else if !list.disabled.contains(&id) {
        if list.disabled.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        list.disabled.push(id);
    }
    S_OK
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

unsafe fn create_mft_activate(selection: &MftSelection) -> Result<ComPtr, HRESULT> {
    let entry = &selection.entry;
    let local = selection.local;
    let raw = create_activate(match &entry.factory {
        Some(f) if local => ActivateFactoryKind::LocalTransform(Arc::clone(f)),
        Some(f) => ActivateFactoryKind::Simple(Arc::clone(f)),
        None => ActivateFactoryKind::Transform,
    });
    let activation = ComPtr::from_raw(raw).ok_or(E_OUTOFMEMORY)?;
    let set = |slot, key: &Guid, value, size| {
        let hr = com_call_slot(raw, slot, (key as *const Guid) as u64, value, size);
        if hr < 0 { Err(hr) } else { Ok(()) }
    };
    let set_u32 = |key: &Guid, value: u32| set(21, key, value as u64, 0);
    let set_guid = |key: &Guid, value: &Guid| set(24, key, (value as *const Guid) as u64, 0);
    let set_blob = |key: &Guid, bytes: &[u8]| {
        let size = u32::try_from(bytes.len()).map_err(|_| E_INVALIDARG)?;
        set(26, key, bytes.as_ptr() as u64, size as u64)
    };
    if local {
        set_u32(&MFT_PROCESS_LOCAL_ATTRIBUTE, 1)?;
    }
    if let Some(merit) = selection.merit {
        set_u32(&MFT_CODEC_MERIT_ATTRIBUTE, merit)?;
    }
    if !local {
        for (key, types) in [
            (&MFT_INPUT_TYPES, &entry.input_types),
            (&MFT_OUTPUT_TYPES, &entry.output_types),
        ] {
            if !types.is_empty() {
                set_blob(key, registered_types_bytes(types))?;
            }
        }
    }
    if let Some(adapter) = &entry.adapter_luid {
        set_blob(&MFT_ENUM_ADAPTER_LUID, adapter)?;
    }
    if !local || entry.factory.is_none() {
        set_guid(&MFT_TRANSFORM_CLSID_ATTRIBUTE, &entry.clsid)?;
    }
    set_guid(&MF_TRANSFORM_CATEGORY_ATTRIBUTE, &entry.category)?;
    set_u32(&MF_TRANSFORM_FLAGS_ATTRIBUTE, entry.flags)?;
    let name = to_wide_z(&entry.friendly_name);
    set(25, &MFT_FRIENDLY_NAME_ATTRIBUTE, name.as_ptr() as u64, 0)?;
    Ok(activation)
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

    if flags & MFT_RESTRICTED_POLICY_BITS != 0 {
        // Neither registry merit nor an in-process preference proves
        // that a codec is approved by the requested Windows policy.
        log::warn!(target: "mfplat", "MFTEnumEx/MFTEnum2 cannot verify transform policy for flags {flags:#x}");
        return crate::types::E_NOTIMPL;
    }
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
            && entry.matches(flags, in_filter.as_ref(), out_filter.as_ref())
    };
    let mut matches: Vec<MftSelection> = {
        let registry = mft_registry().lock().unwrap_or_else(|e| e.into_inner());
        registry
            .iter()
            .filter(|entry| matches_filter(entry))
            .map(|entry| MftSelection { entry: entry.clone(), local: false, merit: None })
            .collect()
    };
    match registered_entries(cat, true) {
        Ok(entries) => matches.extend(
            entries.into_iter().filter(|selection| matches_filter(&selection.entry)),
        ),
        Err(HR_FILE_NOT_FOUND) => {} // Local transforms can be the only entries.
        Err(hr) => return hr,
    }
    if flags & MFT_ENUM_FLAG_LOCALMFT != 0 {
        let registry = local_mft_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        matches.extend(
            registry
                .iter()
                .filter(|entry| matches_filter(&entry.mft))
                .map(|entry| MftSelection { entry: entry.mft.clone(), local: true, merit: None }),
        );
    }

    if flags & MFT_ENUM_FLAG_SORTANDFILTER != 0 {
        let policy = plugin_control().lists[0].lock().unwrap_or_else(|e| e.into_inner());
        matches.retain(|selection| {
            let mft = &selection.entry;
            mft.factory.is_some() || !policy.disabled.contains(&mft.clsid)
        });
        // The registry merit used by MFTEnumEx is a sorting hint, not
        // the signed hardware value queried by MFGetMFTMerit.
        // https://learn.microsoft.com/windows/win32/medfound/codec-merit
        let preferred_input = policy.preferred_for(in_filter.as_ref());
        drop(policy);
        let preferred_output = out_filter.as_ref().map(|filter| {
            let output = plugin_control().lists[2].lock().unwrap_or_else(|e| e.into_inner());
            output.preferred_for(Some(filter))
        });
        matches.sort_by_key(|selection| {
            let id = selection.entry.clsid;
            let preferred = preferred_input.contains(&id)
                || preferred_output.as_ref().is_some_and(|ids| ids.contains(&id));
            (!selection.local, std::cmp::Reverse(selection.merit), !selection.local && !preferred)
        });
    }
    if matches.is_empty() {
        return S_OK;
    }

    let byte_len = match matches
        .len()
        .checked_mul(std::mem::size_of::<*mut c_void>())
    {
        Some(n) => n,
        None => return E_OUTOFMEMORY,
    };
    let Ok(count) = u32::try_from(matches.len()) else {
        return E_OUTOFMEMORY;
    };
    // A failed attribute write must not leak earlier activations or
    // publish a partial result. Keep each object's reference until all
    // metadata and the caller's CoTaskMem array have been allocated.
    let mut activations = Vec::new();
    if activations.try_reserve_exact(matches.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    for selection in &matches {
        match create_mft_activate(selection) {
            Ok(activation) => activations.push(activation),
            Err(hr) => return hr,
        }
    }
    let arr = CoTaskMemAlloc(byte_len).cast::<*mut c_void>();
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, activation) in activations.into_iter().enumerate() {
        arr.add(i).write_unaligned(activation.into_raw());
    }
    ppp_mft_activate.write_unaligned(arr);
    pnum_mft_activate.write_unaligned(count);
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

#[cfg(test)]
mod registration_tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::misc::mfplat::{
        MFCreateAttributes, MFGetPluginControl, MFTEnum, MFTEnumEx, MFTGetInfo, MFTRegister,
        MFTRegisterLocalByCLSID, MFTUnregister, MFTUnregisterLocalByCLSID,
    };
    use std::ptr::null;

    #[repr(align(8))]
    struct Guest([u8; 128]);

    #[test]
    fn registration_exports_and_unaligned_registry_round_trip() {
        for (name, implementation) in [
            ("MFTRegister", MFTRegister as *const ()),
            ("MFTUnregister", MFTUnregister as *const ()),
            ("MFTEnum", MFTEnum as *const ()),
            ("MFTGetInfo", MFTGetInfo as *const ()),
            ("MFGetPluginControl", MFGetPluginControl as *const ()),
        ] {
            assert_eq!(
                crate::lookup("mfplat.dll", name),
                Some(implementation),
                "{name}"
            );
        }
        unsafe {
            let id = guid("e1119734-0afa-4e66-91bb-48fe828040a3");
            let cat = guid("424e1372-553b-49cd-a8bc-b89f0caad73c");
            let other_cat = guid("54e364af-2760-4ac7-99db-3d0c1593ac8d");
            let input = MftRegisterTypeInfo {
                guid_major_type: cat,
                guid_subtype: id,
            };
            let output = MftRegisterTypeInfo {
                guid_major_type: cat,
                guid_subtype: other_cat,
            };
            let mut storage = Guest([0xab; 128]);
            let mem = storage.0.as_mut_ptr();
            let clsid = mem.add(1).cast::<Guid>();
            let types = mem.add(17).cast::<MftRegisterTypeInfo>();
            let name = mem.add(81).cast::<u16>();
            clsid.write_unaligned(id);
            types.write_unaligned(input);
            types.add(1).write_unaligned(output);
            let friendly = to_wide_z("Registered 🎞");
            for (i, &unit) in friendly.iter().enumerate() {
                name.add(i).write_unaligned(unit);
            }
            let mut attrs = null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
            let key = (&other_cat as *const Guid) as u64;
            assert_eq!(com_call_slot(attrs, 21, key, 0x12345678, 0), S_OK);
            assert_eq!(
                MFTRegister(clsid, &cat, name, 0, 1, types, 1, types.add(1), attrs),
                S_OK
            );
            // Subsequent modifications do not affect the registry snapshot.
            assert_eq!(com_call_slot(attrs, 21, key, 0, 0), S_OK);
            assert_eq!(com_call_release(attrs), 0);
            types.write_unaligned(output);
            assert_eq!(
                MFTRegister(clsid, &other_cat, name, 0, 1, null(), 0, null(), null_mut()),
                S_OK
            );
            let mut outputs = Guest([0x6a; 128]);
            let buf = outputs.0.as_mut_ptr();
            let got_name = buf.add(1).cast::<*mut u16>();
            let got_in = buf.add(9).cast::<*mut MftRegisterTypeInfo>();
            let got_out = buf.add(17).cast::<*mut MftRegisterTypeInfo>();
            let got_attr = buf.add(25).cast::<*mut c_void>();
            let n_in = buf.add(33).cast::<u32>();
            let n_out = buf.add(37).cast::<u32>();
            assert_eq!(
                MFTGetInfo(clsid, got_name, got_in, n_in, got_out, n_out, got_attr),
                S_OK
            );
            assert_eq!(n_in.read_unaligned(), 1);
            assert_eq!(n_out.read_unaligned(), 1);
            assert_eq!(got_in.read_unaligned().read_unaligned(), input);
            assert_eq!(got_out.read_unaligned().read_unaligned(), output);
            assert_eq!(
                crate::strings::from_wide(got_name.read_unaligned()),
                "Registered 🎞"
            );
            let mut tag = 0u32;
            assert_eq!(
                com_call_slot(
                    got_attr.read_unaligned(),
                    7,
                    key,
                    (&mut tag as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(tag, 0x12345678);
            com_call_release(got_attr.read_unaligned());
            CoTaskMemFree(got_in.read_unaligned().cast());
            CoTaskMemFree(got_out.read_unaligned().cast());
            CoTaskMemFree(got_name.read_unaligned().cast());
            assert_eq!(
                MFTGetInfo(
                    clsid,
                    null_mut(),
                    null_mut(),
                    n_in,
                    null_mut(),
                    n_out,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!((n_in.read_unaligned(), n_out.read_unaligned()), (0, 0));
            let ids = buf.add(41).cast::<*mut Guid>();
            for category in [&cat, &other_cat] {
                assert_eq!(
                    MFTEnum(category, 0, &input, &output, null_mut(), ids, n_in),
                    S_OK
                );
                assert_eq!(n_in.read_unaligned(), 1);
                assert_eq!(ids.read_unaligned().read_unaligned(), id);
                CoTaskMemFree(ids.read_unaligned().cast());
                assert_eq!(
                    MFTEnum(category, 0, &output, &input, null_mut(), ids, n_in),
                    S_OK
                );
                assert_eq!(n_in.read_unaligned(), 0);
                assert!(ids.read_unaligned().is_null());
            }
            assert_eq!(outputs.0[0], 0x6a);
            assert_eq!(outputs.0[49], 0x6a);
            assert_eq!(MFTUnregister(clsid), S_OK);
            assert_eq!(MFTUnregister(clsid), S_OK);
            assert_eq!(
                MFTGetInfo(
                    clsid,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                HR_FILE_NOT_FOUND
            );
            for category in [&cat, &other_cat] {
                assert_eq!(
                    MFTEnum(category, 0, null(), null(), null_mut(), ids, n_in),
                    S_OK
                );
                assert_eq!(n_in.read_unaligned(), 0);
                assert!(ids.read_unaligned().is_null());
            }
        }
    }

    #[test]
    fn bad_registration_and_process_local_transforms_do_not_create_machine_entries() {
        unsafe {
            let id = guid("a43617aa-5c67-43cf-a339-862c40bba998");
            let cat = guid("7117690a-1d25-48b0-8aed-eb8b708f01e8");
            let name = to_wide_z("Local only");
            let ty = MftRegisterTypeInfo {
                guid_major_type: id,
                guid_subtype: cat,
            };
            assert_eq!(
                MFTRegister(&id, &cat, null(), 0, 0, null(), 0, null(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MFTRegister(
                    &id,
                    &cat,
                    name.as_ptr(),
                    0,
                    u32::MAX,
                    &ty,
                    0,
                    null(),
                    null_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                MFTRegisterLocalByCLSID(&id, &cat, name.as_ptr(), 0, 0, null(), u32::MAX, &ty),
                E_INVALIDARG
            );
            assert_eq!(
                MFTRegisterLocalByCLSID(&id, &cat, name.as_ptr(), 0, 1, &ty, 0, null()),
                S_OK
            );
            assert_eq!(
                MFTGetInfo(
                    &id,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                HR_FILE_NOT_FOUND
            );
            assert_eq!(MFTUnregister(&id), S_OK);
            assert_eq!(MFTUnregisterLocalByCLSID(&id), S_OK);
            assert_eq!(MFTUnregister(null()), E_POINTER);
            assert_eq!(
                MFTEnum(&cat, 0, null(), null(), null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            let mut types = null_mut();
            assert_eq!(
                MFTGetInfo(
                    &id,
                    null_mut(),
                    &mut types,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                E_INVALIDARG
            );
        }
    }

    unsafe fn activated_ids(cat: &Guid, flags: u32) -> Vec<Guid> {
        let mut activations = null_mut();
        let mut count = 0;
        assert_eq!(
            MFTEnumEx(cat, flags, null(), null(), &mut activations, &mut count),
            S_OK
        );
        let mut ids = Vec::new();
        for i in 0..count as usize {
            let object = activations.add(i).read_unaligned();
            let mut id = Guid::ZERO;
            assert_eq!(
                com_call_slot(
                    object,
                    10,
                    (&MFT_TRANSFORM_CLSID_ATTRIBUTE as *const Guid) as u64,
                    (&mut id as *mut Guid) as u64,
                    0
                ),
                S_OK
            );
            ids.push(id);
            assert_eq!(com_call_release(object), 0);
        }
        CoTaskMemFree(activations.cast());
        ids
    }

    #[test]
    fn restricted_enumeration_never_publishes_an_unverified_transform() {
        use crate::misc::mfplat::MFTEnum2;
        unsafe {
            let category = guid("9d21fe5c-453d-4840-9d55-075220f58f4d");
            let clsid = guid("ae22ad36-1ff7-46da-b698-6c2f4ab4444b");
            let name = to_wide_z("Ordinary transform");
            assert_eq!(
                MFTRegister(&clsid, &category, name.as_ptr(), 0, 0, null(), 0, null(), null_mut()),
                S_OK
            );
            // ALL (0x3f) excludes the policy bits. Ordinary sorted
            // enumeration must continue to expose this registration.
            for flags in [0, 0x3f, 0x40, 0x7f] {
                assert_eq!(activated_ids(&category, flags), [clsid]);
            }
            let mut storage = Guest([0xa5; 128]);
            let base = storage.0.as_mut_ptr();
            let objects = base.add(1).cast::<*mut *mut c_void>();
            let count = base.add(9).cast::<u32>();
            for flags in [0xc0, 0x140, 0x240, 0xff, 0x17f, 0x27f] {
                for use_attrs in [false, true] {
                    base.write_bytes(0xa5, 14);
                    let hr = if use_attrs {
                        MFTEnum2(&category, flags, null(), null(), null_mut(), objects, count)
                    } else {
                        MFTEnumEx(&category, flags, null(), null(), objects, count)
                    };
                    assert_eq!(hr, crate::types::E_NOTIMPL);
                    assert!(objects.read_unaligned().is_null());
                    assert_eq!(count.read_unaligned(), 0);
                    assert_eq!((storage.0[0], storage.0[13]), (0xa5, 0xa5));
                }
            }
            assert_eq!(MFTUnregister(&clsid), S_OK);
        }
    }

    #[test]
    fn registered_codec_merit_orders_activations_and_preserves_adapter_filter() {
        use crate::misc::mfplat::MFTEnum2;
        unsafe {
            let category = guid("d8c18450-e553-4034-8797-2c6d9f32975c");
            let low = guid("3a1c10ab-8032-45c6-a7b9-b6fa7c02e4af");
            let high = guid("c1207a24-05d1-45ce-9ac5-2270f8a1c248");
            let name = to_wide_z("Codec enumeration test");
            let mut attrs = null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
            let merit_key = (&MFT_CODEC_MERIT_ATTRIBUTE as *const Guid) as u64;
            let luid_key = (&MFT_ENUM_ADAPTER_LUID as *const Guid) as u64;
            for (clsid, merit) in [(&low, 1u64), (&high, 7u64)] {
                let luid = merit.to_le_bytes();
                assert_eq!(com_call_slot(attrs, 21, merit_key, merit, 0), S_OK);
                assert_eq!(com_call_slot(attrs, 26, luid_key, luid.as_ptr() as u64, 8), S_OK);
                assert_eq!(
                    MFTRegister(clsid, &category, name.as_ptr(), MFT_ENUM_FLAG_HARDWARE,
                        0, null(), 0, null(), attrs),
                    S_OK
                );
            }
            let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
            assert_eq!(activated_ids(&category, flags), [high, low]);
            let mut objects = null_mut();
            let mut count = 0;
            assert_eq!(
                MFTEnum2(&category, flags, null(), null(), attrs, &mut objects, &mut count),
                S_OK
            );
            assert_eq!(count, 1);
            let selected = objects.read_unaligned();
            let mut merit = 0u32;
            assert_eq!(com_call_slot(selected, 7, merit_key, (&mut merit as *mut u32) as u64, 0), S_OK);
            assert_eq!(merit, 7);
            com_call_release(selected);
            CoTaskMemFree(objects.cast());
            com_call_release(attrs);
            assert_eq!(MFTUnregister(&low), S_OK);
            assert_eq!(MFTUnregister(&high), S_OK);
        }
    }

    #[test]
    fn plugin_control_preference_and_blocking_affect_sorted_enumeration_only() {
        unsafe {
            let cat = guid("b1b509c6-e9dc-4afc-96c7-cefcc87d340a");
            let first = guid("b29ae618-3ee2-4036-b471-1669b185a3f2");
            let second = guid("c3a29baf-a7d4-42e8-b556-192ae8ecaaa9");
            let asynchronous = guid("d8993834-23f5-4801-8c33-d5e56c039b1a");
            let local = guid("419ebdab-1b99-499c-9ab4-a2fde273a7c7");
            let selector = to_wide_z("{B1B509C6-E9DC-4AFC-96C7-CEFCC87D340A}");
            let name = to_wide_z("Registered transform");
            for (id, flags) in [
                (&first, 0),
                (&second, 0),
                (&asynchronous, MFT_ENUM_FLAG_ASYNCMFT),
            ] {
                assert_eq!(
                    MFTRegister(
                        id,
                        &cat,
                        name.as_ptr(),
                        flags,
                        0,
                        null(),
                        0,
                        null(),
                        null_mut()
                    ),
                    S_OK
                );
            }
            assert_eq!(
                MFTRegisterLocalByCLSID(&local, &cat, name.as_ptr(), 0, 0, null(), 0, null()),
                S_OK
            );
            assert_eq!(MFGetPluginControl(null_mut()), E_POINTER);
            let mut control = null_mut();
            let mut other = null_mut();
            assert_eq!(MFGetPluginControl(&mut control), S_OK);
            assert_eq!(com_call_qi(control, &IID_PLUGIN_CONTROL, &mut other), S_OK);
            assert_eq!(control, other);
            com_call_release(other);
            let mut id = Guid::ZERO;
            let id_out = (&mut id as *mut Guid) as u64;
            let key = selector.as_ptr() as u64;
            let preferred = (&second as *const Guid) as u64;
            assert_eq!(com_call_slot(control, 3, 0, key, id_out), HRESULT_NOT_FOUND);
            assert_eq!(com_call_slot(control, 5, 0, key, preferred), S_OK);
            com_call_release(control);
            assert_eq!(MFGetPluginControl(&mut control), S_OK);
            assert_eq!(com_call_slot(control, 3, 0, key, id_out), S_OK);
            assert_eq!(id, second);
            assert_eq!(com_call_slot(control, 3, 1, key, id_out), HRESULT_NOT_FOUND);
            assert_eq!(com_call_slot(control, 3, 99, key, id_out), E_INVALIDARG);
            let mut selected = null_mut::<u16>();
            let text = (&mut selected as *mut *mut u16) as u64;
            assert_eq!(
                com_call_slot_raw(control, 4, &[0, 0, text, id_out]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                read_wide_units_z(selected, 40),
                selector[..selector.len() - 1]
            );
            CoTaskMemFree(selected.cast());
            assert_eq!(
                com_call_slot_raw(control, 4, &[0, u32::MAX as u64, text, id_out]).unwrap()
                    as HRESULT,
                HRESULT_NO_MORE_ITEMS
            );
            assert!(selected.is_null());
            assert_eq!(activated_ids(&cat, 0), [local, second, first]);
            assert_eq!(activated_ids(&cat, MFT_ENUM_FLAG_ASYNCMFT), [asynchronous]);
            assert_eq!(
                com_call_slot(control, 6, 0, preferred, 0),
                HRESULT_NOT_FOUND
            );
            assert_eq!(com_call_slot(control, 8, 0, preferred, 1), S_OK);
            assert_eq!(com_call_slot(control, 6, 0, preferred, 0), S_OK);
            assert_eq!(
                com_call_slot(control, 6, 1, preferred, 0),
                HRESULT_NOT_FOUND
            );
            assert_eq!(com_call_slot(control, 7, 0, 0, id_out), S_OK);
            assert_eq!(id, second);
            assert_eq!(
                com_call_slot(control, 7, 0, u32::MAX as u64, id_out),
                HRESULT_NO_MORE_ITEMS
            );
            assert_eq!(activated_ids(&cat, 0), [local, first]);
            assert_eq!(activated_ids(&cat, MFT_ENUM_FLAG_SYNCMFT), [first, second]);
            assert_eq!(com_call_slot(control, 8, 0, preferred, 0), S_OK);
            assert_eq!(com_call_slot(control, 5, 0, key, 0), S_OK);
            assert_eq!(com_call_slot(control, 3, 0, key, id_out), HRESULT_NOT_FOUND);
            com_call_release(control);
            assert_eq!(MFTUnregisterLocalByCLSID(&local), S_OK);
            for id in [&first, &second, &asynchronous] {
                assert_eq!(MFTUnregister(id), S_OK);
            }
        }
    }
}
