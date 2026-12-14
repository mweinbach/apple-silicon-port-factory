//! MAPI path helpers operate on the runtime's process-local MPR mappings.
//! No host network connections or host file lookups are performed.
use super::*;
use crate::kernel32::memory::read_terminated_bytes;
use crate::misc::mpr::WNetGetConnectionA;

const TOO_BIG: HRESULT = 0x8004_0305u32 as i32;
const INVALID_ENTRYID: HRESULT = 0x8004_0107u32 as i32;

unsafe fn remote(letter: u8) -> Option<Vec<u8>> {
    let drive = [letter, b':', 0];
    let mut root = vec![0u8; 260];
    let mut len = root.len() as u32;
    let mut status = WNetGetConnectionA(drive.as_ptr(), root.as_mut_ptr(), &mut len);
    if status == 234 && len <= 32768 {
        root.resize(len as usize, 0);
        status = WNetGetConnectionA(drive.as_ptr(), root.as_mut_ptr(), &mut len);
    }
    if status != 0 {
        return None;
    }
    root.truncate(root.iter().position(|b| *b == 0)?);
    while root.last() == Some(&b'\\') {
        root.pop();
    }
    (!root.is_empty()).then_some(root)
}

fn translate(
    mut input: Vec<u8>,
    to_local: bool,
    mut mapped: impl FnMut(u8) -> Option<Vec<u8>>,
) -> Result<Vec<u8>, HRESULT> {
    for c in &mut input {
        if *c == b'/' {
            *c = b'\\';
        }
    }
    let unc = input.starts_with(b"\\\\")
        && !input.starts_with(b"\\\\?\\")
        && !input.starts_with(b"\\\\.\\");
    if unc != to_local {
        return Err(S_FALSE);
    }
    if !to_local {
        if input.len() < 2
            || !input[0].is_ascii_alphabetic()
            || input[1] != b':'
            || input.get(2).is_some_and(|c| *c != b'\\')
        {
            return Err(MAPI_E_NOT_FOUND);
        }
        let mut name = mapped(input[0].to_ascii_uppercase()).ok_or(MAPI_E_NOT_FOUND)?;
        name.extend_from_slice(&input[2..]);
        return Ok(name);
    }
    let mut best = None;
    for letter in b'A'..=b'Z' {
        let Some(root) = mapped(letter) else {
            continue;
        };
        let n = root.len();
        if input
            .get(..n)
            .is_some_and(|p| p.eq_ignore_ascii_case(&root))
            && input.get(n).is_none_or(|c| *c == b'\\')
            && best.is_none_or(|(len, _)| n > len)
        {
            best = Some((n, letter));
        }
    }
    let (start, letter) = best.ok_or(MAPI_E_NOT_FOUND)?;
    let mut path = vec![letter, b':'];
    if start == input.len() {
        path.push(b'\\');
    }
    path.extend_from_slice(&input[start..]);
    Ok(path)
}

