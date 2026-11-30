// Ported from Wine 11.23 dlls/tapi32/ and include/tapi.h (LGPL-2.1-or-later)
//! `tapi32.dll`: Telephony API (TAPI 2.x) state machine.
//!
//! Tracks `HLINEAPP`, `HLINE`, `HCALL`, and `HPHONEAPP` / `HPHONE` handles,
//! supports API version negotiation (`0x00010003`..=`0x00020002`), virtual line
//! capabilities (`LINEDEVCAPS`), canonical phone-number address translation
//! (`lineTranslateAddressA/W`), location & calling-card caps
//! (`lineGetTranslateCapsA/W`), country dialing rules (`lineGetCountryA/W`),
//! call lifecycle (`lineMakeCallA/W`, `lineDrop`, `lineDeallocateCall`,
//! `lineGetCallStatus`), event-backed `lineGetMessage`, and assisted telephony.

use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
use crate::strings;
use crate::types::{
    DWORD, DWORD_PTR, HANDLE, HINSTANCE, HWND, LONG, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE,
};
use std::collections::{HashMap, VecDeque};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// TAPI constants & error codes (include/tapi.h)
// ---------------------------------------------------------------------------

const TAPI_API_LOW_VERSION: DWORD = 0x0001_0003;
const TAPI_API_HIGH_VERSION: DWORD = 0x0002_0002;

const LINEERR_SUCCESS: LONG = 0;
const LINEERR_BADDEVICEID: LONG = 0x8000_0002u32 as i32;
const LINEERR_INCOMPATIBLEAPIVERSION: LONG = 0x8000_000Cu32 as i32;
const LINEERR_INVALADDRESS: LONG = 0x8000_0010u32 as i32;
const LINEERR_INVALAPPHANDLE: LONG = 0x8000_0014u32 as i32;
const LINEERR_INVALCALLHANDLE: LONG = 0x8000_0018u32 as i32;
const LINEERR_INVALCALLSTATE: LONG = 0x8000_001Cu32 as i32;
const LINEERR_INVALLINEHANDLE: LONG = 0x8000_002Bu32 as i32;
const LINEERR_INVALLOCATION: LONG = 0x8000_002Du32 as i32;
const LINEERR_INVALPARAM: LONG = 0x8000_0032u32 as i32;
const LINEERR_INVALPOINTER: LONG = 0x8000_0035u32 as i32;
const LINEERR_NOMEM: LONG = 0x8000_0044u32 as i32;
const LINEERR_OPERATIONFAILED: LONG = 0x8000_0048u32 as i32;
const LINEERR_OPERATIONUNAVAIL: LONG = 0x8000_0049u32 as i32;
const LINEERR_STRUCTURETOOSMALL: LONG = 0x8000_004Du32 as i32;

const PHONEERR_INVALAPPHANDLE: LONG = 0x9000_0006u32 as i32;
const PHONEERR_INVALPHONEHANDLE: LONG = 0x9000_0015u32 as i32;
const PHONEERR_INVALPOINTER: LONG = 0x9000_0016u32 as i32;
const PHONEERR_BADDEVICEID: LONG = 0x9000_0002u32 as i32;
const PHONEERR_INCOMPATIBLEAPIVERSION: LONG = 0x9000_0005u32 as i32;
const PHONEERR_OPERATIONUNAVAIL: LONG = 0x9000_0021u32 as i32;

const TAPIERR_REQUESTFAILED: LONG = -16;
const TAPIERR_INVALDESTADDRESS: LONG = -2;

const STRINGFORMAT_ASCII: DWORD = 0x0000_0001;
const STRINGFORMAT_UNICODE: DWORD = 0x0000_0003;

const LINEADDRESSMODE_ADDRESSID: DWORD = 0x0000_0001;
const LINEBEARERMODE_VOICE: DWORD = 0x0000_0001;
const LINEBEARERMODE_DATA: DWORD = 0x0000_0008;
const LINEMEDIAMODE_INTERACTIVEVOICE: DWORD = 0x0000_0004;
const LINEMEDIAMODE_DATAMODEM: DWORD = 0x0000_0010;
const LINEINITIALIZEEXOPTION_USEEVENT: DWORD = 0x0000_0002;

const LINECALLSTATE_IDLE: DWORD = 0x0000_0001;
const LINECALLSTATE_DIALING: DWORD = 0x0000_0010;
const LINECALLSTATE_CONNECTED: DWORD = 0x0000_0100;
const LINECALLSTATE_ONHOLD: DWORD = 0x0000_0400;
const LINECALLSTATE_DISCONNECTED: DWORD = 0x0000_4000;

const LINECALLPRIVILEGE_OWNER: DWORD = 0x0000_0004;

const LINE_CALLSTATE: DWORD = 2;
const LINE_REPLY: DWORD = 12;

const LINETRANSLATERESULT_CANONICAL: DWORD = 0x0000_0001;
const LINETRANSLATERESULT_INTERNATIONAL: DWORD = 0x0000_0002;
const LINETRANSLATERESULT_LONGDISTANCE: DWORD = 0x0000_0004;
const LINETRANSLATERESULT_LOCAL: DWORD = 0x0000_0008;

