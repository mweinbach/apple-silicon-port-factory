//! Deferred WMA and WMV encoder activation (Windows SDK wmcontainer.h).
//! The activation captures a fixed configuration. Processing goes to a
//! matching registered IMFTransform, never to a simulated encoder.
//! https://learn.microsoft.com/windows/win32/medfound/using-an-encoder-s-activation-objects
//! https://learn.microsoft.com/windows/win32/medfound/instantiating-the-encoder-mft
//! https://learn.microsoft.com/windows/win32/medfound/configuring-the-encoder

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, qi_from_table, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mferror::MF_E_TRANSFORM_TYPE_NOT_SET;
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO,
};
use crate::misc::mfplat::mft_enum::{create_activate_with_attrs_factory, MFT_ENUM_FLAG_SYNCMFT};
use crate::misc::mfplat::{
    IID_IMFMediaType, IID_IMFShutdown, MFCreateAttributes, MF_ATTRIBUTES_MATCH_ALL_ITEMS,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_MORE_TYPES,
    MF_E_SHUTDOWN, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::ole32::PropVariantClear;
use crate::misc::propsys::PSCreateMemoryPropertyStore;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, HRESULT, S_OK};

use super::transcode_sink::{copy_type, get_guid};
use super::transcode_topology::{
    check_encoder_streams, set_available_input, try_registered_encoder,
};
use super::{check_hr, receive_com, source_reader::IID_IMFTransform, MFShutdownObject};

const IID_PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as HRESULT;

unsafe fn property_count(store: &ComPtr) -> Result<u32, HRESULT> {
    let mut count = 0u32;
    check_hr(com_call_slot(
        store.as_ptr(),
        3,
        (&mut count as *mut u32) as u64,
        0,
        0,
    ))?;
    Ok(count)
}

unsafe fn copy_properties(source: &ComPtr, dest: &ComPtr) -> Result<(), HRESULT> {
    for i in 0..property_count(source)? {
        // PROPERTYKEY = GUID and DWORD. PROPVARIANT is 24 bytes on Win64.
        let mut key = [0u32; 5];
        let mut value = [0u64; 3];
        let key_ptr = key.as_mut_ptr() as u64;
        let value_ptr = value.as_mut_ptr() as u64;
        check_hr(com_call_slot(source.as_ptr(), 4, u64::from(i), key_ptr, 0))?;
        let result = check_hr(com_call_slot(source.as_ptr(), 5, key_ptr, value_ptr, 0))
            .and_then(|_| check_hr(com_call_slot(dest.as_ptr(), 6, key_ptr, value_ptr, 0)));
        let clear = PropVariantClear(value.as_mut_ptr().cast());
        result?;
        check_hr(clear)?;
    }
    Ok(())
}

unsafe fn new_store() -> Result<ComPtr, HRESULT> {
    receive_com(|out| PSCreateMemoryPropertyStore((&IID_PROPERTY_STORE as *const Guid).cast(), out))
}

struct Configuration {
    video: bool,
    target: ComPtr,
    properties: ComPtr,
}

