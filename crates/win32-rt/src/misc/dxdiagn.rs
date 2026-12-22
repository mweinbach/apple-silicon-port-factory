// Ported from Wine 11.23 dlls/dxdiagn/ (LGPL-2.1-or-later)
//! `dxdiagn.dll`: DirectX Diagnostic Tool COM provider (`CLSID_DxDiagProvider`,
//! `IDxDiagProvider`, `IDxDiagContainer`) populated with live host OS, CPU, RAM,
//! Apple Silicon Metal GPU display, and CoreAudio sound/capture device trees.

#![allow(non_camel_case_types, non_snake_case)]

use crate::audio::backend as audio_backend;
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::d3d12::mtl;
use crate::dxgi::adapter::{REVISION_APPLE, SUBSYS_APPLE, UMD_DRIVER_DATE_STR};
use crate::misc::oleaut32::SysAllocString;
use crate::strings::{from_wide, to_wide_z};
use crate::types::{BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_DxDiagProvider: Guid = guid("a65b8071-3bfe-4213-9a5b-491da4461ca7");
pub const IID_IDxDiagProvider: Guid = guid("9c6b4cb0-23f8-49cc-a3ed-45a55000a6d2");
pub const IID_IDxDiagContainer: Guid = guid("7d0f462f-4064-4862-bc7f-933e5058c10f");

pub const DXDIAG_DX9_SDK_VERSION: u32 = 111;
pub const DXDIAG_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
pub const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01F0u32 as i32;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_UI4: u16 = 19;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXDIAG_INIT_PARAMS {
    pub dwSize: u32,
    pub dwDxDiagHeaderVersion: u32,
    pub bAllowWHQLChecks: BOOL,
    pub pReserved: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<DXDIAG_INIT_PARAMS>() == 24);

// ============================================================================
// DxDiag Diagnostic Tree Data Model
// ============================================================================

#[derive(Clone, Debug)]
enum DiagValue {
    Bstr(String),
    Ui4(u32),
    I4(i32),
    Bool(bool),
}

#[derive(Clone, Debug)]
struct DiagNode {
    name: String,
    props: Vec<(String, DiagValue)>,
    children: Vec<Arc<DiagNode>>,
}

impl DiagNode {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            props: Vec::new(),
            children: Vec::new(),
        }
    }
    fn bstr(&mut self, k: &str, v: impl Into<String>) {
        self.props.push((k.to_string(), DiagValue::Bstr(v.into())));
    }
    fn ui4(&mut self, k: &str, v: u32) {
        self.props.push((k.to_string(), DiagValue::Ui4(v)));
    }
    fn i4(&mut self, k: &str, v: i32) {
        self.props.push((k.to_string(), DiagValue::I4(v)));
    }
    fn bool_prop(&mut self, k: &str, v: bool) {
        self.props.push((k.to_string(), DiagValue::Bool(v)));
    }
    fn add_child(&mut self, child: DiagNode) {
        self.children.push(Arc::new(child));
    }
}

// ============================================================================
// Live Host Hardware Probing (macOS + iOS safe)
// ============================================================================

