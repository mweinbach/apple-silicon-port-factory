//! Common Messaging Calls, ANSI Simple CMC subset (Win32 xcmc.h, ITU-T
//! X.446 §5.4 and §6). Sessions share the local Simple MAPI draft store.
//! No credential exchange, address-book UI or transport is available.

use super::mailbox::{ansi, readable, writable, Buffer, Recipient, StoredSimpleMail, UNREAD};
use super::*;
use crate::kernel32::memory::inaccessible;

const UNSUPPORTED_COUNTED_STRING: u32 = 6;
const NO_MEMORY: u32 = 9;
const INVALID_ENUM: u32 = 11;
const INVALID_FLAG: u32 = 12;
const INVALID_MEMORY: u32 = 13;
const INVALID_MESSAGE_PARAMETER: u32 = 14;
const INVALID_REFERENCE: u32 = 15;
const INVALID_PARAMETER: u32 = 16;
const INVALID_SESSION: u32 = 17;
const LOGON_FAILURE: u32 = 19;
const NOT_SUPPORTED: u32 = 21;
const RECIPIENT_NOT_FOUND: u32 = 23;
const SERVICE_UNAVAILABLE: u32 = 24;
const UNRECOGNIZED_TYPE: u32 = 29;
const UNSUPPORTED_ACTION: u32 = 30;
const UNSUPPORTED_CHARSET: u32 = 31;
const UNSUPPORTED_DATA_EXT: u32 = 32;
const UNSUPPORTED_FUNCTION_EXT: u32 = 34;
const UNSUPPORTED_VERSION: u32 = 35;

const LAST: u32 = 0x8000_0000;
const ERROR_UI_ALLOWED: u32 = 0x0100_0000;
const LOGON_UI_ALLOWED: u32 = 0x0200_0000;
const COUNTED_STRING: u32 = 0x0400_0000;
const VERSION: u16 = 100;
const CP1252: &[u8] = b"1 2 840 113556 3 2 1252";
const SENT: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
struct CmcRecipient {
    name: LPSTR,
    name_type: i32,
    address: LPSTR,
    role: i32,
    flags: u32,
    extensions: LPVOID,
}

#[repr(C)]
struct Summary {
    reference: *mut u32,
    message_type: LPSTR,
    subject: LPSTR,
    time_sent: [u8; 12],
    byte_length: u32,
    originator: *mut CmcRecipient,
    flags: u32,
    extensions: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Message {
    reference: *mut u32,
    message_type: LPSTR,
    subject: LPSTR,
    time_sent: [u8; 12],
    text_note: LPSTR,
    recipients: *mut CmcRecipient,
    attachments: LPVOID,
    flags: u32,
    extensions: LPVOID,
}

const _: () = assert!(
    size_of::<CmcRecipient>() == 40 && size_of::<Summary>() == 64 && size_of::<Message>() == 80
);

unsafe fn extensions(raw: LPVOID, error: u32) -> Result<(), u32> {
    if raw.is_null() {
        return Ok(());
    }
    // Each CMC_extension has two DWORDs, an eight-byte reference and flags.
    for i in 0..1024 {
        let p = raw.cast::<u8>().wrapping_add(i * 24 + 16).cast::<u32>();
        if !readable(p) {
            return Err(INVALID_PARAMETER);
        }
        let flags = ptr::read_unaligned(p);
        if flags & 0x10000 != 0 {
            return Err(error);
        }
        if flags & LAST != 0 {
            return Ok(());
        }
    }
    Err(INVALID_PARAMETER)
}

unsafe fn check(flags: u32, mask: u32, ext: LPVOID) -> Result<(), u32> {
    if flags & !(mask | ERROR_UI_ALLOWED) != 0 {
        return Err(INVALID_FLAG);
    }
    extensions(ext, UNSUPPORTED_FUNCTION_EXT)
}

fn valid(session: u32) -> bool {
    session != 0
        && simple_mapi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .contains_key(&(session as usize))
}

unsafe fn publish<T>(value: Buffer, out: *mut *mut T) {
    alloc_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmc_roots
        .insert(value.0 as usize);
    value.publish(out);
}

pub(crate) unsafe extern "win64" fn cmc_free(memory: LPVOID) -> u32 {
    if !alloc_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmc_roots
        .remove(&(memory as usize))
    {
        return INVALID_MEMORY;
    }
    MAPIFreeBuffer(memory)
}

pub(crate) unsafe extern "win64" fn cmc_logon(
    service: LPCSTR,
    user: LPCSTR,
    password: LPCSTR,
    charset: LPCSTR,
    _ui: u32,
    version: u16,
    flags: u32,
    result: *mut u32,
    ext: LPVOID,
) -> u32 {
    if !writable(result) {
        return INVALID_PARAMETER;
    }
    if version != VERSION {
        return UNSUPPORTED_VERSION;
    }
    if let Err(e) = check(flags, LOGON_UI_ALLOWED | COUNTED_STRING, ext) {
        return e;
    }
    if flags & COUNTED_STRING != 0 {
        return UNSUPPORTED_COUNTED_STRING;
    }
    if !charset.is_null() && ansi(charset).as_deref() != Some(CP1252) {
        return UNSUPPORTED_CHARSET;
    }
    if !service.is_null() && !ansi(service).is_some_and(|v| v.is_empty()) {
        return SERVICE_UNAVAILABLE;
    }
    // A local anonymous mailbox has no identity or authentication.
    if !password.is_null() || (!user.is_null() && !ansi(user).is_some_and(|v| v.is_empty())) {
        return LOGON_FAILURE;
    }
    let mut id = 0;
    if MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut id) != 0 {
        return LOGON_FAILURE;
    }
    let Ok(id32) = u32::try_from(id) else {
        MAPILogoff(id, 0, 0, 0);
        return NO_MEMORY;
    };
    ptr::write_unaligned(result, id32);
    0
}

