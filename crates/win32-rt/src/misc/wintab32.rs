// Ported from Wine 11.23 dlls/wintab32/ (LGPL-2.1-or-later)
//
// Wintab 1.1 pen/tablet digitizer API: device/cursor/context info queries
// (`WTInfoA/W`), logical contexts (`WTOpenA/W`, `WTClose`, `WTGetA/W`, `WTSetA/W`,
// `WTEnable`, `WTOverlap`, `WTSave`, `WTRestore`), packet queues (`WTPacketsGet`,
// `WTPacketsPeek`, `WTPacket`, `WTDataGet`, `WTDataPeek`, `WTQueuePacketsEx`,
// `WTQueueSizeGet`, `WTQueueSizeSet`), and manager APIs (`WTMgr*`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::types::{BOOL, DWORD, FALSE, HWND, LPCSTR, LPCWSTR, TRUE, UINT};
use crate::{strings, Export};

type LRESULT = isize;

pub static EXTRA_EXPORTS: &[Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (20, "WTInfoA"),
    (21, "WTOpenA"),
    (22, "WTClose"),
    (23, "WTPacketsGet"),
    (24, "WTPacket"),
    (40, "WTEnable"),
    (41, "WTOverlap"),
    (60, "WTConfig"),
    (61, "WTGetA"),
    (62, "WTSetA"),
    (63, "WTExtGet"),
    (64, "WTExtSet"),
    (65, "WTSave"),
    (66, "WTRestore"),
    (80, "WTPacketsPeek"),
    (81, "WTDataGet"),
    (82, "WTDataPeek"),
    (84, "WTQueueSizeGet"),
    (85, "WTQueueSizeSet"),
    (100, "WTMgrOpen"),
    (101, "WTMgrClose"),
    (120, "WTMgrContextEnum"),
    (121, "WTMgrContextOwner"),
    (122, "WTMgrDefContext"),
    (140, "WTMgrDeviceConfig"),
    (180, "WTMgrExt"),
    (181, "WTMgrCsrEnable"),
    (182, "WTMgrCsrButtonMap"),
    (183, "WTMgrCsrPressureBtnMarks"),
    (184, "WTMgrCsrPressureResponse"),
    (185, "WTMgrCsrExt"),
    (200, "WTQueuePacketsEx"),
    (201, "WTMgrCsrPressureBtnMarksEx"),
    (202, "WTMgrConfigReplaceExA"),
    (203, "WTMgrPacketHookExA"),
    (204, "WTMgrPacketUnhook"),
    (205, "WTMgrPacketHookNext"),
    (206, "WTMgrDefContextEx"),
    (1020, "WTInfoW"),
    (1021, "WTOpenW"),
    (1061, "WTGetW"),
    (1062, "WTSetW"),
    (1202, "WTMgrConfigReplaceExW"),
    (1203, "WTMgrPacketHookExW"),
];

pub type HCTX = usize;
pub type HMGR = usize;
pub type HWTHOOK = usize;
pub type WTPKT = u32;
pub type FIX32 = u32;

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_HANDLE: u32 = 6;

const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

// Wintab messages
pub const WT_DEFBASE: u32 = 0x7FF0;
const WT_CTXOPEN_OFF: u32 = 1;
const WT_CTXCLOSE_OFF: u32 = 2;
const WT_CTXOVERLAP_OFF: u32 = 4;
const WT_CSRCHANGE_OFF: u32 = 7;

// Packet data bits
pub const PK_CONTEXT: WTPKT = 0x0001;
pub const PK_STATUS: WTPKT = 0x0002;
pub const PK_TIME: WTPKT = 0x0004;
pub const PK_CHANGED: WTPKT = 0x0008;
pub const PK_SERIAL_NUMBER: WTPKT = 0x0010;
pub const PK_CURSOR: WTPKT = 0x0020;
pub const PK_BUTTONS: WTPKT = 0x0040;
pub const PK_X: WTPKT = 0x0080;
pub const PK_Y: WTPKT = 0x0100;
pub const PK_Z: WTPKT = 0x0200;
pub const PK_NORMAL_PRESSURE: WTPKT = 0x0400;
pub const PK_TANGENT_PRESSURE: WTPKT = 0x0800;
pub const PK_ORIENTATION: WTPKT = 0x1000;
pub const PK_ROTATION: WTPKT = 0x2000;

const SUPPORTED_PKTDATA: WTPKT = PK_CONTEXT
    | PK_STATUS
    | PK_TIME
    | PK_CHANGED
    | PK_SERIAL_NUMBER
    | PK_CURSOR
    | PK_BUTTONS
    | PK_X
    | PK_Y
    | PK_Z
    | PK_NORMAL_PRESSURE
    | PK_TANGENT_PRESSURE
    | PK_ORIENTATION
    | PK_ROTATION;

// Axis units
const TU_NONE: u32 = 0;
const TU_INCHES: u32 = 1;
const TU_CIRCLE: u32 = 3;

// Hardware capabilities
const HWC_INTEGRATED: u32 = 0x0001;
const HWC_HARDPROX: u32 = 0x0004;
const HWC_PHYSID_CURSORS: u32 = 0x0008;

// Cursor capabilities
const CRC_MULTIMODE: u32 = 0x0001;
const CRC_INVERT: u32 = 0x0004;

// Context options
pub const CXO_SYSTEM: u32 = 0x0001;
pub const CXO_PEN: u32 = 0x0002;
pub const CXO_MESSAGES: u32 = 0x0004;
pub const CXO_CSRMESSAGES: u32 = 0x0008;

// Context status
pub const CXS_DISABLED: u32 = 0x0001;
pub const CXS_OBSCURED: u32 = 0x0002;
pub const CXS_ONTOP: u32 = 0x0004;

// Packet status
pub const TPS_QUEUE_ERR: u32 = 0x0002;

// WTInfo categories & indices
pub const WTI_INTERFACE: u32 = 1;
const IFC_WINTABID: u32 = 1;
const IFC_SPECVERSION: u32 = 2;
const IFC_IMPLVERSION: u32 = 3;
const IFC_NDEVICES: u32 = 4;
const IFC_NCURSORS: u32 = 5;
const IFC_NCONTEXTS: u32 = 6;
const IFC_CTXOPTIONS: u32 = 7;
const IFC_CTXSAVESIZE: u32 = 8;
const IFC_NEXTENSIONS: u32 = 9;
const IFC_NMANAGERS: u32 = 10;

pub const WTI_STATUS: u32 = 2;
const STA_CONTEXTS: u32 = 1;
const STA_SYSCTXS: u32 = 2;
const STA_PKTRATE: u32 = 3;
const STA_PKTDATA: u32 = 4;
const STA_MANAGERS: u32 = 5;
const STA_SYSTEM: u32 = 6;
const STA_BUTTONUSE: u32 = 7;
const STA_SYSBTNUSE: u32 = 8;

pub const WTI_DEFCONTEXT: u32 = 3;
pub const WTI_DEFSYSCTX: u32 = 4;
pub const WTI_DDCTXS: u32 = 400;
pub const WTI_DSCTXS: u32 = 500;

const CTX_NAME: u32 = 1;
const CTX_OPTIONS: u32 = 2;
const CTX_STATUS: u32 = 3;
const CTX_LOCKS: u32 = 4;
const CTX_MSGBASE: u32 = 5;
const CTX_DEVICE: u32 = 6;
const CTX_PKTRATE: u32 = 7;
const CTX_PKTDATA: u32 = 8;
const CTX_PKTMODE: u32 = 9;
const CTX_MOVEMASK: u32 = 10;
const CTX_BTNDNMASK: u32 = 11;
const CTX_BTNUPMASK: u32 = 12;
const CTX_INORGX: u32 = 13;
const CTX_INORGY: u32 = 14;
const CTX_INORGZ: u32 = 15;
const CTX_INEXTX: u32 = 16;
const CTX_INEXTY: u32 = 17;
const CTX_INEXTZ: u32 = 18;
const CTX_OUTORGX: u32 = 19;
const CTX_OUTORGY: u32 = 20;
const CTX_OUTORGZ: u32 = 21;
const CTX_OUTEXTX: u32 = 22;
const CTX_OUTEXTY: u32 = 23;
const CTX_OUTEXTZ: u32 = 24;
const CTX_SENSX: u32 = 25;
const CTX_SENSY: u32 = 26;
const CTX_SENSZ: u32 = 27;
const CTX_SYSMODE: u32 = 28;
const CTX_SYSORGX: u32 = 29;
const CTX_SYSORGY: u32 = 30;
const CTX_SYSEXTX: u32 = 31;
const CTX_SYSEXTY: u32 = 32;
const CTX_SYSSENSX: u32 = 33;
const CTX_SYSSENSY: u32 = 34;

pub const WTI_DEVICES: u32 = 100;
const DVC_NAME: u32 = 1;
const DVC_HARDWARE: u32 = 2;
const DVC_NCSRTYPES: u32 = 3;
const DVC_FIRSTCSR: u32 = 4;
const DVC_PKTRATE: u32 = 5;
const DVC_PKTDATA: u32 = 6;
const DVC_PKTMODE: u32 = 7;
const DVC_CSRDATA: u32 = 8;
const DVC_XMARGIN: u32 = 9;
const DVC_YMARGIN: u32 = 10;
const DVC_ZMARGIN: u32 = 11;
const DVC_X: u32 = 12;
const DVC_Y: u32 = 13;
const DVC_Z: u32 = 14;
const DVC_NPRESSURE: u32 = 15;
const DVC_TPRESSURE: u32 = 16;
const DVC_ORIENTATION: u32 = 17;
const DVC_ROTATION: u32 = 18;
const DVC_PNPID: u32 = 19;