impl Configuration {
    unsafe fn capture(
        media_type: *mut c_void,
        config: *mut c_void,
        video: bool,
    ) -> Result<Self, HRESULT> {
        if media_type.is_null() || config.is_null() {
            return Err(E_POINTER);
        }
        let ty = receive_com(|out| com_call_qi(media_type, &IID_IMFMediaType, out))?;
        let target = copy_type(&ty)?;
        let major = get_guid(&target, &MF_MT_MAJOR_TYPE).map_err(|_| MF_E_INVALIDMEDIATYPE)?;
        let subtype = get_guid(&target, &MF_MT_SUBTYPE).map_err(|_| MF_E_INVALIDMEDIATYPE)?;
        // Windows Media Encoders lists these four output subtypes for
        // each category. A generic matching audio/video MFT is insufficient.
        let supported = if video {
            major == MF_MEDIA_TYPE_VIDEO
                && matches!(
                    &subtype.d1.to_le_bytes(),
                    b"WMV1" | b"WMV2" | b"WMV3" | b"WVC1"
                )
        } else {
            major == MF_MEDIA_TYPE_AUDIO && matches!(subtype.d1, 0x161..=0x164)
        };
        if !supported || mediatype_guid(subtype.d1) != subtype {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let source = receive_com(|out| com_call_qi(config, &IID_PROPERTY_STORE, out))?;
        let properties = new_store()?;
        copy_properties(&source, &properties)?;
        Ok(Self {
            video,
            target,
            properties,
        })
    }

    // The activation API takes only an output type. Ask the actual encoder
    // which input types it supports. An offered type may omit the frame
    // geometry or channel configuration supplied by the output profile.
    unsafe fn set_input(&self, transform: &ComPtr) -> Result<(), HRESULT> {
        let raw = transform.as_ptr();
        let current = receive_com(|out| com_call_slot(raw, 17, 0, out as u64, 0));
        match current {
            Ok(_) => return Ok(()),
            Err(MF_E_TRANSFORM_TYPE_NOT_SET) => {}
            Err(hr) => return Err(hr),
        }
        set_available_input(transform, &self.target, None)
    }

    unsafe fn configure(&self, transform: &ComPtr) -> Result<[ComPtr; 2], HRESULT> {
        check_encoder_streams(transform)?;
        if property_count(&self.properties)? != 0 {
            let store = transform.query_interface(&IID_PROPERTY_STORE)?;
            copy_properties(&self.properties, &store)?;
        }
        // WMV takes the uncompressed input first. WMA chooses the
        // compression type before enumerating compatible input formats.
        if self.video {
            self.set_input(transform)?;
        }
        let target = copy_type(&self.target)?;
        let raw = transform.as_ptr();
        check_hr(com_call_slot(raw, 16, 0, target.as_usize() as u64, 0))?;
        if !self.video {
            self.set_input(transform)?;
        }
        let current = |slot| receive_com(|out| com_call_slot(raw, slot, 0, out as u64, 0));
        let (input, output) = (current(17)?, current(18)?);
        let major = get_guid(&self.target, &MF_MT_MAJOR_TYPE)?;
        let subtype = get_guid(&self.target, &MF_MT_SUBTYPE)?;
        if get_guid(&input, &MF_MT_MAJOR_TYPE)? != major
            || get_guid(&output, &MF_MT_MAJOR_TYPE)? != major
            || get_guid(&output, &MF_MT_SUBTYPE)? != subtype
            || matches!(get_guid(&input, &MF_MT_SUBTYPE)?, id if id == Guid::ZERO || id == subtype)
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok([copy_type(&input)?, copy_type(&output)?])
    }

    unsafe fn activate(&self, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
        if !matches!(
            *iid,
            IID_IUnknown | IID_IMFTransform | IID_IMFShutdown | IID_PROPERTY_STORE
        ) {
            return E_NOINTERFACE;
        }
        // Windows Media encoders use the synchronous, 1-in/1-out MFT
        // contract. The proxy below does not drive asynchronous event queues.
        let (transform, _, types) =
            match try_registered_encoder(&self.target, MFT_ENUM_FLAG_SYNCMFT, |encoder| {
                self.configure(encoder)
            }) {
                Ok(value) => value,
                Err(hr) => return hr,
            };
        let object = Configured::new(transform, types, self.properties.clone());
        let result = query::<0>(object as usize, iid, out);
        Object::release(object);
        result
    }
}

pub(super) unsafe fn create(
    media_type: *mut c_void,
    config: *mut c_void,
    out: *mut *mut c_void,
    video: bool,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let captured = match Configuration::capture(media_type, config, video) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let activate = create_activate_with_attrs_factory(Arc::new(move |_, iid, dest| {
        captured.activate(iid, dest)
    }));
    out.write_unaligned(activate);
    S_OK
}

// The activation contract fixes both media types and the encoding
// properties. Returning the underlying transform directly would let a
// caller reconfigure it after activation. Expose owned snapshots and
// forward the data path through the registered transform's real methods.
struct Active {
    transform: ComPtr,
    types: [ComPtr; 2],
    properties: ComPtr,
}

#[repr(C)]
struct Configured {
    shutdown: *const usize,
    store: *const usize,
    active: Mutex<Option<Arc<Active>>>,
    shutdown_complete: AtomicBool,
}

type Object = ComObj<Configured>;
const SHUTDOWN: usize =
    std::mem::offset_of!(Object, inner) + std::mem::offset_of!(Configured, shutdown);
const STORE: usize = std::mem::offset_of!(Object, inner) + std::mem::offset_of!(Configured, store);

impl Configured {
    fn new(transform: ComPtr, types: [ComPtr; 2], properties: ComPtr) -> *mut Object {
        static MFT: OnceLock<[usize; 26]> = OnceLock::new();
        static CLOSE: OnceLock<[usize; 5]> = OnceLock::new();
        static PROPERTIES: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&MFT, || {
            [
                query::<0> as *const () as usize,
                add_ref::<0> as *const () as usize,
                release::<0> as *const () as usize,
                limits as *const () as usize,
                counts as *const () as usize,
                ids as *const () as usize,
                input_info as *const () as usize,
                output_info as *const () as usize,
                attributes as *const () as usize,
                stream_attributes::<9> as *const () as usize,
                stream_attributes::<10> as *const () as usize,
                delete_input as *const () as usize,
                add_inputs as *const () as usize,
                available::<0> as *const () as usize,
                available::<1> as *const () as usize,
                set_type::<0> as *const () as usize,
                set_type::<1> as *const () as usize,
                current::<0> as *const () as usize,
                current::<1> as *const () as usize,
                input_status as *const () as usize,
                output_status as *const () as usize,
                bounds as *const () as usize,
                event as *const () as usize,
                message as *const () as usize,
                process_input as *const () as usize,
                process_output as *const () as usize,
            ]
        });
        let shutdown = register_vtable_once(&CLOSE, || {
            [
                query::<SHUTDOWN> as *const () as usize,
                add_ref::<SHUTDOWN> as *const () as usize,
                release::<SHUTDOWN> as *const () as usize,
                shutdown as *const () as usize,
                shutdown_status as *const () as usize,
            ]
        });
        let store = register_vtable_once(&PROPERTIES, || {
            [
                query::<STORE> as *const () as usize,
                add_ref::<STORE> as *const () as usize,
                release::<STORE> as *const () as usize,
                store_count as *const () as usize,
                store_at as *const () as usize,
                store_get as *const () as usize,
                store_set as *const () as usize,
                store_commit as *const () as usize,
            ]
        });
        Object::new(
            table,
            Self {
                shutdown,
                store,
                active: Mutex::new(Some(Arc::new(Active {
                    transform,
                    types,
                    properties,
                }))),
                shutdown_complete: AtomicBool::new(false),
            },
        )
    }
}

