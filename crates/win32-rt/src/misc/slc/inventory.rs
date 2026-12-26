//! Legacy Software Asset Management (SAM) inventory. Windows SDK slpublic.h
//! and the archived SLInstallSAMLicense / SLGetSAMLicense contracts define
//! these records as application-keyed XML byte buffers. Preserve the exact
//! byte encoding supplied by the guest, separately from product licensing.
//!
//! This inventory belongs to the current guest process. Nothing is persisted
//! on the host and no record grants rights, authenticates a product, or feeds
//! the licensing status, policy or genuine-state queries.

use super::queries::{outputs, read_id, Id};
use super::LMEM_ZEROINIT;
use crate::kernel32::memory::{inaccessible, LocalAlloc};
use crate::misc::webservices::xml::{decode_xml_bytes, parse_xml_events, XmlEvent};
use crate::types::*;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

const SL_E_LICENSE_FILE_NOT_INSTALLED: HRESULT = 0xc004_f011u32 as i32;
const SL_E_LUA_ACCESSDENIED: HRESULT = 0xc004_f025u32 as i32;
const MAX_XML: usize = 64 * 1024;
const MAX_APPLICATIONS: usize = 256;

static INVENTORY: Mutex<BTreeMap<Id, Arc<[u8]>>> = Mutex::new(BTreeMap::new());

pub(super) fn document(bytes: &[u8]) -> bool {
    let Ok(decoded) = decode_xml_bytes(bytes, 0) else {
        return false;
    };
    let text = decoded.strip_suffix('\0').unwrap_or(&decoded);
    // Limit the work of namespace scope construction before parsing.
    // The inventory never resolves external declarations.
    if text.contains('\0')
        || text.contains("<!DOCTYPE")
        || text.contains("<!ENTITY")
        || text.matches('<').count() > 512
        || text.matches("xmlns").count() > 64
    {
        return false;
    }
    let Ok(events) = parse_xml_events(text) else {
        return false;
    };
    let mut root = false;
    let mut depth = 0usize;
    for event in events {
        match event {
            XmlEvent::StartElement { .. } => {
                if depth == 0 && root {
                    return false;
                }
                root = true;
                depth += 1;
            }
            XmlEvent::EndElement if depth != 0 => depth -= 1,
            XmlEvent::EndElement => return false,
            XmlEvent::Text(_) | XmlEvent::CDataStart if depth == 0 => return false,
            _ => {}
        }
    }
    root && depth == 0
}

pub unsafe extern "win64" fn SLInstallSAMLicense(
    app: *const GUID,
    length: u32,
    data: *const u8,
) -> HRESULT {
    let Some(app) = read_id(app) else {
        return E_INVALIDARG;
    };
    let length = length as usize;
    if data.is_null()
        || length == 0
        || length > MAX_XML
        || inaccessible(data as usize, length, false).is_some()
    {
        return E_INVALIDARG;
    }
    let mut bytes = vec![0; length];
    if !crate::crash::safe_read(data as u64, &mut bytes) {
        return E_INVALIDARG;
    }
    if !document(&bytes) {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    }
    let mut map = INVENTORY.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_APPLICATIONS && !map.contains_key(&app) {
        return E_OUTOFMEMORY;
    }
    map.insert(app, Arc::from(bytes));
    S_OK
}

pub unsafe extern "win64" fn SLGetSAMLicense(
    app: *const GUID,
    length: *mut u32,
    data: *mut *mut u8,
) -> HRESULT {
    let Some(app) = read_id(app) else {
        return E_INVALIDARG;
    };
    if !outputs(&[(length as usize, 4), (data as usize, size_of::<*mut u8>())]) {
        return E_INVALIDARG;
    }
    let bytes = INVENTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&app)
        .cloned();
    let Some(bytes) = bytes else {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    };
    let result = LocalAlloc(LMEM_ZEROINIT, bytes.len()).cast::<u8>();
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), result, bytes.len());
    length.write_unaligned(bytes.len() as u32);
    data.write_unaligned(result);
    S_OK
}

pub unsafe extern "win64" fn SLGetInstalledSAMLicenseApplications(
    count: *mut u32,
    ids: *mut *mut GUID,
) -> HRESULT {
    if !outputs(&[(count as usize, 4), (ids as usize, size_of::<*mut GUID>())]) {
        return E_INVALIDARG;
    }
    let keys = INVENTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .copied()
        .collect::<Vec<_>>();
    let mut list = null_mut();
    if !keys.is_empty() {
        list = LocalAlloc(LMEM_ZEROINIT, keys.len() * size_of::<GUID>()).cast::<GUID>();
        if list.is_null() {
            return E_OUTOFMEMORY;
        }
        for (i, &(data1, data2, data3, data4)) in keys.iter().enumerate() {
            list.add(i).write_unaligned(GUID {
                data1,
                data2,
                data3,
                data4,
            });
        }
    }
    count.write_unaligned(keys.len() as u32);
    ids.write_unaligned(list);
    S_OK
}

