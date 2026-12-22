// Ported from Wine 11.23 dlls/wbemprox/ (LGPL-2.1-or-later)
//! Live Apple Silicon / macOS / iOS hardware and OS table providers for WMI
//! (`ROOT\CIMV2`, `ROOT\WMI`, `ROOT\DEFAULT`, `ROOT\STANDARDCIMV2`).

use super::wql::{WmiProperty, WmiVal, CIM_BOOLEAN, CIM_DATETIME, CIM_REAL32, CIM_REFERENCE, CIM_SINT16, CIM_STRING, CIM_UINT16, CIM_UINT32, CIM_UINT64, CIM_UINT8, CIM_FLAG_ARRAY};
use crate::audio::backend as audio_backend;
use crate::d3d12::mtl;
use crate::dxgi::adapter::{REVISION_APPLE, SUBSYS_APPLE};
use std::ffi::{c_void, CStr};

/// Supported WMI namespaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WmiNamespace {
    Root,
    CimV2,
    Wmi,
    Default,
    StandardCimV2,
    SecurityCenter2,
}

impl WmiNamespace {
    pub fn from_name(ns: &str) -> Option<Self> {
        let norm = ns.trim().replace('/', "\\").trim_matches('\\').to_ascii_uppercase();
        let tail = norm.strip_prefix("ROOT\\").unwrap_or(&norm);
        match tail {
            "" | "ROOT" => Some(Self::Root),
            "CIMV2" => Some(Self::CimV2),
            "WMI" => Some(Self::Wmi),
            "DEFAULT" => Some(Self::Default),
            "STANDARDCIMV2" | "MICROSOFT\\WINDOWS\\STORAGE" => Some(Self::StandardCimV2),
            "SECURITYCENTER2" | "SECURITYCENTER" => Some(Self::SecurityCenter2),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Root => "ROOT",
            Self::CimV2 => "ROOT\\CIMV2",
            Self::Wmi => "ROOT\\WMI",
            Self::Default => "ROOT\\DEFAULT",
            Self::StandardCimV2 => "ROOT\\STANDARDCIMV2",
            Self::SecurityCenter2 => "ROOT\\SECURITYCENTER2",
        }
    }
}

/// One WMI object row (class name + ordered properties).
#[derive(Clone, Debug)]
pub struct WmiRow {
    pub class_name: String,
    pub namespace: WmiNamespace,
    pub props: Vec<WmiProperty>,
}

impl WmiRow {
    fn new(class_name: &str, namespace: WmiNamespace) -> Self {
        Self {
            class_name: class_name.to_string(),
            namespace,
            props: Vec::new(),
        }
    }

    fn push(&mut self, name: &str, cim_type: u32, value: WmiVal, is_key: bool) {
        self.props.push(WmiProperty {
            name: name.to_string(),
            cim_type,
            value,
            is_key,
        });
    }

    fn s(&mut self, name: &str, val: impl Into<String>) {
        self.push(name, CIM_STRING, WmiVal::String(val.into()), false);
    }

    fn s_key(&mut self, name: &str, val: impl Into<String>) {
        self.push(name, CIM_STRING, WmiVal::String(val.into()), true);
    }

    fn s_null(&mut self, name: &str) {
        self.push(name, CIM_STRING, WmiVal::Null, false);
    }

    fn dt(&mut self, name: &str, val: impl Into<String>) {
        self.push(name, CIM_DATETIME, WmiVal::DateTime(val.into()), false);
    }

    fn ref_key(&mut self, name: &str, val: impl Into<String>) {
        self.push(name, CIM_REFERENCE, WmiVal::Reference(val.into()), true);
    }

    fn b(&mut self, name: &str, val: bool) {
        self.push(name, CIM_BOOLEAN, WmiVal::Bool(val), false);
    }

    fn u8(&mut self, name: &str, val: u8) {
        self.push(name, CIM_UINT8, WmiVal::UInt8(val), false);
    }

    fn i16(&mut self, name: &str, val: i16) {
        self.push(name, CIM_SINT16, WmiVal::SInt16(val), false);
    }

    fn u16(&mut self, name: &str, val: u16) {
        self.push(name, CIM_UINT16, WmiVal::UInt16(val), false);
    }

    fn u32(&mut self, name: &str, val: u32) {
        self.push(name, CIM_UINT32, WmiVal::UInt32(val), false);
    }

    fn u32_key(&mut self, name: &str, val: u32) {
        self.push(name, CIM_UINT32, WmiVal::UInt32(val), true);
    }

    fn u64(&mut self, name: &str, val: u64) {
        self.push(name, CIM_UINT64, WmiVal::UInt64(val), false);
    }

    fn f32(&mut self, name: &str, val: f32) {
        self.push(name, CIM_REAL32, WmiVal::Real32(val), false);
    }

    fn s_arr(&mut self, name: &str, vals: Vec<String>) {
        self.push(name, CIM_STRING | CIM_FLAG_ARRAY, WmiVal::StringArray(vals), false);
    }

    fn u16_arr(&mut self, name: &str, vals: Vec<u16>) {
        self.push(name, CIM_UINT16 | CIM_FLAG_ARRAY, WmiVal::UInt16Array(vals), false);
    }

    fn u8_arr(&mut self, name: &str, vals: Vec<u8>) {
        self.push(name, CIM_UINT8 | CIM_FLAG_ARRAY, WmiVal::UInt8Array(vals), false);
    }
}

// ---------------------------------------------------------------------------
// Live host hardware & OS queries (macOS + iOS safe)
// ---------------------------------------------------------------------------

