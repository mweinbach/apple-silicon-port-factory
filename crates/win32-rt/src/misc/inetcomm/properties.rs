//! Typed string helpers for IMimePropertySet and IMimeMessageTree.
//! ABI, property IDs and default header names adapted from Wine 12.0-rc2
//! include/mimeole.idl and dlls/inetcomm/mimeole.c. Copyright 2006–2007
//! Robert Shearman and 2007 Huw Davies for CodeWeavers, LGPL-2.1-or-later.
//! Flag handling follows Microsoft Learn, IMimePropertySet GetProp, SetProp
//! and AppendProp, including the repeated "Received" header case.

use super::*;
use crate::com::com_call_slot_raw;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::types::{err, LPCWSTR};

pub(super) const HEADERS: &[(DWORD, &str)] = &[
    (2, "X-Newsgroup"),
    (3, "Newsgroups"),
    (4, "References"),
    (5, "Subject"),
    (6, "From"),
    (7, "Message-ID"),
    (8, "Return-Path"),
    (9, "Rr"),
    (10, "Return-Receipt-To"),
    (11, "Apparently-To"),
    (12, "Date"),
    (13, "Received"),
    (14, "Reply-To"),
    (15, "X-Mailer"),
    (16, "Bcc"),
    (17, "MIME-Version"),
    (18, "Content-Type"),
    (19, "Content-Transfer-Encoding"),
    (20, "Content-ID"),
    (21, "Content-Description"),
    (22, "Content-Disposition"),
    (23, "Content-Base"),
    (24, "Content-Location"),
    (25, "To"),
    (26, "Path"),
    (27, "Followup-To"),
    (28, "Expires"),
    (29, "Cc"),
    (30, "Control"),
    (31, "Distribution"),
    (32, "Keywords"),
    (33, "Summary"),
    (34, "Approved"),
    (35, "Lines"),
    (36, "Xref"),
    (37, "Organization"),
    (38, "X-Newsreader"),
    (39, "X-Priority"),
    (40, "X-MSMail-Priority"),
    (55, "Comment"),
    (56, "Encoding"),
    (57, "Encrypted"),
    (58, "X-Offsets"),
    (59, "X-Unsent"),
    (60, "X-ArticleId"),
    (61, "Sender"),
    (73, "Disposition-Notification-To"),
    (77, "In-Reply-To"),
];

// These property names are intentionally not RFC 5322 field names. They
// expose the effective MIME media type or one parameter of a real header.
// Do not allow them through the field writer or emit additional wire rows.
pub(super) const DERIVED: &[(DWORD, &str)] = &[
    (41, "par:content-disposition:filename"),
    (42, "par:content-type:boundary"),
    (43, "par:content-type:charset"),
    (44, "par:content-type:name"),
    (47, "att:pri-content-type"),
    (48, "att:sub-content-type"),
    (74, "par:Content-Type:reply-type"),
    (75, "par:Content-Type:format"),
];

const PDF_ENCODED: DWORD = 1;
const PDF_NAMEINDATA: DWORD = 2;
const PDF_NOCOMMENTS: DWORD = 8;
const PDF_VECTOR: DWORD = 32;
pub(super) const MIME_E_INVALID_PROP_FLAGS: HRESULT = 0x800cce26u32 as HRESULT;
pub(super) const VT_I4: u16 = 3;

pub(super) fn schema() -> &'static Mutex<PropSchemaState> {
    static SCHEMA: OnceLock<Mutex<PropSchemaState>> = OnceLock::new();
    SCHEMA.get_or_init(|| Mutex::new(PropSchemaState::new()))
}

pub(super) fn text(addr: usize, wide: bool) -> Result<String, HRESULT> {
    read_terminated_text(addr, wide, strings::DEFAULT_MAX_STR_LEN).map_err(|error| {
        if error == err::ERROR_NOT_ENOUGH_MEMORY {
            E_OUTOFMEMORY
        } else {
            E_INVALIDARG
        }
    })
}

