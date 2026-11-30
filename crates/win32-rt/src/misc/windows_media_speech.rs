// Ported from Wine 11.23 dlls/windows.media.speech/ (LGPL-2.1-or-later)
//! `windows.media.speech.dll`: WinRT `Windows.Media.SpeechSynthesis` and
//! `Windows.Media.SpeechRecognition` runtime.
//!
//! Exposes `DllCanUnloadNow` (@1), `DllGetActivationFactory` (@2), and
//! `DllGetClassObject` (@3) for:
//! - `Windows.Media.SpeechSynthesis.SpeechSynthesizer`
//!   (`IInstalledVoicesStatic`, `ISpeechSynthesizer`, `ISpeechSynthesizer2`,
//!   `IVoiceInformation`, `ISpeechSynthesizerOptions{,2,3}`, `ISpeechSynthesisStream`, `IClosable`)
//! - `Windows.Media.SpeechRecognition.SpeechRecognizer`
//!   (`ISpeechRecognizerStatics{,2}`, `ISpeechRecognizerFactory`, `ISpeechRecognizer{,2}`,
//!   `ISpeechRecognizerTimeouts`, `ISpeechRecognizerUIOptions`,
//!   `ISpeechContinuousRecognitionSession`, `ISpeechRecognitionCompilationResult`, `IClosable`)
//! - `Windows.Media.SpeechRecognition.SpeechRecognitionListConstraint`
//!   (`ISpeechRecognitionListConstraintFactory`, `ISpeechRecognitionListConstraint`,
//!   `ISpeechRecognitionConstraint`)

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    collect_iterable_hstrings, create_completed_async_action, create_completed_async_bool,
    create_completed_async_obj, create_hstring_vector, create_obj_vector_view, write_hstring_out,
    write_iids_out, write_trust_level, EventTokenTable, VectorIids, CLASS_E_CLASSNOTAVAILABLE,
    IID_IClosable,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllCanUnloadNow"),
    (2, "DllGetActivationFactory"),
    (3, "DllGetClassObject"),
];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.speechsynthesis.idl, speechrecognition.idl)
// ---------------------------------------------------------------------------

pub const IID_ISpeechSynthesisStream: Guid = guid("83e46e93-244c-4622-ba0b-6229c4d0d65d");
pub const IID_ISpeechSynthesizer: Guid = guid("ce9f7c76-97f4-4ced-ad68-d51c458e45c6");
pub const IID_ISpeechSynthesizer2: Guid = guid("a7c5ecb2-4339-4d6a-bbf8-c7a4f1544c2e");
pub const IID_IVoiceInformation: Guid = guid("b127d6a4-1291-4604-aa9c-83134083352c");
pub const IID_ISpeechSynthesizerOptions: Guid = guid("a0e23871-cc3d-43c9-91b1-ee185324d83d");
pub const IID_ISpeechSynthesizerOptions2: Guid = guid("1cbef60e-119c-4bed-b118-d250c3a25793");
pub const IID_ISpeechSynthesizerOptions3: Guid = guid("401ed877-902c-4814-a582-a5d0c0769fa8");
pub const IID_IInstalledVoicesStatic: Guid = guid("7d526ecc-7533-4c3f-85be-888c2baeebdc");

pub const IID_ISpeechRecognizer: Guid = guid("0bc3c9cb-c26a-40f2-aeb5-8096b2e48073");
pub const IID_ISpeechRecognizer2: Guid = guid("63c9baf1-91e3-4ea4-86a1-7c3867d084a6");
pub const IID_ISpeechRecognizerFactory: Guid = guid("60c488dd-7fb8-4033-ac70-d046f64818e1");
pub const IID_ISpeechRecognizerStatics: Guid = guid("87a35eac-a7dc-4b0b-bcc9-24f47c0b7ebf");
pub const IID_ISpeechRecognizerStatics2: Guid = guid("1d1b0d95-7565-4ef9-a2f3-ba15162a96cf");
pub const IID_ISpeechRecognizerTimeouts: Guid = guid("2ef76fca-6a3c-4dca-a153-df1bc88a79af");
pub const IID_ISpeechRecognizerUIOptions: Guid = guid("7888d641-b92b-44ba-a25f-d1864630641f");
pub const IID_ISpeechContinuousRecognitionSession: Guid =
    guid("6a213c04-6614-49f8-99a2-b5e9b3a085c8");
pub const IID_ISpeechRecognitionCompilationResult: Guid =
    guid("407e6c5d-6ac7-4da4-9cc1-2fce32cf7489");
pub const IID_ISpeechRecognitionConstraint: Guid = guid("79ac1628-4d68-43c4-8911-40dc4101b55b");
pub const IID_ISpeechRecognitionListConstraint: Guid =
    guid("09c487e9-e4ad-4526-81f2-4946fb481d98");
pub const IID_ISpeechRecognitionListConstraintFactory: Guid =
    guid("40f3cdc7-562a-426a-9f3b-3b4e282be1d5");

pub const IID_IVectorView_VoiceInformation: Guid = guid("ee8d63ce-51ac-5984-891b-d232fa7f6453");
pub const IID_IIterable_VoiceInformation: Guid = guid("3c33bb52-bd98-5c8c-adee-ee8da0628efc");
pub const IID_IIterator_VoiceInformation: Guid = guid("12d40a27-ae8d-5fb0-8fed-00165d59c6ab");
pub const IID_IAsyncOperation_SpeechSynthesisStream: Guid =
    guid("df9d48ad-9cea-560c-9edc-cb8852cb55e3");
pub const IID_IAsyncOperation_SpeechRecognitionCompilationResult: Guid =
    guid("a392249a-e28a-564a-9e73-1dda63ca643c");
const IID_IAsyncOperation_bool: Guid = guid("cdb5efb3-5788-509d-9be1-71ccb8a3362a");

const CLASS_SYNTHESIZER: &str = "Windows.Media.SpeechSynthesis.SpeechSynthesizer";
const CLASS_RECOGNIZER: &str = "Windows.Media.SpeechRecognition.SpeechRecognizer";
const CLASS_LIST_CONSTRAINT: &str =
    "Windows.Media.SpeechRecognition.SpeechRecognitionListConstraint";

// VoiceGender: Male = 0, Female = 1
const VOICE_GENDER_FEMALE: i32 = 1;
const VOICE_GENDER_MALE: i32 = 0;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_ISpeechSynthesizer, "ISpeechSynthesizer");
        name_iid(IID_ISpeechSynthesizer2, "ISpeechSynthesizer2");
        name_iid(IID_IVoiceInformation, "IVoiceInformation");
        name_iid(IID_IInstalledVoicesStatic, "IInstalledVoicesStatic");
        name_iid(IID_ISpeechRecognizer, "ISpeechRecognizer");
        name_iid(IID_ISpeechRecognizer2, "ISpeechRecognizer2");
        name_iid(
            IID_ISpeechRecognitionListConstraint,
            "ISpeechRecognitionListConstraint",
        );
    });
}

// ---------------------------------------------------------------------------
// `IVoiceInformation`
// ---------------------------------------------------------------------------