pub(crate) unsafe extern "win64" fn cmc_logoff(
    session: u32,
    _ui: u32,
    flags: u32,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 1, ext) {
        return e;
    }
    let mut st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.sessions.remove(&(session as usize)).is_none() {
        return INVALID_SESSION;
    }
    0
}

pub(crate) unsafe extern "win64" fn cmc_query_configuration(
    session: u32,
    item: i32,
    output: LPVOID,
    ext: LPVOID,
) -> u32 {
    if session != 0 && !valid(session) {
        return INVALID_SESSION;
    }
    if let Err(e) = check(0, 0, ext) {
        return e;
    }
    match item {
        1 | 3 | 4 => {
            let out = output.cast::<LPVOID>();
            if !writable(out) {
                return INVALID_PARAMETER;
            }
            if item == 1 {
                let Some(array) = Buffer::new::<LPSTR>(2) else {
                    return NO_MEMORY;
                };
                let Some(name) = array.text(CP1252) else {
                    return NO_MEMORY;
                };
                ptr::write_unaligned(array.0.cast::<LPSTR>(), name);
                publish(array, out);
            } else {
                // No named service or user profile.
                write_null_out(out);
            }
        }
        2 | 5..=7 => {
            let out = output.cast::<i32>();
            if !writable(out) {
                return INVALID_PARAMETER;
            }
            // CMC_LINE_TERM_CRLF, CMC_REQUIRED_NO.
            ptr::write_unaligned(out, 0);
        }
        8..=12 => {
            let out = output.cast::<u16>();
            if !writable(out) {
                return INVALID_PARAMETER;
            }
            ptr::write_unaligned(
                out,
                match item {
                    9 => 1,
                    11 | 12 => VERSION,
                    _ => 0,
                },
            );
        }
        _ => return INVALID_ENUM,
    }
    0
}

// CMC_message_reference is always a counted string even in a NUL-terminated
// session. A reference obtained via cmc_list remains valid after copying.
unsafe fn reference(p: *const u32) -> Result<Option<Vec<u8>>, u32> {
    if p.is_null() {
        return Ok(None);
    }
    if !readable(p) {
        return Err(INVALID_REFERENCE);
    }
    let n = ptr::read_unaligned(p) as usize;
    if n == 0 || n > 512 || inaccessible(p as usize, n + 4, false).is_some() {
        return Err(INVALID_REFERENCE);
    }
    Ok(Some(
        std::slice::from_raw_parts(p.cast::<u8>().add(4), n).to_vec(),
    ))
}

