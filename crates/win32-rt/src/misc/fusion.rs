// Ported from Wine 11.23 dlls/fusion/ (LGPL-2.1-or-later)
//! `fusion.dll`: .NET Framework Global Assembly Cache (GAC) and Assembly Identity APIs.
//!
//! Implements `CreateAssemblyCache` (`IAssemblyCache`), `CreateAssemblyEnum` (`IAssemblyEnum`),
//! `CreateAssemblyNameObject` (`IAssemblyName`), `CreateInstallReferenceEnum`
//! (`IInstallReferenceEnum`), `GetCachePath`, `ClearDownloadCache`, `CompareAssemblyIdentity`,
//! `GetAssemblyIdentityFromFile`, and `InitializeFusion`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_from_iface, com_release, guid, qi_helper, register_vtable_once,
    write_null_out, ComObj, Guid,
};
use crate::strings::{read_wide_z_opt, write_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, IIDs & ABI structures (fusion.idl / corerror.h)
// ---------------------------------------------------------------------------

pub const IID_IAssemblyCache: Guid = guid("e707dcde-d1cd-11d2-bab9-00c04f8eceae");
pub const IID_IAssemblyCacheItem: Guid = guid("9e3aaeb4-d1cd-11d2-bab9-00c04f8eceae");
pub const IID_IAssemblyName: Guid = guid("cd193bc0-b4bc-11d2-9833-00c04fc31d2e");
pub const IID_IAssemblyEnum: Guid = guid("21b8916c-f28e-11d2-a473-00c04f8ef448");
pub const IID_IInstallReferenceItem: Guid = guid("582dac66-e678-449f-aba6-6faaec8a9394");
pub const IID_IInstallReferenceEnum: Guid = guid("56b1a988-7c0c-4aa2-8639-c3eb5a90226f");

pub const ASM_CACHE_ZAP: u32 = 0x1;
pub const ASM_CACHE_GAC: u32 = 0x2;
pub const ASM_CACHE_DOWNLOAD: u32 = 0x4;
pub const ASM_CACHE_ROOT: u32 = 0x8;
pub const ASM_CACHE_ROOT_EX: u32 = 0x80;

pub const PE_NONE: u32 = 0;
pub const PE_MSIL: u32 = 1;
pub const PE_I386: u32 = 2;
pub const PE_IA64: u32 = 3;
pub const PE_AMD64: u32 = 4;
pub const PE_ARM: u32 = 5;

pub const CANOF_PARSE_DISPLAY_NAME: u32 = 0x1;
pub const CANOF_SET_DEFAULT_VALUES: u32 = 0x2;

pub const ASM_NAME_PUBLIC_KEY: u32 = 0;
pub const ASM_NAME_PUBLIC_KEY_TOKEN: u32 = 1;
pub const ASM_NAME_NAME: u32 = 3;
pub const ASM_NAME_MAJOR_VERSION: u32 = 4;
pub const ASM_NAME_MINOR_VERSION: u32 = 5;
pub const ASM_NAME_BUILD_NUMBER: u32 = 6;
pub const ASM_NAME_REVISION_NUMBER: u32 = 7;
pub const ASM_NAME_CULTURE: u32 = 8;
pub const ASM_NAME_CODEBASE_URL: u32 = 13;
pub const ASM_NAME_NULL_PUBLIC_KEY: u32 = 15;
pub const ASM_NAME_NULL_PUBLIC_KEY_TOKEN: u32 = 16;
pub const ASM_NAME_NULL_CUSTOM: u32 = 18;
pub const ASM_NAME_ARCHITECTURE: u32 = 27;

pub const ASM_DISPLAYF_VERSION: u32 = 0x1;
pub const ASM_DISPLAYF_CULTURE: u32 = 0x2;
pub const ASM_DISPLAYF_PUBLIC_KEY_TOKEN: u32 = 0x4;
pub const ASM_DISPLAYF_PROCESSORARCHITECTURE: u32 = 0x20;
pub const ASM_DISPLAYF_FULL: u32 = 0xA7;

pub const ASM_CMPF_NAME: u32 = 0x1;
pub const ASM_CMPF_MAJOR_VERSION: u32 = 0x2;
pub const ASM_CMPF_MINOR_VERSION: u32 = 0x4;
pub const ASM_CMPF_BUILD_NUMBER: u32 = 0x8;
pub const ASM_CMPF_REVISION_NUMBER: u32 = 0x10;
pub const ASM_CMPF_VERSION: u32 = 0x1E;
pub const ASM_CMPF_PUBLIC_KEY_TOKEN: u32 = 0x20;
pub const ASM_CMPF_CULTURE: u32 = 0x40;
pub const ASM_CMPF_DEFAULT: u32 = 0x100;
pub const ASM_CMPF_ARCHITECTURE: u32 = 0x400;
pub const ASM_CMPF_IL_ALL: u32 =
    ASM_CMPF_NAME | ASM_CMPF_VERSION | ASM_CMPF_PUBLIC_KEY_TOKEN | ASM_CMPF_CULTURE;

pub const ACR_UNKNOWN: u32 = 0;
pub const ACR_EQUIVALENT_FULL_MATCH: u32 = 1;
pub const ACR_EQUIVALENT_WEAK_NAMED: u32 = 2;
pub const ACR_NON_EQUIVALENT_VERSION: u32 = 5;
pub const ACR_NON_EQUIVALENT: u32 = 6;
pub const ACR_EQUIVALENT_PARTIAL_MATCH: u32 = 7;

pub const ASSEMBLYINFO_FLAG_INSTALLED: u32 = 0x1;
pub const IASSEMBLYCACHE_UNINSTALL_DISPOSITION_UNINSTALLED: u32 = 1;
pub const IASSEMBLYCACHE_UNINSTALL_DISPOSITION_ALREADY_UNINSTALLED: u32 = 3;

const FUSION_E_INVALID_NAME: HRESULT = 0x8013_1047u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ASSEMBLY_INFO {
    pub cbAssemblyInfo: u32,
    pub dwAssemblyFlags: u32,
    pub uliAssemblySizeInKB: u64,
    pub pszCurrentAssemblyPathBuf: LPWSTR,
    pub cchBuf: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<ASSEMBLY_INFO>() == 32);

// ---------------------------------------------------------------------------
// Assembly name parser & representation
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct FusionAssemblyNameData {
    display_name: String,
    name: String,
    culture: Option<String>,
    version: [u16; 4],
    ver_count: usize,
    pubkey_token: Option<[u8; 8]>,
    pubkey_blob: Vec<u8>,
    pekind: u32,
    codebase: Option<String>,
    path: Option<String>,
    finalized: bool,
}

fn parse_hex_token(s: &str) -> Option<[u8; 8]> {
    let t = s.trim();
    if t.len() != 16 {
        return None;
    }
    let mut out = [0u8; 8];
    for i in 0..8 {
        out[i] = u8::from_str_radix(t.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn format_hex_token(tok: &[u8; 8]) -> String {
    let mut s = String::with_capacity(16);
    for &b in tok {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn pekind_from_str(s: &str) -> u32 {
    match s.trim().to_ascii_lowercase().as_str() {
        "msil" => PE_MSIL,
        "x86" => PE_I386,
        "ia64" => PE_IA64,
        "amd64" => PE_AMD64,
        "arm" => PE_ARM,
        _ => PE_NONE,
    }
}

fn pekind_to_str(k: u32) -> Option<&'static str> {
    match k {
        PE_MSIL => Some("MSIL"),
        PE_I386 => Some("x86"),
        PE_IA64 => Some("IA64"),
        PE_AMD64 => Some("AMD64"),
        PE_ARM => Some("ARM"),
        _ => None,
    }
}

impl FusionAssemblyNameData {
    fn parse(display: &str) -> Result<Self, HRESULT> {
        let trimmed = display.trim();
        if trimmed.is_empty() {
            return Err(FUSION_E_INVALID_NAME);
        }
        let mut data = Self::default();
        data.display_name = trimmed.to_string();

        let mut parts = trimmed.split(',');
        let first = parts.next().unwrap_or("").trim();
        if first.is_empty() || first.contains('=') {
            return Err(FUSION_E_INVALID_NAME);
        }
        data.name = first.to_string();

        for part in parts {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            let Some((k, v)) = p.split_once('=') else {
                return Err(FUSION_E_INVALID_NAME);
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("Version") {
                let mut count = 0usize;
                for tok in val.split('.') {
                    if count >= 4 {
                        return Err(FUSION_E_INVALID_NAME);
                    }
                    let Ok(n) = tok.parse::<u16>() else {
                        return Err(FUSION_E_INVALID_NAME);
                    };
                    data.version[count] = n;
                    count += 1;
                }
                if count == 0 {
                    return Err(FUSION_E_INVALID_NAME);
                }
                data.ver_count = count;
            } else if key.eq_ignore_ascii_case("Culture") {
                if val.eq_ignore_ascii_case("neutral") {
                    data.culture = Some(String::new());
                } else {
                    data.culture = Some(val.to_string());
                }
            } else if key.eq_ignore_ascii_case("PublicKeyToken") {
                if val.eq_ignore_ascii_case("null") {
                    data.pubkey_token = None;
                } else if let Some(tok) = parse_hex_token(val) {
                    data.pubkey_token = Some(tok);
                } else {
                    return Err(FUSION_E_INVALID_NAME);
                }
            } else if key.eq_ignore_ascii_case("processorArchitecture") {
                data.pekind = pekind_from_str(val);
            }
        }
        Ok(data)
    }

    fn format_display(&self, flags: u32) -> Result<String, HRESULT> {
        if flags == 0 {
            if self.display_name.is_empty() {
                if self.name.is_empty() {
                    return Err(FUSION_E_INVALID_NAME);
                }
                return Ok(self.name.clone());
            }
            return Ok(self.display_name.clone());
        }
        if self.name.is_empty() {
            return Err(FUSION_E_INVALID_NAME);
        }
        let mut out = self.name.clone();
        if (flags & ASM_DISPLAYF_VERSION) != 0 && self.ver_count > 0 {
            out.push_str(", Version=");
            for i in 0..self.ver_count {
                if i > 0 {
                    out.push('.');
                }
                out.push_str(&self.version[i].to_string());
            }
        }
        if (flags & ASM_DISPLAYF_CULTURE) != 0 {
            if let Some(ref c) = self.culture {
                out.push_str(", Culture=");
                if c.is_empty() {
                    out.push_str("neutral");
                } else {
                    out.push_str(c);
                }
            }
        }
        if (flags & ASM_DISPLAYF_PUBLIC_KEY_TOKEN) != 0 {
            if let Some(ref tok) = self.pubkey_token {
                out.push_str(", PublicKeyToken=");
                out.push_str(&format_hex_token(tok));
            }
        }
        if (flags & ASM_DISPLAYF_PROCESSORARCHITECTURE) != 0 {
            if let Some(arch) = pekind_to_str(self.pekind) {
                out.push_str(", processorArchitecture=");
                out.push_str(arch);
            }
        }
        Ok(out)
    }

    fn matches(&self, other: &Self, mut flags: u32) -> bool {
        if flags == ASM_CMPF_DEFAULT || flags == 0 {
            flags = ASM_CMPF_IL_ALL;
        }
        if (flags & ASM_CMPF_NAME) != 0 && !self.name.eq_ignore_ascii_case(&other.name) {
            return false;
        }
        if (flags & ASM_CMPF_MAJOR_VERSION) != 0
            && self.ver_count >= 1
            && other.ver_count >= 1
            && self.version[0] != other.version[0]
        {
            return false;
        }
        if (flags & ASM_CMPF_MINOR_VERSION) != 0
            && self.ver_count >= 2
            && other.ver_count >= 2
            && self.version[1] != other.version[1]
        {
            return false;
        }
        if (flags & ASM_CMPF_BUILD_NUMBER) != 0
            && self.ver_count >= 3
            && other.ver_count >= 3
            && self.version[2] != other.version[2]
        {
            return false;
        }
        if (flags & ASM_CMPF_REVISION_NUMBER) != 0
            && self.ver_count >= 4
            && other.ver_count >= 4
            && self.version[3] != other.version[3]
        {
            return false;
        }
        if (flags & ASM_CMPF_PUBLIC_KEY_TOKEN) != 0 {
            if let (Some(a), Some(b)) = (self.pubkey_token, other.pubkey_token) {
                if a != b {
                    return false;
                }
            } else if self.pubkey_token.is_some() != other.pubkey_token.is_some() {
                return false;
            }
        }
        if (flags & ASM_CMPF_CULTURE) != 0 {
            let ca = self.culture.as_deref().unwrap_or("");
            let cb = other.culture.as_deref().unwrap_or("");
            if !ca.eq_ignore_ascii_case(cb) {
                return false;
            }
        }
        if (flags & ASM_CMPF_ARCHITECTURE) != 0
            && self.pekind != PE_NONE
            && other.pekind != PE_NONE
            && self.pekind != other.pekind
        {
            return false;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// In-memory GAC registry (supplements on-disk GAC scans)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct InstalledAssembly {
    identity: FusionAssemblyNameData,
    win_path: String,
    size_kb: u64,
}

fn gac_registry() -> &'static Mutex<Vec<InstalledAssembly>> {
    static R: OnceLock<Mutex<Vec<InstalledAssembly>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Vec::new()))
}

// IMetaDataAssemblyImport accepts partial display names, including a
// missing public-key token. The normal Fusion equality filter treats an
// absent token as unsigned. Return candidate paths by simple name here so
// the metadata importer can check the file's own manifest against the exact
// fields supplied by its caller.
pub(super) fn metadata_candidate_paths(simple: &str) -> Vec<String> {
    scan_gac_directories(None)
        .into_iter()
        .filter(|row| row.name.eq_ignore_ascii_case(simple))
        .filter_map(|row| row.path)
        .collect()
}

fn scan_gac_directories(filter: Option<&FusionAssemblyNameData>) -> Vec<FusionAssemblyNameData> {
    let mut results: Vec<FusionAssemblyNameData> = Vec::new();

    // 1. Include in-memory registered assemblies.
    {
        let reg = gac_registry().lock().unwrap_or_else(|e| e.into_inner());
        for entry in reg.iter() {
            if filter.is_none_or(|f| f.matches(&entry.identity, ASM_CMPF_NAME)) {
                let mut id = entry.identity.clone();
                id.path = Some(entry.win_path.clone());
                results.push(id);
            }
        }
    }

    // 2. Scan standard Windows GAC roots in the virtual C:\ filesystem.
    let gac_roots = [
        ("C:\\Windows\\assembly\\GAC_32", PE_I386, ""),
        ("C:\\Windows\\assembly\\GAC_64", PE_AMD64, ""),
        ("C:\\Windows\\assembly\\GAC_MSIL", PE_MSIL, ""),
        ("C:\\Windows\\assembly\\GAC", PE_NONE, ""),
        ("C:\\Windows\\Microsoft.NET\\assembly\\GAC_32", PE_I386, "v4.0_"),
        ("C:\\Windows\\Microsoft.NET\\assembly\\GAC_64", PE_AMD64, "v4.0_"),
        ("C:\\Windows\\Microsoft.NET\\assembly\\GAC_MSIL", PE_MSIL, "v4.0_"),
    ];

    for (win_root, pekind, prefix) in gac_roots {
        let Some(host_root) = crate::path::to_host(win_root) else {
            continue;
        };
        let Ok(asm_dirs) = std::fs::read_dir(&host_root) else {
            continue;
        };
        for asm_entry in asm_dirs.filter_map(|e| e.ok()) {
            if !asm_entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let asm_name = asm_entry.file_name().to_string_lossy().into_owned();
            if let Some(f) = filter {
                if !f.name.is_empty() && !f.name.eq_ignore_ascii_case(&asm_name) {
                    continue;
                }
            }
            let Ok(ver_dirs) = std::fs::read_dir(asm_entry.path()) else {
                continue;
            };
            for ver_entry in ver_dirs.filter_map(|e| e.ok()) {
                if !ver_entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let dir_str = ver_entry.file_name().to_string_lossy().into_owned();
                let Some((ver_part, tok_part)) = dir_str.split_once("__") else {
                    continue;
                };
                let ver_clean = if !prefix.is_empty()
                    && ver_part
                        .get(..prefix.len())
                        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                {
                    ver_part.get(prefix.len()..).unwrap_or(ver_part)
                } else {
                    ver_part
                };
                let disp = format!(
                    "{asm_name}, Version={ver_clean}, Culture=neutral, PublicKeyToken={tok_part}"
                );
                if let Ok(mut parsed) = FusionAssemblyNameData::parse(&disp) {
                    parsed.pekind = pekind;
                    parsed.path = Some(format!("{win_root}\\{asm_name}\\{dir_str}\\{asm_name}.dll"));
                    if filter.is_none_or(|f| f.matches(&parsed, ASM_CMPF_IL_ALL)) {
                        results.push(parsed);
                    }
                }
            }
        }
    }

    results.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.version.cmp(&b.version))
    });
    results
}

// ---------------------------------------------------------------------------
// IAssemblyName COM object
// ---------------------------------------------------------------------------

struct FusionAssemblyName {
    inner: Mutex<FusionAssemblyNameData>,
}

unsafe extern "win64" fn fn_name_qi(
    this: *mut ComObj<FusionAssemblyName>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAssemblyName])
}