#[repr(C)]
struct VoiceInfoObj {
    vtbl: *const usize,
    refs: AtomicU32,
    display_name: String,
    id: String,
    language: String,
    description: String,
    gender: i32,
}

static VOICE_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

unsafe extern "win64" fn vi_qi(this: *mut VoiceInfoObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IVoiceInformation {
        vi_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn vi_add_ref(this: *mut VoiceInfoObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn vi_release(this: *mut VoiceInfoObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn vi_get_iids(_this: *mut VoiceInfoObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IVoiceInformation], c, i)
}
unsafe extern "win64" fn vi_get_rcn(_this: *mut VoiceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.SpeechSynthesis.VoiceInformation", out)
}
unsafe extern "win64" fn vi_get_trust(_this: *mut VoiceInfoObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn vi_get_display_name(this: *mut VoiceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).display_name, out)
}
unsafe extern "win64" fn vi_get_id(this: *mut VoiceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).id, out)
}
unsafe extern "win64" fn vi_get_language(this: *mut VoiceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).language, out)
}
unsafe extern "win64" fn vi_get_description(this: *mut VoiceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).description, out)
}
unsafe extern "win64" fn vi_get_gender(this: *mut VoiceInfoObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).gender);
    S_OK
}

fn voice_info_vtbl() -> *const usize {
    register_vtable_once(&VOICE_INFO_VTBL, || {
        [
            vi_qi as *const () as usize,
            vi_add_ref as *const () as usize,
            vi_release as *const () as usize,
            vi_get_iids as *const () as usize,
            vi_get_rcn as *const () as usize,
            vi_get_trust as *const () as usize,
            vi_get_display_name as *const () as usize,
            vi_get_id as *const () as usize,
            vi_get_language as *const () as usize,
            vi_get_description as *const () as usize,
            vi_get_gender as *const () as usize,
        ]
    })
}

fn create_default_voice() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(VoiceInfoObj {
        vtbl: voice_info_vtbl(),
        refs: AtomicU32::new(1),
        display_name: "Microsoft Zira".to_string(),
        id: "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices\\Tokens\\MSTTS_V110_enUS_ZiraM".to_string(),
        language: "en-US".to_string(),
        description: "Microsoft Zira - English (United States)".to_string(),
        gender: VOICE_GENDER_FEMALE,
    })) as *mut c_void
}

fn create_david_voice() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(VoiceInfoObj {
        vtbl: voice_info_vtbl(),
        refs: AtomicU32::new(1),
        display_name: "Microsoft David".to_string(),
        id: "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices\\Tokens\\MSTTS_V110_enUS_DavidM".to_string(),
        language: "en-US".to_string(),
        description: "Microsoft David - English (United States)".to_string(),
        gender: VOICE_GENDER_MALE,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `ISpeechSynthesizerOptions` / `2` / `3`
// ---------------------------------------------------------------------------

struct SynthOptionsData {
    word_boundary: bool,
    sentence_boundary: bool,
    audio_volume: f64,
    speaking_rate: f64,
    audio_pitch: f64,
    appended_silence: i32,
    punctuation_silence: i32,
}

#[repr(C)]
struct SynthOptionsObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    vtbl3: *const usize,
    refs: AtomicU32,
    data: Mutex<SynthOptionsData>,
}

static SOPT_VTBL1: OnceLock<[usize; 10]> = OnceLock::new();
static SOPT_VTBL2: OnceLock<[usize; 12]> = OnceLock::new();
static SOPT_VTBL3: OnceLock<[usize; 10]> = OnceLock::new();

impl SynthOptionsObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl2)) as *mut Self
    }
    unsafe fn from_v3(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl3)) as *mut Self
    }
}

unsafe extern "win64" fn sopt_qi(this: *mut SynthOptionsObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechSynthesizerOptions {
        sopt_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechSynthesizerOptions2 {
        sopt_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechSynthesizerOptions3 {
        sopt_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl3) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn sopt_add_ref(this: *mut SynthOptionsObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn sopt_release(this: *mut SynthOptionsObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn sopt_get_iids(_this: *mut SynthOptionsObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(
        &[IID_ISpeechSynthesizerOptions, IID_ISpeechSynthesizerOptions2, IID_ISpeechSynthesizerOptions3],
        c,
        i,
    )
}
unsafe extern "win64" fn sopt_get_rcn(_this: *mut SynthOptionsObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.SpeechSynthesis.SpeechSynthesizerOptions", out)
}
unsafe extern "win64" fn sopt_get_trust(_this: *mut SynthOptionsObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn sopt_get_wb(this: *mut SynthOptionsObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).data.lock().unwrap_or_else(|e| e.into_inner()).word_boundary as u8);
    S_OK
}
unsafe extern "win64" fn sopt_put_wb(this: *mut SynthOptionsObj, v: u8) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).word_boundary = v != 0;
    S_OK
}
unsafe extern "win64" fn sopt_get_sb(this: *mut SynthOptionsObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).data.lock().unwrap_or_else(|e| e.into_inner()).sentence_boundary as u8);
    S_OK
}
unsafe extern "win64" fn sopt_put_sb(this: *mut SynthOptionsObj, v: u8) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).sentence_boundary = v != 0;
    S_OK
}

