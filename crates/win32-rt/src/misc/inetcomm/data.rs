//! Local MIME body streams and bounded offline message persistence.
//! The ABI, encoding constants and header-only IMimeBody::Load behavior
//! follow Wine 12.0-rc2 include/mimeole.idl, dlls/inetcomm/mimeole.c
//! and dlls/inetcomm/tests/mimeole.c. Copyright 2006–2007 Robert Shearman
//! and 2007 Huw Davies for CodeWeavers, LGPL-2.1-or-later.
//! Microsoft Learn's ENCODINGTYPE, IMimeBody::GetData, SetCurrentEncoding
//! and IMimeMessageTree::GetMessageSize define the conversion and commit flags.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::memory_stream;
use std::borrow::Cow;
use std::sync::{Arc, MutexGuard};
use table::{stream, writable};

pub(super) mod parts;
pub(super) mod text;
mod transfer;

const MIME_E_INVALID_ENCTYPE: HRESULT = 0x800cce03u32 as HRESULT;
const COMMIT_ONLYIFDIRTY: DWORD = 1;

type Body = *mut ComObj<MimeBodyInner>;
type Message = *mut ComObj<MimeMessageInner>;

impl MimeBodyInner {
    fn lock(&self) -> MutexGuard<'_, MimeBodyState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// Snapshot the Arc under the body lock, then release the lock before entering
// guest IStream code. Even a Release may call back into this body.
pub(super) enum Source {
    Loaded(Vec<u8>),
    Window(Arc<Vec<u8>>, std::ops::Range<usize>),
    Stream(usize),
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Self::Stream(address) = self {
            unsafe {
                stream::call(*address as LPVOID, 2, &[]);
            }
        }
    }
}

unsafe fn read_remaining(source: LPVOID, limit: usize) -> Result<Vec<u8>, HRESULT> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut count = 0u32;
        let hr = stream::call(
            source,
            3,
            &[
                chunk.as_mut_ptr() as u64,
                chunk.len() as u64,
                ptr::addr_of_mut!(count) as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        let len = count as usize;
        if len > chunk.len() {
            return Err(stream::STG_E_READFAULT);
        }
        if data.len() + len > limit {
            return Err(E_OUTOFMEMORY);
        }
        data.try_reserve(len).map_err(|_| E_OUTOFMEMORY)?;
        data.extend_from_slice(&chunk[..len]);
        if hr == S_FALSE || len == 0 {
            return Ok(data);
        }
    }
}

impl Source {
    unsafe fn bytes(&self) -> Result<Cow<'_, [u8]>, HRESULT> {
        match self {
            Self::Loaded(bytes) => Ok(Cow::Borrowed(bytes)),
            Self::Window(bytes, range) => Ok(Cow::Borrowed(&bytes[range.clone()])),
            Self::Stream(address) => {
                let stream = *address as LPVOID;
                let saved = stream::seek(stream, 0, 1)?;
                let saved = i64::try_from(saved).map_err(|_| stream::STG_E_READFAULT)?;
                stream::seek(stream, 0, 0)?;
                let result = read_remaining(stream, parts::MAX_MESSAGE);
                let restored = stream::seek(stream, saved, 0);
                let bytes = result?;
                restored?;
                Ok(Cow::Owned(bytes))
            }
        }
    }
}

unsafe fn visit_data(
    body: Body,
    requested: DWORD,
    use_data: impl FnOnce(&[u8]) -> HRESULT,
) -> HRESULT {
    if body.is_null() {
        return E_INVALIDARG;
    }
    let (data, current) = {
        let state = (*body).inner.lock();
        (state.data.clone(), state.encoding)
    };
    let bytes = match data.as_deref() {
        Some(source) => match source.bytes() {
            Ok(data) => data,
            Err(hr) => return hr,
        },
        None => Cow::Borrowed(&[][..]),
    };
    match transfer::convert(bytes, current, requested) {
        Ok(data) => use_data(&data),
        Err(hr) => hr,
    }
}

unsafe fn make_stream(data: &[u8], out: *mut LPVOID) -> HRESULT {
    let stream = memory_stream(data);
    if stream.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(stream);
    S_OK
}

pub(super) unsafe extern "win64" fn get_data(
    this: Body,
    encoding: DWORD,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    visit_data(this, encoding, |data| make_stream(data, out))
}

