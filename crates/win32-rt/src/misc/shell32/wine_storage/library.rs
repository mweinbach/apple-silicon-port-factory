//! Windows SDK SHResolveLibrary. Resolve simpleLocation entries from the
//! Windows 7 Library Description schema using the runtime XMLLite reader.
//! Keep the XML resolver disabled. No location activates a shell extension,
//! contacts a server or modifies a library on disk.
use super::super::{
    wine_inspect::{read_guest_file, FileInfo},
    wine_paths::valid_mutation_path,
    PathCreateFromUrlW, SHGetKnownFolderPath,
};
use super::{hresult_from_win32, interface, read_text, readable};
use crate::com::{com_call_qi, com_call_slot_raw, guid, ComPtr, Guid, IID_IShellItem};
use crate::misc::{ole32, shlwapi, xmllite};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const IID_READER: Guid = guid("7279fc81-709d-4095-b63d-69fe4b0d9030");
const BAD: HRESULT = hresult_from_win32(err::ERROR_INVALID_DATA);
const UNSUPPORTED: HRESULT = hresult_from_win32(err::ERROR_NOT_SUPPORTED);
const XML_LIMIT: usize = 1 << 20;
const TEXT_LIMIT: usize = 32768;
const MAX_LOCATIONS: usize = 256;

struct Reader(ComPtr);

impl Reader {
    unsafe fn open(bytes: &[u8]) -> Result<Self, HRESULT> {
        if bytes.is_empty() || bytes.len() > XML_LIMIT {
            return Err(BAD);
        }
        let stream = ComPtr::from_raw(shlwapi::SHCreateMemStream(
            bytes.as_ptr(),
            bytes.len() as u32,
        ))
        .ok_or(E_OUTOFMEMORY)?;
        let mut raw = null_mut();
        let hr = xmllite::CreateXmlReader(IID_READER.to_bytes().as_ptr(), &mut raw, null_mut());
        if hr < 0 {
            return Err(hr);
        }
        let reader = Self(ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?);
        // Document conformance, no DTD, bounded depth and entity expansion.
        for (key, value) in [(1, 2), (4, 0), (6, 32), (7, TEXT_LIMIT as u64)] {
            reader.call(5, &[key, value])?;
        }
        reader.call(3, &[stream.as_ptr() as u64])?;
        Ok(reader)
    }

    unsafe fn call(&self, slot: usize, args: &[u64]) -> Result<HRESULT, HRESULT> {
        let hr = com_call_slot_raw(self.0.as_ptr(), slot, args).ok_or(E_NOINTERFACE)? as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(hr)
        }
    }

    unsafe fn text(&self, slot: usize) -> Result<String, HRESULT> {
        let mut raw: LPCWSTR = null();
        let mut len = 0u32;
        self.call(
            slot,
            &[&mut raw as *mut _ as u64, &mut len as *mut _ as u64],
        )?;
        let count = len as usize;
        if count > TEXT_LIMIT || !readable(raw, count + 1) {
            return Err(BAD);
        }
        let text = read_text(raw.cast(), true, count + 1).map_err(|_| BAD)?;
        if text.encode_utf16().count() != count {
            return Err(BAD);
        }
        Ok(text)
    }
}

const ROOT: &str = "libraryDescription";
const LIST: &str = "searchConnectorDescriptionList";
const CONNECTOR: &str = "searchConnectorDescription";
const LOCATION: &str = "simpleLocation";
const URL: &str = "url";

#[derive(Default)]
struct Description {
    elements: Vec<String>,
    seen_root: bool,
    named: bool,
    seen_list: bool,
    location: bool,
    url: bool,
    text: String,
    urls: Vec<String>,
}

impl Description {
    fn start(&mut self, name: String, namespace: String) -> Result<(), HRESULT> {
        if !matches!(
            namespace.as_str(),
            "http://schemas.microsoft.com/windows/2009/library"
                | "https://schemas.microsoft.com/windows/2009/library"
        ) {
            return Err(UNSUPPORTED);
        }
        let parent = self.elements.last().map(String::as_str);
        match name.as_str() {
            ROOT if parent.is_none() && !self.seen_root => self.seen_root = true,
            "name" if parent == Some(ROOT) && !self.named => self.text.clear(),
            LIST if parent == Some(ROOT) && !self.seen_list => self.seen_list = true,
            CONNECTOR if parent == Some(LIST) => {
                if self.urls.len() >= MAX_LOCATIONS {
                    return Err(BAD);
                }
                self.location = false;
                self.url = false;
            }
            LOCATION if parent == Some(CONNECTOR) && !self.location => self.location = true,
            URL if parent == Some(LOCATION) && !self.url => self.text.clear(),
            ROOT | LIST | CONNECTOR | LOCATION | URL => return Err(BAD),
            _ if parent.is_none() || matches!(parent, Some(LIST | URL | "name")) => {
                return Err(BAD)
            }
            // Shell metadata and the optional serialized link do not replace
            // a missing URL. Only the URL is used to resolve a location.
            _ => {}
        }
        self.elements.push(name);
        Ok(())
    }

