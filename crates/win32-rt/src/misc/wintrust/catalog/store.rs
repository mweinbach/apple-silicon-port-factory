//! CRYPTCATSTORE lifetime and unsigned catalog editing. Win64 layout,
//! acquisition flags and pointer ownership follow the Windows SDK mscat.h.
//! Member and attribute wire formats use the checked decoder in catalog.rs.
//! Editing never creates signatures or promotes a member to trusted status.

use super::*;
use crate::misc::wintrust::guest::{boolean, Guest, INVALID};

const CREATE_NEW: u32 = 1;
const OPEN_ALWAYS: u32 = 2;
const EXISTS: u32 = 0x8009_2005; // CRYPT_E_EXISTS
const REPLACE: u32 = 0x0004_0000;
const MAX_INPUT: usize = 1024 * 1024;
const MAX_TAG: usize = 128;

#[repr(C)]
pub(super) struct StoreInfo {
    size: u32,
    version: u32,
    filename: usize,
    provider: usize,
    encoding: u32,
    flags: u32,
    reserved: usize,
    attrs: usize,
    message: usize,
    sorted: usize,
}
const _: () = assert!(size_of::<StoreInfo>() == 64);

pub(super) struct Backing {
    record: Record<StoreInfo>,
    // The caller can still hold a pointer returned before a replacement.
    // Keep that storage live but remove it from the active cursor set.
    retired: Vec<Attribute>,
    footprint: usize,
}

impl Catalog {
    pub(super) fn empty(version: u32) -> Self {
        let version = if version == 0 { 0x100 } else { version };
        Self {
            header: encode::header(version),
            version,
            unsigned: true,
            members: Vec::new(),
            attributes: Vec::new(),
            extra_extensions: Vec::new(),
            backing: None,
        }
    }

    pub(super) fn bind(mut self, path: String, flags: u32, footprint: usize) -> Self {
        let version = self.version;
        self.backing = Some(Backing {
            record: Record::new(path, |filename| StoreInfo {
                size: size_of::<StoreInfo>() as u32,
                version,
                filename,
                provider: 0,
                encoding: ENCODING,
                flags,
                reserved: 0,
                attrs: 0,
                message: 0,
                sorted: 0,
            }),
            retired: Vec::new(),
            footprint,
        });
        self
    }