pub unsafe extern "win64" fn SLUninstallSAMLicense(app: *const GUID) -> HRESULT {
    let Some(id) = read_id(app) else {
        return E_INVALIDARG;
    };
    let admin = super::events::is_administrator();
    let mut map = INVENTORY.lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&id) {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    }
    if !admin {
        return SL_E_LUA_ACCESSDENIED;
    }
    map.remove(&id);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use std::ptr::null;

    const APP: GUID = GUID {
        data1: 0xa437b00b,
        data2: 7,
        data3: 17,
        data4: [5; 8],
    };
    const ALT: GUID = GUID {
        data1: 0xbb0021,
        ..APP
    };

    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let mut map = INVENTORY.lock().unwrap_or_else(|e| e.into_inner());
            for item in [APP, ALT] {
                map.remove(&(item.data1, item.data2, item.data3, item.data4));
            }
        }
    }

    #[test]
    fn inventory_xml_requires_one_document_and_rejects_external_declarations() {
        for invalid in [
            "",
            "x",
            " <asset> ",
            "<a/><b/>",
            "<a></b>",
            "<!DOCTYPE a><a/>",
            "<a/>\0\0",
        ] {
            assert!(!document(invalid.as_bytes()));
        }
        assert!(document(b"<?xml version=\"1.0\"?><asset><name /></asset>"));
        assert!(document(&[0xfe, 0xff, 0, 60, 0, 65, 0, 47, 0, 62]));
    }

    #[test]
    fn asset_inventory_returns_independent_copies_and_preserves_old_data_on_failure() {
        let _cleanup = Cleanup;
        let mut record = *b"<asset id='one'/>";
        let wide: Vec<u8> = "<asset>Σ</asset>\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut odd = [0x55u8; 35];
        unsafe {
            let app = odd.as_mut_ptr().add(1).cast::<GUID>();
            app.write_unaligned(APP);
            let n = odd.as_mut_ptr().add(17).cast::<u32>();
            let ptr = odd.as_mut_ptr().add(23).cast::<*mut u8>();
            let before = odd;
            assert_eq!(
                SLGetSAMLicense(app, n, ptr),
                SL_E_LICENSE_FILE_NOT_INSTALLED
            );
            assert_eq!(SLUninstallSAMLicense(app), SL_E_LICENSE_FILE_NOT_INSTALLED);
            assert_eq!(
                SLInstallSAMLicense(null(), 8, record.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLInstallSAMLicense(app, 1, 1usize as *const u8),
                E_INVALIDARG
            );
            assert_eq!(
                SLInstallSAMLicense(app, MAX_XML as u32 + 1, record.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(odd, before);
            assert_eq!(
                SLInstallSAMLicense(app, record.len() as u32, record.as_ptr()),
                S_OK
            );
            record.fill(0);
            assert_eq!(
                SLInstallSAMLicense(app, 2, b"<>".as_ptr()),
                SL_E_LICENSE_FILE_NOT_INSTALLED
            );
            assert_eq!(SLGetSAMLicense(app, n, ptr), S_OK);
            let saved = ptr.read_unaligned();
            assert_eq!(n.read_unaligned() as usize, record.len());
            assert_eq!(
                std::slice::from_raw_parts(saved, record.len()),
                b"<asset id='one'/>"
            );
            assert_eq!(
                SLInstallSAMLicense(app, wide.len() as u32, wide.as_ptr()),
                S_OK
            );
            assert_eq!(SLGetSAMLicense(app, n, ptr), S_OK);
            assert_eq!(n.read_unaligned() as usize, wide.len());
            assert_eq!(
                std::slice::from_raw_parts(ptr.read_unaligned(), wide.len()),
                wide
            );
            assert_eq!(
                std::slice::from_raw_parts(saved, record.len()),
                b"<asset id='one'/>"
            );
            assert!(LocalFree(saved.cast()).is_null());
            assert!(LocalFree(ptr.read_unaligned().cast()).is_null());
            assert_eq!(SLInstallSAMLicense(&ALT, 4, b"<t/>".as_ptr()), S_OK);
            assert_eq!(SLGetInstalledSAMLicenseApplications(n, ptr.cast()), S_OK);
            let ids = ptr.read_unaligned().cast::<GUID>();
            let items = (0..n.read_unaligned() as usize)
                .map(|i| read_id(ids.add(i)))
                .collect::<Vec<_>>();
            assert!(items.contains(&read_id(app)) && items.contains(&read_id(&ALT)));
            assert!(LocalFree(ids.cast()).is_null());
            assert_eq!(
                SLGetInstalledSAMLicenseApplications(n, n.cast()),
                E_INVALIDARG
            );
            assert_eq!((odd[0], odd[22], odd[31]), (0x55, 0x55, 0x55));
            let admin = super::super::events::is_administrator();
            assert_eq!(
                SLUninstallSAMLicense(app),
                if admin { S_OK } else { SL_E_LUA_ACCESSDENIED }
            );
            if admin {
                assert_eq!(
                    SLGetSAMLicense(app, n, ptr),
                    SL_E_LICENSE_FILE_NOT_INSTALLED
                );
            } else {
                assert_eq!(SLGetSAMLicense(app, n, ptr), S_OK);
                assert!(LocalFree(ptr.read_unaligned().cast()).is_null());
            }
        }
    }
}
