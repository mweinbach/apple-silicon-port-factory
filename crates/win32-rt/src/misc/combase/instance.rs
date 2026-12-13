//! Local COM file and storage activation and OLE object embedding.
//!
//! Adapted from Wine 12.0-rc2 dlls/combase/combase.c,
//! dlls/ole32/{ole2.c,tests/compobj.c}, and include/{objidl.idl,oleidl.idl,
//! objbase.h,ole2.h}. Copyright 1995 Martin von Loewis, 1998-1999 Francois
//! Gouget, 1999 Francis Beaudet, Noel Borthwick and Paul Quinn, 1999-2000
//! Marcus Meissner and Abey George, 2002 Ove Kaaven, 2003 Alexandre Julliard,
//! 2005 Juan Lang, 2005-2006 Robert Shearman for CodeWeavers, 2011 Adam
//! Martinson for CodeWeavers and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{com_call_slot, guid, ComPtr, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::clipboard::{copy_target, FormatEtc, Medium};
use crate::misc::ole32::registry::{checked_filename, mounted_file, package_on_file_drop};
use crate::misc::{coml2, ole32};
use crate::strings::to_wide_z;
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null, null_mut};

type Interface = *mut c_void;
type Output = *mut Interface;
type Hr<T> = Result<T, HRESULT>;

const IID_PERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");
const IID_PERSIST_STORAGE: Guid = guid("0000010a-0000-0000-c000-000000000046");
const CO_S_NOTALLINTERFACES: HRESULT = 0x0008_0012;
const CO_E_CANT_REMOTE: HRESULT = 0x8000_4013u32 as i32;
const CO_E_BAD_SERVER_NAME: HRESULT = 0x8000_4014u32 as i32;
const CO_E_NOT_SUPPORTED: HRESULT = 0x8000_4021u32 as i32;
const MK_E_CANTOPENFILE: HRESULT = 0x8004_01eau32 as i32;
const MK_E_INVALIDEXTENSION: HRESULT = 0x8004_01e6u32 as i32;

fn readable<T>(ptr: *const T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), false).is_none()
}

unsafe fn has_slot(object: Interface, slot: usize) -> bool {
    super::interface::method(object, slot).is_ok()
}

fn succeeded(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

pub(in crate::misc) unsafe fn owned(hr: HRESULT, raw: Interface) -> Hr<ComPtr> {
    succeeded(hr)?;
    if raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    // Only adopt returned interfaces whose Release slot is callable.
    // A malformed guest pointer must not reach the destructor.
    super::interface::method(raw, 2)?;
    ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)
}

pub(in crate::misc) unsafe fn query_owned(object: &ComPtr, iid: &Guid) -> Hr<ComPtr> {
    super::interface::method(object.as_ptr(), 0)?;
    let mut raw = null_mut();
    let hr = crate::com::com_call_qi(object.as_ptr(), iid, &mut raw);
    owned(hr, raw)
}

// COSERVERINFO is two DWORDs surrounding two pointers on Win64.
// Treat null and explicitly local server names alike. Remote-only contexts
// and authenticated activation require DCOM, which has no local substitute.
pub(in crate::misc) unsafe fn local_server(info: *const c_void, context: u32) -> Hr<()> {
    const CLSCTX_REMOTE_SERVER: u32 = 0x10;
    const LOCAL_CONTEXTS: u32 = 1 | 2 | 4;
    if !info.is_null() {
        if inaccessible(info as usize, 32, false).is_some() {
            return Err(E_POINTER);
        }
        let info = info.cast::<u8>();
        if info.cast::<u32>().read_unaligned() != 0
            || info.add(24).cast::<u32>().read_unaligned() != 0
        {
            return Err(E_INVALIDARG);
        }
        let name = info.add(8).cast::<*const u16>().read_unaligned();
        if !name.is_null() {
            let wide = checked_filename(name)?;
            let raw =
                String::from_utf16(&wide[..wide.len() - 1]).map_err(|_| CO_E_BAD_SERVER_NAME)?;
            let host = raw.strip_prefix(r"\\").unwrap_or(&raw);
            if (host.is_empty() && !raw.is_empty()) || host.contains(['\\', '/']) {
                return Err(CO_E_BAD_SERVER_NAME);
            }
            if !host.is_empty() && host != "." && !host.eq_ignore_ascii_case("localhost") {
                let mut local = [0u16; 256];
                let mut len = local.len() as u32;
                let matched =
                    crate::kernel32::sysinfo::GetComputerNameW(local.as_mut_ptr(), &mut len) != 0
                        && local.get(..len as usize).is_some_and(|s| {
                            host.eq_ignore_ascii_case(&String::from_utf16_lossy(s))
                        });
                if !matched {
                    log::warn!("COM activation requested a nonlocal COSERVERINFO server with CLSCTX {context:#x}");
                    return Err(CO_E_CANT_REMOTE);
                }
            }
        }
        if !info.add(16).cast::<Interface>().read_unaligned().is_null() {
            log::warn!("COM activation cannot honor COSERVERINFO authentication settings for CLSCTX {context:#x}");
            return Err(CO_E_NOT_SUPPORTED);
        }
    }
    if context & CLSCTX_REMOTE_SERVER != 0 && context & LOCAL_CONTEXTS == 0 {
        log::warn!("COM activation requires a remote server for CLSCTX {context:#x}");
        return Err(CO_E_CANT_REMOTE);
    }
    Ok(())
}