// ---------------------------------------------------------------------------
// ABI structures (include/tapi.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINEDIALPARAMS {
    pub dwDialPause: DWORD,
    pub dwDialSpeed: DWORD,
    pub dwDigitDuration: DWORD,
    pub dwWaitForDialtone: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINEEXTENSIONID {
    pub dwExtensionID0: DWORD,
    pub dwExtensionID1: DWORD,
    pub dwExtensionID2: DWORD,
    pub dwExtensionID3: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LINEINITIALIZEEXPARAMS {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwOptions: DWORD,
    pub hEventOrPort: HANDLE,
    pub dwCompletionKey: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINEDEVCAPS {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwProviderInfoSize: DWORD,
    pub dwProviderInfoOffset: DWORD,
    pub dwSwitchInfoSize: DWORD,
    pub dwSwitchInfoOffset: DWORD,
    pub dwPermanentLineID: DWORD,
    pub dwLineNameSize: DWORD,
    pub dwLineNameOffset: DWORD,
    pub dwStringFormat: DWORD,
    pub dwAddressModes: DWORD,
    pub dwNumAddresses: DWORD,
    pub dwBearerModes: DWORD,
    pub dwMaxRate: DWORD,
    pub dwMediaModes: DWORD,
    pub dwGenerateToneModes: DWORD,
    pub dwGenerateToneMaxNumFreq: DWORD,
    pub dwGenerateDigitModes: DWORD,
    pub dwMonitorToneMaxNumFreq: DWORD,
    pub dwMonitorToneMaxNumEntries: DWORD,
    pub dwMonitorDigitModes: DWORD,
    pub dwGatherDigitsMinTimeout: DWORD,
    pub dwGatherDigitsMaxTimeout: DWORD,
    pub dwMedCtlDigitMaxListSize: DWORD,
    pub dwMedCtlMediaMaxListSize: DWORD,
    pub dwMedCtlToneMaxListSize: DWORD,
    pub dwMedCtlCallStateMaxListSize: DWORD,
    pub dwDevCapFlags: DWORD,
    pub dwMaxNumActiveCalls: DWORD,
    pub dwAnswerMode: DWORD,
    pub dwRingModes: DWORD,
    pub dwLineStates: DWORD,
    pub dwUUIAcceptSize: DWORD,
    pub dwUUIAnswerSize: DWORD,
    pub dwUUIMakeCallSize: DWORD,
    pub dwUUIDropSize: DWORD,
    pub dwUUISendUserUserInfoSize: DWORD,
    pub dwUUICallInfoSize: DWORD,
    pub MinDialParams: LINEDIALPARAMS,
    pub MaxDialParams: LINEDIALPARAMS,
    pub DefaultDialParams: LINEDIALPARAMS,
    pub dwNumTerminals: DWORD,
    pub dwTerminalCapsSize: DWORD,
    pub dwTerminalCapsOffset: DWORD,
    pub dwTerminalTextEntrySize: DWORD,
    pub dwTerminalTextSize: DWORD,
    pub dwTerminalTextOffset: DWORD,
    pub dwDevSpecificSize: DWORD,
    pub dwDevSpecificOffset: DWORD,
    pub dwLineFeatures: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINECALLSTATUS {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwCallState: DWORD,
    pub dwCallStateMode: DWORD,
    pub dwCallPrivilege: DWORD,
    pub dwCallFeatures: DWORD,
    pub dwDevSpecificSize: DWORD,
    pub dwDevSpecificOffset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINEDEVSTATUS {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwNumOpens: DWORD,
    pub dwOpenMediaModes: DWORD,
    pub dwNumActiveCalls: DWORD,
    pub dwNumOnHoldCalls: DWORD,
    pub dwNumOnHoldPendCalls: DWORD,
    pub dwLineFeatures: DWORD,
    pub dwNumCallCompletions: DWORD,
    pub dwRingMode: DWORD,
    pub dwSignalLevel: DWORD,
    pub dwBatteryLevel: DWORD,
    pub dwRoamMode: DWORD,
    pub dwDevStatusFlags: DWORD,
    pub dwTerminalModesSize: DWORD,
    pub dwTerminalModesOffset: DWORD,
    pub dwDevSpecificSize: DWORD,
    pub dwDevSpecificOffset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINETRANSLATECAPS {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwNumLocations: DWORD,
    pub dwLocationListSize: DWORD,
    pub dwLocationListOffset: DWORD,
    pub dwCurrentLocationID: DWORD,
    pub dwNumCards: DWORD,
    pub dwCardListSize: DWORD,
    pub dwCardListOffset: DWORD,
    pub dwCurrentPreferredCardID: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINELOCATIONENTRY {
    pub dwPermanentLocationID: DWORD,
    pub dwLocationNameSize: DWORD,
    pub dwLocationNameOffset: DWORD,
    pub dwCountryCode: DWORD,
    pub dwCityCodeSize: DWORD,
    pub dwCityCodeOffset: DWORD,
    pub dwPreferredCardID: DWORD,
    pub dwLocalAccessCodeSize: DWORD,
    pub dwLocalAccessCodeOffset: DWORD,
    pub dwLongDistanceAccessCodeSize: DWORD,
    pub dwLongDistanceAccessCodeOffset: DWORD,
    pub dwTollPrefixListSize: DWORD,
    pub dwTollPrefixListOffset: DWORD,
    pub dwCountryID: DWORD,
    pub dwOptions: DWORD,
    pub dwCancelCallWaitingSize: DWORD,
    pub dwCancelCallWaitingOffset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINECARDENTRY {
    pub dwPermanentCardID: DWORD,
    pub dwCardNameSize: DWORD,
    pub dwCardNameOffset: DWORD,
    pub dwCardNumberDigits: DWORD,
    pub dwSameAreaRuleSize: DWORD,
    pub dwSameAreaRuleOffset: DWORD,
    pub dwLongDistanceRuleSize: DWORD,
    pub dwLongDistanceRuleOffset: DWORD,
    pub dwInternationalRuleSize: DWORD,
    pub dwInternationalRuleOffset: DWORD,
    pub dwOptions: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINETRANSLATEOUTPUT {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwDialableStringSize: DWORD,
    pub dwDialableStringOffset: DWORD,
    pub dwDisplayableStringSize: DWORD,
    pub dwDisplayableStringOffset: DWORD,
    pub dwCurrentCountry: DWORD,
    pub dwDestCountry: DWORD,
    pub dwTranslateResults: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINECOUNTRYLIST {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwNumCountries: DWORD,
    pub dwCountryListSize: DWORD,
    pub dwCountryListOffset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINECOUNTRYENTRY {
    pub dwCountryID: DWORD,
    pub dwCountryCode: DWORD,
    pub dwNextCountryID: DWORD,
    pub dwCountryNameSize: DWORD,
    pub dwCountryNameOffset: DWORD,
    pub dwSameAreaRuleSize: DWORD,
    pub dwSameAreaRuleOffset: DWORD,
    pub dwLongDistanceRuleSize: DWORD,
    pub dwLongDistanceRuleOffset: DWORD,
    pub dwInternationalRuleSize: DWORD,
    pub dwInternationalRuleOffset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LINEMESSAGE {
    pub hDevice: DWORD,
    pub dwMessageID: DWORD,
    pub dwCallbackInstance: DWORD_PTR,
    pub dwParam1: DWORD_PTR,
    pub dwParam2: DWORD_PTR,
    pub dwParam3: DWORD_PTR,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VARSTRING {
    pub dwTotalSize: DWORD,
    pub dwNeededSize: DWORD,
    pub dwUsedSize: DWORD,
    pub dwStringFormat: DWORD,
    pub dwStringSize: DWORD,
    pub dwStringOffset: DWORD,
}

// ---------------------------------------------------------------------------
// Export aliases (undecorated -> *A per tapi32.spec) & ordinals
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "lineAddProvider", ptr: crate::Ptr(lineAddProviderA as *const ()) },
    crate::Export { name: "lineBlindTransfer", ptr: crate::Ptr(lineBlindTransferA as *const ()) },
    crate::Export { name: "lineConfigDialog", ptr: crate::Ptr(lineConfigDialogA as *const ()) },
    crate::Export {
        name: "lineConfigDialogEdit",
        ptr: crate::Ptr(lineConfigDialogEditA as *const ()),
    },
    crate::Export { name: "lineDial", ptr: crate::Ptr(lineDialA as *const ()) },
    crate::Export { name: "lineForward", ptr: crate::Ptr(lineForwardA as *const ()) },
    crate::Export { name: "lineGatherDigits", ptr: crate::Ptr(lineGatherDigitsA as *const ()) },
    crate::Export {
        name: "lineGenerateDigits",
        ptr: crate::Ptr(lineGenerateDigitsA as *const ()),
    },
    crate::Export {
        name: "lineGetAddressCaps",
        ptr: crate::Ptr(lineGetAddressCapsA as *const ()),
    },
    crate::Export { name: "lineGetAddressID", ptr: crate::Ptr(lineGetAddressIDA as *const ()) },
    crate::Export {
        name: "lineGetAddressStatus",
        ptr: crate::Ptr(lineGetAddressStatusA as *const ()),
    },
    crate::Export {
        name: "lineGetAppPriority",
        ptr: crate::Ptr(lineGetAppPriorityA as *const ()),
    },
    crate::Export { name: "lineGetCallInfo", ptr: crate::Ptr(lineGetCallInfoA as *const ()) },
    crate::Export { name: "lineGetCountry", ptr: crate::Ptr(lineGetCountryA as *const ()) },
    crate::Export { name: "lineGetDevCaps", ptr: crate::Ptr(lineGetDevCapsA as *const ()) },
    crate::Export { name: "lineGetDevConfig", ptr: crate::Ptr(lineGetDevConfigA as *const ()) },
    crate::Export { name: "lineGetID", ptr: crate::Ptr(lineGetIDA as *const ()) },
    crate::Export { name: "lineGetIcon", ptr: crate::Ptr(lineGetIconA as *const ()) },
    crate::Export {
        name: "lineGetLineDevStatus",
        ptr: crate::Ptr(lineGetLineDevStatusA as *const ()),
    },
    crate::Export {
        name: "lineGetProviderList",
        ptr: crate::Ptr(lineGetProviderListA as *const ()),
    },
    crate::Export { name: "lineGetRequest", ptr: crate::Ptr(lineGetRequestA as *const ()) },
    crate::Export {
        name: "lineGetTranslateCaps",
        ptr: crate::Ptr(lineGetTranslateCapsA as *const ()),
    },
    crate::Export { name: "lineHandoff", ptr: crate::Ptr(lineHandoffA as *const ()) },
    crate::Export { name: "lineMakeCall", ptr: crate::Ptr(lineMakeCallA as *const ()) },
    crate::Export { name: "lineOpen", ptr: crate::Ptr(lineOpenA as *const ()) },
    crate::Export { name: "linePark", ptr: crate::Ptr(lineParkA as *const ()) },
    crate::Export { name: "linePickup", ptr: crate::Ptr(linePickupA as *const ()) },
    crate::Export {
        name: "linePrepareAddToConference",
        ptr: crate::Ptr(linePrepareAddToConferenceA as *const ()),
    },
    crate::Export { name: "lineRedirect", ptr: crate::Ptr(lineRedirectA as *const ()) },
    crate::Export {
        name: "lineSetAppPriority",
        ptr: crate::Ptr(lineSetAppPriorityA as *const ()),
    },
    crate::Export { name: "lineSetDevConfig", ptr: crate::Ptr(lineSetDevConfigA as *const ()) },
    crate::Export { name: "lineSetTollList", ptr: crate::Ptr(lineSetTollListA as *const ()) },
    crate::Export {
        name: "lineSetupConference",
        ptr: crate::Ptr(lineSetupConferenceA as *const ()),
    },
    crate::Export { name: "lineSetupTransfer", ptr: crate::Ptr(lineSetupTransferA as *const ()) },
    crate::Export {
        name: "lineTranslateAddress",
        ptr: crate::Ptr(lineTranslateAddressA as *const ()),
    },
    crate::Export {
        name: "lineTranslateDialog",
        ptr: crate::Ptr(lineTranslateDialogA as *const ()),
    },
    crate::Export { name: "lineUnpark", ptr: crate::Ptr(lineUnparkA as *const ()) },
    crate::Export { name: "phoneConfigDialog", ptr: crate::Ptr(phoneConfigDialogA as *const ()) },
    crate::Export { name: "phoneGetButtonInfo", ptr: crate::Ptr(phoneGetButtonInfoA as *const ()) },
    crate::Export { name: "phoneGetDevCaps", ptr: crate::Ptr(phoneGetDevCapsA as *const ()) },
    crate::Export { name: "phoneGetID", ptr: crate::Ptr(phoneGetIDA as *const ()) },
    crate::Export { name: "phoneGetIcon", ptr: crate::Ptr(phoneGetIconA as *const ()) },
    crate::Export { name: "phoneGetStatus", ptr: crate::Ptr(phoneGetStatusA as *const ()) },
    crate::Export { name: "phoneSetButtonInfo", ptr: crate::Ptr(phoneSetButtonInfoA as *const ()) },
    crate::Export {
        name: "tapiGetLocationInfo",
        ptr: crate::Ptr(tapiGetLocationInfoA as *const ()),
    },
    crate::Export {
        name: "tapiRequestMakeCall",
        ptr: crate::Ptr(tapiRequestMakeCallA as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x1000);
static NEXT_REQ_ID: AtomicUsize = AtomicUsize::new(1);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::AcqRel)
}

fn alloc_req_id() -> LONG {
    NEXT_REQ_ID.fetch_add(1, Ordering::AcqRel) as LONG
}

struct LineAppEntry {
    app_name: String,
    api_version: DWORD,
    event_handle: usize,
    messages: VecDeque<LINEMESSAGE>,
}

struct LineEntry {
    app_handle: usize,
    callback_instance: DWORD_PTR,
    media_modes: DWORD,
    line_states: DWORD,
    addr_states: DWORD,
}

struct CallEntry {
    line_handle: usize,
    dest_address: String,
    state: DWORD,
    privilege: DWORD,
    app_specific: DWORD,
    media_mode: DWORD,
}

struct PhoneAppEntry {
    app_name: String,
    api_version: DWORD,
}

struct PhoneEntry {
    app_handle: usize,
}

struct LocationEntry {
    id: DWORD,
    name: String,
    country_code: DWORD,
    area_code: String,
    local_access: String,
    ld_access: String,
    cancel_cw: String,
}

struct TapiState {
    line_apps: HashMap<usize, LineAppEntry>,
    lines: HashMap<usize, LineEntry>,
    calls: HashMap<usize, CallEntry>,
    phone_apps: HashMap<usize, PhoneAppEntry>,
    phones: HashMap<usize, PhoneEntry>,
    locations: Vec<LocationEntry>,
    current_location_id: DWORD,
}

impl Default for TapiState {
    fn default() -> Self {
        Self {
            line_apps: HashMap::new(),
            lines: HashMap::new(),
            calls: HashMap::new(),
            phone_apps: HashMap::new(),
            phones: HashMap::new(),
            locations: vec![LocationEntry {
                id: 1,
                name: "Default Location".to_string(),
                country_code: 1,
                area_code: "212".to_string(),
                local_access: String::new(),
                ld_access: "1".to_string(),
                cancel_cw: "*70,".to_string(),
            }],
            current_location_id: 1,
        }
    }
}

fn tapi_state() -> &'static Mutex<TapiState> {
    static STATE: OnceLock<Mutex<TapiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TapiState::default()))
}

const VIRTUAL_LINE_COUNT: DWORD = 1;
const VIRTUAL_PHONE_COUNT: DWORD = 0;

struct CountrySpec {
    id: DWORD,
    code: DWORD,
    name: &'static str,
    same_area: &'static str,
    long_dist: &'static str,
    intl: &'static str,
}

const BUILTIN_COUNTRIES: &[CountrySpec] = &[
    CountrySpec {
        id: 1,
        code: 1,
        name: "United States of America",
        same_area: "G",
        long_dist: "1FG",
        intl: "011EFG",
    },
    CountrySpec {
        id: 44,
        code: 44,
        name: "United Kingdom",
        same_area: "G",
        long_dist: "0FG",
        intl: "00EFG",
    },
    CountrySpec {
        id: 49,
        code: 49,
        name: "Germany",
        same_area: "G",
        long_dist: "0FG",
        intl: "00EFG",
    },
    CountrySpec {
        id: 81,
        code: 81,
        name: "Japan",
        same_area: "G",
        long_dist: "0FG",
        intl: "010EFG",
    },
];

fn encode_str_bytes(s: &str, wide: bool) -> Vec<u8> {
    if wide {
        let mut out = Vec::with_capacity((s.len() + 1) * 2);
        for u in s.encode_utf16().chain(std::iter::once(0)) {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    } else {
        let mut out = s.as_bytes().to_vec();
        out.push(0);
        out
    }
}

unsafe fn write_bytes_at(base: *mut u8, offset: usize, bytes: &[u8]) {
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(offset), bytes.len());
    }
}

fn push_line_message(st: &mut TapiState, app_handle: usize, msg: LINEMESSAGE) -> Option<HANDLE> {
    if let Some(app) = st.line_apps.get_mut(&app_handle) {
        app.messages.push_back(msg);
        if app.event_handle != 0 {
            return Some(app.event_handle as HANDLE);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 1. Line initialization, shutdown, negotiation, caps & open/close
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn lineInitialize(
    lph_line_app: *mut HANDLE,
    _h_instance: HINSTANCE,
    _lpfn_callback: LPVOID,
    lpsz_app_name: LPCSTR,
    lpdw_num_devs: *mut DWORD,
) -> LONG {
    if lph_line_app.is_null() || lpdw_num_devs.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_ansi(lpsz_app_name)
    };
    let h = alloc_handle();
    {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.line_apps.insert(
            h,
            LineAppEntry {
                app_name: name,
                api_version: TAPI_API_LOW_VERSION,
                event_handle: 0,
                messages: VecDeque::new(),
            },
        );
    }
    ptr::write_unaligned(lph_line_app, h as HANDLE);
    ptr::write_unaligned(lpdw_num_devs, VIRTUAL_LINE_COUNT);
    LINEERR_SUCCESS
}

unsafe fn line_initialize_ex_common(
    lph_line_app: *mut HANDLE,
    app_name: String,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    if lph_line_app.is_null()
        || lpdw_num_devs.is_null()
        || lpdw_api_version.is_null()
        || lp_params.is_null()
    {
        return LINEERR_INVALPOINTER;
    }
    let mut params = ptr::read_unaligned(lp_params);
    let min_sz = std::mem::size_of::<LINEINITIALIZEEXPARAMS>() as DWORD;
    if params.dwTotalSize < min_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let req_ver = ptr::read_unaligned(lpdw_api_version);
    if req_ver < TAPI_API_LOW_VERSION {
        return LINEERR_INCOMPATIBLEAPIVERSION;
    }
    let neg_ver = req_ver.min(TAPI_API_HIGH_VERSION);
    let mut evt: HANDLE = ptr::null_mut();
    if params.dwOptions == LINEINITIALIZEEXOPTION_USEEVENT {
        evt = CreateEventW(ptr::null_mut(), 0, 0, ptr::null());
        if evt.is_null() {
            return LINEERR_NOMEM;
        }
        params.hEventOrPort = evt;
    }
    params.dwNeededSize = min_sz;
    params.dwUsedSize = min_sz;
    ptr::write_unaligned(lp_params, params);
    ptr::write_unaligned(lpdw_api_version, neg_ver);

    let h = alloc_handle();
    {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.line_apps.insert(
            h,
            LineAppEntry {
                app_name,
                api_version: neg_ver,
                event_handle: evt as usize,
                messages: VecDeque::new(),
            },
        );
    }
    ptr::write_unaligned(lph_line_app, h as HANDLE);
    ptr::write_unaligned(lpdw_num_devs, VIRTUAL_LINE_COUNT);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineInitializeExA(
    lph_line_app: *mut HANDLE,
    _h_instance: HINSTANCE,
    _lpfn_callback: LPVOID,
    lpsz_app_name: LPCSTR,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_ansi(lpsz_app_name)
    };
    line_initialize_ex_common(lph_line_app, name, lpdw_num_devs, lpdw_api_version, lp_params)
}

pub unsafe extern "win64" fn lineInitializeExW(
    lph_line_app: *mut HANDLE,
    _h_instance: HINSTANCE,
    _lpfn_callback: LPVOID,
    lpsz_app_name: LPCWSTR,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_wide(lpsz_app_name)
    };
    line_initialize_ex_common(lph_line_app, name, lpdw_num_devs, lpdw_api_version, lp_params)
}

pub unsafe extern "win64" fn lineShutdown(h_line_app: HANDLE) -> LONG {
    let key = h_line_app as usize;
    let evt_to_close = {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.line_apps.remove(&key) else {
            return LINEERR_INVALAPPHANDLE;
        };
        let owned_lines: Vec<usize> = st
            .lines
            .iter()
            .filter(|(_, l)| l.app_handle == key)
            .map(|(k, _)| *k)
            .collect();
        for l in &owned_lines {
            st.lines.remove(l);
        }
        st.calls.retain(|_, c| !owned_lines.contains(&c.line_handle));
        let _ = entry.app_name;
        let _ = entry.api_version;
        entry.event_handle
    };
    if evt_to_close != 0 {
        CloseHandle(evt_to_close as HANDLE);
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineNegotiateAPIVersion(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    dw_api_low: DWORD,
    dw_api_high: DWORD,
    lpdw_api_version: *mut DWORD,
    lp_ext_id: *mut LINEEXTENSIONID,
) -> LONG {
    if lpdw_api_version.is_null() {
        return LINEERR_INVALPOINTER;
    }
    {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    if dw_api_low > TAPI_API_HIGH_VERSION || dw_api_high < TAPI_API_LOW_VERSION || dw_api_low > dw_api_high {
        return LINEERR_INCOMPATIBLEAPIVERSION;
    }
    let negotiated = dw_api_high.min(TAPI_API_HIGH_VERSION);
    ptr::write_unaligned(lpdw_api_version, negotiated);
    if !lp_ext_id.is_null() {
        ptr::write_unaligned(lp_ext_id, LINEEXTENSIONID::default());
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineNegotiateExtVersion(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    _dw_api_version: DWORD,
    _dw_ext_low: DWORD,
    _dw_ext_high: DWORD,
    lpdw_ext_version: *mut DWORD,
) -> LONG {
    if lpdw_ext_version.is_null() {
        return LINEERR_INVALPOINTER;
    }
    {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    ptr::write_unaligned(lpdw_ext_version, 0);
    LINEERR_SUCCESS
}

unsafe fn line_get_dev_caps_common(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    lp_caps: *mut LINEDEVCAPS,
    wide: bool,
) -> LONG {
    if lp_caps.is_null() {
        return LINEERR_INVALPOINTER;
    }
    {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    let total_size = ptr::read_unaligned(lp_caps as *const DWORD);
    let fixed_size = std::mem::size_of::<LINEDEVCAPS>();
    if (total_size as usize) < fixed_size {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let provider_bytes = encode_str_bytes("Virtual TAPI Service Provider", wide);
    let name_bytes = encode_str_bytes("Virtual TAPI Line 0", wide);
    let needed = fixed_size + provider_bytes.len() + name_bytes.len();

    let mut caps = LINEDEVCAPS {
        dwTotalSize: total_size,
        dwNeededSize: needed as DWORD,
        dwUsedSize: fixed_size as DWORD,
        dwPermanentLineID: 0x0001_0000 + dw_device_id,
        dwStringFormat: if wide { STRINGFORMAT_UNICODE } else { STRINGFORMAT_ASCII },
        dwAddressModes: LINEADDRESSMODE_ADDRESSID,
        dwNumAddresses: 1,
        dwBearerModes: LINEBEARERMODE_VOICE | LINEBEARERMODE_DATA,
        dwMaxRate: 56000,
        dwMediaModes: LINEMEDIAMODE_INTERACTIVEVOICE | LINEMEDIAMODE_DATAMODEM,
        dwMaxNumActiveCalls: 1,
        ..Default::default()
    };

    let base = lp_caps as *mut u8;
    let mut cursor = fixed_size;
    if cursor + provider_bytes.len() <= total_size as usize {
        caps.dwProviderInfoSize = provider_bytes.len() as DWORD;
        caps.dwProviderInfoOffset = cursor as DWORD;
        write_bytes_at(base, cursor, &provider_bytes);
        cursor += provider_bytes.len();
    }
    if cursor + name_bytes.len() <= total_size as usize {
        caps.dwLineNameSize = name_bytes.len() as DWORD;
        caps.dwLineNameOffset = cursor as DWORD;
        write_bytes_at(base, cursor, &name_bytes);
        cursor += name_bytes.len();
    }
    caps.dwUsedSize = cursor as DWORD;
    ptr::write_unaligned(lp_caps, caps);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetDevCapsA(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    _dw_api_version: DWORD,
    _dw_ext_version: DWORD,
    lp_caps: *mut LINEDEVCAPS,
) -> LONG {
    line_get_dev_caps_common(h_line_app, dw_device_id, lp_caps, false)
}

pub unsafe extern "win64" fn lineGetDevCapsW(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    _dw_api_version: DWORD,
    _dw_ext_version: DWORD,
    lp_caps: *mut LINEDEVCAPS,
) -> LONG {
    line_get_dev_caps_common(h_line_app, dw_device_id, lp_caps, true)
}

pub unsafe extern "win64" fn lineOpenA(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    lph_line: *mut HANDLE,
    _dw_api_version: DWORD,
    _dw_ext_version: DWORD,
    dw_callback_instance: DWORD_PTR,
    _dw_privileges: DWORD,
    dw_media_modes: DWORD,
    _lp_call_params: LPVOID,
) -> LONG {
    if lph_line.is_null() {
        return LINEERR_INVALPOINTER;
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    let h_line = alloc_handle();
    {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
        st.lines.insert(
            h_line,
            LineEntry {
                app_handle: h_line_app as usize,
                callback_instance: dw_callback_instance,
                media_modes: dw_media_modes,
                line_states: 0,
                addr_states: 0,
            },
        );
    }
    ptr::write_unaligned(lph_line, h_line as HANDLE);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineOpenW(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    lph_line: *mut HANDLE,
    dw_api_version: DWORD,
    dw_ext_version: DWORD,
    dw_callback_instance: DWORD_PTR,
    dw_privileges: DWORD,
    dw_media_modes: DWORD,
    lp_call_params: LPVOID,
) -> LONG {
    lineOpenA(
        h_line_app,
        dw_device_id,
        lph_line,
        dw_api_version,
        dw_ext_version,
        dw_callback_instance,
        dw_privileges,
        dw_media_modes,
        lp_call_params,
    )
}

pub unsafe extern "win64" fn lineClose(h_line: HANDLE) -> LONG {
    let key = h_line as usize;
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.lines.remove(&key).is_none() {
        return LINEERR_INVALLINEHANDLE;
    }
    st.calls.retain(|_, c| c.line_handle != key);
    LINEERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 2. Call lifecycle: lineMakeCallA/W, lineDrop, lineDeallocateCall, status, msg
// ---------------------------------------------------------------------------

unsafe fn line_make_call_common(
    h_line: HANDLE,
    lph_call: *mut HANDLE,
    dest: String,
) -> LONG {
    if lph_call.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let h_call = alloc_handle();
    let req_id = alloc_req_id();
    let evt = {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(line) = st.lines.get(&(h_line as usize)) else {
            return LINEERR_INVALLINEHANDLE;
        };
        let app_handle = line.app_handle;
        let cb_inst = line.callback_instance;
        let media = line.media_modes;
        st.calls.insert(
            h_call,
            CallEntry {
                line_handle: h_line as usize,
                dest_address: dest,
                state: LINECALLSTATE_DIALING,
                privilege: LINECALLPRIVILEGE_OWNER,
                app_specific: 0,
                media_mode: media,
            },
        );
        let _ = push_line_message(
            &mut st,
            app_handle,
            LINEMESSAGE {
                hDevice: 0,
                dwMessageID: LINE_REPLY,
                dwCallbackInstance: cb_inst,
                dwParam1: req_id as usize,
                dwParam2: 0,
                dwParam3: 0,
            },
        );
        push_line_message(
            &mut st,
            app_handle,
            LINEMESSAGE {
                hDevice: h_call as DWORD,
                dwMessageID: LINE_CALLSTATE,
                dwCallbackInstance: cb_inst,
                dwParam1: LINECALLSTATE_DIALING as usize,
                dwParam2: 0,
                dwParam3: media as usize,
            },
        )
    };
    if let Some(h_evt) = evt {
        SetEvent(h_evt);
    }
    ptr::write_unaligned(lph_call, h_call as HANDLE);
    req_id
}

pub unsafe extern "win64" fn lineMakeCallA(
    h_line: HANDLE,
    lph_call: *mut HANDLE,
    lpsz_dest_address: LPCSTR,
    _dw_country_code: DWORD,
    _lp_call_params: LPVOID,
) -> LONG {
    let dest = if lpsz_dest_address.is_null() {
        String::new()
    } else {
        strings::from_ansi(lpsz_dest_address)
    };
    line_make_call_common(h_line, lph_call, dest)
}

pub unsafe extern "win64" fn lineMakeCallW(
    h_line: HANDLE,
    lph_call: *mut HANDLE,
    lpsz_dest_address: LPCWSTR,
    _dw_country_code: DWORD,
    _lp_call_params: LPVOID,
) -> LONG {
    let dest = if lpsz_dest_address.is_null() {
        String::new()
    } else {
        strings::from_wide(lpsz_dest_address)
    };
    line_make_call_common(h_line, lph_call, dest)
}

pub unsafe extern "win64" fn lineDrop(
    h_call: HANDLE,
    _lps_uui: LPCSTR,
    _dw_size: DWORD,
) -> LONG {
    let key = h_call as usize;
    let req_id = alloc_req_id();
    let evt = {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(call) = st.calls.get_mut(&key) else {
            return LINEERR_INVALCALLHANDLE;
        };
        call.state = LINECALLSTATE_IDLE;
        let line_key = call.line_handle;
        if let Some(line) = st.lines.get(&line_key) {
            let app_handle = line.app_handle;
            let cb_inst = line.callback_instance;
            let _ = push_line_message(
                &mut st,
                app_handle,
                LINEMESSAGE {
                    hDevice: key as DWORD,
                    dwMessageID: LINE_CALLSTATE,
                    dwCallbackInstance: cb_inst,
                    dwParam1: LINECALLSTATE_IDLE as usize,
                    dwParam2: 0,
                    dwParam3: 0,
                },
            );
            push_line_message(
                &mut st,
                app_handle,
                LINEMESSAGE {
                    hDevice: 0,
                    dwMessageID: LINE_REPLY,
                    dwCallbackInstance: cb_inst,
                    dwParam1: req_id as usize,
                    dwParam2: 0,
                    dwParam3: 0,
                },
            )
        } else {
            None
        }
    };
    if let Some(h_evt) = evt {
        SetEvent(h_evt);
    }
    req_id
}

pub unsafe extern "win64" fn lineDeallocateCall(h_call: HANDLE) -> LONG {
    let key = h_call as usize;
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(call) = st.calls.get(&key) else {
        return LINEERR_INVALCALLHANDLE;
    };
    if call.state != LINECALLSTATE_IDLE && call.state != LINECALLSTATE_DISCONNECTED {
        return LINEERR_INVALCALLSTATE;
    }
    let _ = &call.dest_address;
    st.calls.remove(&key);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetCallStatus(
    h_call: HANDLE,
    lp_status: *mut LINECALLSTATUS,
) -> LONG {
    if lp_status.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let total = ptr::read_unaligned(lp_status as *const DWORD);
    let min_sz = std::mem::size_of::<LINECALLSTATUS>() as DWORD;
    if total < min_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(call) = st.calls.get(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    ptr::write_unaligned(
        lp_status,
        LINECALLSTATUS {
            dwTotalSize: total,
            dwNeededSize: min_sz,
            dwUsedSize: min_sz,
            dwCallState: call.state,
            dwCallStateMode: 0,
            dwCallPrivilege: call.privilege,
            dwCallFeatures: 0,
            dwDevSpecificSize: 0,
            dwDevSpecificOffset: 0,
        },
    );
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetLineDevStatusA(
    h_line: HANDLE,
    lp_status: *mut LINEDEVSTATUS,
) -> LONG {
    if lp_status.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let total = ptr::read_unaligned(lp_status as *const DWORD);
    let min_sz = std::mem::size_of::<LINEDEVSTATUS>() as DWORD;
    if total < min_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = st.lines.get(&(h_line as usize)) else {
        return LINEERR_INVALLINEHANDLE;
    };
    let active_calls = st
        .calls
        .values()
        .filter(|c| c.line_handle == h_line as usize && c.state != LINECALLSTATE_IDLE)
        .count() as DWORD;
    let hold_calls = st
        .calls
        .values()
        .filter(|c| c.line_handle == h_line as usize && c.state == LINECALLSTATE_ONHOLD)
        .count() as DWORD;
    ptr::write_unaligned(
        lp_status,
        LINEDEVSTATUS {
            dwTotalSize: total,
            dwNeededSize: min_sz,
            dwUsedSize: min_sz,
            dwNumOpens: 1,
            dwOpenMediaModes: line.media_modes,
            dwNumActiveCalls: active_calls,
            dwNumOnHoldCalls: hold_calls,
            ..Default::default()
        },
    );
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetMessage(
    h_line_app: HANDLE,
    lp_message: *mut LINEMESSAGE,
    _dw_timeout: DWORD,
) -> LONG {
    if lp_message.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(app) = st.line_apps.get_mut(&(h_line_app as usize)) else {
        return LINEERR_INVALAPPHANDLE;
    };
    if let Some(msg) = app.messages.pop_front() {
        ptr::write_unaligned(lp_message, msg);
        LINEERR_SUCCESS
    } else {
        LINEERR_OPERATIONFAILED
    }
}

// ---------------------------------------------------------------------------
// 3. Address translation, translate caps, country list & locations
// ---------------------------------------------------------------------------

/// Translate a canonical `+<cc> (<area>) <subscriber>` or raw dialable number
/// according to the current TAPI location.
fn translate_phone_address(raw: &str, loc: &LocationEntry) -> (String, String, DWORD, DWORD) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('+') {
        let mut cc_digits = String::new();
        let mut idx = 0usize;
        for (i, ch) in rest.char_indices() {
            if ch.is_ascii_digit() && cc_digits.len() < 3 {
                cc_digits.push(ch);
                idx = i + ch.len_utf8();
            } else {
                break;
            }
        }
        let dest_cc = cc_digits.parse::<DWORD>().unwrap_or(loc.country_code);
        let remainder = rest.get(idx..).unwrap_or("").trim();
        let (area, subscriber) = if let Some(after_open) = remainder.strip_prefix('(') {
            if let Some((a, b)) = after_open.split_once(')') {
                (a.trim().to_string(), b.trim().to_string())
            } else {
                (String::new(), remainder.to_string())
            }
        } else {
            (String::new(), remainder.to_string())
        };
        let sub_digits: String = subscriber
            .chars()
            .filter(|c| c.is_ascii_digit() || matches!(c, '*' | '#' | ',' | 'T' | 'P'))
            .collect();
        let area_digits: String = area.chars().filter(|c| c.is_ascii_digit()).collect();
        if dest_cc != loc.country_code {
            let dial = format!("{}011{}{}{}", loc.local_access, dest_cc, area_digits, sub_digits);
            let disp = format!("+{} ({}) {}", dest_cc, area, subscriber);
            return (
                dial,
                disp,
                dest_cc,
                LINETRANSLATERESULT_CANONICAL | LINETRANSLATERESULT_INTERNATIONAL,
            );
        } else if !area_digits.is_empty() && area_digits != loc.area_code {
            let dial = format!("{}{}{}{}", loc.local_access, loc.ld_access, area_digits, sub_digits);
            let disp = format!("{} ({}) {}", loc.ld_access, area_digits, subscriber);
            return (
                dial,
                disp,
                dest_cc,
                LINETRANSLATERESULT_CANONICAL | LINETRANSLATERESULT_LONGDISTANCE,
            );
        } else {
            let dial = format!("{}{}", loc.local_access, sub_digits);
            let disp = if subscriber.is_empty() { sub_digits } else { subscriber };
            return (dial, disp, dest_cc, LINETRANSLATERESULT_CANONICAL | LINETRANSLATERESULT_LOCAL);
        }
    }
    // Non-canonical: keep dialable chars as dialable string, raw as displayable.
    let dial: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '*' | '#' | ',' | 'T' | 'P' | '+'))
        .collect();
    (dial, trimmed.to_string(), loc.country_code, LINETRANSLATERESULT_LOCAL)
}

unsafe fn line_translate_address_common(
    h_line_app: HANDLE,
    addr_in: Option<String>,
    lp_out: *mut LINETRANSLATEOUTPUT,
    wide: bool,
) -> LONG {
    if lp_out.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let Some(addr) = addr_in else {
        return LINEERR_INVALADDRESS;
    };
    let total = ptr::read_unaligned(lp_out as *const DWORD);
    let fixed = std::mem::size_of::<LINETRANSLATEOUTPUT>();
    if (total as usize) < fixed {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let (dial, disp, cur_cc, dest_cc, flags) = {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !h_line_app.is_null() && !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
        let loc = st
            .locations
            .iter()
            .find(|l| l.id == st.current_location_id)
            .unwrap_or(&st.locations[0]);
        let (dial, disp, dest_cc, flags) = translate_phone_address(&addr, loc);
        (dial, disp, loc.country_code, dest_cc, flags)
    };
    let dial_bytes = encode_str_bytes(&dial, wide);
    let disp_bytes = encode_str_bytes(&disp, wide);
    let needed = fixed + dial_bytes.len() + disp_bytes.len();
    let mut out = LINETRANSLATEOUTPUT {
        dwTotalSize: total,
        dwNeededSize: needed as DWORD,
        dwUsedSize: fixed as DWORD,
        dwCurrentCountry: cur_cc,
        dwDestCountry: dest_cc,
        dwTranslateResults: flags,
        ..Default::default()
    };
    let base = lp_out as *mut u8;
    let mut cursor = fixed;
    if cursor + dial_bytes.len() <= total as usize {
        out.dwDialableStringSize = dial_bytes.len() as DWORD;
        out.dwDialableStringOffset = cursor as DWORD;
        write_bytes_at(base, cursor, &dial_bytes);
        cursor += dial_bytes.len();
    }
    if cursor + disp_bytes.len() <= total as usize {
        out.dwDisplayableStringSize = disp_bytes.len() as DWORD;
        out.dwDisplayableStringOffset = cursor as DWORD;
        write_bytes_at(base, cursor, &disp_bytes);
        cursor += disp_bytes.len();
    }
    out.dwUsedSize = cursor as DWORD;
    ptr::write_unaligned(lp_out, out);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineTranslateAddressA(
    h_line_app: HANDLE,
    _dw_device_id: DWORD,
    _dw_api_version: DWORD,
    lpsz_address_in: LPCSTR,
    _dw_card: DWORD,
    _dw_translate_options: DWORD,
    lp_out: *mut LINETRANSLATEOUTPUT,
) -> LONG {
    let addr = if lpsz_address_in.is_null() {
        None
    } else {
        Some(strings::from_ansi(lpsz_address_in))
    };
    line_translate_address_common(h_line_app, addr, lp_out, false)
}

pub unsafe extern "win64" fn lineTranslateAddressW(
    h_line_app: HANDLE,
    _dw_device_id: DWORD,
    _dw_api_version: DWORD,
    lpsz_address_in: LPCWSTR,
    _dw_card: DWORD,
    _dw_translate_options: DWORD,
    lp_out: *mut LINETRANSLATEOUTPUT,
) -> LONG {
    let addr = if lpsz_address_in.is_null() {
        None
    } else {
        Some(strings::from_wide(lpsz_address_in))
    };
    line_translate_address_common(h_line_app, addr, lp_out, true)
}

unsafe fn line_get_translate_caps_common(
    h_line_app: HANDLE,
    lp_caps: *mut LINETRANSLATECAPS,
    wide: bool,
) -> LONG {
    if lp_caps.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let total = ptr::read_unaligned(lp_caps as *const DWORD);
    let hdr_sz = std::mem::size_of::<LINETRANSLATECAPS>();
    if (total as usize) < hdr_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let (locs_snapshot, cur_loc_id) = {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !h_line_app.is_null() && !st.line_apps.contains_key(&(h_line_app as usize)) {
            return LINEERR_INVALAPPHANDLE;
        }
        let cloned: Vec<(DWORD, String, DWORD, String, String, String, String)> = st
            .locations
            .iter()
            .map(|l| {
                (
                    l.id,
                    l.name.clone(),
                    l.country_code,
                    l.area_code.clone(),
                    l.local_access.clone(),
                    l.ld_access.clone(),
                    l.cancel_cw.clone(),
                )
            })
            .collect();
        (cloned, st.current_location_id)
    };

    let loc_entry_sz = std::mem::size_of::<LINELOCATIONENTRY>();
    let card_entry_sz = std::mem::size_of::<LINECARDENTRY>();
    let loc_list_sz = locs_snapshot.len() * loc_entry_sz;
    let card_list_sz = card_entry_sz;

    let mut string_blob: Vec<u8> = Vec::new();
    let str_base_off = hdr_sz + loc_list_sz + card_list_sz;
    let mut loc_entries = Vec::with_capacity(locs_snapshot.len());
    for (id, name, cc, area, local_acc, ld_acc, cw) in &locs_snapshot {
        let mut push_s = |s: &str| -> (DWORD, DWORD) {
            let b = encode_str_bytes(s, wide);
            let off = str_base_off + string_blob.len();
            string_blob.extend_from_slice(&b);
            (b.len() as DWORD, off as DWORD)
        };
        let (name_sz, name_off) = push_s(name);
        let (area_sz, area_off) = push_s(area);
        let (la_sz, la_off) = push_s(local_acc);
        let (ld_sz, ld_off) = push_s(ld_acc);
        let (cw_sz, cw_off) = push_s(cw);
        loc_entries.push(LINELOCATIONENTRY {
            dwPermanentLocationID: *id,
            dwLocationNameSize: name_sz,
            dwLocationNameOffset: name_off,
            dwCountryCode: *cc,
            dwCityCodeSize: area_sz,
            dwCityCodeOffset: area_off,
            dwPreferredCardID: 1,
            dwLocalAccessCodeSize: la_sz,
            dwLocalAccessCodeOffset: la_off,
            dwLongDistanceAccessCodeSize: ld_sz,
            dwLongDistanceAccessCodeOffset: ld_off,
            dwTollPrefixListSize: 0,
            dwTollPrefixListOffset: 0,
            dwCountryID: *cc,
            dwOptions: 1,
            dwCancelCallWaitingSize: cw_sz,
            dwCancelCallWaitingOffset: cw_off,
        });
    }

    let mut push_card_s = |s: &str| -> (DWORD, DWORD) {
        let b = encode_str_bytes(s, wide);
        let off = str_base_off + string_blob.len();
        string_blob.extend_from_slice(&b);
        (b.len() as DWORD, off as DWORD)
    };
    let (cn_sz, cn_off) = push_card_s("None (Direct Call)");
    let (sr_sz, sr_off) = push_card_s("G");
    let (lr_sz, lr_off) = push_card_s("1FG");
    let (ir_sz, ir_off) = push_card_s("011EFG");
    let card_entry = LINECARDENTRY {
        dwPermanentCardID: 1,
        dwCardNameSize: cn_sz,
        dwCardNameOffset: cn_off,
        dwCardNumberDigits: 0,
        dwSameAreaRuleSize: sr_sz,
        dwSameAreaRuleOffset: sr_off,
        dwLongDistanceRuleSize: lr_sz,
        dwLongDistanceRuleOffset: lr_off,
        dwInternationalRuleSize: ir_sz,
        dwInternationalRuleOffset: ir_off,
        dwOptions: 1,
    };

    let needed = str_base_off + string_blob.len();
    if (total as usize) < needed {
        ptr::write_unaligned(
            lp_caps,
            LINETRANSLATECAPS {
                dwTotalSize: total,
                dwNeededSize: needed as DWORD,
                dwUsedSize: hdr_sz as DWORD,
                ..Default::default()
            },
        );
        return LINEERR_SUCCESS;
    }

    ptr::write_unaligned(
        lp_caps,
        LINETRANSLATECAPS {
            dwTotalSize: total,
            dwNeededSize: needed as DWORD,
            dwUsedSize: needed as DWORD,
            dwNumLocations: loc_entries.len() as DWORD,
            dwLocationListSize: loc_list_sz as DWORD,
            dwLocationListOffset: hdr_sz as DWORD,
            dwCurrentLocationID: cur_loc_id,
            dwNumCards: 1,
            dwCardListSize: card_list_sz as DWORD,
            dwCardListOffset: (hdr_sz + loc_list_sz) as DWORD,
            dwCurrentPreferredCardID: 1,
        },
    );
    let base = lp_caps as *mut u8;
    for (i, entry) in loc_entries.iter().enumerate() {
        ptr::write_unaligned(base.add(hdr_sz + i * loc_entry_sz) as *mut LINELOCATIONENTRY, *entry);
    }
    ptr::write_unaligned(base.add(hdr_sz + loc_list_sz) as *mut LINECARDENTRY, card_entry);
    write_bytes_at(base, str_base_off, &string_blob);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetTranslateCapsA(
    h_line_app: HANDLE,
    _dw_api_version: DWORD,
    lp_caps: *mut LINETRANSLATECAPS,
) -> LONG {
    line_get_translate_caps_common(h_line_app, lp_caps, false)
}

pub unsafe extern "win64" fn lineGetTranslateCapsW(
    h_line_app: HANDLE,
    _dw_api_version: DWORD,
    lp_caps: *mut LINETRANSLATECAPS,
) -> LONG {
    line_get_translate_caps_common(h_line_app, lp_caps, true)
}

pub unsafe extern "win64" fn lineSetCurrentLocation(
    h_line_app: HANDLE,
    dw_location: DWORD,
) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !h_line_app.is_null() && !st.line_apps.contains_key(&(h_line_app as usize)) {
        return LINEERR_INVALAPPHANDLE;
    }
    if st.locations.iter().any(|l| l.id == dw_location) {
        st.current_location_id = dw_location;
        LINEERR_SUCCESS
    } else {
        LINEERR_INVALLOCATION
    }
}

unsafe fn line_get_country_common(
    dw_country_id: DWORD,
    lp_list: *mut LINECOUNTRYLIST,
    wide: bool,
) -> LONG {
    if lp_list.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let total = ptr::read_unaligned(lp_list as *const DWORD);
    let hdr_sz = std::mem::size_of::<LINECOUNTRYLIST>();
    if (total as usize) < hdr_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    let selected: Vec<&CountrySpec> = BUILTIN_COUNTRIES
        .iter()
        .filter(|c| dw_country_id == 0 || c.id == dw_country_id)
        .collect();
    let entry_sz = std::mem::size_of::<LINECOUNTRYENTRY>();
    let entries_bytes = selected.len() * entry_sz;
    let str_base = hdr_sz + entries_bytes;
    let mut blob = Vec::new();
    let mut entries = Vec::with_capacity(selected.len());
    for (i, c) in selected.iter().enumerate() {
        let mut push = |s: &str| -> (DWORD, DWORD) {
            let b = encode_str_bytes(s, wide);
            let off = str_base + blob.len();
            blob.extend_from_slice(&b);
            (b.len() as DWORD, off as DWORD)
        };
        let (ns, no) = push(c.name);
        let (ss, so) = push(c.same_area);
        let (ls, lo) = push(c.long_dist);
        let (is, io) = push(c.intl);
        let next_id = selected.get(i + 1).map_or(0, |n| n.id);
        entries.push(LINECOUNTRYENTRY {
            dwCountryID: c.id,
            dwCountryCode: c.code,
            dwNextCountryID: next_id,
            dwCountryNameSize: ns,
            dwCountryNameOffset: no,
            dwSameAreaRuleSize: ss,
            dwSameAreaRuleOffset: so,
            dwLongDistanceRuleSize: ls,
            dwLongDistanceRuleOffset: lo,
            dwInternationalRuleSize: is,
            dwInternationalRuleOffset: io,
        });
    }
    let needed = str_base + blob.len();
    if (total as usize) < needed {
        ptr::write_unaligned(
            lp_list,
            LINECOUNTRYLIST {
                dwTotalSize: total,
                dwNeededSize: needed as DWORD,
                dwUsedSize: hdr_sz as DWORD,
                dwNumCountries: 0,
                dwCountryListSize: 0,
                dwCountryListOffset: hdr_sz as DWORD,
            },
        );
        return LINEERR_SUCCESS;
    }
    ptr::write_unaligned(
        lp_list,
        LINECOUNTRYLIST {
            dwTotalSize: total,
            dwNeededSize: needed as DWORD,
            dwUsedSize: needed as DWORD,
            dwNumCountries: entries.len() as DWORD,
            dwCountryListSize: entries_bytes as DWORD,
            dwCountryListOffset: hdr_sz as DWORD,
        },
    );
    let base = lp_list as *mut u8;
    for (i, e) in entries.iter().enumerate() {
        ptr::write_unaligned(base.add(hdr_sz + i * entry_sz) as *mut LINECOUNTRYENTRY, *e);
    }
    write_bytes_at(base, str_base, &blob);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetCountryA(
    dw_country_id: DWORD,
    _dw_api_version: DWORD,
    lp_list: *mut LINECOUNTRYLIST,
) -> LONG {
    line_get_country_common(dw_country_id, lp_list, false)
}

pub unsafe extern "win64" fn lineGetCountryW(
    dw_country_id: DWORD,
    _dw_api_version: DWORD,
    lp_list: *mut LINECOUNTRYLIST,
) -> LONG {
    line_get_country_common(dw_country_id, lp_list, true)
}

// ---------------------------------------------------------------------------
// 4. Remaining Line functions (Wine 11.23 tapi32.spec coverage)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn lineAccept(h_call: HANDLE, _uui: LPCSTR, _sz: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.state = LINECALLSTATE_CONNECTED;
    alloc_req_id()
}

pub unsafe extern "win64" fn lineAddProviderA(
    _name: LPCSTR,
    _hwnd: HWND,
    _pid: *mut DWORD,
) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineAddProviderW(
    _name: LPCWSTR,
    _hwnd: HWND,
    _pid: *mut DWORD,
) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineAddToConference(_h_conf: HANDLE, _h_consult: HANDLE) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineAnswer(h_call: HANDLE, _uui: LPCSTR, _sz: DWORD) -> LONG {
    lineAccept(h_call, _uui, _sz)
}

pub unsafe extern "win64" fn lineBlindTransferA(
    _h_call: HANDLE,
    _dest: LPCSTR,
    _cc: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineCompleteCall(
    _h_call: HANDLE,
    _cid: *mut DWORD,
    _mode: DWORD,
    _mid: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineCompleteTransfer(
    _h_call: HANDLE,
    _h_consult: HANDLE,
    _h_conf: *mut HANDLE,
    _mode: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineConfigDialogA(
    _dev_id: DWORD,
    _hwnd: HWND,
    _class: LPCSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineConfigDialogW(
    _dev_id: DWORD,
    _hwnd: HWND,
    _class: LPCWSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineConfigDialogEditA(
    _dev_id: DWORD,
    _hwnd: HWND,
    _class: LPCSTR,
    _in_cfg: LPVOID,
    _sz: DWORD,
    _out_cfg: *mut VARSTRING,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineConfigProvider(_hwnd: HWND, _pid: DWORD) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineDevSpecific(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: HANDLE,
    _params: LPVOID,
    _sz: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineDevSpecificFeature(
    _h_line: HANDLE,
    _feat: DWORD,
    _params: LPVOID,
    _sz: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineDialA(h_call: HANDLE, dest: LPCSTR, _cc: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    if !dest.is_null() {
        c.dest_address = strings::from_ansi(dest);
    }
    c.state = LINECALLSTATE_DIALING;
    alloc_req_id()
}

pub unsafe extern "win64" fn lineDialW(h_call: HANDLE, dest: LPCWSTR, _cc: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    if !dest.is_null() {
        c.dest_address = strings::from_wide(dest);
    }
    c.state = LINECALLSTATE_DIALING;
    alloc_req_id()
}

pub unsafe extern "win64" fn lineForwardA(
    _h_line: HANDLE,
    _all: DWORD,
    _addr: DWORD,
    _fwd: LPVOID,
    _rings: DWORD,
    _h_consult: *mut HANDLE,
    _params: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGatherDigitsA(
    _h_call: HANDLE,
    _modes: DWORD,
    _buf: LPSTR,
    _num: DWORD,
    _term: LPCSTR,
    _first_to: DWORD,
    _inter_to: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGenerateDigitsA(
    h_call: HANDLE,
    _modes: DWORD,
    _digits: LPCSTR,
    _dur: DWORD,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGenerateTone(
    h_call: HANDLE,
    _mode: DWORD,
    _dur: DWORD,
    _num: DWORD,
    _tones: LPVOID,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetAddressCapsA(
    h_line_app: HANDLE,
    dw_device_id: DWORD,
    _dw_addr_id: DWORD,
    _dw_api_ver: DWORD,
    _dw_ext_ver: DWORD,
    lp_caps: LPVOID,
) -> LONG {
    if lp_caps.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.line_apps.contains_key(&(h_line_app as usize)) {
        return LINEERR_INVALAPPHANDLE;
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetAddressIDA(
    h_line: HANDLE,
    lpdw_addr_id: *mut DWORD,
    _mode: DWORD,
    _addr: LPCSTR,
    _sz: DWORD,
) -> LONG {
    if lpdw_addr_id.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.lines.contains_key(&(h_line as usize)) {
        return LINEERR_INVALLINEHANDLE;
    }
    ptr::write_unaligned(lpdw_addr_id, 0);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetAddressStatusA(
    h_line: HANDLE,
    _addr_id: DWORD,
    lp_status: LPVOID,
) -> LONG {
    if lp_status.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.lines.contains_key(&(h_line as usize)) {
        return LINEERR_INVALLINEHANDLE;
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetAppPriorityA(
    _app: LPCSTR,
    _media: DWORD,
    _ext: *const LINEEXTENSIONID,
    _req_mode: DWORD,
    _ext_name: *mut VARSTRING,
    lpdw_priority: *mut DWORD,
) -> LONG {
    if !lpdw_priority.is_null() {
        ptr::write_unaligned(lpdw_priority, 0);
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetCallInfoA(h_call: HANDLE, lp_info: LPVOID) -> LONG {
    if lp_info.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetCallInfoW(h_call: HANDLE, lp_info: LPVOID) -> LONG {
    lineGetCallInfoA(h_call, lp_info)
}

pub unsafe extern "win64" fn lineGetConfRelatedCalls(h_call: HANDLE, lp_list: LPVOID) -> LONG {
    if lp_list.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetDevConfigA(
    dw_device_id: DWORD,
    lp_cfg: *mut VARSTRING,
    _class: LPCSTR,
) -> LONG {
    if lp_cfg.is_null() {
        return LINEERR_INVALPOINTER;
    }
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    let total = ptr::read_unaligned(lp_cfg as *const DWORD);
    let min_sz = std::mem::size_of::<VARSTRING>() as DWORD;
    if total < min_sz {
        return LINEERR_STRUCTURETOOSMALL;
    }
    ptr::write_unaligned(
        lp_cfg,
        VARSTRING {
            dwTotalSize: total,
            dwNeededSize: min_sz,
            dwUsedSize: min_sz,
            dwStringFormat: STRINGFORMAT_ASCII,
            dwStringSize: 0,
            dwStringOffset: 0,
        },
    );
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetDevConfigW(
    dw_device_id: DWORD,
    lp_cfg: *mut VARSTRING,
    _class: LPCWSTR,
) -> LONG {
    lineGetDevConfigA(dw_device_id, lp_cfg, ptr::null())
}

pub unsafe extern "win64" fn lineGetIDA(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: HANDLE,
    _sel: DWORD,
    _lp_id: *mut VARSTRING,
    _class: LPCSTR,
) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineGetIDW(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: HANDLE,
    _sel: DWORD,
    _lp_id: *mut VARSTRING,
    _class: LPCWSTR,
) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineGetIconA(
    _dev: DWORD,
    _class: LPCSTR,
    lph_icon: *mut HANDLE,
) -> LONG {
    if !lph_icon.is_null() {
        ptr::write_unaligned(lph_icon, ptr::null_mut());
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetIconW(
    _dev: DWORD,
    _class: LPCWSTR,
    lph_icon: *mut HANDLE,
) -> LONG {
    if !lph_icon.is_null() {
        ptr::write_unaligned(lph_icon, ptr::null_mut());
    }
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetNewCalls(
    _h_line: HANDLE,
    _addr: DWORD,
    _sel: DWORD,
    _lp_list: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetNumRings(
    h_line: HANDLE,
    _addr: DWORD,
    lpdw_rings: *mut DWORD,
) -> LONG {
    if lpdw_rings.is_null() {
        return LINEERR_INVALPOINTER;
    }
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.lines.contains_key(&(h_line as usize)) {
        return LINEERR_INVALLINEHANDLE;
    }
    ptr::write_unaligned(lpdw_rings, 0);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineGetProviderListA(_ver: DWORD, _list: LPVOID) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineGetProviderListW(_ver: DWORD, _list: LPVOID) -> LONG {
    LINEERR_OPERATIONFAILED
}

pub unsafe extern "win64" fn lineGetRequestA(
    _h_app: HANDLE,
    _mode: DWORD,
    _buf: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineGetStatusMessages(
    h_line: HANDLE,
    lpdw_line_states: *mut DWORD,
    lpdw_addr_states: *mut DWORD,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = st.lines.get(&(h_line as usize)) else {
        return LINEERR_INVALLINEHANDLE;
    };
    if !lpdw_line_states.is_null() {
        ptr::write_unaligned(lpdw_line_states, line.line_states);
    }
    if !lpdw_addr_states.is_null() {
        ptr::write_unaligned(lpdw_addr_states, line.addr_states);
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineHandoffA(_h_call: HANDLE, _file: LPCSTR, _media: DWORD) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineHold(h_call: HANDLE) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.state = LINECALLSTATE_ONHOLD;
    alloc_req_id()
}

pub unsafe extern "win64" fn lineMonitorDigits(h_call: HANDLE, _modes: DWORD) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineMonitorMedia(h_call: HANDLE, _modes: DWORD) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineMonitorTones(
    h_call: HANDLE,
    _tones: LPVOID,
    _num: DWORD,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineParkA(
    _h_call: HANDLE,
    _mode: DWORD,
    _dir: LPCSTR,
    _non_dir: *mut VARSTRING,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn linePickupA(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: *mut HANDLE,
    _dest: LPCSTR,
    _grp: LPCSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn linePrepareAddToConferenceA(
    _h_conf: HANDLE,
    _h_consult: *mut HANDLE,
    _params: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineRedirectA(_h_call: HANDLE, _dest: LPCSTR, _cc: DWORD) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineRegisterRequestRecipient(
    _h_app: HANDLE,
    _inst: DWORD,
    _mode: DWORD,
    _enable: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineReleaseUserUserInfo(_h_call: HANDLE) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineRemoveFromConference(_h_call: HANDLE) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineRemoveProvider(_pid: DWORD, _hwnd: HWND) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSecureCall(_h_call: HANDLE) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSendUserUserInfo(
    _h_call: HANDLE,
    _uui: LPCSTR,
    _sz: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSetAppPriorityA(
    _app: LPCSTR,
    _media: DWORD,
    _ext: *const LINEEXTENSIONID,
    _mode: DWORD,
    _name: LPCSTR,
    _prio: DWORD,
) -> LONG {
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetAppSpecific(h_call: HANDLE, dw_app_specific: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.app_specific = dw_app_specific;
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetCallParams(
    h_call: HANDLE,
    _bearer: DWORD,
    _min_r: DWORD,
    _max_r: DWORD,
    _dial: *const LINEDIALPARAMS,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.calls.contains_key(&(h_call as usize)) {
        return LINEERR_INVALCALLHANDLE;
    }
    alloc_req_id()
}

pub unsafe extern "win64" fn lineSetCallPrivilege(h_call: HANDLE, dw_priv: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.privilege = dw_priv;
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetDevConfigA(
    dw_device_id: DWORD,
    _cfg: LPVOID,
    _sz: DWORD,
    _class: LPCSTR,
) -> LONG {
    if dw_device_id >= VIRTUAL_LINE_COUNT {
        return LINEERR_BADDEVICEID;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetDevConfigW(
    dw_device_id: DWORD,
    cfg: LPVOID,
    sz: DWORD,
    _class: LPCWSTR,
) -> LONG {
    lineSetDevConfigA(dw_device_id, cfg, sz, ptr::null())
}

pub unsafe extern "win64" fn lineSetMediaControl(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: HANDLE,
    _sel: DWORD,
    _dlist: LPVOID,
    _dcnt: DWORD,
    _mlist: LPVOID,
    _mcnt: DWORD,
    _tlist: LPVOID,
    _tcnt: DWORD,
    _clist: LPVOID,
    _ccnt: DWORD,
) -> LONG {
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetMediaMode(h_call: HANDLE, dw_media_modes: DWORD) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.media_mode = dw_media_modes;
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetNumRings(h_line: HANDLE, _addr: DWORD, _rings: DWORD) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.lines.contains_key(&(h_line as usize)) {
        return LINEERR_INVALLINEHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetStatusMessages(
    h_line: HANDLE,
    dw_line_states: DWORD,
    dw_addr_states: DWORD,
) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = st.lines.get_mut(&(h_line as usize)) else {
        return LINEERR_INVALLINEHANDLE;
    };
    line.line_states = dw_line_states;
    line.addr_states = dw_addr_states;
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetTerminal(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: HANDLE,
    _sel: DWORD,
    _modes: DWORD,
    _tid: DWORD,
    _enable: DWORD,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSetTollListA(
    _h_app: HANDLE,
    _dev: DWORD,
    _addr: LPCSTR,
    _opt: DWORD,
) -> LONG {
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn lineSetupConferenceA(
    _h_call: HANDLE,
    _h_line: HANDLE,
    _h_conf: *mut HANDLE,
    _h_consult: *mut HANDLE,
    _num: DWORD,
    _params: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSetupTransferA(
    _h_call: HANDLE,
    _h_consult: *mut HANDLE,
    _params: LPVOID,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineSwapHold(_h_active: HANDLE, _h_held: HANDLE) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineTranslateDialogA(
    _h_app: HANDLE,
    _dev: DWORD,
    _ver: DWORD,
    _hwnd: HWND,
    _addr: LPCSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineTranslateDialogW(
    _h_app: HANDLE,
    _dev: DWORD,
    _ver: DWORD,
    _hwnd: HWND,
    _addr: LPCWSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineUncompleteCall(_h_line: HANDLE, _cid: DWORD) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

pub unsafe extern "win64" fn lineUnhold(h_call: HANDLE) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.calls.get_mut(&(h_call as usize)) else {
        return LINEERR_INVALCALLHANDLE;
    };
    c.state = LINECALLSTATE_CONNECTED;
    alloc_req_id()
}

pub unsafe extern "win64" fn lineUnparkA(
    _h_line: HANDLE,
    _addr: DWORD,
    _h_call: *mut HANDLE,
    _dest: LPCSTR,
) -> LONG {
    LINEERR_OPERATIONUNAVAIL
}

// ---------------------------------------------------------------------------
// 5. Phone API (`phoneInitialize*`, `phoneShutdown`, `phoneOpen`, `phoneClose`, ...)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn phoneInitialize(
    lph_phone_app: *mut HANDLE,
    _h_instance: HINSTANCE,
    _lpfn_callback: LPVOID,
    lpsz_app_name: LPCSTR,
    lpdw_num_devs: *mut DWORD,
) -> LONG {
    if lph_phone_app.is_null() || lpdw_num_devs.is_null() {
        return PHONEERR_INVALPOINTER;
    }
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_ansi(lpsz_app_name)
    };
    let h = alloc_handle();
    {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.phone_apps.insert(h, PhoneAppEntry { app_name: name, api_version: TAPI_API_LOW_VERSION });
    }
    ptr::write_unaligned(lph_phone_app, h as HANDLE);
    ptr::write_unaligned(lpdw_num_devs, VIRTUAL_PHONE_COUNT);
    LINEERR_SUCCESS
}

unsafe fn phone_init_ex_common(
    lph_phone_app: *mut HANDLE,
    app_name: String,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    if lph_phone_app.is_null()
        || lpdw_num_devs.is_null()
        || lpdw_api_version.is_null()
        || lp_params.is_null()
    {
        return PHONEERR_INVALPOINTER;
    }
    let req_ver = ptr::read_unaligned(lpdw_api_version);
    if req_ver < TAPI_API_LOW_VERSION {
        return PHONEERR_INCOMPATIBLEAPIVERSION;
    }
    let neg_ver = req_ver.min(TAPI_API_HIGH_VERSION);
    ptr::write_unaligned(lpdw_api_version, neg_ver);
    let h = alloc_handle();
    {
        let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.phone_apps.insert(h, PhoneAppEntry { app_name, api_version: neg_ver });
    }
    ptr::write_unaligned(lph_phone_app, h as HANDLE);
    ptr::write_unaligned(lpdw_num_devs, VIRTUAL_PHONE_COUNT);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneInitializeExA(
    lph_phone_app: *mut HANDLE,
    _h_inst: HINSTANCE,
    _cb: LPVOID,
    lpsz_app_name: LPCSTR,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_ansi(lpsz_app_name)
    };
    phone_init_ex_common(lph_phone_app, name, lpdw_num_devs, lpdw_api_version, lp_params)
}

pub unsafe extern "win64" fn phoneInitializeExW(
    lph_phone_app: *mut HANDLE,
    _h_inst: HINSTANCE,
    _cb: LPVOID,
    lpsz_app_name: LPCWSTR,
    lpdw_num_devs: *mut DWORD,
    lpdw_api_version: *mut DWORD,
    lp_params: *mut LINEINITIALIZEEXPARAMS,
) -> LONG {
    let name = if lpsz_app_name.is_null() {
        String::new()
    } else {
        strings::from_wide(lpsz_app_name)
    };
    phone_init_ex_common(lph_phone_app, name, lpdw_num_devs, lpdw_api_version, lp_params)
}

pub unsafe extern "win64" fn phoneShutdown(h_phone_app: HANDLE) -> LONG {
    let key = h_phone_app as usize;
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.phone_apps.remove(&key) else {
        return PHONEERR_INVALAPPHANDLE;
    };
    let _ = (entry.app_name, entry.api_version);
    st.phones.retain(|_, p| p.app_handle != key);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneNegotiateAPIVersion(
    h_phone_app: HANDLE,
    dw_device_id: DWORD,
    _low: DWORD,
    _high: DWORD,
    _out_ver: *mut DWORD,
    _ext_id: *mut LINEEXTENSIONID,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.phone_apps.contains_key(&(h_phone_app as usize)) {
        return PHONEERR_INVALAPPHANDLE;
    }
    if dw_device_id >= VIRTUAL_PHONE_COUNT {
        return PHONEERR_BADDEVICEID;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneNegotiateExtVersion(
    h_phone_app: HANDLE,
    dw_device_id: DWORD,
    _ver: DWORD,
    _low: DWORD,
    _high: DWORD,
    _out_ext: *mut DWORD,
) -> LONG {
    let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.phone_apps.contains_key(&(h_phone_app as usize)) {
        return PHONEERR_INVALAPPHANDLE;
    }
    if dw_device_id >= VIRTUAL_PHONE_COUNT {
        return PHONEERR_BADDEVICEID;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneOpen(
    h_phone_app: HANDLE,
    dw_device_id: DWORD,
    lph_phone: *mut HANDLE,
    _ver: DWORD,
    _ext: DWORD,
    _cb_inst: DWORD_PTR,
    _priv: DWORD,
) -> LONG {
    if lph_phone.is_null() {
        return PHONEERR_INVALPOINTER;
    }
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.phone_apps.contains_key(&(h_phone_app as usize)) {
        return PHONEERR_INVALAPPHANDLE;
    }
    if dw_device_id >= VIRTUAL_PHONE_COUNT {
        return PHONEERR_BADDEVICEID;
    }
    let h = alloc_handle();
    st.phones.insert(h, PhoneEntry { app_handle: h_phone_app as usize });
    ptr::write_unaligned(lph_phone, h as HANDLE);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneClose(h_phone: HANDLE) -> LONG {
    let mut st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.phones.remove(&(h_phone as usize)).is_none() {
        return PHONEERR_INVALPHONEHANDLE;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn phoneConfigDialogA(_dev: DWORD, _hwnd: HWND, _cls: LPCSTR) -> LONG {
    PHONEERR_OPERATIONUNAVAIL
}
pub unsafe extern "win64" fn phoneDevSpecific(_hp: HANDLE, _p: LPVOID, _sz: DWORD) -> LONG {
    PHONEERR_OPERATIONUNAVAIL
}
pub unsafe extern "win64" fn phoneGetButtonInfoA(_hp: HANDLE, _id: DWORD, _bi: LPVOID) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetData(_hp: HANDLE, _id: DWORD, _d: LPVOID, _sz: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetDevCapsA(
    _app: HANDLE,
    _dev: DWORD,
    _ver: DWORD,
    _ext: DWORD,
    _caps: LPVOID,
) -> LONG {
    PHONEERR_BADDEVICEID
}
pub unsafe extern "win64" fn phoneGetDisplay(_hp: HANDLE, _disp: *mut VARSTRING) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetGain(_hp: HANDLE, _dev: DWORD, _g: *mut DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetHookSwitch(_hp: HANDLE, _devs: *mut DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetIDA(_hp: HANDLE, _id: *mut VARSTRING, _cls: LPCSTR) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetIconA(_dev: DWORD, _cls: LPCSTR, _ico: *mut HANDLE) -> LONG {
    PHONEERR_BADDEVICEID
}
pub unsafe extern "win64" fn phoneGetLamp(_hp: HANDLE, _id: DWORD, _mode: *mut DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetMessage(_app: HANDLE, _msg: LPVOID, _to: DWORD) -> LONG {
    PHONEERR_INVALAPPHANDLE
}
pub unsafe extern "win64" fn phoneGetRing(
    _hp: HANDLE,
    _mode: *mut DWORD,
    _vol: *mut DWORD,
) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetStatusA(_hp: HANDLE, _st: LPVOID) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetStatusMessages(
    _hp: HANDLE,
    _ps: *mut DWORD,
    _bm: *mut DWORD,
    _bs: *mut DWORD,
) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneGetVolume(_hp: HANDLE, _dev: DWORD, _v: *mut DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetButtonInfoA(_hp: HANDLE, _id: DWORD, _bi: LPVOID) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetData(_hp: HANDLE, _id: DWORD, _d: LPVOID, _sz: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetDisplay(
    _hp: HANDLE,
    _row: DWORD,
    _col: DWORD,
    _s: LPCSTR,
    _sz: DWORD,
) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetGain(_hp: HANDLE, _dev: DWORD, _g: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetHookSwitch(_hp: HANDLE, _dev: DWORD, _m: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetLamp(_hp: HANDLE, _id: DWORD, _m: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetRing(_hp: HANDLE, _m: DWORD, _v: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetStatusMessages(
    _hp: HANDLE,
    _ps: DWORD,
    _bm: DWORD,
    _bs: DWORD,
) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}
pub unsafe extern "win64" fn phoneSetVolume(_hp: HANDLE, _dev: DWORD, _v: DWORD) -> LONG {
    PHONEERR_INVALPHONEHANDLE
}

// ---------------------------------------------------------------------------
// 6. Assisted Telephony (`tapiGetLocationInfoA/W`, `tapiRequestMakeCallA/W`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn tapiGetLocationInfoW(
    lpsz_country_code: LPWSTR,
    lpsz_city_code: LPWSTR,
) -> LONG {
    let (cc, area) = {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        let loc = st
            .locations
            .iter()
            .find(|l| l.id == st.current_location_id)
            .unwrap_or(&st.locations[0]);
        (loc.country_code.to_string(), loc.area_code.clone())
    };
    if !lpsz_country_code.is_null() {
        let b = encode_str_bytes(&cc, true);
        let max_b = b.len().min(16);
        write_bytes_at(lpsz_country_code as *mut u8, 0, &b[..max_b]);
        ptr::write_unaligned(lpsz_country_code.add(7), 0);
    }
    if !lpsz_city_code.is_null() {
        let b = encode_str_bytes(&area, true);
        let max_b = b.len().min(16);
        write_bytes_at(lpsz_city_code as *mut u8, 0, &b[..max_b]);
        ptr::write_unaligned(lpsz_city_code.add(7), 0);
    }
    let _ = (TRUE, LINEERR_INVALPARAM, TAPIERR_REQUESTFAILED);
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn tapiGetLocationInfoA(
    lpsz_country_code: LPSTR,
    lpsz_city_code: LPSTR,
) -> LONG {
    let (cc, area) = {
        let st = tapi_state().lock().unwrap_or_else(|e| e.into_inner());
        let loc = st
            .locations
            .iter()
            .find(|l| l.id == st.current_location_id)
            .unwrap_or(&st.locations[0]);
        (loc.country_code.to_string(), loc.area_code.clone())
    };
    if !lpsz_country_code.is_null() {
        let b = encode_str_bytes(&cc, false);
        let n = b.len().min(8);
        write_bytes_at(lpsz_country_code, 0, &b[..n]);
        ptr::write_unaligned(lpsz_country_code.add(n - 1), 0);
    }
    if !lpsz_city_code.is_null() {
        let b = encode_str_bytes(&area, false);
        let n = b.len().min(8);
        write_bytes_at(lpsz_city_code, 0, &b[..n]);
        ptr::write_unaligned(lpsz_city_code.add(n - 1), 0);
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn tapiRequestMakeCallA(
    lpsz_dest_address: LPCSTR,
    _lpsz_app_name: LPCSTR,
    _lpsz_called_party: LPCSTR,
    _lpsz_comment: LPCSTR,
) -> LONG {
    if lpsz_dest_address.is_null() || strings::from_ansi(lpsz_dest_address).trim().is_empty() {
        return TAPIERR_INVALDESTADDRESS;
    }
    LINEERR_SUCCESS
}

pub unsafe extern "win64" fn tapiRequestMakeCallW(
    lpsz_dest_address: LPCWSTR,
    _lpsz_app_name: LPCWSTR,
    _lpsz_called_party: LPCWSTR,
    _lpsz_comment: LPCWSTR,
) -> LONG {
    if lpsz_dest_address.is_null() || strings::from_wide(lpsz_dest_address).trim().is_empty() {
        return TAPIERR_INVALDESTADDRESS;
    }
    LINEERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_tapi32_table() {
        for sym in [
            "lineInitialize",
            "lineInitializeExA",
            "lineInitializeExW",
            "lineShutdown",
            "lineNegotiateAPIVersion",
            "lineGetDevCaps",
            "lineGetDevCapsA",
            "lineGetDevCapsW",
            "lineOpen",
            "lineOpenA",
            "lineOpenW",
            "lineClose",
            "lineMakeCall",
            "lineMakeCallA",
            "lineMakeCallW",
            "lineDrop",
            "lineDeallocateCall",
            "lineTranslateAddress",
            "lineTranslateAddressA",
            "lineTranslateAddressW",
            "lineGetTranslateCaps",
            "lineGetTranslateCapsA",
            "lineGetTranslateCapsW",
            "phoneInitialize",
            "phoneInitializeExA",
            "phoneInitializeExW",
            "phoneShutdown",
            "tapiRequestMakeCall",
            "tapiRequestMakeCallA",
            "tapiRequestMakeCallW",
            "tapiGetLocationInfoA",
            "tapiGetLocationInfoW",
        ] {
            assert!(
                crate::lookup("tapi32.dll", sym).is_some(),
                "missing tapi32.dll!{sym}"
            );
        }
    }

    #[test]
    fn line_lifecycle_caps_call_and_message_queue() {
        unsafe {
            let mut app: HANDLE = ptr::null_mut();
            let mut num_devs: DWORD = 0;
            let mut api_ver: DWORD = 0x0002_0002;
            let mut init_params = LINEINITIALIZEEXPARAMS {
                dwTotalSize: std::mem::size_of::<LINEINITIALIZEEXPARAMS>() as DWORD,
                dwNeededSize: 0,
                dwUsedSize: 0,
                dwOptions: LINEINITIALIZEEXOPTION_USEEVENT,
                hEventOrPort: ptr::null_mut(),
                dwCompletionKey: 0,
            };
            assert_eq!(
                lineInitializeExA(
                    &mut app,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    b"TestDialer\0".as_ptr(),
                    &mut num_devs,
                    &mut api_ver,
                    &mut init_params
                ),
                LINEERR_SUCCESS
            );
            assert!(!app.is_null());
            assert_eq!(num_devs, 1);
            assert!(!init_params.hEventOrPort.is_null());

            let mut neg_ver: DWORD = 0;
            let mut ext_id = LINEEXTENSIONID::default();
            assert_eq!(
                lineNegotiateAPIVersion(app, 0, 0x0001_0004, 0x0003_0000, &mut neg_ver, &mut ext_id),
                LINEERR_SUCCESS
            );
            assert_eq!(neg_ver, TAPI_API_HIGH_VERSION);

            let mut caps_buf = vec![0u8; 512];
            ptr::write_unaligned(caps_buf.as_mut_ptr() as *mut DWORD, caps_buf.len() as DWORD);
            assert_eq!(
                lineGetDevCapsA(app, 0, neg_ver, 0, caps_buf.as_mut_ptr() as *mut LINEDEVCAPS),
                LINEERR_SUCCESS
            );
            let caps = ptr::read_unaligned(caps_buf.as_ptr() as *const LINEDEVCAPS);
            assert!(caps.dwLineNameSize > 0);
            let name = strings::from_ansi(caps_buf.as_ptr().add(caps.dwLineNameOffset as usize));
            assert_eq!(name, "Virtual TAPI Line 0");

            let mut h_line: HANDLE = ptr::null_mut();
            assert_eq!(
                lineOpenA(
                    app,
                    0,
                    &mut h_line,
                    neg_ver,
                    0,
                    0x42,
                    LINECALLPRIVILEGE_OWNER,
                    LINEMEDIAMODE_INTERACTIVEVOICE,
                    ptr::null_mut()
                ),
                LINEERR_SUCCESS
            );

            let mut h_call: HANDLE = ptr::null_mut();
            let req = lineMakeCallA(h_line, &mut h_call, b"+1 (415) 555-0199\0".as_ptr(), 0, ptr::null_mut());
            assert!(req > 0);
            assert!(!h_call.is_null());

            let mut call_st = LINECALLSTATUS {
                dwTotalSize: std::mem::size_of::<LINECALLSTATUS>() as DWORD,
                ..Default::default()
            };
            assert_eq!(lineGetCallStatus(h_call, &mut call_st), LINEERR_SUCCESS);
            assert_eq!(call_st.dwCallState, LINECALLSTATE_DIALING);

            // Cannot deallocate active call before dropping
            assert_eq!(lineDeallocateCall(h_call), LINEERR_INVALCALLSTATE);

            let mut msg = LINEMESSAGE::default();
            assert_eq!(lineGetMessage(app, &mut msg, 0), LINEERR_SUCCESS);
            assert_eq!(msg.dwMessageID, LINE_REPLY);

            assert!(lineDrop(h_call, ptr::null(), 0) > 0);
            assert_eq!(lineDeallocateCall(h_call), LINEERR_SUCCESS);
            assert_eq!(lineClose(h_line), LINEERR_SUCCESS);
            assert_eq!(lineShutdown(app), LINEERR_SUCCESS);
        }
    }

    #[test]
    fn address_translation_caps_country_and_phone_api() {
        unsafe {
            let mut out_buf = vec![0u8; 512];
            ptr::write_unaligned(out_buf.as_mut_ptr() as *mut DWORD, out_buf.len() as DWORD);
            assert_eq!(
                lineTranslateAddressA(
                    ptr::null_mut(),
                    0,
                    TAPI_API_HIGH_VERSION,
                    b"+1 (415) 555-1234\0".as_ptr(),
                    0,
                    0,
                    out_buf.as_mut_ptr() as *mut LINETRANSLATEOUTPUT
                ),
                LINEERR_SUCCESS
            );
            let out = ptr::read_unaligned(out_buf.as_ptr() as *const LINETRANSLATEOUTPUT);
            assert_eq!(out.dwDestCountry, 1);
            assert_ne!(out.dwTranslateResults & LINETRANSLATERESULT_LONGDISTANCE, 0);
            let dial = strings::from_ansi(out_buf.as_ptr().add(out.dwDialableStringOffset as usize));
            assert_eq!(dial, "14155551234");

            // International
            let mut out_w = vec![0u8; 512];
            ptr::write_unaligned(out_w.as_mut_ptr() as *mut DWORD, out_w.len() as DWORD);
            let intl_w = strings::to_wide_z("+44 (20) 7946-0958");
            assert_eq!(
                lineTranslateAddressW(
                    ptr::null_mut(),
                    0,
                    TAPI_API_HIGH_VERSION,
                    intl_w.as_ptr(),
                    0,
                    0,
                    out_w.as_mut_ptr() as *mut LINETRANSLATEOUTPUT
                ),
                LINEERR_SUCCESS
            );
            let out2 = ptr::read_unaligned(out_w.as_ptr() as *const LINETRANSLATEOUTPUT);
            assert_eq!(out2.dwDestCountry, 44);
            let dial_w = strings::from_wide(
                out_w.as_ptr().add(out2.dwDialableStringOffset as usize) as *const u16,
            );
            assert_eq!(dial_w, "011442079460958");

            // TranslateCaps
            let mut tc_buf = vec![0u8; 1024];
            ptr::write_unaligned(tc_buf.as_mut_ptr() as *mut DWORD, tc_buf.len() as DWORD);
            assert_eq!(
                lineGetTranslateCapsA(
                    ptr::null_mut(),
                    TAPI_API_HIGH_VERSION,
                    tc_buf.as_mut_ptr() as *mut LINETRANSLATECAPS
                ),
                LINEERR_SUCCESS
            );
            let tc = ptr::read_unaligned(tc_buf.as_ptr() as *const LINETRANSLATECAPS);
            assert_eq!(tc.dwNumLocations, 1);
            assert_eq!(tc.dwNumCards, 1);

            // Country list
            let mut cl_buf = vec![0u8; 1024];
            ptr::write_unaligned(cl_buf.as_mut_ptr() as *mut DWORD, cl_buf.len() as DWORD);
            assert_eq!(
                lineGetCountryA(1, TAPI_API_HIGH_VERSION, cl_buf.as_mut_ptr() as *mut LINECOUNTRYLIST),
                LINEERR_SUCCESS
            );
            let cl = ptr::read_unaligned(cl_buf.as_ptr() as *const LINECOUNTRYLIST);
            assert_eq!(cl.dwNumCountries, 1);

            // Phone init & shutdown
            let mut p_app: HANDLE = ptr::null_mut();
            let mut p_devs: DWORD = 99;
            assert_eq!(
                phoneInitialize(&mut p_app, ptr::null_mut(), ptr::null_mut(), b"P\0".as_ptr(), &mut p_devs),
                LINEERR_SUCCESS
            );
            assert_eq!(p_devs, 0);
            assert_eq!(phoneShutdown(p_app), LINEERR_SUCCESS);

            // Assisted telephony
            let mut cc = [0u8; 8];
            let mut area = [0u8; 8];
            assert_eq!(tapiGetLocationInfoA(cc.as_mut_ptr(), area.as_mut_ptr()), LINEERR_SUCCESS);
            assert_eq!(strings::from_ansi(cc.as_ptr()), "1");
            assert_eq!(strings::from_ansi(area.as_ptr()), "212");
            assert_eq!(tapiRequestMakeCallA(b"555-1234\0".as_ptr(), ptr::null(), ptr::null(), ptr::null()), LINEERR_SUCCESS);
            assert_eq!(tapiRequestMakeCallA(ptr::null(), ptr::null(), ptr::null(), ptr::null()), TAPIERR_INVALDESTADDRESS);
        }
    }
}