unsafe fn convert(source: LPCSTR, destination: LPSTR, capacity: u32, local: bool) -> HRESULT {
    if source.is_null() || destination.is_null() {
        return E_INVALIDARG;
    }
    let Ok(raw) = read_terminated_bytes::<1>(source as usize, 32768) else {
        return E_INVALIDARG;
    };
    if raw.is_empty() {
        return E_INVALIDARG;
    }
    let last_error = crate::teb::last_error();
    let result = translate(raw, local, |letter| remote(letter));
    crate::teb::set_last_error(last_error);
    let name = match result {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    if name.len() >= capacity as usize {
        return TOO_BIG;
    }
    if !validation::writable(destination as usize, name.len() + 1) {
        return E_INVALIDARG;
    }
    copy_bytes(name.as_ptr(), destination, name.len());
    ptr::write_unaligned(destination.add(name.len()), 0);
    S_OK
}

pub(crate) unsafe extern "win64" fn ScUNCFromLocalPath(
    local: LPCSTR,
    unc: LPSTR,
    capacity: u32,
) -> HRESULT {
    convert(local, unc, capacity, false)
}
pub(crate) unsafe extern "win64" fn ScLocalPathFromUNC(
    unc: LPCSTR,
    local: LPSTR,
    capacity: u32,
) -> HRESULT {
    convert(unc, local, capacity, true)
}

/// Microsoft Learn, HrComposeEID: outside a store the result is an
/// independent binary copy. No extended store provider is installed.
pub(crate) unsafe extern "win64" fn HrComposeEID(
    _session: LPVOID,
    store_len: u32,
    store: *const u8,
    message_len: u32,
    message: *const u8,
    length: *mut u32,
    result: *mut *mut u8,
) -> HRESULT {
    if !values::out(length)
        || !values::out(result)
        || message.is_null()
        || !validation::readable(message as usize, message_len as usize)
        || !validation::readable(store as usize, store_len as usize)
    {
        return E_INVALIDARG;
    }
    if message_len == 0 {
        return INVALID_ENTRYID;
    }
    if store_len != 0 {
        return MAPI_E_NO_SUPPORT;
    }
    let Some(copy) = mailbox::Buffer::new::<u8>(message_len as usize) else {
        return E_OUTOFMEMORY;
    };
    copy_bytes(message, copy.0.cast(), message_len as usize);
    ptr::write_unaligned(length, message_len);
    copy.publish(result);
    S_OK
}

/// Microsoft Learn, `HrSzFromEntryID`: encodes a binary `ENTRYID` as uppercase
/// ASCII hexadecimal in a `MAPIAllocateBuffer` string.
pub(crate) unsafe extern "win64" fn HrSzFromEntryID(
    cb: ULONG,
    pentry: *const u8,
    psz: *mut LPSTR,
) -> HRESULT {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if !values::out(psz) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(psz, ptr::null_mut());
    if cb == 0 || pentry.is_null() || !validation::readable(pentry as usize, cb as usize) {
        return E_INVALIDARG;
    }
    let out_len = match (cb as usize).checked_mul(2).and_then(|n| n.checked_add(1)) {
        Some(n) if n <= values::LIMIT => n,
        _ => return E_OUTOFMEMORY,
    };
    let Some(buf) = mailbox::Buffer::new::<u8>(out_len) else {
        return E_OUTOFMEMORY;
    };
    let dst = buf.0.cast::<u8>();
    for i in 0..(cb as usize) {
        let b = ptr::read_unaligned(pentry.add(i));
        ptr::write_unaligned(dst.add(i * 2), HEX[(b >> 4) as usize]);
        ptr::write_unaligned(dst.add(i * 2 + 1), HEX[(b & 0x0F) as usize]);
    }
    ptr::write_unaligned(dst.add((cb as usize) * 2), 0);
    buf.publish(psz);
    S_OK
}

/// Microsoft Learn, `HrEntryIDFromSz`: decodes an ASCII hexadecimal string into
/// a `MAPIAllocateBuffer` binary `ENTRYID`.
pub(crate) unsafe extern "win64" fn HrEntryIDFromSz(
    sz: LPSTR,
    pcb: *mut ULONG,
    ppentry: *mut *mut u8,
) -> HRESULT {
    if !values::out(pcb) || !values::out(ppentry) || sz.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb, 0);
    ptr::write_unaligned(ppentry, ptr::null_mut());
    let Ok(raw) = read_terminated_bytes::<1>(sz as usize, values::LIMIT.min(16 * 1024 * 1024)) else {
        return E_INVALIDARG;
    };
    if raw.is_empty() || raw.len() % 2 != 0 {
        return INVALID_ENTRYID;
    }
    let out_len = raw.len() / 2;
    let Some(buf) = mailbox::Buffer::new::<u8>(out_len) else {
        return E_OUTOFMEMORY;
    };
    let dst = buf.0.cast::<u8>();
    for i in 0..out_len {
        let (Some(hi), Some(lo)) = (hex_nibble(raw[i * 2]), hex_nibble(raw[i * 2 + 1])) else {
            return INVALID_ENTRYID;
        };
        ptr::write_unaligned(dst.add(i), (hi << 4) | lo);
    }
    ptr::write_unaligned(pcb, out_len as ULONG);
    buf.publish(ppentry);
    S_OK
}

