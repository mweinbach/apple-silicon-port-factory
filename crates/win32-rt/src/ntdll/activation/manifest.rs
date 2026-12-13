//! The single-assembly manifest subset and Win64 section layouts. See
//! activation.rs for the Wine 12.0-rc2 source and attribution.

use super::super::{user_security::ntstatus, ResourceImage, ResourceKey, RtlGUIDFromString};
use super::*;
use crate::{
    kernel32::{file, module, threads},
    misc::webservices::xml::{decode_xml_bytes, parse_xml_events, XmlEvent},
    types::INVALID_HANDLE_VALUE,
};

pub(super) const DEFAULT_NS: &str = "http://schemas.microsoft.com/SMI/2005/WindowsSettings";
const MAX_MANIFEST: usize = 2 * 1024 * 1024;

pub(super) fn settings_ns(ns: &str) -> bool {
    let Some(year) = ns
        .strip_prefix("http://schemas.microsoft.com/SMI/")
        .and_then(|s| s.strip_suffix("/WindowsSettings"))
    else {
        return false;
    };
    matches!(year, "2005" | "2011" | "2016" | "2017" | "2019" | "2020")
}

fn last_status() -> NTSTATUS {
    match teb::last_error() {
        3 => super::super::STATUS_OBJECT_PATH_NOT_FOUND,
        0 => CANT_GENERATE,
        error => ntstatus(error),
    }
}

unsafe fn read_file(path: &str) -> Result<Vec<u8>> {
    let wide = crate::strings::to_wide_z(path);
    let handle = file::CreateFileW(wide.as_ptr(), 0x8000_0000, 5, null_mut(), 3, 0, null_mut());
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_status());
    }
    let result = (|| {
        let mut size = 0;
        if file::GetFileSizeEx(handle, &mut size) == 0 {
            return Err(last_status());
        }
        if !(1..=MAX_MANIFEST as i64).contains(&size) {
            return Err(CANT_GENERATE);
        }
        let mut bytes = vec![0u8; size as usize];
        let mut count = 0;
        if file::ReadFile(
            handle,
            bytes.as_mut_ptr().cast(),
            size as u32,
            &mut count,
            null_mut(),
        ) == 0
        {
            return Err(last_status());
        }
        if count != size as u32 {
            return Err(CANT_GENERATE);
        }
        Ok(bytes)
    })();
    threads::CloseHandle(handle);
    result
}

fn embedded(module: HANDLE, key: ResourceKey, lang: u16) -> Result<Vec<u8>> {
    let image = ResourceImage::open(module)?;
    let entry = image.find_resource(&ResourceKey::Id(24), &key, lang)?;
    let (ptr, len) = image.payload(entry)?;
    if !(1..=MAX_MANIFEST).contains(&len) {
        return Err(CANT_GENERATE);
    }
    let mut bytes = vec![0u8; len];
    if !crate::crash::safe_read(ptr as u64, &mut bytes) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(bytes)
}

fn module_path(module: usize) -> String {
    crate::try_loader()
        .and_then(|loader| loader.module_path((module != 0).then_some(module)))
        .unwrap_or_default()
}