pub const WTI_CURSORS: u32 = 200;
const CSR_NAME: u32 = 1;
const CSR_ACTIVE: u32 = 2;
const CSR_PKTDATA: u32 = 3;
const CSR_BUTTONS: u32 = 4;
const CSR_BUTTONBITS: u32 = 5;
const CSR_BTNNAMES: u32 = 6;
const CSR_BUTTONMAP: u32 = 7;
const CSR_SYSBTNMAP: u32 = 8;
const CSR_NPBUTTON: u32 = 9;
const CSR_NPBTNMARKS: u32 = 10;
const CSR_NPRESPONSE: u32 = 11;
const CSR_TPBUTTON: u32 = 12;
const CSR_TPBTNMARKS: u32 = 13;
const CSR_TPRESPONSE: u32 = 14;
const CSR_PHYSID: u32 = 15;
const CSR_MODE: u32 = 16;
const CSR_MINPKTDATA: u32 = 17;
const CSR_MINBUTTONS: u32 = 18;
const CSR_CAPABILITIES: u32 = 19;
const CSR_TYPE: u32 = 20;

const WTI_EXTENSIONS: u32 = 300;

pub const LCNAMELEN: usize = 40;
const DEFAULT_QUEUE_SIZE: usize = 50;
const MAX_QUEUE_SIZE: usize = 4096;
const SAVE_MAGIC: u64 = 0x5754_5341_5645_3131; // "WTSAVE11"
const SAVE_SIZE: usize = 8 + std::mem::size_of::<LOGCONTEXTW>();

