//! Local `IMimeMessageParts` and `IMimeEnumMessageParts` COM implementation
//! (`MimeOleCreateMessageParts`, `CLSID_IMimeMessageParts`).
//!
//! Interface IIDs, CLSID, and exact 8-slot vtable layouts from Microsoft
//! Windows 10 SDK `10.0.16299.0/um/mimeole.idl` (lines 123, 2340-2362,
//! 2465-2488, 3451-3452) and Microsoft Learn `IMimeMessageParts` /
//! `IMimeEnumMessageParts` / `MimeOleCreateMessageParts`.
//! Reassembly follows RFC 2046 §5.2.2.1 (`message/partial`).
//! Strictly local: no network or external I/O.

use super::helpers::read_all_stream;
use super::parameters;
use super::table::{stream, writable};
use super::*;
use crate::com::com_call_add_ref;
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::memory_stream;
use std::mem::size_of;
use std::sync::MutexGuard;

pub(super) const CLSID_IMIME_MESSAGE_PARTS: Guid = guid("fd853cdc-7f86-11d0-8252-00c04fd85ab4");
pub(super) const IID_IMIME_MESSAGE_PARTS: Guid = guid("c558834f-7f86-11d0-8252-00c04fd85ab4");
pub(super) const IID_IMIME_ENUM_MESSAGE_PARTS: Guid = guid("c5588350-7f86-11d0-8252-00c04fd85ab4");

const MAX_PARTS: usize = 65_536;
const MAX_COMBINED_BYTES: usize = 32 * 1024 * 1024;

// ---------------------------------------------------------------------------
// RFC 2046 §5.2.2.1 partial message parsing and reassembly
// ---------------------------------------------------------------------------

struct PartialMeta {
    id: Option<String>,
    number: Option<u32>,
    total: Option<u32>,
}

struct ParsedPart {
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
    partial: Option<PartialMeta>,
}

fn split_rfc2822(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    if raw.starts_with(b"\r\n") {
        return Some((&raw[..0], &raw[2..]));
    }
    if raw.starts_with(b"\n") {
        return Some((&raw[..0], &raw[1..]));
    }
    for i in 0..raw.len() {
        if raw[i..].starts_with(b"\r\n\r\n") {
            return Some((&raw[..i], &raw[i + 4..]));
        }
        if raw[i..].starts_with(b"\n\n") {
            return Some((&raw[..i], &raw[i + 2..]));
        }
    }
    None
}

fn is_header_name_byte(b: u8) -> bool {
    (33..=126).contains(&b) && b != b':'
}

fn looks_like_rfc2822_headers(hdr_bytes: &[u8]) -> bool {
    if hdr_bytes.is_empty() {
        return false;
    }
    let mut saw_header = false;
    for raw_line in hdr_bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            return false;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if !saw_header {
                return false;
            }
            continue;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            return false;
        };
        if colon == 0 || !line[..colon].iter().all(|&b| is_header_name_byte(b)) {
            return false;
        }
        saw_header = true;
    }
    saw_header
}

fn parse_header_entries(hdr_bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for raw_line in hdr_bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if let Some((_, prev)) = out.last_mut() {
                prev.extend_from_slice(b"\r\n");
                prev.extend_from_slice(line);
            }
            continue;
        }
        if let Some(colon) = line.iter().position(|&b| b == b':') {
            if colon > 0 && line[..colon].iter().all(|&b| is_header_name_byte(b)) {
                let name = String::from_utf8_lossy(&line[..colon]).into_owned();
                out.push((name, line.to_vec()));
            }
        }
    }
    out
}

fn unfold_header_value(line: &[u8]) -> Option<String> {
    let colon = line.iter().position(|&b| b == b':')?;
    let val = String::from_utf8_lossy(&line[colon + 1..]);
    Some(val.replace("\r\n", " ").replace('\n', " "))
}

fn extract_partial_meta(headers: &[(String, Vec<u8>)]) -> Option<PartialMeta> {
    let (_, ct_line) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("Content-Type"))?;
    let val = unfold_header_value(ct_line)?;
    let media = super::properties::without_comments(parameters::primary(&val));
    if !media.trim().eq_ignore_ascii_case("message/partial") {
        return None;
    }
    let id = parameters::find(&val, "id");
    let number = parameters::find(&val, "number")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n >= 1);
    let total = parameters::find(&val, "total").map(|s| s.parse::<u32>().unwrap_or(0));
    Some(PartialMeta { id, number, total })
}