/// Microsoft Learn, `HrDecomposeEID`: separates a storeless entry identifier
/// matching `HrComposeEID`. No extended store provider is installed to resolve
/// wrapped store record keys.
pub(crate) unsafe extern "win64" fn HrDecomposeEID(
    _session: LPVOID,
    cb_eid: ULONG,
    p_eid: *const u8,
    pcb_store_eid: *mut ULONG,
    pp_store_eid: *mut *mut u8,
    pcb_msg_eid: *mut ULONG,
    pp_msg_eid: *mut *mut u8,
) -> HRESULT {
    if !values::out(pcb_store_eid)
        || !values::out(pp_store_eid)
        || !values::out(pcb_msg_eid)
        || !values::out(pp_msg_eid)
        || p_eid.is_null()
        || !validation::readable(p_eid as usize, cb_eid as usize)
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb_store_eid, 0);
    ptr::write_unaligned(pp_store_eid, ptr::null_mut());
    ptr::write_unaligned(pcb_msg_eid, 0);
    ptr::write_unaligned(pp_msg_eid, ptr::null_mut());
    if cb_eid == 0 {
        return INVALID_ENTRYID;
    }
    let Some(copy) = mailbox::Buffer::new::<u8>(cb_eid as usize) else {
        return E_OUTOFMEMORY;
    };
    copy_bytes(p_eid, copy.0.cast(), cb_eid as usize);
    ptr::write_unaligned(pcb_msg_eid, cb_eid);
    copy.publish(pp_msg_eid);
    S_OK
}

/// Microsoft Learn, `HrComposeMsgID`: composes a storeless entry identifier via
/// `HrComposeEID` and encodes it to an ASCII string via `HrSzFromEntryID`.
pub(crate) unsafe extern "win64" fn HrComposeMsgID(
    session: LPVOID,
    cb_store_search_key: ULONG,
    p_store_search_key: *const u8,
    cb_msg_eid: ULONG,
    p_msg_eid: *const u8,
    psz_msg_id: *mut LPSTR,
) -> HRESULT {
    if !values::out(psz_msg_id) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(psz_msg_id, ptr::null_mut());
    let mut cb: ULONG = 0;
    let mut eid: *mut u8 = ptr::null_mut();
    let hr = HrComposeEID(
        session,
        cb_store_search_key,
        p_store_search_key,
        cb_msg_eid,
        p_msg_eid,
        &mut cb,
        &mut eid,
    );
    if hr != S_OK {
        return hr;
    }
    let res = HrSzFromEntryID(cb, eid, psz_msg_id);
    MAPIFreeBuffer(eid.cast());
    res
}