const TABLET_MAX_X: i32 = 32767;
const TABLET_MAX_Y: i32 = 32767;
const TABLET_MAX_Z: i32 = 1023;
const TABLET_MAX_PRESSURE: i32 = 1024;
const NUM_CURSORS: usize = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AXIS {
    pub ax_min: i32,
    pub ax_max: i32,
    pub ax_units: u32,
    pub ax_resolution: FIX32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ORIENTATION {
    pub or_azimuth: i32,
    pub or_altitude: i32,
    pub or_twist: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ROTATION {
    pub ro_pitch: i32,
    pub ro_roll: i32,
    pub ro_yaw: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LOGCONTEXTA {
    pub lc_name: [u8; LCNAMELEN],
    pub lc_options: u32,
    pub lc_status: u32,
    pub lc_locks: u32,
    pub lc_msg_base: u32,
    pub lc_device: u32,
    pub lc_pkt_rate: u32,
    pub lc_pkt_data: WTPKT,
    pub lc_pkt_mode: WTPKT,
    pub lc_move_mask: WTPKT,
    pub lc_btn_dn_mask: DWORD,
    pub lc_btn_up_mask: DWORD,
    pub lc_in_org_x: i32,
    pub lc_in_org_y: i32,
    pub lc_in_org_z: i32,
    pub lc_in_ext_x: i32,
    pub lc_in_ext_y: i32,
    pub lc_in_ext_z: i32,
    pub lc_out_org_x: i32,
    pub lc_out_org_y: i32,
    pub lc_out_org_z: i32,
    pub lc_out_ext_x: i32,
    pub lc_out_ext_y: i32,
    pub lc_out_ext_z: i32,
    pub lc_sens_x: FIX32,
    pub lc_sens_y: FIX32,
    pub lc_sens_z: FIX32,
    pub lc_sys_mode: BOOL,
    pub lc_sys_org_x: i32,
    pub lc_sys_org_y: i32,
    pub lc_sys_ext_x: i32,
    pub lc_sys_ext_y: i32,
    pub lc_sys_sens_x: FIX32,
    pub lc_sys_sens_y: FIX32,
}

impl Default for LOGCONTEXTA {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LOGCONTEXTW {
    pub lc_name: [u16; LCNAMELEN],
    pub lc_options: u32,
    pub lc_status: u32,
    pub lc_locks: u32,
    pub lc_msg_base: u32,
    pub lc_device: u32,
    pub lc_pkt_rate: u32,
    pub lc_pkt_data: WTPKT,
    pub lc_pkt_mode: WTPKT,
    pub lc_move_mask: WTPKT,
    pub lc_btn_dn_mask: DWORD,
    pub lc_btn_up_mask: DWORD,
    pub lc_in_org_x: i32,
    pub lc_in_org_y: i32,
    pub lc_in_org_z: i32,
    pub lc_in_ext_x: i32,
    pub lc_in_ext_y: i32,
    pub lc_in_ext_z: i32,
    pub lc_out_org_x: i32,
    pub lc_out_org_y: i32,
    pub lc_out_org_z: i32,
    pub lc_out_ext_x: i32,
    pub lc_out_ext_y: i32,
    pub lc_out_ext_z: i32,
    pub lc_sens_x: FIX32,
    pub lc_sens_y: FIX32,
    pub lc_sens_z: FIX32,
    pub lc_sys_mode: BOOL,
    pub lc_sys_org_x: i32,
    pub lc_sys_org_y: i32,
    pub lc_sys_ext_x: i32,
    pub lc_sys_ext_y: i32,
    pub lc_sys_sens_x: FIX32,
    pub lc_sys_sens_y: FIX32,
}

impl Default for LOGCONTEXTW {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RawPacket {
    pub pk_context: HCTX,
    pub pk_status: u32,
    pub pk_time: i32,
    pub pk_changed: WTPKT,
    pub pk_serial_number: u32,
    pub pk_cursor: u32,
    pub pk_buttons: DWORD,
    pub pk_x: i32,
    pub pk_y: i32,
    pub pk_z: i32,
    pub pk_normal_pressure: u32,
    pub pk_tangent_pressure: u32,
    pub pk_orientation: ORIENTATION,
    pub pk_rotation: ROTATION,
}

#[derive(Clone)]
struct CursorState {
    name: &'static str,
    active: bool,
    buttons: u8,
    btn_names: &'static [&'static str],
    btn_map: [u8; 32],
    sys_btn_map: [u8; 32],
    np_marks: [u32; 2],
    tp_marks: [u32; 2],
    phys_id: u32,
    capabilities: u32,
    csr_type: u32,
}

struct OpenContext {
    handle: HCTX,
    hwnd_owner: usize,
    context: LOGCONTEXTW,
    enabled: bool,
    active_cursor: i32,
    queue_size: usize,
    queue: Vec<RawPacket>,
}

struct ManagerHandle {
    handle: HMGR,
    _hwnd: usize,
    _msg_base: u32,
}

struct WintabState {
    contexts: Vec<OpenContext>,
    managers: Vec<ManagerHandle>,
    cursors: [CursorState; NUM_CURSORS],
}

impl WintabState {
    fn new() -> Self {
        let mut default_btn_map = [0u8; 32];
        for (i, slot) in default_btn_map.iter_mut().enumerate() {
            *slot = i as u8;
        }
        let mut default_sys_map = [0u8; 32];
        default_sys_map[0] = 0x01; // SBN_LCLICK
        default_sys_map[1] = 0x04; // SBN_RCLICK
        default_sys_map[2] = 0x07; // SBN_MCLICK

        Self {
            contexts: Vec::new(),
            managers: Vec::new(),
            cursors: [
                CursorState {
                    name: "Virtual Puck",
                    active: true,
                    buttons: 3,
                    btn_names: &["Left", "Right", "Middle"],
                    btn_map: default_btn_map,
                    sys_btn_map: default_sys_map,
                    np_marks: [0, 1],
                    tp_marks: [0, 1],
                    phys_id: 1,
                    capabilities: CRC_MULTIMODE,
                    csr_type: 0x0006,
                },
                CursorState {
                    name: "Virtual Stylus",
                    active: true,
                    buttons: 3,
                    btn_names: &["Tip", "Lower Side", "Upper Side"],
                    btn_map: default_btn_map,
                    sys_btn_map: default_sys_map,
                    np_marks: [0, 1],
                    tp_marks: [0, 1],
                    phys_id: 2,
                    capabilities: CRC_MULTIMODE,
                    csr_type: 0x0822,
                },
                CursorState {
                    name: "Virtual Eraser",
                    active: true,
                    buttons: 1,
                    btn_names: &["Eraser"],
                    btn_map: default_btn_map,
                    sys_btn_map: default_sys_map,
                    np_marks: [0, 1],
                    tp_marks: [0, 1],
                    phys_id: 3,
                    capabilities: CRC_MULTIMODE | CRC_INVERT,
                    csr_type: 0x082a,
                },
            ],
        }
    }
}

static NEXT_CTX: AtomicUsize = AtomicUsize::new(0x0c00);
static NEXT_MGR: AtomicUsize = AtomicUsize::new(0x4000);
static STATE: OnceLock<Mutex<WintabState>> = OnceLock::new();

fn state() -> &'static Mutex<WintabState> {
    STATE.get_or_init(|| Mutex::new(WintabState::new()))
}

fn screen_extents() -> (i32, i32) {
    let w = unsafe { crate::user32::misc::GetSystemMetrics(SM_CXSCREEN) };
    let h = unsafe { crate::user32::misc::GetSystemMetrics(SM_CYSCREEN) };
    (if w > 0 { w } else { 1920 }, if h > 0 { h } else { 1080 })
}

fn default_logcontext_w(is_sys: bool) -> LOGCONTEXTW {
    let (sx, sy) = screen_extents();
    let mut lc = LOGCONTEXTW::default();
    let label = if is_sys {
        "Wintab System Context"
    } else {
        "Wintab Digitizer Context"
    };
    for (dst, ch) in lc.lc_name.iter_mut().zip(label.encode_utf16()) {
        *dst = ch;
    }
    lc.lc_options = if is_sys {
        CXO_SYSTEM | CXO_MESSAGES
    } else {
        CXO_MESSAGES
    };
    lc.lc_status = 0;
    lc.lc_locks = 0;
    lc.lc_msg_base = WT_DEFBASE;
    lc.lc_device = 0;
    lc.lc_pkt_rate = 100;
    lc.lc_pkt_data = PK_CONTEXT
        | PK_STATUS
        | PK_TIME
        | PK_CHANGED
        | PK_SERIAL_NUMBER
        | PK_CURSOR
        | PK_BUTTONS
        | PK_X
        | PK_Y
        | PK_NORMAL_PRESSURE;
    lc.lc_pkt_mode = 0;
    lc.lc_move_mask = lc.lc_pkt_data;
    lc.lc_btn_dn_mask = 0xFFFF_FFFF;
    lc.lc_btn_up_mask = 0xFFFF_FFFF;
    lc.lc_in_org_x = 0;
    lc.lc_in_org_y = 0;
    lc.lc_in_org_z = 0;
    lc.lc_in_ext_x = TABLET_MAX_X;
    lc.lc_in_ext_y = TABLET_MAX_Y;
    lc.lc_in_ext_z = TABLET_MAX_Z;
    lc.lc_out_org_x = 0;
    lc.lc_out_org_y = 0;
    lc.lc_out_org_z = 0;
    lc.lc_out_ext_x = if is_sys { sx } else { TABLET_MAX_X };
    lc.lc_out_ext_y = if is_sys { -sy } else { TABLET_MAX_Y };
    lc.lc_out_ext_z = TABLET_MAX_Z;
    lc.lc_sens_x = 1 << 16;
    lc.lc_sens_y = 1 << 16;
    lc.lc_sens_z = 1 << 16;
    lc.lc_sys_mode = FALSE;
    lc.lc_sys_org_x = 0;
    lc.lc_sys_org_y = 0;
    lc.lc_sys_ext_x = sx;
    lc.lc_sys_ext_y = sy;
    lc.lc_sys_sens_x = 1 << 16;
    lc.lc_sys_sens_y = 1 << 16;
    lc
}

fn logcontext_a_to_w(src: &LOGCONTEXTA) -> LOGCONTEXTW {
    let mut dst = LOGCONTEXTW {
        lc_name: [0u16; LCNAMELEN],
        lc_options: src.lc_options,
        lc_status: src.lc_status,
        lc_locks: src.lc_locks,
        lc_msg_base: src.lc_msg_base,
        lc_device: src.lc_device,
        lc_pkt_rate: src.lc_pkt_rate,
        lc_pkt_data: src.lc_pkt_data,
        lc_pkt_mode: src.lc_pkt_mode,
        lc_move_mask: src.lc_move_mask,
        lc_btn_dn_mask: src.lc_btn_dn_mask,
        lc_btn_up_mask: src.lc_btn_up_mask,
        lc_in_org_x: src.lc_in_org_x,
        lc_in_org_y: src.lc_in_org_y,
        lc_in_org_z: src.lc_in_org_z,
        lc_in_ext_x: src.lc_in_ext_x,
        lc_in_ext_y: src.lc_in_ext_y,
        lc_in_ext_z: src.lc_in_ext_z,
        lc_out_org_x: src.lc_out_org_x,
        lc_out_org_y: src.lc_out_org_y,
        lc_out_org_z: src.lc_out_org_z,
        lc_out_ext_x: src.lc_out_ext_x,
        lc_out_ext_y: src.lc_out_ext_y,
        lc_out_ext_z: src.lc_out_ext_z,
        lc_sens_x: src.lc_sens_x,
        lc_sens_y: src.lc_sens_y,
        lc_sens_z: src.lc_sens_z,
        lc_sys_mode: src.lc_sys_mode,
        lc_sys_org_x: src.lc_sys_org_x,
        lc_sys_org_y: src.lc_sys_org_y,
        lc_sys_ext_x: src.lc_sys_ext_x,
        lc_sys_ext_y: src.lc_sys_ext_y,
        lc_sys_sens_x: src.lc_sys_sens_x,
        lc_sys_sens_y: src.lc_sys_sens_y,
    };
    let end = src
        .lc_name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(LCNAMELEN);
    let s = String::from_utf8_lossy(&src.lc_name[..end]);
    for (slot, u) in dst
        .lc_name
        .iter_mut()
        .take(LCNAMELEN - 1)
        .zip(s.encode_utf16())
    {
        *slot = u;
    }
    dst
}

fn logcontext_w_to_a(src: &LOGCONTEXTW) -> LOGCONTEXTA {
    let mut dst = LOGCONTEXTA {
        lc_name: [0u8; LCNAMELEN],
        lc_options: src.lc_options,
        lc_status: src.lc_status,
        lc_locks: src.lc_locks,
        lc_msg_base: src.lc_msg_base,
        lc_device: src.lc_device,
        lc_pkt_rate: src.lc_pkt_rate,
        lc_pkt_data: src.lc_pkt_data,
        lc_pkt_mode: src.lc_pkt_mode,
        lc_move_mask: src.lc_move_mask,
        lc_btn_dn_mask: src.lc_btn_dn_mask,
        lc_btn_up_mask: src.lc_btn_up_mask,
        lc_in_org_x: src.lc_in_org_x,
        lc_in_org_y: src.lc_in_org_y,
        lc_in_org_z: src.lc_in_org_z,
        lc_in_ext_x: src.lc_in_ext_x,
        lc_in_ext_y: src.lc_in_ext_y,
        lc_in_ext_z: src.lc_in_ext_z,
        lc_out_org_x: src.lc_out_org_x,
        lc_out_org_y: src.lc_out_org_y,
        lc_out_org_z: src.lc_out_org_z,
        lc_out_ext_x: src.lc_out_ext_x,
        lc_out_ext_y: src.lc_out_ext_y,
        lc_out_ext_z: src.lc_out_ext_z,
        lc_sens_x: src.lc_sens_x,
        lc_sens_y: src.lc_sens_y,
        lc_sens_z: src.lc_sens_z,
        lc_sys_mode: src.lc_sys_mode,
        lc_sys_org_x: src.lc_sys_org_x,
        lc_sys_org_y: src.lc_sys_org_y,
        lc_sys_ext_x: src.lc_sys_ext_x,
        lc_sys_ext_y: src.lc_sys_ext_y,
        lc_sys_sens_x: src.lc_sys_sens_x,
        lc_sys_sens_y: src.lc_sys_sens_y,
    };
    let end = src
        .lc_name
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(LCNAMELEN);
    let s = String::from_utf16_lossy(&src.lc_name[..end]);
    for (slot, b) in dst.lc_name.iter_mut().take(LCNAMELEN - 1).zip(s.bytes()) {
        *slot = b;
    }
    dst
}

unsafe fn write_val<T: Copy>(out: *mut c_void, val: T) -> u32 {
    let sz = std::mem::size_of::<T>();
    if !out.is_null() {
        std::ptr::write_unaligned(out as *mut T, val);
    }
    sz as u32
}

unsafe fn write_bytes(out: *mut c_void, bytes: &[u8]) -> u32 {
    if !out.is_null() && !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, bytes.len());
    }
    bytes.len() as u32
}

unsafe fn write_str(out: *mut c_void, s: &str, unicode: bool) -> u32 {
    if unicode {
        let wide = strings::to_wide_z(s);
        let bytes = wide.len() * 2;
        if !out.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, out as *mut u8, bytes);
        }
        bytes as u32
    } else {
        let mut buf = Vec::with_capacity(s.len() + 1);
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
        write_bytes(out, &buf)
    }
}

unsafe fn write_multi_str(out: *mut c_void, items: &[&str], unicode: bool) -> u32 {
    if unicode {
        let mut wide = Vec::<u16>::new();
        for item in items {
            wide.extend(item.encode_utf16());
            wide.push(0);
        }
        wide.push(0);
        let bytes = wide.len() * 2;
        if !out.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, out as *mut u8, bytes);
        }
        bytes as u32
    } else {
        let mut buf = Vec::<u8>::new();
        for item in items {
            buf.extend_from_slice(item.as_bytes());
            buf.push(0);
        }
        buf.push(0);
        write_bytes(out, &buf)
    }
}

fn post_tablet_msg(
    hwnd: usize,
    options: u32,
    msg: u32,
    wparam: usize,
    lparam: isize,
    always: bool,
) {
    if hwnd == 0 {
        return;
    }
    if always || (options & CXO_MESSAGES) != 0 {
        unsafe {
            let _ = crate::user32::message::PostMessageA(hwnd as HWND, msg, wparam, lparam);
        }
    }
}

