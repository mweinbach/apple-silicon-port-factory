//! Basic MAPI ordinal 220. Retail x64 mapi32 RVA 0xc280 forwards seven
//! arguments, including a 32-bit UI parameter and two SAFEARRAY ** slots.
//! The downstream msoe.dll 10.0.14393.2273 provider at RVA 0x36fb0 reads
//! ECX for the session and RDX for UI. Retain the public shim's signature
//! and reject high session bits instead of truncating to another mailbox.
//! Only QueryIdentity EntryIDs address local mailboxes. Draft headers and
//! display labels are never authoritative for delivery.

use super::super::session::make_local_entry_id;
use super::*;
use mailbox::{Recipient, StoredSimpleMail};

const BCC: ULONG = 3;
const SENT: ULONG = 4;
const RECEIPT_REQUESTED: ULONG = 2;

fn text(bytes: Option<Vec<u8>>) -> Vec<u8> {
    let mut bytes = bytes.unwrap_or_default();
    if let Some(end) = bytes.iter().position(|&b| b == 0) {
        bytes.truncate(end);
    }
    bytes
}

unsafe fn capture(
    msg: *const VbMessage,
    recips: *mut *mut u8,
    files: *mut *mut u8,
) -> Result<StoredSimpleMail, ULONG> {
    if !span_readable(msg as usize, size_of::<VbMessage>()) {
        return Err(MAPI_E_INVALID_MESSAGE);
    }
    let vm = msg.read_unaligned();
    if vm.ul_reserved != 0 {
        return Err(MAPI_E_INVALID_MESSAGE);
    }
    if vm.n_file_count != 0 {
        return Err(MAPI_E_NOT_SUPPORTED);
    }
    if files.is_null() || !span_readable(files as usize, size_of::<usize>()) {
        return Err(MAPI_E_FAILURE);
    }
    let count = vm.n_recip_count as usize;
    if count == 0 {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    if count > MAX_RECIPIENTS {
        return Err(MAPI_E_TOO_MANY_RECIPIENTS);
    }
    let mut budget = ByteBudget::new(MAX_MESSAGE_BYTES);
    let subject = text(read_bstr_ansi(vm.subject, &mut budget)?);
    let note_text = text(read_bstr_ansi(vm.note_text, &mut budget)?);
    let mut msg_type = text(read_bstr_ansi(vm.message_type, &mut budget)?);
    if msg_type.is_empty() {
        msg_type = b"IPM.Note".to_vec();
    }
    let conversation_id = text(read_bstr_ansi(vm.conversation_id, &mut budget)?);
    let mut now = crate::types::SYSTEMTIME::default();
    crate::kernel32::time::GetSystemTime(&mut now);
    let date_received = format!(
        "{:04}/{:02}/{:02} {:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute
    )
    .into_bytes();

    let array = SafeArrayAccess::open(
        recips,
        count,
        size_of::<VbRecip>(),
        false,
        MAPI_E_INVALID_RECIPS,
    )?
    .ok_or(MAPI_E_INVALID_RECIPS)?;
    budget.reserve(count * size_of::<Recipient>())?;
    let mut recipients = Vec::with_capacity(count);
    for i in 0..count {
        let r = array.data.cast::<VbRecip>().add(i).read_unaligned();
        if r.ul_reserved != 0 || !(1..=BCC).contains(&r.ul_recip_class) {
            return Err(MAPI_E_INVALID_RECIPS);
        }
        if r.ul_eid_size == 0 {
            return Err(MAPI_E_UNKNOWN_RECIPIENT);
        }
        let encoded = read_bstr_wide_to_ansi(r.eid, &mut budget)
            .map_err(map_recip_bstr_err)?
            .ok_or(MAPI_E_INVALID_RECIPS)?;
        if encoded.len() * 2 != r.ul_eid_size as usize {
            return Err(MAPI_E_INVALID_RECIPS);
        }
        let entry_id = decode_ascii_to_eid(&encoded, &mut budget)?;
        let name = text(read_bstr_wide_to_ansi(r.name, &mut budget).map_err(map_recip_bstr_err)?);
        let address =
            text(read_bstr_wide_to_ansi(r.address, &mut budget).map_err(map_recip_bstr_err)?);
        recipients.push(Recipient {
            class: r.ul_recip_class,
            name,
            address,
            entry_id,
        });
    }
    Ok(StoredSimpleMail {
        id: Vec::new(),
        subject,
        note_text,
        msg_type,
        date_received,
        conversation_id,
        flags: mailbox::UNREAD | SENT | (vm.fl_flags & RECEIPT_REQUESTED),
        originator: None,
        recipients,
    })
}

fn deliver(
    st: &mut SimpleMapiState,
    sender: LHANDLE,
    mut mail: StoredSimpleMail,
) -> Result<(), ULONG> {
    if sender == 0 || sender > u32::MAX as usize || !st.sessions.contains_key(&sender) {
        return Err(MAPI_E_INVALID_SESSION);
    }
    mail.originator = Some(Recipient {
        class: 0,
        name: Vec::new(),
        address: Vec::new(),
        entry_id: make_local_entry_id(4, sender).to_vec(),
    });
    let mut targets = std::collections::BTreeSet::new();
    let mut addressed = Vec::new();
    for r in std::mem::take(&mut mail.recipients) {
        let Some(tag) = r.entry_id.get(24..28) else {
            return Err(MAPI_E_UNKNOWN_RECIPIENT);
        };
        let sid = u32::from_le_bytes(tag.try_into().unwrap()) as usize;
        if sid == 0 || r.entry_id != make_local_entry_id(4, sid) || !st.sessions.contains_key(&sid)
        {
            return Err(MAPI_E_UNKNOWN_RECIPIENT);
        }
        targets.insert(sid);
        addressed.push((sid, r));
    }
    // Account for every visible envelope before cloning any bodies. In
    // particular a 16 MiB message with 4096 recipients must not allocate 64 GiB.
    let mut budget = ByteBudget::new(MAX_STORE_BYTES);
    for existing in st.sessions.values().flatten() {
        budget.reserve(stored_mail_bytes(existing))?;
    }
    let base = stored_mail_bytes(&mail);
    let mut seq = st.next_msg_seq;
    let mut pending = Vec::new();
    for target in targets {
        seq = seq.checked_add(1).ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        let id = format!("MAPI-{seq:08X}").into_bytes();
        budget.reserve(base + id.len())?;
        for (sid, r) in &addressed {
            if r.class != BCC || *sid == target {
                budget.reserve(stored_recip_bytes(r))?;
            }
        }
        st.sessions
            .get_mut(&target)
            .unwrap()
            .try_reserve(1)
            .map_err(|_| MAPI_E_INSUFFICIENT_MEMORY)?;
        pending.push((target, id));
    }
    for (target, id) in pending {
        let recipients = addressed
            .iter()
            .filter(|(sid, r)| r.class != BCC || *sid == target)
            .map(|(_, r)| r.clone())
            .collect();
        st.sessions
            .get_mut(&target)
            .unwrap()
            .push(StoredSimpleMail {
                id,
                recipients,
                ..mail.clone()
            });
    }
    st.next_msg_seq = seq;
    Ok(())
}

pub(crate) unsafe extern "win64" fn BMAPISendMail(
    session: LHANDLE,
    _ui: ULONG,
    msg: *mut VbMessage,
    recips: *mut *mut u8,
    files: *mut *mut u8,
    flags: ULONG,
    reserved: ULONG,
) -> ULONG {
    if reserved != 0 {
        return MAPI_E_FAILURE;
    }
    if flags != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }
    if session > u32::MAX as usize {
        return MAPI_E_INVALID_SESSION;
    }
    let mail = match capture(msg, recips, files) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let mut state = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    deliver(&mut state, session, mail)
        .err()
        .unwrap_or(SUCCESS_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fanout_is_atomic_and_rejects_over_budget_or_stale_recipients() {
        let mut state = SimpleMapiState::default();
        for sid in 1..=8 {
            state.sessions.insert(sid, Vec::new());
        }
        let mut message = StoredSimpleMail {
            id: vec![],
            subject: vec![],
            note_text: vec![42; 10 * 1024 * 1024],
            msg_type: vec![],
            date_received: vec![],
            conversation_id: vec![],
            flags: mailbox::UNREAD,
            originator: None,
            recipients: (2..=8)
                .map(|sid| Recipient {
                    class: 1,
                    name: vec![],
                    address: vec![],
                    entry_id: make_local_entry_id(4, sid).to_vec(),
                })
                .collect(),
        };
        assert_eq!(
            deliver(&mut state, 1, message.clone()),
            Err(MAPI_E_INSUFFICIENT_MEMORY)
        );
        message.note_text.clear();
        state.sessions.remove(&8);
        assert_eq!(
            deliver(&mut state, 1, message.clone()),
            Err(MAPI_E_UNKNOWN_RECIPIENT)
        );
        assert_eq!(state.next_msg_seq, 0);
        assert!(state.sessions.values().all(Vec::is_empty));
        message.recipients.pop();
        deliver(&mut state, 1, message).unwrap();
        assert!(state.sessions[&1].is_empty());
        assert_eq!(
            state.sessions[&2][0].originator.as_ref().unwrap().entry_id,
            make_local_entry_id(4, 1)
        );
    }
}