fn query_cpu_brand() -> String {
    #[cfg(target_vendor = "apple")]
    {
        let mut buf = [0u8; 256];
        let mut len = buf.len();
        let rc = unsafe {
            libc::sysctlbyname(
                b"machdep.cpu.brand_string\0".as_ptr() as *const libc::c_char,
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 && len > 1 {
            let trimmed = buf[..len.min(buf.len())]
                .split(|&b| b == 0)
                .next()
                .unwrap_or(&[]);
            let s = String::from_utf8_lossy(trimmed).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
        // iOS / Apple Silicon fallback via hw.model
        let mut len2 = buf.len();
        let rc2 = unsafe {
            libc::sysctlbyname(
                b"hw.model\0".as_ptr() as *const libc::c_char,
                buf.as_mut_ptr() as *mut c_void,
                &mut len2,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc2 == 0 && len2 > 1 {
            let trimmed = buf[..len2.min(buf.len())]
                .split(|&b| b == 0)
                .next()
                .unwrap_or(&[]);
            let s = String::from_utf8_lossy(trimmed).trim().to_string();
            if !s.is_empty() {
                return format!("Apple Silicon ({s})");
            }
        }
    }
    "Apple Silicon".to_string()
}

fn query_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let trimmed = buf.split(|&b| b == 0).next().unwrap_or(&[]);
        let s = String::from_utf8_lossy(trimmed).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "APPLE-SILICON".to_string()
}

fn query_display_mode() -> (u32, u32, u32) {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGMainDisplayID() -> u32;
            fn CGDisplayPixelsWide(display: u32) -> usize;
            fn CGDisplayPixelsHigh(display: u32) -> usize;
        }
        unsafe {
            let id = CGMainDisplayID();
            let w = CGDisplayPixelsWide(id) as u32;
            let h = CGDisplayPixelsHigh(id) as u32;
            if w > 0 && h > 0 {
                return (w, h, 60);
            }
        }
    }
    (1920, 1080, 60)
}

fn query_utc_datetime_strings() -> (String, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    let y = tm.tm_year + 1900;
    let m = tm.tm_mon + 1;
    let d = tm.tm_mday;
    let hh = tm.tm_hour;
    let mm = tm.tm_min;
    let ss = tm.tm_sec;
    let eng = format!("{m}/{d}/{y}, {hh:02}:{mm:02}:{ss:02}");
    let loc = format!("{y}-{m:02}-{d:02}, {hh:02}:{mm:02}:{ss:02}");
    (eng, loc)
}

fn deterministic_guid_str(tag: &str, idx: usize) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tag.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h ^= idx as u64;
    let d1 = (h >> 32) as u32;
    let d2 = ((h >> 16) & 0xFFFF) as u16;
    let d3 = 0x4000 | ((h & 0x0FFF) as u16);
    let mut h2 = h.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_1234_5678;
    h2 ^= h2 >> 33;
    let b0 = ((h2 >> 56) & 0x3F) as u8 | 0x80;
    let b1 = ((h2 >> 48) & 0xFF) as u8;
    let b2 = ((h2 >> 40) & 0xFF) as u8;
    let b3 = ((h2 >> 32) & 0xFF) as u8;
    let b4 = ((h2 >> 24) & 0xFF) as u8;
    let b5 = ((h2 >> 16) & 0xFF) as u8;
    let b6 = ((h2 >> 8) & 0xFF) as u8;
    let b7 = (h2 & 0xFF) as u8;
    format!("{d1:08x}-{d2:04x}-{d3:04x}-{b0:02x}{b1:02x}-{b2:02x}{b3:02x}{b4:02x}{b5:02x}{b6:02x}{b7:02x}")
}

fn build_system_info_node() -> DiagNode {
    let mut n = DiagNode::new("DxDiag_SystemInfo");
    let phys_bytes = mtl::physical_memory();
    let phys_mb = phys_bytes / (1024 * 1024);
    let page_avail = phys_bytes;
    let page_used = 0u64;
    let cpus = std::thread::available_parallelism()
        .map(|v| v.get() as u32)
        .unwrap_or(1);
    let cpu_brand = query_cpu_brand();
    let hostname = query_hostname();
    let (time_eng, time_loc) = query_utc_datetime_strings();

    n.ui4("dwDirectXVersionMajor", 12);
    n.ui4("dwDirectXVersionMinor", 0);
    n.bstr("szDirectXVersionLetter", "");
    n.bstr("szDirectXVersionEnglish", "12.00.19045.0000");
    n.bstr("szDirectXVersionLongEnglish", "DirectX 12 (12.00.19045.0000)");
    n.bool_prop("bDebug", false);
    n.bool_prop("bIsD3DDebugRuntime", false);
    n.bool_prop("bNECPC98", false);
    n.bool_prop("bNetMeetingRunning", false);

    n.bstr("ullPhysicalMemory", phys_bytes.to_string());
    n.bstr("ullUsedPageFile", page_used.to_string());
    n.bstr("ullAvailPageFile", page_avail.to_string());
    n.bstr("szPhysicalMemoryEnglish", format!("{phys_mb}MB RAM"));
    n.bstr(
        "szPageFileEnglish",
        format!("{}MB used, {}MB available", page_used / (1024 * 1024), page_avail / (1024 * 1024)),
    );
    n.bstr(
        "szPageFileLocalized",
        format!("{}MB used, {}MB available", page_used / (1024 * 1024), page_avail / (1024 * 1024)),
    );

    n.ui4("dwOSMajorVersion", 10);
    n.ui4("dwOSMinorVersion", 0);
    n.ui4("dwOSBuildNumber", 19045);
    n.ui4("dwOSPlatformID", 2);
    n.bstr("szCSDVersion", "");
    let os_str = "Windows 10 Pro 64-bit (10.0, Build 19045)";
    for k in [
        "szOSLocalized",
        "szOSExLocalized",
        "szOSExLongLocalized",
        "szOSEnglish",
        "szOSExEnglish",
        "szOSExLongEnglish",
    ] {
        n.bstr(k, os_str);
    }

    n.bstr("szWindowsDir", "C:\\Windows");
    n.bstr("szMachineNameLocalized", &hostname);
    n.bstr("szMachineNameEnglish", &hostname);
    n.bstr("szSystemManufacturerEnglish", "Apple Inc.");
    n.bstr("szSystemModelEnglish", "Apple Silicon");
    n.bstr("szBIOSEnglish", "Apple Boot ROM");
    n.bstr(
        "szProcessorEnglish",
        format!("{cpu_brand} ({cpus} CPUs), ~3200MHz"),
    );
    n.bstr("szSetupParamEnglish", "Not present");
    n.bstr("szDxDiagVersion", "10.00.19045.0000");
    n.bstr("szLanguagesLocalized", "English (Regional Setting: English)");
    n.bstr("szLanguagesEnglish", "English (Regional Setting: English)");
    n.bstr("szTimeLocalized", time_loc);
    n.bstr("szTimeEnglish", time_eng);
    n
}

fn build_display_devices_node() -> DiagNode {
    let mut root = DiagNode::new("DxDiag_DisplayDevices");
    let mut dev = DiagNode::new("0");

    let mtl_dev = mtl::device();
    let gpu_name = mtl_dev
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "Apple Silicon Metal GPU".to_string());
    let vram_bytes = mtl_dev.map(|d| d.reported_vram()).unwrap_or(0);
    let vram_mb = (vram_bytes as f64) / (1024.0 * 1024.0);
    let dev_id = mtl_dev.map(|d| d.pci_device_id()).unwrap_or(0x0001);
    let (w, h, hz) = query_display_mode();
    let mode_str = format!("{w} x {h} (32 bit) ({hz}Hz)");
    let mem_str = format!("{vram_mb:.1} MB");

    let vendor_id = crate::dxgi::adapter::reported_vendor_id();
    let vendor_name = crate::dxgi::adapter::reported_vendor_name();
    let drv_ver = crate::dxgi::adapter::reported_driver_version_str();
    dev.bstr("szDriverName", "applemetal.dll");
    dev.bstr("szDescription", &gpu_name);
    dev.bstr("szDeviceName", "\\\\.\\DISPLAY1");
    dev.bstr("szDriverVersion", drv_ver);
    dev.bstr("szVendorId", format!("0x{vendor_id:04x}"));
    dev.bstr("szDeviceId", format!("0x{dev_id:04x}"));
    dev.bstr("szSubSysId", format!("0x{SUBSYS_APPLE:08x}"));
    dev.bstr("szRevisionId", format!("0x{REVISION_APPLE:04x}"));
    dev.bstr(
        "szDeviceIdentifier",
        format!("{{{}}}", deterministic_guid_str(&gpu_name, 0).to_ascii_uppercase()),
    );
    dev.bstr("szManufacturer", vendor_name);
    dev.bstr("szChipType", &gpu_name);
    dev.bstr("szDACType", "Integrated RAMDAC");
    dev.bstr("szRevision", format!("{REVISION_APPLE}"));
    dev.bstr("szKeyDeviceKey", "");
    dev.bstr("szKeyDeviceID", format!("PCI\\VEN_{vendor_id:04X}&DEV_{dev_id:04X}"));
    dev.bstr("szDisplayMemoryLocalized", &mem_str);
    dev.bstr("szDisplayMemoryEnglish", &mem_str);
    dev.ui4("dwWidth", w);
    dev.ui4("dwHeight", h);
    dev.ui4("dwBpp", 32);
    dev.ui4("dwRefreshRate", hz);
    dev.bstr("szDisplayModeLocalized", &mode_str);
    dev.bstr("szDisplayModeEnglish", &mode_str);
    dev.bool_prop("b3DAccelerationEnabled", true);
    dev.bool_prop("b3DAccelerationExists", true);
    dev.bool_prop("bAGPEnabled", true);
    dev.bool_prop("bAGPExistenceValid", true);
    dev.bool_prop("bAGPExists", true);
    dev.bool_prop("bDDAccelerationEnabled", true);
    dev.bool_prop("bNoHardware", false);
    dev.bool_prop("bCanRenderWindow", true);
    dev.bstr("szMonitorName", "Apple Display");
    dev.bstr("szMonitorMaxRes", format!("{w},{h}"));
    dev.bstr("szDriverAttributes", "Final Retail");
    dev.bstr("szDriverLanguageEnglish", "English");
    dev.bstr("szDriverLanguageLocalized", "English");
    dev.bstr("szDriverDateEnglish", UMD_DRIVER_DATE_STR);
    dev.bstr("szDriverDateLocalized", UMD_DRIVER_DATE_STR);
    dev.i4("lDriverSize", 10 * 1024 * 1024);
    dev.bstr("szMiniVdd", "n/a");
    dev.bstr("szMiniVddDateLocalized", "n/a");
    dev.bstr("szMiniVddDateEnglish", "n/a");
    dev.i4("lMiniVddSize", 0);
    dev.bstr("szVdd", "n/a");
    dev.bool_prop("bDriverBeta", false);
    dev.bool_prop("bDriverDebug", false);
    dev.bool_prop("bDriverSigned", true);
    dev.bool_prop("bDriverSignedValid", true);
    dev.bstr("szDriverSignDate", UMD_DRIVER_DATE_STR);
    dev.ui4("dwDDIVersion", 12);
    dev.bstr("szDDIVersionEnglish", "12");
    dev.bstr("szDDIVersionLocalized", "12");
    dev.ui4("iAdapter", 0);
    dev.ui4("dwWHQLLevel", 0);

    root.add_child(dev);
    root
}

