//! Simple MAPI and CMC use one process-local draft store and the linked MAPI
//! allocator. Copy byte strings exactly, including non-UTF-8 ANSI content.
//! Never treat an attachment path as permission to open a host file.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};

pub(super) const UNREAD: u32 = 1;
const UNREAD_ONLY: u32 = 0x20;
const ENVELOPE_ONLY: u32 = 0x40;
const PEEK: u32 = 0x80;
const BODY_AS_FILE: u32 = 0x200;
const MAPI_E_INVALID_RECIPS: u32 = 25;
const MAPI_E_TOO_MANY_RECIPIENTS: u32 = 10;
const MAX_FIELD: usize = 16 * 1024 * 1024;
const MAX_RECIPIENTS: usize = 4096;

#[derive(Clone, Debug)]
pub(super) struct Recipient {
    pub class: u32,
    pub name: Vec<u8>,
    pub address: Vec<u8>,
    pub entry_id: Vec<u8>,
}

#[derive(Clone)]
pub(super) struct StoredSimpleMail {
    pub id: Vec<u8>,
    pub subject: Vec<u8>,
    pub note_text: Vec<u8>,
    pub msg_type: Vec<u8>,
    pub date_received: Vec<u8>,
    pub conversation_id: Vec<u8>,
    pub flags: ULONG,
    pub originator: Option<Recipient>,
    pub recipients: Vec<Recipient>,
}

pub(super) fn readable<T>(p: *const T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), false).is_none()
}

pub(super) fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

pub(super) fn ansi(p: *const u8) -> Option<Vec<u8>> {
    if p.is_null() {
        Some(Vec::new())
    } else {
        read_terminated_bytes::<1>(p as usize, MAX_FIELD).ok()
    }
}

/// A result is either fully published to the caller as a single root or
/// discarded (including its contents) when any child allocation fails.
pub(super) struct Buffer(pub LPVOID);
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            MAPIFreeBuffer(self.0);
        }
    }
}

impl Buffer {
    pub unsafe fn new<T>(count: usize) -> Option<Self> {
        let len: u32 = count.checked_mul(size_of::<T>())?.try_into().ok()?;
        let mut p = ptr::null_mut();
        if MAPIAllocateBuffer(len, &mut p) != S_OK {
            return None;
        }
        ptr::write_bytes(p.cast::<u8>(), 0, len as usize);
        Some(Self(p))
    }
    pub unsafe fn more<T>(&self, count: usize) -> Option<*mut T> {
        let len: u32 = count.checked_mul(size_of::<T>())?.try_into().ok()?;
        let mut p = ptr::null_mut();
        if MAPIAllocateMore(len, self.0, &mut p) != S_OK {
            return None;
        }
        ptr::write_bytes(p.cast::<u8>(), 0, len as usize);
        Some(p.cast())
    }
    pub unsafe fn text(&self, bytes: &[u8]) -> Option<LPSTR> {
        let p = self.more::<u8>(bytes.len().checked_add(1)?)?;
        copy_bytes(bytes.as_ptr(), p, bytes.len());
        Some(p)
    }
    pub unsafe fn publish<T>(self, output: *mut *mut T) {
        ptr::write_unaligned(output, self.0.cast());
        std::mem::forget(self);
    }
    unsafe fn recips(&self, values: &[Recipient]) -> Option<*mut MapiRecipDesc> {
        if values.is_empty() {
            return Some(ptr::null_mut());
        }
        let p = self.more::<MapiRecipDesc>(values.len())?;
        for (index, value) in values.iter().enumerate() {
            let eid = if value.entry_id.is_empty() {
                ptr::null_mut()
            } else {
                let q = self.more::<u8>(value.entry_id.len())?;
                copy_bytes(value.entry_id.as_ptr(), q, value.entry_id.len());
                q.cast()
            };
            ptr::write_unaligned(
                p.add(index),
                MapiRecipDesc {
                    ulReserved: 0,
                    ulRecipClass: value.class,
                    lpszName: self.text(&value.name)?,
                    lpszAddress: self.text(&value.address)?,
                    ulEIDSize: value.entry_id.len() as u32,
                    _pad: 0,
                    lpEntryID: eid,
                },
            );
        }
        Some(p)
    }
}