unsafe extern "win64" fn sopt2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    sopt_qi(SynthOptionsObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn sopt2_add_ref(p: *mut c_void) -> u32 { sopt_add_ref(SynthOptionsObj::from_v2(p)) }
unsafe extern "win64" fn sopt2_release(p: *mut c_void) -> u32 { sopt_release(SynthOptionsObj::from_v2(p)) }
unsafe extern "win64" fn sopt2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    sopt_get_iids(SynthOptionsObj::from_v2(p), c, i)
}
unsafe extern "win64" fn sopt2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    sopt_get_rcn(SynthOptionsObj::from_v2(p), out)
}
unsafe extern "win64" fn sopt2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    sopt_get_trust(SynthOptionsObj::from_v2(p), out)
}
unsafe extern "win64" fn sopt2_get_vol(p: *mut c_void, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).audio_volume);
    S_OK
}
unsafe extern "win64" fn sopt2_put_vol(p: *mut c_void, v: f64) -> HRESULT {
    if !v.is_finite() || !(0.0..=1.0).contains(&v) { return E_INVALIDARG; }
    (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).audio_volume = v;
    S_OK
}
crate::win64_bridge!(fn sopt2_put_vol(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn sopt2_get_rate(p: *mut c_void, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).speaking_rate);
    S_OK
}
unsafe extern "win64" fn sopt2_put_rate(p: *mut c_void, v: f64) -> HRESULT {
    if !v.is_finite() || !(0.5..=6.0).contains(&v) { return E_INVALIDARG; }
    (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).speaking_rate = v;
    S_OK
}
crate::win64_bridge!(fn sopt2_put_rate(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn sopt2_get_pitch(p: *mut c_void, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).audio_pitch);
    S_OK
}
unsafe extern "win64" fn sopt2_put_pitch(p: *mut c_void, v: f64) -> HRESULT {
    if !v.is_finite() || !(0.0..=2.0).contains(&v) { return E_INVALIDARG; }
    (*SynthOptionsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).audio_pitch = v;
    S_OK
}
crate::win64_bridge!(fn sopt2_put_pitch(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn sopt3_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    sopt_qi(SynthOptionsObj::from_v3(p), riid, ppv)
}
unsafe extern "win64" fn sopt3_add_ref(p: *mut c_void) -> u32 { sopt_add_ref(SynthOptionsObj::from_v3(p)) }
unsafe extern "win64" fn sopt3_release(p: *mut c_void) -> u32 { sopt_release(SynthOptionsObj::from_v3(p)) }
unsafe extern "win64" fn sopt3_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    sopt_get_iids(SynthOptionsObj::from_v3(p), c, i)
}
unsafe extern "win64" fn sopt3_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    sopt_get_rcn(SynthOptionsObj::from_v3(p), out)
}
unsafe extern "win64" fn sopt3_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    sopt_get_trust(SynthOptionsObj::from_v3(p), out)
}
unsafe extern "win64" fn sopt3_get_app(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SynthOptionsObj::from_v3(p)).data.lock().unwrap_or_else(|e| e.into_inner()).appended_silence);
    S_OK
}
unsafe extern "win64" fn sopt3_put_app(p: *mut c_void, v: i32) -> HRESULT {
    (*SynthOptionsObj::from_v3(p)).data.lock().unwrap_or_else(|e| e.into_inner()).appended_silence = v;
    S_OK
}
unsafe extern "win64" fn sopt3_get_punct(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SynthOptionsObj::from_v3(p)).data.lock().unwrap_or_else(|e| e.into_inner()).punctuation_silence);
    S_OK
}
unsafe extern "win64" fn sopt3_put_punct(p: *mut c_void, v: i32) -> HRESULT {
    (*SynthOptionsObj::from_v3(p)).data.lock().unwrap_or_else(|e| e.into_inner()).punctuation_silence = v;
    S_OK
}

fn sopt_vtbl1() -> *const usize {
    register_vtable_once(&SOPT_VTBL1, || {
        [
            sopt_qi as *const () as usize,
            sopt_add_ref as *const () as usize,
            sopt_release as *const () as usize,
            sopt_get_iids as *const () as usize,
            sopt_get_rcn as *const () as usize,
            sopt_get_trust as *const () as usize,
            sopt_get_wb as *const () as usize,
            sopt_put_wb as *const () as usize,
            sopt_get_sb as *const () as usize,
            sopt_put_sb as *const () as usize,
        ]
    })
}
fn sopt_vtbl2() -> *const usize {
    register_vtable_once(&SOPT_VTBL2, || {
        [
            sopt2_qi as *const () as usize,
            sopt2_add_ref as *const () as usize,
            sopt2_release as *const () as usize,
            sopt2_get_iids as *const () as usize,
            sopt2_get_rcn as *const () as usize,
            sopt2_get_trust as *const () as usize,
            sopt2_get_vol as *const () as usize,
            crate::bridge_entry!(sopt2_put_vol) as usize,
            sopt2_get_rate as *const () as usize,
            crate::bridge_entry!(sopt2_put_rate) as usize,
            sopt2_get_pitch as *const () as usize,
            crate::bridge_entry!(sopt2_put_pitch) as usize,
        ]
    })
}
fn sopt_vtbl3() -> *const usize {
    register_vtable_once(&SOPT_VTBL3, || {
        [
            sopt3_qi as *const () as usize,
            sopt3_add_ref as *const () as usize,
            sopt3_release as *const () as usize,
            sopt3_get_iids as *const () as usize,
            sopt3_get_rcn as *const () as usize,
            sopt3_get_trust as *const () as usize,
            sopt3_get_app as *const () as usize,
            sopt3_put_app as *const () as usize,
            sopt3_get_punct as *const () as usize,
            sopt3_put_punct as *const () as usize,
        ]
    })
}

fn create_synth_options() -> *mut SynthOptionsObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(SynthOptionsObj {
        vtbl1: sopt_vtbl1(),
        vtbl2: sopt_vtbl2(),
        vtbl3: sopt_vtbl3(),
        refs: AtomicU32::new(1),
        data: Mutex::new(SynthOptionsData {
            word_boundary: false,
            sentence_boundary: false,
            audio_volume: 1.0,
            speaking_rate: 1.0,
            audio_pitch: 1.0,
            appended_silence: 0,
            punctuation_silence: 0,
        }),
    }))
}

// ---------------------------------------------------------------------------
// `ISpeechSynthesisStream` (minimal PCM-WAV backed stream object)
// ---------------------------------------------------------------------------

#[repr(C)]
struct SynthStreamObj {
    vtbl_stream: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
}

static SYNTH_STREAM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static SYNTH_STREAM_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl SynthStreamObj {
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_close)) as *mut Self
    }
}

unsafe extern "win64" fn sstm_qi(this: *mut SynthStreamObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechSynthesisStream {
        sstm_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        sstm_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn sstm_add_ref(this: *mut SynthStreamObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn sstm_release(this: *mut SynthStreamObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn sstm_get_iids(_this: *mut SynthStreamObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISpeechSynthesisStream, IID_IClosable], c, i)
}
unsafe extern "win64" fn sstm_get_rcn(_this: *mut SynthStreamObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.SpeechSynthesis.SpeechSynthesisStream", out)
}
unsafe extern "win64" fn sstm_get_trust(_this: *mut SynthStreamObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn sstm_get_markers(_this: *mut SynthStreamObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let view = create_obj_vector_view(
        VectorIids {
            view: guid("b543562c-02b1-5824-80a8-9854130cdadd"),
            iterable: guid("a1c0a397-0364-5e4c-9dca-7cd7011bd114"),
            iterator: guid("f464661e-88bc-5cea-93cd-0c123f17d258"),
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Media.IMediaMarker>",
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn sstm_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    sstm_qi(SynthStreamObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn sstm_cl_add_ref(p: *mut c_void) -> u32 { sstm_add_ref(SynthStreamObj::from_close(p)) }
unsafe extern "win64" fn sstm_cl_release(p: *mut c_void) -> u32 { sstm_release(SynthStreamObj::from_close(p)) }
unsafe extern "win64" fn sstm_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    sstm_get_iids(SynthStreamObj::from_close(p), c, i)
}
unsafe extern "win64" fn sstm_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    sstm_get_rcn(SynthStreamObj::from_close(p), out)
}
unsafe extern "win64" fn sstm_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    sstm_get_trust(SynthStreamObj::from_close(p), out)
}
unsafe extern "win64" fn sstm_cl_close(_p: *mut c_void) -> HRESULT { S_OK }

fn synth_stream_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_STREAM_VTBL, || {
        [
            sstm_qi as *const () as usize,
            sstm_add_ref as *const () as usize,
            sstm_release as *const () as usize,
            sstm_get_iids as *const () as usize,
            sstm_get_rcn as *const () as usize,
            sstm_get_trust as *const () as usize,
            sstm_get_markers as *const () as usize,
        ]
    })
}
fn synth_stream_close_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_STREAM_CLOSE_VTBL, || {
        [
            sstm_cl_qi as *const () as usize,
            sstm_cl_add_ref as *const () as usize,
            sstm_cl_release as *const () as usize,
            sstm_cl_get_iids as *const () as usize,
            sstm_cl_get_rcn as *const () as usize,
            sstm_cl_get_trust as *const () as usize,
            sstm_cl_close as *const () as usize,
        ]
    })
}