fn build_directsound_node() -> DiagNode {
    let mut root = DiagNode::new("DxDiag_DirectSound");

    let mut out_cont = DiagNode::new("DxDiag_SoundDevices");
    let outs = audio_backend::output_devices();
    for (idx, d) in outs.iter().enumerate() {
        let mut dev = DiagNode::new(&idx.to_string());
        dev.bstr("szGuidDeviceID", deterministic_guid_str(&d.uid, idx));
        dev.bstr("szDescription", &d.name);
        dev.bstr("szDriverName", "coreaudio.sys");
        dev.bstr("szDriverPath", "C:\\Windows\\System32\\drivers\\coreaudio.sys");
        dev.bstr("szHardwareID", format!("COREAUDIO\\{}", d.uid));
        dev.bool_prop("bDefaultSoundPlayback", idx == 0);
        dev.bool_prop("bDefaultVoicePlayback", idx == 0);
        out_cont.add_child(dev);
    }
    root.add_child(out_cont);

    let mut in_cont = DiagNode::new("DxDiag_SoundCaptureDevices");
    let ins = audio_backend::input_devices();
    for (idx, d) in ins.iter().enumerate() {
        let mut dev = DiagNode::new(&idx.to_string());
        dev.bstr("szGuidDeviceID", deterministic_guid_str(&d.uid, idx + 1000));
        dev.bstr("szDescription", &d.name);
        dev.bstr("szDriverName", "coreaudio.sys");
        dev.bstr("szDriverPath", "C:\\Windows\\System32\\drivers\\coreaudio.sys");
        dev.bstr("szHardwareID", format!("COREAUDIO\\{}", d.uid));
        dev.bool_prop("bDefaultSoundRecording", idx == 0);
        dev.bool_prop("bDefaultVoiceRecording", idx == 0);
        in_cont.add_child(dev);
    }
    root.add_child(in_cont);

    root
}