pub(super) unsafe extern "win64" fn get_data_here(
    this: Body,
    encoding: DWORD,
    destination: LPVOID,
) -> HRESULT {
    if destination.is_null() {
        return E_INVALIDARG;
    }
    visit_data(this, encoding, |data| stream::write(destination, data))
}

pub(super) unsafe extern "win64" fn estimate(
    this: Body,
    encoding: DWORD,
    size: *mut ULONG,
) -> HRESULT {
    if !writable(size) {
        return E_INVALIDARG;
    }
    visit_data(this, encoding, |data| {
        let Ok(len) = ULONG::try_from(data.len()) else {
            return E_OUTOFMEMORY;
        };
        size.write_unaligned(len);
        S_OK
    })
}

pub(super) unsafe extern "win64" fn set_encoding(this: Body, encoding: DWORD) -> HRESULT {
    if this.is_null() || encoding >= transfer::IET_UNKNOWN {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock();
    if let Err(hr) = st.membership.check_write() {
        return hr;
    }
    if encoding != transfer::IET_CURRENT && st.encoding != encoding {
        // SetCurrentEncoding labels existing data. It must not transcode it.
        st.encoding = encoding;
        st.dirty = true;
        st.props.changed();
    }
    S_OK
}

fn media_token(value: LPCSTR, default: &str) -> Result<String, HRESULT> {
    if value.is_null() {
        return Ok(default.to_owned());
    }
    let name = properties::text(value as usize, false)?;
    if !parameters::token(&name) {
        return Err(E_INVALIDARG);
    }
    Ok(name)
}

pub(super) unsafe extern "win64" fn set_data(
    this: Body,
    encoding: DWORD,
    primary: LPCSTR,
    subtype: LPCSTR,
    iid: *const Guid,
    object: LPVOID,
) -> HRESULT {
    if this.is_null()
        || object.is_null()
        || iid.is_null()
        || inaccessible(iid as usize, std::mem::size_of::<Guid>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    if read_guid(iid) != Some(IID_IStream) {
        log::warn!("inetcomm IMimeBody::SetData requires an IStream source");
        return E_INVALIDARG;
    }
    let Some(label) = transfer::label(encoding) else {
        log::warn!("inetcomm IMimeBody::SetData unsupported encoding {encoding}");
        return E_INVALIDARG;
    };
    let (primary, subtype) = match (
        media_token(primary, "application"),
        media_token(subtype, "octet-stream"),
    ) {
        (Ok(primary), Ok(subtype)) => (primary, subtype),
        _ => return E_INVALIDARG,
    };
    let revision = {
        let state = (*this).inner.lock();
        if let Err(hr) = state.membership.check_write() {
            return hr;
        }
        state.props.revision
    };
    // The passed pointer is already the interface named by riid. Hold one
    // reference until the body and any outstanding snapshots let it go.
    if stream::call(object, 1, &[]) <= 0 {
        return E_NOINTERFACE;
    }
    let data = Arc::new(Source::Stream(object as usize));
    let old = {
        let mut state = (*this).inner.lock();
        if state.props.revision != revision {
            return stream::STG_E_REVERTED;
        }
        state
            .props
            .put("Content-Type".into(), format!("{primary}/{subtype}"), false);
        state
            .props
            .put("Content-Transfer-Encoding".into(), label.into(), false);
        state.encoding = encoding;
        state.dirty = true;
        state.offsets = BODYOFFSETS::default();
        state.data.replace(data)
    };
    drop(old);
    S_OK
}

pub(super) unsafe extern "win64" fn empty(this: Body) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut state = (*this).inner.lock();
        if let Err(hr) = state.membership.check_write() {
            return hr;
        }
        state.props.changed();
        state.dirty = true;
        state.offsets = BODYOFFSETS::default();
        state.data.take()
    };
    drop(old);
    S_OK
}

pub(super) unsafe extern "win64" fn init_new(this: Body) -> HRESULT {
    reset(this, false)
}