fn create_synth_stream() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(SynthStreamObj {
        vtbl_stream: synth_stream_vtbl(),
        vtbl_close: synth_stream_close_vtbl(),
        refs: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `SpeechSynthesizer` (`ISpeechSynthesizer` + `ISpeechSynthesizer2` + `IClosable`)
// ---------------------------------------------------------------------------

struct SynthState {
    voice: usize,
    options: *mut SynthOptionsObj,
}

#[repr(C)]
struct SpeechSynthObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    state: Mutex<SynthState>,
}

static SYNTH_VTBL1: OnceLock<[usize; 10]> = OnceLock::new();
static SYNTH_VTBL2: OnceLock<[usize; 7]> = OnceLock::new();
static SYNTH_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl SpeechSynthObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl2)) as *mut Self
    }
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_close)) as *mut Self
    }
}

unsafe extern "win64" fn syn_qi(this: *mut SpeechSynthObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechSynthesizer {
        syn_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechSynthesizer2 {
        syn_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        syn_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn syn_add_ref(this: *mut SpeechSynthObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn syn_release(this: *mut SpeechSynthObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (v, o) = {
            let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let v = g.voice;
            let o = g.options;
            g.voice = 0;
            g.options = std::ptr::null_mut();
            (v, o)
        };
        if v != 0 { com_call_release(v as *mut c_void); }
        if !o.is_null() { sopt_release(o); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn syn_get_iids(_this: *mut SpeechSynthObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISpeechSynthesizer, IID_ISpeechSynthesizer2, IID_IClosable], c, i)
}
unsafe extern "win64" fn syn_get_rcn(_this: *mut SpeechSynthObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_SYNTHESIZER, out)
}
unsafe extern "win64" fn syn_get_trust(_this: *mut SpeechSynthObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn syn_synth_text_async(
    _this: *mut SpeechSynthObj,
    _text: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let stm = create_synth_stream();
    let op = create_completed_async_obj(
        IID_IAsyncOperation_SpeechSynthesisStream,
        "Windows.Foundation.IAsyncOperation`1<Windows.Media.SpeechSynthesis.SpeechSynthesisStream>",
        stm,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn syn_put_voice(this: *mut SpeechSynthObj, voice: *mut c_void) -> HRESULT {
    if voice.is_null() { return E_INVALIDARG; }
    com_call_add_ref(voice);
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.voice;
        g.voice = voice as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn syn_get_voice(this: *mut SpeechSynthObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).voice;
    if v != 0 {
        com_call_add_ref(v as *mut c_void);
        std::ptr::write_unaligned(out, v as *mut c_void);
    } else {
        write_null_out(out);
    }
    S_OK
}

unsafe extern "win64" fn syn2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    syn_qi(SpeechSynthObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn syn2_add_ref(p: *mut c_void) -> u32 { syn_add_ref(SpeechSynthObj::from_v2(p)) }
unsafe extern "win64" fn syn2_release(p: *mut c_void) -> u32 { syn_release(SpeechSynthObj::from_v2(p)) }
unsafe extern "win64" fn syn2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    syn_get_iids(SpeechSynthObj::from_v2(p), c, i)
}
unsafe extern "win64" fn syn2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    syn_get_rcn(SpeechSynthObj::from_v2(p), out)
}
unsafe extern "win64" fn syn2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    syn_get_trust(SpeechSynthObj::from_v2(p), out)
}
unsafe extern "win64" fn syn2_get_options(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let opts = (*SpeechSynthObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).options;
    sopt_add_ref(opts);
    std::ptr::write_unaligned(out, opts as *mut c_void);
    S_OK
}

unsafe extern "win64" fn syn_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    syn_qi(SpeechSynthObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn syn_cl_add_ref(p: *mut c_void) -> u32 { syn_add_ref(SpeechSynthObj::from_close(p)) }
unsafe extern "win64" fn syn_cl_release(p: *mut c_void) -> u32 { syn_release(SpeechSynthObj::from_close(p)) }
unsafe extern "win64" fn syn_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    syn_get_iids(SpeechSynthObj::from_close(p), c, i)
}
unsafe extern "win64" fn syn_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    syn_get_rcn(SpeechSynthObj::from_close(p), out)
}
unsafe extern "win64" fn syn_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    syn_get_trust(SpeechSynthObj::from_close(p), out)
}
unsafe extern "win64" fn syn_cl_close(_p: *mut c_void) -> HRESULT { S_OK }

fn synth_vtbl1() -> *const usize {
    register_vtable_once(&SYNTH_VTBL1, || {
        [
            syn_qi as *const () as usize,
            syn_add_ref as *const () as usize,
            syn_release as *const () as usize,
            syn_get_iids as *const () as usize,
            syn_get_rcn as *const () as usize,
            syn_get_trust as *const () as usize,
            syn_synth_text_async as *const () as usize,
            syn_synth_text_async as *const () as usize,
            syn_put_voice as *const () as usize,
            syn_get_voice as *const () as usize,
        ]
    })
}
fn synth_vtbl2() -> *const usize {
    register_vtable_once(&SYNTH_VTBL2, || {
        [
            syn2_qi as *const () as usize,
            syn2_add_ref as *const () as usize,
            syn2_release as *const () as usize,
            syn2_get_iids as *const () as usize,
            syn2_get_rcn as *const () as usize,
            syn2_get_trust as *const () as usize,
            syn2_get_options as *const () as usize,
        ]
    })
}
fn synth_close_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_CLOSE_VTBL, || {
        [
            syn_cl_qi as *const () as usize,
            syn_cl_add_ref as *const () as usize,
            syn_cl_release as *const () as usize,
            syn_cl_get_iids as *const () as usize,
            syn_cl_get_rcn as *const () as usize,
            syn_cl_get_trust as *const () as usize,
            syn_cl_close as *const () as usize,
        ]
    })
}

#[repr(C)]
struct SynthFactoryObj {
    vtbl_factory: *const usize,
    vtbl_voices: *const usize,
    refs: AtomicU32,
}

static SYNTH_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static VOICES_STATIC_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

impl SynthFactoryObj {
    unsafe fn from_voices(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_voices)) as *mut Self
    }
}