pub(super) fn readable_name(name: LPCSTR) -> Result<String, HRESULT> {
    if name.is_null() {
        return Err(E_INVALIDARG);
    }
    if name as usize <= u16::MAX as usize {
        let state = schema().lock().unwrap_or_else(|e| e.into_inner());
        return state
            .by_id
            .get(&(name as DWORD))
            .cloned()
            .ok_or(MIME_E_NOT_FOUND);
    }
    let name = text(name as usize, false)?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(MIME_E_INVALID_HEADER_NAME);
    }
    let state = schema().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(canonical) = state
        .by_name
        .get(&name.to_ascii_lowercase())
        .and_then(|id| state.by_id.get(id))
    {
        return Ok(canonical.clone());
    }
    if name.contains(':') {
        return Err(MIME_E_INVALID_HEADER_NAME);
    }
    Ok(name)
}

pub(super) fn header_name(name: LPCSTR) -> Result<String, HRESULT> {
    let name = readable_name(name)?;
    if name.contains(':') {
        return Err(MIME_E_INVALID_HEADER_NAME);
    }
    Ok(name)
}

pub(super) fn read(rows: &table::Rows, name: &str, vector: bool) -> Result<Header, HRESULT> {
    if !name.contains(':') {
        return rows.property(name, vector);
    }
    let key = name.to_ascii_lowercase();
    let value = if let Some((field, parameter)) =
        key.strip_prefix("par:").and_then(|s| s.split_once(':'))
    {
        let text = rows.first(field)?.ok_or(MIME_E_NOT_FOUND)?;
        parameters::find(&text, parameter).ok_or(MIME_E_NOT_FOUND)?
    } else {
        let ct = rows
            .first("Content-Type")?
            .unwrap_or_else(|| "text/plain".into());
        let media = without_comments(parameters::primary(&ct));
        let (primary, subtype) = media.split_once('/').ok_or(MIME_E_NOT_FOUND)?;
        let token = match key.as_str() {
            "att:pri-content-type" => primary.trim(),
            "att:sub-content-type" => subtype.trim(),
            _ => return Err(MIME_E_NOT_FOUND),
        };
        if !parameters::token(token) {
            return Err(MIME_E_NOT_FOUND);
        }
        token.to_owned()
    };
    Ok(Header::new(name.to_owned(), value, None, IET_BINARY))
}

#[derive(Clone)]
pub(super) struct Header {
    name: String,
    pub(super) values: Vec<(String, Option<usize>, DWORD)>,
}

impl Header {
    pub(super) fn new(
        name: String,
        value: String,
        charset: Option<usize>,
        encoding: DWORD,
    ) -> Self {
        Self {
            name,
            values: vec![(value, charset, encoding)],
        }
    }

    fn display(&self, flags: DWORD, charset: HCHARSET) -> Result<String, HRESULT> {
        let count = if flags & PDF_VECTOR != 0 {
            self.values.len()
        } else {
            1
        };
        let mut result = String::new();
        for (index, (value, custom_charset, encoding)) in self.values[..count].iter().enumerate() {
            if index != 0 {
                result.push_str("\r\n");
            }
            if flags & PDF_NAMEINDATA != 0 {
                result.push_str(&self.name);
                result.push_str(": ");
            }
            let cleaned;
            let text = if flags & PDF_NOCOMMENTS != 0 {
                cleaned = without_comments(value);
                &cleaned
            } else {
                value
            };
            if flags & PDF_ENCODED != 0 {
                result.push_str(&headers::encode_property_as(
                    text,
                    custom_charset.map_or(charset, |cs| cs as HCHARSET),
                    *encoding,
                )?);
            } else {
                result.push_str(text);
            }
        }
        Ok(result)
    }
}

// Ignore parenthesized comments, including nested ones and quoted-pairs.
// Parentheses inside quoted strings and domain literals are data.
pub(super) fn without_comments(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    let mut quote = None;
    let mut depth = 0u32;
    while let Some(c) = chars.next() {
        if c == '\\' && (depth > 0 || quote.is_some()) {
            if let Some(escaped) = chars.next() {
                if depth == 0 {
                    result.push(c);
                    result.push(escaped);
                }
            }
        } else if quote.is_some() {
            if quote == Some(c) {
                quote = None;
            }
            result.push(c);
        } else if c == '(' {
            depth += 1;
        } else if depth > 0 {
            if c == ')' {
                depth -= 1;
            }
        } else {
            if c == '"' {
                quote = Some('"');
            } else if c == '[' {
                quote = Some(']');
            }
            result.push(c);
        }
    }
    if depth != 0 {
        value.to_owned()
    } else {
        result.trim_matches([' ', '\t']).to_owned()
    }
}