unsafe fn local_filename(filename: *const u16) -> Hr<Vec<u16>> {
    let wide = checked_filename(filename)?;
    let name = String::from_utf16_lossy(&wide[..wide.len() - 1]);
    let absolute = crate::path::absolute(&name);
    if name.is_empty()
        || name.contains("://")
        || name.starts_with(r"\\.\")
        || crate::path::is_unc_path(&name)
        || crate::path::is_unc_path(&absolute)
        || crate::path::is_volume_guid_path(&absolute)
        || crate::path::device_name(&absolute).is_some()
    {
        return Err(MK_E_CANTOPENFILE);
    }
    Ok(wide)
}

// Each MULTI_QI has a borrowed IID at +0, interface output at +8, HRESULT at
// +16 and four bytes of padding. Snapshot all IIDs before making callbacks.
struct Queries {
    base: *mut u8,
    ids: Vec<Guid>,
}

impl Queries {
    unsafe fn new(count: u32, base: *mut u8) -> Hr<Self> {
        if count == 0 || base.is_null() {
            return Err(E_INVALIDARG);
        }
        let bytes = (count as usize).checked_mul(24).ok_or(E_INVALIDARG)?;
        if inaccessible(base as usize, bytes, true).is_some()
            || inaccessible(base as usize, bytes, false).is_some()
        {
            return Err(E_POINTER);
        }
        let mut ids = Vec::new();
        ids.try_reserve_exact(count as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..count as usize {
            let entry = base.add(i * 24);
            let iid = entry.cast::<*const Guid>().read_unaligned();
            if !readable(iid) || !entry.add(8).cast::<Interface>().read_unaligned().is_null() {
                return Err(E_INVALIDARG);
            }
            ids.push(iid.read_unaligned());
        }
        let queries = Self { base, ids };
        queries.fail(E_NOINTERFACE);
        Ok(queries)
    }

    unsafe fn put(&self, i: usize, value: Interface, hr: HRESULT) {
        let entry = self.base.add(i * 24);
        entry.add(8).cast::<Interface>().write_unaligned(value);
        entry.add(16).cast::<HRESULT>().write_unaligned(hr);
    }

    unsafe fn fail(&self, hr: HRESULT) -> HRESULT {
        for i in 0..self.ids.len() {
            self.put(i, null_mut(), hr);
        }
        hr
    }

    unsafe fn complete(&self, object: &ComPtr) -> HRESULT {
        let mut fetched = 0;
        for (i, iid) in self.ids.iter().enumerate() {
            match query_owned(object, iid) {
                Ok(interface) => {
                    self.put(i, interface.into_raw(), S_OK);
                    fetched += 1;
                }
                Err(hr) => self.put(i, null_mut(), hr),
            }
        }
        if fetched == 0 {
            E_NOINTERFACE
        } else if fetched == self.ids.len() {
            S_OK
        } else {
            CO_S_NOTALLINTERFACES
        }
    }
}

enum Source {
    File(Vec<u16>, u32),
    Storage(Interface),
}

impl Source {
    unsafe fn class(&self, supplied: *const Guid) -> Hr<Guid> {
        if !supplied.is_null() {
            if !readable(supplied) {
                return Err(E_INVALIDARG);
            }
            return Ok(supplied.read_unaligned());
        }
        let mut id = Guid::ZERO;
        match self {
            Source::File(name, _) => {
                let hr = ole32::GetClassFile(name.as_ptr(), &mut id);
                if hr == MK_E_INVALIDEXTENSION
                    && !mounted_file(&String::from_utf16_lossy(&name[..name.len() - 1]))
                {
                    return Err(MK_E_CANTOPENFILE);
                }
                succeeded(hr)?;
            }
            Source::Storage(storage) => {
                if !has_slot(*storage, 17) {
                    return Err(E_POINTER);
                }
                succeeded(coml2::ReadClassStg(*storage, &mut id))?;
            }
        }
        Ok(id)
    }

    unsafe fn load(&self, object: &ComPtr) -> Hr<()> {
        let (iid, slot, arg, mode) = match self {
            Source::File(name, mode) => (&IID_PERSIST_FILE, 5, name.as_ptr() as u64, *mode),
            Source::Storage(storage) => (&IID_PERSIST_STORAGE, 6, *storage as u64, 0),
        };
        let persist = query_owned(object, iid)?;
        if !has_slot(persist.as_ptr(), slot) {
            return Err(E_NOINTERFACE);
        }
        // Propagate failed IPersistStorage::Load just as for IPersistFile.
        // Returning queried interfaces to an uninitialized object is unsafe.
        succeeded(com_call_slot(persist.as_ptr(), slot, arg, mode as u64, 0))
    }

    unsafe fn activate(
        self,
        server: *const c_void,
        class: *const Guid,
        outer: Interface,
        context: u32,
        queries: Queries,
    ) -> HRESULT {
        if let Err(hr) = local_server(server, context) {
            return queries.fail(hr);
        }
        let class = match self.class(class) {
            Ok(id) => id,
            Err(hr) => return hr,
        };
        let mut raw = null_mut();
        let source = match &self {
            Source::File(..) => super::activation::Source::File,
            Source::Storage(..) => super::activation::Source::Storage,
        };
        let class = match super::activation::resolve(source, class) {
            Ok(value) => value,
            Err(hr) => return queries.fail(hr),
        };
        let hr = ole32::create_resolved(
            class.to_bytes().as_ptr(),
            outer,
            context,
            IID_IUnknown.to_bytes().as_ptr(),
            &mut raw,
        );
        let object = match owned(hr, raw) {
            Ok(object) => object,
            Err(hr) => return queries.fail(hr),
        };
        if let Err(hr) = self.load(&object) {
            return queries.fail(hr);
        }
        queries.complete(&object)
    }
}

pub unsafe extern "win64" fn CoGetInstanceFromFile(
    server: *const c_void,
    class: *const Guid,
    outer: Interface,
    context: u32,
    mode: u32,
    filename: *const u16,
    count: u32,
    results: *mut u8,
) -> HRESULT {
    let queries = match Queries::new(count, results) {
        Ok(queries) => queries,
        Err(hr) => return hr,
    };
    let name = match local_filename(filename) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    Source::File(name, mode).activate(server, class, outer, context, queries)
}

pub unsafe extern "win64" fn CoGetInstanceFromIStorage(
    server: *const c_void,
    class: *const Guid,
    outer: Interface,
    context: u32,
    storage: Interface,
    count: u32,
    results: *mut u8,
) -> HRESULT {
    if storage.is_null() {
        return E_INVALIDARG;
    }
    let queries = match Queries::new(count, results) {
        Ok(queries) => queries,
        Err(hr) => return hr,
    };
    Source::Storage(storage).activate(server, class, outer, context, queries)
}

const IID_DATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_OLE_CACHE: Guid = guid("0000011e-0000-0000-c000-000000000046");
const OLERENDER_NONE: u32 = 0;
const OLERENDER_DRAW: u32 = 1;
const OLERENDER_FORMAT: u32 = 2;
const OLERENDER_ASIS: u32 = 3;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const DVASPECT_CONTENT: u32 = 1;
const ADVF_PRIMEFIRST: u32 = 2;
const OLE_S_STATIC: HRESULT = 0x0004_0001;
const OLE_E_CANT_BINDTOSOURCE: HRESULT = 0x8004_000au32 as i32;
const OLE_E_STATIC: HRESULT = 0x8004_000bu32 as i32;
const TYMED_HGLOBAL: u32 = 1;
const TYMED_FILE: u32 = 2;
const TYMED_ISTREAM: u32 = 4;
const TYMED_ISTORAGE: u32 = 8;
const TYMED_ENHMF: u32 = 0x40;

unsafe fn file_data(filename: *const u16) -> Hr<ComPtr> {
    let filename = local_filename(filename)?;
    if package_on_file_drop(filename.as_ptr()) {
        // A package must contain the file itself. Binding to its normal
        // document server would create an object of a different class.
        log::warn!("OleCreateFromFile cannot bind the required PackageOnFileDrop handler");
        return Err(OLE_E_CANT_BINDTOSOURCE);
    }
    let mut moniker = null_mut();
    let hr = ole32::CreateFileMoniker(filename.as_ptr(), &mut moniker);
    let moniker = owned(hr, moniker)?;
    let mut data = null_mut();
    let hr = ole32::BindMoniker(moniker.as_ptr(), 0, &IID_DATA_OBJECT, &mut data);
    owned(hr, data)
}

// If neither storage representation nor IPersistStorage is available,
// distinguish static image sources from unusable formats. Looking up a
// file-name capability must not retrieve or open a caller-supplied path.
unsafe fn no_embedded_format(data: Interface) -> HRESULT {
    if has_slot(data, 5) {
        for name in ["FileNameW", "FileName"] {
            let cf = crate::user32::misc::RegisterClipboardFormatW(to_wide_z(name).as_ptr()) as u16;
            let mut fmt = FormatEtc {
                cf,
                ptd: null_mut(),
                aspect: DVASPECT_CONTENT,
                index: -1,
                tymed: TYMED_HGLOBAL,
            };
            if cf != 0 && com_call_slot(data, 5, addr_of_mut!(fmt) as u64, 0, 0) == S_OK {
                log::warn!(
                    "OleCreateFromData cannot package a {name} source without an embedded storage"
                );
                return DV_E_FORMATETC;
            }
        }
    }
    if has_slot(data, 8) && ole32::OleQueryCreateFromData(data) == OLE_S_STATIC {
        OLE_E_STATIC
    } else {
        DV_E_FORMATETC
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StorageOrigin {
    Embedded,
    Source,
    Persisted,
}

// IDataObject::GetDataHere receives a borrowed destination IStorage. If
// neither clipboard representation is supplied, ask the object itself to
// save. A static image alone cannot initialize an embedded OLE server.
unsafe fn copy_object_storage(data: Interface, storage: Interface) -> Hr<StorageOrigin> {
    let here = has_slot(data, 4);
    let get = has_slot(data, 3);
    if here || get {
        for (name, origin) in [
            ("Embedded Object", StorageOrigin::Embedded),
            ("Embed Source", StorageOrigin::Source),
        ] {
            let cf = crate::user32::misc::RegisterClipboardFormatW(to_wide_z(name).as_ptr()) as u16;
            if cf == 0 {
                continue;
            }
            let format = FormatEtc {
                cf,
                ptd: null_mut(),
                aspect: DVASPECT_CONTENT,
                index: -1,
                tymed: TYMED_ISTORAGE,
            };
            if here {
                let mut request = format;
                let mut medium = Medium {
                    tymed: TYMED_ISTORAGE,
                    data: storage,
                    release: null_mut(),
                };
                let hr = com_call_slot(
                    data,
                    4,
                    addr_of_mut!(request) as u64,
                    addr_of_mut!(medium) as u64,
                    0,
                );
                if hr == S_OK {
                    return Ok(origin);
                }
            }
            // A source can supply a complete IStorage but have no
            // GetDataHere implementation. Copy its contents while the
            // returned STGMEDIUM still owns the source interface.
            if get {
                if let Ok(source) = Transfer::get(data, &format) {
                    let original = source.0.data;
                    super::interface::method(original, 7)?;
                    super::interface::method(original, 17)?;
                    super::interface::method(storage, 15)?;
                    let mut id = Guid::ZERO;
                    succeeded(coml2::ReadClassStg(original, &mut id))?;
                    if original != storage {
                        let hr =
                            crate::com::com_call_slot_raw(original, 7, &[0, 0, 0, storage as u64])
                                .ok_or(E_NOTIMPL)? as HRESULT;
                        succeeded(hr)?;
                        succeeded(coml2::WriteClassStg(storage, &id))?;
                    }
                    return Ok(origin);
                }
            }
        }
    }
    if !has_slot(data, 0) {
        return Err(E_POINTER);
    }
    let mut raw = null_mut();
    let hr = crate::com::com_call_qi(data, &IID_PERSIST_STORAGE, &mut raw);
    if hr == E_NOINTERFACE {
        return Err(DV_E_FORMATETC);
    }
    let persist = owned(hr, raw)?;
    let p = persist.as_ptr();
    if !has_slot(p, 3) || !has_slot(p, 7) || !has_slot(p, 8) || !has_slot(storage, 15) {
        return Err(E_NOINTERFACE);
    }
    let mut id = Guid::ZERO;
    succeeded(com_call_slot(p, 3, addr_of_mut!(id) as u64, 0, 0))?;
    succeeded(coml2::WriteClassStg(storage, &id))?;
    succeeded(com_call_slot(p, 7, storage as u64, 0, 0))?;
    succeeded(com_call_slot(p, 8, 0, 0, 0))?;
    Ok(StorageOrigin::Persisted)
}

// The 12-argument OleCreateEx ABI and OLECREATE_LEAVERUNNING are
// declared in the Windows SDK ole2.h. Its ordinary creation path is shared
// with OleCreate. Each requested format uses IOleCache or IDataObject.
const OLECREATE_LEAVERUNNING: u32 = 1;
const CACHE_S_SAMECACHE: HRESULT = 0x0004_0171;

// Keep device descriptors independent of guest memory across callbacks.
// Build each ABI view from this owned snapshot immediately before use.
struct Request {
    format: FormatEtc,
    target: Vec<u8>,
    flags: u32,
    inherited: bool,
}

impl Request {
    unsafe fn capture(mut format: FormatEtc, flags: u32) -> Hr<Self> {
        let target = copy_target(format.ptd)?;
        format.ptd = null_mut();
        Ok(Self {
            format,
            target,
            flags,
            inherited: false,
        })
    }

    fn raw(&mut self) -> FormatEtc {
        let mut format = self.format;
        if !self.target.is_empty() {
            format.ptd = self.target.as_mut_ptr();
        }
        format
    }
}

pub(in crate::misc) struct Rendering {
    draw: bool,
    requests: Vec<Request>,
    sink: Interface,
    connections: *mut u32,
}

// Own the medium until IOleCache::SetData accepts it with fRelease=TRUE.
struct Transfer(Medium);

impl Drop for Transfer {
    fn drop(&mut self) {
        unsafe {
            ole32::ReleaseStgMedium(addr_of_mut!(self.0).cast());
        }
    }
}

impl Transfer {
    unsafe fn get(data: Interface, format: &FormatEtc) -> Hr<Self> {
        super::interface::method(data, 3)?;
        let mut medium = Medium::default();
        // GetData receives an [in] FORMATETC. Keep our copy of the caller's
        // mask so the callback cannot grant itself additional media types.
        let mut request = *format;
        let hr = com_call_slot(
            data,
            3,
            addr_of_mut!(request) as u64,
            addr_of_mut!(medium) as u64,
            0,
        );
        succeeded(hr)?;
        // ReleaseStgMedium deletes a TYMED_FILE. An unsolicited name
        // cannot confer permission to delete a file, even during rollback.
        if medium.tymed == TYMED_FILE && (hr != S_OK || format.tymed & TYMED_FILE == 0) {
            if !medium.data.is_null() && super::malloc::owns(medium.data) {
                ole32::CoTaskMemFree(medium.data);
            }
            medium.data = null_mut();
        }
        if !medium.release.is_null() && !has_slot(medium.release, 2) {
            return Err(E_POINTER);
        }
        if matches!(medium.tymed, TYMED_ISTREAM | TYMED_ISTORAGE)
            && !medium.data.is_null()
            && !has_slot(medium.data, 2)
        {
            medium.data = null_mut();
        }
        let pending = Self(medium);
        if hr != S_OK
            || medium.data.is_null()
            || !medium.tymed.is_power_of_two()
            || medium.tymed & format.tymed == 0
        {
            return Err(DV_E_TYMED);
        }
        Ok(pending)
    }

    unsafe fn deliver(mut self, cache: Interface, format: &mut FormatEtc) -> Hr<()> {
        super::interface::method(cache, 7)?;
        // SetData describes the particular medium chosen by GetData, not
        // the mask of all possible representations in the original request.
        format.tymed = self.0.tymed;
        // SetData takes an [in] medium. Until it succeeds the original
        // medium remains ours, even if the callee overwrites its argument.
        let mut medium = self.0;
        succeeded(com_call_slot(
            cache,
            7,
            format as *mut _ as u64,
            addr_of_mut!(medium) as u64,
            1,
        ))?;
        self.0 = Medium::default();
        Ok(())
    }
}

impl Rendering {
    unsafe fn capture(spec: &Embed) -> Hr<Self> {
        Self::capture_requests(
            spec.extended,
            spec.render,
            spec.count,
            spec.advisory,
            spec.formats,
            spec.sink,
            spec.connections,
            !matches!(spec.source, EmbedSource::New(_)),
        )
    }

    // A link registers formats and advisories on its handler. It does
    // not acquire or release the source's individual data media here.
    pub(in crate::misc) unsafe fn capture_link(
        extended: bool,
        render: u32,
        count: u32,
        advisory: *const u32,
        formats: *const c_void,
        sink: Interface,
        connections: *mut u32,
    ) -> Hr<Self> {
        Self::capture_requests(
            extended,
            render,
            count,
            advisory,
            formats,
            sink,
            connections,
            false,
        )
    }

    unsafe fn capture_requests(
        extended: bool,
        render: u32,
        count: u32,
        advisory: *const u32,
        formats: *const c_void,
        sink: Interface,
        connections: *mut u32,
        transfer_source: bool,
    ) -> Hr<Self> {
        let mut plan = Self {
            draw: render == OLERENDER_DRAW,
            requests: Vec::new(),
            sink,
            connections,
        };
        // The Ex APIs accept arrays only for OLERENDER_FORMAT. The
        // original APIs also accept a single target/aspect for DRAW.
        if extended
            && render != OLERENDER_FORMAT
            && (count != 0 || !advisory.is_null() || !formats.is_null() || !plan.sink.is_null())
        {
            return Err(E_INVALIDARG);
        }
        // rgdwConnection is exclusively an IDataObject::DAdvise output.
        // Cache connection numbers are only needed internally for rollback.
        if !plan.connections.is_null() && plan.sink.is_null() {
            return Err(E_INVALIDARG);
        }
        if !plan.sink.is_null() {
            super::interface::method(plan.sink, 0)?;
        }
        match render {
            OLERENDER_NONE | OLERENDER_ASIS => return Ok(plan),
            OLERENDER_DRAW if count == 0 => {
                plan.requests.push(Request::capture(
                    FormatEtc {
                        aspect: DVASPECT_CONTENT,
                        index: -1,
                        ..Default::default()
                    },
                    ADVF_PRIMEFIRST,
                )?);
                // There is no corresponding caller array for a default request.
                plan.connections = null_mut();
                return Ok(plan);
            }
            OLERENDER_DRAW | OLERENDER_FORMAT => {}
            _ => return Err(E_INVALIDARG),
        }
        if count == 0 || advisory.is_null() || formats.is_null() {
            return Err(E_INVALIDARG);
        }
        let count = count as usize;
        if inaccessible(advisory as usize, count * 4, false).is_some()
            || inaccessible(formats as usize, count * size_of::<FormatEtc>(), false).is_some()
            || (!connections.is_null()
                && inaccessible(connections as usize, count * 4, true).is_some())
        {
            return Err(E_POINTER);
        }
        let transfer = transfer_source && plan.sink.is_null() && !plan.draw;
        plan.requests
            .try_reserve_exact(count)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..count {
            let mut fmt = formats.cast::<FormatEtc>().add(i).read_unaligned();
            if plan.draw {
                fmt = FormatEtc {
                    ptd: fmt.ptd,
                    aspect: fmt.aspect,
                    index: -1,
                    ..Default::default()
                };
            }
            if (!plan.draw && fmt.cf == 0) || fmt.aspect == 0 {
                return Err(DV_E_FORMATETC);
            }
            if !plan.draw && (fmt.tymed == 0 || fmt.tymed & !0x7f != 0) {
                return Err(DV_E_TYMED);
            }
            // FORMATETC is a mask of alternatives. GetData may select any
            // one of them. Only request media we can release on rollback.
            // A registration without a local media transfer has no such limit.
            if transfer {
                fmt.tymed &= !TYMED_ENHMF;
                if fmt.tymed == 0 {
                    log::warn!("OleCreateFromFile/Data cannot transfer TYMED_ENHMF at format index {i} without enhanced-metafile ownership");
                    return Err(DV_E_TYMED);
                }
            }
            plan.requests
                .push(Request::capture(fmt, advisory.add(i).read_unaligned())?);
        }
        if !connections.is_null() {
            std::ptr::write_bytes(connections.cast::<u8>(), 0, count * 4);
        }
        Ok(plan)
    }

    // OleCreateFromData inherits an Embedded Object's presentation
    // cache from the copied storage. Discard unrequested presentations
    // only after taking a complete snapshot. A DIB and its bitmap view
    // can share one cookie, so keep a connection if either view matches.
    unsafe fn select_inherited(&mut self, loaded: &ComPtr) -> Hr<()> {
        use crate::misc::ole32::advisory::StatData;
        use crate::types::{E_FAIL, S_FALSE};
        use std::collections::{BTreeMap, BTreeSet};

        let cache = match query_owned(loaded, &IID_OLE_CACHE) {
            Ok(cache) => cache,
            Err(E_NOINTERFACE) => return Ok(()),
            Err(hr) => return Err(hr),
        };
        let target = cache.as_ptr();
        super::interface::method(target, 5)?;
        let mut raw: Interface = null_mut();
        let hr = com_call_slot(target, 5, addr_of_mut!(raw) as u64, 0, 0);
        succeeded(hr)?;
        if hr == S_OK && raw.is_null() {
            // EnumCache may indicate an empty cache without a cursor.
            return Ok(());
        }
        let cursor = owned(hr, raw)?;
        super::interface::method(cursor.as_ptr(), 3)?;
        let mut keep = BTreeMap::<u32, bool>::new();
        let mut seen = BTreeSet::new();
        loop {
            let mut row = StatData::default();
            let mut fetched = 0u32;
            let next = com_call_slot(
                cursor.as_ptr(),
                3,
                1,
                addr_of_mut!(row) as u64,
                addr_of_mut!(fetched) as u64,
            );
            succeeded(next)?;
            if fetched == 0 && next == S_FALSE {
                break;
            }
            let device = copy_target(row.format.ptd);
            if !row.format.ptd.is_null() && super::malloc::owns(row.format.ptd.cast()) {
                ole32::CoTaskMemFree(row.format.ptd.cast());
            }
            if !row.sink.is_null() {
                super::interface::method(row.sink, 2)?;
                crate::com::com_call_release(row.sink);
            }
            let device = device?;
            if next != S_OK || fetched != 1 || !seen.insert((row.cookie, row.format.cf)) {
                return Err(E_FAIL);
            }
            let retained = keep.entry(row.cookie).or_default();
            if self.sink.is_null() {
                for request in &mut self.requests {
                    let fmt = request.format;
                    if fmt.aspect == row.format.aspect
                        && request.target == device
                        && (self.draw
                            || (fmt.cf == row.format.cf
                                && fmt.index == row.format.index
                                && fmt.tymed & row.format.tymed != 0))
                    {
                        *retained = true;
                        request.inherited = true;
                    }
                }
            }
        }
        drop(cursor);
        for (cookie, retained) in keep {
            if !retained {
                super::interface::method(target, 4)?;
                succeeded(com_call_slot(target, 4, u64::from(cookie), 0, 0))?;
            }
        }
        self.requests.retain(|request| !request.inherited);
        Ok(())
    }

    pub(in crate::misc) unsafe fn apply(
        mut self,
        source: Option<Interface>,
        loaded: &ComPtr,
        allow_empty: bool,
    ) -> Hr<()> {
        if self.requests.is_empty() {
            return Ok(());
        }
        let advising = !self.sink.is_null();
        let endpoint = query_owned(
            loaded,
            if advising {
                &IID_DATA_OBJECT
            } else {
                &IID_OLE_CACHE
            },
        )?;
        let target = endpoint.as_ptr();
        super::interface::method(target, if advising { 9 } else { 3 })?;
        let mut connections = Vec::new();
        connections
            .try_reserve_exact(self.requests.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        let mut perform = || -> Hr<()> {
            for request in &mut self.requests {
                let mut format = request.raw();
                let flags = request.flags;
                let mut cookie = 0u32;
                let pending = match source {
                    Some(data) if !advising && !self.draw => match Transfer::get(data, &format) {
                        // OleCreateFromData may register an empty cache
                        // when a presentation has not been generated yet.
                        Err(DV_E_FORMATETC | DV_E_CLIPFORMAT) if allow_empty => None,
                        result => Some(result?),
                    },
                    _ => None,
                };
                let hr = if advising {
                    let args = [
                        addr_of_mut!(format) as u64,
                        flags as u64,
                        self.sink as u64,
                        addr_of_mut!(cookie) as u64,
                    ];
                    crate::com::com_call_slot_raw(target, 9, &args).ok_or(E_NOTIMPL)? as HRESULT
                } else {
                    com_call_slot(
                        target,
                        3,
                        addr_of_mut!(format) as u64,
                        flags as u64,
                        addr_of_mut!(cookie) as u64,
                    )
                };
                succeeded(hr)?;
                connections.push((cookie, advising || hr != CACHE_S_SAMECACHE));
                if let Some(pending) = pending {
                    pending.deliver(target, &mut request.raw())?;
                }
            }
            if self.draw {
                if let Some(data) = source {
                    super::interface::method(target, 6)?;
                    succeeded(com_call_slot(target, 6, data as u64, 0, 0))?;
                }
            }
            Ok(())
        };
        if let Err(hr) = perform() {
            // Roll back only connections created here. Cache may also have
            // handed us an existing cookie with CACHE_S_SAMECACHE.
            let undo = if advising { 10 } else { 4 };
            if has_slot(target, undo) {
                for &(cookie, created) in connections.iter().rev() {
                    if created && cookie != 0 {
                        com_call_slot(target, undo, cookie as u64, 0, 0);
                    }
                }
            }
            return Err(hr);
        }
        if !self.connections.is_null() {
            for (i, (cookie, _)) in connections.into_iter().enumerate() {
                self.connections.add(i).write_unaligned(cookie);
            }
        }
        Ok(())
    }
}

enum EmbedSource {
    New(*const Guid),
    Data(Interface),
    File(*const u16),
}

struct Embed {
    extended: bool,
    source: EmbedSource,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Interface,
    connections: *mut u32,
    site: Interface,
    storage: Interface,
}

impl Embed {
    fn single(
        source: EmbedSource,
        iid: *const Guid,
        render: u32,
        format: *const c_void,
        site: Interface,
        storage: Interface,
    ) -> Self {
        let provided = !format.is_null() && matches!(render, OLERENDER_DRAW | OLERENDER_FORMAT);
        Self {
            extended: false,
            source,
            iid,
            flags: 0,
            render,
            count: u32::from(provided),
            advisory: if provided { &ADVF_PRIMEFIRST } else { null() },
            formats: if provided { format } else { null() },
            sink: null_mut(),
            connections: null_mut(),
            site,
            storage,
        }
    }

    unsafe fn create(self) -> Hr<ComPtr> {
        if self.storage.is_null() || !readable(self.iid) {
            return Err(E_INVALIDARG);
        }
        if self.flags & !OLECREATE_LEAVERUNNING != 0 {
            return Err(E_INVALIDARG);
        }
        let iid = self.iid.read_unaligned();
        let mut rendering = Rendering::capture(&self)?;
        let create = matches!(self.source, EmbedSource::New(_));
        let allow_empty = matches!(self.source, EmbedSource::Data(_));
        let bound;
        let (source, object) = match self.source {
            EmbedSource::New(class) => {
                if !readable(class) {
                    return Err(E_INVALIDARG);
                }
                super::interface::method(self.storage, 15)?;
                let (object, _) = ole32::ole_storage::activate(
                    super::activation::Source::Unspecified,
                    self.storage,
                    class.read_unaligned(),
                    iid.to_bytes().as_ptr(),
                    self.site,
                    true,
                )?;
                (None, object)
            }
            source => {
                super::interface::method(self.storage, 17)?;
                let (data, load_iid) = if let EmbedSource::File(filename) = source {
                    bound = file_data(filename)?;
                    (bound.as_ptr(), IID_IUnknown)
                } else if let EmbedSource::Data(data) = source {
                    if data.is_null() {
                        return Err(E_INVALIDARG);
                    }
                    (data, iid)
                } else {
                    return Err(E_INVALIDARG);
                };
                let origin = match copy_object_storage(data, self.storage) {
                    Err(DV_E_FORMATETC) if allow_empty => return Err(no_embedded_format(data)),
                    result => result?,
                };
                let mut raw = null_mut();
                let source = if allow_empty {
                    super::activation::Source::Data
                } else {
                    super::activation::Source::File
                };
                let hr = ole32::ole_storage::load_from(
                    source,
                    self.storage,
                    load_iid.to_bytes().as_ptr(),
                    self.site,
                    &mut raw,
                );
                let loaded = owned(hr, raw)?;
                let result = if load_iid == iid {
                    loaded
                } else {
                    query_owned(&loaded, &iid)?
                };
                if allow_empty && origin == StorageOrigin::Embedded {
                    if self.render != OLERENDER_ASIS {
                        rendering.select_inherited(&result)?;
                    }
                    // Existing embedded objects carry presentations inside
                    // storage. Only an Embed Source supplies them separately.
                    (None, result)
                } else {
                    (Some(data), result)
                }
            }
        };
        if self.flags & OLECREATE_LEAVERUNNING != 0 || (create && !rendering.requests.is_empty()) {
            succeeded(ole32::OleRun(object.as_ptr()))?;
        }
        rendering.apply(source, &object, allow_empty)?;
        Ok(object)
    }

    unsafe fn publish(self, out: Output) -> HRESULT {
        if out.is_null() {
            return E_INVALIDARG;
        }
        if inaccessible(out as usize, size_of::<Interface>(), true).is_some() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        match self.create() {
            Ok(object) => {
                out.write_unaligned(object.into_raw());
                S_OK
            }
            Err(hr) => hr,
        }
    }
}

pub unsafe extern "win64" fn OleCreateEx(
    class: *const Guid,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Interface,
    connections: *mut u32,
    site: Interface,
    storage: Interface,
    out: Output,
) -> HRESULT {
    Embed {
        extended: true,
        source: EmbedSource::New(class),
        iid,
        flags,
        render,
        count,
        advisory,
        formats,
        sink,
        connections,
        site,
        storage,
    }
    .publish(out)
}

// The legacy file CLSID is reserved. The file moniker and source storage
// establish the class, including when the running object table supplies data.
pub unsafe extern "win64" fn OleCreateFromFileEx(
    _class: *const Guid,
    filename: *const u16,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Interface,
    connections: *mut u32,
    site: Interface,
    storage: Interface,
    out: Output,
) -> HRESULT {
    Embed {
        extended: true,
        source: EmbedSource::File(filename),
        iid,
        flags,
        render,
        count,
        advisory,
        formats,
        sink,
        connections,
        site,
        storage,
    }
    .publish(out)
}

pub unsafe extern "win64" fn OleCreateFromFile(
    _class: *const Guid,
    filename: *const u16,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: Interface,
    storage: Interface,
    out: Output,
) -> HRESULT {
    Embed::single(
        EmbedSource::File(filename),
        iid,
        render,
        format,
        site,
        storage,
    )
    .publish(out)
}

pub unsafe extern "win64" fn OleCreateFromDataEx(
    data: Interface,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Interface,
    connections: *mut u32,
    site: Interface,
    storage: Interface,
    out: Output,
) -> HRESULT {
    Embed {
        extended: true,
        source: EmbedSource::Data(data),
        iid,
        flags,
        render,
        count,
        advisory,
        formats,
        sink,
        connections,
        site,
        storage,
    }
    .publish(out)
}

pub unsafe extern "win64" fn OleCreateFromData(
    data: Interface,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: Interface,
    storage: Interface,
    out: Output,
) -> HRESULT {
    Embed::single(EmbedSource::Data(data), iid, render, format, site, storage).publish(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, qi_helper,
        register_vtable_once, ComObj, IID_IClassFactory,
    };
    use crate::types::E_FAIL;
    use std::cell::{Cell, RefCell};
    use std::sync::OnceLock;

    type GetFile = unsafe extern "win64" fn(
        *const c_void,
        *const Guid,
        Interface,
        u32,
        u32,
        *const u16,
        u32,
        *mut u8,
    ) -> HRESULT;
    type GetStorage = unsafe extern "win64" fn(
        *const c_void,
        *const Guid,
        Interface,
        u32,
        Interface,
        u32,
        *mut u8,
    ) -> HRESULT;
    type FromFile = unsafe extern "win64" fn(
        *const Guid,
        *const u16,
        *const Guid,
        u32,
        *const c_void,
        Interface,
        Interface,
        Output,
    ) -> HRESULT;
    type FromFileEx = unsafe extern "win64" fn(
        *const Guid,
        *const u16,
        *const Guid,
        u32,
        u32,
        u32,
        *const u32,
        *const c_void,
        Interface,
        *mut u32,
        Interface,
        Interface,
        Output,
    ) -> HRESULT;
    type FromData = unsafe extern "win64" fn(
        Interface,
        *const Guid,
        u32,
        *const c_void,
        Interface,
        Interface,
        Output,
    ) -> HRESULT;
    type FromDataEx = unsafe extern "win64" fn(
        Interface,
        *const Guid,
        u32,
        u32,
        u32,
        *const u32,
        *const c_void,
        Interface,
        *mut u32,
        Interface,
        Interface,
        Output,
    ) -> HRESULT;

    type CreateEx = unsafe extern "win64" fn(
        *const Guid,
        *const Guid,
        u32,
        u32,
        u32,
        *const u32,
        *const c_void,
        Interface,
        *mut u32,
        Interface,
        Interface,
        Output,
    ) -> HRESULT;

    #[test]
    fn local_instance_export_abi_and_early_errors() {
        let file: GetFile = CoGetInstanceFromFile;
        let storage: GetStorage = CoGetInstanceFromIStorage;
        let create_ex: CreateEx = OleCreateEx;
        let create_file: FromFile = OleCreateFromFile;
        let create_file_ex: FromFileEx = OleCreateFromFileEx;
        let create_data: FromData = OleCreateFromData;
        let create_data_ex: FromDataEx = OleCreateFromDataEx;
        for (name, ptr) in [
            ("CoGetInstanceFromFile", file as *const ()),
            ("CoGetInstanceFromIStorage", storage as *const ()),
        ] {
            assert_eq!(crate::lookup("ole32.dll", name), Some(ptr));
            assert_eq!(crate::lookup("combase.dll", name), Some(ptr));
        }
        for (name, ptr) in [
            ("OleCreateEx", create_ex as *const ()),
            ("OleCreateFromFile", create_file as *const ()),
            ("OleCreateFromFileEx", create_file_ex as *const ()),
            ("OleCreateFromData", create_data as *const ()),
            ("OleCreateFromDataEx", create_data_ex as *const ()),
        ] {
            assert_eq!(crate::lookup("ole32.dll", name), Some(ptr));
        }
        unsafe {
            let mut item = [0u8; 24];
            let base = item.as_mut_ptr();
            base.cast::<*const Guid>().write_unaligned(&IID_IUnknown);
            let name = to_wide_z("missing-file-without-extension");
            assert_eq!(
                file(null(), null(), null_mut(), 1, 0, name.as_ptr(), 1, base),
                MK_E_CANTOPENFILE
            );
            assert_eq!(
                base.add(16).cast::<HRESULT>().read_unaligned(),
                E_NOINTERFACE
            );
            assert_eq!(
                storage(null(), null(), null_mut(), 1, null_mut(), 1, base),
                E_INVALIDARG
            );
            assert_eq!(
                file(null(), null(), null_mut(), 1, 0, name.as_ptr(), 0, base),
                E_INVALIDARG
            );
            base.add(8).cast::<usize>().write_unaligned(0x1234);
            let before = item;
            assert_eq!(
                file(null(), null(), null_mut(), 1, 0, name.as_ptr(), 1, base),
                E_INVALIDARG
            );
            assert_eq!(item, before);
            let mut result = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                create_file(
                    null(),
                    name.as_ptr(),
                    &IID_IUnknown,
                    0,
                    null(),
                    null_mut(),
                    null_mut(),
                    &mut result
                ),
                E_INVALIDARG
            );
            assert!(result.is_null());
        }
    }

    #[test]
    fn local_server_checks_context_and_rejects_remote_or_authenticated_activation() {
        unsafe {
            let mut record = [0u8; 34];
            let info = record.as_mut_ptr().add(1);
            let name = info.add(8).cast::<*const u16>();
            for host in ["", ".", "localhost", r"\\LOCALHOST"] {
                let local = to_wide_z(host);
                name.write_unaligned(local.as_ptr());
                assert_eq!(local_server(info.cast(), 0x17), Ok(()));
            }
            name.write_unaligned(null());
            assert_eq!(local_server(info.cast(), 0x10), Err(CO_E_CANT_REMOTE));
            assert_eq!(local_server(null(), 0x17), Ok(()));
            info.add(24).cast::<u32>().write_unaligned(1);
            assert_eq!(local_server(info.cast(), 1), Err(E_INVALIDARG));
            info.add(24).cast::<u32>().write_unaligned(0);
            info.add(16).cast::<usize>().write_unaligned(1);
            assert_eq!(local_server(info.cast(), 1), Err(CO_E_NOT_SUPPORTED));
            info.add(16).cast::<usize>().write_unaligned(0);
            let bad = to_wide_z(r"\\localhost\share");
            name.write_unaligned(bad.as_ptr());
            assert_eq!(local_server(info.cast(), 1), Err(CO_E_BAD_SERVER_NAME));

            let remote = to_wide_z(r"\\remote.invalid");
            name.write_unaligned(remote.as_ptr());
            let mut result = [0u8; 24];
            result
                .as_mut_ptr()
                .cast::<*const Guid>()
                .write_unaligned(&IID_IUnknown);
            let filename = to_wide_z("document.tmp");
            assert_eq!(
                CoGetInstanceFromFile(
                    info.cast(),
                    &Guid::ZERO,
                    null_mut(),
                    1,
                    0,
                    filename.as_ptr(),
                    1,
                    result.as_mut_ptr()
                ),
                CO_E_CANT_REMOTE
            );
            assert_eq!(result.as_ptr().add(8).cast::<usize>().read_unaligned(), 0);
            assert_eq!(
                result.as_ptr().add(16).cast::<HRESULT>().read_unaligned(),
                CO_E_CANT_REMOTE
            );
        }
    }

    #[derive(Default)]
    struct Cache {
        flags: Cell<u32>,
        sets: Cell<u32>,
        fail: Cell<bool>,
        existing: Cell<u16>,
        uncached: RefCell<Vec<u32>>,
    }

    unsafe extern "win64" fn cache_qi(
        this: *mut ComObj<Cache>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_OLE_CACHE])
    }

    unsafe extern "win64" fn cache_format(
        this: *mut ComObj<Cache>,
        format: *const FormatEtc,
        flags: u32,
        cookie: *mut u32,
    ) -> HRESULT {
        if !matches!(format.read_unaligned().cf, 42 | 43) {
            return DV_E_FORMATETC;
        }
        let cache = ComObj::inner(this);
        cache.flags.set(flags);
        let cf = format.read_unaligned().cf;
        cookie.write_unaligned(u32::from(cf) + 10);
        if cache.existing.get() == cf {
            CACHE_S_SAMECACHE
        } else {
            S_OK
        }
    }

    unsafe extern "win64" fn uncache(this: *mut ComObj<Cache>, cookie: u32) -> HRESULT {
        ComObj::inner(this).uncached.borrow_mut().push(cookie);
        S_OK
    }

    unsafe extern "win64" fn empty_cache(_this: *mut ComObj<Cache>, out: Output) -> HRESULT {
        out.write_unaligned(null_mut());
        S_OK
    }

    unsafe extern "win64" fn cache_set(
        this: *mut ComObj<Cache>,
        format: *const FormatEtc,
        medium: *mut Medium,
        release: i32,
    ) -> HRESULT {
        let cache = ComObj::inner(this);
        if cache.fail.get() {
            // A failed SetData must not leak the caller's storage, even
            // if the implementation wipes the input descriptor.
            medium.write_unaligned(Medium::default());
            return E_FAIL;
        }
        if release == 0
            || medium.read_unaligned().tymed != TYMED_ISTORAGE
            || format.read_unaligned().tymed != TYMED_ISTORAGE
        {
            return E_FAIL;
        }
        cache.sets.set(cache.sets.get() + 1);
        ole32::ReleaseStgMedium(medium.cast());
        S_OK
    }

    struct Target {
        class: Guid,
        cache: ComPtr,
        mode: Cell<u32>,
        loaded: Cell<Interface>,
        failure: Cell<HRESULT>,
        saved: Cell<Interface>,
        completed: Cell<bool>,
        initialized: Cell<bool>,
        ran: Cell<bool>,
        advised: Cell<Interface>,
        undone: Cell<bool>,
    }

    unsafe extern "win64" fn target_qi(
        this: *mut ComObj<Target>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        if iid.read_unaligned() == IID_OLE_CACHE {
            return com_call_qi(ComObj::inner(this).cache.as_ptr(), iid, out);
        }
        qi_helper(
            this,
            iid,
            out,
            &[
                IID_PERSIST_FILE,
                IID_PERSIST_STORAGE,
                IID_DATA_OBJECT,
                guid("00000126-0000-0000-c000-000000000046"),
            ],
        )
    }

    unsafe extern "win64" fn class_id(this: *mut ComObj<Target>, out: *mut Guid) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).class);
        S_OK
    }

    unsafe extern "win64" fn load_file(
        this: *mut ComObj<Target>,
        name: *const u16,
        mode: u32,
    ) -> HRESULT {
        if crate::strings::from_wide(name) != "document.tmp" {
            return E_INVALIDARG;
        }
        let state = ComObj::inner(this);
        state.mode.set(mode);
        state.failure.get()
    }

    unsafe extern "win64" fn init_new(this: *mut ComObj<Target>, storage: Interface) -> HRESULT {
        let target = ComObj::inner(this);
        let mut id = Guid::ZERO;
        if coml2::ReadClassStg(storage, &mut id) != S_OK || id != target.class {
            return E_FAIL;
        }
        target.initialized.set(true);
        S_OK
    }

    unsafe extern "win64" fn run(this: *mut ComObj<Target>, _ctx: Interface) -> HRESULT {
        ComObj::inner(this).ran.set(true);
        S_OK
    }

    unsafe extern "win64" fn advise(
        this: *mut ComObj<Target>,
        fmt: *const FormatEtc,
        flags: u32,
        sink: Interface,
        cookie: *mut u32,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        if fmt.read_unaligned().cf == 43 {
            return E_FAIL;
        }
        if flags != ADVF_PRIMEFIRST || !state.advised.get().is_null() {
            return E_INVALIDARG;
        }
        com_call_add_ref(sink);
        state.advised.set(sink);
        cookie.write_unaligned(99);
        S_OK
    }

    unsafe extern "win64" fn unadvise(this: *mut ComObj<Target>, cookie: u32) -> HRESULT {
        let state = ComObj::inner(this);
        if cookie != 99 || state.advised.get().is_null() {
            return E_INVALIDARG;
        }
        com_call_release(state.advised.replace(null_mut()));
        state.undone.set(true);
        S_OK
    }

    unsafe extern "win64" fn load_storage(
        this: *mut ComObj<Target>,
        storage: Interface,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        state.loaded.set(storage);
        state.failure.get()
    }

    unsafe extern "win64" fn save(
        this: *mut ComObj<Target>,
        storage: Interface,
        same: i32,
    ) -> HRESULT {
        if same != 0 {
            return E_INVALIDARG;
        }
        ComObj::inner(this).saved.set(storage);
        S_OK
    }

    unsafe extern "win64" fn completed(this: *mut ComObj<Target>, storage: Interface) -> HRESULT {
        if !storage.is_null() {
            return E_INVALIDARG;
        }
        ComObj::inner(this).completed.set(true);
        S_OK
    }

    unsafe extern "win64" fn factory_qi(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn factory_create(
        this: *mut ComObj<ComPtr>,
        outer: Interface,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_INVALIDARG;
        }
        com_call_qi(ComObj::inner(this).as_ptr(), iid, out)
    }

    struct Server {
        cookie: u32,
        target: *mut ComObj<Target>,
        storage: ComPtr,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            unsafe {
                ole32::CoRevokeClassObject(self.cookie);
            }
        }
    }

    impl Server {
        unsafe fn new(create: bool) -> Self {
            static CACHE: OnceLock<[usize; 8]> = OnceLock::new();
            static LOAD: OnceLock<[usize; 11]> = OnceLock::new();
            static CREATE: OnceLock<[usize; 11]> = OnceLock::new();
            static FACTORY: OnceLock<[usize; 5]> = OnceLock::new();
            let cache = register_vtable_once(&CACHE, || {
                [
                    cache_qi as *const () as usize,
                    com_add_ref::<Cache> as *const () as usize,
                    com_release::<Cache> as *const () as usize,
                    cache_format as *const () as usize,
                    uncache as *const () as usize,
                    empty_cache as *const () as usize,
                    0,
                    cache_set as *const () as usize,
                ]
            });
            let cache = ComObj::new(cache, Cache::default());
            let class = Guid::from_bytes(crate::misc::new_guid());
            let target = register_vtable_once(if create { &CREATE } else { &LOAD }, || {
                [
                    target_qi as *const () as usize,
                    com_add_ref::<Target> as *const () as usize,
                    com_release::<Target> as *const () as usize,
                    class_id as *const () as usize,
                    run as *const () as usize,
                    if create {
                        init_new as *const () as usize
                    } else {
                        load_file as *const () as usize
                    },
                    load_storage as *const () as usize,
                    save as *const () as usize,
                    completed as *const () as usize,
                    advise as *const () as usize,
                    unadvise as *const () as usize,
                ]
            });
            let target = ComObj::new(
                target,
                Target {
                    class,
                    cache: ComPtr::from_raw(cache.cast()).unwrap(),
                    mode: Cell::new(0),
                    loaded: Cell::new(null_mut()),
                    failure: Cell::new(S_OK),
                    saved: Cell::new(null_mut()),
                    completed: Cell::new(false),
                    initialized: Cell::new(false),
                    ran: Cell::new(false),
                    advised: Cell::new(null_mut()),
                    undone: Cell::new(false),
                },
            );
            let factory = register_vtable_once(&FACTORY, || {
                [
                    factory_qi as *const () as usize,
                    com_add_ref::<ComPtr> as *const () as usize,
                    com_release::<ComPtr> as *const () as usize,
                    factory_create as *const () as usize,
                    0,
                ]
            });
            let factory = ComObj::new(factory, ComPtr::from_raw(target.cast()).unwrap());
            let mut storage = null_mut();
            assert_eq!(
                coml2::StgCreateDocfile(null(), 0x1012, 0, &mut storage),
                S_OK
            );
            let mut cookie = 0;
            assert_eq!(
                ole32::CoRegisterClassObject(
                    class.to_bytes().as_ptr(),
                    factory.cast(),
                    1,
                    1,
                    &mut cookie
                ),
                S_OK
            );
            assert_eq!(com_call_release(factory.cast()), 1);
            Self {
                cookie,
                target,
                storage: ComPtr::from_raw(storage).unwrap(),
            }
        }
    }

    #[test]
    fn local_instance_odd_multi_qi_load_and_release() {
        unsafe {
            let server = Server::new(false);
            let target = ComObj::inner(server.target);
            let name = to_wide_z("document.tmp");
            let mut bytes = [0xa5u8; 50];
            let results = bytes.as_mut_ptr().add(1);
            for (i, id) in [&IID_IUnknown, &Guid::ZERO].into_iter().enumerate() {
                let entry = results.add(i * 24);
                entry.cast::<*const Guid>().write_unaligned(id);
                entry.add(8).cast::<Interface>().write_unaligned(null_mut());
            }
            assert_eq!(
                CoGetInstanceFromFile(
                    null(),
                    &target.class,
                    null_mut(),
                    1,
                    0x22,
                    name.as_ptr(),
                    2,
                    results
                ),
                CO_S_NOTALLINTERFACES
            );
            assert_eq!(target.mode.get(), 0x22);
            assert_eq!(
                results.add(8).cast::<Interface>().read_unaligned(),
                server.target.cast()
            );
            assert_eq!(results.add(16).cast::<HRESULT>().read_unaligned(), S_OK);
            assert!(results
                .add(32)
                .cast::<Interface>()
                .read_unaligned()
                .is_null());
            assert_eq!(
                results.add(40).cast::<HRESULT>().read_unaligned(),
                E_NOINTERFACE
            );
            assert_eq!(
                (bytes[0], bytes[21], bytes[45], bytes[49]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
            assert_eq!(com_call_release(server.target.cast()), 1);
            results
                .add(8)
                .cast::<Interface>()
                .write_unaligned(null_mut());

            let stg = server.storage.as_ptr();
            assert_eq!(coml2::WriteClassStg(stg, &target.class), S_OK);
            target.failure.set(E_FAIL);
            assert_eq!(
                CoGetInstanceFromIStorage(null(), null(), null_mut(), 1, stg, 2, results),
                E_FAIL
            );
            assert_eq!(target.loaded.get(), stg);
            assert_eq!(ComObj::ref_count(server.target), 1);
            for offset in [16, 40] {
                assert_eq!(
                    results.add(offset).cast::<HRESULT>().read_unaligned(),
                    E_FAIL
                );
            }
            target.failure.set(S_OK);
            assert_eq!(
                CoGetInstanceFromIStorage(null(), null(), null_mut(), 1, stg, 1, results),
                S_OK
            );
            assert_eq!(
                results.add(8).cast::<Interface>().read_unaligned(),
                server.target.cast()
            );
            assert_eq!(com_call_release(server.target.cast()), 1);
        }
    }

    struct SourceData {
        target: ComPtr,
        medium: ComPtr,
        here: Cell<bool>,
        supply_storage: Cell<bool>,
        calls: Cell<u32>,
    }

    unsafe extern "win64" fn data_qi(
        this: *mut ComObj<SourceData>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        if iid.read_unaligned() == IID_PERSIST_STORAGE {
            return com_call_qi(ComObj::inner(this).target.as_ptr(), iid, out);
        }
        qi_helper(this, iid, out, &[IID_DATA_OBJECT])
    }

    unsafe extern "win64" fn get_data(
        this: *mut ComObj<SourceData>,
        fmt: *const FormatEtc,
        medium: *mut Medium,
    ) -> HRESULT {
        let request = fmt.read_unaligned();
        let supports_embed = ComObj::inner(this).supply_storage.get()
            && request.cf
                == crate::user32::misc::RegisterClipboardFormatW(to_wide_z("Embed Source").as_ptr())
                    as u16;
        if (!supports_embed && request.cf != 42)
            || request.tymed & TYMED_ISTORAGE == 0
            || request.tymed & TYMED_ENHMF != 0
        {
            return DV_E_FORMATETC;
        }
        medium.write_unaligned(Medium {
            tymed: TYMED_ISTORAGE,
            data: ComObj::inner(this).medium.clone().into_raw(),
            release: null_mut(),
        });
        S_OK
    }

    unsafe extern "win64" fn get_data_here(
        this: *mut ComObj<SourceData>,
        fmt: *const FormatEtc,
        medium: *mut Medium,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        state.calls.set(state.calls.get() + 1);
        let fmt = fmt.read_unaligned();
        let med = medium.read_unaligned();
        if !state.here.get()
            || fmt.cf
                != crate::user32::misc::RegisterClipboardFormatW(to_wide_z("Embed Source").as_ptr())
                    as u16
            || fmt.tymed != TYMED_ISTORAGE
            || fmt.index != -1
            || fmt.aspect != DVASPECT_CONTENT
            || med.tymed != TYMED_ISTORAGE
            || !med.release.is_null()
        {
            return DV_E_FORMATETC;
        }
        let target = ComObj::<Target>::inner(state.target.as_ptr().cast());
        coml2::WriteClassStg(med.data, &target.class)
    }

    #[test]
    fn embedded_storage_and_explicit_cache_media_ownership() {
        unsafe {
            static DATA: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&DATA, || {
                [
                    data_qi as *const () as usize,
                    com_add_ref::<SourceData> as *const () as usize,
                    com_release::<SourceData> as *const () as usize,
                    get_data as *const () as usize,
                    get_data_here as *const () as usize,
                ]
            });
            let server = Server::new(false);
            let target = ComObj::inner(server.target);
            let storage = server.storage.as_ptr();
            let data = ComObj::new(
                table,
                SourceData {
                    target: ComPtr::retain(server.target.cast()).unwrap(),
                    medium: server.storage.clone(),
                    here: Cell::new(true),
                    supply_storage: Cell::new(false),
                    calls: Cell::new(0),
                },
            );
            let _source = ComPtr::from_raw(data.cast()).unwrap();
            let state = ComObj::inner(data);
            let cache = ComObj::<Cache>::inner(target.cache.as_ptr().cast());
            let format = FormatEtc {
                cf: 42,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed: TYMED_ISTORAGE | TYMED_ISTREAM | TYMED_ENHMF,
            };
            let unsupported = FormatEtc {
                tymed: TYMED_ENHMF,
                ..format
            };
            let mut out = server.target.cast();
            assert_eq!(
                OleCreateFromData(
                    data.cast(),
                    &IID_IUnknown,
                    OLERENDER_FORMAT,
                    (&raw const unsupported).cast(),
                    null_mut(),
                    storage,
                    &mut out
                ),
                DV_E_TYMED
            );
            assert!(out.is_null());
            assert_eq!(state.calls.get(), 0);
            // A link can register the same enhanced metafile format
            // without taking ownership of an enhanced metafile handle.
            let registration = Rendering::capture_link(
                true,
                OLERENDER_FORMAT,
                1,
                &ADVF_PRIMEFIRST,
                (&raw const unsupported).cast(),
                null_mut(),
                null_mut(),
            )
            .unwrap();
            assert_eq!(registration.requests[0].format.tymed, TYMED_ENHMF);
            registration.apply(None, &target.cache, false).unwrap();
            assert_eq!(
                (state.calls.get(), cache.flags.get(), cache.sets.get()),
                (0, ADVF_PRIMEFIRST, 0)
            );
            let format = (&format as *const FormatEtc).cast::<c_void>();
            assert_eq!(
                OleCreateFromData(
                    data.cast(),
                    &IID_IUnknown,
                    OLERENDER_FORMAT,
                    format,
                    null_mut(),
                    storage,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(out, server.target.cast());
            assert_eq!(target.loaded.get(), storage);
            assert_eq!(
                (state.calls.get(), cache.flags.get(), cache.sets.get()),
                (2, ADVF_PRIMEFIRST, 1)
            );
            assert_eq!(com_call_release(out), 2);
            assert_eq!(com_call_add_ref(storage), 3);
            assert_eq!(com_call_release(storage), 2);

            cache.fail.set(true);
            assert_eq!(
                OleCreateFromDataEx(
                    data.cast(),
                    &IID_IUnknown,
                    0,
                    OLERENDER_FORMAT,
                    1,
                    &0x20,
                    format,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    storage,
                    &mut out
                ),
                E_FAIL
            );
            assert!(out.is_null());
            assert_eq!((cache.flags.get(), cache.sets.get()), (0x20, 1));
            assert_eq!(cache.uncached.take(), [52]);
            assert_eq!(com_call_add_ref(storage), 3);
            assert_eq!(com_call_release(storage), 2);
            assert_eq!(ComObj::ref_count(server.target), 2);

            state.here.set(false);
            assert_eq!(
                OleCreateFromData(
                    data.cast(),
                    &IID_IUnknown,
                    OLERENDER_NONE,
                    null(),
                    null_mut(),
                    storage,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(target.saved.get(), storage);
            assert!(target.completed.get());
            assert_eq!(state.calls.get(), 6);
            assert_eq!(com_call_release(out), 2);

            // GetData can return an owned storage when GetDataHere fails.
            // Verify copying through its contents, then verify release.
            state.supply_storage.set(true);
            let mut second = null_mut();
            assert_eq!(
                coml2::StgCreateDocfile(null(), 0x1012, 0, &mut second),
                S_OK
            );
            let destination = ComPtr::from_raw(second).unwrap();
            let label = to_wide_z("Stored object");
            assert_eq!(ole32::WriteFmtUserTypeStg(storage, 1, label.as_ptr()), S_OK);
            let deferred = FormatEtc {
                cf: 43,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed: TYMED_ISTORAGE,
            };
            cache.fail.set(false);
            assert_eq!(
                OleCreateFromData(
                    data.cast(),
                    &IID_IUnknown,
                    OLERENDER_FORMAT,
                    (&raw const deferred).cast(),
                    null_mut(),
                    destination.as_ptr(),
                    &mut out
                ),
                S_OK
            );
            assert_eq!(target.loaded.get(), second);
            assert_eq!(cache.sets.get(), 1);
            assert_eq!(com_call_release(out), 2);
            let mut cf = 0u16;
            let mut name = null_mut();
            assert_eq!(ole32::ReadFmtUserTypeStg(second, &mut cf, &mut name), S_OK);
            assert_eq!(cf, 1);
            assert_eq!(crate::strings::from_wide(name), "Stored object");
            ole32::CoTaskMemFree(name.cast());
            assert_eq!(com_call_add_ref(storage), 3);
            assert_eq!(com_call_release(storage), 2);
        }
    }

    #[test]
    fn rejected_or_dropped_shared_media_release_only_their_external_owner() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalSize};
        type Shared = ComObj<Interface>;
        unsafe extern "win64" fn query(
            this: *mut Shared,
            iid: *const Guid,
            out: Output,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_DATA_OBJECT])
        }
        unsafe extern "win64" fn get(
            this: *mut Shared,
            request: *mut FormatEtc,
            out: *mut Medium,
        ) -> HRESULT {
            // A source cannot widen the FORMATETC mask by mutating the
            // input and returning a previously unrequested medium.
            addr_of_mut!((*request).tymed).write_unaligned(TYMED_HGLOBAL);
            com_call_add_ref(this.cast());
            out.write_unaligned(Medium {
                tymed: TYMED_HGLOBAL,
                data: *ComObj::inner(this),
                release: this.cast(),
            });
            S_OK
        }
        unsafe {
            static SHARED: OnceLock<[usize; 4]> = OnceLock::new();
            let table = register_vtable_once(&SHARED, || {
                [
                    query as *const () as usize,
                    com_add_ref::<Interface> as *const () as usize,
                    com_release::<Interface> as *const () as usize,
                    get as *const () as usize,
                ]
            });
            let memory = GlobalAlloc(2, 8);
            assert!(!memory.is_null());
            let source = ComObj::new(table, memory);
            let mut request = FormatEtc {
                cf: 42,
                aspect: DVASPECT_CONTENT,
                index: -1,
                tymed: TYMED_ISTORAGE,
                ptd: null_mut(),
            };
            assert!(matches!(
                Transfer::get(source.cast(), &request),
                Err(DV_E_TYMED)
            ));
            assert_eq!(request.tymed, TYMED_ISTORAGE);
            assert_eq!(ComObj::ref_count(source), 1);
            assert!(GlobalSize(memory) >= 8);
            request.tymed |= TYMED_HGLOBAL;
            let transfer = Transfer::get(source.cast(), &request).unwrap();
            assert_eq!(ComObj::ref_count(source), 2);
            drop(transfer);
            assert_eq!(ComObj::ref_count(source), 1);
            assert!(GlobalSize(memory) >= 8);
            assert_eq!(com_call_release(source.cast()), 0);
            assert!(GlobalFree(memory).is_null());
        }
    }

    #[test]
    fn static_and_file_name_sources_do_not_mutate_storage() {
        type Offer = ComObj<FormatEtc>;
        unsafe extern "win64" fn query(this: *mut Offer, iid: *const Guid, out: Output) -> HRESULT {
            qi_helper(this, iid, out, &[IID_DATA_OBJECT])
        }
        unsafe extern "win64" fn can_get(this: *mut Offer, requested: *const FormatEtc) -> HRESULT {
            let fmt = requested.read_unaligned();
            if fmt.cf == ComObj::inner(this).cf && fmt.tymed == TYMED_HGLOBAL {
                S_OK
            } else {
                DV_E_FORMATETC
            }
        }
        unsafe extern "win64" fn formats(this: *mut Offer, direction: u32, out: Output) -> HRESULT {
            if direction != 1 {
                return E_INVALIDARG;
            }
            let fmt: *const FormatEtc = ComObj::inner(this);
            crate::misc::shell32::SHCreateStdEnumFmtEtc(1, fmt.cast(), out)
        }
        unsafe {
            static DATA: OnceLock<[usize; 9]> = OnceLock::new();
            let table = register_vtable_once(&DATA, || {
                [
                    query as *const () as usize,
                    com_add_ref::<FormatEtc> as *const () as usize,
                    com_release::<FormatEtc> as *const () as usize,
                    0,
                    0,
                    can_get as *const () as usize,
                    0,
                    0,
                    formats as *const () as usize,
                ]
            });
            let mut storage = null_mut();
            assert_eq!(
                coml2::StgCreateDocfile(null(), 0x1012, 0, &mut storage),
                S_OK
            );
            let _owner = ComPtr::from_raw(storage).unwrap();
            let id = Guid::from_bytes(crate::misc::new_guid());
            assert_eq!(coml2::WriteClassStg(storage, &id), S_OK);
            let file =
                crate::user32::misc::RegisterClipboardFormatW(to_wide_z("FileNameW").as_ptr())
                    as u16;
            for (cf, expected) in [
                (8, OLE_E_STATIC),
                (file, DV_E_FORMATETC),
                (13, DV_E_FORMATETC),
            ] {
                let offer = Offer::new(
                    table,
                    FormatEtc {
                        cf,
                        ptd: null_mut(),
                        aspect: 1,
                        index: -1,
                        tymed: TYMED_HGLOBAL,
                    },
                );
                let mut out = std::ptr::dangling_mut::<c_void>();
                assert_eq!(
                    OleCreateFromData(
                        offer.cast(),
                        &IID_IUnknown,
                        OLERENDER_NONE,
                        null(),
                        null_mut(),
                        storage,
                        &mut out
                    ),
                    expected
                );
                assert!(out.is_null());
                assert_eq!(com_call_release(offer.cast()), 0);
                let mut current = Guid::ZERO;
                assert_eq!(coml2::ReadClassStg(storage, &mut current), S_OK);
                assert_eq!(current, id);
            }
        }
    }

    #[test]
    fn inherited_cache_matches_bitmap_alias_and_removes_unrequested_entries() {
        unsafe {
            let mut raw = null_mut();
            assert_eq!(
                ole32::CreateDataCache(null_mut(), &Guid::ZERO, &IID_OLE_CACHE, &mut raw),
                S_OK
            );
            let cache = ComPtr::from_raw(raw).unwrap();
            let dib = FormatEtc {
                cf: 8,
                aspect: 1,
                index: -1,
                tymed: 1,
                ptd: null_mut(),
            };
            let bitmap = FormatEtc {
                cf: 2,
                tymed: 16,
                ..dib
            };
            let text = FormatEtc { cf: 13, ..dib };
            let register = |f: &FormatEtc| {
                let mut id = 0u32;
                let hr = com_call_slot(raw, 3, f as *const _ as u64, 0, addr_of_mut!(id) as u64);
                assert!(hr >= 0);
                (hr, id)
            };
            let (_, dib_cookie) = register(&dib);
            let (_, text_cookie) = register(&text);
            assert_ne!(dib_cookie, text_cookie);
            let mut spec = Embed::single(
                EmbedSource::Data(null_mut()),
                &IID_IUnknown,
                OLERENDER_FORMAT,
                (&raw const bitmap).cast(),
                null_mut(),
                null_mut(),
            );
            let mut formats = Rendering::capture(&spec).unwrap();
            let empty = Server::new(false);
            formats
                .select_inherited(&ComObj::inner(empty.target).cache)
                .unwrap();
            assert_eq!(formats.requests.len(), 1);
            formats.select_inherited(&cache).unwrap();
            assert!(formats.requests.is_empty());
            assert_eq!(register(&dib), (CACHE_S_SAMECACHE, dib_cookie));
            assert_ne!(register(&text).1, text_cookie);
            spec.render = OLERENDER_NONE;
            let mut none = Rendering::capture(&spec).unwrap();
            none.select_inherited(&cache).unwrap();
            assert_ne!(register(&dib).1, dib_cookie);
        }
    }

    #[test]
    fn legacy_draw_snapshots_only_aspect_and_validated_target() {
        unsafe {
            let mut bytes = [0u8; 17];
            let ptd = bytes.as_mut_ptr().add(1);
            ptd.cast::<u32>().write_unaligned(16);
            ptd.add(4).cast::<u16>().write_unaligned(12);
            ptd.add(12).cast::<u16>().write_unaligned(65);
            let fmt = FormatEtc {
                cf: 42,
                ptd,
                aspect: 4,
                index: 7,
                tymed: 0xffff,
            };
            let spec = Embed::single(
                EmbedSource::Data(null_mut()),
                &IID_IUnknown,
                OLERENDER_DRAW,
                (&raw const fmt).cast(),
                null_mut(),
                null_mut(),
            );
            let mut plan = Rendering::capture(&spec).unwrap();
            ptd.add(4).cast::<u16>().write_unaligned(2);
            assert!(matches!(Rendering::capture(&spec), Err(hr) if hr == 0x8004_0065u32 as i32));
            let request = plan.requests[0].raw();
            assert_ne!(request.ptd, ptd);
            assert_eq!(request.ptd.add(4).cast::<u16>().read_unaligned(), 12);
            assert_eq!(
                (request.cf, request.tymed, request.aspect, request.index),
                (0, 0, 4, -1)
            );
        }
    }

    #[test]
    fn failed_registration_releases_only_new_cache_connections_in_reverse_order() {
        unsafe {
            let server = Server::new(true);
            let target = ComObj::inner(server.target);
            let raw = target.cache.as_ptr().cast::<ComObj<Cache>>();
            let cache = ComObj::inner(raw);
            let requests = [42, 43, 44].map(|cf| FormatEtc {
                cf,
                aspect: DVASPECT_CONTENT,
                index: -1,
                tymed: TYMED_HGLOBAL,
                ptd: null_mut(),
            });
            let flags = [ADVF_PRIMEFIRST; 3];
            for (existing, expected) in [(0, &[53u32, 52][..]), (42, &[53][..]), (43, &[52][..])] {
                cache.existing.set(existing);
                let rendering = Rendering::capture_link(
                    true,
                    OLERENDER_FORMAT,
                    3,
                    flags.as_ptr(),
                    requests.as_ptr().cast(),
                    null_mut(),
                    null_mut(),
                )
                .unwrap();
                let refs = ComObj::ref_count(raw);
                assert_eq!(
                    rendering.apply(None, &target.cache, false),
                    Err(DV_E_FORMATETC)
                );
                assert_eq!(cache.uncached.take(), expected);
                assert_eq!(ComObj::ref_count(raw), refs);
            }
            // A malformed successful return is not a releasable interface.
            assert!(matches!(
                owned(S_OK, std::ptr::dangling_mut()),
                Err(E_POINTER)
            ));
            assert!(matches!(
                owned(E_FAIL, std::ptr::dangling_mut()),
                Err(E_FAIL)
            ));
        }
    }

    #[test]
    fn creation_initializes_before_running_and_rolls_back_failed_advise() {
        unsafe {
            let server = Server::new(true);
            let target = ComObj::inner(server.target);
            let storage = server.storage.as_ptr();
            let format = FormatEtc {
                cf: 42,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed: 1,
            };
            let formats = [format, FormatEtc { cf: 43, ..format }];
            let flags = [ADVF_PRIMEFIRST, 1u32];
            let mut bytes = [0xa5u8; 10];
            let cookies = bytes.as_mut_ptr().add(1).cast::<u32>();
            let mut out = null_mut();
            for (render, connections) in [
                (OLERENDER_FORMAT, cookies),
                (OLERENDER_NONE, null_mut()),
                (OLERENDER_DRAW, null_mut()),
                (OLERENDER_ASIS, null_mut()),
            ] {
                assert_eq!(
                    OleCreateEx(
                        &target.class,
                        &IID_IUnknown,
                        0,
                        render,
                        2,
                        flags.as_ptr(),
                        formats.as_ptr().cast(),
                        null_mut(),
                        connections,
                        null_mut(),
                        storage,
                        &mut out
                    ),
                    E_INVALIDARG
                );
                assert!(out.is_null() && !target.initialized.get());
                assert_eq!(bytes, [0xa5; 10]);
            }
            assert_eq!(
                OleCreateEx(
                    &target.class,
                    &IID_IUnknown,
                    OLECREATE_LEAVERUNNING,
                    OLERENDER_FORMAT,
                    2,
                    flags.as_ptr(),
                    formats.as_ptr().cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    storage,
                    &mut out
                ),
                S_OK
            );
            assert!(target.initialized.get() && target.ran.get());
            assert_eq!(out, server.target.cast());
            assert_eq!(com_call_release(out), 1);
            let cache = target.cache.as_ptr();
            assert_eq!(ComObj::<Cache>::inner(cache.cast()).flags.get(), 1);
            assert_eq!(
                OleCreateEx(
                    &target.class,
                    &IID_IUnknown,
                    0,
                    OLERENDER_FORMAT,
                    1,
                    flags.as_ptr(),
                    formats.as_ptr().cast(),
                    cache,
                    cookies,
                    null_mut(),
                    storage,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(cookies.read_unaligned(), 99);
            assert_eq!(cookies.add(1).read_unaligned(), 0xa5a5_a5a5);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            assert_eq!(com_call_slot(out, 10, 99, 0, 0), S_OK);
            assert_eq!(com_call_release(out), 1);
            target.undone.set(false);
            assert_eq!(
                OleCreateEx(
                    &target.class,
                    &IID_IUnknown,
                    0,
                    OLERENDER_FORMAT,
                    2,
                    flags.as_ptr(),
                    formats.as_ptr().cast(),
                    cache,
                    cookies,
                    null_mut(),
                    storage,
                    &mut out
                ),
                E_FAIL
            );
            assert!(out.is_null());
            assert!(target.undone.get() && target.advised.get().is_null());
            assert_eq!(
                (cookies.read_unaligned(), cookies.add(1).read_unaligned()),
                (0, 0)
            );
            assert_eq!(ComObj::<Cache>::ref_count(cache.cast()), 1);
            assert_eq!(ComObj::ref_count(server.target), 1);
        }
    }
}