unsafe extern "win64" fn synf_qi(this: *mut SynthFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        synf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IInstalledVoicesStatic {
        synf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_voices) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn synf_add_ref(this: *mut SynthFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn synf_release(this: *mut SynthFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn synf_get_iids(_this: *mut SynthFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IInstalledVoicesStatic], c, i)
}
unsafe extern "win64" fn synf_get_rcn(_this: *mut SynthFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_SYNTHESIZER, out)
}
unsafe extern "win64" fn synf_get_trust(_this: *mut SynthFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn synf_activate(_this: *mut SynthFactoryObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let voice = create_default_voice() as usize;
    let options = create_synth_options();
    let obj = Box::into_raw(Box::new(SpeechSynthObj {
        vtbl1: synth_vtbl1(),
        vtbl2: synth_vtbl2(),
        vtbl_close: synth_close_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SynthState { voice, options }),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ivs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    synf_qi(SynthFactoryObj::from_voices(p), riid, ppv)
}
unsafe extern "win64" fn ivs_add_ref(p: *mut c_void) -> u32 { synf_add_ref(SynthFactoryObj::from_voices(p)) }
unsafe extern "win64" fn ivs_release(p: *mut c_void) -> u32 { synf_release(SynthFactoryObj::from_voices(p)) }
unsafe extern "win64" fn ivs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    synf_get_iids(SynthFactoryObj::from_voices(p), c, i)
}
unsafe extern "win64" fn ivs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    synf_get_rcn(SynthFactoryObj::from_voices(p), out)
}
unsafe extern "win64" fn ivs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    synf_get_trust(SynthFactoryObj::from_voices(p), out)
}
unsafe extern "win64" fn ivs_all_voices(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let view = create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_VoiceInformation,
            iterable: IID_IIterable_VoiceInformation,
            iterator: IID_IIterator_VoiceInformation,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Media.SpeechSynthesis.VoiceInformation>",
        },
        vec![create_default_voice(), create_david_voice()],
    );
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn ivs_default_voice(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_default_voice());
    S_OK
}

fn synth_fac_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_FAC_VTBL, || {
        [
            synf_qi as *const () as usize,
            synf_add_ref as *const () as usize,
            synf_release as *const () as usize,
            synf_get_iids as *const () as usize,
            synf_get_rcn as *const () as usize,
            synf_get_trust as *const () as usize,
            synf_activate as *const () as usize,
        ]
    })
}
fn voices_static_vtbl() -> *const usize {
    register_vtable_once(&VOICES_STATIC_VTBL, || {
        [
            ivs_qi as *const () as usize,
            ivs_add_ref as *const () as usize,
            ivs_release as *const () as usize,
            ivs_get_iids as *const () as usize,
            ivs_get_rcn as *const () as usize,
            ivs_get_trust as *const () as usize,
            ivs_all_voices as *const () as usize,
            ivs_default_voice as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `SpeechRecognitionListConstraint` + `SpeechRecognizer`
// ---------------------------------------------------------------------------

struct ListConstraintData {
    commands: usize,
    is_enabled: bool,
    tag: String,
    probability: i32,
}

#[repr(C)]
struct ListConstraintObj {
    vtbl_list: *const usize,
    vtbl_constraint: *const usize,
    refs: AtomicU32,
    data: Mutex<ListConstraintData>,
}

static LC_LIST_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static LC_CONST_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
static LC_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static LC_CREATE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

impl ListConstraintObj {
    unsafe fn from_constraint(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_constraint)) as *mut Self
    }
}

unsafe extern "win64" fn lc_qi(this: *mut ListConstraintObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechRecognitionListConstraint {
        lc_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognitionConstraint {
        lc_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_constraint) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn lc_add_ref(this: *mut ListConstraintObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn lc_release(this: *mut ListConstraintObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let cmds = {
            let mut g = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
            let c = g.commands;
            g.commands = 0;
            c
        };
        if cmds != 0 { com_call_release(cmds as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn lc_get_iids(_this: *mut ListConstraintObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISpeechRecognitionListConstraint, IID_ISpeechRecognitionConstraint], c, i)
}
unsafe extern "win64" fn lc_get_rcn(_this: *mut ListConstraintObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_LIST_CONSTRAINT, out)
}
unsafe extern "win64" fn lc_get_trust(_this: *mut ListConstraintObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn lc_get_commands(this: *mut ListConstraintObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let cmds = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).commands;
    com_call_add_ref(cmds as *mut c_void);
    std::ptr::write_unaligned(out, cmds as *mut c_void);
    S_OK
}

unsafe extern "win64" fn lcc_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    lc_qi(ListConstraintObj::from_constraint(p), riid, ppv)
}
unsafe extern "win64" fn lcc_add_ref(p: *mut c_void) -> u32 { lc_add_ref(ListConstraintObj::from_constraint(p)) }
unsafe extern "win64" fn lcc_release(p: *mut c_void) -> u32 { lc_release(ListConstraintObj::from_constraint(p)) }
unsafe extern "win64" fn lcc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    lc_get_iids(ListConstraintObj::from_constraint(p), c, i)
}
unsafe extern "win64" fn lcc_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    lc_get_rcn(ListConstraintObj::from_constraint(p), out)
}
unsafe extern "win64" fn lcc_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    lc_get_trust(ListConstraintObj::from_constraint(p), out)
}
unsafe extern "win64" fn lcc_get_enabled(p: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).is_enabled as u8);
    S_OK
}
unsafe extern "win64" fn lcc_put_enabled(p: *mut c_void, v: u8) -> HRESULT {
    (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).is_enabled = v != 0;
    S_OK
}
unsafe extern "win64" fn lcc_get_tag(p: *mut c_void, out: *mut usize) -> HRESULT {
    let s = (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).tag.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn lcc_put_tag(p: *mut c_void, v: usize) -> HRESULT {
    (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).tag = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn lcc_get_type(_p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 1); // SpeechRecognitionConstraintType::List
    S_OK
}
unsafe extern "win64" fn lcc_get_prob(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).probability);
    S_OK
}
unsafe extern "win64" fn lcc_put_prob(p: *mut c_void, v: i32) -> HRESULT {
    (*ListConstraintObj::from_constraint(p)).data.lock().unwrap_or_else(|e| e.into_inner()).probability = v;
    S_OK
}

fn lc_list_vtbl() -> *const usize {
    register_vtable_once(&LC_LIST_VTBL, || {
        [
            lc_qi as *const () as usize,
            lc_add_ref as *const () as usize,
            lc_release as *const () as usize,
            lc_get_iids as *const () as usize,
            lc_get_rcn as *const () as usize,
            lc_get_trust as *const () as usize,
            lc_get_commands as *const () as usize,
        ]
    })
}
fn lc_const_vtbl() -> *const usize {
    register_vtable_once(&LC_CONST_VTBL, || {
        [
            lcc_qi as *const () as usize,
            lcc_add_ref as *const () as usize,
            lcc_release as *const () as usize,
            lcc_get_iids as *const () as usize,
            lcc_get_rcn as *const () as usize,
            lcc_get_trust as *const () as usize,
            lcc_get_enabled as *const () as usize,
            lcc_put_enabled as *const () as usize,
            lcc_get_tag as *const () as usize,
            lcc_put_tag as *const () as usize,
            lcc_get_type as *const () as usize,
            lcc_get_prob as *const () as usize,
            lcc_put_prob as *const () as usize,
        ]
    })
}

#[repr(C)]
struct ListConstraintFactoryObj {
    vtbl_factory: *const usize,
    vtbl_create: *const usize,
    refs: AtomicU32,
}