fn is_enclosed_owned_header(lower_name: &str) -> bool {
    lower_name.starts_with("content-")
        || matches!(
            lower_name,
            "mime-version" | "message-id" | "subject" | "encrypted"
        )
}

fn combine_raw_parts(raw_parts: Vec<Vec<u8>>) -> Result<Vec<u8>, HRESULT> {
    if raw_parts.is_empty() {
        return Err(MIME_E_NO_DATA);
    }

    let mut parsed = Vec::with_capacity(raw_parts.len());
    for raw in raw_parts {
        let (headers, body) = match split_rfc2822(&raw) {
            Some((h, b)) => (parse_header_entries(h), b.to_vec()),
            None => (Vec::new(), raw),
        };
        let partial = extract_partial_meta(&headers);
        parsed.push(ParsedPart {
            headers,
            body,
            partial,
        });
    }

    let any_partial = parsed.iter().any(|p| p.partial.is_some());
    if any_partial {
        // RFC 2046 §5.2.2: every fragment needs an id and number. Only the
        // final fragment is required to state the total number of fragments.
        parsed.sort_unstable_by_key(|p| p.partial.as_ref().and_then(|m| m.number));
        let first = parsed[0].partial.as_ref().ok_or(E_INVALIDARG)?;
        let id = first
            .id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(E_INVALIDARG)?;
        let mut total = None;
        for (i, part) in parsed.iter().enumerate() {
            let meta = part.partial.as_ref().ok_or(E_INVALIDARG)?;
            let n = meta.number.ok_or(E_INVALIDARG)? as usize;
            if meta.id.as_deref() != Some(id) || n <= i || meta.total == Some(0) {
                return Err(E_INVALIDARG);
            }
            if n != i + 1 {
                return Err(MIME_E_NO_DATA);
            }
            if let Some(t) = meta.total {
                if total.is_some_and(|prev| prev != t) {
                    return Err(E_INVALIDARG);
                }
                total = Some(t);
            }
            if n == parsed.len() && meta.total != Some(n as u32) {
                return Err(MIME_E_NO_DATA);
            }
        }
    }

    let mut combined_body = Vec::new();
    for part in &parsed {
        if combined_body.len().saturating_add(part.body.len()) > MAX_COMBINED_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        combined_body
            .try_reserve(part.body.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        combined_body.extend_from_slice(&part.body);
    }

    let outer_headers = &parsed[0].headers;
    let mut out = Vec::new();

    if any_partial {
        if let Some((inner_hdr_bytes, inner_body)) = split_rfc2822(&combined_body) {
            if looks_like_rfc2822_headers(inner_hdr_bytes) {
                let inner_headers = parse_header_entries(inner_hdr_bytes);
                for (name, line) in outer_headers {
                    if is_enclosed_owned_header(&name.to_ascii_lowercase()) {
                        continue;
                    }
                    out.extend_from_slice(line);
                    out.extend_from_slice(b"\r\n");
                }
                for (name, line) in &inner_headers {
                    if !is_enclosed_owned_header(&name.to_ascii_lowercase()) {
                        continue;
                    }
                    out.extend_from_slice(line);
                    out.extend_from_slice(b"\r\n");
                }
                out.extend_from_slice(b"\r\n");
                out.extend_from_slice(inner_body);
                return Ok(out);
            }
        }
    }

    for (name, line) in outer_headers {
        if any_partial && name.eq_ignore_ascii_case("Content-Type") {
            continue;
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&combined_body);
    Ok(out)
}

// ---------------------------------------------------------------------------
// COM helpers
// ---------------------------------------------------------------------------

unsafe fn valid_com_obj(obj: LPVOID) -> bool {
    if obj.is_null() || inaccessible(obj as usize, 8, false).is_some() {
        return false;
    }
    let vtbl = obj.cast::<*const usize>().read_unaligned();
    !vtbl.is_null() && inaccessible(vtbl as usize, 3 * 8, false).is_none()
}

unsafe fn read_message_bytes(msg: LPVOID, limit: usize) -> Result<Vec<u8>, HRESULT> {
    // Try IMimeMessageTree::GetMessageSource (slot 9) first.
    let mut src_stream: LPVOID = ptr::null_mut();
    let hr = stream::call(msg, 9, &[ptr::addr_of_mut!(src_stream) as u64, 0]);
    if hr >= 0 && !src_stream.is_null() {
        let _ = stream::seek(src_stream, 0, 0);
        let res = read_all_stream(src_stream, limit);
        com_call_release(src_stream);
        return res;
    }

    // Fallback to IPersistStreamInit::Save (slot 6) into a local memory stream.
    let tmp = memory_stream(&[]);
    if tmp.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let save_hr = stream::call(msg, 6, &[tmp as u64, 0]);
    if save_hr < 0 {
        com_call_release(tmp);
        return Err(save_hr);
    }
    let _ = stream::seek(tmp, 0, 0);
    let res = read_all_stream(tmp, limit);
    com_call_release(tmp);
    res
}

// ---------------------------------------------------------------------------
// IMimeEnumMessageParts (8-slot vtable)
// ---------------------------------------------------------------------------

struct EnumMessagePartsState {
    parts: Vec<usize>,
    cursor: usize,
}

struct EnumMessagePartsInner {
    state: Mutex<EnumMessagePartsState>,
}

impl EnumMessagePartsInner {
    fn lock(&self) -> MutexGuard<'_, EnumMessagePartsState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for EnumMessagePartsInner {
    fn drop(&mut self) {
        let parts = std::mem::take(
            &mut self
                .state
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .parts,
        );
        for p in parts {
            unsafe {
                com_call_release(p as LPVOID);
            }
        }
    }
}

type EnumThis = *mut ComObj<EnumMessagePartsInner>;

unsafe extern "win64" fn enum_parts_qi(
    this: EnumThis,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMIME_ENUM_MESSAGE_PARTS])
}