impl Recipient {
    unsafe fn capture(p: *const MapiRecipDesc, originator: bool) -> Option<Self> {
        if !readable(p) {
            return None;
        }
        let r = ptr::read_unaligned(p);
        if r.ulReserved != 0
            || (if originator {
                r.ulRecipClass != 0
            } else {
                !(1..=3).contains(&r.ulRecipClass)
            })
        {
            return None;
        }
        let n = r.ulEIDSize as usize;
        let entry_id = if n == 0 {
            Vec::new()
        } else {
            if n > MAX_FIELD
                || r.lpEntryID.is_null()
                || inaccessible(r.lpEntryID as usize, n, false).is_some()
            {
                return None;
            }
            std::slice::from_raw_parts(r.lpEntryID.cast(), n).to_vec()
        };
        Some(Self {
            class: r.ulRecipClass,
            name: ansi(r.lpszName)?,
            address: ansi(r.lpszAddress)?,
            entry_id,
        })
    }
}

impl StoredSimpleMail {
    unsafe fn capture(p: *const MapiMessage, id: Vec<u8>) -> Result<Self, u32> {
        if !readable(p) {
            return Err(MAPI_E_INVALID_MESSAGE);
        }
        let m = ptr::read_unaligned(p);
        if m.ulReserved != 0 {
            return Err(MAPI_E_INVALID_MESSAGE);
        }
        if m.nFileCount != 0 {
            return Err(MAPI_E_NOT_SUPPORTED);
        }
        if m.nRecipCount as usize > MAX_RECIPIENTS {
            return Err(MAPI_E_TOO_MANY_RECIPIENTS);
        }
        let originator = if m.lpOriginator.is_null() {
            None
        } else {
            Some(Recipient::capture(m.lpOriginator, true).ok_or(MAPI_E_INVALID_RECIPS)?)
        };
        let mut recipients = Vec::new();
        for i in 0..m.nRecipCount as usize {
            let rec = Recipient::capture(m.lpRecips.wrapping_add(i), false)
                .ok_or(MAPI_E_INVALID_RECIPS)?;
            recipients.push(rec);
        }
        let field = |p| ansi(p).ok_or(MAPI_E_INVALID_MESSAGE);
        Ok(Self {
            id,
            subject: field(m.lpszSubject)?,
            note_text: field(m.lpszNoteText)?,
            msg_type: if m.lpszMessageType.is_null() {
                b"IPM.Note".to_vec()
            } else {
                field(m.lpszMessageType)?
            },
            date_received: field(m.lpszDateReceived)?,
            conversation_id: field(m.lpszConversationID)?,
            flags: m.flFlags,
            originator,
            recipients,
        })
    }
    unsafe fn simple(&self, envelope_only: bool) -> Option<Buffer> {
        let result = Buffer::new::<MapiMessage>(1)?;
        let origin = self.originator.as_slice();
        ptr::write_unaligned(
            result.0.cast::<MapiMessage>(),
            MapiMessage {
                ulReserved: 0,
                _pad0: 0,
                lpszSubject: result.text(&self.subject)?,
                lpszNoteText: if envelope_only {
                    ptr::null_mut()
                } else {
                    result.text(&self.note_text)?
                },
                lpszMessageType: result.text(&self.msg_type)?,
                lpszDateReceived: result.text(&self.date_received)?,
                lpszConversationID: result.text(&self.conversation_id)?,
                flFlags: self.flags,
                _pad1: 0,
                lpOriginator: result.recips(origin)?,
                nRecipCount: self.recipients.len() as u32,
                _pad2: 0,
                lpRecips: result.recips(&self.recipients)?,
                nFileCount: 0,
                _pad3: 0,
                lpFiles: ptr::null_mut(),
            },
        );
        Some(result)
    }
}