impl ListConstraintFactoryObj {
    unsafe fn from_create(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_create)) as *mut Self
    }
}

unsafe extern "win64" fn lcf_qi(this: *mut ListConstraintFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        lcf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognitionListConstraintFactory {
        lcf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn lcf_add_ref(this: *mut ListConstraintFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn lcf_release(this: *mut ListConstraintFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn lcf_get_iids(_this: *mut ListConstraintFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_ISpeechRecognitionListConstraintFactory], c, i)
}
unsafe extern "win64" fn lcf_get_rcn(_this: *mut ListConstraintFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_LIST_CONSTRAINT, out)
}
unsafe extern "win64" fn lcf_get_trust(_this: *mut ListConstraintFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn lcf_activate(_this: *mut ListConstraintFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn lcf_cr_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    lcf_qi(ListConstraintFactoryObj::from_create(p), riid, ppv)
}
unsafe extern "win64" fn lcf_cr_add_ref(p: *mut c_void) -> u32 { lcf_add_ref(ListConstraintFactoryObj::from_create(p)) }
unsafe extern "win64" fn lcf_cr_release(p: *mut c_void) -> u32 { lcf_release(ListConstraintFactoryObj::from_create(p)) }
unsafe extern "win64" fn lcf_cr_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    lcf_get_iids(ListConstraintFactoryObj::from_create(p), c, i)
}
unsafe extern "win64" fn lcf_cr_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    lcf_get_rcn(ListConstraintFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn lcf_cr_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    lcf_get_trust(ListConstraintFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn lcf_create_with_tag(
    _p: *mut c_void,
    commands: *mut c_void,
    tag: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if commands.is_null() { return E_INVALIDARG; }
    let list = match collect_iterable_hstrings(commands) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let vec_ptr = create_hstring_vector(list) as usize;
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(ListConstraintObj {
        vtbl_list: lc_list_vtbl(),
        vtbl_constraint: lc_const_vtbl(),
        refs: AtomicU32::new(1),
        data: Mutex::new(ListConstraintData {
            commands: vec_ptr,
            is_enabled: true,
            tag: hstring_to_rust(tag),
            probability: 0,
        }),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}
unsafe extern "win64" fn lcf_create(
    p: *mut c_void,
    commands: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    lcf_create_with_tag(p, commands, 0, out)
}

fn lc_fac_vtbl() -> *const usize {
    register_vtable_once(&LC_FAC_VTBL, || {
        [
            lcf_qi as *const () as usize,
            lcf_add_ref as *const () as usize,
            lcf_release as *const () as usize,
            lcf_get_iids as *const () as usize,
            lcf_get_rcn as *const () as usize,
            lcf_get_trust as *const () as usize,
            lcf_activate as *const () as usize,
        ]
    })
}
fn lc_create_vtbl() -> *const usize {
    register_vtable_once(&LC_CREATE_VTBL, || {
        [
            lcf_cr_qi as *const () as usize,
            lcf_cr_add_ref as *const () as usize,
            lcf_cr_release as *const () as usize,
            lcf_cr_get_iids as *const () as usize,
            lcf_cr_get_rcn as *const () as usize,
            lcf_cr_get_trust as *const () as usize,
            lcf_create as *const () as usize,
            lcf_create_with_tag as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `SpeechRecognizer` + `SpeechRecognitionCompilationResult`
// ---------------------------------------------------------------------------

#[repr(C)]
struct CompResultObj {
    vtbl: *const usize,
    refs: AtomicU32,
    status: i32,
}

static COMP_RES_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn cr_qi(this: *mut CompResultObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechRecognitionCompilationResult {
        cr_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn cr_add_ref(this: *mut CompResultObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn cr_release(this: *mut CompResultObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn cr_get_iids(_this: *mut CompResultObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISpeechRecognitionCompilationResult], c, i)
}
unsafe extern "win64" fn cr_get_rcn(_this: *mut CompResultObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.SpeechRecognition.SpeechRecognitionCompilationResult", out)
}
unsafe extern "win64" fn cr_get_trust(_this: *mut CompResultObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn cr_get_status(this: *mut CompResultObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).status);
    S_OK
}

fn comp_res_vtbl() -> *const usize {
    register_vtable_once(&COMP_RES_VTBL, || {
        [
            cr_qi as *const () as usize,
            cr_add_ref as *const () as usize,
            cr_release as *const () as usize,
            cr_get_iids as *const () as usize,
            cr_get_rcn as *const () as usize,
            cr_get_trust as *const () as usize,
            cr_get_status as *const () as usize,
        ]
    })
}

#[repr(C)]
struct SpeechRecognizerObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    state: AtomicI32,
    ev_degrade: EventTokenTable,
    ev_state: EventTokenTable,
    ev_hyp: EventTokenTable,
}

static REC_VTBL1: OnceLock<[usize; 17]> = OnceLock::new();
static REC_VTBL2: OnceLock<[usize; 11]> = OnceLock::new();
static REC_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static REC_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static REC_ST1_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static REC_ST2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static REC_CREATE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl SpeechRecognizerObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl2)) as *mut Self
    }
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_close)) as *mut Self
    }
}

unsafe extern "win64" fn rec_qi(this: *mut SpeechRecognizerObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_ISpeechRecognizer {
        rec_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognizer2 {
        rec_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        rec_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn rec_add_ref(this: *mut SpeechRecognizerObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn rec_release(this: *mut SpeechRecognizerObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn rec_get_iids(_this: *mut SpeechRecognizerObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISpeechRecognizer, IID_ISpeechRecognizer2, IID_IClosable], c, i)
}
unsafe extern "win64" fn rec_get_rcn(_this: *mut SpeechRecognizerObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_RECOGNIZER, out)
}
unsafe extern "win64" fn rec_get_trust(_this: *mut SpeechRecognizerObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn rec_notimpl_out(_this: *mut SpeechRecognizerObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn rec_compile_async(_this: *mut SpeechRecognizerObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let res = Box::into_raw(Box::new(CompResultObj {
        vtbl: comp_res_vtbl(),
        refs: AtomicU32::new(1),
        status: 0, // Success
    })) as *mut c_void;
    let op = create_completed_async_obj(
        IID_IAsyncOperation_SpeechRecognitionCompilationResult,
        "Windows.Foundation.IAsyncOperation`1<Windows.Media.SpeechRecognition.SpeechRecognitionCompilationResult>",
        res,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn rec_add_deg(this: *mut SpeechRecognizerObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).ev_degrade.add(h, t)
}
unsafe extern "win64" fn rec_rem_deg(this: *mut SpeechRecognizerObj, t: i64) -> HRESULT {
    (*this).ev_degrade.remove(t)
}
unsafe extern "win64" fn rec_add_st(this: *mut SpeechRecognizerObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).ev_state.add(h, t)
}
unsafe extern "win64" fn rec_rem_st(this: *mut SpeechRecognizerObj, t: i64) -> HRESULT {
    (*this).ev_state.remove(t)
}

unsafe extern "win64" fn rec2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rec_qi(SpeechRecognizerObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn rec2_add_ref(p: *mut c_void) -> u32 { rec_add_ref(SpeechRecognizerObj::from_v2(p)) }
unsafe extern "win64" fn rec2_release(p: *mut c_void) -> u32 { rec_release(SpeechRecognizerObj::from_v2(p)) }
unsafe extern "win64" fn rec2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    rec_get_iids(SpeechRecognizerObj::from_v2(p), c, i)
}
unsafe extern "win64" fn rec2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    rec_get_rcn(SpeechRecognizerObj::from_v2(p), out)
}
unsafe extern "win64" fn rec2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    rec_get_trust(SpeechRecognizerObj::from_v2(p), out)
}
unsafe extern "win64" fn rec2_get_session(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn rec2_get_state(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SpeechRecognizerObj::from_v2(p)).state.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn rec2_stop_async(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_completed_async_action(S_OK));
    S_OK
}
unsafe extern "win64" fn rec2_add_hyp(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*SpeechRecognizerObj::from_v2(p)).ev_hyp.add(h, t)
}
unsafe extern "win64" fn rec2_rem_hyp(p: *mut c_void, t: i64) -> HRESULT {
    (*SpeechRecognizerObj::from_v2(p)).ev_hyp.remove(t)
}

unsafe extern "win64" fn rec_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rec_qi(SpeechRecognizerObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn rec_cl_add_ref(p: *mut c_void) -> u32 { rec_add_ref(SpeechRecognizerObj::from_close(p)) }
unsafe extern "win64" fn rec_cl_release(p: *mut c_void) -> u32 { rec_release(SpeechRecognizerObj::from_close(p)) }
unsafe extern "win64" fn rec_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    rec_get_iids(SpeechRecognizerObj::from_close(p), c, i)
}
unsafe extern "win64" fn rec_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    rec_get_rcn(SpeechRecognizerObj::from_close(p), out)
}
unsafe extern "win64" fn rec_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    rec_get_trust(SpeechRecognizerObj::from_close(p), out)
}
unsafe extern "win64" fn rec_cl_close(_p: *mut c_void) -> HRESULT { S_OK }

fn rec_vtbl1() -> *const usize {
    register_vtable_once(&REC_VTBL1, || {
        let ni = rec_notimpl_out as *const () as usize;
        [
            rec_qi as *const () as usize,
            rec_add_ref as *const () as usize,
            rec_release as *const () as usize,
            rec_get_iids as *const () as usize,
            rec_get_rcn as *const () as usize,
            rec_get_trust as *const () as usize,
            ni, // CurrentLanguage
            ni, // Constraints
            ni, // Timeouts
            ni, // UIOptions
            rec_compile_async as *const () as usize,
            ni, // RecognizeAsync
            ni, // RecognizeWithUIAsync
            rec_add_deg as *const () as usize,
            rec_rem_deg as *const () as usize,
            rec_add_st as *const () as usize,
            rec_rem_st as *const () as usize,
        ]
    })
}
fn rec_vtbl2() -> *const usize {
    register_vtable_once(&REC_VTBL2, || {
        [
            rec2_qi as *const () as usize,
            rec2_add_ref as *const () as usize,
            rec2_release as *const () as usize,
            rec2_get_iids as *const () as usize,
            rec2_get_rcn as *const () as usize,
            rec2_get_trust as *const () as usize,
            rec2_get_session as *const () as usize,
            rec2_get_state as *const () as usize,
            rec2_stop_async as *const () as usize,
            rec2_add_hyp as *const () as usize,
            rec2_rem_hyp as *const () as usize,
        ]
    })
}
fn rec_close_vtbl() -> *const usize {
    register_vtable_once(&REC_CLOSE_VTBL, || {
        [
            rec_cl_qi as *const () as usize,
            rec_cl_add_ref as *const () as usize,
            rec_cl_release as *const () as usize,
            rec_cl_get_iids as *const () as usize,
            rec_cl_get_rcn as *const () as usize,
            rec_cl_get_trust as *const () as usize,
            rec_cl_close as *const () as usize,
        ]
    })
}

fn create_recognizer() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(SpeechRecognizerObj {
        vtbl1: rec_vtbl1(),
        vtbl2: rec_vtbl2(),
        vtbl_close: rec_close_vtbl(),
        refs: AtomicU32::new(1),
        state: AtomicI32::new(0), // Idle
        ev_degrade: EventTokenTable::new(),
        ev_state: EventTokenTable::new(),
        ev_hyp: EventTokenTable::new(),
    })) as *mut c_void
}