fn build_information_tree() -> Arc<DiagNode> {
    let mut root = DiagNode::new("");
    root.add_child(build_system_info_node());
    root.add_child(build_display_devices_node());
    root.add_child(build_directsound_node());
    for empty in [
        "DxDiag_DirectMusic",
        "DxDiag_DirectInput",
        "DxDiag_DirectPlay",
        "DxDiag_SystemDevices",
        "DxDiag_DirectXFiles",
        "DxDiag_DirectShowFilters",
        "DxDiag_LogicalDisks",
    ] {
        root.add_child(DiagNode::new(empty));
    }
    Arc::new(root)
}

// ============================================================================
// IDxDiagContainer COM Object (9 slots)
// ============================================================================

struct DxDiagContainerInner {
    node: Arc<DiagNode>,
}

impl Drop for DxDiagContainerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDxDiagContainer = *mut ComObj<DxDiagContainerInner>;

unsafe fn write_wide_trunc(dst: *mut u16, cap: u32, s: &str) -> HRESULT {
    let units: Vec<u16> = s.encode_utf16().collect();
    let max_chars = (cap as usize).saturating_sub(1);
    let copy_n = units.len().min(max_chars);
    for (i, &ch) in units[..copy_n].iter().enumerate() {
        dst.add(i).write_unaligned(ch);
    }
    dst.add(copy_n).write_unaligned(0);
    if (cap as usize) <= units.len() {
        DXDIAG_E_INSUFFICIENT_BUFFER
    } else {
        S_OK
    }
}