unsafe fn copy_id(p: LPSTR, bytes: &[u8]) -> bool {
    if p.is_null() || inaccessible(p as usize, bytes.len() + 1, true).is_some() {
        return false;
    }
    copy_bytes(bytes.as_ptr(), p, bytes.len());
    *p.add(bytes.len()) = 0;
    true
}

pub(super) unsafe fn save(session: LHANDLE, message: *mut MapiMessage, out: LPSTR) -> u32 {
    if out.is_null() {
        return MAPI_E_INVALID_MESSAGE;
    }
    let Ok(existing_id) = read_terminated_bytes::<1>(out as usize, 512) else {
        return MAPI_E_INVALID_MESSAGE;
    };
    let mut msg = match StoredSimpleMail::capture(message, existing_id) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let mut st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&session) {
        return MAPI_E_INVALID_SESSION;
    }
    if msg.id.is_empty() {
        st.next_msg_seq = st.next_msg_seq.wrapping_add(1);
        msg.id = format!("MAPI-{:08X}", st.next_msg_seq).into_bytes();
        if !copy_id(out, &msg.id) {
            return MAPI_E_INVALID_MESSAGE;
        }
        st.sessions.get_mut(&session).unwrap().push(msg);
    } else {
        let Some(slot) = st
            .sessions
            .get_mut(&session)
            .unwrap()
            .iter_mut()
            .find(|x| x.id == msg.id)
        else {
            return MAPI_E_INVALID_MESSAGE;
        };
        *slot = msg;
    }
    SUCCESS_SUCCESS
}

pub(super) unsafe fn find(
    session: LHANDLE,
    msg_type: LPSTR,
    seed_id: LPSTR,
    flags: u32,
    out: LPSTR,
) -> u32 {
    if out.is_null() {
        return MAPI_E_FAILURE;
    }
    let (Some(filter), Some(seed)) = (ansi(msg_type), ansi(seed_id)) else {
        return MAPI_E_INVALID_MESSAGE;
    };
    let st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(msgs) = st.sessions.get(&session) else {
        return MAPI_E_INVALID_SESSION;
    };
    let start = if seed.is_empty() {
        0
    } else {
        let Some(i) = msgs.iter().position(|m| m.id == seed) else {
            return MAPI_E_NO_MESSAGES;
        };
        i + 1
    };
    let Some(m) = msgs[start..].iter().find(|m| {
        (flags & UNREAD_ONLY == 0 || m.flags & UNREAD != 0)
            && (filter.is_empty() || m.msg_type.eq_ignore_ascii_case(&filter))
    }) else {
        return MAPI_E_NO_MESSAGES;
    };
    if copy_id(out, &m.id) {
        SUCCESS_SUCCESS
    } else {
        MAPI_E_FAILURE
    }
}

pub(super) unsafe fn read(
    session: LHANDLE,
    msg_id: LPSTR,
    flags: u32,
    out: *mut *mut MapiMessage,
) -> u32 {
    if !writable(out) {
        return MAPI_E_FAILURE;
    }
    write_null_out(out);
    if flags & BODY_AS_FILE != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }
    let Some(id) = ansi(msg_id) else {
        return MAPI_E_INVALID_MESSAGE;
    };
    let mut st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(msgs) = st.sessions.get_mut(&session) else {
        return MAPI_E_INVALID_SESSION;
    };
    let Some(msg) = msgs.iter_mut().find(|m| m.id == id) else {
        return MAPI_E_INVALID_MESSAGE;
    };
    let Some(result) = msg.simple(flags & ENVELOPE_ONLY != 0) else {
        return MAPI_E_INSUFFICIENT_MEMORY;
    };
    if flags & PEEK == 0 {
        msg.flags &= !UNREAD;
    }
    result.publish(out);
    SUCCESS_SUCCESS
}