fn packet_byte_size(pkt_data: WTPKT) -> usize {
    let mut sz = 0usize;
    if (pkt_data & PK_CONTEXT) != 0 {
        sz += std::mem::size_of::<HCTX>();
    }
    if (pkt_data & PK_STATUS) != 0 {
        sz += std::mem::size_of::<u32>();
    }
    if (pkt_data & PK_TIME) != 0 {
        sz += std::mem::size_of::<i32>();
    }
    if (pkt_data & PK_CHANGED) != 0 {
        sz += std::mem::size_of::<WTPKT>();
    }
    if (pkt_data & PK_SERIAL_NUMBER) != 0 {
        sz += std::mem::size_of::<u32>();
    }
    if (pkt_data & PK_CURSOR) != 0 {
        sz += std::mem::size_of::<u32>();
    }
    if (pkt_data & PK_BUTTONS) != 0 {
        sz += std::mem::size_of::<DWORD>();
    }
    if (pkt_data & PK_X) != 0 {
        sz += std::mem::size_of::<i32>();
    }
    if (pkt_data & PK_Y) != 0 {
        sz += std::mem::size_of::<i32>();
    }
    if (pkt_data & PK_Z) != 0 {
        sz += std::mem::size_of::<i32>();
    }
    if (pkt_data & PK_NORMAL_PRESSURE) != 0 {
        sz += std::mem::size_of::<u32>();
    }
    if (pkt_data & PK_TANGENT_PRESSURE) != 0 {
        sz += std::mem::size_of::<u32>();
    }
    if (pkt_data & PK_ORIENTATION) != 0 {
        sz += std::mem::size_of::<ORIENTATION>();
    }
    if (pkt_data & PK_ROTATION) != 0 {
        sz += std::mem::size_of::<ROTATION>();
    }
    sz
}

unsafe fn copy_packet_data(pkt_data: WTPKT, mut dst: *mut u8, pkt: &RawPacket) -> *mut u8 {
    macro_rules! emit {
        ($bit:expr, $val:expr) => {
            if (pkt_data & $bit) != 0 {
                let v = $val;
                std::ptr::write_unaligned(dst as *mut _, v);
                dst = dst.add(std::mem::size_of_val(&v));
            }
        };
    }
    emit!(PK_CONTEXT, pkt.pk_context);
    emit!(PK_STATUS, pkt.pk_status);
    emit!(PK_TIME, pkt.pk_time);
    emit!(PK_CHANGED, pkt.pk_changed);
    emit!(PK_SERIAL_NUMBER, pkt.pk_serial_number);
    emit!(PK_CURSOR, pkt.pk_cursor);
    emit!(PK_BUTTONS, pkt.pk_buttons);
    emit!(PK_X, pkt.pk_x);
    emit!(PK_Y, pkt.pk_y);
    emit!(PK_Z, pkt.pk_z);
    emit!(PK_NORMAL_PRESSURE, pkt.pk_normal_pressure);
    emit!(PK_TANGENT_PRESSURE, pkt.pk_tangent_pressure);
    emit!(PK_ORIENTATION, pkt.pk_orientation);
    emit!(PK_ROTATION, pkt.pk_rotation);
    dst
}

fn scale_for_context(val: i32, in_org: i32, in_ext: i32, out_org: i32, out_ext: i32) -> i32 {
    if in_ext == 0 {
        return out_org;
    }
    let in_ext_abs = (in_ext as i64).abs();
    let out_ext_abs = (out_ext as i64).abs();
    let same_sign = (in_ext > 0 && out_ext > 0) || (in_ext < 0 && out_ext < 0);
    let num = if same_sign {
        (val as i64) - (in_org as i64)
    } else {
        in_ext_abs - ((val as i64) - (in_org as i64))
    };
    let scaled = (num * out_ext_abs) / in_ext_abs + (out_org as i64);
    scaled.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Inject a raw tablet packet into the top-most enabled context owning `hwnd`.
/// Used by host input bridges and unit tests.
pub fn inject_packet(hwnd: HWND, mut pkt: RawPacket) -> Option<HCTX> {
    let hwnd_val = hwnd as usize;
    let mut post_info: Option<(usize, u32, u32, usize, isize)> = None;
    let mut csr_info: Option<(usize, u32, u32, usize, isize)> = None;
    let matched_ctx = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut found = None;
        for ctx in &mut st.contexts {
            if ctx.hwnd_owner != hwnd_val || !ctx.enabled {
                continue;
            }
            pkt.pk_context = ctx.handle;
            pkt.pk_changed &= ctx.context.lc_pkt_data;
            pkt.pk_x = scale_for_context(
                pkt.pk_x,
                ctx.context.lc_in_org_x,
                ctx.context.lc_in_ext_x,
                ctx.context.lc_out_org_x,
                ctx.context.lc_out_ext_x,
            );
            pkt.pk_y = scale_for_context(
                pkt.pk_y,
                ctx.context.lc_in_org_y,
                ctx.context.lc_in_ext_y,
                ctx.context.lc_out_org_y,
                ctx.context.lc_out_ext_y,
            );
            if ctx.context.lc_out_ext_y > 0 {
                pkt.pk_y = ctx.context.lc_out_ext_y.saturating_sub(pkt.pk_y);
            } else if ctx.context.lc_out_ext_y < 0 {
                pkt.pk_y = ctx.context.lc_out_ext_y.saturating_add(pkt.pk_y).abs();
            }

            if ctx.queue.len() >= ctx.queue_size {
                if let Some(last) = ctx.queue.last_mut() {
                    last.pk_status |= TPS_QUEUE_ERR;
                }
            } else {
                ctx.queue.push(pkt);
                if ctx.active_cursor != pkt.pk_cursor as i32 {
                    ctx.active_cursor = pkt.pk_cursor as i32;
                    if (ctx.context.lc_options & CXO_CSRMESSAGES) != 0 {
                        csr_info = Some((
                            ctx.hwnd_owner,
                            ctx.context.lc_options,
                            ctx.context.lc_msg_base + WT_CSRCHANGE_OFF,
                            pkt.pk_serial_number as usize,
                            ctx.handle as isize,
                        ));
                    }
                }
            }
            if (ctx.context.lc_options & CXO_MESSAGES) != 0 {
                post_info = Some((
                    ctx.hwnd_owner,
                    ctx.context.lc_options,
                    ctx.context.lc_msg_base,
                    pkt.pk_serial_number as usize,
                    ctx.handle as isize,
                ));
            }
            found = Some(ctx.handle);
            break;
        }
        found
    };
    if let Some((h, opts, msg, wp, lp)) = csr_info {
        post_tablet_msg(h, opts, msg, wp, lp, false);
    }
    if let Some((h, opts, msg, wp, lp)) = post_info {
        post_tablet_msg(h, opts, msg, wp, lp, false);
    }
    matched_ctx
}