pub(super) unsafe fn reset(this: Body, message: bool) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let charset = charset_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_handle;
    let old = {
        let mut state = (*this).inner.lock();
        if !message {
            if let Err(hr) = state.membership.check_write() {
                return hr;
            }
        }
        state.membership = parts::Membership::Free;
        state.props.clear();
        state.charset = charset;
        state.encoding = IET_7BIT;
        state.dirty = false;
        state.display_name.clear();
        state.offsets = BODYOFFSETS::default();
        state.data.take()
    };
    drop(old);
    S_OK
}

fn attributes(rows: &table::Rows) -> Result<(String, DWORD, usize), HRESULT> {
    let content_type = rows.first("Content-Type")?.unwrap_or_default();
    let encoding = rows
        .first("Content-Transfer-Encoding")?
        .as_deref()
        .map_or(IET_7BIT, transfer::from_header);
    let charset = {
        let state = charset_state().lock().unwrap_or_else(|e| e.into_inner());
        parameters::find(&content_type, "charset")
            .and_then(|name| state.find_by_name(&name))
            .map_or(state.default_handle, |handle| handle as usize)
    };
    Ok((content_type, encoding, charset))
}

unsafe fn load_into(this: Body, input: LPVOID, message: bool) -> Result<(), HRESULT> {
    if this.is_null() || input.is_null() {
        return Err(E_INVALIDARG);
    }
    let revision = (*this).inner.lock().props.revision;
    let (mut rows, header_size) = stream::read_headers(input)?;
    let (content_type, encoding, charset) = attributes(&rows)?;
    let (data, offsets, membership) = if message {
        let base = DWORD::try_from(rows.base).map_err(|_| E_OUTOFMEMORY)?;
        let body_start = base
            .checked_add(header_size as DWORD)
            .ok_or(E_OUTOFMEMORY)?;
        let limit = ((DWORD::MAX - body_start) as usize).min(parts::MAX_MESSAGE - header_size);
        let bytes = read_remaining(input, limit)?;
        if header_size == 0 && bytes.is_empty() {
            return Err(MIME_E_NO_DATA);
        }
        let offsets = BODYOFFSETS {
            cbBoundaryStart: base,
            cbHeaderStart: base,
            cbBodyStart: body_start,
            cbBodyEnd: body_start + bytes.len() as DWORD,
        };
        let (source, membership) = parts::parse(&content_type, encoding, &rows, body_start, bytes)?;
        (Some(Arc::new(source)), offsets, membership)
    } else {
        // A standalone body consumes the header block only. The caller may
        // use the same stream to process the bytes following the blank line.
        (None, BODYOFFSETS::default(), parts::Membership::Free)
    };
    let old = {
        let mut state = (*this).inner.lock();
        if state.props.revision != revision {
            return Err(stream::STG_E_REVERTED);
        }
        if !message {
            state.membership.check_write()?;
        }
        state.membership = membership;
        rows.revision = revision.wrapping_add(1);
        state.props = rows;
        state.dirty = false;
        state.encoding = encoding;
        state.charset = charset;
        state.offsets = offsets;
        std::mem::replace(&mut state.data, data)
    };
    drop(old);
    Ok(())
}

pub(super) unsafe extern "win64" fn body_load(this: Body, input: LPVOID) -> HRESULT {
    load_into(this, input, false).map_or_else(|hr| hr, |()| S_OK)
}

pub(super) unsafe extern "win64" fn message_load(this: Message, input: LPVOID) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    load_into((*this).inner.root_body, input, true).map_or_else(|hr| hr, |()| S_OK)
}

struct Snapshot {
    bytes: Vec<u8>,
    revision: u64,
    header_size: DWORD,
}