#[repr(C)]
struct RecFactoryObj {
    vtbl_fac: *const usize,
    vtbl_st1: *const usize,
    vtbl_st2: *const usize,
    vtbl_create: *const usize,
    refs: AtomicU32,
}

impl RecFactoryObj {
    unsafe fn from_st1(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_st1)) as *mut Self
    }
    unsafe fn from_st2(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_st2)) as *mut Self
    }
    unsafe fn from_create(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_create)) as *mut Self
    }
}

unsafe extern "win64" fn recf_qi(this: *mut RecFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        recf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognizerStatics {
        recf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_st1) as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognizerStatics2 {
        recf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_st2) as *mut c_void);
        S_OK
    } else if iid == IID_ISpeechRecognizerFactory {
        recf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn recf_add_ref(this: *mut RecFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn recf_release(this: *mut RecFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn recf_get_iids(_this: *mut RecFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_ISpeechRecognizerStatics,
            IID_ISpeechRecognizerStatics2,
            IID_ISpeechRecognizerFactory,
        ],
        c,
        i,
    )
}
unsafe extern "win64" fn recf_get_rcn(_this: *mut RecFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_RECOGNIZER, out)
}
unsafe extern "win64" fn recf_get_trust(_this: *mut RecFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn recf_activate(_this: *mut RecFactoryObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_recognizer());
    S_OK
}