unsafe extern "win64" fn fn_name_set_property(
    this: *mut ComObj<FusionAssemblyName>,
    prop_id: u32,
    pv_prop: *mut c_void,
    cb_prop: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut data = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if data.finalized {
        return E_FAIL;
    }
    match prop_id {
        ASM_NAME_NAME => {
            if pv_prop.is_null() || cb_prop == 0 {
                data.name.clear();
            } else if let Some(s) = read_wide_z_opt(pv_prop as *const u16, (cb_prop / 2) as usize) {
                data.name = s;
            }
            S_OK
        }
        ASM_NAME_MAJOR_VERSION if cb_prop >= 2 && !pv_prop.is_null() => {
            data.version[0] = std::ptr::read_unaligned(pv_prop as *const u16);
            data.ver_count = data.ver_count.max(1);
            S_OK
        }
        ASM_NAME_MINOR_VERSION if cb_prop >= 2 && !pv_prop.is_null() => {
            data.version[1] = std::ptr::read_unaligned(pv_prop as *const u16);
            data.ver_count = data.ver_count.max(2);
            S_OK
        }
        ASM_NAME_BUILD_NUMBER if cb_prop >= 2 && !pv_prop.is_null() => {
            data.version[2] = std::ptr::read_unaligned(pv_prop as *const u16);
            data.ver_count = data.ver_count.max(3);
            S_OK
        }
        ASM_NAME_REVISION_NUMBER if cb_prop >= 2 && !pv_prop.is_null() => {
            data.version[3] = std::ptr::read_unaligned(pv_prop as *const u16);
            data.ver_count = data.ver_count.max(4);
            S_OK
        }
        ASM_NAME_CULTURE => {
            if pv_prop.is_null() || cb_prop == 0 {
                data.culture = None;
            } else if let Some(s) = read_wide_z_opt(pv_prop as *const u16, (cb_prop / 2) as usize) {
                data.culture = Some(s);
            }
            S_OK
        }
        ASM_NAME_PUBLIC_KEY_TOKEN => {
            if pv_prop.is_null() || cb_prop == 0 {
                data.pubkey_token = None;
                S_OK
            } else if cb_prop == 8 {
                let mut tok = [0u8; 8];
                std::ptr::copy_nonoverlapping(pv_prop as *const u8, tok.as_mut_ptr(), 8);
                data.pubkey_token = Some(tok);
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        ASM_NAME_PUBLIC_KEY => {
            if pv_prop.is_null() || cb_prop == 0 {
                data.pubkey_blob.clear();
            } else {
                data.pubkey_blob =
                    std::slice::from_raw_parts(pv_prop as *const u8, cb_prop as usize).to_vec();
            }
            S_OK
        }
        ASM_NAME_CODEBASE_URL => {
            data.codebase = if pv_prop.is_null() || cb_prop == 0 {
                None
            } else {
                read_wide_z_opt(pv_prop as *const u16, (cb_prop / 2) as usize)
            };
            S_OK
        }
        ASM_NAME_ARCHITECTURE if cb_prop >= 4 && !pv_prop.is_null() => {
            data.pekind = std::ptr::read_unaligned(pv_prop as *const u32);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn fn_name_get_property(
    this: *mut ComObj<FusionAssemblyName>,
    prop_id: u32,
    pv_prop: *mut c_void,
    pcb_prop: *mut u32,
) -> HRESULT {
    if this.is_null() || pcb_prop.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(pcb_prop);
    let data = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    match prop_id {
        ASM_NAME_NULL_PUBLIC_KEY | ASM_NAME_NULL_PUBLIC_KEY_TOKEN => {
            if data.pubkey_token.is_some() {
                S_OK
            } else {
                S_FALSE
            }
        }
        ASM_NAME_NULL_CUSTOM => S_OK,
        ASM_NAME_NAME => {
            if data.name.is_empty() {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            }
            let needed = ((data.name.encode_utf16().count() + 1) * 2) as u32;
            std::ptr::write_unaligned(pcb_prop, needed);
            if cap < needed || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            write_wide_z(pv_prop as *mut u16, (cap / 2) as usize, &data.name);
            S_OK
        }
        ASM_NAME_MAJOR_VERSION | ASM_NAME_MINOR_VERSION | ASM_NAME_BUILD_NUMBER
        | ASM_NAME_REVISION_NUMBER => {
            let idx = (prop_id - ASM_NAME_MAJOR_VERSION) as usize;
            if data.ver_count <= idx {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            }
            std::ptr::write_unaligned(pcb_prop, 2);
            if cap < 2 || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(pv_prop as *mut u16, data.version[idx]);
            S_OK
        }
        ASM_NAME_CULTURE => {
            let Some(ref c) = data.culture else {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            };
            let needed = ((c.encode_utf16().count() + 1) * 2) as u32;
            std::ptr::write_unaligned(pcb_prop, needed);
            if cap < needed || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            write_wide_z(pv_prop as *mut u16, (cap / 2) as usize, c);
            S_OK
        }
        ASM_NAME_PUBLIC_KEY_TOKEN => {
            let Some(tok) = data.pubkey_token else {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            };
            std::ptr::write_unaligned(pcb_prop, 8);
            if cap < 8 || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            std::ptr::copy_nonoverlapping(tok.as_ptr(), pv_prop as *mut u8, 8);
            S_OK
        }
        ASM_NAME_PUBLIC_KEY => {
            if data.pubkey_blob.is_empty() {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            }
            let needed = data.pubkey_blob.len() as u32;
            std::ptr::write_unaligned(pcb_prop, needed);
            if cap < needed || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            std::ptr::copy_nonoverlapping(
                data.pubkey_blob.as_ptr(),
                pv_prop as *mut u8,
                data.pubkey_blob.len(),
            );
            S_OK
        }
        ASM_NAME_ARCHITECTURE => {
            if data.pekind == PE_NONE {
                std::ptr::write_unaligned(pcb_prop, 0);
                return S_OK;
            }
            std::ptr::write_unaligned(pcb_prop, 4);
            if cap < 4 || pv_prop.is_null() {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(pv_prop as *mut u32, data.pekind);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(pcb_prop, 0);
            S_OK
        }
    }
}

unsafe extern "win64" fn fn_name_finalize(this: *mut ComObj<FusionAssemblyName>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut data = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    data.finalized = true;
    S_OK
}

unsafe extern "win64" fn fn_name_get_display_name(
    this: *mut ComObj<FusionAssemblyName>,
    sz_display: LPWSTR,
    pcc_display: *mut u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() || pcc_display.is_null() {
        return E_INVALIDARG;
    }
    let disp = {
        let data = ComObj::inner(this)
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match data.format_display(flags) {
            Ok(s) => s,
            Err(hr) => return hr,
        }
    };
    let needed = (disp.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(pcc_display);
    std::ptr::write_unaligned(pcc_display, needed);
    if cap < needed || sz_display.is_null() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_wide_z(sz_display, cap as usize, &disp);
    S_OK
}

unsafe extern "win64" fn fn_name_reserved(
    _this: *mut ComObj<FusionAssemblyName>,
    _riid: *const Guid,
    _u1: *mut c_void,
    _u2: *mut c_void,
    _sz: LPCWSTR,
    _ll: i64,
    _pv: *mut c_void,
    _cb: u32,
    _pp: *mut *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn fn_name_get_name(
    this: *mut ComObj<FusionAssemblyName>,
    lpcw_buf: *mut u32,
    pwz_name: LPWSTR,
) -> HRESULT {
    if this.is_null() || lpcw_buf.is_null() {
        return E_INVALIDARG;
    }
    let name = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .name
        .clone();
    let needed = (name.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(lpcw_buf);
    std::ptr::write_unaligned(lpcw_buf, needed);
    if cap < needed || pwz_name.is_null() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_wide_z(pwz_name, cap as usize, &name);
    S_OK
}

unsafe extern "win64" fn fn_name_get_version(
    this: *mut ComObj<FusionAssemblyName>,
    hi: *mut u32,
    lo: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let data = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if data.ver_count == 0 {
        if !hi.is_null() {
            std::ptr::write_unaligned(hi, 0);
        }
        if !lo.is_null() {
            std::ptr::write_unaligned(lo, 0);
        }
        return FUSION_E_INVALID_NAME;
    }
    let vhi = ((data.version[0] as u32) << 16) | (data.version[1] as u32);
    let vlo = ((data.version[2] as u32) << 16) | (data.version[3] as u32);
    if !hi.is_null() {
        std::ptr::write_unaligned(hi, vhi);
    }
    if !lo.is_null() {
        std::ptr::write_unaligned(lo, vlo);
    }
    S_OK
}

unsafe extern "win64" fn fn_name_is_equal(
    this: *mut ComObj<FusionAssemblyName>,
    other: *mut c_void,
    flags: u32,
) -> HRESULT {
    if this.is_null() || other.is_null() {
        return E_INVALIDARG;
    }
    let Some(other_obj) = com_from_iface::<FusionAssemblyName>(other, fusion_name_vtbl()) else {
        return S_FALSE;
    };
    let a = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let b = other_obj
        .inner
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if a.matches(&b, flags) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn fn_name_clone(
    this: *mut ComObj<FusionAssemblyName>,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let cloned = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let obj = ComObj::new(
        fusion_name_vtbl(),
        FusionAssemblyName {
            inner: Mutex::new(cloned),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn fusion_name_vtbl() -> *const usize {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fn_name_qi as *const () as usize,
            com_add_ref::<FusionAssemblyName> as *const () as usize,
            com_release::<FusionAssemblyName> as *const () as usize,
            fn_name_set_property as *const () as usize,
            fn_name_get_property as *const () as usize,
            fn_name_finalize as *const () as usize,
            fn_name_get_display_name as *const () as usize,
            fn_name_reserved as *const () as usize,
            fn_name_get_name as *const () as usize,
            fn_name_get_version as *const () as usize,
            fn_name_is_equal as *const () as usize,
            fn_name_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IAssemblyEnum COM object
// ---------------------------------------------------------------------------

struct FusionAssemblyEnum {
    items: Vec<FusionAssemblyNameData>,
    cursor: Mutex<usize>,
}

unsafe extern "win64" fn fn_enum_qi(
    this: *mut ComObj<FusionAssemblyEnum>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAssemblyEnum])
}

unsafe extern "win64" fn fn_enum_get_next(
    this: *mut ComObj<FusionAssemblyEnum>,
    _reserved: *mut c_void,
    pp_name: *mut *mut c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || pp_name.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_name);
    let inner = ComObj::inner(this);
    let idx = {
        let mut c = inner.cursor.lock().unwrap_or_else(|e| e.into_inner());
        if *c >= inner.items.len() {
            return S_FALSE;
        }
        let cur = *c;
        *c += 1;
        cur
    };
    let obj = ComObj::new(
        fusion_name_vtbl(),
        FusionAssemblyName {
            inner: Mutex::new(inner.items[idx].clone()),
        },
    );
    std::ptr::write_unaligned(pp_name, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fn_enum_reset(this: *mut ComObj<FusionAssemblyEnum>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .cursor
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn fn_enum_clone(
    this: *mut ComObj<FusionAssemblyEnum>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_enum.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = ComObj::new(
        fusion_enum_vtbl(),
        FusionAssemblyEnum {
            items: inner.items.clone(),
            cursor: Mutex::new(cur),
        },
    );
    std::ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

fn fusion_enum_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fn_enum_qi as *const () as usize,
            com_add_ref::<FusionAssemblyEnum> as *const () as usize,
            com_release::<FusionAssemblyEnum> as *const () as usize,
            fn_enum_get_next as *const () as usize,
            fn_enum_reset as *const () as usize,
            fn_enum_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IInstallReferenceEnum COM object
// ---------------------------------------------------------------------------

struct FusionInstallRefEnum;

unsafe extern "win64" fn fn_ref_enum_qi(
    this: *mut ComObj<FusionInstallRefEnum>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInstallReferenceEnum])
}

unsafe extern "win64" fn fn_ref_enum_next(
    _this: *mut ComObj<FusionInstallRefEnum>,
    pp_item: *mut *mut c_void,
    _flags: u32,
    _reserved: *mut c_void,
) -> HRESULT {
    write_null_out(pp_item);
    S_FALSE
}

fn fusion_ref_enum_vtbl() -> *const usize {
    static V: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fn_ref_enum_qi as *const () as usize,
            com_add_ref::<FusionInstallRefEnum> as *const () as usize,
            com_release::<FusionInstallRefEnum> as *const () as usize,
            fn_ref_enum_next as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IAssemblyCache COM object
// ---------------------------------------------------------------------------

struct FusionAssemblyCache;

unsafe extern "win64" fn fn_cache_qi(
    this: *mut ComObj<FusionAssemblyCache>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAssemblyCache])
}

unsafe extern "win64" fn fn_cache_uninstall(
    this: *mut ComObj<FusionAssemblyCache>,
    _flags: u32,
    asm_name: LPCWSTR,
    ref_data: *const c_void,
    disp: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !ref_data.is_null() {
        return E_NOTIMPL;
    }
    let Some(s) = read_wide_z_opt(asm_name, 4096) else {
        return E_INVALIDARG;
    };
    let parsed = match FusionAssemblyNameData::parse(&s) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let mut reg = gac_registry().lock().unwrap_or_else(|e| e.into_inner());
    let before = reg.len();
    reg.retain(|e| !parsed.matches(&e.identity, ASM_CMPF_IL_ALL));
    let removed = reg.len() < before;
    if !disp.is_null() {
        std::ptr::write_unaligned(
            disp,
            if removed {
                IASSEMBLYCACHE_UNINSTALL_DISPOSITION_UNINSTALLED
            } else {
                IASSEMBLYCACHE_UNINSTALL_DISPOSITION_ALREADY_UNINSTALLED
            },
        );
    }
    if removed {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn fn_cache_query_info(
    this: *mut ComObj<FusionAssemblyCache>,
    _flags: u32,
    asm_name: LPCWSTR,
    info: *mut ASSEMBLY_INFO,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !info.is_null() {
        let mut cur = std::ptr::read_unaligned(info);
        if cur.cbAssemblyInfo == 0 {
            cur.cbAssemblyInfo = std::mem::size_of::<ASSEMBLY_INFO>() as u32;
            std::ptr::write_unaligned(info, cur);
        } else if cur.cbAssemblyInfo != std::mem::size_of::<ASSEMBLY_INFO>() as u32 {
            return E_INVALIDARG;
        }
    }
    let Some(s) = read_wide_z_opt(asm_name, 4096) else {
        return E_INVALIDARG;
    };
    let parsed = match FusionAssemblyNameData::parse(&s) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let matches = scan_gac_directories(Some(&parsed));
    let Some(found) = matches
        .into_iter()
        .find(|m| parsed.matches(m, ASM_CMPF_IL_ALL))
    else {
        return HRESULT_FILE_NOT_FOUND;
    };

    if info.is_null() {
        return S_OK;
    }

    let mut cur = std::ptr::read_unaligned(info);
    cur.dwAssemblyFlags = ASSEMBLYINFO_FLAG_INSTALLED;
    if let Some(kb) = gac_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|e| parsed.matches(&e.identity, ASM_CMPF_IL_ALL))
        .map(|e| e.size_kb)
    {
        cur.uliAssemblySizeInKB = kb;
    }
    let win_path = found.path.unwrap_or_default();
    let needed = (win_path.encode_utf16().count() + 1) as u32;
    let hr = if cur.pszCurrentAssemblyPathBuf.is_null() {
        cur.cchBuf = needed;
        S_OK
    } else if cur.cchBuf < needed {
        cur.cchBuf = needed;
        E_NOT_SUFFICIENT_BUFFER
    } else {
        write_wide_z(cur.pszCurrentAssemblyPathBuf, cur.cchBuf as usize, &win_path);
        cur.cchBuf = needed;
        S_OK
    };
    std::ptr::write_unaligned(info, cur);
    hr
}

unsafe extern "win64" fn fn_cache_create_item(
    _this: *mut ComObj<FusionAssemblyCache>,
    _flags: u32,
    _reserved: *mut c_void,
    pp_item: *mut *mut c_void,
    _name: LPCWSTR,
) -> HRESULT {
    write_null_out(pp_item);
    E_NOTIMPL
}

unsafe extern "win64" fn fn_cache_scavenger(
    _this: *mut ComObj<FusionAssemblyCache>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn fn_cache_install(
    this: *mut ComObj<FusionAssemblyCache>,
    _flags: u32,
    manifest_path: LPCWSTR,
    _ref_data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = read_wide_z_opt(manifest_path, 4096) else {
        return E_INVALIDARG;
    };
    if win_path.is_empty() {
        return E_INVALIDARG;
    }
    let host_path =
        crate::path::to_host(&win_path).unwrap_or_else(|| PathBuf::from(&win_path));
    let Ok(meta) = std::fs::metadata(&host_path) else {
        return HRESULT_FILE_NOT_FOUND;
    };
    let stem = host_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Assembly".to_string());
    let mut id = FusionAssemblyNameData::default();
    id.name = stem.clone();
    id.display_name = format!("{stem}, Version=1.0.0.0, Culture=neutral");
    id.version = [1, 0, 0, 0];
    id.ver_count = 4;
    id.culture = Some(String::new());
    id.pekind = PE_MSIL;
    id.path = Some(win_path.clone());

    let mut reg = gac_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.retain(|e| !e.identity.name.eq_ignore_ascii_case(&id.name));
    reg.push(InstalledAssembly {
        identity: id,
        win_path,
        size_kb: (meta.len() + 1023) / 1024,
    });
    S_OK
}

fn fusion_cache_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fn_cache_qi as *const () as usize,
            com_add_ref::<FusionAssemblyCache> as *const () as usize,
            com_release::<FusionAssemblyCache> as *const () as usize,
            fn_cache_uninstall as *const () as usize,
            fn_cache_query_info as *const () as usize,
            fn_cache_create_item as *const () as usize,
            fn_cache_scavenger as *const () as usize,
            fn_cache_install as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Fusion APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InitializeFusion() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CreateAssemblyCache(
    pp_asm_cache: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if pp_asm_cache.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_asm_cache);
    let obj = ComObj::new(fusion_cache_vtbl(), FusionAssemblyCache);
    std::ptr::write_unaligned(pp_asm_cache, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateAssemblyNameObject(
    pp_asm_name: *mut *mut c_void,
    sz_assembly_name: LPCWSTR,
    dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> HRESULT {
    if pp_asm_name.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_asm_name);
    let data = if (dw_flags & CANOF_PARSE_DISPLAY_NAME) != 0 {
        let Some(disp) = read_wide_z_opt(sz_assembly_name, 4096) else {
            return E_INVALIDARG;
        };
        match FusionAssemblyNameData::parse(&disp) {
            Ok(d) => d,
            Err(hr) => return hr,
        }
    } else {
        let mut d = FusionAssemblyNameData::default();
        if let Some(s) = read_wide_z_opt(sz_assembly_name, 4096) {
            d.name = s.clone();
            d.display_name = s;
        }
        d
    };
    let obj = ComObj::new(
        fusion_name_vtbl(),
        FusionAssemblyName {
            inner: Mutex::new(data),
        },
    );
    std::ptr::write_unaligned(pp_asm_name, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateAssemblyEnum(
    pp_enum: *mut *mut c_void,
    _p_unk_reserved: *mut c_void,
    p_name: *mut c_void,
    dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_enum);
    if dw_flags == 0 {
        return E_INVALIDARG;
    }
    let filter = if !p_name.is_null() {
        com_from_iface::<FusionAssemblyName>(p_name, fusion_name_vtbl()).map(|o| {
            o.inner
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    } else {
        None
    };
    let items = if (dw_flags & ASM_CACHE_GAC) != 0 {
        scan_gac_directories(filter.as_ref())
    } else {
        Vec::new()
    };
    let obj = ComObj::new(
        fusion_enum_vtbl(),
        FusionAssemblyEnum {
            items,
            cursor: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateInstallReferenceEnum(
    pp_ref_enum: *mut *mut c_void,
    p_name: *mut c_void,
    _dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> HRESULT {
    if pp_ref_enum.is_null() || p_name.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_ref_enum);
    let obj = ComObj::new(fusion_ref_enum_vtbl(), FusionInstallRefEnum);
    std::ptr::write_unaligned(pp_ref_enum, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn GetCachePath(
    dw_cache_flags: u32,
    pwz_cache_path: LPWSTR,
    pcch_path: *mut u32,
) -> HRESULT {
    if pcch_path.is_null() {
        return E_INVALIDARG;
    }
    let path = match dw_cache_flags {
        ASM_CACHE_ZAP => "C:\\Windows\\assembly\\NativeImages_v4.0.30319_64",
        ASM_CACHE_GAC => "C:\\Windows\\assembly\\GAC",
        ASM_CACHE_DOWNLOAD => "C:\\Windows\\assembly\\Download",
        ASM_CACHE_ROOT => "C:\\Windows\\assembly",
        ASM_CACHE_ROOT_EX => "C:\\Windows\\Microsoft.NET\\assembly",
        _ => return E_INVALIDARG,
    };
    let needed = (path.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(pcch_path);
    std::ptr::write_unaligned(pcch_path, needed);
    if pwz_cache_path.is_null() || cap < needed {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_wide_z(pwz_cache_path, cap as usize, path);
    S_OK
}

pub unsafe extern "win64" fn ClearDownloadCache() -> HRESULT {
    if let Some(dir) = crate::path::to_host("C:\\Windows\\assembly\\Download") {
        if dir.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for entry in rd.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.is_dir() {
                        let _ = std::fs::remove_dir_all(&p);
                    } else {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        }
    }
    S_OK
}

pub unsafe extern "win64" fn NukeDownloadedCache() -> HRESULT {
    ClearDownloadCache()
}

pub unsafe extern "win64" fn CompareAssemblyIdentity(
    pwz_assembly_identity1: LPCWSTR,
    _f_unified1: BOOL,
    pwz_assembly_identity2: LPCWSTR,
    _f_unified2: BOOL,
    pf_equivalent: *mut BOOL,
    p_result: *mut u32,
) -> HRESULT {
    if !pf_equivalent.is_null() {
        std::ptr::write_unaligned(pf_equivalent, FALSE);
    }
    if !p_result.is_null() {
        std::ptr::write_unaligned(p_result, ACR_UNKNOWN);
    }
    let (Some(s1), Some(s2)) = (
        read_wide_z_opt(pwz_assembly_identity1, 4096),
        read_wide_z_opt(pwz_assembly_identity2, 4096),
    ) else {
        return E_INVALIDARG;
    };
    let a = match FusionAssemblyNameData::parse(&s1) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let b = match FusionAssemblyNameData::parse(&s2) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let (equiv, res) = if !a.name.eq_ignore_ascii_case(&b.name) {
        (FALSE, ACR_NON_EQUIVALENT)
    } else if a.pubkey_token != b.pubkey_token {
        (FALSE, ACR_NON_EQUIVALENT)
    } else if a.culture.as_deref().unwrap_or("").to_ascii_lowercase()
        != b.culture.as_deref().unwrap_or("").to_ascii_lowercase()
    {
        (FALSE, ACR_NON_EQUIVALENT)
    } else if a.pubkey_token.is_none() {
        (TRUE, ACR_EQUIVALENT_WEAK_NAMED)
    } else if a.ver_count == 0 || b.ver_count == 0 {
        (TRUE, ACR_EQUIVALENT_PARTIAL_MATCH)
    } else if a.version == b.version {
        (TRUE, ACR_EQUIVALENT_FULL_MATCH)
    } else {
        (FALSE, ACR_NON_EQUIVALENT_VERSION)
    };

    if !pf_equivalent.is_null() {
        std::ptr::write_unaligned(pf_equivalent, equiv);
    }
    if !p_result.is_null() {
        std::ptr::write_unaligned(p_result, res);
    }
    S_OK
}

pub unsafe extern "win64" fn GetAssemblyIdentityFromFile(
    pwz_file_path: LPCWSTR,
    riid: *const Guid,
    pp_identity: *mut *mut c_void,
) -> HRESULT {
    if pp_identity.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_identity);
    let Some(win_path) = read_wide_z_opt(pwz_file_path, 4096) else {
        return E_INVALIDARG;
    };
    let Some(iid) = crate::com::read_guid(riid) else {
        return E_INVALIDARG;
    };
    let host_path =
        crate::path::to_host(&win_path).unwrap_or_else(|| PathBuf::from(&win_path));
    if !host_path.is_file() {
        return HRESULT_FILE_NOT_FOUND;
    }
    if iid != IID_IAssemblyName && iid != crate::com::IID_IUnknown {
        return E_NOINTERFACE;
    }
    let stem = host_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Assembly".to_string());
    let mut data = FusionAssemblyNameData::default();
    data.name = stem.clone();
    data.display_name = format!("{stem}, Version=0.0.0.0, Culture=neutral");
    data.version = [0, 0, 0, 0];
    data.ver_count = 4;
    data.culture = Some(String::new());
    data.path = Some(win_path);
    let obj = ComObj::new(
        fusion_name_vtbl(),
        FusionAssemblyName {
            inner: Mutex::new(data),
        },
    );
    std::ptr::write_unaligned(pp_identity, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CopyPDBs(_unknown: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateApplicationContext(
    _name: *mut c_void,
    ctx: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ctx);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateHistoryReader(
    _file_path: LPCWSTR,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_reader);
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetHistoryFileDirectory(
    _dir: LPWSTR,
    _size: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InstallCustomAssembly(
    _path: LPCWSTR,
    _flags: u32,
    _ref_data: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InstallCustomModule(
    _flags: u32,
    _path: LPCWSTR,
    _ref_data: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn LookupHistoryAssembly(
    _path: LPCWSTR,
    _ft: *const FILETIME,
    _name: LPCWSTR,
    _pubkey: LPCWSTR,
    _ver: LPCWSTR,
    _out_ver: LPWSTR,
    _size: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn PreBindAssembly(
    _app_ctx: *mut c_void,
    _name: *mut c_void,
    _p_asm_parent: *mut c_void,
    _pp_name_post_policy: *mut *mut c_void,
    _reserved: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn PreBindAssemblyEx(
    _app_ctx: *mut c_void,
    _name: *mut c_void,
    _p_asm_parent: *mut c_void,
    _runtime_ver: LPCWSTR,
    _pp_name_post_policy: *mut *mut c_void,
    _reserved: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn assembly_name_properties_display_and_compare() {
        unsafe {
            let disp = to_wide_z(
                "System.Core, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089, processorArchitecture=MSIL",
            );
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateAssemblyNameObject(&mut obj, disp.as_ptr(), CANOF_PARSE_DISPLAY_NAME, std::ptr::null_mut()),
                S_OK
            );
            let name_obj = obj as *mut ComObj<FusionAssemblyName>;

            let mut major = 0u16;
            let mut sz = 2u32;
            assert_eq!(
                fn_name_get_property(
                    name_obj,
                    ASM_NAME_MAJOR_VERSION,
                    &mut major as *mut u16 as *mut c_void,
                    &mut sz
                ),
                S_OK
            );
            assert_eq!(major, 4);

            let mut tok = [0u8; 8];
            let mut tsz = 8u32;
            assert_eq!(
                fn_name_get_property(
                    name_obj,
                    ASM_NAME_PUBLIC_KEY_TOKEN,
                    tok.as_mut_ptr() as *mut c_void,
                    &mut tsz
                ),
                S_OK
            );
            assert_eq!(tok, [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89]);

            let mut dbuf = [0u16; 256];
            let mut dlen = dbuf.len() as u32;
            assert_eq!(
                fn_name_get_display_name(name_obj, dbuf.as_mut_ptr(), &mut dlen, ASM_DISPLAYF_FULL),
                S_OK
            );
            let out = read_wide_z(dbuf.as_ptr(), 256);
            assert!(out.contains("System.Core"));
            assert!(out.contains("Version=4.0.0.0"));
            assert!(out.contains("PublicKeyToken=b77a5c561934e089"));

            // CompareAssemblyIdentity
            let id2 = to_wide_z(
                "System.Core, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089",
            );
            let mut equiv = 0;
            let mut res = 0u32;
            assert_eq!(
                CompareAssemblyIdentity(disp.as_ptr(), FALSE, id2.as_ptr(), FALSE, &mut equiv, &mut res),
                S_OK
            );
            assert_eq!(equiv, TRUE);
            assert_eq!(res, ACR_EQUIVALENT_FULL_MATCH);

            let id_diff = to_wide_z(
                "System.Core, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089",
            );
            assert_eq!(
                CompareAssemblyIdentity(disp.as_ptr(), FALSE, id_diff.as_ptr(), FALSE, &mut equiv, &mut res),
                S_OK
            );
            assert_eq!(equiv, FALSE);
            assert_eq!(res, ACR_NON_EQUIVALENT_VERSION);

            assert_eq!(com_call_release(obj), 0);
        }
    }

    #[test]
    fn cache_paths_enum_and_install_uninstall() {
        unsafe {
            assert_eq!(InitializeFusion(), S_OK);
            assert_eq!(ClearDownloadCache(), S_OK);

            let mut buf = [0u16; 128];
            let mut sz = buf.len() as u32;
            assert_eq!(GetCachePath(ASM_CACHE_GAC, buf.as_mut_ptr(), &mut sz), S_OK);
            assert_eq!(read_wide_z(buf.as_ptr(), 128), "C:\\Windows\\assembly\\GAC");

            sz = buf.len() as u32;
            assert_eq!(GetCachePath(ASM_CACHE_ROOT_EX, buf.as_mut_ptr(), &mut sz), S_OK);
            assert_eq!(
                read_wide_z(buf.as_ptr(), 128),
                "C:\\Windows\\Microsoft.NET\\assembly"
            );

            // Install a temp dummy assembly and query/enum/uninstall it.
            let tmp = std::env::temp_dir().join(format!("FusionTestAsm_{}.dll", std::process::id()));
            std::fs::write(&tmp, b"MZ\x90\x00").unwrap();
            let wpath = to_wide_z(tmp.to_str().unwrap());
            let stem = tmp.file_stem().unwrap().to_str().unwrap().to_string();

            let mut cache: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateAssemblyCache(&mut cache, 0), S_OK);
            let cache_obj = cache as *mut ComObj<FusionAssemblyCache>;
            assert_eq!(fn_cache_install(cache_obj, 0, wpath.as_ptr(), std::ptr::null()), S_OK);

            let query_w = to_wide_z(&format!("{stem}, Version=1.0.0.0, Culture=neutral"));
            let mut path_out = [0u16; 512];
            let mut info = ASSEMBLY_INFO {
                cbAssemblyInfo: std::mem::size_of::<ASSEMBLY_INFO>() as u32,
                dwAssemblyFlags: 0,
                uliAssemblySizeInKB: 0,
                pszCurrentAssemblyPathBuf: path_out.as_mut_ptr(),
                cchBuf: path_out.len() as u32,
                _pad: 0,
            };
            assert_eq!(fn_cache_query_info(cache_obj, 0, query_w.as_ptr(), &mut info), S_OK);
            assert_eq!(info.dwAssemblyFlags, ASSEMBLYINFO_FLAG_INSTALLED);

            let mut asm_enum: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateAssemblyEnum(&mut asm_enum, std::ptr::null_mut(), std::ptr::null_mut(), ASM_CACHE_GAC, std::ptr::null_mut()),
                S_OK
            );
            let mut next_name: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                fn_enum_get_next(asm_enum as *mut ComObj<FusionAssemblyEnum>, std::ptr::null_mut(), &mut next_name, 0),
                S_OK
            );
            assert!(!next_name.is_null());

            let mut ref_enum: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateInstallReferenceEnum(&mut ref_enum, next_name, 0, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(com_call_release(ref_enum), 0);
            assert_eq!(com_call_release(next_name), 0);
            assert_eq!(com_call_release(asm_enum), 0);

            let mut disp_code = 0u32;
            assert_eq!(
                fn_cache_uninstall(cache_obj, 0, query_w.as_ptr(), std::ptr::null(), &mut disp_code),
                S_OK
            );
            assert_eq!(disp_code, IASSEMBLYCACHE_UNINSTALL_DISPOSITION_UNINSTALLED);
            assert_eq!(com_call_release(cache), 0);

            let _ = std::fs::remove_file(&tmp);
        }
    }
}