    fn reserve(&mut self, bytes: usize) -> Result<()> {
        if !self.unsigned {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let backing = self.backing.as_mut().ok_or(INVALID)?;
        let required = backing
            .footprint
            .checked_add(bytes)
            .ok_or(CRYPT_E_ASN1_LARGE)?;
        if required > MAX_CATALOG_BYTES {
            return Err(CRYPT_E_ASN1_LARGE);
        }
        backing.footprint = required;
        Ok(())
    }

    fn store_pointer(&self) -> Option<*mut c_void> {
        self.backing.as_ref().map(|backing| backing.record.ptr())
    }

    unsafe fn destination(&self) -> Result<String> {
        let store = Guest::new(self.store_pointer().ok_or(INVALID)?);
        if store.u32(0)? != 64 || store.u32(4)? != self.version || store.u32(24)? != ENCODING {
            return Err(INVALID);
        }
        // The SDK explicitly allows callers to specify pwszP7File prior
        // to persistence. No other writable public pointer owns storage.
        guest_path(&store.pointer(8)?.wide()?)
    }
}

pub(super) unsafe fn open(
    name: *const u16,
    flags: u32,
    provider: usize,
    version: u32,
    encoding: u32,
) -> Result<Catalog> {
    if name.is_null() {
        return Err(INVALID);
    }
    if !matches!(flags, 0 | CREATE_NEW | OPEN_ALWAYS | CRYPTCAT_OPEN_EXISTING)
        || provider != 0
        || !matches!(version, 0 | 0x100 | 0x200)
        || !matches!(encoding, 0 | ENCODING)
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let name = guest_path(&guest_wide_string(name)?)?;
    if flags == CREATE_NEW {
        publish::store(&name, &[], true, false)?;
        return Ok(Catalog::empty(version).bind(name, flags, 0));
    }
    let bytes = match read_catalog(&name) {
        Err(err::ERROR_FILE_NOT_FOUND) if flags == OPEN_ALWAYS => {
            publish::store(&name, &[], false, false)?;
            Vec::new()
        }
        other => other?,
    };
    if flags == OPEN_ALWAYS && bytes.is_empty() {
        return Ok(Catalog::empty(version).bind(name, flags, 0));
    }
    Ok(Catalog::parse(&bytes)?.bind(name, flags, bytes.len()))
}

pub unsafe extern "win64" fn CryptCATStoreFromHandle(handle: HANDLE) -> *mut c_void {
    query(handle, |catalog| catalog.store_pointer().ok_or(INVALID))
}

pub unsafe extern "win64" fn CryptCATHandleFromStore(store: *const c_void) -> HANDLE {
    if !store.is_null() {
        for handle in CATALOGS.keys() {
            if CATALOGS.with(handle, |c| c.store_pointer()).flatten() == Some(store.cast_mut()) {
                return handle as HANDLE;
            }
        }
    }
    set_last_error(INVALID);
    INVALID_HANDLE_VALUE
}

fn put(handle: HANDLE, operation: impl FnOnce(&mut Catalog) -> Result<*mut c_void>) -> *mut c_void {
    match CATALOGS
        .with_mut(handle as usize, operation)
        .unwrap_or(Err(INVALID))
    {
        Ok(ptr) => ptr,
        Err(code) => {
            set_last_error(code);
            null_mut()
        }
    }
}

fn valid_tag(name: &str, limit: usize) -> Result<()> {
    if name.is_empty() || name.encode_utf16().count() > limit || name.chars().any(char::is_control)
    {
        return Err(INVALID);
    }
    Ok(())
}

// The native SIP input is a SIP_INDIRECT_DATA and any nested storage.
// The catalog also exposes DER in sEncodedIndirectData. Verify either
// representation by decoding the complete result before inserting it.
unsafe fn indirect(data: Guest, len: usize) -> Result<Vec<u8>> {
    if len == 0 || len > MAX_INPUT {
        return Err(INVALID);
    }
    data.span(len, false)?;
    if data.read::<1>(0)? == [0x30] {
        let bytes = data.bytes(len, MAX_INPUT)?;
        if sequence(&bytes)
            .and_then(|fields| catalog_indirect(fields.0))
            .is_ok()
        {
            return Ok(bytes);
        }
    }
    if len < 64 {
        return Err(INVALID);
    }
    let encode = super::super::WVTAsn1SpcIndirectDataContentEncode;
    let mut needed = 0;
    if encode(1, std::ptr::null(), data.ptr(), null_mut(), &mut needed) == 0 {
        return Err(last_error());
    }
    if needed as usize > MAX_INPUT {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    let mut bytes = vec![0; needed as usize];
    if encode(
        1,
        std::ptr::null(),
        data.ptr(),
        bytes.as_mut_ptr(),
        &mut needed,
    ) == 0
    {
        return Err(last_error());
    }
    if bytes.len() != needed as usize {
        return Err(INVALID);
    }
    Ok(bytes)
}

pub(super) fn add_member(
    catalog: &mut Catalog,
    filename: Option<String>,
    name: &str,
    subject: &[u8; 16],
    version: u32,
    indirect: &[u8],
) -> Result<*mut c_void> {
    valid_tag(name, MAX_TAG)?;
    if catalog.members.len() >= MAX_CTL_SUBJECTS {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    if catalog
        .members
        .iter()
        .flatten()
        .any(|m| m.record.name.eq_ignore_ascii_case(name))
    {
        return Err(EXISTS);
    }
    let encoded = encode::member(name, subject, version, indirect)?;
    let mut row =
        Member::parse(&encoded, catalog.members.len())?.ok_or(CRYPT_E_ATTRIBUTES_MISSING)?;
    if row.record.name != name {
        return Err(INVALID);
    }
    let ptr = row.record.ptr();
    if let Some(filename) = filename {
        let mut wide: Box<[u16]> = filename.encode_utf16().chain([0]).collect();
        row.record.public.get_mut().filename = wide.as_mut_ptr() as usize;
        row.filename = Some(wide);
    }
    let filename_bytes = row.filename.as_ref().map_or(0, |v| v.len() * 2);
    catalog.reserve(encoded.len() + filename_bytes)?;
    catalog.members.push(Some(row));
    Ok(ptr)
}

pub unsafe extern "win64" fn CryptCATPutMemberInfo(
    handle: HANDLE,
    filename: *const u16,
    tag: *const u16,
    subject: *const u8,
    version: u32,
    size: u32,
    data: *const u8,
) -> *mut c_void {
    put(handle, |catalog| {
        let filename = (!filename.is_null())
            .then(|| Guest::new(filename).wide())
            .transpose()?;
        let name = Guest::new(tag).wide()?;
        let subject = Guest::new(subject).read::<16>(0)?;
        let indirect = indirect(Guest::new(data), size as usize)?;
        add_member(catalog, filename, &name, &subject, version, &indirect)
    })
}

pub(super) fn add_attribute(
    catalog: &mut Catalog,
    owner: Option<*mut c_void>,
    name: &str,
    flags: u32,
    value: &[u8],
) -> Result<*mut c_void> {
    valid_tag(name, 1024)?;
    // Only simple names and raw/string values map to CAT_NAMEVALUE. Do
    // not silently convert unauthenticated attributes to CTL extensions.
    if flags & !(0x1000_0000 | 0x0100_0000 | REPLACE | 0x0003_0000 | 1) != 0
        || flags & 0x0003_0000 == 0x0003_0000
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let entries = catalog.attributes(owner)?;
    let existing = entries
        .iter()
        .position(|a| a.record.name.eq_ignore_ascii_case(name));
    if existing.is_some() && flags & REPLACE == 0 {
        return Err(EXISTS);
    }
    if existing.is_none() && entries.len() >= MAX_CMS_AUTH_ATTRS {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    let encoded = encode::attribute(name, flags & !REPLACE, value);
    let entry = Attribute::parse(&encoded)?;
    let address = entry.record.ptr();
    catalog.reserve(encoded.len() + 32)?;
    let entries = if let Some(owner) = owner {
        &mut catalog
            .members
            .iter_mut()
            .flatten()
            .find(|m| m.record.ptr() == owner)
            .ok_or(INVALID)?
            .attributes
    } else {
        &mut catalog.attributes
    };
    if let Some(idx) = existing {
        let previous = std::mem::replace(&mut entries[idx], entry);
        catalog
            .backing
            .as_mut()
            .ok_or(INVALID)?
            .retired
            .push(previous);
    } else {
        entries.push(entry);
    }
    Ok(address)
}

unsafe fn attribute(
    handle: HANDLE,
    owner: Option<*mut c_void>,
    tag: *const u16,
    flags: u32,
    length: u32,
    bytes: *const u8,
) -> *mut c_void {
    put(handle, |catalog| {
        let name = Guest::new(tag).wide()?;
        let value = Guest::new(bytes).bytes(length as usize, MAX_INPUT)?;
        add_attribute(catalog, owner, &name, flags, &value)
    })
}

pub unsafe extern "win64" fn CryptCATPutAttrInfo(
    handle: HANDLE,
    owner: *mut c_void,
    tag: *const u16,
    flags: u32,
    length: u32,
    bytes: *const u8,
) -> *mut c_void {
    attribute(handle, Some(owner), tag, flags, length, bytes)
}

pub unsafe extern "win64" fn CryptCATPutCatAttrInfo(
    handle: HANDLE,
    tag: *const u16,
    flags: u32,
    length: u32,
    bytes: *const u8,
) -> *mut c_void {
    attribute(handle, None, tag, flags, length, bytes)
}

pub unsafe extern "win64" fn CryptCATPersistStore(handle: HANDLE) -> i32 {
    boolean((|| {
        // Stage all mutable guest input before opening the output. Release
        // the catalog table lock before any file I/O.
        let (destination, bytes) = CATALOGS
            .with(handle as usize, |catalog| -> Result<_> {
                Ok((catalog.destination()?, encode::unsigned(catalog)?))
            })
            .ok_or(INVALID)??;
        Catalog::parse(&bytes)?;
        publish::store(&destination, &bytes, true, false)
    })())
}
