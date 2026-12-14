//! Inspect assembly identities without binding or executing their code.
//! Display-name fields follow Fusion's IAssemblyName format. ECMA-335,
//! II.22.2 supplies the manifest name, public key, culture and version.

use super::tokens::{self, Hr};
use crate::com::{read_guid, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::{clr::metadata::AssemblyImage, fusion};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;

const FUSION_E_INVALID_NAME: HRESULT = 0x8013_1047u32 as i32;
const BAD_IMAGE: HRESULT = 0x8007_000bu32 as i32;

#[derive(Default)]
pub(in crate::misc) struct Query {
    pub simple: String,
    pub culture: Option<String>,
    version: Vec<u16>,
    token: Option<Option<[u8; 8]>>,
    architecture: Option<String>,
}

fn component(s: &str) -> bool {
    !s.is_empty()
        && !s.ends_with(['.', ' '])
        && !s.contains([':', '/', '\\', '"', '*', '?', '<', '>', '|', ',', ';', '='])
        && !s.chars().any(char::is_control)
        && crate::path::device_name(s).is_none()
}

impl Query {
    pub fn parse(display: &str) -> Hr<Self> {
        let mut fields = display.split(',').map(str::trim);
        let mut q = Query::default();
        let first = fields.next().unwrap_or_default();
        if !component(first) {
            return Err(FUSION_E_INVALID_NAME);
        }
        q.simple = first.to_owned();
        for part in fields {
            let (attr, value) = part.split_once('=').ok_or(FUSION_E_INVALID_NAME)?;
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(value);
            match attr.trim().to_ascii_lowercase().as_str() {
                "version" if q.version.is_empty() => {
                    for piece in value.split('.') {
                        if q.version.len() == 4 || !piece.bytes().all(|b| b.is_ascii_digit()) {
                            return Err(FUSION_E_INVALID_NAME);
                        }
                        q.version
                            .push(piece.parse().map_err(|_| FUSION_E_INVALID_NAME)?);
                    }
                }
                "culture" if q.culture.is_none() => {
                    if !component(value) {
                        return Err(FUSION_E_INVALID_NAME);
                    }
                    q.culture = Some(if value.eq_ignore_ascii_case("neutral") {
                        String::new()
                    } else {
                        value.to_owned()
                    });
                }
                "publickeytoken" if q.token.is_none() => {
                    q.token = Some(if value.eq_ignore_ascii_case("null") {
                        None
                    } else {
                        if value.len() != 16 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(FUSION_E_INVALID_NAME);
                        }
                        let mut token = [0u8; 8];
                        for (i, b) in token.iter_mut().enumerate() {
                            *b = u8::from_str_radix(&value[2 * i..2 * i + 2], 16)
                                .map_err(|_| FUSION_E_INVALID_NAME)?;
                        }
                        Some(token)
                    });
                }
                "processorarchitecture"
                    if q.architecture.is_none()
                        && ["MSIL", "x86", "IA64", "AMD64", "ARM", "ARM64"]
                            .iter()
                            .any(|a| a.eq_ignore_ascii_case(value)) =>
                {
                    q.architecture = Some(value.to_owned());
                }
                _ => return Err(FUSION_E_INVALID_NAME),
            }
        }
        Ok(q)
    }

    pub fn matches(&self, image: &AssemblyImage, bytes: &[u8]) -> bool {
        let Some(row) = image.assemblies.first() else {
            return false;
        };
        if !image
            .get_string(row.name)
            .eq_ignore_ascii_case(&self.simple)
            || !row.version.starts_with(&self.version)
            || self
                .culture
                .as_ref()
                .is_some_and(|s| !image.get_string(row.culture).eq_ignore_ascii_case(s))
            || self.architecture.as_ref().is_some_and(|s| {
                !architecture(image, bytes).is_some_and(|a| a.eq_ignore_ascii_case(s))
            })
        {
            return false;
        }
        match &self.token {
            None => true,
            Some(None) => row.public_key == 0,
            Some(Some(value)) => {
                tokens::token(image.get_blob(row.public_key)).as_ref() == Ok(value)
            }
        }
    }
}

fn architecture(image: &AssemblyImage, bytes: &[u8]) -> Option<&'static str> {
    let nt = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
    match u16::from_le_bytes(bytes.get(nt + 4..nt + 6)?.try_into().ok()?) {
        0x14c if image.cor20.flags & 3 == 1 => Some("MSIL"),
        0x14c => Some("x86"),
        0x8664 => Some("AMD64"),
        0x200 => Some("IA64"),
        0x1c4 => Some("ARM"),
        0xaa64 => Some("ARM64"),
        _ => None,
    }
}