unsafe fn wt_info_impl(category: UINT, index: UINT, output: *mut c_void, unicode: bool) -> UINT {
    if category == 0 && index == 0 {
        // Wintab spec: (0, 0, NULL) returns maximum required buffer size across categories.
        return 4096;
    }

    match category {
        WTI_INTERFACE => match index {
            0 => {
                // Full interface info is variable-sized because IFC_WINTABID is a string;
                // return size of fixed fields if queried with index 0.
                let sz = 64u32;
                if !output.is_null() {
                    std::ptr::write_bytes(output as *mut u8, 0, sz as usize);
                }
                sz
            }
            IFC_WINTABID => write_str(output, "Apple Silicon Wintab32", unicode),
            IFC_SPECVERSION => write_val::<u16>(output, 0x0101),
            IFC_IMPLVERSION => write_val::<u16>(output, 0x0101),
            IFC_NDEVICES => write_val::<u32>(output, 1),
            IFC_NCURSORS => write_val::<u32>(output, NUM_CURSORS as u32),
            IFC_NCONTEXTS => write_val::<u32>(output, 32),
            IFC_CTXOPTIONS => {
                write_val::<u32>(output, CXO_SYSTEM | CXO_PEN | CXO_MESSAGES | CXO_CSRMESSAGES)
            }
            IFC_CTXSAVESIZE => write_val::<u32>(output, SAVE_SIZE as u32),
            IFC_NEXTENSIONS => write_val::<u32>(output, 0),
            IFC_NMANAGERS => write_val::<u32>(output, 1),
            _ => 0,
        },
        WTI_STATUS => {
            let (n_ctx, n_sys, pkt_union, n_mgr) = {
                let st = state().lock().unwrap_or_else(|e| e.into_inner());
                let mut sys = 0u32;
                let mut mask = 0u32;
                for c in &st.contexts {
                    if (c.context.lc_options & CXO_SYSTEM) != 0 {
                        sys += 1;
                    }
                    mask |= c.context.lc_pkt_data;
                }
                (st.contexts.len() as u32, sys, mask, st.managers.len() as u32)
            };
            match index {
                STA_CONTEXTS => write_val::<u32>(output, n_ctx),
                STA_SYSCTXS => write_val::<u32>(output, n_sys),
                STA_PKTRATE => write_val::<u32>(output, 100),
                STA_PKTDATA => write_val::<WTPKT>(output, pkt_union),
                STA_MANAGERS => write_val::<u32>(output, n_mgr),
                STA_SYSTEM => write_val::<BOOL>(output, TRUE),
                STA_BUTTONUSE => write_val::<DWORD>(output, 0),
                STA_SYSBTNUSE => write_val::<DWORD>(output, 0),
                _ => 0,
            }
        }
        WTI_DEFCONTEXT | WTI_DEFSYSCTX | WTI_DDCTXS | WTI_DSCTXS => {
            let is_sys = category == WTI_DEFSYSCTX || category == WTI_DSCTXS;
            let lc = default_logcontext_w(is_sys);
            match index {
                0 => {
                    if unicode {
                        write_val::<LOGCONTEXTW>(output, lc)
                    } else {
                        write_val::<LOGCONTEXTA>(output, logcontext_w_to_a(&lc))
                    }
                }
                CTX_NAME => {
                    let end = lc
                        .lc_name
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(LCNAMELEN);
                    let name = String::from_utf16_lossy(&lc.lc_name[..end]);
                    write_str(output, &name, unicode)
                }
                CTX_OPTIONS => write_val::<u32>(output, lc.lc_options),
                CTX_STATUS => write_val::<u32>(output, lc.lc_status),
                CTX_LOCKS => write_val::<u32>(output, lc.lc_locks),
                CTX_MSGBASE => write_val::<u32>(output, lc.lc_msg_base),
                CTX_DEVICE => write_val::<u32>(output, lc.lc_device),
                CTX_PKTRATE => write_val::<u32>(output, lc.lc_pkt_rate),
                CTX_PKTDATA => write_val::<WTPKT>(output, lc.lc_pkt_data),
                CTX_PKTMODE => write_val::<WTPKT>(output, lc.lc_pkt_mode),
                CTX_MOVEMASK => write_val::<WTPKT>(output, lc.lc_move_mask),
                CTX_BTNDNMASK => write_val::<DWORD>(output, lc.lc_btn_dn_mask),
                CTX_BTNUPMASK => write_val::<DWORD>(output, lc.lc_btn_up_mask),
                CTX_INORGX => write_val::<i32>(output, lc.lc_in_org_x),
                CTX_INORGY => write_val::<i32>(output, lc.lc_in_org_y),
                CTX_INORGZ => write_val::<i32>(output, lc.lc_in_org_z),
                CTX_INEXTX => write_val::<i32>(output, lc.lc_in_ext_x),
                CTX_INEXTY => write_val::<i32>(output, lc.lc_in_ext_y),
                CTX_INEXTZ => write_val::<i32>(output, lc.lc_in_ext_z),
                CTX_OUTORGX => write_val::<i32>(output, lc.lc_out_org_x),
                CTX_OUTORGY => write_val::<i32>(output, lc.lc_out_org_y),
                CTX_OUTORGZ => write_val::<i32>(output, lc.lc_out_org_z),
                CTX_OUTEXTX => write_val::<i32>(output, lc.lc_out_ext_x),
                CTX_OUTEXTY => write_val::<i32>(output, lc.lc_out_ext_y),
                CTX_OUTEXTZ => write_val::<i32>(output, lc.lc_out_ext_z),
                CTX_SENSX => write_val::<FIX32>(output, lc.lc_sens_x),
                CTX_SENSY => write_val::<FIX32>(output, lc.lc_sens_y),
                CTX_SENSZ => write_val::<FIX32>(output, lc.lc_sens_z),
                CTX_SYSMODE => write_val::<BOOL>(output, lc.lc_sys_mode),
                CTX_SYSORGX => write_val::<i32>(output, lc.lc_sys_org_x),
                CTX_SYSORGY => write_val::<i32>(output, lc.lc_sys_org_y),
                CTX_SYSEXTX => write_val::<i32>(output, lc.lc_sys_ext_x),
                CTX_SYSEXTY => write_val::<i32>(output, lc.lc_sys_ext_y),
                CTX_SYSSENSX => write_val::<FIX32>(output, lc.lc_sys_sens_x),
                CTX_SYSSENSY => write_val::<FIX32>(output, lc.lc_sys_sens_y),
                _ => 0,
            }
        }
        WTI_DEVICES => match index {
            DVC_NAME => write_str(output, "Virtual Pen Tablet", unicode),
            DVC_HARDWARE => {
                write_val::<u32>(output, HWC_INTEGRATED | HWC_HARDPROX | HWC_PHYSID_CURSORS)
            }
            DVC_NCSRTYPES => write_val::<u32>(output, NUM_CURSORS as u32),
            DVC_FIRSTCSR => write_val::<u32>(output, 0),
            DVC_PKTRATE => write_val::<u32>(output, 100),
            DVC_PKTDATA => write_val::<WTPKT>(output, SUPPORTED_PKTDATA),
            DVC_PKTMODE => write_val::<WTPKT>(output, 0),
            DVC_CSRDATA => write_val::<WTPKT>(output, SUPPORTED_PKTDATA),
            DVC_XMARGIN | DVC_YMARGIN | DVC_ZMARGIN => write_val::<i32>(output, 0),
            DVC_X => write_val::<AXIS>(
                output,
                AXIS {
                    ax_min: 0,
                    ax_max: TABLET_MAX_X,
                    ax_units: TU_INCHES,
                    ax_resolution: 2540 << 16,
                },
            ),
            DVC_Y => write_val::<AXIS>(
                output,
                AXIS {
                    ax_min: 0,
                    ax_max: TABLET_MAX_Y,
                    ax_units: TU_INCHES,
                    ax_resolution: 2540 << 16,
                },
            ),
            DVC_Z => write_val::<AXIS>(
                output,
                AXIS {
                    ax_min: 0,
                    ax_max: TABLET_MAX_Z,
                    ax_units: TU_NONE,
                    ax_resolution: 1 << 16,
                },
            ),
            DVC_NPRESSURE | DVC_TPRESSURE => write_val::<AXIS>(
                output,
                AXIS {
                    ax_min: 0,
                    ax_max: TABLET_MAX_PRESSURE,
                    ax_units: TU_NONE,
                    ax_resolution: 0,
                },
            ),
            DVC_ORIENTATION => {
                let axes = [
                    AXIS {
                        ax_min: 0,
                        ax_max: 3600,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                    AXIS {
                        ax_min: -900,
                        ax_max: 900,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                    AXIS {
                        ax_min: 0,
                        ax_max: 3600,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                ];
                write_val::<[AXIS; 3]>(output, axes)
            }
            DVC_ROTATION => {
                let axes = [
                    AXIS {
                        ax_min: -900,
                        ax_max: 900,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                    AXIS {
                        ax_min: -900,
                        ax_max: 900,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                    AXIS {
                        ax_min: 0,
                        ax_max: 3600,
                        ax_units: TU_CIRCLE,
                        ax_resolution: 3600 << 16,
                    },
                ];
                write_val::<[AXIS; 3]>(output, axes)
            }
            DVC_PNPID => write_str(output, "HID\\VID_056A&PID_0000", unicode),
            _ => 0,
        },
        c if (WTI_CURSORS..WTI_CURSORS + NUM_CURSORS as u32).contains(&c) => {
            let csr_idx = (c - WTI_CURSORS) as usize;
            let csr = {
                let st = state().lock().unwrap_or_else(|e| e.into_inner());
                st.cursors[csr_idx].clone()
            };
            match index {
                CSR_NAME => write_str(output, csr.name, unicode),
                CSR_ACTIVE => write_val::<BOOL>(output, if csr.active { TRUE } else { FALSE }),
                CSR_PKTDATA => write_val::<WTPKT>(output, SUPPORTED_PKTDATA),
                CSR_BUTTONS => write_val::<u8>(output, csr.buttons),
                CSR_BUTTONBITS => write_val::<u8>(output, csr.buttons),
                CSR_BTNNAMES => write_multi_str(output, csr.btn_names, unicode),
                CSR_BUTTONMAP => write_bytes(output, &csr.btn_map),
                CSR_SYSBTNMAP => write_bytes(output, &csr.sys_btn_map),
                CSR_NPBUTTON | CSR_TPBUTTON => write_val::<u8>(output, 0),
                CSR_NPBTNMARKS => write_val::<[u32; 2]>(output, csr.np_marks),
                CSR_TPBTNMARKS => write_val::<[u32; 2]>(output, csr.tp_marks),
                CSR_NPRESPONSE | CSR_TPRESPONSE => {
                    let count = (TABLET_MAX_PRESSURE + 1) as usize;
                    let bytes = count * std::mem::size_of::<u32>();
                    if !output.is_null() {
                        for i in 0..count {
                            std::ptr::write_unaligned((output as *mut u32).add(i), i as u32);
                        }
                    }
                    bytes as u32
                }
                CSR_PHYSID => write_val::<u32>(output, csr.phys_id),
                CSR_MODE => write_val::<u32>(output, 0),
                CSR_MINPKTDATA => write_val::<WTPKT>(output, 0),
                CSR_MINBUTTONS => write_val::<u32>(output, 0),
                CSR_CAPABILITIES => write_val::<u32>(output, csr.capabilities),
                CSR_TYPE => write_val::<u32>(output, csr.csr_type),
                _ => 0,
            }
        }
        c if c >= WTI_EXTENSIONS && c < WTI_EXTENSIONS + 100 => 0,
        _ => 0,
    }
}

pub unsafe extern "win64" fn WTInfoA(w_category: UINT, n_index: UINT, lp_output: *mut c_void) -> UINT {
    wt_info_impl(w_category, n_index, lp_output, false)
}

pub unsafe extern "win64" fn WTInfoW(w_category: UINT, n_index: UINT, lp_output: *mut c_void) -> UINT {
    wt_info_impl(w_category, n_index, lp_output, true)
}

pub unsafe extern "win64" fn WTOpenW(
    hwnd: HWND,
    lp_log_ctx: *const LOGCONTEXTW,
    f_enable: BOOL,
) -> HCTX {
    if lp_log_ctx.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut ctx_val = std::ptr::read_unaligned(lp_log_ctx);
    let enabled = f_enable != FALSE;
    ctx_val.lc_status = if enabled { CXS_ONTOP } else { CXS_DISABLED };
    let msg_base = ctx_val.lc_msg_base;
    let options = ctx_val.lc_options;
    let status = ctx_val.lc_status;
    let handle = NEXT_CTX.fetch_add(1, Ordering::Relaxed);

    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if enabled {
            for existing in &mut st.contexts {
                if existing.enabled && existing.context.lc_status == CXS_ONTOP {
                    existing.context.lc_status = CXS_OBSCURED;
                }
            }
        }
        st.contexts.insert(
            0,
            OpenContext {
                handle,
                hwnd_owner: hwnd as usize,
                context: ctx_val,
                enabled,
                active_cursor: -1,
                queue_size: DEFAULT_QUEUE_SIZE,
                queue: Vec::with_capacity(DEFAULT_QUEUE_SIZE),
            },
        );
    }

    post_tablet_msg(
        hwnd as usize,
        options,
        msg_base + WT_CTXOPEN_OFF,
        handle,
        status as isize,
        true,
    );
    post_tablet_msg(
        hwnd as usize,
        options,
        msg_base + WT_CTXOVERLAP_OFF,
        handle,
        status as isize,
        true,
    );
    handle
}

pub unsafe extern "win64" fn WTOpenA(
    hwnd: HWND,
    lp_log_ctx: *const LOGCONTEXTA,
    f_enable: BOOL,
) -> HCTX {
    if lp_log_ctx.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let src = std::ptr::read_unaligned(lp_log_ctx);
    let wide = logcontext_a_to_w(&src);
    WTOpenW(hwnd, &wide, f_enable)
}

pub unsafe extern "win64" fn WTClose(h_ctx: HCTX) -> BOOL {
    let removed = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.contexts.iter().position(|c| c.handle == h_ctx) {
            Some(st.contexts.remove(pos))
        } else {
            None
        }
    };
    if let Some(ctx) = removed {
        post_tablet_msg(
            ctx.hwnd_owner,
            ctx.context.lc_options,
            ctx.context.lc_msg_base + WT_CTXCLOSE_OFF,
            ctx.handle,
            ctx.context.lc_status as isize,
            true,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn WTPacketsGet(
    h_ctx: HCTX,
    c_max_pkts: i32,
    lp_pkts: *mut c_void,
) -> i32 {
    if h_ctx == 0 || c_max_pkts <= 0 {
        return 0;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return 0;
    };
    let pkt_sz = packet_byte_size(ctx.context.lc_pkt_data);
    if !lp_pkts.is_null() && pkt_sz > 0 {
        let Some(blank_bytes) = pkt_sz.checked_mul(c_max_pkts as usize) else {
            return 0;
        };
        std::ptr::write_bytes(lp_pkts as *mut u8, 0, blank_bytes);
    }
    if ctx.queue.is_empty() {
        return 0;
    }
    let limit = ctx.queue.len().min(c_max_pkts as usize);
    if !lp_pkts.is_null() {
        let mut dst = lp_pkts as *mut u8;
        for pkt in ctx.queue.iter().take(limit) {
            dst = copy_packet_data(ctx.context.lc_pkt_data, dst, pkt);
        }
    }
    ctx.queue.drain(0..limit);
    limit as i32
}

pub unsafe extern "win64" fn WTPacketsPeek(
    h_ctx: HCTX,
    c_max_pkts: i32,
    lp_pkts: *mut c_void,
) -> i32 {
    if h_ctx == 0 || lp_pkts.is_null() || c_max_pkts <= 0 {
        return 0;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
        return 0;
    };
    let limit = ctx.queue.len().min(c_max_pkts as usize);
    let mut dst = lp_pkts as *mut u8;
    for pkt in ctx.queue.iter().take(limit) {
        dst = copy_packet_data(ctx.context.lc_pkt_data, dst, pkt);
    }
    limit as i32
}

pub unsafe extern "win64" fn WTPacket(
    h_ctx: HCTX,
    w_serial: UINT,
    lp_pkt: *mut c_void,
) -> BOOL {
    if h_ctx == 0 {
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    let Some(idx) = ctx.queue.iter().position(|p| p.pk_serial_number == w_serial) else {
        return FALSE;
    };
    if !lp_pkt.is_null() {
        copy_packet_data(ctx.context.lc_pkt_data, lp_pkt as *mut u8, &ctx.queue[idx]);
    }
    ctx.queue.drain(0..=idx);
    (idx + 1) as BOOL
}

pub unsafe extern "win64" fn WTDataGet(
    h_ctx: HCTX,
    w_begin: UINT,
    w_end: UINT,
    c_max_pkts: i32,
    lp_pkts: *mut c_void,
    lp_npkts: *mut i32,
) -> i32 {
    if h_ctx == 0 {
        return 0;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return 0;
    };
    if ctx.queue.is_empty() {
        if !lp_npkts.is_null() {
            std::ptr::write_unaligned(lp_npkts, 0);
        }
        return 0;
    }
    let Some(bgn) = ctx.queue.iter().position(|p| p.pk_serial_number == w_begin) else {
        if !lp_npkts.is_null() {
            std::ptr::write_unaligned(lp_npkts, 0);
        }
        return 0;
    };
    let Some(end_rel) = ctx.queue[bgn..]
        .iter()
        .position(|p| p.pk_serial_number == w_end)
    else {
        if !lp_npkts.is_null() {
            std::ptr::write_unaligned(lp_npkts, 0);
        }
        return 0;
    };
    let end = bgn + end_rel;
    let total = end - bgn + 1;
    let to_copy = if c_max_pkts > 0 && !lp_pkts.is_null() {
        total.min(c_max_pkts as usize)
    } else {
        0
    };
    if to_copy > 0 {
        let mut dst = lp_pkts as *mut u8;
        for pkt in &ctx.queue[bgn..bgn + to_copy] {
            dst = copy_packet_data(ctx.context.lc_pkt_data, dst, pkt);
        }
    }
    ctx.queue.drain(bgn..=end);
    if !lp_npkts.is_null() {
        std::ptr::write_unaligned(lp_npkts, total as i32);
    }
    to_copy as i32
}

pub unsafe extern "win64" fn WTDataPeek(
    h_ctx: HCTX,
    w_begin: UINT,
    w_end: UINT,
    c_max_pkts: i32,
    lp_pkts: *mut c_void,
    lp_npkts: *mut i32,
) -> i32 {
    if h_ctx == 0 || lp_pkts.is_null() {
        return 0;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
        return 0;
    };
    let Some(bgn) = ctx.queue.iter().position(|p| p.pk_serial_number == w_begin) else {
        if !lp_npkts.is_null() {
            std::ptr::write_unaligned(lp_npkts, 0);
        }
        return 0;
    };
    let Some(end_rel) = ctx.queue[bgn..]
        .iter()
        .position(|p| p.pk_serial_number == w_end)
    else {
        if !lp_npkts.is_null() {
            std::ptr::write_unaligned(lp_npkts, 0);
        }
        return 0;
    };
    let end = bgn + end_rel;
    let total = end - bgn + 1;
    let to_copy = if c_max_pkts > 0 {
        total.min(c_max_pkts as usize)
    } else {
        0
    };
    if to_copy > 0 {
        let mut dst = lp_pkts as *mut u8;
        for pkt in &ctx.queue[bgn..bgn + to_copy] {
            dst = copy_packet_data(ctx.context.lc_pkt_data, dst, pkt);
        }
    }
    if !lp_npkts.is_null() {
        std::ptr::write_unaligned(lp_npkts, total as i32);
    }
    to_copy as i32
}

pub unsafe extern "win64" fn WTQueuePacketsEx(
    h_ctx: HCTX,
    lp_old: *mut UINT,
    lp_new: *mut UINT,
) -> BOOL {
    if h_ctx == 0 {
        return FALSE;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    let (Some(first), Some(last)) = (ctx.queue.first(), ctx.queue.last()) else {
        return FALSE;
    };
    if !lp_old.is_null() {
        std::ptr::write_unaligned(lp_old, first.pk_serial_number);
    }
    if !lp_new.is_null() {
        std::ptr::write_unaligned(lp_new, last.pk_serial_number);
    }
    TRUE
}

pub unsafe extern "win64" fn WTQueueSizeGet(h_ctx: HCTX) -> i32 {
    if h_ctx == 0 {
        return 0;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.contexts
        .iter()
        .find(|c| c.handle == h_ctx)
        .map_or(0, |c| c.queue_size as i32)
}

pub unsafe extern "win64" fn WTQueueSizeSet(h_ctx: HCTX, n_pkts: i32) -> BOOL {
    if h_ctx == 0 || n_pkts <= 0 {
        return FALSE;
    }
    let cap = (n_pkts as usize).min(MAX_QUEUE_SIZE);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    ctx.queue_size = cap;
    if ctx.queue.len() > cap {
        let excess = ctx.queue.len() - cap;
        ctx.queue.drain(0..excess);
    }
    TRUE
}

pub unsafe extern "win64" fn WTEnable(h_ctx: HCTX, f_enable: BOOL) -> BOOL {
    if h_ctx == 0 {
        return FALSE;
    }
    let mut post_info: Option<(usize, u32, u32, usize, isize)> = None;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = st.contexts.iter().position(|c| c.handle == h_ctx) else {
            return FALSE;
        };
        let want = f_enable != FALSE;
        if want && !st.contexts[pos].enabled {
            for (i, c) in st.contexts.iter_mut().enumerate() {
                if i != pos && c.enabled && c.context.lc_status == CXS_ONTOP {
                    c.context.lc_status = CXS_OBSCURED;
                }
            }
            let ctx = &mut st.contexts[pos];
            ctx.enabled = true;
            ctx.context.lc_status = CXS_ONTOP;
            post_info = Some((
                ctx.hwnd_owner,
                ctx.context.lc_options,
                ctx.context.lc_msg_base + WT_CTXOVERLAP_OFF,
                ctx.handle,
                ctx.context.lc_status as isize,
            ));
        } else if !want && st.contexts[pos].enabled {
            let ctx = &mut st.contexts[pos];
            ctx.enabled = false;
            ctx.context.lc_status = CXS_DISABLED;
            ctx.queue.clear();
            post_info = Some((
                ctx.hwnd_owner,
                ctx.context.lc_options,
                ctx.context.lc_msg_base + WT_CTXOVERLAP_OFF,
                ctx.handle,
                ctx.context.lc_status as isize,
            ));
        }
    }
    if let Some((hwnd, opts, msg, wp, lp)) = post_info {
        post_tablet_msg(hwnd, opts, msg, wp, lp, true);
    }
    TRUE
}

pub unsafe extern "win64" fn WTOverlap(h_ctx: HCTX, f_to_top: BOOL) -> BOOL {
    if h_ctx == 0 {
        return FALSE;
    }
    let post_info: Option<(usize, u32, u32, usize, isize)>;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = st.contexts.iter().position(|c| c.handle == h_ctx) else {
            return FALSE;
        };
        if f_to_top != FALSE {
            let mut ctx = st.contexts.remove(pos);
            for other in &mut st.contexts {
                if other.enabled && other.context.lc_status == CXS_ONTOP {
                    other.context.lc_status = CXS_OBSCURED;
                }
            }
            if ctx.enabled {
                ctx.context.lc_status = CXS_ONTOP;
            }
            post_info = Some((
                ctx.hwnd_owner,
                ctx.context.lc_options,
                ctx.context.lc_msg_base + WT_CTXOVERLAP_OFF,
                ctx.handle,
                ctx.context.lc_status as isize,
            ));
            st.contexts.insert(0, ctx);
        } else {
            let mut ctx = st.contexts.remove(pos);
            if ctx.enabled {
                ctx.context.lc_status = CXS_OBSCURED;
            }
            post_info = Some((
                ctx.hwnd_owner,
                ctx.context.lc_options,
                ctx.context.lc_msg_base + WT_CTXOVERLAP_OFF,
                ctx.handle,
                ctx.context.lc_status as isize,
            ));
            st.contexts.push(ctx);
            if let Some(first) = st.contexts.iter_mut().find(|c| c.enabled) {
                first.context.lc_status = CXS_ONTOP;
            }
        }
    }
    if let Some((hwnd, opts, msg, wp, lp)) = post_info {
        post_tablet_msg(hwnd, opts, msg, wp, lp, true);
    }
    TRUE
}

pub unsafe extern "win64" fn WTConfig(_h_ctx: HCTX, _hwnd: HWND) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTGetA(h_ctx: HCTX, lp_log_ctx: *mut LOGCONTEXTA) -> BOOL {
    if h_ctx == 0 || lp_log_ctx.is_null() {
        return FALSE;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    std::ptr::write_unaligned(lp_log_ctx, logcontext_w_to_a(&ctx.context));
    TRUE
}

pub unsafe extern "win64" fn WTGetW(h_ctx: HCTX, lp_log_ctx: *mut LOGCONTEXTW) -> BOOL {
    if h_ctx == 0 || lp_log_ctx.is_null() {
        return FALSE;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    std::ptr::write_unaligned(lp_log_ctx, ctx.context);
    TRUE
}

pub unsafe extern "win64" fn WTSetA(h_ctx: HCTX, lp_log_ctx: *const LOGCONTEXTA) -> BOOL {
    if h_ctx == 0 || lp_log_ctx.is_null() {
        return FALSE;
    }
    let src = std::ptr::read_unaligned(lp_log_ctx);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    ctx.context = logcontext_a_to_w(&src);
    TRUE
}

pub unsafe extern "win64" fn WTSetW(h_ctx: HCTX, lp_log_ctx: *const LOGCONTEXTW) -> BOOL {
    if h_ctx == 0 || lp_log_ctx.is_null() {
        return FALSE;
    }
    let src = std::ptr::read_unaligned(lp_log_ctx);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.iter_mut().find(|c| c.handle == h_ctx) else {
        return FALSE;
    };
    ctx.context = src;
    TRUE
}

pub unsafe extern "win64" fn WTExtGet(_h_ctx: HCTX, _w_ext: UINT, _lp_data: *mut c_void) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTExtSet(_h_ctx: HCTX, _w_ext: UINT, _lp_data: *const c_void) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTSave(h_ctx: HCTX, lp_save_info: *mut c_void) -> BOOL {
    if h_ctx == 0 || lp_save_info.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx_copy = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = st.contexts.iter().find(|c| c.handle == h_ctx) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        ctx.context
    };
    let dst = lp_save_info as *mut u8;
    std::ptr::write_unaligned(dst as *mut u64, SAVE_MAGIC);
    std::ptr::write_unaligned(dst.add(8) as *mut LOGCONTEXTW, ctx_copy);
    TRUE
}

pub unsafe extern "win64" fn WTRestore(
    hwnd: HWND,
    lp_save_info: *const c_void,
    f_enable: BOOL,
) -> HCTX {
    if lp_save_info.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let src = lp_save_info as *const u8;
    let magic = std::ptr::read_unaligned(src as *const u64);
    if magic != SAVE_MAGIC {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let lc = std::ptr::read_unaligned(src.add(8) as *const LOGCONTEXTW);
    WTOpenW(hwnd, &lc, f_enable)
}

// ============================================================================
// Tablet Manager APIs (`WTMgr*`)
// ============================================================================

fn has_manager(h_mgr: HMGR) -> bool {
    if h_mgr == 0 {
        return false;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.managers.iter().any(|m| m.handle == h_mgr)
}

pub unsafe extern "win64" fn WTMgrOpen(hwnd: HWND, w_msg_base: UINT) -> HMGR {
    let handle = NEXT_MGR.fetch_add(1, Ordering::Relaxed);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.managers.push(ManagerHandle {
        handle,
        _hwnd: hwnd as usize,
        _msg_base: w_msg_base,
    });
    handle
}

pub unsafe extern "win64" fn WTMgrClose(h_mgr: HMGR) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = st.managers.iter().position(|m| m.handle == h_mgr) {
        st.managers.remove(pos);
        TRUE
    } else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn WTMgrContextEnum(
    h_mgr: HMGR,
    lp_enum_func: *const c_void,
    l_param: isize,
) -> BOOL {
    if !has_manager(h_mgr) || lp_enum_func.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let handles: Vec<HCTX> = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.contexts.iter().map(|c| c.handle).collect()
    };
    let cb = lp_enum_func as usize;
    for h_ctx in handles {
        let cont = crate::call_guest8(cb, h_ctx as u64, l_param as u64, 0, 0, 0, 0, 0, 0) as i32;
        if cont == FALSE {
            break;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn WTMgrContextOwner(h_mgr: HMGR, h_ctx: HCTX) -> HWND {
    if !has_manager(h_mgr) {
        return std::ptr::null_mut();
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.contexts
        .iter()
        .find(|c| c.handle == h_ctx)
        .map_or(std::ptr::null_mut(), |c| c.hwnd_owner as HWND)
}

pub unsafe extern "win64" fn WTMgrDefContext(h_mgr: HMGR, f_system: BOOL) -> HCTX {
    WTMgrDefContextEx(h_mgr, 0, f_system)
}

pub unsafe extern "win64" fn WTMgrDefContextEx(
    h_mgr: HMGR,
    w_device: UINT,
    f_system: BOOL,
) -> HCTX {
    if !has_manager(h_mgr) || w_device > 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let lc = default_logcontext_w(f_system != FALSE);
    WTOpenW(std::ptr::null_mut(), &lc, FALSE)
}

pub unsafe extern "win64" fn WTMgrDeviceConfig(
    _h_mgr: HMGR,
    _w_device: UINT,
    _hwnd: HWND,
) -> UINT {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn WTMgrExt(_h_mgr: HMGR, _w_ext: UINT, _lp_data: *mut c_void) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrCsrEnable(
    h_mgr: HMGR,
    w_cursor: UINT,
    f_enable: BOOL,
) -> BOOL {
    if !has_manager(h_mgr) || (w_cursor as usize) >= NUM_CURSORS {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.cursors[w_cursor as usize].active = f_enable != FALSE;
    TRUE
}

pub unsafe extern "win64" fn WTMgrCsrButtonMap(
    h_mgr: HMGR,
    w_cursor: UINT,
    lp_log_btns: *const u8,
    lp_sys_btns: *const u8,
) -> BOOL {
    if !has_manager(h_mgr) || (w_cursor as usize) >= NUM_CURSORS {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let csr = &mut st.cursors[w_cursor as usize];
    if !lp_log_btns.is_null() {
        std::ptr::copy_nonoverlapping(lp_log_btns, csr.btn_map.as_mut_ptr(), 32);
    }
    if !lp_sys_btns.is_null() {
        std::ptr::copy_nonoverlapping(lp_sys_btns, csr.sys_btn_map.as_mut_ptr(), 32);
    }
    TRUE
}

pub unsafe extern "win64" fn WTMgrCsrPressureBtnMarks(
    h_mgr: HMGR,
    w_csr: UINT,
    dw_n_marks: DWORD,
    dw_t_marks: DWORD,
) -> BOOL {
    if !has_manager(h_mgr) || (w_csr as usize) >= NUM_CURSORS {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let csr = &mut st.cursors[w_csr as usize];
    csr.np_marks = [(dw_n_marks & 0xFFFF) as u32, (dw_n_marks >> 16) as u32];
    csr.tp_marks = [(dw_t_marks & 0xFFFF) as u32, (dw_t_marks >> 16) as u32];
    TRUE
}

pub unsafe extern "win64" fn WTMgrCsrPressureBtnMarksEx(
    h_mgr: HMGR,
    w_csr: UINT,
    lp_n_marks: *const u32,
    lp_t_marks: *const u32,
) -> BOOL {
    if !has_manager(h_mgr) || (w_csr as usize) >= NUM_CURSORS {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let csr = &mut st.cursors[w_csr as usize];
    if !lp_n_marks.is_null() {
        csr.np_marks = [
            std::ptr::read_unaligned(lp_n_marks),
            std::ptr::read_unaligned(lp_n_marks.add(1)),
        ];
    }
    if !lp_t_marks.is_null() {
        csr.tp_marks = [
            std::ptr::read_unaligned(lp_t_marks),
            std::ptr::read_unaligned(lp_t_marks.add(1)),
        ];
    }
    TRUE
}

pub unsafe extern "win64" fn WTMgrCsrPressureResponse(
    _h_mgr: HMGR,
    _w_csr: UINT,
    _lp_n_resp: *const u32,
    _lp_t_resp: *const u32,
) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrCsrExt(
    _h_mgr: HMGR,
    _w_csr: UINT,
    _w_ext: UINT,
    _lp_data: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrConfigReplaceExA(
    _h_mgr: HMGR,
    _f_install: BOOL,
    _lpsz_module: LPCSTR,
    _lpsz_cfg_proc: LPCSTR,
) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrConfigReplaceExW(
    _h_mgr: HMGR,
    _f_install: BOOL,
    _lpsz_module: LPCWSTR,
    _lpsz_cfg_proc: LPCSTR,
) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrPacketHookExA(
    _h_mgr: HMGR,
    _n_type: i32,
    _lpsz_module: LPCSTR,
    _lpsz_hook_proc: LPCSTR,
) -> HWTHOOK {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn WTMgrPacketHookExW(
    _h_mgr: HMGR,
    _n_type: i32,
    _lpsz_module: LPCWSTR,
    _lpsz_hook_proc: LPCSTR,
) -> HWTHOOK {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn WTMgrPacketUnhook(_h_hook: HWTHOOK) -> BOOL {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn WTMgrPacketHookNext(
    _h_hook: HWTHOOK,
    _n_code: i32,
    _w_param: usize,
    _l_param: isize,
) -> LRESULT {
    crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wt_info_interface_device_and_cursors() {
        unsafe {
            assert_eq!(std::mem::size_of::<LOGCONTEXTA>(), 172);
            assert_eq!(std::mem::size_of::<LOGCONTEXTW>(), 212);
            assert_eq!(std::mem::size_of::<AXIS>(), 16);

            let mut spec_ver: u16 = 0;
            assert_eq!(
                WTInfoW(WTI_INTERFACE, IFC_SPECVERSION, &mut spec_ver as *mut u16 as *mut c_void),
                2
            );
            assert_eq!(spec_ver, 0x0101);

            let mut ndev: u32 = 0;
            assert_eq!(
                WTInfoA(WTI_INTERFACE, IFC_NDEVICES, &mut ndev as *mut u32 as *mut c_void),
                4
            );
            assert_eq!(ndev, 1);

            let id_bytes = WTInfoA(WTI_INTERFACE, IFC_WINTABID, std::ptr::null_mut()) as usize;
            assert!(id_bytes > 4);
            let mut id_buf = vec![0u8; id_bytes];
            assert_eq!(
                WTInfoA(WTI_INTERFACE, IFC_WINTABID, id_buf.as_mut_ptr() as *mut c_void) as usize,
                id_bytes
            );
            assert_eq!(*id_buf.last().unwrap(), 0);

            let mut x_axis = AXIS::default();
            assert_eq!(
                WTInfoW(WTI_DEVICES, DVC_X, &mut x_axis as *mut AXIS as *mut c_void),
                16
            );
            assert_eq!(x_axis.ax_max, TABLET_MAX_X);

            let mut csr_type: u32 = 0;
            assert_eq!(
                WTInfoW(WTI_CURSORS + 1, CSR_TYPE, &mut csr_type as *mut u32 as *mut c_void),
                4
            );
            assert_eq!(csr_type, 0x0822);
        }
    }

    #[test]
    fn context_lifecycle_save_restore_and_packet_queue() {
        unsafe {
            let mut lc = LOGCONTEXTW::default();
            assert_eq!(
                WTInfoW(WTI_DEFSYSCTX, 0, &mut lc as *mut LOGCONTEXTW as *mut c_void) as usize,
                std::mem::size_of::<LOGCONTEXTW>()
            );
            lc.lc_options &= !CXO_MESSAGES; // keep test self-contained without HWND
            lc.lc_pkt_data = PK_CONTEXT | PK_SERIAL_NUMBER | PK_X | PK_Y | PK_NORMAL_PRESSURE;
            lc.lc_out_org_x = 0;
            lc.lc_out_ext_x = 1000;
            lc.lc_out_org_y = 0;
            lc.lc_out_ext_y = 1000;

            let fake_hwnd: HWND = 0x1234_5678usize as HWND;
            let hctx = WTOpenW(fake_hwnd, &lc, TRUE);
            assert_ne!(hctx, 0);
            // WTOpenW must not mutate caller's struct (lc_status stays 0).
            assert_eq!(lc.lc_status, 0);

            let mut got = LOGCONTEXTW::default();
            assert_eq!(WTGetW(hctx, &mut got), TRUE);
            assert_eq!(got.lc_status, CXS_ONTOP);

            assert_eq!(WTQueueSizeGet(hctx), DEFAULT_QUEUE_SIZE as i32);
            assert_eq!(WTQueueSizeSet(hctx, 16), TRUE);
            assert_eq!(WTQueueSizeGet(hctx), 16);

            // Inject 3 packets
            for i in 1u32..=3 {
                let injected = inject_packet(
                    fake_hwnd,
                    RawPacket {
                        pk_serial_number: 100 + i,
                        pk_x: TABLET_MAX_X / 2,
                        pk_y: 0,
                        pk_normal_pressure: i * 250,
                        ..Default::default()
                    },
                );
                assert_eq!(injected, Some(hctx));
            }

            let mut oldest: u32 = 0;
            let mut newest: u32 = 0;
            assert_eq!(WTQueuePacketsEx(hctx, &mut oldest, &mut newest), TRUE);
            assert_eq!(oldest, 101);
            assert_eq!(newest, 103);

            // Peek first packet
            #[repr(C, packed)]
            #[derive(Default, Clone, Copy)]
            struct MyPkt {
                ctx: HCTX,
                serial: u32,
                x: i32,
                y: i32,
                pressure: u32,
            }
            let mut peeked = [MyPkt::default(); 2];
            assert_eq!(WTPacketsPeek(hctx, 2, peeked.as_mut_ptr() as *mut c_void), 2);
            let s0 = { peeked[0].serial };
            let p0 = { peeked[0].pressure };
            assert_eq!(s0, 101);
            assert_eq!(p0, 250);

            // WTDataPeek range 101..102
            let mut npkts: i32 = 0;
            assert_eq!(
                WTDataPeek(hctx, 101, 102, 2, peeked.as_mut_ptr() as *mut c_void, &mut npkts),
                2
            );
            assert_eq!(npkts, 2);

            // WTPacket fetches 102 and discards 101..=102
            let mut single = MyPkt::default();
            assert_ne!(WTPacket(hctx, 102, &mut single as *mut MyPkt as *mut c_void), FALSE);
            let s1 = { single.serial };
            assert_eq!(s1, 102);

            // Remaining packet is 103
            let mut out = [MyPkt::default(); 4];
            assert_eq!(WTPacketsGet(hctx, 4, out.as_mut_ptr() as *mut c_void), 1);
            let s2 = { out[0].serial };
            assert_eq!(s2, 103);
            assert_eq!(WTPacketsGet(hctx, 4, out.as_mut_ptr() as *mut c_void), 0);

            // Save & Restore
            let mut save_sz: u32 = 0;
            WTInfoW(WTI_INTERFACE, IFC_CTXSAVESIZE, &mut save_sz as *mut u32 as *mut c_void);
            let mut save_buf = vec![0u8; save_sz as usize];
            assert_eq!(WTSave(hctx, save_buf.as_mut_ptr() as *mut c_void), TRUE);
            let restored = WTRestore(fake_hwnd, save_buf.as_ptr() as *const c_void, FALSE);
            assert_ne!(restored, 0);
            assert_eq!(WTEnable(restored, TRUE), TRUE);
            assert_eq!(WTOverlap(restored, FALSE), TRUE);

            // Manager open, owner check, close
            let mgr = WTMgrOpen(fake_hwnd, WT_DEFBASE);
            assert_ne!(mgr, 0);
            assert_eq!(WTMgrContextOwner(mgr, hctx), fake_hwnd);
            assert_eq!(WTMgrClose(mgr), TRUE);

            assert_eq!(WTClose(restored), TRUE);
            assert_eq!(WTClose(hctx), TRUE);
        }
    }
}