unsafe fn make_reference(buf: &Buffer, id: &[u8]) -> Option<*mut u32> {
    let p = buf.more::<u8>(id.len().checked_add(4)?)?;
    ptr::write_unaligned(p.cast::<u32>(), id.len() as u32);
    copy_bytes(id.as_ptr(), p.add(4), id.len());
    Some(p.cast())
}

pub(crate) unsafe extern "win64" fn cmc_act_on(
    session: u32,
    reference_in: *const u32,
    operation: i32,
    flags: u32,
    _ui: u32,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 0, ext) {
        return e;
    }
    if operation != 1 {
        return if operation == 0 {
            UNSUPPORTED_ACTION
        } else {
            INVALID_ENUM
        };
    }
    let Ok(Some(id)) = reference(reference_in) else {
        return INVALID_REFERENCE;
    };
    let mut st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(items) = st.sessions.get_mut(&(session as usize)) else {
        return INVALID_SESSION;
    };
    let Some(i) = items.iter().position(|m| m.id == id) else {
        return INVALID_REFERENCE;
    };
    items.remove(i);
    0
}

fn sent_time(date: &[u8]) -> [u8; 12] {
    // MapiMessage.lpszDateReceived uses YYYY/MM/DD HH:MM. Absent dates
    // have no time zone or DST data, in particular for unsent drafts.
    let mut time = [0; 12];
    time[6] = 0xff;
    time[8..10].copy_from_slice(&i16::MIN.to_le_bytes());
    if date.len() < 16 || date[4] != b'/' || date[7] != b'/' || date[10] != b' ' || date[13] != b':'
    {
        return time;
    }
    let number = |i, n| {
        std::str::from_utf8(&date[i..i + n])
            .ok()?
            .parse::<u16>()
            .ok()
    };
    if let (
        Some(year @ 1900..=2027),
        Some(month @ 1..=12),
        Some(day @ 1..=31),
        Some(hour @ 0..=23),
        Some(minute @ 0..=59),
    ) = (
        number(0, 4),
        number(5, 2),
        number(8, 2),
        number(11, 2),
        number(14, 2),
    ) {
        time[1] = minute as u8;
        time[2] = hour as u8;
        time[3] = day as u8;
        time[4] = (month - 1) as u8;
        time[5] = (year - 1900) as u8;
    }
    time
}

unsafe fn put_recipient(
    buf: &Buffer,
    p: *mut CmcRecipient,
    r: &Recipient,
    flags: u32,
) -> Option<()> {
    ptr::write_unaligned(
        p,
        CmcRecipient {
            name: buf.text(&r.name)?,
            name_type: 1,
            address: buf.text(&r.address)?,
            role: if r.class == 0 { 3 } else { r.class as i32 - 1 },
            flags,
            extensions: ptr::null_mut(),
        },
    );
    Some(())
}

unsafe fn summaries(items: &[&StoredSimpleMail], refs_only: bool) -> Option<Buffer> {
    let buf = Buffer::new::<Summary>(items.len())?;
    for (i, m) in items.iter().enumerate() {
        let p = buf.0.cast::<Summary>().add(i);
        let mut s: Summary = std::mem::zeroed();
        s.reference = make_reference(&buf, &m.id)?;
        if !refs_only {
            s.message_type = buf.text(&m.msg_type)?;
            s.subject = buf.text(&m.subject)?;
            s.time_sent = sent_time(&m.date_received);
            s.byte_length = m.note_text.len() as u32;
            if let Some(r) = &m.originator {
                s.originator = buf.more::<CmcRecipient>(1)?;
                put_recipient(&buf, s.originator, r, LAST)?;
            }
            if m.flags & UNREAD == 0 {
                s.flags |= 1;
            }
            if m.flags & SENT == 0 {
                s.flags |= 2;
            }
        }
        if i + 1 == items.len() {
            s.flags |= LAST;
        }
        ptr::write_unaligned(p, s);
    }
    Some(buf)
}