    fn end(&mut self) -> Result<(), HRESULT> {
        let name = self.elements.pop().ok_or(BAD)?;
        match name.as_str() {
            "name" if self.elements.len() == 1 => {
                if self.named || self.text.trim().is_empty() {
                    return Err(BAD);
                }
                self.named = true;
            }
            URL => {
                let url = self.text.trim();
                if url.is_empty() {
                    return Err(BAD);
                }
                self.urls.push(url.to_owned());
                self.url = true;
            }
            LOCATION | CONNECTOR if !self.url => return Err(UNSUPPORTED),
            _ => {}
        }
        Ok(())
    }
}

unsafe fn locations(bytes: &[u8]) -> Result<Vec<String>, HRESULT> {
    let reader = Reader::open(bytes)?;
    let mut desc = Description::default();
    let mut kind = 0u32;
    while reader.call(6, &[&mut kind as *mut _ as u64])? == S_OK {
        match kind {
            1 => {
                desc.start(reader.text(14)?, reader.text(13)?)?;
                if reader.call(20, &[])? != FALSE {
                    desc.end()?;
                }
            }
            15 => {
                if desc.elements.last() != Some(&reader.text(14)?) {
                    return Err(BAD);
                }
                desc.end()?;
            }
            3 | 4 | 13 => {
                if matches!(desc.elements.last().map(String::as_str), Some(URL | "name")) {
                    desc.text.push_str(&reader.text(16)?);
                    if desc.text.len() > TEXT_LIMIT {
                        return Err(BAD);
                    }
                }
            }
            7 | 8 | 17 => {}
            _ => return Err(BAD),
        }
    }
    if !desc.seen_root || !desc.named || !desc.seen_list || !desc.elements.is_empty() {
        return Err(BAD);
    }
    Ok(desc.urls)
}

unsafe fn take_path(raw: LPWSTR) -> Result<String, HRESULT> {
    if raw.is_null() {
        return Err(E_POINTER);
    }
    let path = read_text(raw.cast(), true, TEXT_LIMIT).map_err(hresult_from_win32);
    ole32::CoTaskMemFree(raw.cast());
    path
}

unsafe fn resolve(url: &str) -> Result<(), HRESULT> {
    let (scheme, body) = url.split_once(':').ok_or(BAD)?;
    let path = if scheme.eq_ignore_ascii_case("knownfolder") {
        let guid = ole32::parse_guid_str(body).ok_or(BAD)?;
        let mut raw = null_mut();
        let hr = SHGetKnownFolderPath(guid.as_ptr(), 0, null_mut(), &mut raw);
        if hr < 0 {
            return Err(hr);
        }
        take_path(raw)?
    } else if scheme.eq_ignore_ascii_case("file") {
        if body.contains(['?', '#']) || body.contains("%00") {
            return Err(BAD);
        }
        let mut buf = vec![0u16; TEXT_LIMIT];
        let mut size = buf.len() as u32;
        let hr = PathCreateFromUrlW(to_wide_z(url).as_ptr(), buf.as_mut_ptr(), &mut size, 0);
        if hr < 0 {
            return Err(hr);
        }
        String::from_utf16(&buf[..size as usize]).map_err(|_| BAD)?
    } else {
        return Err(UNSUPPORTED);
    };
    if crate::path::is_unc_path(&path) || !valid_mutation_path(&path) {
        return Err(UNSUPPORTED);
    }
    let info = FileInfo::read(&path).map_err(hresult_from_win32)?;
    if !info.is_dir() {
        return Err(hresult_from_win32(267));
    } // ERROR_DIRECTORY
    Ok(())
}