/// Microsoft Learn, `HrDecomposeMsgID`: decodes an ASCII message ID via
/// `HrEntryIDFromSz` and decomposes it via `HrDecomposeEID`.
pub(crate) unsafe extern "win64" fn HrDecomposeMsgID(
    session: LPVOID,
    sz_msg_id: LPSTR,
    pcb_store_eid: *mut ULONG,
    pp_store_eid: *mut *mut u8,
    pcb_msg_eid: *mut ULONG,
    pp_msg_eid: *mut *mut u8,
) -> HRESULT {
    if !values::out(pcb_store_eid)
        || !values::out(pp_store_eid)
        || !values::out(pcb_msg_eid)
        || !values::out(pp_msg_eid)
        || sz_msg_id.is_null()
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb_store_eid, 0);
    ptr::write_unaligned(pp_store_eid, ptr::null_mut());
    ptr::write_unaligned(pcb_msg_eid, 0);
    ptr::write_unaligned(pp_msg_eid, ptr::null_mut());
    let mut cb: ULONG = 0;
    let mut eid: *mut u8 = ptr::null_mut();
    let hr = HrEntryIDFromSz(sz_msg_id, &mut cb, &mut eid);
    if hr != S_OK {
        return hr;
    }
    let res = HrDecomposeEID(
        session,
        cb,
        eid,
        pcb_store_eid,
        pp_store_eid,
        pcb_msg_eid,
        pp_msg_eid,
    );
    MAPIFreeBuffer(eid.cast());
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_longest_share_with_boundary() {
        let map = |c| match c {
            b'R' => Some(br"\\machine\mail".to_vec()),
            b'S' => Some(br"\\machine\mail\out".to_vec()),
            _ => None,
        };
        assert_eq!(
            translate(br"\\MACHINE\mail\out\item".to_vec(), true, map).unwrap(),
            br"S:\item"
        );
        assert_eq!(
            translate(br"\\machine\mail\outbox".to_vec(), true, map).unwrap(),
            br"R:\outbox"
        );
        assert_eq!(
            translate(br"\\machine\mailer".to_vec(), true, map),
            Err(MAPI_E_NOT_FOUND)
        );
        assert_eq!(translate(br"R:\drafts".to_vec(), true, map), Err(S_FALSE));
        assert_eq!(
            translate(br"s:\draft".to_vec(), false, map).unwrap(),
            br"\\machine\mail\out\draft"
        );
    }

    #[test]
    fn storeless_binary_identifier_copy() {
        unsafe {
            let mut source = [2u8, 7, 0, 0, 1];
            let mut n = 77;
            let mut out = ptr::null_mut();
            assert_eq!(
                HrComposeEID(
                    ptr::null_mut(),
                    0,
                    ptr::null(),
                    0,
                    source.as_ptr(),
                    &mut n,
                    &mut out
                ),
                INVALID_ENTRYID
            );
            assert_eq!(n, 77);
            assert!(out.is_null());
            assert_eq!(
                HrComposeEID(
                    ptr::null_mut(),
                    0,
                    ptr::null(),
                    5,
                    source.as_ptr(),
                    &mut n,
                    &mut out
                ),
                S_OK
            );
            source[0] = 3;
            assert_ne!(source[0], ptr::read_unaligned(out));
            assert_eq!(n, 5);
            assert_eq!(ptr::read_unaligned(out.cast::<[u8; 5]>()), [2, 7, 0, 0, 1]);
            assert_eq!(MAPIFreeBuffer(out.cast()), 0);
        }
    }

    #[test]
    fn entry_id_hex_and_msgid_round_trip_and_errors() {
        unsafe {
            let bytes = [0x00u8, 0xAB, 0xCD, 0xEF, 0x42];
            let mut hex: LPSTR = ptr::null_mut();
            assert_eq!(HrSzFromEntryID(bytes.len() as u32, bytes.as_ptr(), &mut hex), S_OK);
            assert_eq!(strings::from_ansi(hex), "00ABCDEF42");

            let mut cb = 0u32;
            let mut decoded: *mut u8 = ptr::null_mut();
            assert_eq!(HrEntryIDFromSz(hex, &mut cb, &mut decoded), S_OK);
            assert_eq!(cb, 5);
            assert_eq!(ptr::read_unaligned(decoded.cast::<[u8; 5]>()), bytes);
            assert_eq!(MAPIFreeBuffer(decoded.cast()), 0);
            assert_eq!(MAPIFreeBuffer(hex.cast()), 0);

            // Invalid hex and odd length rejected with MAPI_E_INVALID_ENTRYID.
            let mut odd = *b"ABC\0";
            assert_eq!(HrEntryIDFromSz(odd.as_mut_ptr(), &mut cb, &mut decoded), INVALID_ENTRYID);
            let mut bad = *b"ZZZZ\0";
            assert_eq!(HrEntryIDFromSz(bad.as_mut_ptr(), &mut cb, &mut decoded), INVALID_ENTRYID);

            // HrComposeMsgID + HrDecomposeMsgID round-trip on storeless EID.
            let mut msg_id: LPSTR = ptr::null_mut();
            assert_eq!(
                HrComposeMsgID(
                    ptr::null_mut(),
                    0,
                    ptr::null(),
                    bytes.len() as u32,
                    bytes.as_ptr(),
                    &mut msg_id
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(msg_id), "00ABCDEF42");

            let mut store_cb = 99u32;
            let mut store_eid: *mut u8 = 1usize as *mut u8;
            let mut msg_cb = 0u32;
            let mut msg_eid: *mut u8 = ptr::null_mut();
            assert_eq!(
                HrDecomposeMsgID(
                    ptr::null_mut(),
                    msg_id,
                    &mut store_cb,
                    &mut store_eid,
                    &mut msg_cb,
                    &mut msg_eid
                ),
                S_OK
            );
            assert_eq!(store_cb, 0);
            assert!(store_eid.is_null());
            assert_eq!(msg_cb, 5);
            assert_eq!(ptr::read_unaligned(msg_eid.cast::<[u8; 5]>()), bytes);
            assert_eq!(MAPIFreeBuffer(msg_eid.cast()), 0);
            assert_eq!(MAPIFreeBuffer(msg_id.cast()), 0);
        }
    }
}