pub(super) fn display_name(image: &AssemblyImage) -> Hr<String> {
    let row = image.assemblies.first().ok_or(BAD_IMAGE)?;
    let name = image.get_string(row.name);
    let culture = image.get_string(row.culture);
    if !component(name) || (!culture.is_empty() && !component(culture)) {
        return Err(BAD_IMAGE);
    }
    let [a, b, c, d] = row.version;
    let culture = if culture.is_empty() {
        "neutral"
    } else {
        culture
    };
    let key = if row.public_key == 0 {
        String::from("null")
    } else {
        tokens::token(image.get_blob(row.public_key))?
            .into_iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let mut display =
        format!("{name}, Version={a}.{b}.{c}.{d}, Culture={culture}, PublicKeyToken={key}");
    if let Some(arch) = architecture(image, &image.raw) {
        display.push_str(", processorArchitecture=");
        display.push_str(arch);
    }
    Ok(display)
}

pub unsafe extern "win64" fn GetAssemblyIdentityFromFile(
    file: LPCWSTR,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if file.is_null() || iid.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(iid) else {
        return E_INVALIDARG;
    };
    let wants_ref = iid == super::isolation::IID_IReferenceIdentity;
    let wants_def = iid == super::isolation::IID_IDefinitionIdentity;
    if iid != fusion::IID_IAssemblyName && iid != IID_IUnknown && !wants_ref && !wants_def {
        return E_NOINTERFACE;
    }
    let name = super::read_image(file).and_then(|(bytes, _)| {
        let image = AssemblyImage::parse(&bytes).map_err(|_| BAD_IMAGE)?;
        display_name(&image)
    });
    match name {
        Ok(display) if wants_ref || wants_def => {
            match super::isolation::create_identity_from_display(&display, wants_def) {
                Ok(ptr) => {
                    out.write_unaligned(ptr);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        Ok(display) => fusion::CreateAssemblyNameObject(
            out,
            crate::strings::to_wide_z(&display).as_ptr(),
            fusion::CANOF_PARSE_DISPLAY_NAME,
            null_mut(),
        ),
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;

    #[test]
    fn partial_or_strong_display_names_require_the_matching_manifest() {
        let raw = TestAsmBuilder::new("Worker").build();
        let image = AssemblyImage::parse(&raw).unwrap();
        let full = display_name(&image).unwrap();
        assert!(full.starts_with("Worker, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null"));
        for valid in [
            full.as_str(),
            "worker, Version=1.0",
            "Worker, culture=NEUTRAL",
            "Worker, PublicKeyToken=null",
        ] {
            assert!(Query::parse(valid).unwrap().matches(&image, &raw));
        }
        for mismatch in [
            "Other",
            "Worker, Version=2",
            "Worker, PublicKeyToken=0123456789ABCDEF",
            "Worker, Culture=fr",
        ] {
            assert!(!Query::parse(mismatch).unwrap().matches(&image, &raw));
        }
        for invalid in [
            r"..\Worker",
            "Worker, Version=1.0, version=2",
            "Worker, PublicKeyToken=AB",
            "Worker, Culture=..",
        ] {
            assert!(Query::parse(invalid).is_err());
        }
    }

    #[test]
    fn get_assembly_identity_from_file_supports_isolation_interfaces() {
        use crate::com::{com_call_release, com_call_slot_raw};
        use crate::misc::ole32::CoTaskMemFree;
        use crate::strings::{from_wide, to_wide_z};

        let raw = TestAsmBuilder::new("IsoProbe").build();
        let root = std::env::temp_dir().join(format!("clr_iso_file_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_iso_file_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        std::fs::write(root.join("probe.dll"), &raw).unwrap();
        let file_w = to_wide_z(&format!(r"{prefix}\probe.dll"));

        unsafe {
            for iid in [
                super::super::isolation::IID_IReferenceIdentity,
                super::super::isolation::IID_IDefinitionIdentity,
            ] {
                let mut obj = null_mut();
                assert_eq!(GetAssemblyIdentityFromFile(file_w.as_ptr(), &iid, &raw mut obj), S_OK);
                assert!(!obj.is_null());
                let attr_name = to_wide_z("Name");
                let mut val: LPWSTR = null_mut();
                assert_eq!(
                    com_call_slot_raw(
                        obj,
                        3,
                        &[0, attr_name.as_ptr() as u64, (&raw mut val) as u64],
                    )
                    .unwrap() as HRESULT,
                    S_OK
                );
                assert_eq!(from_wide(val), "IsoProbe");
                CoTaskMemFree(val.cast());
                assert_eq!(com_call_release(obj), 0);
            }
        }
        let _ = std::fs::remove_file(root.join("probe.dll"));
        let _ = std::fs::remove_dir(root);
    }
}