unsafe extern "win64" fn cont_qi(
    this: PDxDiagContainer,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IDxDiagContainer];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn cont_get_num_children(
    this: PDxDiagContainer,
    out_count: *mut u32,
) -> HRESULT {
    if out_count.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    out_count.write_unaligned(obj.node.children.len() as u32);
    S_OK
}

unsafe extern "win64" fn cont_enum_child_names(
    this: PDxDiagContainer,
    index: u32,
    out_buf: *mut u16,
    cch: u32,
) -> HRESULT {
    if out_buf.is_null() || cch == 0 {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let Some(child) = obj.node.children.get(index as usize) else {
        out_buf.write_unaligned(0);
        return E_INVALIDARG;
    };
    write_wide_trunc(out_buf, cch, &child.name)
}

unsafe extern "win64" fn cont_get_child(
    this: PDxDiagContainer,
    name_w: *const u16,
    out_cont: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_cont);
    if name_w.is_null() || out_cont.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let path = from_wide(name_w);

    // Wine / Windows special case: empty string on leaf container returns itself.
    if path.is_empty() && obj.node.children.is_empty() {
        out_cont.write_unaligned(new_container(obj.node.clone()));
        return S_OK;
    }

    let trimmed = path.strip_suffix('.').unwrap_or(&path);
    if trimmed.is_empty() {
        return E_INVALIDARG;
    }

    let mut cur = obj.node.clone();
    for seg in trimmed.split('.') {
        if let Some(next) = cur.children.iter().find(|c| c.name == seg) {
            cur = next.clone();
        } else {
            return E_INVALIDARG;
        }
    }
    out_cont.write_unaligned(new_container(cur));
    S_OK
}

