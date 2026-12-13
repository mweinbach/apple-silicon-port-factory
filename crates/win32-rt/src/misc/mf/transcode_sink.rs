//! MFCreateTranscodeSinkActivate and IMFTranscodeSinkInfoProvider.
//! ABI and lifecycle follow the Windows SDK mfidl.h and mfobjects.h.
//! https://learn.microsoft.com/windows/win32/api/mfidl/nn-mfidl-imftranscodesinkinfoprovider
//! https://learn.microsoft.com/windows/win32/api/mfobjects/nf-mfobjects-imfactivate-shutdownobject
//! https://learn.microsoft.com/windows/win32/api/mfobjects/nf-mfobjects-imfactivate-detachobject

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_slot, guid, read_guid, register_vtable_once, write_null_out, ComPtr,
    Guid, IID_IUnknown,
};
use crate::misc::mfasfsrcsnk::IID_IMFFinalizableMediaSink;
use crate::misc::mfmp4srcsnk::{
    mp4_supports_subtype, MFCreate3GPMediaSink, MFCreateMP3MediaSink, MFCreateMPEG4MediaSink,
};
use crate::misc::mfplat::attributes::{fill_attr_slots, AttrHeader, AttrStore};
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO,
};
use crate::misc::mfplat::{
    IID_IMFActivate, IID_IMFAttributes, IID_IMFMediaEventGenerator, MFCreateFile,
    MFCreateMediaType, MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST,
    MF_E_NOT_INITIALIZED, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::strings::{read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    check_hr, receive_com, transcode::IID_PROFILE, IID_IMFClockStateSink, IID_IMFMediaSink,
};

pub(super) const IID_PROVIDER: Guid = guid("8cffcd2e-5a03-4a3a-aff7-edcd107c620e");
const CONTAINER_TYPE: Guid = guid("150ff23f-4abc-478b-ac4f-e1916fba1cca");
pub(super) const MP3: Guid = guid("e438b912-83f1-4de6-9e3a-9ffbc6dd24d1");
pub(super) const ASF: Guid = guid("430f6f6e-b6bf-4fc1-a0bd-9ee46eee2afb");
const MPEG4: Guid = guid("dc6cd05d-b9d0-40ef-bd35-fa622c1ab28a");
const THREE_GP: Guid = guid("34c50167-4472-4f34-9ea0-c49fbacf037d");
pub(super) const MF_E_TRANSCODE_NO_CONTAINERTYPE: HRESULT = 0xc00d_a410u32 as HRESULT;
pub(super) const MF_E_TRANSCODE_INVALID_PROFILE: HRESULT = 0xc00d_a413u32 as HRESULT;

#[repr(C)]
#[derive(Default)]
struct SinkInfo {
    video_id: u32,
    video_pad: u32,
    video: *mut c_void,
    audio_id: u32,
    audio_pad: u32,
    audio: *mut c_void,
}

const _: () = {
    assert!(std::mem::size_of::<SinkInfo>() == 32);
    assert!(std::mem::offset_of!(SinkInfo, video) == 8);
    assert!(std::mem::offset_of!(SinkInfo, audio) == 24);
};

pub(super) unsafe fn get_guid(attrs: &ComPtr, key: &Guid) -> Result<Guid, HRESULT> {
    let mut result = Guid::ZERO;
    check_hr(com_call_slot(
        attrs.as_ptr(),
        10,
        (key as *const Guid) as u64,
        (&mut result as *mut Guid) as u64,
        0,
    ))?;
    Ok(result)
}

pub(super) unsafe fn profile_store(
    profile: &ComPtr,
    slot: usize,
) -> Result<Option<ComPtr>, HRESULT> {
    // GetAudioAttributes and GetVideoAttributes can succeed with NULL
    // when the corresponding output stream is absent.
    let mut ptr = null_mut::<c_void>();
    check_hr(com_call_slot(
        profile.as_ptr(),
        slot,
        (&mut ptr as *mut *mut c_void) as u64,
        0,
        0,
    ))?;
    Ok(ComPtr::from_raw(ptr))
}

pub(super) unsafe fn copy_type(attrs: &ComPtr) -> Result<ComPtr, HRESULT> {
    let ty = receive_com(|out| MFCreateMediaType(out))?;
    check_hr(com_call_slot(
        attrs.as_ptr(),
        32,
        ty.as_usize() as u64,
        0,
        0,
    ))?;
    Ok(ty)
}

unsafe fn stream_type(
    profile: &ComPtr,
    slot: usize,
    major: Guid,
) -> Result<Option<ComPtr>, HRESULT> {
    let Some(attrs) = profile_store(profile, slot)? else {
        return Ok(None);
    };
    let ty = copy_type(&attrs)?;
    match get_guid(&ty, &MF_MT_MAJOR_TYPE) {
        Ok(actual) if actual == major => {}
        Err(MF_E_ATTRIBUTENOTFOUND) => check_hr(com_call_slot(
            ty.as_ptr(),
            24,
            (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
            (&major as *const Guid) as u64,
            0,
        ))?,
        _ => return Err(MF_E_INVALIDMEDIATYPE),
    }
    if !matches!(get_guid(&ty, &MF_MT_SUBTYPE), Ok(subtype) if subtype != Guid::ZERO) {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    Ok(Some(ty))
}

struct Profile {
    kind: Guid,
    video: Option<ComPtr>,
    audio: Option<ComPtr>,
}

pub(super) unsafe fn container_type(container: &ComPtr) -> Result<Guid, HRESULT> {
    match get_guid(container, &CONTAINER_TYPE) {
        Ok(kind @ (MPEG4 | THREE_GP | MP3 | ASF)) => Ok(kind),
        Err(MF_E_ATTRIBUTENOTFOUND) => Err(MF_E_TRANSCODE_NO_CONTAINERTYPE),
        Ok(kind) => {
            log::warn!(target: "mf", "Unsupported transcode container {kind:?}");
            Err(MF_E_TRANSCODE_INVALID_PROFILE)
        }
        Err(_) => Err(MF_E_TRANSCODE_INVALID_PROFILE),
    }
}

// mfmp4srcsnk::create_container_sink numbers present streams from one,
// video first. The partial topology and GetSinkInfo must agree with it.
pub(super) fn stream_ids(video: bool, audio: bool) -> (u32, u32) {
    let video_id = u32::from(video);
    (video_id, if audio { 1 + video_id } else { 0 })
}

impl Profile {
    unsafe fn read(profile: *mut c_void) -> Result<Self, HRESULT> {
        let profile = receive_com(|out| com_call_qi(profile, &IID_PROFILE, out))?;
        let container = profile_store(&profile, 8)?.ok_or(MF_E_TRANSCODE_NO_CONTAINERTYPE)?;
        let kind = container_type(&container)?;
        // IMFTranscodeSinkInfoProvider is specified for 3GP, MP3 and MP4.
        // MFCreateTranscodeTopology routes ASF to its own activation object.
        if kind == ASF {
            return Err(MF_E_TRANSCODE_INVALID_PROFILE);
        }
        let video = stream_type(&profile, 6, MF_MEDIA_TYPE_VIDEO)?;
        let audio = stream_type(&profile, 4, MF_MEDIA_TYPE_AUDIO)?;
        if video.is_none() && audio.is_none() {
            return Err(MF_E_TRANSCODE_INVALID_PROFILE);
        }
        if kind == MP3 {
            let audio = audio.as_ref().ok_or(MF_E_TRANSCODE_INVALID_PROFILE)?;
            if video.is_some() || get_guid(audio, &MF_MT_SUBTYPE)? != mediatype_guid(0x55) {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
        } else {
            // Reject unsupported codecs before opening a file or activating
            // the caller's byte stream. Share the sink's codec table so a
            // deferred topology cannot advertise a track it cannot create.
            for (stream, major) in [(&video, MF_MEDIA_TYPE_VIDEO), (&audio, MF_MEDIA_TYPE_AUDIO)] {
                if let Some(ty) = stream {
                    let subtype = get_guid(ty, &MF_MT_SUBTYPE)?;
                    if !mp4_supports_subtype(kind == THREE_GP, major, subtype) {
                        log::warn!(target: "mf", "Unsupported transcode subtype {subtype:?} for container {kind:?}");
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                }
            }
        }
        Ok(Self { kind, video, audio })
    }

    unsafe fn info(&self) -> Result<SinkInfo, HRESULT> {
        // Return independent, caller-owned media types.
        let video = self.video.as_ref().map(|v| copy_type(v)).transpose()?;
        let audio = self.audio.as_ref().map(|a| copy_type(a)).transpose()?;
        let (video_id, audio_id) = stream_ids(video.is_some(), audio.is_some());
        Ok(SinkInfo {
            video_id,
            audio_id,
            video: video.map_or(null_mut(), ComPtr::into_raw),
            audio: audio.map_or(null_mut(), ComPtr::into_raw),
            ..Default::default()
        })
    }

    unsafe fn create_sink(&self, stream: &ComPtr) -> Result<ComPtr, HRESULT> {
        // Each sink checks the stream's capabilities. Propagate its specific
        // HRESULT (including MF_E_BYTESTREAM_NOT_SEEKABLE for MP4 and 3GP).
        let ptr = stream.as_ptr();
        let audio = self.audio.as_ref().map_or(null_mut(), ComPtr::as_ptr);
        let video = self.video.as_ref().map_or(null_mut(), ComPtr::as_ptr);
        match self.kind {
            MPEG4 => receive_com(|out| MFCreateMPEG4MediaSink(ptr, video, audio, out)),
            THREE_GP => receive_com(|out| MFCreate3GPMediaSink(ptr, video, audio, out)),
            MP3 => {
                let sink = receive_com(|out| MFCreateMP3MediaSink(ptr, out))?;
                // MFCreateMP3MediaSink creates its own default MPEG Layer 3
                // media type. Preserve the actual audio profile on the sink.
                let configure = || {
                    let stream =
                        receive_com(|out| com_call_slot(sink.as_ptr(), 7, 0, out as u64, 0))?;
                    let types =
                        receive_com(|out| com_call_slot(stream.as_ptr(), 9, out as u64, 0, 0))?;
                    check_hr(com_call_slot(types.as_ptr(), 6, audio as u64, 0, 0))
                };
                if let Err(hr) = configure() {
                    com_call_slot(sink.as_ptr(), 11, 0, 0, 0);
                    return Err(hr);
                }
                Ok(sink)
            }
            _ => Err(MF_E_TRANSCODE_INVALID_PROFILE),
        }
    }
}

enum Output {
    File(Vec<u16>),
    Stream(ComPtr),
}

impl Output {
    unsafe fn open(&self) -> Result<ComPtr, HRESULT> {
        match self {
            // Use the runtime's guest filesystem. The file is created only
            // at activation. Do not truncate an existing output file.
            Self::File(name) => receive_com(|out| MFCreateFile(2, 1, 0, name.as_ptr(), out)),
            Self::Stream(activate) => receive_com(|out| {
                com_call_slot(
                    activate.as_ptr(),
                    33,
                    (&IID_IMFByteStream as *const Guid) as u64,
                    out as u64,
                    0,
                )
            }),
        }
    }

    // The component that calls ActivateObject owns the matching shutdown
    // or detach. Otherwise an IMFActivate can return its previous stream
    // when the next sink is created, even after that stream was closed.
    unsafe fn release_stream(&self, shutdown: bool) -> HRESULT {
        match self {
            Self::File(_) => S_OK,
            Self::Stream(activate) => {
                com_call_slot(activate.as_ptr(), if shutdown { 34 } else { 35 }, 0, 0, 0)
            }
        }
    }
}

#[derive(Default)]
struct State {
    profile: Option<Arc<Profile>>,
    output: Option<Arc<Output>>,
    sink: Option<Arc<ComPtr>>,
    busy: bool,
}

#[repr(C)]
struct Activation {
    header: AttrHeader,
    provider: *const usize,
    state: Mutex<State>,
}

const PROVIDER: usize = std::mem::offset_of!(Activation, provider);

impl Activation {
    unsafe fn from<'a>(this: usize, offset: usize) -> Option<&'a Self> {
        (this > offset).then(|| &*((this - offset) as *const Self))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_output(&self, new: Output) -> HRESULT {
        let old = {
            let mut state = self.state();
            if state.busy
                || state.sink.is_some()
                || state
                    .output
                    .as_deref()
                    .is_some_and(|old| std::mem::discriminant(old) != std::mem::discriminant(&new))
            {
                return MF_E_INVALIDREQUEST;
            }
            state.output.replace(Arc::new(new))
        };
        drop(old);
        S_OK
    }

    unsafe fn instance(&self) -> Result<Arc<ComPtr>, HRESULT> {
        let (profile, output) = {
            let mut state = self.state();
            if let Some(sink) = &state.sink {
                return Ok(Arc::clone(sink));
            }
            if state.busy {
                return Err(MF_E_INVALIDREQUEST);
            }
            let profile = state.profile.clone().ok_or(MF_E_NOT_INITIALIZED)?;
            let output = state.output.clone().ok_or(MF_E_NOT_INITIALIZED)?;
            state.busy = true;
            (profile, output)
        };
        // The byte-stream activation can call back into this object. Do
        // not call a guest method or release a COM reference under state.
        let result = output.open().and_then(|stream| {
            let sink = profile.create_sink(&stream);
            if sink.is_err() {
                // Preserve the construction error even if cleanup fails.
                output.release_stream(true);
            }
            sink.map(Arc::new)
        });
        {
            let mut state = self.state();
            state.busy = false;
            if let Ok(sink) = &result {
                state.sink = Some(Arc::clone(sink));
            }
        }
        result
    }
}

unsafe extern "win64" fn query<const OFFSET: usize>(
    this: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let (Some(obj), Some(iid)) = (Activation::from(this, OFFSET), read_guid(riid)) else {
        return E_POINTER;
    };
    let offset = match iid {
        IID_IUnknown | IID_IMFAttributes | IID_IMFActivate => 0,
        IID_PROVIDER => PROVIDER,
        _ => return E_NOINTERFACE,
    };
    obj.header.refs.fetch_add(1, Ordering::Relaxed);
    out.write_unaligned((this - OFFSET + offset) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn provider_add_ref(this: usize) -> u32 {
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return 0;
    };
    obj.header.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn provider_release(this: usize) -> u32 {
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return 0;
    };
    let prev = obj.header.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw((this - PROVIDER) as *mut Activation));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn set_file(this: usize, name: *const u16) -> HRESULT {
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return E_INVALIDARG;
    };
    if name.is_null() {
        return E_POINTER;
    }
    let mut name = read_wide_units_z(name, DEFAULT_MAX_STR_LEN);
    if name.is_empty() || name.len() == DEFAULT_MAX_STR_LEN {
        return E_INVALIDARG;
    }
    // Validate a Windows file name before any activation or filesystem
    // access. The device path prefix and a drive-letter colon are special.
    const EXTENDED_PATH: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let tail = name.strip_prefix(&EXTENDED_PATH).unwrap_or(&name);
    let tail = match tail {
        [letter, colon, rest @ ..]
            if *colon == u16::from(b':')
                && u8::try_from(*letter).is_ok_and(|c| c.is_ascii_alphabetic()) =>
        {
            rest
        }
        _ => tail,
    };
    if tail.is_empty()
        || tail
            .last()
            .is_some_and(|&unit| matches!(u8::try_from(unit), Ok(b'/' | b'\\')))
        || tail.iter().any(|&unit| {
            matches!(
                u8::try_from(unit),
                Ok(0..=31 | b'"' | b'*' | b':' | b'<' | b'>' | b'?' | b'|')
            )
        })
    {
        return E_INVALIDARG;
    }
    name.push(0);
    obj.set_output(Output::File(name))
}

unsafe extern "win64" fn set_byte_stream(this: usize, stream: *mut c_void) -> HRESULT {
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return E_INVALIDARG;
    };
    if stream.is_null() {
        return E_POINTER;
    }
    let activate = match receive_com(|out| com_call_qi(stream, &IID_IMFActivate, out)) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if activate.as_usize() == this - PROVIDER {
        return E_INVALIDARG;
    }
    obj.set_output(Output::Stream(activate))
}

unsafe extern "win64" fn set_profile(this: usize, profile: *mut c_void) -> HRESULT {
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return E_INVALIDARG;
    };
    if profile.is_null() {
        return E_POINTER;
    }
    let profile = match Profile::read(profile) {
        Ok(value) => Arc::new(value),
        Err(hr) => return hr,
    };
    let old = {
        let mut state = obj.state();
        if state.busy || state.sink.is_some() {
            return MF_E_INVALIDREQUEST;
        }
        state.profile.replace(profile)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_info(this: usize, out: *mut SinkInfo) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(SinkInfo::default());
    let Some(obj) = Activation::from(this, PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(profile) = obj.state().profile.clone() else {
        return MF_E_NOT_INITIALIZED;
    };
    match profile.info() {
        Ok(info) => {
            out.write_unaligned(info);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn activate(
    this: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(obj) = Activation::from(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    // Avoid opening a file for an interface our container sinks cannot expose.
    if !matches!(
        iid,
        IID_IUnknown
            | IID_IMFMediaSink
            | IID_IMFFinalizableMediaSink
            | IID_IMFMediaEventGenerator
            | IID_IMFClockStateSink
    ) {
        return E_NOINTERFACE;
    }
    match obj.instance() {
        Ok(sink) => com_call_qi(sink.as_ptr(), &iid, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn release_instance<const SHUTDOWN: bool>(this: usize) -> HRESULT {
    let Some(obj) = Activation::from(this, 0) else {
        return E_INVALIDARG;
    };
    let (sink, output) = {
        let mut state = obj.state();
        if state.busy {
            return MF_E_INVALIDREQUEST;
        }
        let Some(sink) = state.sink.take() else {
            return S_OK;
        };
        state.busy = true;
        (sink, state.output.clone())
    };
    // Keep the activation reserved until both the sink and the stream's
    // activation have finished. Either callback may reenter this object.
    let sink_hr = if SHUTDOWN {
        com_call_slot(sink.as_ptr(), 11, 0, 0, 0)
    } else {
        S_OK
    };
    let stream_hr = output
        .as_deref()
        .map_or(S_OK, |o| o.release_stream(SHUTDOWN));
    {
        let mut state = obj.state();
        if !SHUTDOWN && stream_hr < 0 {
            // DetachObject is optional. If the stream could not be detached,
            // the caller can still use or shut down the original sink.
            state.sink = Some(sink);
        }
        state.busy = false;
    }
    if sink_hr < 0 {
        sink_hr
    } else {
        stream_hr
    }
}

pub(super) unsafe fn create(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static ACTIVATE: OnceLock<[usize; 36]> = OnceLock::new();
    static INFO: OnceLock<[usize; 7]> = OnceLock::new();
    let vtbl = register_vtable_once(&ACTIVATE, || {
        let mut table = [0; 36];
        table[..33].copy_from_slice(&fill_attr_slots::<Activation>(
            query::<0> as *const () as usize,
        ));
        table[33] = activate as *const () as usize;
        table[34] = release_instance::<true> as *const () as usize;
        table[35] = release_instance::<false> as *const () as usize;
        table
    });
    let provider = register_vtable_once(&INFO, || {
        [
            query::<PROVIDER> as *const () as usize,
            provider_add_ref as *const () as usize,
            provider_release as *const () as usize,
            set_file as *const () as usize,
            set_byte_stream as *const () as usize,
            set_profile as *const () as usize,
            get_info as *const () as usize,
        ]
    });
    let obj = Box::new(Activation {
        header: AttrHeader {
            vtbl,
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        provider,
        state: Mutex::new(State::default()),
    });
    out.write_unaligned(Box::into_raw(obj).cast());
    S_OK
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::misc::mf::{MFCreateTranscodeProfile, MFCreateTranscodeSinkActivate};
    use crate::misc::mfplat::mft_enum::create_activate_with_attrs_factory;
    use crate::misc::mfplat::{MFCreateAttributes, MFCreateMFByteStreamOnStream, MF_E_SHUTDOWN};
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use crate::types::TRUE;

    unsafe fn make_activation() -> (ComPtr, ComPtr) {
        let mut bytes = [0xabu8; 10];
        let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(MFCreateTranscodeSinkActivate(out), S_OK);
        let object = ComPtr::from_raw(out.read_unaligned()).unwrap();
        assert_eq!((bytes[0], bytes[9]), (0xab, 0xab));
        let provider = object.query_interface(&IID_PROVIDER).unwrap();
        assert_eq!(
            provider.query_interface(&IID_IUnknown).unwrap().as_ptr(),
            object.as_ptr()
        );
        assert_eq!(
            provider.query_interface(&IID_IMFActivate).unwrap().as_ptr(),
            object.as_ptr()
        );
        (object, provider)
    }

    unsafe fn set_store(profile: &ComPtr, slot: usize, key: Guid, val: Guid) {
        let attrs = receive_com(|out| MFCreateAttributes(out, 1)).unwrap();
        assert_eq!(
            com_call_slot(
                attrs.as_ptr(),
                24,
                (&key as *const Guid) as u64,
                (&val as *const Guid) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(
            com_call_slot(profile.as_ptr(), slot, attrs.as_usize() as u64, 0, 0),
            S_OK
        );
    }

    unsafe fn make_profile(kind: Guid, video: bool, audio: bool) -> ComPtr {
        let profile = receive_com(|out| MFCreateTranscodeProfile(out)).unwrap();
        set_store(&profile, 7, CONTAINER_TYPE, kind);
        if audio {
            set_store(
                &profile,
                3,
                MF_MT_SUBTYPE,
                mediatype_guid(if kind == MP3 { 0x55 } else { 0x1610 }),
            );
        }
        if video {
            set_store(
                &profile,
                5,
                MF_MT_SUBTYPE,
                mediatype_guid(u32::from_le_bytes(*b"H264")),
            );
        }
        profile
    }

    pub(in crate::misc::mf) unsafe fn stream_activation() -> ComPtr {
        let factory = create_activate_with_attrs_factory(Arc::new(|_, iid, out| {
            if *iid != IID_IMFByteStream {
                return E_NOINTERFACE;
            }
            let stream = match receive_com(|p| CreateStreamOnHGlobal(null_mut(), TRUE, p)) {
                Ok(stream) => stream,
                Err(hr) => return hr,
            };
            MFCreateMFByteStreamOnStream(stream.as_ptr(), out)
        }));
        ComPtr::from_raw(factory).unwrap()
    }

    unsafe fn activate_sink(object: &ComPtr) -> Result<ComPtr, HRESULT> {
        receive_com(|out| {
            com_call_slot(
                object.as_ptr(),
                33,
                (&IID_IMFMediaSink as *const Guid) as u64,
                out as u64,
                0,
            )
        })
    }

    #[test]
    fn transcode_provider_rejects_missing_or_incompatible_configuration() {
        unsafe {
            assert_eq!(
                crate::lookup("mf.dll", "MFCreateTranscodeSinkActivate"),
                Some(MFCreateTranscodeSinkActivate as *const ())
            );
            assert_eq!(MFCreateTranscodeSinkActivate(null_mut()), E_POINTER);
            let (object, provider) = make_activation();
            let attrs = object.query_interface(&IID_IMFAttributes).unwrap();
            let key = guid("00000000-0000-4356-ba54-0123456789ab");
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    24,
                    (&key as *const Guid) as u64,
                    (&MP3 as *const Guid) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(get_guid(&object, &key).unwrap(), MP3);
            let info = provider.as_ptr();
            let mut raw = [0xaau8; 34];
            let out = raw.as_mut_ptr().add(1).cast::<SinkInfo>();
            assert_eq!(
                com_call_slot(info, 6, out as u64, 0, 0),
                MF_E_NOT_INITIALIZED
            );
            assert_eq!(raw[1..33], [0; 32]);
            assert_eq!(activate_sink(&object).unwrap_err(), MF_E_NOT_INITIALIZED);
            for slot in [3, 4, 5, 6] {
                assert_eq!(com_call_slot(info, slot, 0, 0, 0), E_POINTER);
            }
            let empty = receive_com(|out| MFCreateTranscodeProfile(out)).unwrap();
            assert_eq!(
                com_call_slot(info, 5, empty.as_usize() as u64, 0, 0),
                MF_E_TRANSCODE_NO_CONTAINERTYPE
            );
            for (kind, video, audio, hr) in [
                (Guid::ZERO, true, true, MF_E_TRANSCODE_INVALID_PROFILE),
                (ASF, false, true, MF_E_TRANSCODE_INVALID_PROFILE),
                (MPEG4, false, false, MF_E_TRANSCODE_INVALID_PROFILE),
                (MP3, true, true, MF_E_INVALIDMEDIATYPE),
            ] {
                let profile = make_profile(kind, video, audio);
                assert_eq!(com_call_slot(info, 5, profile.as_usize() as u64, 0, 0), hr);
            }
            for (kind, slot, subtype) in [
                (MPEG4, 3, mediatype_guid(0x55)),
                (THREE_GP, 3, mediatype_guid(1)),
                (THREE_GP, 5, mediatype_guid(u32::from_le_bytes(*b"HEVC"))),
            ] {
                let profile = make_profile(kind, false, false);
                set_store(&profile, slot, MF_MT_SUBTYPE, subtype);
                assert_eq!(
                    com_call_slot(info, 5, profile.as_usize() as u64, 0, 0),
                    MF_E_INVALIDMEDIATYPE
                );
            }
            assert_eq!(
                com_call_slot(info, 4, object.as_usize() as u64, 0, 0),
                E_INVALIDARG
            );
            let empty_path = [0u16];
            assert_eq!(
                com_call_slot(info, 3, empty_path.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );
            // Setting a local output path does not touch the filesystem.
            for (path, expected) in [
                (r"C:", E_INVALIDARG),
                (r"9:\out.mp3", E_INVALIDARG),
                (r"\\?\C:\audio\", E_INVALIDARG),
                (r"\\?\C:\audio\out.mp3", S_OK),
                ("C:\\audio\\\u{1f3b5}.mp3", S_OK),
            ] {
                let wide = path.encode_utf16().chain([0]).collect::<Vec<_>>();
                assert_eq!(com_call_slot(info, 3, wide.as_ptr() as u64, 0, 0), expected);
            }
            let mut file: Vec<u16> = "test.mp3\0".encode_utf16().collect();
            assert_eq!(com_call_slot(info, 3, file.as_ptr() as u64, 0, 0), S_OK);
            file.fill(0);
            let stream = stream_activation();
            assert_eq!(
                com_call_slot(info, 4, stream.as_usize() as u64, 0, 0),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(activate_sink(&object).unwrap_err(), MF_E_NOT_INITIALIZED);
        }
    }

    #[test]
    fn activation_releases_failed_streams_and_reports_the_sinks_capability_error() {
        use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
        use crate::misc::mferror::MF_E_BYTESTREAM_NOT_SEEKABLE;

        struct Probe {
            owner: usize,
            caps: u32,
            queries: AtomicU32,
        }
        type Stream = ComObj<Probe>;
        unsafe extern "win64" fn query(
            this: *mut Stream,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IMFByteStream])
        }
        unsafe extern "win64" fn capabilities(this: *mut Stream, out: *mut u32) -> HRESULT {
            let probe = Stream::inner(this);
            if probe.queries.fetch_add(1, Ordering::AcqRel) != 0 {
                return crate::types::E_FAIL;
            }
            // A caller-owned byte stream can query the provider while its
            // sink is opening. Recursive activation must not open it twice.
            let mut nested = null_mut::<c_void>();
            let hr = com_call_slot(
                probe.owner as *mut c_void,
                33,
                (&IID_IMFMediaSink as *const Guid) as u64,
                (&mut nested as *mut *mut c_void) as u64,
                0,
            );
            if hr != MF_E_INVALIDREQUEST || !nested.is_null() {
                return crate::types::E_FAIL;
            }
            out.write_unaligned(probe.caps);
            S_OK
        }
        static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<Probe> as *const () as usize,
                com_release::<Probe> as *const () as usize,
                capabilities as *const () as usize,
            ]
        });
        unsafe {
            let (object, provider) = make_activation();
            let profile = make_profile(MPEG4, false, true);
            assert_eq!(
                com_call_slot(provider.as_ptr(), 5, profile.as_usize() as u64, 0, 0),
                S_OK
            );
            for (caps, error) in [(1, E_INVALIDARG), (2, MF_E_BYTESTREAM_NOT_SEEKABLE)] {
                let raw = Stream::new(
                    table,
                    Probe {
                        owner: object.as_usize(),
                        caps,
                        queries: AtomicU32::new(0),
                    },
                );
                let stream = ComPtr::from_raw(raw.cast()).unwrap();
                let retained = stream.clone();
                let factory = create_activate_with_attrs_factory(Arc::new(move |_, iid, out| {
                    com_call_qi(retained.as_ptr(), iid, out)
                }));
                let factory = ComPtr::from_raw(factory).unwrap();
                assert_eq!(
                    com_call_slot(provider.as_ptr(), 4, factory.as_usize() as u64, 0, 0),
                    S_OK
                );
                assert_eq!(activate_sink(&object).unwrap_err(), error);
                assert_eq!(Stream::inner(raw).queries.load(Ordering::Acquire), 1);
                // Only our reference and the factory closure remain. The
                // nested activation must drop its cached instance on error.
                assert_eq!(Stream::ref_count(raw), 2);
                let good = stream_activation();
                assert_eq!(
                    com_call_slot(provider.as_ptr(), 4, good.as_usize() as u64, 0, 0),
                    S_OK
                );
                drop(factory);
                assert_eq!(Stream::ref_count(raw), 1);
                drop(stream);
            }
            let sink = activate_sink(&object).unwrap();
            assert_eq!(com_call_slot(object.as_ptr(), 34, 0, 0, 0), S_OK);
            drop(sink);
        }
    }

    #[test]
    fn unsupported_byte_stream_detach_retains_the_sink_for_shutdown() {
        use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
        use crate::types::{E_FAIL, E_NOTIMPL};

        struct Probe {
            owner: usize,
            stream: ComPtr,
            callbacks: AtomicU32,
        }
        type TestFactory = ComObj<Probe>;
        unsafe extern "win64" fn query(
            this: *mut TestFactory,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IMFActivate])
        }
        unsafe extern "win64" fn open(
            this: *mut TestFactory,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let stream = &TestFactory::inner(this).stream;
            com_call_slot(stream.as_ptr(), 33, iid as u64, out as u64, 0)
        }
        unsafe extern "win64" fn release<const SHUTDOWN: bool>(this: *mut TestFactory) -> HRESULT {
            let probe = TestFactory::inner(this);
            let owner = probe.owner as *mut c_void;
            // A custom stream can call back into its sink activation. No
            // replacement may be opened while the old one is being retired.
            let mut out = null_mut::<c_void>();
            let hr = com_call_slot(
                owner,
                33,
                (&IID_IMFMediaSink as *const Guid) as u64,
                (&mut out as *mut *mut c_void) as u64,
                0,
            );
            if hr != MF_E_INVALIDREQUEST || !out.is_null() {
                drop(ComPtr::from_raw(out));
                return E_FAIL;
            }
            probe.callbacks.fetch_add(1, Ordering::Relaxed);
            if SHUTDOWN {
                com_call_slot(probe.stream.as_ptr(), 34, 0, 0, 0)
            } else {
                E_NOTIMPL
            }
        }

        static TABLE: OnceLock<[usize; 36]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut v = [0; 36];
            v[0] = query as *const () as usize;
            v[1] = com_add_ref::<Probe> as *const () as usize;
            v[2] = com_release::<Probe> as *const () as usize;
            v[33] = open as *const () as usize;
            v[34] = release::<true> as *const () as usize;
            v[35] = release::<false> as *const () as usize;
            v
        });
        unsafe {
            let (object, provider) = make_activation();
            let raw = TestFactory::new(
                table,
                Probe {
                    owner: object.as_usize(),
                    stream: stream_activation(),
                    callbacks: AtomicU32::new(0),
                },
            );
            let factory = ComPtr::from_raw(raw.cast()).unwrap();
            let profile = make_profile(MP3, false, true);
            assert_eq!(
                com_call_slot(provider.as_ptr(), 5, profile.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(provider.as_ptr(), 4, factory.as_usize() as u64, 0, 0),
                S_OK
            );
            let sink = activate_sink(&object).unwrap();
            assert_eq!(com_call_slot(object.as_ptr(), 35, 0, 0, 0), E_NOTIMPL);
            assert_eq!(activate_sink(&object).unwrap().as_ptr(), sink.as_ptr());
            assert_eq!(com_call_slot(object.as_ptr(), 34, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(object.as_ptr(), 34, 0, 0, 0), S_OK);
            assert_eq!(TestFactory::inner(raw).callbacks.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn transcode_profiles_match_the_activated_memory_sinks_and_lifetime() {
        unsafe {
            for (kind, video, audio) in [
                (MPEG4, true, true),
                (THREE_GP, true, false),
                (MP3, false, true),
            ] {
                let (object, provider) = make_activation();
                let profile = make_profile(kind, video, audio);
                assert_eq!(
                    com_call_slot(provider.as_ptr(), 5, profile.as_usize() as u64, 0, 0),
                    S_OK
                );
                drop(profile);
                let mut storage = [0xfau8; 34];
                let out = storage.as_mut_ptr().add(1).cast::<SinkInfo>();
                assert_eq!(com_call_slot(provider.as_ptr(), 6, out as u64, 0, 0), S_OK);
                assert_eq!((storage[0], storage[33]), (0xfa, 0xfa));
                let info = out.read_unaligned();
                assert_eq!(info.video_id, u32::from(video));
                assert_eq!(info.audio_id, if audio { 1 + u32::from(video) } else { 0 });
                assert_eq!(!info.video.is_null(), video);
                assert_eq!(!info.audio.is_null(), audio);
                assert_eq!(activate_sink(&object).unwrap_err(), MF_E_NOT_INITIALIZED);
                let stream = stream_activation();
                assert_eq!(
                    com_call_slot(provider.as_ptr(), 4, stream.as_usize() as u64, 0, 0),
                    S_OK
                );
                let byte_stream = || {
                    receive_com(|out| {
                        com_call_slot(
                            stream.as_ptr(),
                            33,
                            (&IID_IMFByteStream as *const Guid) as u64,
                            out as u64,
                            0,
                        )
                    })
                    .unwrap()
                };
                let sink = activate_sink(&object).unwrap();
                let first_stream = byte_stream();
                assert_eq!(activate_sink(&object).unwrap().as_ptr(), sink.as_ptr());
                assert_eq!(byte_stream().as_ptr(), first_stream.as_ptr());
                for (id, ptr, major) in [
                    (info.video_id, info.video, MF_MEDIA_TYPE_VIDEO),
                    (info.audio_id, info.audio, MF_MEDIA_TYPE_AUDIO),
                ] {
                    let Some(expected) = ComPtr::from_raw(ptr) else {
                        continue;
                    };
                    assert_eq!(get_guid(&expected, &MF_MT_MAJOR_TYPE).unwrap(), major);
                    let stream = receive_com(|out| {
                        com_call_slot(sink.as_ptr(), 8, id as u64, out as u64, 0)
                    })
                    .unwrap();
                    let handler =
                        receive_com(|out| com_call_slot(stream.as_ptr(), 9, out as u64, 0, 0))
                            .unwrap();
                    let actual =
                        receive_com(|out| com_call_slot(handler.as_ptr(), 7, out as u64, 0, 0))
                            .unwrap();
                    assert_eq!(
                        get_guid(&actual, &MF_MT_SUBTYPE),
                        get_guid(&expected, &MF_MT_SUBTYPE)
                    );
                }
                // Detach leaves the first sink usable and forces the next
                // activation to create another independent sink.
                assert_eq!(com_call_slot(object.as_ptr(), 35, 0, 0, 0), S_OK);
                let mut count = 0u32;
                let count_ptr = (&mut count as *mut u32) as u64;
                assert_eq!(com_call_slot(sink.as_ptr(), 6, count_ptr, 0, 0), S_OK);
                assert_eq!(count, u32::from(video) + u32::from(audio));
                let next = activate_sink(&object).unwrap();
                assert_ne!(next.as_ptr(), sink.as_ptr());
                let next_stream = byte_stream();
                assert_ne!(next_stream.as_ptr(), first_stream.as_ptr());
                assert_eq!(com_call_slot(object.as_ptr(), 34, 0, 0, 0), S_OK);
                assert_ne!(byte_stream().as_ptr(), next_stream.as_ptr());
                assert_eq!(com_call_slot(stream.as_ptr(), 34, 0, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(next.as_ptr(), 6, count_ptr, 0, 0),
                    MF_E_SHUTDOWN
                );
                assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
            }
        }
    }
}