pub(crate) unsafe extern "win64" fn cmc_list(
    session: u32,
    kind: LPCSTR,
    flags: u32,
    seed: *const u32,
    count: *mut u32,
    _ui: u32,
    out: *mut LPVOID,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 7, ext) {
        return e;
    }
    let count_only = flags & 4 != 0;
    if !writable(count) || (!count_only && !writable(out)) {
        return INVALID_PARAMETER;
    }
    let max = ptr::read_unaligned(count);
    let Some(filter) = ansi(kind) else {
        return INVALID_PARAMETER;
    };
    let id = match reference(seed) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(mail) = st.sessions.get(&(session as usize)) else {
        return INVALID_SESSION;
    };
    if !filter.is_empty()
        && !filter.eq_ignore_ascii_case(b"IPM.Note")
        && !mail
            .iter()
            .any(|m| m.msg_type.eq_ignore_ascii_case(&filter))
    {
        return UNRECOGNIZED_TYPE;
    }
    let start = if let Some(id) = id {
        let Some(i) = mail.iter().position(|m| m.id == id) else {
            return INVALID_REFERENCE;
        };
        i + 1
    } else {
        0
    };
    let found = mail[start..]
        .iter()
        .filter(|m| {
            (flags & 1 == 0 || m.flags & UNREAD != 0)
                && (filter.is_empty() || m.msg_type.eq_ignore_ascii_case(&filter))
        })
        .take(if max == 0 {
            u32::MAX as usize
        } else {
            max as usize
        });
    let n = if count_only {
        found.count()
    } else {
        let items: Vec<_> = found.collect();
        if items.is_empty() {
            write_null_out(out);
        } else {
            let Some(buf) = summaries(&items, flags & 2 != 0) else {
                return NO_MEMORY;
            };
            publish(buf, out);
        }
        items.len()
    };
    ptr::write_unaligned(count, n as u32);
    0
}

unsafe fn make_message(m: &StoredSimpleMail) -> Option<Buffer> {
    let result = Buffer::new::<Message>(1)?;
    let n = m.originator.is_some() as usize + m.recipients.len();
    let recips = if n == 0 {
        ptr::null_mut()
    } else {
        result.more::<CmcRecipient>(n)?
    };
    for (i, r) in m.originator.iter().chain(&m.recipients).enumerate() {
        put_recipient(&result, recips.add(i), r, if i + 1 == n { LAST } else { 0 })?;
    }
    let mut flags = LAST;
    if m.flags & UNREAD == 0 {
        flags |= 1;
    }
    if m.flags & SENT == 0 {
        flags |= 4;
    }
    ptr::write_unaligned(
        result.0.cast::<Message>(),
        Message {
            reference: make_reference(&result, &m.id)?,
            message_type: result.text(&m.msg_type)?,
            subject: result.text(&m.subject)?,
            time_sent: sent_time(&m.date_received),
            text_note: result.text(&m.note_text)?,
            recipients: recips,
            attachments: ptr::null_mut(),
            flags,
            extensions: ptr::null_mut(),
        },
    );
    Some(result)
}

pub(crate) unsafe extern "win64" fn cmc_read(
    session: u32,
    reference_in: *const u32,
    flags: u32,
    out: *mut LPVOID,
    _ui: u32,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 7, ext) {
        return e;
    }
    if !writable(out) {
        return INVALID_PARAMETER;
    }
    if !reference_in.is_null() && flags & 4 != 0 {
        return INVALID_FLAG;
    }
    let id = match reference(reference_in) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(mail) = st.sessions.get_mut(&(session as usize)) else {
        return INVALID_SESSION;
    };
    let Some(m) = mail.iter_mut().find(|m| {
        id.as_ref().is_none_or(|v| m.id == *v) && (flags & 4 == 0 || m.flags & UNREAD != 0)
    }) else {
        return INVALID_REFERENCE;
    };
    let Some(buf) = make_message(m) else {
        return NO_MEMORY;
    };
    if flags & 1 == 0 {
        m.flags &= !UNREAD;
    }
    publish(buf, out);
    0
}

fn smtp(raw: &[u8]) -> Option<Vec<u8>> {
    let address = if raw
        .get(..5)
        .is_some_and(|v| v.eq_ignore_ascii_case(b"SMTP:"))
    {
        &raw[5..]
    } else {
        raw
    };
    let mut halves = address.split(|b| *b == b'@');
    if halves.next()?.is_empty()
        || halves.next()?.is_empty()
        || halves.next().is_some()
        || address.iter().any(u8::is_ascii_whitespace)
    {
        return None;
    }
    Some([b"SMTP:", address].concat())
}