unsafe extern "win64" fn cont_get_num_props(
    this: PDxDiagContainer,
    out_count: *mut u32,
) -> HRESULT {
    if out_count.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    out_count.write_unaligned(obj.node.props.len() as u32);
    S_OK
}

unsafe extern "win64" fn cont_enum_prop_names(
    this: PDxDiagContainer,
    index: u32,
    out_buf: *mut u16,
    cch: u32,
) -> HRESULT {
    if out_buf.is_null() || cch == 0 {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let Some((name, _)) = obj.node.props.get(index as usize) else {
        return E_INVALIDARG;
    };
    write_wide_trunc(out_buf, cch, name)
}

unsafe extern "win64" fn cont_get_prop(
    this: PDxDiagContainer,
    prop_name_w: *const u16,
    out_var: *mut u8,
) -> HRESULT {
    if prop_name_w.is_null() || out_var.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let name = from_wide(prop_name_w);
    let Some((_, val)) = obj.node.props.iter().find(|(k, _)| *k == name) else {
        return E_INVALIDARG;
    };

    // Zero-initialize 24-byte Win64 VARIANT
    std::ptr::write_bytes(out_var, 0, 24);
    match val {
        DiagValue::Bstr(s) => {
            let wz = to_wide_z(s);
            let bstr = SysAllocString(wz.as_ptr());
            if bstr.is_null() {
                return E_OUTOFMEMORY;
            }
            (out_var as *mut u16).write_unaligned(VT_BSTR);
            (out_var.add(8) as *mut *mut u16).write_unaligned(bstr);
        }
        DiagValue::Ui4(v) => {
            (out_var as *mut u16).write_unaligned(VT_UI4);
            (out_var.add(8) as *mut u32).write_unaligned(*v);
        }
        DiagValue::I4(v) => {
            (out_var as *mut u16).write_unaligned(VT_I4);
            (out_var.add(8) as *mut i32).write_unaligned(*v);
        }
        DiagValue::Bool(b) => {
            (out_var as *mut u16).write_unaligned(VT_BOOL);
            (out_var.add(8) as *mut i16).write_unaligned(if *b { -1 } else { 0 });
        }
    }
    S_OK
}

fn container_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cont_qi as *const () as usize,
            com_add_ref::<DxDiagContainerInner> as *const () as usize,
            com_release::<DxDiagContainerInner> as *const () as usize,
            cont_get_num_children as *const () as usize,
            cont_enum_child_names as *const () as usize,
            cont_get_child as *const () as usize,
            cont_get_num_props as *const () as usize,
            cont_enum_prop_names as *const () as usize,
            cont_get_prop as *const () as usize,
        ]
    })
}

fn new_container(node: Arc<DiagNode>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(container_vtable(), DxDiagContainerInner { node }) as *mut c_void
}

// ============================================================================
// IDxDiagProvider COM Object (5 slots)
// ============================================================================

struct DxDiagProviderInner {
    root: Mutex<Option<Arc<DiagNode>>>,
}

impl Drop for DxDiagProviderInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDxDiagProvider = *mut ComObj<DxDiagProviderInner>;

unsafe extern "win64" fn prov_qi(
    this: PDxDiagProvider,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IDxDiagProvider];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn prov_initialize(
    this: PDxDiagProvider,
    params: *const DXDIAG_INIT_PARAMS,
) -> HRESULT {
    if params.is_null() {
        return E_POINTER;
    }
    let p = params.read_unaligned();
    if p.dwSize != std::mem::size_of::<DXDIAG_INIT_PARAMS>() as u32
        || p.dwDxDiagHeaderVersion != DXDIAG_DX9_SDK_VERSION
    {
        return E_INVALIDARG;
    }
    // Build tree outside the mutex lock so host queries never hold the lock.
    let tree = build_information_tree();
    let obj = ComObj::inner(this);
    if let Ok(mut guard) = obj.root.lock() {
        *guard = Some(tree);
    }
    S_OK
}