unsafe extern "win64" fn enum_parts_next(
    this: EnumThis,
    c_fetch: ULONG,
    prgp_message: *mut LPVOID,
    pc_fetched: *mut ULONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if c_fetch > 1 && pc_fetched.is_null() {
        return E_INVALIDARG;
    }
    if !pc_fetched.is_null() {
        if !writable(pc_fetched) {
            return E_INVALIDARG;
        }
        pc_fetched.write_unaligned(0);
    }
    if c_fetch > 0 {
        let Some(byte_len) = (c_fetch as usize).checked_mul(size_of::<LPVOID>()) else {
            return E_INVALIDARG;
        };
        if prgp_message.is_null() || inaccessible(prgp_message as usize, byte_len, true).is_some() {
            return E_INVALIDARG;
        }
    }
    if c_fetch == 0 {
        return S_OK;
    }

    let fetched: Vec<usize> = {
        let mut state = (*this).inner.lock();
        let remaining = state.parts.len().saturating_sub(state.cursor);
        let count = (c_fetch as usize).min(remaining);
        let slice = state.parts[state.cursor..state.cursor + count].to_vec();
        state.cursor += count;
        slice
    };

    for (i, &p) in fetched.iter().enumerate() {
        com_call_add_ref(p as LPVOID);
        prgp_message.add(i).write_unaligned(p as LPVOID);
    }
    if !pc_fetched.is_null() {
        pc_fetched.write_unaligned(fetched.len() as ULONG);
    }
    if fetched.len() == c_fetch as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_parts_skip(this: EnumThis, c_items: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = (*this).inner.lock();
    let remaining = state.parts.len().saturating_sub(state.cursor);
    if (c_items as usize) <= remaining {
        state.cursor += c_items as usize;
        S_OK
    } else {
        state.cursor = state.parts.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_parts_reset(this: EnumThis) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.lock().cursor = 0;
    S_OK
}

unsafe extern "win64" fn enum_parts_clone(this: EnumThis, pp_enum: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(pp_enum) {
        return E_INVALIDARG;
    }
    pp_enum.write_unaligned(ptr::null_mut());
    let (parts, cursor) = {
        let state = (*this).inner.lock();
        (state.parts.clone(), state.cursor)
    };
    for &p in &parts {
        com_call_add_ref(p as LPVOID);
    }
    let obj = ComObj::new(
        enum_parts_vtbl(),
        EnumMessagePartsInner {
            state: Mutex::new(EnumMessagePartsState { parts, cursor }),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn enum_parts_count(this: EnumThis, pc_items: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pc_items) {
        return E_INVALIDARG;
    }
    let count = (*this).inner.lock().parts.len() as ULONG;
    pc_items.write_unaligned(count);
    S_OK
}

fn enum_parts_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_parts_qi as *const () as usize,
            com_add_ref::<EnumMessagePartsInner> as *const () as usize,
            com_release::<EnumMessagePartsInner> as *const () as usize,
            enum_parts_next as *const () as usize,
            enum_parts_skip as *const () as usize,
            enum_parts_reset as *const () as usize,
            enum_parts_clone as *const () as usize,
            enum_parts_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IMimeMessageParts (8-slot vtable)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MessagePartsState {
    parts: Vec<usize>,
}

struct MessagePartsInner {
    state: Mutex<MessagePartsState>,
}

impl MessagePartsInner {
    fn lock(&self) -> MutexGuard<'_, MessagePartsState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for MessagePartsInner {
    fn drop(&mut self) {
        let parts = std::mem::take(
            &mut self
                .state
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .parts,
        );
        for p in parts {
            unsafe {
                com_call_release(p as LPVOID);
            }
        }
    }
}

type PartsThis = *mut ComObj<MessagePartsInner>;

unsafe extern "win64" fn parts_qi(this: PartsThis, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMIME_MESSAGE_PARTS])
}

unsafe extern "win64" fn parts_combine_parts(this: PartsThis, pp_message: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(pp_message) {
        return E_INVALIDARG;
    }
    pp_message.write_unaligned(ptr::null_mut());

    // Snapshot pointers under lock and AddRef each so guest COM callbacks run unlocked.
    let snapshot: Vec<usize> = (*this).inner.lock().parts.clone();
    if snapshot.is_empty() {
        return MIME_E_NO_DATA;
    }
    for &p in &snapshot {
        com_call_add_ref(p as LPVOID);
    }

    let mut raw_parts = Vec::with_capacity(snapshot.len());
    let mut remaining = MAX_COMBINED_BYTES;
    let mut read_err: Option<HRESULT> = None;
    for &p in &snapshot {
        if read_err.is_none() {
            match read_message_bytes(p as LPVOID, remaining) {
                Ok(bytes) => {
                    remaining -= bytes.len();
                    raw_parts.push(bytes);
                }
                Err(hr) => read_err = Some(hr),
            }
        }
        com_call_release(p as LPVOID);
    }
    if let Some(hr) = read_err {
        return hr;
    }

    let combined = match combine_raw_parts(raw_parts) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };

    let mut out_msg: LPVOID = ptr::null_mut();
    let hr = MimeOleCreateMessage(ptr::null_mut(), &mut out_msg);
    if hr < 0 || out_msg.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }

    let combined_stream = memory_stream(&combined);
    if combined_stream.is_null() {
        com_call_release(out_msg);
        return E_OUTOFMEMORY;
    }
    // IPersistStreamInit::Load on IMimeMessage is vtable slot 5.
    let load_hr = stream::call(out_msg, 5, &[combined_stream as u64]);
    com_call_release(combined_stream);
    if load_hr < 0 {
        com_call_release(out_msg);
        return load_hr;
    }

    pp_message.write_unaligned(out_msg);
    S_OK
}