pub(crate) unsafe extern "win64" fn cmc_look_up(
    session: u32,
    input: LPVOID,
    flags: u32,
    _ui: u32,
    count: *mut u32,
    out: *mut LPVOID,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 0x1f | COUNTED_STRING, ext) {
        return e;
    }
    if !valid(session) {
        return INVALID_SESSION;
    }
    if flags & (4 | 8 | 16) != 0 {
        return NOT_SUPPORTED;
    }
    if flags & 2 != 0 {
        return RECIPIENT_NOT_FOUND;
    }
    let p = input.cast::<CmcRecipient>();
    if !writable(count) || !writable(out) || !readable(p) {
        return INVALID_PARAMETER;
    }
    let r = ptr::read_unaligned(p);
    if !(0..=2).contains(&r.name_type) || !(0..=4).contains(&r.role) {
        return INVALID_ENUM;
    }
    if let Err(e) = extensions(r.extensions, UNSUPPORTED_DATA_EXT) {
        return e;
    }
    let (Some(name), Some(address)) = (ansi(r.name), ansi(r.address)) else {
        return INVALID_PARAMETER;
    };
    let key = if name.is_empty() { &address } else { &name };
    if r.name_type == 2 || key.is_empty() {
        return RECIPIENT_NOT_FOUND;
    }
    let limit = ptr::read_unaligned(count) as usize;
    let mut found = Vec::<Recipient>::new();
    let mut truncated = false;
    let matches = |s: &[u8]| {
        if flags & 1 != 0 {
            s.get(..key.len())
                .is_some_and(|v| v.eq_ignore_ascii_case(key))
        } else {
            s.eq_ignore_ascii_case(key)
        }
    };
    {
        let st = simple_mapi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(items) = st.sessions.get(&(session as usize)) else {
            return INVALID_SESSION;
        };
        let mut unique = std::collections::HashSet::new();
        for rec in items
            .iter()
            .flat_map(|m| m.originator.iter().chain(&m.recipients))
        {
            if rec.address.is_empty()
                || (!matches(&rec.name) && !matches(&rec.address))
                || !unique.insert(rec.address.to_ascii_lowercase())
            {
                continue;
            }
            if limit != 0 && found.len() == limit {
                truncated = true;
                break;
            }
            found.push(rec.clone());
        }
    }
    if found.is_empty() {
        let Some(address) = smtp(if address.is_empty() { key } else { &address }) else {
            return RECIPIENT_NOT_FOUND;
        };
        found.push(Recipient {
            class: 1,
            name: key.clone(),
            address,
            entry_id: Vec::new(),
        });
    }
    let Some(buf) = Buffer::new::<CmcRecipient>(found.len()) else {
        return NO_MEMORY;
    };
    for (i, item) in found.iter().enumerate() {
        let p = buf.0.cast::<CmcRecipient>().add(i);
        let flags = if i + 1 == found.len() {
            LAST | if truncated { 2 } else { 0 }
        } else {
            0
        };
        if put_recipient(&buf, p, item, flags).is_none() {
            return NO_MEMORY;
        }
        ptr::write_unaligned(ptr::addr_of_mut!((*p).role), r.role);
    }
    publish(buf, out);
    ptr::write_unaligned(count, found.len() as u32);
    0
}

