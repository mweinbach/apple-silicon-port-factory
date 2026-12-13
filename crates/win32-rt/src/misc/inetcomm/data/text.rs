//! IMimeMessage text body and IMimeMessageTree search for offline messages.
//! Microsoft Learn, IMimeMessage::GetTextBody and SetTextBody.
//! ABI and FINDBODY adapted from Wine 12.0-rc2 include/mimeole.idl and
//! dlls/inetcomm/mimeole.c. Copyright 2006–2007 Robert Shearman and
//! 2007 Huw Davies for CodeWeavers, LGPL-2.1-or-later.

use super::*;

const TXT_PLAIN: DWORD = 1;
const TXT_HTML: DWORD = 2;
const IET_INETCSET: DWORD = 6;
const IET_UNICODE: DWORD = 7;
const MIME_E_INVALID_TEXT_TYPE: HRESULT = 0x800cce38u32 as HRESULT;
const MIME_E_CHARSET_TRANSLATE: HRESULT = 0x800cce0au32 as HRESULT;

#[repr(C)]
pub(in super::super) struct FindBody {
    primary: LPCSTR,
    subtype: LPCSTR,
    cursor: DWORD,
}

unsafe fn find(this: Message, input: *mut FindBody, out: *mut HBODY, first: bool) -> HRESULT {
    if this.is_null() || !writable(input) || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    let cursor = ptr::addr_of_mut!((*input).cursor);
    let view = parts::View::new(this);
    let mut bodies = view.bodies();
    if first {
        cursor.write_unaligned(0);
    } else {
        let previous = cursor.read_unaligned();
        if !bodies.any(|(id, _)| id == previous) {
            return MIME_E_NOT_FOUND;
        }
    }
    let primary = ptr::addr_of!((*input).primary).read_unaligned();
    let subtype = ptr::addr_of!((*input).subtype).read_unaligned();
    for (handle, body) in bodies {
        cursor.write_unaligned(handle);
        match body_is_content_type(body, primary, subtype) {
            S_OK => {
                out.write_unaligned(handle as HBODY);
                return S_OK;
            }
            S_FALSE => (),
            hr => return hr,
        }
    }
    MIME_E_NOT_FOUND
}

pub(in super::super) unsafe extern "win64" fn first(
    this: Message,
    input: *mut FindBody,
    out: *mut HBODY,
) -> HRESULT {
    find(this, input, out, true)
}

pub(in super::super) unsafe extern "win64" fn next(
    this: Message,
    input: *mut FindBody,
    out: *mut HBODY,
) -> HRESULT {
    find(this, input, out, false)
}

fn subtype(kind: DWORD) -> Result<&'static [u8], HRESULT> {
    match kind {
        TXT_PLAIN => Ok(b"plain\0"),
        TXT_HTML => Ok(b"html\0"),
        _ => Err(MIME_E_INVALID_TEXT_TYPE),
    }
}

fn charset(handle: usize) -> Result<(String, DWORD), HRESULT> {
    let state = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    let info = state
        .get_info(handle as HCHARSET)
        .ok_or(MIME_E_INVALID_HANDLE)?;
    let name = unsafe { strings::from_ansi(info.szName.as_ptr()) };
    Ok((name, info.cpiInternet))
}