#[cfg(target_vendor = "apple")]
fn sysctl_str(name: &[u8]) -> Option<String> {
    let mut buf = [0u8; 256];
    let mut len = buf.len();
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && len > 1 {
        let slice = buf[..len.min(buf.len())].split(|&b| b == 0).next().unwrap_or(&[]);
        let s = String::from_utf8_lossy(slice).trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

#[cfg(target_vendor = "apple")]
fn sysctl_u32(name: &[u8]) -> Option<u32> {
    let mut val: u32 = 0;
    let mut len = std::mem::size_of::<u32>();
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            &mut val as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0).then_some(val)
}

#[cfg(target_vendor = "apple")]
fn sysctl_u64(name: &[u8]) -> Option<u64> {
    let mut val: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            &mut val as *mut u64 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0).then_some(val)
}

pub fn query_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let trimmed = buf.split(|&b| b == 0).next().unwrap_or(&[]);
        let s = String::from_utf8_lossy(trimmed).trim().to_string();
        if !s.is_empty() {
            let short = s.split('.').next().unwrap_or(&s);
            return short.to_ascii_uppercase();
        }
    }
    "APPLE-SILICON".to_string()
}

fn query_cpu_brand() -> String {
    #[cfg(target_vendor = "apple")]
    {
        if let Some(s) = sysctl_str(b"machdep.cpu.brand_string\0") {
            return s;
        }
        if let Some(m) = sysctl_str(b"hw.model\0") {
            return format!("Apple Silicon ({m})");
        }
    }
    "Apple Silicon".to_string()
}

fn query_hw_model() -> String {
    #[cfg(target_vendor = "apple")]
    {
        if let Some(m) = sysctl_str(b"hw.model\0") {
            return m;
        }
    }
    "AppleSilicon".to_string()
}

fn query_os_version_str() -> String {
    #[cfg(target_vendor = "apple")]
    {
        if let Some(v) = sysctl_str(b"kern.osproductversion\0") {
            return v;
        }
    }
    "15.0".to_string()
}

fn query_core_counts() -> (u32, u32) {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    #[cfg(target_vendor = "apple")]
    {
        let phys = sysctl_u32(b"hw.physicalcpu\0").unwrap_or(logical);
        let logi = sysctl_u32(b"hw.logicalcpu\0").unwrap_or(logical);
        return (phys.max(1), logi.max(1));
    }
    #[cfg(not(target_vendor = "apple"))]
    (logical.max(1), logical.max(1))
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

fn query_disk_space_bytes() -> (u64, u64) {
    let host_root = crate::path::to_host("C:\\")
        .filter(|p| p.exists())
        .unwrap_or_else(|| std::path::PathBuf::from("/"));
    let Ok(cpath) = std::ffi::CString::new(host_root.to_string_lossy().as_bytes()) else {
        return (512 * 1024 * 1024 * 1024, 256 * 1024 * 1024 * 1024);
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc == 0 {
        let frsize = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
        let total = (st.f_blocks as u64).saturating_mul(frsize);
        let free = (st.f_bavail as u64).saturating_mul(frsize);
        if total > 0 {
            return (total, free);
        }
    }
    (512 * 1024 * 1024 * 1024, 256 * 1024 * 1024 * 1024)
}

fn deterministic_uuid(tag: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tag.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    let d1 = (h >> 32) as u32;
    let d2 = ((h >> 16) & 0xFFFF) as u16;
    let d3 = 0x4000 | ((h & 0x0FFF) as u16);
    let mut h2 = h.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_1234_5678;
    h2 ^= h2 >> 33;
    let b = h2.to_be_bytes();
    format!(
        "{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        (b[0] & 0x3F) | 0x80,
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7]
    )
}

fn cim_datetime_from_unix(secs: libc::time_t) -> (String, i16) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    let tz_mins = (tm.tm_gmtoff / 60) as i16;
    let sign = if tz_mins >= 0 { '+' } else { '-' };
    let abs_tz = tz_mins.unsigned_abs();
    let s = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}.000000{}{:03}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        sign,
        abs_tz
    );
    (s, tz_mins)
}

fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "User".to_string())
}

// ---------------------------------------------------------------------------
// Live Network Adapter Discovery (POSIX getifaddrs, macOS + iOS safe)
// ---------------------------------------------------------------------------

struct NetIface {
    index: u32,
    name: String,
    mac: Option<String>,
    ipv4: Vec<String>,
    masks: Vec<String>,
    is_up: bool,
    is_loopback: bool,
}