unsafe extern "win64" fn prov_get_root_container(
    this: PDxDiagProvider,
    out_cont: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_cont);
    if out_cont.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let maybe_root = obj.root.lock().ok().and_then(|g| g.clone());
    let Some(root) = maybe_root else {
        return CO_E_NOTINITIALIZED;
    };
    out_cont.write_unaligned(new_container(root));
    S_OK
}

fn provider_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prov_qi as *const () as usize,
            com_add_ref::<DxDiagProviderInner> as *const () as usize,
            com_release::<DxDiagProviderInner> as *const () as usize,
            prov_initialize as *const () as usize,
            prov_get_root_container as *const () as usize,
        ]
    })
}

fn new_provider() -> PDxDiagProvider {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(provider_vtable(), DxDiagProviderInner { root: Mutex::new(None) })
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct DxDiagClassFactoryInner;
type PDxDiagClassFactory = *mut ComObj<DxDiagClassFactoryInner>;

unsafe extern "win64" fn cf_qi(
    this: PDxDiagClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IClassFactory];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn cf_create_instance(
    _this: PDxDiagClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let inst = new_provider();
    let hr = prov_qi(inst, riid, ppv);
    ComObj::release(inst);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PDxDiagClassFactory, _lock: i32) -> HRESULT {
    S_OK
}

fn cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DxDiagClassFactoryInner> as *const () as usize,
            com_release::<DxDiagClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_DxDiagProvider {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), DxDiagClassFactoryInner);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ============================================================================