pub(in super::super) unsafe extern "win64" fn get(
    this: Message,
    kind: DWORD,
    encoding: DWORD,
    out: *mut LPVOID,
    handle: *mut HBODY,
) -> HRESULT {
    if this.is_null() || !writable(out) || !writable(handle) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    handle.write_unaligned(ptr::null_mut());
    let sub = match subtype(kind) {
        Ok(sub) => sub,
        Err(hr) => return hr,
    };
    let view = parts::View::new(this);
    let mut matching = None;
    for (_, body) in view.bodies() {
        match body_is_type(body, 1) {
            S_OK => continue,
            S_FALSE => (),
            hr => return hr,
        }
        match body_is_content_type(body, b"text\0".as_ptr(), sub.as_ptr()) {
            S_OK => {
                matching = Some(body);
                break;
            }
            S_FALSE => (),
            hr => return hr,
        }
    }
    let Some(body) = matching else {
        return MIME_E_NOT_FOUND;
    };
    let (id, cs) = {
        let state = (*body).inner.lock();
        if state.data.is_none() {
            return MIME_E_NO_DATA;
        }
        (state.handle, state.charset)
    };
    let hr = match encoding {
        IET_UNICODE => {
            let cp = match charset(cs) {
                Ok((_, cp)) => cp,
                Err(hr) => return hr,
            };
            visit_data(body, IET_BINARY, |bytes| {
                let text = match headers::decode_text(bytes, cp) {
                    Ok(text) => text,
                    Err(hr) => return hr,
                };
                let wide: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
                make_stream(&wide, out)
            })
        }
        IET_INETCSET => get_data(body, IET_BINARY, out),
        _ => get_data(body, encoding, out),
    };
    if hr >= 0 {
        handle.write_unaligned(id as HBODY);
    }
    hr
}

unsafe fn prepare_text(
    input: LPVOID,
    encoding: DWORD,
    current: usize,
) -> Result<(Vec<u8>, usize), HRESULT> {
    if stream::call(input, 1, &[]) <= 0 {
        return Err(E_NOINTERFACE);
    }
    let source = Source::Stream(input as usize);
    let bytes = source.bytes()?;
    if encoding == IET_INETCSET {
        return Ok((bytes.into_owned(), current));
    }
    if bytes.len() % 2 != 0 {
        return Err(MIME_E_CHARSET_TRANSLATE);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let value = String::from_utf16(&units).map_err(|_| MIME_E_CHARSET_TRANSLATE)?;
    let utf8 = charset_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .find_by_codepage(65001)
        .ok_or(MIME_E_INVALID_HANDLE)?;
    Ok((value.into_bytes(), utf8 as usize))
}

pub(in super::super) unsafe extern "win64" fn set(
    this: Message,
    kind: DWORD,
    encoding: DWORD,
    alternative: HBODY,
    input: LPVOID,
    out: *mut HBODY,
) -> HRESULT {
    if this.is_null() || input.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    let sub = match subtype(kind) {
        Ok(sub) => sub,
        Err(hr) => return hr,
    };
    let body = (*this).inner.root_body;
    let (revision, current, handle) = {
        let state = (*body).inner.lock();
        if !alternative.is_null() || state.data.is_some() {
            log::warn!(
                "inetcomm IMimeMessage::SetTextBody cannot add an alternative to a populated body"
            );
            return E_NOTIMPL;
        }
        (state.props.revision, state.charset, state.handle)
    };
    if matches!(encoding, IET_UNICODE | IET_INETCSET) {
        let (bytes, charset_id) = match prepare_text(input, encoding, current) {
            Ok(data) => data,
            Err(hr) => return hr,
        };
        let (label, _) = match charset(charset_id) {
            Ok(data) => data,
            Err(hr) => return hr,
        };
        let mut state = (*body).inner.lock();
        if state.props.revision != revision {
            return stream::STG_E_REVERTED;
        }
        let subtype = if kind == TXT_PLAIN { "plain" } else { "html" };
        state.charset = charset_id;
        state.encoding = IET_8BIT;
        state.props.put(
            "Content-Type".into(),
            format!("text/{subtype}; charset={label}"),
            false,
        );
        state
            .props
            .put("Content-Transfer-Encoding".into(), "8bit".into(), false);
        state.data = Some(Arc::new(Source::Loaded(bytes)));
        state.offsets = BODYOFFSETS::default();
        state.dirty = true;
    } else {
        let hr = set_data(
            body,
            encoding,
            b"text\0".as_ptr(),
            sub.as_ptr(),
            &IID_IStream,
            input,
        );
        if hr < 0 {
            return hr;
        }
    }
    out.write_unaligned(handle as HBODY);
    S_OK
}