pub(super) unsafe fn put_native(
    this: *mut ComObj<MimeBodyInner>,
    name: LPCSTR,
    flags: DWORD,
    input: *const PROPVARIANT_MINI,
    append: bool,
) -> HRESULT {
    if this.is_null() || input.is_null() || inaccessible(input as usize, 24, false).is_some() {
        return E_INVALIDARG;
    }
    if flags & !PDF_ENCODED != 0 {
        log::warn!("inetcomm IMimePropertySet::SetProp unsupported flags {flags:#x}");
        return MIME_E_INVALID_PROP_FLAGS;
    }
    let name = match header_name(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let kind = ptr::addr_of!((*input).vt).read_unaligned();
    let data = ptr::addr_of!((*input).val_lo);
    let value = match kind {
        VT_LPSTR | VT_LPWSTR if flags & PDF_ENCODED != 0 => {
            let address = data.read_unaligned() as usize;
            let bytes = if kind == VT_LPSTR {
                headers::read_raw(address as LPCSTR)
            } else {
                text(address, true).map(String::into_bytes)
            };
            match bytes.and_then(|bytes| headers::decode_property(&bytes)) {
                Ok(value) => value,
                Err(hr) => return hr,
            }
        }
        VT_LPSTR | VT_LPWSTR => match text(data.read_unaligned() as usize, kind == VT_LPWSTR) {
            Ok(value) => value,
            Err(hr) => return hr,
        },
        VT_UI4 => data.cast::<u32>().read_unaligned().to_string(),
        VT_I4 => data.cast::<i32>().read_unaligned().to_string(),
        VT_EMPTY => String::new(),
        _ => return E_INVALIDARG,
    };
    if value.contains(['\r', '\n', '\0']) {
        return E_INVALIDARG;
    }
    let (_, definition) = match schema::definition(&name) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let mut state = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    state
        .props
        .put_typed(name, value, append, kind, definition.number);
    state.dirty = true;
    S_OK
}

fn variant(vt: u16, value: u64) -> PROPVARIANT_MINI {
    PROPVARIANT_MINI {
        vt,
        r1: 0,
        r2: 0,
        r3: 0,
        val_lo: value,
        val_hi: 0,
    }
}

pub(super) unsafe fn get_native(
    this: *mut ComObj<MimeBodyInner>,
    name: LPCSTR,
    flags: DWORD,
    output: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() || output.is_null() || inaccessible(output as usize, 24, true).is_some() {
        return E_INVALIDARG;
    }
    if flags & !(PDF_ENCODED | PDF_NAMEINDATA | PDF_NOCOMMENTS | PDF_VECTOR) != 0 {
        log::warn!("inetcomm IMimePropertySet::GetProp unsupported flags {flags:#x}");
        return MIME_E_INVALID_PROP_FLAGS;
    }
    let key = match readable_name(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let value = {
        let state = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let header = match read(&state.props, &key, flags & PDF_VECTOR != 0) {
            Ok(header) => header,
            Err(hr) => return hr,
        };
        match header.display(flags, state.charset as HCHARSET) {
            Ok(text) => text,
            Err(hr) => return hr,
        }
    };
    let requested = match ptr::addr_of!((*output).vt).read_unaligned() {
        VT_EMPTY => match schema::definition(&key) {
            Ok((_, def)) => def.kind,
            Err(hr) => return hr,
        },
        explicit => explicit,
    };
    let result = match requested {
        VT_LPSTR => variant(VT_LPSTR, alloc_cotask_ansi(&value) as u64),
        VT_LPWSTR => variant(VT_LPWSTR, alloc_cotask_wide(&value) as u64),
        VT_UI4 => match value.parse::<u32>() {
            Ok(n) => variant(requested, n as u64),
            Err(_) => return E_INVALIDARG,
        },
        VT_I4 => match value.parse::<i32>() {
            Ok(n) => variant(requested, n as u32 as u64),
            Err(_) => return E_INVALIDARG,
        },
        _ => return E_INVALIDARG,
    };
    if matches!(result.vt, VT_LPSTR | VT_LPWSTR) && result.val_lo == 0 {
        return E_OUTOFMEMORY;
    }
    output.write_unaligned(result);
    S_OK
}

// Never reinterpret a guest's IMimePropertySet or IMimeMessageTree as our
// own Rust object. Validate the selected slot then use the shared COM bridge.
unsafe fn invoke(
    object: LPVOID,
    body: Option<HBODY>,
    name: LPCSTR,
    flags: DWORD,
    value: *mut PROPVARIANT_MINI,
    set: bool,
) -> HRESULT {
    if object.is_null()
        || name.is_null()
        || body.is_some_and(|b| b.is_null())
        || inaccessible(object as usize, 8, false).is_some()
    {
        return E_INVALIDARG;
    }
    let slot = if body.is_some() { 33 } else { 11 } + usize::from(set);
    let table = object.cast::<*const usize>().read_unaligned();
    if table.is_null() || inaccessible(table as usize, (slot + 1) * 8, false).is_some() {
        return E_INVALIDARG;
    }
    let params = [
        body.unwrap_or_default() as u64,
        name as u64,
        flags as u64,
        value as u64,
    ];
    let args = if body.is_some() {
        &params[..]
    } else {
        &params[1..]
    };
    com_call_slot_raw(object, slot, args).map_or(E_INVALIDARG, |result| result as HRESULT)
}

unsafe fn get_string(
    object: LPVOID,
    body: Option<HBODY>,
    name: LPCSTR,
    flags: DWORD,
    vt: u16,
    out: *mut LPSTR,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    let mut value = variant(vt, 0);
    let hr = invoke(object, body, name, flags, &mut value, false);
    if hr < 0 || value.vt != vt {
        PropVariantClear(ptr::addr_of_mut!(value).cast());
        return if hr < 0 { hr } else { E_INVALIDARG };
    }
    if value.val_lo == 0 && hr == S_OK {
        return MIME_E_NOT_FOUND;
    }
    // Transfer the returned string unchanged to the caller's IMalloc.
    out.write_unaligned(value.val_lo as LPSTR);
    hr
}

unsafe fn set_string(
    object: LPVOID,
    body: Option<HBODY>,
    name: LPCSTR,
    flags: DWORD,
    vt: u16,
    data: LPCSTR,
) -> HRESULT {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let mut value = variant(vt, data as u64);
    invoke(object, body, name, flags, &mut value, true)
}

pub unsafe extern "win64" fn MimeOleGetPropA(
    object: LPVOID,
    name: LPCSTR,
    flags: DWORD,
    out: *mut LPSTR,
) -> HRESULT {
    get_string(object, None, name, flags, VT_LPSTR, out)
}

pub unsafe extern "win64" fn MimeOleGetPropW(
    object: LPVOID,
    name: LPCSTR,
    flags: DWORD,
    out: *mut LPWSTR,
) -> HRESULT {
    get_string(object, None, name, flags, VT_LPWSTR, out.cast())
}

pub unsafe extern "win64" fn MimeOleSetPropA(
    object: LPVOID,
    name: LPCSTR,
    flags: DWORD,
    data: LPCSTR,
) -> HRESULT {
    set_string(object, None, name, flags, VT_LPSTR, data)
}

pub unsafe extern "win64" fn MimeOleSetPropW(
    object: LPVOID,
    name: LPCSTR,
    flags: DWORD,
    data: LPCWSTR,
) -> HRESULT {
    set_string(object, None, name, flags, VT_LPWSTR, data.cast())
}

pub unsafe extern "win64" fn MimeOleGetBodyPropA(
    object: LPVOID,
    body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    out: *mut LPSTR,
) -> HRESULT {
    get_string(object, Some(body), name, flags, VT_LPSTR, out)
}

pub unsafe extern "win64" fn MimeOleGetBodyPropW(
    object: LPVOID,
    body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    out: *mut LPWSTR,
) -> HRESULT {
    get_string(object, Some(body), name, flags, VT_LPWSTR, out.cast())
}

pub unsafe extern "win64" fn MimeOleSetBodyPropA(
    object: LPVOID,
    body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    data: LPCSTR,
) -> HRESULT {
    set_string(object, Some(body), name, flags, VT_LPSTR, data)
}

pub unsafe extern "win64" fn MimeOleSetBodyPropW(
    object: LPVOID,
    body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    data: LPCWSTR,
) -> HRESULT {
    set_string(object, Some(body), name, flags, VT_LPWSTR, data.cast())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn registered(name: &str) -> *const () {
        crate::lookup("inetcomm.dll", name).unwrap()
    }

    #[test]
    fn property_helpers_use_schema_names_and_own_returned_strings() {
        unsafe {
            let get_a: unsafe extern "win64" fn(LPVOID, LPCSTR, DWORD, *mut LPSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleGetPropA"));
            let get_w: unsafe extern "win64" fn(LPVOID, LPCSTR, DWORD, *mut LPWSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleGetPropW"));
            let set_a: unsafe extern "win64" fn(LPVOID, LPCSTR, DWORD, LPCSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleSetPropA"));
            let set_w: unsafe extern "win64" fn(LPVOID, LPCSTR, DWORD, LPCWSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleSetPropW"));
            let mut obj = ptr::null_mut();
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut obj), S_OK);
            let subject = b"sUBjeCT\0".as_ptr();
            let id = 5usize as LPCSTR;
            let mut raw = [0xabu8; 10];
            let dst = raw.as_mut_ptr().add(1).cast::<LPSTR>();
            assert_eq!(get_a(obj, id, 0, dst), MIME_E_NOT_FOUND);
            assert!(dst.read_unaligned().is_null());
            assert_eq!(
                set_a(obj, b"Bad Name\0".as_ptr(), 0, b"x\0".as_ptr()),
                MIME_E_INVALID_HEADER_NAME
            );
            assert_eq!(
                set_a(obj, 0xf000usize as LPCSTR, 0, b"x\0".as_ptr()),
                MIME_E_NOT_FOUND
            );
            assert_eq!(set_w(obj, subject, 0, ptr::null()), E_INVALIDARG);
            assert_eq!(
                set_a(obj, subject, 0x8000, b"x\0".as_ptr()),
                MIME_E_INVALID_PROP_FLAGS
            );
            assert_eq!(set_a(obj, id, 0, b"before\0".as_ptr()), S_OK);
            assert_eq!(get_a(obj, subject, PDF_NAMEINDATA, dst), S_OK);
            let owned = dst.read_unaligned();
            assert_eq!(strings::from_ansi(owned), "Subject: before");
            assert_eq!(raw[0], 0xab);
            assert_eq!(raw[9], 0xab);
            let content = "München \u{1f4e7}";
            let wide = strings::to_wide_z(content);
            let mut odd = vec![0xcc; 2 + wide.len() * 2];
            let wide_data = odd.as_mut_ptr().add(1).cast::<u16>();
            ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), wide_data.cast(), wide.len() * 2);
            assert_eq!(set_w(obj, subject, 0, wide_data), S_OK);
            odd.fill(0xff);
            assert_eq!(get_w(obj, id, 0, dst.cast()), S_OK);
            let copy = dst.read_unaligned().cast::<u16>();
            assert_eq!(get_a(obj, id, 0x8000, dst), MIME_E_INVALID_PROP_FLAGS);
            assert!(dst.read_unaligned().is_null());
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(strings::from_wide(copy), content);
            assert_eq!(strings::from_ansi(owned), "Subject: before");
            CoTaskMemFree(owned.cast());
            CoTaskMemFree(copy.cast());
        }
    }

    #[test]
    fn message_root_handle_and_multiple_received_headers() {
        unsafe {
            let get_a: unsafe extern "win64" fn(
                LPVOID,
                HBODY,
                LPCSTR,
                DWORD,
                *mut LPSTR,
            ) -> HRESULT = std::mem::transmute(registered("MimeOleGetBodyPropA"));
            let get_w: unsafe extern "win64" fn(
                LPVOID,
                HBODY,
                LPCSTR,
                DWORD,
                *mut LPWSTR,
            ) -> HRESULT = std::mem::transmute(registered("MimeOleGetBodyPropW"));
            let set_a: unsafe extern "win64" fn(LPVOID, HBODY, LPCSTR, DWORD, LPCSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleSetBodyPropA"));
            let set_w: unsafe extern "win64" fn(LPVOID, HBODY, LPCSTR, DWORD, LPCWSTR) -> HRESULT =
                std::mem::transmute(registered("MimeOleSetBodyPropW"));
            let mut msg = ptr::null_mut();
            assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut msg), S_OK);
            let key = 13usize as LPCSTR;
            let received = b"Received\0".as_ptr();
            let root = usize::MAX as HBODY;
            let mut value = ptr::null_mut();
            assert_eq!(
                get_a(msg, ptr::null_mut(), key, 0, &mut value),
                E_INVALIDARG
            );
            assert_eq!(
                set_a(msg, 2usize as HBODY, key, 0, b"bad\0".as_ptr()),
                MIME_E_INVALID_HANDLE
            );
            assert_eq!(get_a(msg, root, key, 0, &mut value), MIME_E_NOT_FOUND);
            assert_eq!(
                set_a(msg, root, key, 0, b"one (nested (note))\0".as_ptr()),
                S_OK
            );
            let typed = msg.cast::<ComObj<MimeMessageInner>>();
            let body = (*typed).inner.root_body;
            let second = variant(VT_LPSTR, b"\"(two)\" (comment)\0".as_ptr() as u64);
            assert_eq!(body_append_prop(body, received, 0, &second), S_OK);
            let mut handle = ptr::null_mut();
            assert_eq!(msg_get_body(typed, 0, ptr::null_mut(), &mut handle), S_OK);
            assert_eq!(
                get_a(
                    msg,
                    handle,
                    key,
                    PDF_VECTOR | PDF_NOCOMMENTS | PDF_NAMEINDATA,
                    &mut value
                ),
                S_OK
            );
            assert_eq!(
                strings::from_ansi(value),
                "Received: one\r\nReceived: \"(two)\""
            );
            CoTaskMemFree(value.cast());
            let text = strings::to_wide_z("replace");
            assert_eq!(
                set_w(msg, u32::MAX as HBODY, received, 0, text.as_ptr()),
                S_OK
            );
            let mut wide = ptr::null_mut();
            assert_eq!(get_w(msg, root, key, PDF_VECTOR, &mut wide), S_OK);
            assert_eq!(strings::from_wide(wide), "replace");
            CoTaskMemFree(wide.cast());
            assert_eq!(com_call_release(msg), 0);
        }
    }

    #[test]
    fn schema_reports_sdk_ids_and_shares_registered_names() {
        unsafe {
            let mut a = ptr::null_mut();
            let mut b = ptr::null_mut();
            assert_eq!(MimeOleGetPropertySchema(&mut a), S_OK);
            assert_eq!(MimeOleGetPropertySchema(&mut b), S_OK);
            let mut id = 0;
            assert_eq!(
                schema_get_property_id(a.cast(), b"Subject\0".as_ptr(), &mut id),
                S_OK
            );
            assert_eq!(id, 5);
            let name = b"X-Local-Mime-Property\0".as_ptr();
            assert_eq!(
                schema_register_property(a.cast(), name, 0, 0, VT_LPSTR, &mut id),
                S_OK
            );
            let mut found = 0;
            assert_eq!(schema_get_property_id(b.cast(), name, &mut found), S_OK);
            assert_eq!(found, id);
            assert_eq!(header_name(id as LPCSTR).unwrap(), "X-Local-Mime-Property");
            assert_eq!(com_call_release(a), 0);
            assert_eq!(com_call_release(b), 0);
        }
    }

    #[test]
    fn clear_dirty_tree_resets_only_the_selected_message() {
        unsafe {
            let clear: unsafe extern "win64" fn(LPVOID) -> HRESULT =
                std::mem::transmute(registered("MimeOleClearDirtyTree"));
            let mut msg = ptr::null_mut();
            let mut other = ptr::null_mut();
            let mut ps = ptr::null_mut();
            assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut msg), S_OK);
            assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut other), S_OK);
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut ps), S_OK);
            for tree in [msg, other] {
                assert_eq!(msg_is_dirty(tree.cast()), S_FALSE);
                assert_eq!(
                    MimeOleSetBodyPropA(
                        tree,
                        usize::MAX as HBODY,
                        5usize as LPCSTR,
                        0,
                        b"subject\0".as_ptr()
                    ),
                    S_OK
                );
                assert_eq!(msg_is_dirty(tree.cast()), S_OK);
            }
            assert_eq!(clear(ptr::null_mut()), E_INVALIDARG);
            assert_eq!(clear(ps), E_NOINTERFACE);
            assert_eq!(clear(msg), S_OK);
            assert_eq!(msg_is_dirty(msg.cast()), S_FALSE);
            assert_eq!(msg_is_dirty(other.cast()), S_OK);
            assert_eq!(clear(msg), S_OK);
            assert_eq!(com_call_release(ps), 0);
            assert_eq!(com_call_release(msg), 0);
            assert_eq!(com_call_release(other), 0);
        }
    }
}