unsafe fn resolve_library(item: *mut c_void) -> Result<(), HRESULT> {
    if !interface(item, 3) {
        return Err(E_INVALIDARG);
    }
    let mut raw = null_mut();
    let hr = com_call_qi(item, &IID_IShellItem, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if !interface(raw, 6) {
        return Err(E_NOINTERFACE);
    }
    let shell = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    let mut name: LPWSTR = null_mut();
    let hr = com_call_slot_raw(
        shell.as_ptr(),
        5,
        &[0x8005_8000, &mut name as *mut _ as u64],
    )
    .ok_or(E_NOINTERFACE)? as HRESULT; // IShellItem::GetDisplayName(SIGDN_FILESYSPATH)
    if hr < 0 {
        return Err(hr);
    }
    let path = take_path(name)?;
    if !path.to_ascii_lowercase().ends_with(".library-ms")
        || crate::path::is_unc_path(&path)
        || !valid_mutation_path(&path)
    {
        return Err(E_INVALIDARG);
    }
    let data = read_guest_file(&path, XML_LIMIT)
        .map_err(hresult_from_win32)?
        .ok_or(hresult_from_win32(err::ERROR_FILE_NOT_FOUND))?;
    for url in locations(&data)? {
        resolve(&url)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn SHResolveLibrary(item: *mut c_void) -> HRESULT {
    resolve_library(item).map_or_else(|hr| hr, |_| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{
        wine_dialog::testing::Mount, wine_redirect::tests::Hive, SHCreateItemFromParsingName,
    };

    fn description(urls: &[&str]) -> String {
        let mut text = r#"<?xml version="1.0"?><libraryDescription xmlns="http://schemas.microsoft.com/windows/2009/library"><name>Guest library</name><searchConnectorDescriptionList>"#.to_owned();
        for url in urls {
            text.push_str(&format!("<searchConnectorDescription><simpleLocation><url>{url}</url></simpleLocation></searchConnectorDescription>"));
        }
        text.push_str("</searchConnectorDescriptionList></libraryDescription>");
        text
    }

    #[test]
    fn every_location_must_resolve_under_a_guest_mount() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = Mount::new();
        let user = Hive::isolated(0x8000_0001usize as HANDLE);
        user.set("Personal", r"Q:\TestShell\Docs");
        let file = dir.root.join("test.library-ms");
        let first = "file:///Q:/TestShell/Guest%20Data";
        let second = "knownfolder:{FDD39AD0-238F-46AF-ADB4-6C85480369C7}";
        let source = description(&[first, second]);
        std::fs::write(&file, &source).unwrap();
        std::fs::create_dir(dir.root.join("Guest Data")).unwrap();
        unsafe {
            let mut raw = null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    to_wide_z(r"Q:\TestShell\test.library-ms").as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut raw
                ),
                S_OK
            );
            let item = ComPtr::from_raw(raw).unwrap();
            assert_eq!(SHResolveLibrary(null_mut()), E_INVALIDARG);
            assert!(SHResolveLibrary(item.as_ptr()) < 0);
            std::fs::create_dir(dir.root.join("Docs")).unwrap();
            assert_eq!(SHResolveLibrary(item.as_ptr()), S_OK);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
            std::fs::write(
                &file,
                description(&[first, "file:///Q:/TestShell/test.library-ms"]),
            )
            .unwrap();
            assert_eq!(SHResolveLibrary(item.as_ptr()), hresult_from_win32(267));
            std::fs::write(&file, description(&[first, "file://server/share"])).unwrap();
            assert_eq!(SHResolveLibrary(item.as_ptr()), UNSUPPORTED);
            std::fs::write(&file, description(&["https://example.invalid/synthetic"])).unwrap();
            assert_eq!(SHResolveLibrary(item.as_ptr()), UNSUPPORTED);
        }
    }

    #[test]
    fn xml_reader_rejects_dtd_invalid_nesting_and_unknown_namespaces() {
        unsafe {
            let sample = description(&["file:///Q:/Doc&amp;Data"]);
            let mut utf16 = vec![0xff, 0xfe];
            utf16.extend(sample.encode_utf16().flat_map(u16::to_le_bytes));
            assert_eq!(locations(&utf16).unwrap(), ["file:///Q:/Doc&Data"]);
            let dtd = sample.replace("?><", "?><!DOCTYPE libraryDescription><");
            assert!(locations(dtd.as_bytes()).is_err());
            let duplicate = sample.replace("</url>", "</url><url>file:///Q:/Docs</url>");
            assert_eq!(locations(duplicate.as_bytes()), Err(BAD));
            assert!(locations(b"<libraryDescription/>").is_err());
            assert!(locations(b"<invalid").is_err());
            assert!(locations(&vec![b' '; XML_LIMIT + 1]).is_err());
        }
    }
}