unsafe fn snapshot(this: Body, message: bool) -> Result<Snapshot, HRESULT> {
    if this.is_null() {
        return Err(E_INVALIDARG);
    }
    let (mut bytes, revision, data) = {
        let state = (*this).inner.lock();
        (
            stream::serialized(&state)?,
            state.props.revision,
            state.data.clone(),
        )
    };
    let header_size = DWORD::try_from(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    if message {
        if let Some(data) = data.as_deref() {
            let payload = data.bytes()?;
            if payload.len() > (DWORD::MAX - header_size) as usize {
                return Err(E_OUTOFMEMORY);
            }
            bytes
                .try_reserve(payload.len())
                .map_err(|_| E_OUTOFMEMORY)?;
            bytes.extend_from_slice(&payload);
        } else if bytes == b"\r\n" {
            return Err(MIME_E_NO_DATA);
        }
    }
    Ok(Snapshot {
        bytes,
        revision,
        header_size,
    })
}

impl Snapshot {
    unsafe fn update(&self, this: Body, message: bool) {
        let mut state = (*this).inner.lock();
        if state.props.revision == self.revision {
            if message && matches!(state.membership, parts::Membership::Free) {
                state.props.base = 0;
                state.offsets = BODYOFFSETS {
                    cbBoundaryStart: 0,
                    cbHeaderStart: 0,
                    cbBodyStart: self.header_size,
                    cbBodyEnd: self.bytes.len() as DWORD,
                };
            }
            state.dirty = false;
        }
    }
}

unsafe fn save(this: Body, destination: LPVOID, clear_dirty: BOOL, message: bool) -> HRESULT {
    if destination.is_null() {
        return E_INVALIDARG;
    }
    let snap = match snapshot(this, message) {
        Ok(snapshot) => snapshot,
        Err(hr) => return hr,
    };
    let hr = stream::write(destination, &snap.bytes);
    if hr >= 0 && clear_dirty != 0 {
        snap.update(this, message);
    }
    hr
}

pub(super) unsafe extern "win64" fn body_save(
    this: Body,
    destination: LPVOID,
    clear: BOOL,
) -> HRESULT {
    save(this, destination, clear, false)
}

pub(super) unsafe extern "win64" fn message_save(
    this: Message,
    destination: LPVOID,
    clear: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    save((*this).inner.root_body, destination, clear, true)
}

unsafe fn size(this: Body, out: *mut u64, message: bool) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    match snapshot(this, message) {
        Ok(snapshot) => {
            out.write_unaligned(snapshot.bytes.len() as u64);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn body_size(this: Body, out: *mut u64) -> HRESULT {
    size(this, out, false)
}

pub(super) unsafe extern "win64" fn message_size_max(this: Message, out: *mut u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    size((*this).inner.root_body, out, true)
}

unsafe fn commit_with(
    this: Message,
    flags: DWORD,
    use_data: impl FnOnce(&[u8]) -> HRESULT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if flags & !COMMIT_ONLYIFDIRTY != 0 {
        log::warn!("inetcomm IMimeMessageTree unsupported commit flags {flags:#x}");
        return E_NOTIMPL;
    }
    let body = (*this).inner.root_body;
    let snap = match snapshot(body, true) {
        Ok(snapshot) => snapshot,
        Err(hr) => return hr,
    };
    let hr = use_data(&snap.bytes);
    if hr >= 0 && (flags == 0 || body_is_dirty(body) == S_OK) {
        snap.update(body, true);
    }
    hr
}

pub(super) unsafe extern "win64" fn message_source(
    this: Message,
    out: *mut LPVOID,
    flags: DWORD,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    commit_with(this, flags, |data| make_stream(data, out))
}

pub(super) unsafe extern "win64" fn message_size(
    this: Message,
    out: *mut ULONG,
    flags: DWORD,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    commit_with(this, flags, |data| {
        out.write_unaligned(data.len() as ULONG);
        S_OK
    })
}

pub(super) unsafe extern "win64" fn commit(this: Message, flags: DWORD) -> HRESULT {
    commit_with(this, flags, |_| S_OK)
}

pub(super) unsafe extern "win64" fn hands_off(this: Message) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let body = &(*(*this).inner.root_body).inner;
    let (revision, data) = {
        let state = body.lock();
        (state.props.revision, state.data.clone())
    };
    // Load copies bytes and already owns no outside storage. A retained
    // SetData stream, if any, must be detached before returning success.
    if let Some(source @ Source::Stream(_)) = data.as_deref() {
        let bytes = match source.bytes() {
            Ok(bytes) => bytes.into_owned(),
            Err(hr) => return hr,
        };
        let mut state = body.lock();
        if state.props.revision != revision {
            return stream::STG_E_REVERTED;
        }
        state.data = Some(Arc::new(Source::Loaded(bytes)));
    }
    S_OK
}

pub(super) unsafe extern "win64" fn body_offsets(
    this: Message,
    handle: HBODY,
    out: *mut BODYOFFSETS,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    parts::with_body(this, handle, |body| body_get_offsets(body, out))
}

#[cfg(test)]
mod tests;