unsafe extern "win64" fn recst1_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    recf_qi(RecFactoryObj::from_st1(p), riid, ppv)
}
unsafe extern "win64" fn recst1_add_ref(p: *mut c_void) -> u32 { recf_add_ref(RecFactoryObj::from_st1(p)) }
unsafe extern "win64" fn recst1_release(p: *mut c_void) -> u32 { recf_release(RecFactoryObj::from_st1(p)) }
unsafe extern "win64" fn recst1_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    recf_get_iids(RecFactoryObj::from_st1(p), c, i)
}
unsafe extern "win64" fn recst1_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    recf_get_rcn(RecFactoryObj::from_st1(p), out)
}
unsafe extern "win64" fn recst1_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    recf_get_trust(RecFactoryObj::from_st1(p), out)
}
unsafe extern "win64" fn recst1_notimpl(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn recst2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    recf_qi(RecFactoryObj::from_st2(p), riid, ppv)
}
unsafe extern "win64" fn recst2_add_ref(p: *mut c_void) -> u32 { recf_add_ref(RecFactoryObj::from_st2(p)) }
unsafe extern "win64" fn recst2_release(p: *mut c_void) -> u32 { recf_release(RecFactoryObj::from_st2(p)) }
unsafe extern "win64" fn recst2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    recf_get_iids(RecFactoryObj::from_st2(p), c, i)
}
unsafe extern "win64" fn recst2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    recf_get_rcn(RecFactoryObj::from_st2(p), out)
}
unsafe extern "win64" fn recst2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    recf_get_trust(RecFactoryObj::from_st2(p), out)
}
unsafe extern "win64" fn recst2_try_set_lang(
    _p: *mut c_void,
    _lang: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let op = create_completed_async_bool(
        IID_IAsyncOperation_bool,
        "Windows.Foundation.IAsyncOperation`1<Boolean>",
        false,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

unsafe extern "win64" fn reccr_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    recf_qi(RecFactoryObj::from_create(p), riid, ppv)
}
unsafe extern "win64" fn reccr_add_ref(p: *mut c_void) -> u32 { recf_add_ref(RecFactoryObj::from_create(p)) }
unsafe extern "win64" fn reccr_release(p: *mut c_void) -> u32 { recf_release(RecFactoryObj::from_create(p)) }
unsafe extern "win64" fn reccr_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    recf_get_iids(RecFactoryObj::from_create(p), c, i)
}
unsafe extern "win64" fn reccr_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    recf_get_rcn(RecFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn reccr_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    recf_get_trust(RecFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn reccr_create(_p: *mut c_void, _lang: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_recognizer());
    S_OK
}

fn rec_fac_vtbl() -> *const usize {
    register_vtable_once(&REC_FAC_VTBL, || {
        [
            recf_qi as *const () as usize,
            recf_add_ref as *const () as usize,
            recf_release as *const () as usize,
            recf_get_iids as *const () as usize,
            recf_get_rcn as *const () as usize,
            recf_get_trust as *const () as usize,
            recf_activate as *const () as usize,
        ]
    })
}
fn rec_st1_vtbl() -> *const usize {
    register_vtable_once(&REC_ST1_VTBL, || {
        let ni = recst1_notimpl as *const () as usize;
        [
            recst1_qi as *const () as usize,
            recst1_add_ref as *const () as usize,
            recst1_release as *const () as usize,
            recst1_get_iids as *const () as usize,
            recst1_get_rcn as *const () as usize,
            recst1_get_trust as *const () as usize,
            ni,
            ni,
            ni,
        ]
    })
}
fn rec_st2_vtbl() -> *const usize {
    register_vtable_once(&REC_ST2_VTBL, || {
        [
            recst2_qi as *const () as usize,
            recst2_add_ref as *const () as usize,
            recst2_release as *const () as usize,
            recst2_get_iids as *const () as usize,
            recst2_get_rcn as *const () as usize,
            recst2_get_trust as *const () as usize,
            recst2_try_set_lang as *const () as usize,
        ]
    })
}
fn rec_create_vtbl() -> *const usize {
    register_vtable_once(&REC_CREATE_VTBL, || {
        [
            reccr_qi as *const () as usize,
            reccr_add_ref as *const () as usize,
            reccr_release as *const () as usize,
            reccr_get_iids as *const () as usize,
            reccr_get_rcn as *const () as usize,
            reccr_get_trust as *const () as usize,
            reccr_create as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.media.speech.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    match class_name {
        CLASS_SYNTHESIZER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(SynthFactoryObj {
                vtbl_factory: synth_fac_vtbl(),
                vtbl_voices: voices_static_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = synf_qi(obj, iid, out);
            synf_release(obj);
            Some(hr)
        }
        CLASS_LIST_CONSTRAINT => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(ListConstraintFactoryObj {
                vtbl_factory: lc_fac_vtbl(),
                vtbl_create: lc_create_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = lcf_qi(obj, iid, out);
            lcf_release(obj);
            Some(hr)
        }
        CLASS_RECOGNIZER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(RecFactoryObj {
                vtbl_fac: rec_fac_vtbl(),
                vtbl_st1: rec_st1_vtbl(),
                vtbl_st2: rec_st2_vtbl(),
                vtbl_create: rec_create_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = recf_qi(obj, iid, out);
            recf_release(obj);
            Some(hr)
        }
        _ => None,
    }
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
    if let Some(hr) = try_get_activation_factory(&name, &IID_IActivationFactory, factory) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 { S_OK } else { S_FALSE }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn speech_synthesizer_voices_options_and_recognizer() {
        unsafe {
            // SpeechSynthesizer + InstalledVoicesStatic
            let cls = rust_to_hstring(CLASS_SYNTHESIZER).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut ivs: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IInstalledVoicesStatic, &mut ivs), S_OK);

            let mut all_voices: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(ivs, 6, &[(&mut all_voices as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut count: u32 = 0;
            assert_eq!(com_call_slot_raw(all_voices, 7, &[(&mut count as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(count, 2);

            let mut voice: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(ivs, 7, &[(&mut voice as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut lang: usize = 0;
            assert_eq!(com_call_slot_raw(voice, 8, &[(&mut lang as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(hstring_to_rust(lang), "en-US");
            let _ = WindowsDeleteString(lang);
            com_call_release(voice);
            com_call_release(all_voices);

            // Activate SpeechSynthesizer -> SynthesizeTextToStreamAsync + Options2
            let mut synth: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(fac, 6, &[(&mut synth as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let hello = rust_to_hstring("Hello world").unwrap();
            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(synth, 6, &[hello as u64, (&mut op as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(op, 8, &[(&mut stm as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!stm.is_null());
            com_call_release(stm);
            com_call_release(op);
            let _ = WindowsDeleteString(hello);

            let mut synth2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(synth, &IID_ISpeechSynthesizer2, &mut synth2), S_OK);
            let mut opts: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(synth2, 6, &[(&mut opts as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut opts2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(opts, &IID_ISpeechSynthesizerOptions2, &mut opts2), S_OK);
            assert_eq!(sopt2_put_rate(opts2, 1.5), S_OK);
            let mut rate: f64 = 0.0;
            assert_eq!(com_call_slot_raw(opts2, 8, &[(&mut rate as *mut f64) as u64]).unwrap() as HRESULT, S_OK);
            assert!((rate - 1.5).abs() < 1e-9);
            com_call_release(opts2);
            com_call_release(opts);
            com_call_release(synth2);
            com_call_release(synth);
            com_call_release(ivs);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);

            // SpeechRecognizer -> CompileConstraintsAsync -> Status == Success (0)
            let rcls = rust_to_hstring(CLASS_RECOGNIZER).unwrap();
            let mut rfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(rcls, &mut rfac), S_OK);
            let mut rec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(rfac, 6, &[(&mut rec as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut cop: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(rec, 10, &[(&mut cop as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut cres: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(cop, 8, &[(&mut cres as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut cst: i32 = 99;
            assert_eq!(com_call_slot_raw(cres, 6, &[(&mut cst as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(cst, 0);
            com_call_release(cres);
            com_call_release(cop);
            com_call_release(rec);
            com_call_release(rfac);
            let _ = WindowsDeleteString(rcls);
        }
    }
}