pub(crate) unsafe extern "win64" fn cmc_send(
    session: u32,
    message: LPVOID,
    flags: u32,
    _ui: u32,
    ext: LPVOID,
) -> u32 {
    if let Err(e) = check(flags, 1 | LOGON_UI_ALLOWED | COUNTED_STRING, ext) {
        return e;
    }
    if !valid(session) {
        return INVALID_SESSION;
    }
    if flags & 1 != 0 {
        return NOT_SUPPORTED;
    }
    let p = message.cast::<Message>();
    if !readable(p) {
        return INVALID_MESSAGE_PARAMETER;
    }
    let m = ptr::read_unaligned(p);
    if let Err(e) = extensions(m.extensions, UNSUPPORTED_DATA_EXT) {
        return e;
    }
    if m.recipients.is_null() || (m.flags & 2 != 0 && m.attachments.is_null()) {
        return INVALID_MESSAGE_PARAMETER;
    }
    let mut has_destination = false;
    for i in 0..4096 {
        let p = m.recipients.wrapping_add(i);
        if !readable(p) {
            return INVALID_MESSAGE_PARAMETER;
        }
        let recipient = ptr::read_unaligned(p);
        if let Err(e) = extensions(recipient.extensions, UNSUPPORTED_DATA_EXT) {
            return e;
        }
        if !(0..=4).contains(&recipient.role) {
            return INVALID_ENUM;
        }
        if recipient.role <= 2 && recipient.flags & 1 == 0 {
            let (Some(name), Some(address)) = (ansi(recipient.name), ansi(recipient.address))
            else {
                return INVALID_MESSAGE_PARAMETER;
            };
            if name.is_empty() && address.is_empty() {
                return RECIPIENT_NOT_FOUND;
            }
            has_destination = true;
        }
        if recipient.flags & LAST != 0 {
            return if has_destination {
                SERVICE_UNAVAILABLE
            } else {
                INVALID_MESSAGE_PARAMETER
            };
        }
    }
    27 // CMC_E_TOO_MANY_RECIPIENTS
}