// Unit Tests (MUST remain at the VERY BOTTOM for build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::oleaut32::VariantClear;

    unsafe fn get_prop_bstr(cont: *mut c_void, key: &str) -> String {
        let vtbl = *(cont as *const *const *const c_void);
        let get_prop: unsafe extern "win64" fn(*mut c_void, *const u16, *mut u8) -> HRESULT =
            std::mem::transmute(*vtbl.add(8));
        let mut var = [0u8; 24];
        let kw = to_wide_z(key);
        assert_eq!(get_prop(cont, kw.as_ptr(), var.as_mut_ptr()), S_OK);
        let vt = (var.as_ptr() as *const u16).read_unaligned();
        assert_eq!(vt, VT_BSTR, "expected VT_BSTR for {key}");
        let bstr = (var.as_ptr().add(8) as *const *const u16).read_unaligned();
        assert!(!bstr.is_null());
        let s = from_wide(bstr);
        VariantClear(var.as_mut_ptr());
        s
    }

    unsafe fn get_prop_ui4(cont: *mut c_void, key: &str) -> u32 {
        let vtbl = *(cont as *const *const *const c_void);
        let get_prop: unsafe extern "win64" fn(*mut c_void, *const u16, *mut u8) -> HRESULT =
            std::mem::transmute(*vtbl.add(8));
        let mut var = [0u8; 24];
        let kw = to_wide_z(key);
        assert_eq!(get_prop(cont, kw.as_ptr(), var.as_mut_ptr()), S_OK);
        let vt = (var.as_ptr() as *const u16).read_unaligned();
        assert_eq!(vt, VT_UI4, "expected VT_UI4 for {key}");
        (var.as_ptr().add(8) as *const u32).read_unaligned()
    }

    #[test]
    fn provider_init_validation_and_container_hierarchy() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DxDiagProvider, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let cf_vtbl = *(cf as *const *const *const c_void);
            let create: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*cf_vtbl.add(3));
            let mut prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create(cf, std::ptr::null_mut(), &IID_IDxDiagProvider, &mut prov),
                S_OK
            );

            let p_vtbl = *(prov as *const *const *const c_void);
            let init: unsafe extern "win64" fn(*mut c_void, *const DXDIAG_INIT_PARAMS) -> HRESULT =
                std::mem::transmute(*p_vtbl.add(3));
            let get_root: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*p_vtbl.add(4));

            // Calling GetRootContainer before Initialize must fail with CO_E_NOTINITIALIZED
            let mut root: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_root(prov, &mut root), CO_E_NOTINITIALIZED);

            // Wrong header version rejected
            let bad_params = DXDIAG_INIT_PARAMS {
                dwSize: std::mem::size_of::<DXDIAG_INIT_PARAMS>() as u32,
                dwDxDiagHeaderVersion: 99,
                bAllowWHQLChecks: 0,
                pReserved: std::ptr::null_mut(),
            };
            assert_eq!(init(prov, &bad_params), E_INVALIDARG);

            // Valid init
            let params = DXDIAG_INIT_PARAMS {
                dwSize: std::mem::size_of::<DXDIAG_INIT_PARAMS>() as u32,
                dwDxDiagHeaderVersion: DXDIAG_DX9_SDK_VERSION,
                bAllowWHQLChecks: 0,
                pReserved: std::ptr::null_mut(),
            };
            assert_eq!(init(prov, &params), S_OK);
            assert_eq!(get_root(prov, &mut root), S_OK);
            assert!(!root.is_null());

            let c_vtbl = *(root as *const *const *const c_void);
            let get_num_children: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(*c_vtbl.add(3));
            let enum_child: unsafe extern "win64" fn(*mut c_void, u32, *mut u16, u32) -> HRESULT =
                std::mem::transmute(*c_vtbl.add(4));
            let get_child: unsafe extern "win64" fn(
                *mut c_void,
                *const u16,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*c_vtbl.add(5));

            let mut nchild = 0u32;
            assert_eq!(get_num_children(root, &mut nchild), S_OK);
            assert_eq!(nchild, 10);

            // Buffer too small returns DXDIAG_E_INSUFFICIENT_BUFFER
            let mut small = [0u16; 4];
            assert_eq!(enum_child(root, 0, small.as_mut_ptr(), 4), DXDIAG_E_INSUFFICIENT_BUFFER);

            // Query DxDiag_SystemInfo
            let mut sys_cont: *mut c_void = std::ptr::null_mut();
            let sys_w = to_wide_z("DxDiag_SystemInfo");
            assert_eq!(get_child(root, sys_w.as_ptr(), &mut sys_cont), S_OK);
            assert_eq!(get_prop_ui4(sys_cont, "dwDirectXVersionMajor"), 12);
            assert_eq!(get_prop_ui4(sys_cont, "dwOSMajorVersion"), 10);
            let proc_str = get_prop_bstr(sys_cont, "szProcessorEnglish");
            assert!(proc_str.contains("CPUs"), "processor string was: {proc_str}");
            let mem_str = get_prop_bstr(sys_cont, "szPhysicalMemoryEnglish");
            assert!(mem_str.ends_with("MB RAM"), "memory string was: {mem_str}");

            // Dot-path navigation: DxDiag_DisplayDevices.0
            let mut disp0: *mut c_void = std::ptr::null_mut();
            let disp_path = to_wide_z("DxDiag_DisplayDevices.0");
            assert_eq!(get_child(root, disp_path.as_ptr(), &mut disp0), S_OK);
            assert_eq!(get_prop_bstr(disp0, "szVendorId"), "0x106b");
            assert_eq!(get_prop_bstr(disp0, "szManufacturer"), "Apple Inc.");
            assert_eq!(get_prop_ui4(disp0, "dwBpp"), 32);

            // DirectSound subcontainer exists
            let mut snd: *mut c_void = std::ptr::null_mut();
            let snd_path = to_wide_z("DxDiag_DirectSound.DxDiag_SoundDevices");
            assert_eq!(get_child(root, snd_path.as_ptr(), &mut snd), S_OK);
            assert!(!snd.is_null());

            assert_eq!(com_call_release(snd), 0);
            assert_eq!(com_call_release(disp0), 0);
            assert_eq!(com_call_release(sys_cont), 0);
            assert_eq!(com_call_release(root), 0);
            assert_eq!(com_call_release(prov), 0);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_dxdiagn_table() {
        for sym in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(crate::lookup("dxdiagn.dll", sym).is_some(), "missing dxdiagn.dll!{sym}");
        }
    }
}