pub(super) unsafe fn load(desc: *const u8, wide: bool) -> Result<Manifest> {
    let size = u32::from_le_bytes(read(desc)?) as usize;
    if size < 16 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let flags = u32::from_le_bytes(read(desc.wrapping_add(4))?);
    if flags & !0xff != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    for (flag, needed) in [(1, 18), (2, 20), (4, 32), (8, 40), (32, 48), (128, 56)] {
        if flags & flag != 0 && size < needed {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    if flags & (0x40 | 0x10) != 0 {
        log::warn!("RtlCreateActivationContext: assembly reference or process-default request");
        return Err(STATUS_NOT_SUPPORTED);
    }
    let word = |offset| read(desc.wrapping_add(offset)).map(usize::from_le_bytes);
    let module = if flags & 128 != 0 { word(48)? } else { 0 };
    let mut path = if flags & 0x88 == 0x88 {
        if module == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        module_path(module)
    } else {
        let mut source = string(word(8)?, wide)?;
        if source.is_empty() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if flags & 4 != 0 && !source.contains(':') && !source.starts_with(['/', '\\']) {
            source = format!("{}\\{}", string(word(24)?, wide)?, source);
        }
        source
    };
    let appdir = if flags & 32 != 0 {
        string(word(40)?, wide)?
    } else {
        let mut name = module_path(module);
        name.truncate(name.rfind(['/', '\\']).map_or(0, |i| i + 1));
        name
    };
    if flags & 0x88 != 0x88 {
        let input = crate::strings::to_wide_z(&path);
        let mut full = vec![0u16; 32768];
        let n = file::GetFullPathNameW(
            input.as_ptr(),
            full.len() as u32,
            full.as_mut_ptr(),
            null_mut(),
        ) as usize;
        if n == 0 || n >= full.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        path = String::from_utf16_lossy(&full[..n]);
    }
    let bytes = if flags & 8 == 0 {
        read_file(&path)?
    } else {
        let raw = word(32)?;
        let key = match raw {
            0 => return Err(STATUS_INVALID_PARAMETER),
            1..=65535 => ResourceKey::Id(raw as u16),
            _ => ResourceKey::Name(string(raw, wide)?.encode_utf16().collect()),
        };
        let lang = if flags & 2 == 0 {
            0
        } else {
            u16::from_le_bytes(read(desc.wrapping_add(18))?)
        };
        if flags & 128 != 0 {
            embedded(module as HANDLE, key, lang)?
        } else {
            // A tagged data file cannot run DllMain or trigger a DLL load callback.
            let name = crate::strings::to_wide_z(&path);
            let image = module::LoadLibraryExW(name.as_ptr(), null_mut(), 2);
            if image.is_null() {
                return Err(last_status());
            }
            let result = embedded(image, key, lang);
            module::FreeLibrary(image);
            result?
        }
    };
    parse(&bytes, path, appdir)
}

#[derive(Default)]
pub(super) struct Manifest {
    pub path: String,
    pub appdir: String,
    pub identity: String,
    pub files: Vec<String>,
    pub settings: HashMap<(String, String), String>,
    pub runlevel: u32,
    pub ui_access: bool,
    pub compatibility: Vec<[u8; 16]>,
    pub dlls: Section,
    pub classes: Section,
    pub libraries: Section,
}

struct Library {
    guid: [u8; 16],
    filename: String,
    help: String,
    version: [u16; 2],
    flags: u16,
}

fn parse_guid(text: &str) -> Result<[u8; 16]> {
    let mut units: Vec<_> = text.encode_utf16().collect();
    if units.len() != 38 {
        return Err(CANT_GENERATE);
    }
    let s = UNICODE_STRING {
        len: 76,
        max: 76,
        buf: units.as_mut_ptr(),
    };
    let mut id = [0u8; 16];
    if unsafe { RtlGUIDFromString(&s, id.as_mut_ptr().cast()) } != STATUS_SUCCESS {
        return Err(CANT_GENERATE);
    }
    Ok(id)
}

fn version<const N: usize>(s: &str) -> Result<[u16; N]> {
    let mut words = [0; N];
    let mut parts = s.split('.');
    for word in &mut words {
        *word = parts
            .next()
            .ok_or(CANT_GENERATE)?
            .parse()
            .map_err(|_| CANT_GENERATE)?;
    }
    if parts.next().is_some() {
        return Err(CANT_GENERATE);
    }
    Ok(words)
}

pub(super) fn parse(bytes: &[u8], path: String, appdir: String) -> Result<Manifest> {
    let text = decode_xml_bytes(bytes, 0).map_err(|_| CANT_GENERATE)?;
    let text = text.trim_end_matches('\0');
    // Bound the parser's namespace snapshots. A manifest never needs
    // external entities, a document type or an external resolver.
    let tags = text.matches('<').count();
    let namespace_bytes: usize = text
        .split('<')
        .filter(|s| s.contains("xmlns"))
        .map(str::len)
        .sum();
    if text.contains("<!DOCTYPE")
        || text.contains("<!ENTITY")
        || text.contains('\0')
        || tags > 32768
        || text.matches("xmlns").count() > 256
        || namespace_bytes.saturating_mul(tags) > 16 * MAX_MANIFEST
    {
        return Err(CANT_GENERATE);
    }
    let mut result = Manifest {
        path,
        appdir,
        ..Default::default()
    };
    let mut parents: Vec<String> = Vec::new();
    let mut classes = Vec::new();
    let mut libraries = Vec::new();
    // A single filename can be referenced by many class and typelib
    // records. Bound the expanded text independently of the input size.
    let mut budget = 4 * MAX_MANIFEST;
    let mut filename = |files: &[String]| -> Result<String> {
        let name = files.last().ok_or(CANT_GENERATE)?;
        budget = budget.checked_sub(name.len()).ok_or(CANT_GENERATE)?;
        Ok(name.clone())
    };
    let mut opened = false;
    let mut assembly_version = "0.0.0.0".to_string();
    let mut versioned = true;
    let mut setting: Option<(String, String)> = None;
    for event in parse_xml_events(text).map_err(|_| CANT_GENERATE)? {
        match event {
            XmlEvent::StartElement {
                local_name,
                ns,
                attrs,
                ..
            } => {
                let parent = parents.last().map_or("", String::as_str);
                let attr = |name: &str| {
                    attrs
                        .iter()
                        .find(|a| !a.is_xmlns && a.local_name == name)
                        .map(|a| a.value.as_str())
                };
                if parents.len() >= 128 {
                    return Err(CANT_GENERATE);
                }
                match (parent, local_name.as_str()) {
                    ("", "assembly")
                        if !opened
                            && attr("manifestVersion") == Some("1.0")
                            && matches!(
                                ns.as_str(),
                                "urn:schemas-microsoft-com:asm.v1"
                                    | "urn:schemas-microsoft-com:asm.v3"
                            ) =>
                    {
                        opened = true
                    }
                    ("", _) | (_, "assembly") => return Err(CANT_GENERATE),
                    ("assembly", "assemblyIdentity") => {
                        if !result.identity.is_empty() {
                            return Err(CANT_GENERATE);
                        }
                        let name = attr("name")
                            .filter(|s| !s.is_empty())
                            .ok_or(CANT_GENERATE)?;
                        if let Some(v) = attr("version") {
                            let [a, b, c, d] = version(v)?;
                            assembly_version = format!("{a}.{b}.{c}.{d}");
                        }
                        result.identity = name.to_owned();
                        for key in ["processorArchitecture", "publicKeyToken", "type"] {
                            if let Some(value) = attr(key) {
                                result.identity.push_str(&format!(",{key}=\"{value}\""));
                            }
                        }
                        result
                            .identity
                            .push_str(&format!(",version=\"{assembly_version}\""));
                    }
                    ("assembly", "dependency") if attr("optional") != Some("yes") => {
                        // No WinSxS catalog is mounted. Do not publish a context
                        // which silently loses a required dependency.
                        return Err(0xc015_0004u32 as i32);
                    }
                    ("assembly", "file") => {
                        let file = attr("name")
                            .filter(|s| !s.is_empty())
                            .ok_or(CANT_GENERATE)?;
                        if attr("loadFrom").is_some() {
                            return Err(STATUS_NOT_SUPPORTED);
                        }
                        result.files.push(file.to_string());
                    }
                    ("file", "windowClass") => {
                        versioned = match attr("versioned") {
                            Some("yes") | None => true,
                            Some("no") => false,
                            _ => return Err(CANT_GENERATE),
                        };
                    }
                    ("file", "typelib") => {
                        let mut flags = 0;
                        if let Some(list) = attr("flags") {
                            for word in list.split(',') {
                                flags |= match word.trim().to_ascii_uppercase().as_str() {
                                    "RESTRICTED" => 1,
                                    "CONTROL" => 2,
                                    "HIDDEN" => 4,
                                    "HASDISKIMAGE" => 8,
                                    _ => return Err(CANT_GENERATE),
                                };
                            }
                        }
                        libraries.push(Library {
                            guid: parse_guid(attr("tlbid").ok_or(CANT_GENERATE)?)?,
                            filename: filename(&result.files)?,
                            help: attr("helpdir").unwrap_or("").to_string(),
                            version: version(attr("version").ok_or(CANT_GENERATE)?)?,
                            flags,
                        });
                    }
                    ("windowsSettings", _) if settings_ns(&ns) => {
                        setting = Some((ns, local_name.clone()));
                    }
                    ("requestedPrivileges", "requestedExecutionLevel") => {
                        result.runlevel = match attr("level") {
                            Some("asInvoker") => 1,
                            Some("highestAvailable") => 2,
                            Some("requireAdministrator") => 3,
                            _ => return Err(CANT_GENERATE),
                        };
                        result.ui_access = attr("uiAccess") == Some("true");
                    }
                    ("application", "supportedOS") => {
                        result
                            .compatibility
                            .push(parse_guid(attr("Id").ok_or(CANT_GENERATE)?)?);
                    }
                    (
                        _,
                        "comClass"
                        | "comInterfaceProxyStub"
                        | "comInterfaceExternalProxyStub"
                        | "clrClass"
                        | "clrSurrogate"
                        | "activatableClass",
                    ) => return Err(STATUS_NOT_SUPPORTED),
                    _ => {}
                }
                parents.push(local_name);
            }
            XmlEvent::EndElement => {
                parents.pop().ok_or(CANT_GENERATE)?;
                setting = None;
            }
            XmlEvent::Text(text) if !text.trim().is_empty() => {
                if parents.is_empty() {
                    return Err(CANT_GENERATE);
                }
                if let Some(key) = &setting {
                    result
                        .settings
                        .entry(key.clone())
                        .or_default()
                        .push_str(&text);
                } else if parents.last().is_some_and(|p| p == "windowClass") {
                    let name = text.trim().to_owned();
                    let actual = if versioned {
                        format!("{assembly_version}!{name}")
                    } else {
                        name.clone()
                    };
                    classes.push((name, actual, filename(&result.files)?));
                }
            }
            _ => {}
        }
    }
    if !opened || !parents.is_empty() {
        return Err(CANT_GENERATE);
    }
    result.dlls = string_section(&result.files, &[]);
    result.classes = string_section(&[], &classes);
    result.libraries = library_section(&libraries);
    Ok(result)
}

// Keep the section bytes and separate lookup indices alive until the
// last activation, explicit reference and in-flight query have released.
#[derive(Default)]
pub(super) struct Section {
    pub bytes: Vec<u8>,
    pub strings: HashMap<String, (usize, usize)>,
    pub guids: HashMap<[u8; 16], (usize, usize)>,
    pub global: usize,
}

fn fields(buffer: &mut [u8], offset: usize, values: &[usize]) {
    for (chunk, value) in buffer[offset..].chunks_exact_mut(4).zip(values) {
        chunk.copy_from_slice(&(*value as u32).to_le_bytes());
    }
}

fn append_string(bytes: &mut Vec<u8>, text: &str) -> usize {
    let start = bytes.len();
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let len = bytes.len() - start;
    bytes.extend_from_slice(&[0; 2]);
    len
}

fn align(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
}

fn string_section(files: &[String], classes: &[(String, String, String)]) -> Section {
    let count = files.len() + classes.len();
    let mut result = Section::default();
    let bytes = &mut result.bytes;
    bytes.resize(44 + count * 24, 0);
    fields(bytes, 0, &[0x64487353, 44, 0, 0, 0, count, 44]);
    for i in 0..count {
        let name = if let Some(file) = files.get(i) {
            file
        } else {
            &classes[i].0
        };
        let index = 44 + i * 24;
        let normalized = name.to_uppercase();
        let hash = normalized
            .encode_utf16()
            .fold(0u32, |h, c| h.wrapping_mul(65599).wrapping_add(c as u32));
        let start = bytes.len();
        let len = append_string(bytes, name);
        align(bytes);
        let data = bytes.len();
        if classes.is_empty() {
            bytes.resize(data + 20, 0);
            fields(bytes, data, &[20, 2]);
        } else {
            let (_, actual, module) = &classes[i];
            bytes.resize(data + 24, 0);
            let n = append_string(bytes, actual);
            let module_start = bytes.len();
            let m = append_string(bytes, module);
            fields(bytes, data, &[24, 0, n, 24, m, module_start]);
        }
        let size = bytes.len() - data;
        fields(bytes, index, &[hash as usize, start, len, data, size, 1]);
        result.strings.entry(normalized).or_insert((data, size));
        align(bytes);
    }
    result
}

fn library_section(libraries: &[Library]) -> Section {
    let mut result = Section::default();
    let bytes = &mut result.bytes;
    bytes.resize(40, 0);
    let mut names = Vec::new();
    for lib in libraries {
        let start = bytes.len();
        let len = append_string(bytes, &lib.filename);
        names.push((start, len));
    }
    align(bytes);
    let start = bytes.len();
    result.global = start - 40;
    fields(
        bytes,
        0,
        &[
            0x64487347,
            40,
            0,
            0,
            0,
            libraries.len(),
            start,
            0,
            40,
            result.global,
        ],
    );
    bytes.resize(start + libraries.len() * 28, 0);
    for (i, lib) in libraries.iter().enumerate() {
        let index = start + i * 28;
        let data = bytes.len();
        bytes.resize(data + 32, 0);
        let help_len = append_string(bytes, &lib.help);
        let size = bytes.len() - data;
        let version = (lib.version[1] as usize) << 16 | lib.version[0] as usize;
        fields(
            bytes,
            data,
            &[
                32,
                0,
                names[i].1,
                names[i].0,
                (lib.flags as usize) << 16,
                help_len,
                32,
                version,
            ],
        );
        bytes[index..index + 16].copy_from_slice(&lib.guid);
        fields(bytes, index + 16, &[data, size, 1]);
        result.guids.entry(lib.guid).or_insert((data, size));
        align(bytes);
    }
    result
}