pub(crate) unsafe extern "win64" fn cmc_send_documents(
    addresses: LPCSTR,
    _subject: LPCSTR,
    _note: LPCSTR,
    flags: u32,
    paths: LPCSTR,
    names: LPCSTR,
    delimiter: LPCSTR,
    _ui: u32,
) -> u32 {
    if flags & !(COUNTED_STRING | 2) != 0 {
        return INVALID_FLAG;
    }
    if flags & COUNTED_STRING != 0 {
        return UNSUPPORTED_COUNTED_STRING;
    }
    if !readable(delimiter) || *delimiter == 0 {
        return INVALID_PARAMETER;
    }
    let separator = *delimiter;
    let (Some(paths), Some(names), Some(recipients)) = (ansi(paths), ansi(names), ansi(addresses))
    else {
        return INVALID_PARAMETER;
    };
    let count = |bytes: &[u8]| {
        if bytes.is_empty() {
            0
        } else {
            bytes.split(|b| *b == separator).count()
        }
    };
    if (!names.is_empty() && count(&names) != count(&paths)) || (flags & 2 != 0 && paths.is_empty())
    {
        return INVALID_PARAMETER;
    }
    if addresses.is_null() {
        return NOT_SUPPORTED;
    }
    if recipients.split(|b| *b == separator).any(<[u8]>::is_empty) {
        return RECIPIENT_NOT_FOUND;
    }
    SERVICE_UNAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_reports_widths_charset_and_ownership() {
        unsafe {
            let none = ptr::null_mut();
            let mut raw = [0xa5u8; 5];
            let out = raw.as_mut_ptr().add(1).cast();
            assert_eq!(cmc_query_configuration(0, 12, out, none), 0);
            assert_eq!(raw, [0xa5, 100, 0, 0xa5, 0xa5]);
            assert_eq!(cmc_query_configuration(0, 77, out, none), INVALID_ENUM);
            assert_eq!(raw, [0xa5, 100, 0, 0xa5, 0xa5]);
            let mut oid: *mut LPSTR = ptr::null_mut();
            assert_eq!(
                cmc_query_configuration(0, 1, ptr::addr_of_mut!(oid).cast(), none),
                0
            );
            assert_eq!(ansi(ptr::read_unaligned::<LPSTR>(oid)).unwrap(), CP1252);
            assert!(ptr::read_unaligned(oid.add(1)).is_null());
            assert_eq!(cmc_free(ptr::read_unaligned(oid).cast()), INVALID_MEMORY);
            assert_eq!(cmc_free(oid.cast()), 0);
            assert_eq!(cmc_free(oid.cast()), INVALID_MEMORY);
        }
    }

    #[test]
    fn shared_read_state_recipient_roundtrip_and_delete() {
        unsafe {
            let none = ptr::null_mut();
            let s = ptr::null();
            let mut session = 0xa5a5a5a5;
            assert_eq!(
                cmc_logon(s, s, s, s, 0, 101, 0, &mut session, none),
                UNSUPPORTED_VERSION
            );
            assert_eq!(session, 0xa5a5a5a5);
            assert_eq!(cmc_logon(s, s, s, s, 0, 100, 0, &mut session, none), 0);
            let mut entry_id = [3u8, 0, 1, 5];
            let mut rec: MapiRecipDesc = std::mem::zeroed();
            rec.ulRecipClass = 2;
            rec.lpszName = b"\xe9mily\0".as_ptr().cast_mut();
            rec.lpszAddress = b"SMTP:local@example.invalid\0".as_ptr().cast_mut();
            rec.ulEIDSize = entry_id.len() as u32;
            rec.lpEntryID = entry_id.as_mut_ptr().cast();
            let mut draft: MapiMessage = std::mem::zeroed();
            draft.flFlags = UNREAD;
            draft.lpszNoteText = b"opaque\xff\0".as_ptr().cast_mut();
            draft.lpszDateReceived = b"2024/04/10 17:42\0".as_ptr().cast_mut();
            draft.nRecipCount = 1;
            let mut id = [0u8; 64];
            assert_eq!(
                MAPISaveMail(session as usize, 0, &mut draft, 0, 0, id.as_mut_ptr()),
                25
            );
            assert_eq!(id, [0; 64]);
            draft.lpRecips = &mut rec;
            assert_eq!(
                MAPISaveMail(session as usize, 0, &mut draft, 0, 0, id.as_mut_ptr()),
                0
            );
            entry_id.fill(0);
            let mut read = ptr::null_mut();
            assert_eq!(
                MAPIReadMail(session as usize, 0, id.as_mut_ptr(), 0x80, 0, &mut read),
                0
            );
            let recip = ptr::read_unaligned(ptr::read_unaligned(read).lpRecips);
            assert_eq!(
                ptr::read_unaligned(recip.lpEntryID.cast::<[u8; 4]>()),
                [3, 0, 1, 5]
            );
            assert_eq!(ansi(recip.lpszName).unwrap(), b"\xe9mily");
            assert_eq!(cmc_free(read.cast()), INVALID_MEMORY);
            MAPIFreeBuffer(read.cast());

            let mut count = 0;
            let mut list = none;
            assert_eq!(
                cmc_list(session, s, 1, ptr::null(), &mut count, 0, &mut list, none),
                0
            );
            assert_eq!(count, 1);
            let header = ptr::read_unaligned(list.cast::<Summary>());
            assert_eq!(header.flags, LAST | 2);
            assert_eq!(header.time_sent[..6], [0, 42, 17, 10, 3, 124]);
            assert_eq!(
                reference(header.reference).unwrap().unwrap(),
                ansi(id.as_ptr()).unwrap()
            );
            let mut body = none;
            assert_eq!(
                cmc_read(session, header.reference, 0, &mut body, 0, none),
                0
            );
            let message = ptr::read_unaligned(body.cast::<Message>());
            assert_eq!(ansi(message.text_note).unwrap(), b"opaque\xff");
            assert_eq!(ptr::read_unaligned(message.recipients).role, 1);
            assert_eq!(cmc_free(body), 0);
            assert_eq!(
                cmc_list(
                    session,
                    s,
                    5,
                    ptr::null(),
                    &mut count,
                    0,
                    ptr::null_mut(),
                    none
                ),
                0
            );
            assert_eq!(count, 0);
            let mut found = none;
            let mut search: CmcRecipient = std::mem::zeroed();
            search.name = b"\xe9\0".as_ptr().cast_mut();
            assert_eq!(
                cmc_look_up(
                    session,
                    ptr::addr_of_mut!(search).cast(),
                    1,
                    0,
                    &mut count,
                    &mut found,
                    none
                ),
                0
            );
            assert_eq!(count, 1);
            assert_eq!(
                ansi(ptr::read_unaligned(found.cast::<CmcRecipient>()).address),
                ansi(rec.lpszAddress)
            );
            assert_eq!(cmc_free(found), 0);
            assert_eq!(cmc_act_on(session, header.reference, 1, 0, 0, none), 0);
            assert_eq!(
                cmc_act_on(session, header.reference, 1, 0, 0, none),
                INVALID_REFERENCE
            );
            assert_eq!(cmc_free(list), 0);
            assert_eq!(cmc_logoff(session, 0, 0, none), 0);
            assert_eq!(cmc_logoff(session, 0, 0, none), INVALID_SESSION);
        }
    }
}