unsafe extern "win64" fn parts_add_part(this: PartsThis, p_message: LPVOID) -> HRESULT {
    if this.is_null() || !valid_com_obj(p_message) {
        return E_INVALIDARG;
    }
    com_call_add_ref(p_message);
    let push_res = {
        let mut state = (*this).inner.lock();
        if state.parts.len() >= MAX_PARTS || state.parts.try_reserve(1).is_err() {
            Err(E_OUTOFMEMORY)
        } else {
            state.parts.push(p_message as usize);
            Ok(())
        }
    };
    if let Err(hr) = push_res {
        com_call_release(p_message);
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn parts_set_max_parts(this: PartsThis, c_parts: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let target = c_parts as usize;
    if target > MAX_PARTS {
        return E_OUTOFMEMORY;
    }
    let mut state = (*this).inner.lock();
    let extra = target.saturating_sub(state.parts.len());
    if extra > 0 && state.parts.try_reserve(extra).is_err() {
        return E_OUTOFMEMORY;
    }
    S_OK
}

unsafe extern "win64" fn parts_count_parts(this: PartsThis, pc_parts: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pc_parts) {
        return E_INVALIDARG;
    }
    let count = (*this).inner.lock().parts.len() as ULONG;
    pc_parts.write_unaligned(count);
    S_OK
}

unsafe extern "win64" fn parts_enum_parts(this: PartsThis, pp_enum: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(pp_enum) {
        return E_INVALIDARG;
    }
    pp_enum.write_unaligned(ptr::null_mut());
    let parts = (*this).inner.lock().parts.clone();
    for &p in &parts {
        com_call_add_ref(p as LPVOID);
    }
    let obj = ComObj::new(
        enum_parts_vtbl(),
        EnumMessagePartsInner {
            state: Mutex::new(EnumMessagePartsState { parts, cursor: 0 }),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

fn parts_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            parts_qi as *const () as usize,
            com_add_ref::<MessagePartsInner> as *const () as usize,
            com_release::<MessagePartsInner> as *const () as usize,
            parts_combine_parts as *const () as usize,
            parts_add_part as *const () as usize,
            parts_set_max_parts as *const () as usize,
            parts_count_parts as *const () as usize,
            parts_enum_parts as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn MimeOleCreateMessageParts(pp_parts: *mut LPVOID) -> HRESULT {
    if !writable(pp_parts) {
        return E_INVALIDARG;
    }
    pp_parts.write_unaligned(ptr::null_mut());
    let obj = ComObj::new(
        parts_vtbl(),
        MessagePartsInner {
            state: Mutex::new(MessagePartsState::default()),
        },
    );
    pp_parts.write_unaligned(obj.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn load_message(raw: &[u8]) -> LPVOID {
        let mut msg: LPVOID = ptr::null_mut();
        assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut msg), S_OK);
        let strm = memory_stream(raw);
        assert!(!strm.is_null());
        assert_eq!(stream::call(msg, 5, &[strm as u64]), S_OK);
        com_call_release(strm);
        msg
    }

    #[test]
    fn message_parts_enum_clone_skip_reset_and_combine_rfc2046() {
        unsafe {
            assert_eq!(MimeOleCreateMessageParts(ptr::null_mut()), E_INVALIDARG);

            let mut parts_raw: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateMessageParts(&mut parts_raw), S_OK);
            let parts = parts_raw.cast::<ComObj<MessagePartsInner>>();

            // Empty collection cannot combine
            let mut empty_out: LPVOID = ptr::null_mut();
            assert_eq!(parts_combine_parts(parts, &mut empty_out), MIME_E_NO_DATA);
            assert!(empty_out.is_null());

            // Build 2 RFC 2046 message/partial parts and add them OUT OF ORDER (2 then 1)
            let raw_part2 = concat!(
                "From: sender@example.invalid\r\n",
                "To: recipient@example.invalid\r\n",
                "Subject: Outer Part 2\r\n",
                "MIME-Version: 1.0\r\n",
                "Content-Type: message/partial; id=\"split-1@example\"; number=2; total=2\r\n",
                "\r\n",
                "World!"
            );
            let raw_part1 = concat!(
                "From: sender@example.invalid\r\n",
                "To: recipient@example.invalid\r\n",
                "Subject: Outer Part 1\r\n",
                "MIME-Version: 1.0\r\n",
                "Content-Type: message/partial; id=\"split-1@example\"; number=1; total=2\r\n",
                "\r\n",
                "Subject: Inner Combined Subject\r\n",
                "MIME-Version: 1.0\r\n",
                "Content-Type: text/plain\r\n",
                "\r\n",
                "Hello, "
            );

            let m2 = load_message(raw_part2.as_bytes());
            let m1 = load_message(raw_part1.as_bytes());

            assert_eq!(parts_set_max_parts(parts, 2), S_OK);
            assert_eq!(parts_add_part(parts, ptr::null_mut()), E_INVALIDARG);
            assert_eq!(parts_add_part(parts, m2), S_OK);
            assert_eq!(parts_add_part(parts, m1), S_OK);
            // Release caller refs; collection holds its own AddRefs.
            assert!(com_call_release(m2) >= 1);
            assert!(com_call_release(m1) >= 1);

            let mut count = 0u32;
            assert_eq!(parts_count_parts(parts, &mut count), S_OK);
            assert_eq!(count, 2);

            // Enumerate, Skip, Clone, Reset, Next
            let mut enum_raw: LPVOID = ptr::null_mut();
            assert_eq!(parts_enum_parts(parts, &mut enum_raw), S_OK);
            let en = enum_raw.cast::<ComObj<EnumMessagePartsInner>>();
            let mut enum_count = 0u32;
            assert_eq!(enum_parts_count(en, &mut enum_count), S_OK);
            assert_eq!(enum_count, 2);

            assert_eq!(enum_parts_skip(en, 1), S_OK);
            let mut clone_raw: LPVOID = ptr::null_mut();
            assert_eq!(enum_parts_clone(en, &mut clone_raw), S_OK);
            let en_clone = clone_raw.cast::<ComObj<EnumMessagePartsInner>>();

            let mut fetched_arr = [ptr::null_mut(); 2];
            let mut fetched = 0u32;
            assert_eq!(
                enum_parts_next(en_clone, 2, fetched_arr.as_mut_ptr(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 1);
            assert_eq!(fetched_arr[0], m1);
            com_call_release(fetched_arr[0]);

            assert_eq!(enum_parts_reset(en), S_OK);
            assert_eq!(
                enum_parts_next(en, 2, fetched_arr.as_mut_ptr(), &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 2);
            assert_eq!(fetched_arr[0], m2);
            assert_eq!(fetched_arr[1], m1);
            com_call_release(fetched_arr[0]);
            com_call_release(fetched_arr[1]);
            assert_eq!(enum_parts_skip(en, 1), S_FALSE);

            com_call_release(clone_raw);
            com_call_release(enum_raw);

            // CombineParts reorders [1, 2], merges outer non-MIME headers + inner headers + body
            let mut combined: LPVOID = ptr::null_mut();
            assert_eq!(parts_combine_parts(parts, &mut combined), S_OK);
            assert!(!combined.is_null());

            let combined_bytes = read_message_bytes(combined, MAX_COMBINED_BYTES).unwrap();
            let combined_str = String::from_utf8_lossy(&combined_bytes);
            assert!(combined_str.contains("From: sender@example.invalid"));
            assert!(combined_str.contains("To: recipient@example.invalid"));
            assert!(combined_str.contains("Subject: Inner Combined Subject"));
            assert!(!combined_str.contains("Outer Part 1"));
            assert!(!combined_str.contains("message/partial"));
            assert!(combined_str.ends_with("Hello, World!"));

            assert_eq!(com_call_release(combined), 0);
            assert_eq!(com_call_release(parts_raw), 0);
        }
    }

    #[test]
    fn combine_rejects_incomplete_or_mismatched_partial_parts() {
        let missing_part = vec![concat!(
            "Content-Type: message/partial; id=\"m1\"; number=1; total=2\r\n",
            "\r\n",
            "Subject: Test\r\n\r\nOnly part 1"
        )
        .as_bytes()
        .to_vec()];
        assert_eq!(combine_raw_parts(missing_part), Err(MIME_E_NO_DATA));

        let mismatched_id = vec![
            b"Content-Type: message/partial; id=\"a\"; number=1; total=2\r\n\r\nhi".to_vec(),
            b"Content-Type: message/partial; id=\"b\"; number=2; total=2\r\n\r\nlo".to_vec(),
        ];
        assert_eq!(combine_raw_parts(mismatched_id), Err(E_INVALIDARG));
        let first = b"Content-Type: message/partial; id=a; number=1\r\n\r\nabc".to_vec();
        assert_eq!(combine_raw_parts(vec![first.clone()]), Err(MIME_E_NO_DATA));
        assert_eq!(
            combine_raw_parts(vec![first.clone(), first.clone()]),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            combine_raw_parts(vec![first, b"unrelated".to_vec()]),
            Err(E_INVALIDARG)
        );
        let only = b"From: outer\r\nContent-Type: message/partial; id=a; number=1; total=1\r\n\r\nFrom: inner\r\nSubject: Test\r\n\r\ntext";
        assert_eq!(
            combine_raw_parts(vec![only.to_vec()]).unwrap(),
            b"From: outer\r\nSubject: Test\r\n\r\ntext"
        );
    }
}