unsafe fn object(this: usize, offset: usize) -> *mut Object {
    this.saturating_sub(offset) as *mut Object
}

unsafe fn active(this: usize, offset: usize) -> Result<Arc<Active>, HRESULT> {
    let obj = object(this, offset);
    if obj.is_null() {
        return Err(E_INVALIDARG);
    }
    Object::inner(obj)
        .active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or(MF_E_SHUTDOWN)
}

unsafe extern "win64" fn query<const OFFSET: usize>(
    this: usize,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = object(this, OFFSET);
    let base = obj as usize;
    qi_from_table(
        obj,
        iid,
        out,
        &[
            (IID_IMFTransform, obj.cast()),
            (IID_IMFShutdown, (base + SHUTDOWN) as *mut c_void),
            (IID_PROPERTY_STORE, (base + STORE) as *mut c_void),
        ],
    )
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(this: usize) -> u32 {
    Object::add_ref(object(this, OFFSET))
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: usize) -> u32 {
    Object::release(object(this, OFFSET))
}

unsafe extern "win64" fn shutdown(this: usize) -> HRESULT {
    let raw = object(this, SHUTDOWN);
    if raw.is_null() {
        return E_INVALIDARG;
    }
    let object = Object::inner(raw);
    let active = object
        .active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(active) = active {
        MFShutdownObject(active.transform.as_ptr());
        drop(active);
        object.shutdown_complete.store(true, Ordering::Release);
    }
    S_OK
}

unsafe extern "win64" fn shutdown_status(this: usize, status: *mut u32) -> HRESULT {
    let raw = object(this, SHUTDOWN);
    if raw.is_null() || status.is_null() {
        return E_INVALIDARG;
    }
    let object = Object::inner(raw);
    if object
        .active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
    {
        return MF_E_INVALIDREQUEST;
    }
    // MFSHUTDOWN_INITIATED = 0, MFSHUTDOWN_COMPLETED = 1.
    status.write_unaligned(u32::from(object.shutdown_complete.load(Ordering::Acquire)));
    S_OK
}

// These IMFTransform and IPropertyStore slots have only integer or pointer
// arguments. Keep DWORDs at 32 bits, including the stream count in slot 25.
macro_rules! relay {
    ($name:ident, $offset:expr, $field:ident, $slot:literal, $($arg:ident : $ty:ty),+) => {
        unsafe extern "win64" fn $name(this: usize, $($arg: $ty),+) -> HRESULT {
            match active(this, $offset) {
                Ok(state) => com_call_slot_raw(
                    state.$field.as_ptr(), $slot, &[$($arg as u64),+],
                ).map_or(E_NOTIMPL, |hr| hr as HRESULT),
                Err(hr) => hr,
            }
        }
    };
}

relay!(limits, 0, transform, 3, a: *mut u32, b: *mut u32, c: *mut u32, d: *mut u32);
relay!(counts, 0, transform, 4, inputs: *mut u32, outputs: *mut u32);
relay!(ids, 0, transform, 5, ni: u32, inputs: *mut u32, no: u32, outputs: *mut u32);
relay!(input_info, 0, transform, 6, id: u32, info: *mut c_void);
relay!(output_info, 0, transform, 7, id: u32, info: *mut c_void);
relay!(input_status, 0, transform, 19, id: u32, flags: *mut u32);
relay!(output_status, 0, transform, 20, flags: *mut u32);
relay!(bounds, 0, transform, 21, lower: i64, upper: i64);
relay!(event, 0, transform, 22, id: u32, event: *mut c_void);
relay!(message, 0, transform, 23, msg: u32, param: usize);
relay!(process_input, 0, transform, 24, id: u32, sample: *mut c_void, flags: u32);
relay!(process_output, 0, transform, 25, flags: u32, count: u32, samples: *mut c_void, status: *mut u32);
relay!(store_count, STORE, properties, 3, count: *mut u32);
relay!(store_at, STORE, properties, 4, index: u32, key: *mut c_void);
relay!(store_get, STORE, properties, 5, key: *const c_void, value: *mut c_void);

unsafe extern "win64" fn store_set(
    this: usize,
    _key: *const c_void,
    _value: *const c_void,
) -> HRESULT {
    active(this, STORE).map_or_else(|hr| hr, |_| STG_E_ACCESSDENIED)
}

unsafe extern "win64" fn store_commit(this: usize) -> HRESULT {
    active(this, STORE).map_or_else(|hr| hr, |_| STG_E_ACCESSDENIED)
}

unsafe extern "win64" fn delete_input(this: usize, _id: u32) -> HRESULT {
    active(this, 0).map_or_else(|hr| hr, |_| MF_E_INVALIDREQUEST)
}

unsafe extern "win64" fn add_inputs(this: usize, _count: u32, _ids: *const u32) -> HRESULT {
    active(this, 0).map_or_else(|hr| hr, |_| MF_E_INVALIDREQUEST)
}

unsafe fn return_object(
    out: *mut *mut c_void,
    f: impl FnOnce() -> Result<ComPtr, HRESULT>,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match f() {
        Ok(value) => {
            out.write_unaligned(value.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn attributes(this: usize, out: *mut *mut c_void) -> HRESULT {
    stream_attributes::<8>(this, 0, out)
}

unsafe extern "win64" fn stream_attributes<const SLOT: usize>(
    this: usize,
    id: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    return_object(out, || {
        let state = active(this, 0)?;
        let obj = state.transform.as_ptr();
        let original = receive_com(|dest| {
            if SLOT == 8 {
                com_call_slot(obj, SLOT, dest as u64, 0, 0)
            } else {
                com_call_slot(obj, SLOT, u64::from(id), dest as u64, 0)
            }
        })?;
        let copy = receive_com(|dest| MFCreateAttributes(dest, 0))?;
        check_hr(com_call_slot(
            original.as_ptr(),
            32,
            copy.as_usize() as u64,
            0,
            0,
        ))?;
        Ok(copy)
    })
}

unsafe extern "win64" fn available<const SIDE: usize>(
    this: usize,
    id: u32,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    return_object(out, || {
        let state = active(this, 0)?;
        if id != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        if index != 0 {
            return Err(MF_E_NO_MORE_TYPES);
        }
        copy_type(&state.types[SIDE])
    })
}

unsafe extern "win64" fn current<const SIDE: usize>(
    this: usize,
    id: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    available::<SIDE>(this, id, 0, out)
}

unsafe extern "win64" fn set_type<const SIDE: usize>(
    this: usize,
    id: u32,
    ty: *mut c_void,
    flags: u32,
) -> HRESULT {
    let state = match active(this, 0) {
        Ok(state) => state,
        Err(hr) => return hr,
    };
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !1 != 0 {
        return E_INVALIDARG;
    }
    if ty.is_null() {
        return MF_E_INVALIDREQUEST;
    }
    // The topology loader may verify the already selected type with
    // MFT_SET_TYPE_TEST_ONLY. A different type cannot replace it.
    let mut same = FALSE;
    let hr = com_call_slot(
        state.types[SIDE].as_ptr(),
        6,
        ty as u64,
        u64::from(MF_ATTRIBUTES_MATCH_ALL_ITEMS),
        (&mut same as *mut i32) as u64,
    );
    if hr < 0 {
        hr
    } else if same == FALSE {
        MF_E_INVALIDMEDIATYPE
    } else {
        S_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, IID_IClassFactory};
    use crate::misc::mf::{MFCreateWMAEncoderActivate, MFCreateWMVEncoderActivate};
    use crate::misc::mferror::MF_E_TRANSFORM_NEED_MORE_INPUT;
    use crate::misc::mfplat::mft_enum::MftRegisterTypeInfo;
    use crate::misc::mfplat::{MFCreateMediaType, MFTRegisterLocal, MFTUnregisterLocal};
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    use super::super::transcode::CATEGORY_AUDIO_ENCODER;
    use super::super::transcode_topology::{
        get_attr, set_attr, CATEGORY_VIDEO_ENCODER, MF_E_TRANSCODE_NO_MATCHING_ENCODER,
    };
    use crate::misc::mfplat::format_helpers::{MF_MT_AUDIO_NUM_CHANNELS, MF_MT_FRAME_SIZE};

    type FactoryFn =
        unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
    const WMV: Guid = mediatype_guid(u32::from_le_bytes(*b"WMV3"));
    const WMA: Guid = mediatype_guid(0x162);
    const NV12: Guid = mediatype_guid(u32::from_le_bytes(*b"NV12"));
    const PCM: Guid = mediatype_guid(1);
    const KEY: [u32; 5] = [0x26429, 0, 0, 0, 2];

    unsafe fn media(major: Guid, subtype: Guid) -> ComPtr {
        let ty = receive_com(|out| MFCreateMediaType(out)).unwrap();
        for (key, value) in [(MF_MT_MAJOR_TYPE, major), (MF_MT_SUBTYPE, subtype)] {
            set_attr(&ty, 24, &key, (&value as *const Guid) as u64).unwrap();
        }
        ty
    }

    unsafe fn activate(object: &ComPtr) -> Result<ComPtr, HRESULT> {
        receive_com(|out| {
            com_call_slot(
                object.as_ptr(),
                33,
                (&IID_IMFTransform as *const Guid) as u64,
                out as u64,
                0,
            )
        })
    }

    unsafe fn set_property(store: &ComPtr, number: u32) -> HRESULT {
        let value = [19u64, u64::from(number), 0];
        com_call_slot(
            store.as_ptr(),
            6,
            KEY.as_ptr() as u64,
            value.as_ptr() as u64,
            0,
        )
    }

    #[test]
    fn wm_activation_exports_validate_required_inputs_and_codec_category() {
        unsafe {
            let store = new_store().unwrap();
            let video = media(MF_MEDIA_TYPE_VIDEO, WMV);
            let audio = media(MF_MEDIA_TYPE_AUDIO, WMA);
            for (name, make, wrong) in [
                (
                    "MFCreateWMAEncoderActivate",
                    MFCreateWMAEncoderActivate as FactoryFn,
                    &video,
                ),
                (
                    "MFCreateWMVEncoderActivate",
                    MFCreateWMVEncoderActivate as FactoryFn,
                    &audio,
                ),
            ] {
                assert_eq!(crate::lookup("mf.dll", name), Some(make as *const ()));
                let mut out = 1usize as *mut c_void;
                assert_eq!(make(null_mut(), null_mut(), null_mut()), E_POINTER);
                assert_eq!(make(null_mut(), store.as_ptr(), &mut out), E_POINTER);
                assert!(out.is_null());
                assert_eq!(make(wrong.as_ptr(), null_mut(), &mut out), E_POINTER);
                assert_eq!(
                    make(wrong.as_ptr(), store.as_ptr(), &mut out),
                    MF_E_INVALIDMEDIATYPE
                );
                assert!(out.is_null());
            }
            let pcm = media(MF_MEDIA_TYPE_AUDIO, PCM);
            let mut out = null_mut();
            assert_eq!(
                MFCreateWMAEncoderActivate(pcm.as_ptr(), store.as_ptr(), &mut out),
                MF_E_INVALIDMEDIATYPE
            );
        }
    }

    // The local transform verifies call order and property propagation.
    // It never generates encoded data. Its real ProcessOutput status is
    // observed through the activation's read-only transform wrapper.
    struct TestMft {
        input: ComPtr,
        config: ComPtr,
        media: Mutex<[Option<Arc<ComPtr>>; 2]>,
    }
    type Mft = ComObj<TestMft>;
    type Class = ComObj<ComPtr>;

    unsafe extern "win64" fn test_query(
        this: *mut Mft,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.read_unaligned() == IID_PROPERTY_STORE {
            return com_call_qi(Mft::inner(this).config.as_ptr(), iid, out);
        }
        qi_helper(this, iid, out, &[IID_IMFTransform])
    }

    unsafe extern "win64" fn test_count(_this: *mut Mft, ins: *mut u32, outs: *mut u32) -> HRESULT {
        ins.write_unaligned(1);
        outs.write_unaligned(1);
        S_OK
    }

    unsafe extern "win64" fn test_ids(
        _this: *mut Mft,
        _input_count: u32,
        _inputs: *mut u32,
        _output_count: u32,
        _outputs: *mut u32,
    ) -> HRESULT {
        // A transform with implicit consecutive stream IDs returns E_NOTIMPL.
        E_NOTIMPL
    }

    unsafe extern "win64" fn test_offer(
        this: *mut Mft,
        id: u32,
        index: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if (id, index) != (0, 0) {
            return MF_E_NO_MORE_TYPES;
        }
        out.write_unaligned(Mft::inner(this).input.clone().into_raw());
        S_OK
    }

    unsafe extern "win64" fn test_set<const SIDE: usize>(
        this: *mut Mft,
        id: u32,
        media_type: *mut c_void,
        flags: u32,
    ) -> HRESULT {
        let obj = Mft::inner(this);
        if (id, flags) != (0, 0) || media_type.is_null() {
            return E_INVALIDARG;
        }
        let mut value = [0u64; 3];
        let hr = com_call_slot(
            obj.config.as_ptr(),
            5,
            KEY.as_ptr() as u64,
            value.as_mut_ptr() as u64,
            0,
        );
        if hr != S_OK || value != [19, 73, 0] {
            return MF_E_INVALIDREQUEST;
        }
        let video = get_guid(&obj.input, &MF_MT_MAJOR_TYPE) == Ok(MF_MEDIA_TYPE_VIDEO);
        let stored = ComPtr::retain(media_type).map(Arc::new);
        let mut state = obj.media.lock().unwrap();
        if (video && SIDE == 1 || !video && SIDE == 0) && state[1 - SIDE].is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        state[SIDE] = stored;
        S_OK
    }

    unsafe extern "win64" fn test_current<const SIDE: usize>(
        this: *mut Mft,
        _id: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let current = Mft::inner(this).media.lock().unwrap()[SIDE].clone();
        let Some(ty) = current else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        out.write_unaligned((*ty).clone().into_raw());
        S_OK
    }

    unsafe extern "win64" fn test_output(
        _this: *mut Mft,
        flags: u32,
        count: u32,
        buffers: *mut c_void,
        status: *mut u32,
    ) -> HRESULT {
        if (flags, count) != (0, 1) || buffers.is_null() || status.is_null() {
            return E_INVALIDARG;
        }
        status.write_unaligned(0);
        MF_E_TRANSFORM_NEED_MORE_INPUT
    }

    unsafe fn register(input: ComPtr, category: Guid, output: Guid) -> ComPtr {
        unsafe extern "win64" fn query(
            this: *mut Class,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IClassFactory])
        }
        unsafe extern "win64" fn make(
            this: *mut Class,
            _outer: *mut c_void,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            static TABLE: OnceLock<[usize; 26]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                let mut v = [0; 26];
                v[0] = test_query as *const () as usize;
                v[1] = com_add_ref::<TestMft> as *const () as usize;
                v[2] = com_release::<TestMft> as *const () as usize;
                v[4] = test_count as *const () as usize;
                v[5] = test_ids as *const () as usize;
                v[13] = test_offer as *const () as usize;
                v[15] = test_set::<0> as *const () as usize;
                v[16] = test_set::<1> as *const () as usize;
                v[17] = test_current::<0> as *const () as usize;
                v[18] = test_current::<1> as *const () as usize;
                v[25] = test_output as *const () as usize;
                v
            });
            let config = match new_store() {
                Ok(config) => config,
                Err(hr) => return hr,
            };
            let object = Mft::new(
                table,
                TestMft {
                    input: Class::inner(this).clone(),
                    config,
                    media: Mutex::new([None, None]),
                },
            );
            let hr = test_query(object, iid, out);
            Mft::release(object);
            hr
        }
        static FACTORY: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&FACTORY, || {
            [
                query as *const () as usize,
                com_add_ref::<ComPtr> as *const () as usize,
                com_release::<ComPtr> as *const () as usize,
                make as *const () as usize,
                0,
            ]
        });
        let offered = MftRegisterTypeInfo {
            guid_major_type: get_guid(&input, &MF_MT_MAJOR_TYPE).unwrap(),
            guid_subtype: output,
        };
        let factory = ComPtr::from_raw(Class::new(table, input).cast()).unwrap();
        let name = to_wide_z("WM activation test");
        assert_eq!(
            MFTRegisterLocal(
                factory.as_ptr(),
                &category,
                name.as_ptr(),
                MFT_ENUM_FLAG_SYNCMFT,
                0,
                null(),
                1,
                &offered
            ),
            S_OK
        );
        factory
    }

    #[test]
    fn wm_activation_snapshots_configuration_and_routes_processing_to_the_registered_encoder() {
        unsafe {
            for video in [false, true] {
                let (make, major, encoded, raw, category, key, setting) = if video {
                    (
                        MFCreateWMVEncoderActivate as FactoryFn,
                        MF_MEDIA_TYPE_VIDEO,
                        WMV,
                        NV12,
                        CATEGORY_VIDEO_ENCODER,
                        MF_MT_FRAME_SIZE,
                        (1920u64 << 32) | 1080,
                    )
                } else {
                    (
                        MFCreateWMAEncoderActivate as FactoryFn,
                        MF_MEDIA_TYPE_AUDIO,
                        WMA,
                        PCM,
                        CATEGORY_AUDIO_ENCODER,
                        MF_MT_AUDIO_NUM_CHANNELS,
                        2,
                    )
                };
                let target = media(major, encoded);
                let props = new_store().unwrap();
                let slot = if video { 22 } else { 21 };
                set_attr(&target, slot, &key, setting).unwrap();
                assert_eq!(set_property(&props, 73), S_OK);
                let mut storage = [0xa5u8; 10];
                let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(make(target.as_ptr(), props.as_ptr(), out), S_OK);
                let activation = ComPtr::from_raw(out.read_unaligned()).unwrap();
                assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
                set_attr(&target, slot, &key, 1).unwrap();
                assert_eq!(set_property(&props, 45), S_OK);
                drop((target, props));

                // Registration happens after factory creation. Before the
                // registration there is no encoder matching this output.
                assert_eq!(
                    activate(&activation).unwrap_err(),
                    MF_E_TRANSCODE_NO_MATCHING_ENCODER
                );
                let factory = register(media(major, raw), category, encoded);
                let result = activate(&activation);
                assert_eq!(MFTUnregisterLocal(factory.as_ptr()), S_OK);
                drop(factory);
                let mft = result.unwrap();
                assert_eq!(activate(&activation).unwrap().as_ptr(), mft.as_ptr());
                let current =
                    |slot| receive_com(|out| com_call_slot(mft.as_ptr(), slot, 0, out as u64, 0));
                for (get, set, subtype) in [(17, 15, raw), (18, 16, encoded)] {
                    let ty = current(get).unwrap();
                    assert_eq!(get_guid(&ty, &MF_MT_SUBTYPE).unwrap(), subtype);
                    assert_eq!(get_attr(&ty, &key, video).unwrap(), Some(setting));
                    assert_eq!(
                        com_call_slot(mft.as_ptr(), set, 0, ty.as_usize() as u64, 1),
                        S_OK
                    );
                    set_attr(&ty, slot, &key, 1).unwrap();
                    assert_eq!(
                        com_call_slot(mft.as_ptr(), set, 0, ty.as_usize() as u64, 0),
                        MF_E_INVALIDMEDIATYPE
                    );
                    assert_eq!(
                        get_attr(&current(get).unwrap(), &key, video).unwrap(),
                        Some(setting)
                    );
                }
                let props = mft.query_interface(&IID_PROPERTY_STORE).unwrap();
                assert_eq!(
                    props.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                    mft.as_ptr()
                );
                assert_eq!(property_count(&props).unwrap(), 1);
                assert_eq!(set_property(&props, 22), STG_E_ACCESSDENIED);
                let mut buffers = [0u64; 4];
                let mut status = u32::MAX;
                assert_eq!(
                    com_call_slot_raw(
                        mft.as_ptr(),
                        25,
                        &[
                            0,
                            1,
                            buffers.as_mut_ptr() as u64,
                            (&mut status as *mut u32) as u64,
                        ]
                    )
                    .unwrap() as HRESULT,
                    MF_E_TRANSFORM_NEED_MORE_INPUT
                );
                assert_eq!(status, 0);
                let shutdown = mft.query_interface(&IID_IMFShutdown).unwrap();
                let mut status = u32::MAX;
                let read_status = |out: &mut u32| {
                    com_call_slot(shutdown.as_ptr(), 4, (out as *mut u32) as u64, 0, 0)
                };
                assert_eq!(read_status(&mut status), MF_E_INVALIDREQUEST);
                assert_eq!(com_call_slot(activation.as_ptr(), 34, 0, 0, 0), S_OK);
                assert_eq!(read_status(&mut status), S_OK);
                assert_eq!(status, 1);
                assert_eq!(current(18).unwrap_err(), MF_E_SHUTDOWN);
                assert_eq!(
                    activate(&activation).unwrap_err(),
                    MF_E_TRANSCODE_NO_MATCHING_ENCODER
                );
            }
        }
    }
}