fn query_network_interfaces() -> Vec<NetIface> {
    let mut by_name: Vec<NetIface> = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        return by_name;
    }

    let mut cur = ifap;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() {
            let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .into_owned();
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0 && (flags & libc::IFF_RUNNING) != 0;
            let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;

            let pos = if let Some(idx) = by_name.iter().position(|x| x.name == name) {
                idx
            } else {
                let idx = by_name.len();
                by_name.push(NetIface {
                    index: (idx + 1) as u32,
                    name,
                    mac: None,
                    ipv4: Vec::new(),
                    masks: Vec::new(),
                    is_up,
                    is_loopback,
                });
                idx
            };

            if !ifa.ifa_addr.is_null() {
                let sa_family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
                if sa_family == libc::AF_INET {
                    let sin = unsafe { std::ptr::read_unaligned(ifa.ifa_addr as *const libc::sockaddr_in) };
                    let ip_bytes = sin.sin_addr.s_addr.to_ne_bytes();
                    let ip = format!("{}.{}.{}.{}", ip_bytes[0], ip_bytes[1], ip_bytes[2], ip_bytes[3]);
                    if !by_name[pos].ipv4.contains(&ip) {
                        by_name[pos].ipv4.push(ip);
                        let mask = if !ifa.ifa_netmask.is_null() {
                            let sm = unsafe { std::ptr::read_unaligned(ifa.ifa_netmask as *const libc::sockaddr_in) };
                            let mb = sm.sin_addr.s_addr.to_ne_bytes();
                            format!("{}.{}.{}.{}", mb[0], mb[1], mb[2], mb[3])
                        } else {
                            "255.255.255.0".to_string()
                        };
                        by_name[pos].masks.push(mask);
                    }
                } else if sa_family == libc::AF_LINK {
                    #[cfg(target_vendor = "apple")]
                    {
                        let sa = ifa.ifa_addr as *const u8;
                        let sa_len = unsafe { (*ifa.ifa_addr).sa_len as usize };
                        if sa_len >= 8 {
                            let nlen = unsafe { sa.add(5).read_unaligned() as usize };
                            let alen = unsafe { sa.add(6).read_unaligned() as usize };
                            if alen == 6 && 8 + nlen + alen <= sa_len {
                                let mut mac_b = [0u8; 6];
                                unsafe {
                                    std::ptr::copy_nonoverlapping(sa.add(8 + nlen), mac_b.as_mut_ptr(), 6);
                                }
                                if mac_b.iter().any(|&x| x != 0) {
                                    by_name[pos].mac = Some(format!(
                                        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                                        mac_b[0], mac_b[1], mac_b[2], mac_b[3], mac_b[4], mac_b[5]
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        cur = ifa.ifa_next;
    }

    unsafe {
        libc::freeifaddrs(ifap);
    }

    // Prefer physical/active non-loopback interfaces first; keep loopback only if nothing else exists.
    let non_lo: Vec<NetIface> = by_name
        .into_iter()
        .filter(|n| !n.is_loopback && (n.mac.is_some() || !n.ipv4.is_empty()))
        .collect();
    if non_lo.is_empty() {
        vec![NetIface {
            index: 1,
            name: "en0".to_string(),
            mac: Some("02:00:00:00:00:01".to_string()),
            ipv4: vec!["127.0.0.1".to_string()],
            masks: vec!["255.0.0.0".to_string()],
            is_up: true,
            is_loopback: false,
        }]
    } else {
        non_lo
    }
}

// ---------------------------------------------------------------------------
// Table Builders
// ---------------------------------------------------------------------------

fn build_operating_system(ns: WmiNamespace) -> Vec<WmiRow> {
    let hostname = query_hostname();
    let total_bytes = mtl::physical_memory();
    let total_kb = (total_bytes / 1024).max(1);
    let free_kb = total_kb / 2;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let (local_dt, tz_mins) = cim_datetime_from_unix(now_secs);
    let (boot_dt, _) = cim_datetime_from_unix(now_secs.saturating_sub(3600));
    let user = current_username();

    let mut r = WmiRow::new("Win32_OperatingSystem", ns);
    r.s("BootDevice", "\\Device\\HarddiskVolume1");
    r.s("BuildNumber", "19045");
    r.s("BuildType", "Multiprocessor Free");
    r.s("Caption", "Microsoft Windows 10 Pro");
    r.s("CodeSet", "1252");
    r.s("CountryCode", "1");
    r.s("CSDVersion", "");
    r.s("CSName", &hostname);
    r.i16("CurrentTimeZone", tz_mins);
    r.u64("FreePhysicalMemory", free_kb);
    r.u64("FreeVirtualMemory", free_kb.saturating_mul(2));
    r.dt("InstallDate", "20240101000000.000000+000");
    r.dt("LastBootUpTime", boot_dt);
    r.dt("LocalDateTime", local_dt);
    r.s("Locale", "0409");
    r.s("Manufacturer", "Microsoft Corporation");
    r.s_key("Name", "Microsoft Windows 10 Pro|C:\\Windows|\\Device\\Harddisk0\\Partition1");
    r.u32("OperatingSystemSKU", 48); // PRODUCT_PROFESSIONAL
    r.s("Organization", "");
    r.s("OSArchitecture", "64-bit");
    r.u32("OSLanguage", 1033);
    r.u32("OSProductSuite", 256);
    r.u16("OSType", 18); // WINNT
    r.b("Primary", true);
    r.u32("ProductType", 1); // Work Station
    r.s("RegisteredUser", user);
    r.s("SerialNumber", "00330-80000-00000-AA001");
    r.u16("ServicePackMajorVersion", 0);
    r.u16("ServicePackMinorVersion", 0);
    r.s("Status", "OK");
    r.u32("SuiteMask", 272);
    r.s("SystemDirectory", "C:\\Windows\\System32");
    r.s("SystemDrive", "C:");
    r.u64("TotalVirtualMemorySize", total_kb.saturating_mul(2));
    r.u64("TotalVisibleMemorySize", total_kb);
    r.s("Version", "10.0.19045");
    r.s("WindowsDirectory", "C:\\Windows");
    vec![r]
}

fn build_processor(ns: WmiNamespace) -> Vec<WmiRow> {
    let brand = query_cpu_brand();
    let (phys_cores, logical_cores) = query_core_counts();
    let max_mhz = 3200u32;
    let proc_id = format!("{:016X}", 0x0FAB_FBFF_000A_0671u64);

    let mut r = WmiRow::new("Win32_Processor", ns);
    r.u16("AddressWidth", 64);
    r.u16("Architecture", 9); // PROCESSOR_ARCHITECTURE_AMD64
    r.s("Caption", "Intel64 Family 6 Model 167 Stepping 1");
    r.u16("CpuStatus", 1);
    r.u32("CurrentClockSpeed", max_mhz);
    r.u16("CurrentVoltage", 12);
    r.u16("DataWidth", 64);
    r.s("Description", "Intel64 Family 6 Model 167 Stepping 1");
    r.s_key("DeviceID", "CPU0");
    r.u32("ExtClock", 100);
    r.u16("Family", 179);
    r.u16("Level", 6);
    r.s("Manufacturer", "Apple Inc.");
    r.u32("MaxClockSpeed", max_mhz);
    r.s("Name", &brand);
    r.u32("NumberOfCores", phys_cores);
    r.u32("NumberOfLogicalProcessors", logical_cores);
    r.s("ProcessorId", proc_id);
    r.u16("ProcessorType", 3); // Central Processor
    r.u16("Revision", 1);
    r.s("Status", "OK");
    r.s_null("UniqueId");
    r.s("Version", "");
    vec![r]
}

fn build_video_controller(ns: WmiNamespace) -> Vec<WmiRow> {
    let mtl_dev = mtl::device();
    let gpu_name = mtl_dev
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "Apple Silicon Metal GPU".to_string());
    let vram_bytes = mtl_dev
        .map(|d| d.reported_vram())
        .unwrap_or_else(mtl::physical_memory);
    let adapter_ram = vram_bytes.min(u32::MAX as u64) as u32;
    let dev_id = mtl_dev.map(|d| d.pci_device_id()).unwrap_or(0x0001);
    let (w, h, hz) = query_display_mode();
    let hostname = query_hostname();
    let vendor_id = crate::dxgi::adapter::reported_vendor_id();
    let vendor_name = crate::dxgi::adapter::reported_vendor_name();
    let pnp = format!(
        "PCI\\VEN_{vendor_id:04X}&DEV_{dev_id:04X}&SUBSYS_{SUBSYS_APPLE:08X}&REV_{REVISION_APPLE:02X}\\0000"
    );

    let mut r = WmiRow::new("Win32_VideoController", ns);
    r.s("AdapterCompatibility", vendor_name);
    r.s("AdapterDACType", "Integrated RAMDAC");
    r.u32("AdapterRAM", adapter_ram);
    r.u16("Availability", 3); // Running/Full Power
    r.s("Caption", &gpu_name);
    r.u32("ConfigManagerErrorCode", 0);
    r.b("ConfigManagerUserConfig", false);
    r.s("CreationClassName", "Win32_VideoController");
    r.u32("CurrentBitsPerPixel", 32);
    r.u32("CurrentHorizontalResolution", w);
    r.u64("CurrentNumberOfColors", 4_294_967_296);
    r.u32("CurrentRefreshRate", hz);
    r.u16("CurrentScanMode", 4); // Noninterlaced
    r.u32("CurrentVerticalResolution", h);
    r.s("Description", &gpu_name);
    r.s_key("DeviceID", "VideoController1");
    r.dt("DriverDate", "20260101000000.000000-000");
    r.s("DriverVersion", crate::dxgi::adapter::reported_driver_version_str());
    r.s("InstalledDisplayDrivers", "applemetal.dll");
    r.u32("MaxRefreshRate", hz);
    r.u32("MinRefreshRate", 60);
    r.b("Monochrome", false);
    r.s("Name", &gpu_name);
    r.u16("NumberOfColorPlanes", 1);
    r.s("PNPDeviceID", pnp);
    r.b("PowerManagementSupported", false);
    r.s("Status", "OK");
    r.u16("StatusInfo", 3);
    r.s("SystemCreationClassName", "Win32_ComputerSystem");
    r.s("SystemName", hostname);
    r.u16("VideoArchitecture", 5); // VGA
    r.u16("VideoMemoryType", 2); // Unknown / Unified
    r.s("VideoModeDescription", format!("{w} x {h} x 4294967296 colors"));
    r.s("VideoProcessor", &gpu_name);
    vec![r]
}

fn build_computer_system(ns: WmiNamespace) -> Vec<WmiRow> {
    let hostname = query_hostname();
    let model = query_hw_model();
    let (_, logical_cores) = query_core_counts();
    let total_mem = mtl::physical_memory();
    let user = format!("{hostname}\\{}", current_username());

    let mut r = WmiRow::new("Win32_ComputerSystem", ns);
    r.s("Description", "AT/AT COMPATIBLE");
    r.s("Domain", "WORKGROUP");
    r.u16("DomainRole", 0); // Standalone Workstation
    r.b("HypervisorPresent", false);
    r.s("Manufacturer", "Apple Inc.");
    r.s("Model", model);
    r.s_key("Name", hostname);
    r.u32("NumberOfLogicalProcessors", logical_cores);
    r.u32("NumberOfProcessors", 1);
    r.s("SystemType", "x64-based PC");
    r.u64("TotalPhysicalMemory", total_mem);
    r.s("UserName", user);
    vec![r]
}

fn build_computer_system_product(ns: WmiNamespace) -> Vec<WmiRow> {
    let model = query_hw_model();
    let host = query_hostname();
    let uuid = deterministic_uuid(&format!("csp:{host}:{model}"));
    let mut r = WmiRow::new("Win32_ComputerSystemProduct", ns);
    r.s_key("IdentifyingNumber", "APPLESILICON-0001");
    r.s_key("Name", &model);
    r.s("SKUNumber", "APPLE");
    r.s("UUID", uuid);
    r.s("Vendor", "Apple Inc.");
    r.s_key("Version", "1.0");
    vec![r]
}

fn build_physical_memory(ns: WmiNamespace) -> Vec<WmiRow> {
    let total_mem = mtl::physical_memory();
    let mut r = WmiRow::new("Win32_PhysicalMemory", ns);
    r.s("BankLabel", "BANK 0");
    r.u64("Capacity", total_mem);
    r.s("Caption", "Physical Memory");
    r.u32("ConfiguredClockSpeed", 6400);
    r.s("DeviceLocator", "Unified Memory 0");
    r.u16("FormFactor", 8); // DIMM
    r.s("Manufacturer", "Apple Inc.");
    r.u16("MemoryType", 26); // DDR4/LPDDR5
    r.s("PartNumber", "APPLE-UNIFIED-MEM");
    r.s("SerialNumber", "00000001");
    r.u32("Speed", 6400);
    r.s_key("Tag", "Physical Memory 0");
    vec![r]
}

fn build_physical_memory_array(ns: WmiNamespace) -> Vec<WmiRow> {
    let total_kb = mtl::physical_memory() / 1024;
    let mut r = WmiRow::new("Win32_PhysicalMemoryArray", ns);
    r.s("Caption", "Physical Memory Array");
    r.u32("MaxCapacity", total_kb.min(u32::MAX as u64) as u32);
    r.u64("MaxCapacityEx", total_kb);
    r.s("Model", "Apple Unified Memory");
    r.s("Name", "Physical Memory Array");
    r.s("Status", "OK");
    vec![r]
}

fn build_baseboard(ns: WmiNamespace) -> Vec<WmiRow> {
    let model = query_hw_model();
    let host = query_hostname();
    let uuid = deterministic_uuid(&format!("bb:{host}:{model}"));
    let serial = uuid.get(..12).unwrap_or(&uuid).to_string();
    let mut r = WmiRow::new("Win32_BaseBoard", ns);
    r.s("Manufacturer", "Apple Inc.");
    r.s("Model", &model);
    r.s("Name", "Base Board");
    r.s("Product", &model);
    r.s("SerialNumber", serial);
    r.s_key("Tag", "Base Board");
    r.s("Version", "1.0");
    vec![r]
}

fn build_bios(ns: WmiNamespace) -> Vec<WmiRow> {
    let os_ver = query_os_version_str();
    let host = query_hostname();
    let uuid = deterministic_uuid(&format!("bios:{host}"));
    let serial = uuid.get(..12).unwrap_or(&uuid).to_string();
    let mut r = WmiRow::new("Win32_BIOS", ns);
    r.s("CurrentLanguage", "en|US|iso8859-1");
    r.s("Description", "Apple Boot ROM");
    r.u8("EmbeddedControllerMajorVersion", 1);
    r.u8("EmbeddedControllerMinorVersion", 0);
    r.s_null("IdentificationCode");
    r.s("Manufacturer", "Apple Inc.");
    r.s("Name", "Apple Boot ROM");
    r.dt("ReleaseDate", "20260101000000.000000+000");
    r.s("SerialNumber", serial);
    r.s("SMBIOSBIOSVersion", format!("Apple-iBoot-{os_ver}"));
    r.u16("SMBIOSMajorVersion", 3);
    r.u16("SMBIOSMinorVersion", 3);
    r.s("Status", "OK");
    r.u8("SystemBiosMajorVersion", 1);
    r.u8("SystemBiosMinorVersion", 0);
    r.s_key("Version", format!("APPLE  - {os_ver}"));
    vec![r]
}

fn build_logical_disk(ns: WmiNamespace) -> Vec<WmiRow> {
    let (total, free) = query_disk_space_bytes();
    let mut r = WmiRow::new("Win32_LogicalDisk", ns);
    r.s("Caption", "C:");
    r.s_key("DeviceID", "C:");
    r.u32("DriveType", 3); // DRIVE_FIXED
    r.s("FileSystem", "NTFS");
    r.u64("FreeSpace", free);
    r.s("Name", "C:");
    r.u64("Size", total);
    r.s("VolumeName", "System");
    r.s("VolumeSerialNumber", "A1B2C3D4");
    vec![r]
}

fn build_disk_drive(ns: WmiNamespace) -> Vec<WmiRow> {
    let (total, _) = query_disk_space_bytes();
    let uuid = deterministic_uuid("disk:0");
    let serial = uuid.get(..16).unwrap_or(&uuid).to_string();
    let mut r = WmiRow::new("Win32_DiskDrive", ns);
    r.s("Caption", "APPLE SSD NVMe");
    r.s_key("DeviceID", "\\\\.\\PHYSICALDRIVE0");
    r.u32("Index", 0);
    r.s("InterfaceType", "NVMe");
    r.s("Manufacturer", "(Standard disk drives)");
    r.s("MediaType", "Fixed hard disk media");
    r.s("Model", "APPLE SSD NVMe");
    r.s("Name", "\\\\.\\PHYSICALDRIVE0");
    r.s("PNPDeviceID", "SCSI\\DISK&VEN_APPLE&PROD_SSD\\0000");
    r.s("SerialNumber", serial);
    r.u32("Signature", 0xA1B2_C3D4);
    r.u64("Size", total);
    r.u32("TotalHeads", 255);
    vec![r]
}

fn build_disk_partition(ns: WmiNamespace) -> Vec<WmiRow> {
    let (total, _) = query_disk_space_bytes();
    let mut r = WmiRow::new("Win32_DiskPartition", ns);
    r.b("Bootable", true);
    r.b("BootPartition", true);
    r.s_key("DeviceID", "Disk #0, Partition #0");
    r.u32("DiskIndex", 0);
    r.u32("Index", 0);
    r.s("PNPDeviceID", "Disk #0, Partition #0");
    r.u64("Size", total);
    r.u64("StartingOffset", 1_048_576);
    r.s("Type", "Installable File System");
    vec![r]
}

fn build_disk_drive_to_partition(ns: WmiNamespace) -> Vec<WmiRow> {
    let host = query_hostname();
    let mut r = WmiRow::new("Win32_DiskDriveToDiskPartition", ns);
    r.ref_key(
        "Antecedent",
        format!("\\\\{host}\\ROOT\\CIMV2:Win32_DiskDrive.DeviceID=\"\\\\\\\\.\\\\PHYSICALDRIVE0\""),
    );
    r.ref_key(
        "Dependent",
        format!("\\\\{host}\\ROOT\\CIMV2:Win32_DiskPartition.DeviceID=\"Disk #0, Partition #0\""),
    );
    vec![r]
}

fn build_logical_disk_to_partition(ns: WmiNamespace) -> Vec<WmiRow> {
    let host = query_hostname();
    let mut r = WmiRow::new("Win32_LogicalDiskToPartition", ns);
    r.ref_key(
        "Antecedent",
        format!("\\\\{host}\\ROOT\\CIMV2:Win32_DiskPartition.DeviceID=\"Disk #0, Partition #0\""),
    );
    r.ref_key(
        "Dependent",
        format!("\\\\{host}\\ROOT\\CIMV2:Win32_LogicalDisk.DeviceID=\"C:\""),
    );
    vec![r]
}

fn build_physical_media(ns: WmiNamespace) -> Vec<WmiRow> {
    let uuid = deterministic_uuid("disk:0");
    let serial = uuid.get(..16).unwrap_or(&uuid).to_string();
    let mut r = WmiRow::new("Win32_PhysicalMedia", ns);
    r.s("SerialNumber", serial);
    r.s_key("Tag", "\\\\.\\PHYSICALDRIVE0");
    vec![r]
}

fn build_volume(ns: WmiNamespace) -> Vec<WmiRow> {
    let mut r = WmiRow::new("Win32_Volume", ns);
    r.s_key("DeviceID", "\\\\?\\Volume{00000000-0000-0000-0000-000000000001}\\");
    r.s("DriveLetter", "C:");
    vec![r]
}

fn build_network_adapters(ns: WmiNamespace) -> Vec<WmiRow> {
    let ifaces = query_network_interfaces();
    ifaces
        .into_iter()
        .map(|ni| {
            let guid_s = format!("{{{}}}", deterministic_uuid(&format!("net:{}", ni.name)));
            let mut r = WmiRow::new("Win32_NetworkAdapter", ns);
            r.s("AdapterType", "Ethernet 802.3");
            r.u16("AdapterTypeID", 0);
            r.s("Description", format!("Apple Network Adapter ({})", ni.name));
            r.s_key("DeviceID", ni.index.to_string());
            r.s("GUID", guid_s);
            r.u32("Index", ni.index);
            r.u32("InterfaceIndex", ni.index);
            if let Some(mac) = ni.mac {
                r.s("MACAddress", mac);
            } else {
                r.s_null("MACAddress");
            }
            r.s("Manufacturer", "Apple Inc.");
            r.s("Name", format!("Apple Network Adapter ({})", ni.name));
            r.s("NetConnectionID", &ni.name);
            r.u16("NetConnectionStatus", if ni.is_up { 2 } else { 7 });
            r.b("NetEnabled", ni.is_up);
            r.b("PhysicalAdapter", true);
            r.s("PNPDeviceID", format!("PCI\\VEN_106B&DEV_0001\\{}", ni.index));
            r.s("ServiceName", &ni.name);
            r.u64("Speed", 1_000_000_000);
            r
        })
        .collect()
}

fn build_network_adapter_configs(ns: WmiNamespace) -> Vec<WmiRow> {
    let ifaces = query_network_interfaces();
    let host = query_hostname();
    ifaces
        .into_iter()
        .map(|ni| {
            let guid_s = format!("{{{}}}", deterministic_uuid(&format!("net:{}", ni.name)));
            let ip_enabled = !ni.ipv4.is_empty();
            let mut r = WmiRow::new("Win32_NetworkAdapterConfiguration", ns);
            r.s_arr("DefaultIPGateway", vec![]);
            r.s("Description", format!("Apple Network Adapter ({})", ni.name));
            r.b("DHCPEnabled", true);
            r.s("DNSDomain", "");
            r.s("DNSHostName", &host);
            r.s_arr("DNSServerSearchOrder", vec![]);
            r.u32_key("Index", ni.index);
            r.s_arr("IPAddress", ni.ipv4);
            r.u32("IPConnectionMetric", 25);
            r.b("IPEnabled", ip_enabled);
            r.s_arr("IPSubnet", ni.masks);
            if let Some(mac) = ni.mac {
                r.s("MACAddress", mac);
            } else {
                r.s_null("MACAddress");
            }
            r.s("SettingID", guid_s);
            r
        })
        .collect()
}

fn build_sound_devices(ns: WmiNamespace) -> Vec<WmiRow> {
    let outs = audio_backend::output_devices();
    if outs.is_empty() {
        let mut r = WmiRow::new("Win32_SoundDevice", ns);
        r.s("Caption", "Apple CoreAudio Output");
        r.s_key("DeviceID", "COREAUDIO\\DEFAULT");
        r.s("Manufacturer", "Apple Inc.");
        r.s("Name", "Apple CoreAudio Output");
        r.s("PNPDeviceID", "COREAUDIO\\DEFAULT");
        r.s("ProductName", "Apple CoreAudio Output");
        r.s("Status", "OK");
        r.u16("StatusInfo", 3);
        return vec![r];
    }
    outs.into_iter()
        .enumerate()
        .map(|(i, d)| {
            let dev_id = format!("COREAUDIO\\{}", if d.uid.is_empty() { i.to_string() } else { d.uid.clone() });
            let mut r = WmiRow::new("Win32_SoundDevice", ns);
            r.s("Caption", &d.name);
            r.s_key("DeviceID", &dev_id);
            r.s("Manufacturer", "Apple Inc.");
            r.s("Name", &d.name);
            r.s("PNPDeviceID", &dev_id);
            r.s("ProductName", &d.name);
            r.s("Status", "OK");
            r.u16("StatusInfo", 3);
            r
        })
        .collect()
}

fn build_processes(ns: WmiNamespace) -> Vec<WmiRow> {
    let pid = std::process::id();
    let ppid = unsafe { libc::getppid() as u32 };
    let exe_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "port-runner.exe".to_string());
    let win_exe = format!("C:\\{exe_path}");
    let cmdline = std::env::args().collect::<Vec<_>>().join(" ");

    let mut r = WmiRow::new("Win32_Process", ns);
    r.s("Caption", &exe_path);
    r.s("CommandLine", if cmdline.is_empty() { win_exe.clone() } else { cmdline });
    r.s("Description", &exe_path);
    r.s("ExecutablePath", &win_exe);
    r.s_key("Handle", pid.to_string());
    r.s("Name", &exe_path);
    r.u32("ParentProcessId", ppid);
    r.u32("ProcessId", pid);
    r.u32("ThreadCount", 4);
    r.u64("WorkingSetSize", 64 * 1024 * 1024);
    vec![r]
}

fn build_desktop_monitor(ns: WmiNamespace) -> Vec<WmiRow> {
    let (w, h, _) = query_display_mode();
    let mut r = WmiRow::new("Win32_DesktopMonitor", ns);
    r.s_key("DeviceID", "DesktopMonitor1");
    r.s("Name", "Apple Built-in Display");
    r.s("MonitorType", "Apple Built-in Display");
    r.s("MonitorManufacturer", "Apple Inc.");
    r.u32("PixelsPerXLogicalInch", 96);
    r.u32("PixelsPerYLogicalInch", 96);
    r.u32("ScreenWidth", w);
    r.u32("ScreenHeight", h);
    r.s("Status", "OK");
    vec![r]
}

fn build_display_controller_config(ns: WmiNamespace) -> Vec<WmiRow> {
    let (w, h, _) = query_display_mode();
    let mut r = WmiRow::new("Win32_DisplayControllerConfiguration", ns);
    r.u32("BitsPerPixel", 32);
    r.s("Caption", "Apple Display Configuration");
    r.u32("HorizontalResolution", w);
    r.s_key("Name", "Apple Display Configuration");
    r.u32("VerticalResolution", h);
    vec![r]
}

fn build_local_time(ns: WmiNamespace) -> Vec<WmiRow> {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&now_secs, &mut tm);
    }
    let month = (tm.tm_mon + 1).max(1) as u32;
    let day = tm.tm_mday.max(1) as u32;
    let mut r = WmiRow::new("Win32_LocalTime", ns);
    r.u32("Day", day);
    r.u32("DayOfWeek", tm.tm_wday.max(0) as u32);
    r.u32("Hour", tm.tm_hour.max(0) as u32);
    r.u32("Milliseconds", 0);
    r.u32("Minute", tm.tm_min.max(0) as u32);
    r.u32("Month", month);
    r.u32("Quarter", (month - 1) / 3 + 1);
    r.u32("Second", tm.tm_sec.max(0) as u32);
    r.u32("WeekInMonth", (day - 1) / 7 + 1);
    r.u32("Year", (tm.tm_year + 1900).max(1970) as u32);
    vec![r]
}

fn build_system_enclosure(ns: WmiNamespace) -> Vec<WmiRow> {
    let model = query_hw_model();
    let chassis = if model.contains("Book") { 9u16 } else { 3u16 }; // 9=Laptop, 3=Desktop
    let uuid = deterministic_uuid(&format!("enc:{model}"));
    let serial = uuid.get(..12).unwrap_or(&uuid).to_string();
    let mut r = WmiRow::new("Win32_SystemEnclosure", ns);
    r.s("Caption", "System Enclosure");
    r.u16_arr("ChassisTypes", vec![chassis]);
    r.s("Description", "System Enclosure");
    r.b("LockPresent", false);
    r.s("Manufacturer", "Apple Inc.");
    r.s("Name", "System Enclosure");
    r.s("SerialNumber", serial);
    r.s_key("Tag", "System Enclosure 0");
    vec![r]
}

fn build_cache_memory(ns: WmiNamespace) -> Vec<WmiRow> {
    #[cfg(target_vendor = "apple")]
    let l1_kb = (sysctl_u64(b"hw.l1dcachesize\0").unwrap_or(131_072) / 1024) as u32;
    #[cfg(not(target_vendor = "apple"))]
    let l1_kb = 128u32;
    #[cfg(target_vendor = "apple")]
    let l2_kb = (sysctl_u64(b"hw.l2cachesize\0").unwrap_or(4_194_304) / 1024) as u32;
    #[cfg(not(target_vendor = "apple"))]
    let l2_kb = 4096u32;

    let mut l1 = WmiRow::new("Win32_CacheMemory", ns);
    l1.u64("BlockSize", 1024);
    l1.u32("CacheSpeed", 0);
    l1.u16("CacheType", 4); // Data
    l1.s_key("DeviceID", "Cache Memory 0");
    l1.u32("InstalledSize", l1_kb);
    l1.u16("Level", 3); // L1
    l1.u32("MaxCacheSize", l1_kb);
    l1.u64("NumberOfBlocks", l1_kb as u64);
    l1.s("Status", "OK");

    let mut l2 = WmiRow::new("Win32_CacheMemory", ns);
    l2.u64("BlockSize", 1024);
    l2.u32("CacheSpeed", 0);
    l2.u16("CacheType", 5); // Unified
    l2.s_key("DeviceID", "Cache Memory 1");
    l2.u32("InstalledSize", l2_kb);
    l2.u16("Level", 4); // L2
    l2.u32("MaxCacheSize", l2_kb);
    l2.u64("NumberOfBlocks", l2_kb as u64);
    l2.s("Status", "OK");

    vec![l1, l2]
}

fn build_services(ns: WmiNamespace) -> Vec<WmiRow> {
    let host = query_hostname();
    let mut r = WmiRow::new("Win32_Service", ns);
    r.b("AcceptPause", false);
    r.b("AcceptStop", true);
    r.s("Description", "Windows Management Instrumentation");
    r.s("DisplayName", "Windows Management Instrumentation");
    r.s_key("Name", "Winmgmt");
    r.s("PathName", "C:\\Windows\\System32\\svchost.exe -k netsvcs");
    r.u32("ProcessId", std::process::id());
    r.s("ServiceType", "Share Process");
    r.s("StartMode", "Auto");
    r.s("StartName", "LocalSystem");
    r.s("State", "Running");
    r.s("SystemName", host);
    vec![r]
}

fn build_software_licensing(ns: WmiNamespace) -> Vec<WmiRow> {
    let mut r = WmiRow::new("SoftwareLicensingProduct", ns);
    r.s("ApplicationId", "55c92734-d682-4d71-983e-d6ec3f16059f");
    r.b("LicenseIsAddon", false);
    r.u32("LicenseStatus", 1); // Licensed
    r.s("PartialProductKey", "3V66T");
    vec![r]
}

fn build_winsat(ns: WmiNamespace) -> Vec<WmiRow> {
    let mut r = WmiRow::new("Win32_WinSAT", ns);
    r.f32("CPUScore", 9.5);
    r.f32("D3DScore", 9.9);
    r.f32("DiskScore", 9.5);
    r.f32("GraphicsScore", 9.9);
    r.f32("MemoryScore", 9.5);
    r.s_key("TimeTaken", "MostRecentAssessment");
    r.u32("WinSATAssessmentState", 1);
    r.f32("WinSPRLevel", 9.5);
    vec![r]
}

fn build_raw_smbios_tables(ns: WmiNamespace) -> Vec<WmiRow> {
    // Minimal well-formed SMBIOS Type 0 (BIOS) + Type 1 (System) + Type 127 (End) table.
    let mut blob = Vec::new();
    // Type 0 header (18 bytes) + 3 strings + double NUL
    blob.extend_from_slice(&[0u8, 18, 0, 0, 1, 2, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    blob.extend_from_slice(b"Apple Inc.\0Apple Boot ROM\001/01/2026\0\0");
    // Type 127 End-of-table (4 bytes) + double NUL
    blob.extend_from_slice(&[127u8, 4, 1, 0, 0, 0]);

    let mut r = WmiRow::new("MSSmBios_RawSMBiosTables", ns);
    r.b("Active", true);
    r.u8("DmiRevision", 3);
    r.s_key("InstanceName", "SMBiosData");
    r.u32("Size", blob.len() as u32);
    r.u8_arr("SMBiosData", blob);
    r.u8("SmbiosMajorVersion", 3);
    r.u8("SmbiosMinorVersion", 3);
    r.b("Used20CallingMethod", false);
    vec![r]
}

/// Look up all rows for `class_name` in `namespace`. Returns `None` if the class is unknown.
pub fn query_table_rows(ns: WmiNamespace, class_name: &str) -> Option<Vec<WmiRow>> {
    let lower = class_name.trim().to_ascii_lowercase();
    let rows = match lower.as_str() {
        "win32_operatingsystem" => build_operating_system(ns),
        "win32_processor" => build_processor(ns),
        "win32_videocontroller" => build_video_controller(ns),
        "win32_computersystem" => build_computer_system(ns),
        "win32_computersystemproduct" => build_computer_system_product(ns),
        "win32_physicalmemory" => build_physical_memory(ns),
        "win32_physicalmemoryarray" => build_physical_memory_array(ns),
        "win32_baseboard" => build_baseboard(ns),
        "win32_bios" => build_bios(ns),
        "win32_logicaldisk" => build_logical_disk(ns),
        "win32_diskdrive" => build_disk_drive(ns),
        "win32_diskpartition" => build_disk_partition(ns),
        "win32_diskdrivetodiskpartition" => build_disk_drive_to_partition(ns),
        "win32_logicaldisktopartition" => build_logical_disk_to_partition(ns),
        "win32_physicalmedia" => build_physical_media(ns),
        "win32_volume" => build_volume(ns),
        "win32_networkadapter" => build_network_adapters(ns),
        "win32_networkadapterconfiguration" => build_network_adapter_configs(ns),
        "win32_sounddevice" => build_sound_devices(ns),
        "win32_process" => build_processes(ns),
        "win32_desktopmonitor" => build_desktop_monitor(ns),
        "win32_displaycontrollerconfiguration" => build_display_controller_config(ns),
        "win32_localtime" => build_local_time(ns),
        "win32_systemenclosure" => build_system_enclosure(ns),
        "win32_cachememory" => build_cache_memory(ns),
        "win32_service" => build_services(ns),
        "win32_quickfixengineering" => Vec::new(),
        "softwarelicensingproduct" => build_software_licensing(ns),
        "win32_winsat" => build_winsat(ns),
        "mssmbios_rawsmbiostables" => build_raw_smbios_tables(ns),
        "win32_cdromdrive" | "win32_pnpentity" | "win32_printer" | "win32_pagefileusage"
        | "antivirusproduct" | "firewallproduct" => Vec::new(),
        _ => return None,
    };
    Some(rows)
}

/// Return known class names for `CreateClassEnum` when `superclass` is empty.
pub fn known_class_names(ns: WmiNamespace) -> &'static [&'static str] {
    match ns {
        WmiNamespace::Wmi => &["MSSmBios_RawSMBiosTables"],
        _ => &[
            "Win32_OperatingSystem",
            "Win32_Processor",
            "Win32_VideoController",
            "Win32_ComputerSystem",
            "Win32_ComputerSystemProduct",
            "Win32_PhysicalMemory",
            "Win32_PhysicalMemoryArray",
            "Win32_BaseBoard",
            "Win32_BIOS",
            "Win32_LogicalDisk",
            "Win32_DiskDrive",
            "Win32_DiskPartition",
            "Win32_DiskDriveToDiskPartition",
            "Win32_LogicalDiskToPartition",
            "Win32_PhysicalMedia",
            "Win32_Volume",
            "Win32_NetworkAdapter",
            "Win32_NetworkAdapterConfiguration",
            "Win32_SoundDevice",
            "Win32_Process",
            "Win32_DesktopMonitor",
            "Win32_DisplayControllerConfiguration",
            "Win32_LocalTime",
            "Win32_SystemEnclosure",
            "Win32_CacheMemory",
            "Win32_Service",
            "SoftwareLicensingProduct",
            "Win32_WinSAT",
        ],
    }
}
