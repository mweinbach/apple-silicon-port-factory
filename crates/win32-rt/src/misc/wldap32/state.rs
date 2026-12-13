//! WinLDAP context and message ownership. ABI and creation rules follow Wine
//! 12.0-rc2 include/winldap.h and dlls/wldap32/{init,misc,bind}.c.
//! Copyright 2005 Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//!
//! Public Win64 structures live in guest allocations. Never cast a guest
//! address to a Rust session, message, socket or Vec, even for trusted APIs.
//! A read holds the owner's Arc across the entire copy or cursor operation.

use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};

pub(super) fn fresh_handle() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Opaque BER and page cursors never alias an underlying host pointer.
    static NEXT: AtomicUsize = AtomicUsize::new(0x10001);
    NEXT.fetch_add(8, Ordering::Relaxed)
}

// Session and message headers, and the strings borrowed from them, must
// only be released by their actual owners. They are guest-visible but not
// transferable to ldap_memfree or a value/control vector destructor.
static INTERNAL: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

#[derive(Default)]
pub(super) struct GuestBlock(usize);

impl GuestBlock {
    fn new(size: usize) -> Result<Self, u32> {
        Self::claim(unsafe { crate::heap::alloc(size, true) })
    }

    fn claim(p: *mut c_void) -> Result<Self, u32> {
        if p.is_null() {
            return Err(LDAP_NO_MEMORY);
        }
        let claimed = INTERNAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(p as usize);
        if !claimed {
            return Err(LDAP_PARAM_ERROR);
        }
        Ok(Self(p as usize))
    }

    // A nested value can alias its own array or the containing control.
    // Keep the parent registered until every child release has completed.
    pub(super) unsafe fn take_caller<T>(p: *mut T) -> Option<(Self, usize)> {
        if p.is_null() {
            return None;
        }
        // Serialize the heap probe and claim with all LDAP releases. A
        // completed destructor must not leave another caller holding a
        // size checked before the underlying allocation was released.
        let mut internal = INTERNAL.lock().unwrap_or_else(|e| e.into_inner());
        let addr = p as usize;
        if internal.contains(&addr) {
            return None;
        }
        let size = crate::heap::size(p.cast())?;
        if size < std::mem::size_of::<T>() {
            return None;
        }
        internal.insert(addr);
        Some((Self(addr), size))
    }
}

impl Drop for GuestBlock {
    fn drop(&mut self) {
        if self.0 != 0 {
            let mut internal = INTERNAL.lock().unwrap_or_else(|e| e.into_inner());
            internal.remove(&self.0);
            unsafe {
                crate::heap::free(self.0 as *mut c_void);
            }
        }
    }
}

// Session strings have a borrowed ANSI view in the Win64 header. As
// documented for LDAP_OPT_HOST_NAME, keep at most one wide copy on demand.
// Replacing the value or unbinding the session retires both forms.
#[derive(Default)]
struct SessionText {
    ansi: GuestBlock,
    wide: GuestBlock,
}

impl SessionText {
    fn new(value: Option<&str>) -> Result<Self, u32> {
        let mut text = Self::default();
        text.get::<u8>(value)?;
        Ok(text)
    }

    fn get<T>(&mut self, value: Option<&str>) -> Result<*mut T, u32> {
        let Some(value) = value else {
            return Ok(ptr::null_mut());
        };
        let block = match std::mem::size_of::<T>() {
            1 => &mut self.ansi,
            2 => &mut self.wide,
            _ => return Err(LDAP_PARAM_ERROR),
        };
        if block.0 == 0 {
            *block = GuestBlock::claim(unsafe { alloc_text::<T>(value) }.cast())?;
        }
        Ok(block.0 as *mut T)
    }
}

// winldap.h contains a private socket block followed by the public options.
// Preserve reserved bytes on each refresh. Rust owns a separate authoritative
// copy, so modifying a mirrored pointer or scalar cannot redirect a release.
#[repr(C)]
struct SessionHeader {
    socket: [u8; 88],
    host: usize,
    version: u32,
    lber_options: u8,
    deref: u32,
    time_limit: u32,
    size_limit: u32,
    error: u32,
    matched: usize,
    diagnostic: usize,
    id: u32,
    reserved: [u8; 25],
    cldap_retries: u32,
    cldap_timeout: u32,
    referral_hops: u32,
    options: u32,
}

const _: () = {
    assert!(std::mem::offset_of!(SessionHeader, host) == 88);
    assert!(std::mem::offset_of!(SessionHeader, error) == 116);
    assert!(std::mem::offset_of!(SessionHeader, id) == 136);
    assert!(std::mem::offset_of!(SessionHeader, referral_hops) == 176);
    assert!(std::mem::size_of::<SessionHeader>() == 184);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transport {
    Tcp,
    Secure,
    Connectionless,
}

impl Transport {
    fn scheme(self) -> &'static str {
        match self {
            Self::Tcp => "ldap",
            Self::Secure => "ldaps",
            Self::Connectionless => "cldap",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        let (scheme, _) = name.trim().split_once("://")?;
        [Self::Tcp, Self::Secure, Self::Connectionless]
            .into_iter()
            .find(|kind| kind.scheme().eq_ignore_ascii_case(scheme))
    }

    pub(super) fn endpoint(self, raw: &str, port: u16) -> Result<(String, u16), u32> {
        let name = raw.trim();
        if name.contains(char::is_whitespace) {
            // One endpoint per session. Never silently skip a second host.
            return Err(LDAP_NOT_SUPPORTED);
        }
        let host = if let Some((scheme, host)) = name.split_once("://") {
            if !self.scheme().eq_ignore_ascii_case(scheme) {
                return Err(LDAP_NOT_SUPPORTED);
            }
            host.trim_end_matches('/')
        } else {
            name
        };
        if host.is_empty()
            || host.contains(['/', '?', '#', '@'])
            || host.chars().any(char::is_control)
        {
            return Err(LDAP_PARAM_ERROR);
        }
        if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            ip.parse::<std::net::Ipv6Addr>()
                .map_err(|_| LDAP_PARAM_ERROR)?;
            return Ok((ip.to_owned(), port));
        }
        if host.contains(['[', ']']) {
            let address = host
                .parse::<std::net::SocketAddrV6>()
                .map_err(|_| LDAP_PARAM_ERROR)?;
            if address.port() == 0 {
                return Err(LDAP_PARAM_ERROR);
            }
            return Ok((address.ip().to_string(), address.port()));
        }
        if host.parse::<std::net::Ipv6Addr>().is_ok() {
            return Ok((host.to_owned(), port));
        }
        if let Some((name, digits)) = host.split_once(':') {
            let value = digits.parse::<u16>().map_err(|_| LDAP_PARAM_ERROR)?;
            if name.is_empty() || value == 0 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(LDAP_PARAM_ERROR);
            }
            Ok((name.to_owned(), value))
        } else {
            Ok((host.to_owned(), port))
        }
    }
}

pub(super) struct LdapSession {
    header: Arc<GuestBlock>,
    guest_host: SessionText,
    guest_matched: SessionText,
    guest_diagnostic: SessionText,
    pub(super) raw_host: Option<String>,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) transport: Transport,
    pub(super) protocol_version: u32,
    pub(super) size_limit: u32,
    pub(super) time_limit: u32,
    pub(super) deref_aliases: u32,
    pub(super) referral_hops: u32,
    pub(super) io_timeout: Duration,
    pub(super) send_timeout: u32,
    pub(super) tcp_keepalive: bool,
    pub(super) diagnostic: String,
    pub(super) matched: String,
    pub(super) server_controls: Vec<Control>,
    pub(super) error: u32,
    pub(super) next_msg_id: u32,
    pub(super) stream: Option<LdapStream>,
    pub(super) tls_required: bool,
    pub(super) pending: HashMap<u32, u8>,
    pub(super) bind: BindPhase,
    pub(super) extended: HashSet<u32>,
    pub(super) pages: HashMap<usize, pages::Page>,
    pub(super) input: Vec<u8>,
    pub(super) received: VecDeque<wire::Frame>,
    pub(super) queued_bytes: usize,
    pub(super) closed: bool,
}

type Session = Arc<Mutex<LdapSession>>;
static SESSIONS: LazyLock<Mutex<HashMap<usize, Session>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn session(ld: usize) -> Option<Session> {
    SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ld)
        .cloned()
}

pub(super) fn set_ldap_error(ld: usize, code: u32) {
    if let Some(owner) = session(ld) {
        let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
        state.error = code;
        state.publish();
    }
    crate::teb::set_last_error(code);
}

impl LdapSession {
    pub(super) fn replace_host(&mut self, raw: Option<String>) -> Result<(), u32> {
        self.guest_host = SessionText::new(raw.as_deref())?;
        self.raw_host = raw;
        Ok(())
    }

    pub(super) fn host_option<T>(&mut self) -> Result<*mut T, u32> {
        self.guest_host.get(self.raw_host.as_deref())
    }

    pub(super) fn pin_header(&self) -> Arc<GuestBlock> {
        self.header.clone()
    }

    pub(super) fn remember_result(&mut self, result: &results::LdapResult) {
        // ld_matched and ld_error are borrowed ANSI strings. They must not
        // alias caller-owned parse outputs or buffers in an LDAPMessage.
        // If a guest mirror cannot be allocated, leave its pointer NULL. The
        // authoritative fields remain available through the result APIs.
        fn mirror(value: &str, text: &mut String, block: &mut SessionText) {
            if value != *text || (block.ansi.0 == 0 && !value.is_empty()) {
                value.clone_into(text);
                *block = SessionText::new((!value.is_empty()).then_some(value)).unwrap_or_default();
            }
        }
        mirror(&result.matched, &mut self.matched, &mut self.guest_matched);
        mirror(
            &result.diagnostic,
            &mut self.diagnostic,
            &mut self.guest_diagnostic,
        );
        self.publish();
    }

    pub(super) fn publish(&self) {
        let p = self.header.0 as *mut SessionHeader;
        // A message may pin the header after unbind, but none of the
        // session's borrowed strings outlive the session itself.
        let borrowed = |p: &SessionText| if self.closed { 0 } else { p.ansi.0 };
        unsafe {
            ptr::addr_of_mut!((*p).host).write_unaligned(borrowed(&self.guest_host));
            ptr::addr_of_mut!((*p).matched).write_unaligned(borrowed(&self.guest_matched));
            ptr::addr_of_mut!((*p).diagnostic).write_unaligned(borrowed(&self.guest_diagnostic));
            ptr::addr_of_mut!((*p).version).write_unaligned(self.protocol_version);
            ptr::addr_of_mut!((*p).deref).write_unaligned(self.deref_aliases);
            ptr::addr_of_mut!((*p).time_limit).write_unaligned(self.time_limit);
            ptr::addr_of_mut!((*p).size_limit).write_unaligned(self.size_limit);
            ptr::addr_of_mut!((*p).error).write_unaligned(self.error);
            ptr::addr_of_mut!((*p).referral_hops).write_unaligned(self.referral_hops);
        }
    }

    fn following_id(id: u32) -> u32 {
        if id == i32::MAX as u32 {
            1
        } else {
            id + 1
        }
    }

    pub(super) fn available_id(&self) -> u32 {
        let mut id = self.next_msg_id;
        while self.pending.contains_key(&id) || self.extended.contains(&id) {
            id = Self::following_id(id);
        }
        id
    }

    pub(super) fn record_id(&mut self, id: u32) {
        self.next_msg_id = Self::following_id(id);
        let p = self.header.0 as *mut SessionHeader;
        unsafe {
            ptr::addr_of_mut!((*p).id).write_unaligned(id);
        }
    }

    pub(super) fn alloc_msg_id(&mut self) -> u32 {
        let id = self.available_id();
        self.record_id(id);
        id
    }
}

unsafe fn init<T: Copy>(host: *const T, port: u32, kind: Transport) -> Result<usize, u32> {
    if port > u16::MAX as u32 {
        return Err(LDAP_PARAM_ERROR);
    }
    let raw = if !host.is_null() {
        Some(read_text(host)?)
    } else if kind == Transport::Connectionless {
        // Wine cldap_openW supplies a concrete default host for this mode.
        Some("localhost".to_owned())
    } else {
        None
    };
    let name = raw.as_deref().unwrap_or_default();
    let transport = if kind == Transport::Tcp {
        Transport::from_name(name).unwrap_or(kind)
    } else {
        kind
    };
    let default_port = match port {
        0 if transport == Transport::Secure => 636,
        0 => 389,
        port => port as u16,
    };
    let (host, port) = if name.trim().is_empty() {
        ("127.0.0.1".to_owned(), default_port)
    } else {
        transport.endpoint(name, default_port)?
    };
    let header = Arc::new(GuestBlock::new(std::mem::size_of::<SessionHeader>())?);
    let ld = header.0;
    let mut state = LdapSession {
        header,
        guest_host: SessionText::default(),
        guest_matched: SessionText::default(),
        guest_diagnostic: SessionText::default(),
        raw_host: None,
        host,
        port,
        transport,
        protocol_version: 3,
        size_limit: 0,
        time_limit: 0,
        deref_aliases: 0,
        // MS-ADTS ADConnection default. The limit is independent of the
        // separate, disabled referral-chasing option.
        referral_hops: 32,
        io_timeout: Duration::from_secs(10),
        send_timeout: 0,
        tcp_keepalive: false,
        diagnostic: String::new(),
        matched: String::new(),
        server_controls: Vec::new(),
        error: 0,
        next_msg_id: 1,
        stream: None,
        tls_required: false,
        pending: HashMap::new(),
        bind: BindPhase::Idle,
        extended: HashSet::new(),
        pages: HashMap::new(),
        input: Vec::new(),
        received: VecDeque::new(),
        queued_bytes: 0,
        closed: false,
    };
    state.replace_host(raw)?;
    state.publish();
    SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ld, Arc::new(Mutex::new(state)));
    Ok(ld)
}

unsafe fn new_session<T: Copy>(host: *const T, port: u32, kind: Transport) -> usize {
    init(host, port, kind).unwrap_or_else(|err| {
        crate::teb::set_last_error(err);
        0
    })
}

pub unsafe extern "win64" fn ldap_initA(host: LPCSTR, port: u32) -> usize {
    new_session(host, port, Transport::Tcp)
}

pub unsafe extern "win64" fn ldap_initW(host: LPCWSTR, port: u32) -> usize {
    new_session(host, port, Transport::Tcp)
}

// The Wine 12 ldap_open functions create a context, just like ldap_init.
// Connection and name resolution are deferred until ldap_connect or an
// actual request, so an offline caller can still use all local operations.
pub unsafe extern "win64" fn ldap_openA(host: LPCSTR, port: u32) -> usize {
    new_session(host, port, Transport::Tcp)
}

pub unsafe extern "win64" fn ldap_openW(host: LPCWSTR, port: u32) -> usize {
    new_session(host, port, Transport::Tcp)
}

// Implicit LDAPS remains distinct from a StartTLS upgrade on an existing
// TCP session. Unsupported implicit sessions must never fall back to TCP.
pub unsafe extern "win64" fn ldap_sslinitA(host: LPCSTR, port: u32, secure: i32) -> usize {
    new_session(
        host,
        port,
        if secure != 0 {
            Transport::Secure
        } else {
            Transport::Tcp
        },
    )
}

pub unsafe extern "win64" fn ldap_sslinitW(host: LPCWSTR, port: u32, secure: i32) -> usize {
    new_session(
        host,
        port,
        if secure != 0 {
            Transport::Secure
        } else {
            Transport::Tcp
        },
    )
}

// Connectionless contexts can use the same local parser, option and
// control functions. The transport rejects CLDAP requests, never substituting
// TCP for the requested datagram semantics.
pub unsafe extern "win64" fn cldap_openA(host: LPCSTR, port: u32) -> usize {
    new_session(host, port, Transport::Connectionless)
}

pub unsafe extern "win64" fn cldap_openW(host: LPCWSTR, port: u32) -> usize {
    new_session(host, port, Transport::Connectionless)
}

pub unsafe extern "win64" fn ldap_unbind(ld: usize) -> u32 {
    ldap_unbind_s(ld)
}

pub unsafe extern "win64" fn ldap_unbind_s(ld: usize) -> u32 {
    let owner = SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&ld);
    let Some(owner) = owner else {
        return LDAP_PARAM_ERROR;
    };
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    state.closed = true;
    state.publish();
    // RFC 4511 §4.2.1 forbids sending even an UnbindRequest while a
    // BindResponse is outstanding. Close the underlying connection instead.
    if state.bind.pending() {
        state.stream.take();
        return LDAP_SUCCESS;
    }
    if let Some(mut stream) = state.stream.take().filter(|_| !is_offline()) {
        let mut body = ber_integer(state.alloc_msg_id().into());
        body.extend_from_slice(&ber_tlv(TAG_UNBIND_REQUEST, &[]));
        if let Err(e) = stream
            .write_all(&ber_tlv(TAG_SEQUENCE, &body))
            .and_then(|_| stream.flush())
        {
            return map_io_err(&e);
        }
        stream.send_close_notify();
    }
    LDAP_SUCCESS
}

#[derive(Debug)]
pub(super) struct LdapEntryNode {
    pub(super) dn: String,
    pub(super) attrs: Vec<(String, Vec<Vec<u8>>)>,
}

#[repr(C)]
struct MessageHeader {
    id: u32,
    tag: u32,
    ber: usize,
    chain: usize,
    next: usize,
    time: u32,
    connection: usize,
    request: usize,
    status: u32,
    referral: u16,
    chased: u8,
    eom: u8,
    connection_referenced: u8,
}

const HEADER_SIZE: usize = std::mem::size_of::<MessageHeader>();
const _: () = {
    assert!(HEADER_SIZE == 72);
    assert!(std::mem::offset_of!(MessageHeader, connection) == 40);
    assert!(std::mem::offset_of!(MessageHeader, status) == 56);
};

#[derive(Default)]
pub(super) struct LdapMessage {
    pub(super) ld: usize,
    pub(super) id: u32,
    pub(super) msg_type: u32,
    pub(super) entries: Vec<LdapEntryNode>,
    pub(super) references: Vec<Vec<String>>,
    pub(super) controls: Vec<Control>,
    pub(super) result: Option<results::LdapResult>,
    // Each reference is indexed by the number of prior entries on the wire.
    pub(super) refs_after: Vec<usize>,
    pub(super) handle: usize,
    pub(super) generation: usize,
    pub(super) entry_slots: Vec<usize>,
    pub(super) ref_slots: Vec<usize>,
    pub(super) storage: GuestBlock,
    pub(super) owner_header: Option<Arc<GuestBlock>>,
}

impl LdapMessage {
    fn slot(&self, handle: usize) -> Option<usize> {
        let off = handle.checked_sub(self.handle)?;
        let count =
            (self.entries.len() + self.references.len() + usize::from(self.result.is_some()))
                .max(1);
        (off % HEADER_SIZE == 0 && off / HEADER_SIZE < count).then_some(off / HEADER_SIZE)
    }

    pub(super) fn entry_handle(&self, index: usize) -> usize {
        self.entry_slots
            .get(index)
            .map_or(0, |i| self.handle + i * HEADER_SIZE)
    }

    pub(super) fn reference_handle(&self, index: usize) -> usize {
        self.ref_slots
            .get(index)
            .map_or(0, |i| self.handle + i * HEADER_SIZE)
    }

    pub(super) fn first_entry_index(&self, handle: usize) -> Option<usize> {
        let slot = self.slot(handle)?;
        Some(self.entry_slots.partition_point(|&i| i < slot))
    }

    pub(super) fn first_reference_index(&self, handle: usize) -> Option<usize> {
        let slot = self.slot(handle)?;
        Some(self.ref_slots.partition_point(|&i| i < slot))
    }

    fn prepare(&mut self) -> Result<(), u32> {
        let count =
            (self.entries.len() + self.references.len() + usize::from(self.result.is_some()))
                .max(1);
        self.storage = GuestBlock::new(count.checked_mul(HEADER_SIZE).ok_or(LDAP_NO_MEMORY)?)?;
        self.handle = self.storage.0;
        self.generation = fresh_handle();
        if self.owner_header.is_none() {
            self.owner_header =
                session(self.ld).map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).pin_header());
        }

        for slot in 0..count {
            let erows = self.entry_slots.len();
            let rrows = self.ref_slots.len();
            let tag = if rrows < self.references.len()
                && self
                    .refs_after
                    .get(rrows)
                    .copied()
                    .unwrap_or(self.entries.len())
                    <= erows
            {
                self.ref_slots.push(slot);
                TAG_SEARCH_RESULT_REF as u32
            } else if erows < self.entries.len() {
                self.entry_slots.push(slot);
                TAG_SEARCH_RESULT_ENTRY as u32
            } else {
                self.msg_type
            };
            let addr = self.handle + slot * HEADER_SIZE;
            let p = addr as *mut MessageHeader;
            let last = slot + 1 == count;
            unsafe {
                ptr::addr_of_mut!((*p).id).write_unaligned(self.id);
                ptr::addr_of_mut!((*p).tag).write_unaligned(tag);
                ptr::addr_of_mut!((*p).connection).write_unaligned(self.ld);
                if last {
                    if let Some(r) = &self.result {
                        ptr::addr_of_mut!((*p).status).write_unaligned(r.code);
                        ptr::addr_of_mut!((*p).eom).write_unaligned(1);
                    }
                } else {
                    ptr::addr_of_mut!((*p).chain).write_unaligned(addr + HEADER_SIZE);
                }
            }
        }
        Ok(())
    }
}

static MESSAGES: Mutex<BTreeMap<usize, Arc<LdapMessage>>> = Mutex::new(BTreeMap::new());

pub(super) fn save_message(mut m: LdapMessage) -> usize {
    if m.prepare().is_err() {
        return 0;
    }
    let handle = m.handle;
    MESSAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, Arc::new(m));
    handle
}

pub(super) fn message(handle: usize) -> Option<Arc<LdapMessage>> {
    let messages = MESSAGES.lock().unwrap_or_else(|e| e.into_inner());
    let (_, m) = messages.range(..=handle).next_back()?;
    m.slot(handle)?;
    Some(m.clone())
}

pub(super) fn reference(handle: usize) -> Option<(Arc<LdapMessage>, usize)> {
    let m = message(handle)?;
    let index = m.ref_slots.binary_search(&m.slot(handle)?).ok()?;
    Some((m, index))
}

pub unsafe extern "win64" fn ldap_first_entry(ld: usize, res: usize) -> usize {
    message(res)
        .filter(|m| m.ld == ld && session(ld).is_some())
        .and_then(|m| Some(m.entry_handle(m.first_entry_index(res)?)))
        .unwrap_or(0)
}

pub unsafe extern "win64" fn ldap_next_entry(ld: usize, entry: usize) -> usize {
    message(entry)
        .filter(|m| m.ld == ld && session(ld).is_some())
        .and_then(|m| {
            let i = m.entry_slots.binary_search(&m.slot(entry)?).ok()?;
            Some(m.entry_handle(i + 1))
        })
        .unwrap_or(0)
}

pub unsafe extern "win64" fn ldap_msgfree(msg: usize) -> u32 {
    let old = MESSAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&msg);
    // WinLDAP reports success, including for NULL. Its return value differs
    // from the terminal tag returned by libldap's internal ldap_msgfree.
    drop(old);
    LDAP_SUCCESS
}

#[cfg(test)]
pub(super) fn is_internal(addr: usize) -> bool {
    INTERNAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_session_and_result_entry_points_match_the_fixed_slots() {
        type Open<T> = unsafe extern "win64" fn(*const T, u32) -> usize;
        type Secure<T> = unsafe extern "win64" fn(*const T, u32, i32) -> usize;
        let a: Open<u8> = ldap_openA;
        let w: Open<u16> = ldap_openW;
        let ca: Open<u8> = cldap_openA;
        let cw: Open<u16> = cldap_openW;
        let iw: Open<u16> = ldap_initW;
        let sa: Secure<u8> = ldap_sslinitA;
        let sw: Secure<u16> = ldap_sslinitW;
        let abandon: unsafe extern "win64" fn(usize, u32) -> u32 = ldap_abandon;
        let unbind: unsafe extern "win64" fn(usize) -> u32 = ldap_unbind;
        let connect: unsafe extern "win64" fn(usize, *const LdapTimeval) -> u32 = ldap_connect;
        let result: unsafe extern "win64" fn(
            usize,
            u32,
            u32,
            *const LdapTimeval,
            *mut usize,
        ) -> u32 = ldap_result;
        for (n, ptr) in [
            (10, abandon as *const ()),
            (13, unbind as *const ()),
            (17, ca as *const ()),
            (25, a as *const ()),
            (28, cw as *const ()),
            (40, result as *const ()),
            (55, ca as *const ()),
            (88, connect as *const ()),
            (145, iw as *const ()),
            (169, a as *const ()),
            (170, w as *const ()),
            (217, sa as *const ()),
            (218, sa as *const ()),
            (219, sw as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("wldap32.dll", n), Some(ptr));
        }
    }

    #[test]
    fn session_headers_are_guest_owned_views_not_internal_pointers() {
        unsafe {
            let mut host = [0u8; 128];
            let name = host.as_mut_ptr().add(1).cast::<u16>();
            assert!(crate::strings::write_wide_buf("ldap://[::1]:1234", name, 63).0);
            let ld = ldap_openW(name, 0);
            assert_ne!(ld, 0);
            name.write_unaligned(0);
            let raw = ld as *const u8;
            let field = |n: usize| raw.add(n).cast::<u32>().read_unaligned();
            let text = raw.add(88).cast::<LPCSTR>().read_unaligned();
            assert_eq!(read_text(text).unwrap(), "ldap://[::1]:1234");
            assert_eq!(field(96), 3);
            let limit = 777u32;
            assert_eq!(
                ldap_set_optionW(ld, LDAP_OPT_SIZELIMIT, ptr::from_ref(&limit).cast()),
                0
            );
            assert_eq!(field(112), limit);
            set_ldap_error(ld, LDAP_FILTER_ERROR);
            assert_eq!(field(116), LDAP_FILTER_ERROR);
            let owner = session(ld).unwrap();
            {
                let mut state = owner.lock().unwrap();
                assert_eq!((state.host.as_str(), state.port), ("::1", 1234));
                state.pending.insert(1, TAG_SEARCH_RESULT_DONE);
                state.next_msg_id = i32::MAX as u32;
                assert_eq!(state.alloc_msg_id(), i32::MAX as u32);
                assert_eq!(state.alloc_msg_id(), 2);
                assert_eq!(field(136), 2);
            }
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
            assert!(owner.lock().unwrap().closed);
            assert_eq!(ldap_unbind_s(ld), LDAP_PARAM_ERROR);
            assert_eq!(ldap_connect(ld, ptr::null()), LDAP_PARAM_ERROR);
        }
    }

    #[test]
    fn context_transport_and_invalid_input_are_preserved_without_connecting() {
        unsafe {
            let name = crate::strings::to_wide_z("directory.invalid");
            let connections = [
                (ldap_openA(ptr::null(), 0), Transport::Tcp, 389),
                (ldap_initW(name.as_ptr(), 0), Transport::Tcp, 389),
                (ldap_sslinitW(name.as_ptr(), 0, 1), Transport::Secure, 636),
                (ldap_sslinitA(ptr::null(), 0, 0), Transport::Tcp, 389),
                (
                    ldap_initA(c"LDAPS://directory.invalid/".as_ptr().cast(), 0),
                    Transport::Secure,
                    636,
                ),
                (cldap_openA(ptr::null(), 0), Transport::Connectionless, 389),
                (
                    cldap_openW(name.as_ptr(), 1234),
                    Transport::Connectionless,
                    1234,
                ),
            ];
            for (ld, transport, port) in connections {
                let owner = session(ld).unwrap();
                let state = owner.lock().unwrap();
                assert_eq!(state.transport, transport);
                assert_eq!(state.port, port);
                assert!(state.stream.is_none());
                if transport == Transport::Connectionless && port == 389 {
                    assert_eq!(state.raw_host.as_deref(), Some("localhost"));
                }
                drop(state);
                assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            }
            for bad in [
                c"[::1]:0",
                c"ldap://x.invalid/path",
                c"[::1]bad",
                c"x.invalid:70000",
            ] {
                assert_eq!(ldap_initA(bad.as_ptr().cast(), 0), 0);
                assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            }
            assert_eq!(
                ldap_sslinitA(c"ldap://clear.invalid".as_ptr().cast(), 389, 1),
                0
            );
            assert_eq!(LdapGetLastError(), LDAP_NOT_SUPPORTED);
            assert_eq!(cldap_openW(ptr::null(), u32::MAX), 0);
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
        }
    }

    #[test]
    fn borrowed_result_text_is_independent_and_cleared_on_unbind() {
        unsafe {
            let ld = ldap_initA(c"directory.invalid".as_ptr().cast(), 0);
            let result = save_message(LdapMessage {
                ld,
                id: 19,
                msg_type: TAG_SEARCH_RESULT_DONE.into(),
                result: Some(results::LdapResult {
                    code: LDAP_NO_SUCH_OBJECT,
                    matched: "o=Example".into(),
                    diagnostic: "entrée absente".into(),
                    ..Default::default()
                }),
                ..Default::default()
            });
            let header = ld as *mut SessionHeader;
            let matched = || ptr::addr_of!((*header).matched).read_unaligned() as *mut u8;
            let diagnostic = || ptr::addr_of!((*header).diagnostic).read_unaligned() as *mut u8;
            let mut copy = ptr::null_mut();
            assert_eq!(
                ldap_parse_resultA(
                    ld,
                    result,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut copy,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0
                ),
                LDAP_SUCCESS
            );
            assert_ne!(copy, diagnostic());
            ldap_memfreeA(copy);
            assert_eq!(read_text(matched()).unwrap(), "o=Example");
            assert_eq!(read_text(diagnostic()).unwrap(), "entrée absente");
            assert_eq!(
                ptr::addr_of!((*header).error).read_unaligned(),
                LDAP_NO_SUCH_OBJECT
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            // Only the result's pin retains the header now.
            assert_eq!(ptr::addr_of!((*header).host).read_unaligned(), 0);
            assert!(matched().is_null() && diagnostic().is_null());
            assert_eq!(
                message(result).unwrap().msg_type,
                u32::from(TAG_SEARCH_RESULT_DONE)
            );
            assert_eq!(ldap_msgfree(result), LDAP_SUCCESS);
            assert!(message(result).is_none());
        }
    }

    #[test]
    fn in_flight_result_read_pins_both_headers_across_concurrent_close() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let root = save_message(LdapMessage {
                ld,
                id: 37,
                msg_type: u32::from(TAG_SEARCH_RESULT_ENTRY),
                entries: vec![LdapEntryNode {
                    dn: "o=Example".into(),
                    attrs: Vec::new(),
                }],
                ..Default::default()
            });
            let active = message(root).unwrap();
            std::thread::spawn(move || {
                assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
                assert_eq!(ldap_msgfree(root), LDAP_SUCCESS);
            })
            .join()
            .unwrap();
            assert!(session(ld).is_none() && message(root).is_none());
            assert!(is_internal(root) && is_internal(ld));
            assert_eq!(active.entries[0].dn, "o=Example");
            let header = active.entry_handle(0) as *const MessageHeader;
            assert_eq!(ptr::addr_of!((*header).connection).read_unaligned(), ld);
            assert_eq!(ptr::addr_of!((*header).id).read_unaligned(), 37);
            drop(active);
            assert!(!is_internal(root) && !is_internal(ld));
        }
    }

    #[test]
    fn mirrored_message_chain_is_ordered_and_its_contents_do_not_drive_ownership() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let m = save_message(LdapMessage {
                ld,
                id: 91,
                msg_type: TAG_SEARCH_RESULT_DONE.into(),
                entries: vec![LdapEntryNode {
                    dn: "o=org".into(),
                    attrs: Vec::new(),
                }],
                references: vec![vec!["ldap:///o=remote".into()]],
                refs_after: vec![0],
                result: Some(results::LdapResult {
                    code: LDAP_SIZELIMIT_EXCEEDED,
                    ..Default::default()
                }),
                ..Default::default()
            });
            assert_ne!(m, 0);
            let mut row = m as *mut MessageHeader;
            for (index, tag) in [
                TAG_SEARCH_RESULT_REF,
                TAG_SEARCH_RESULT_ENTRY,
                TAG_SEARCH_RESULT_DONE,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(ptr::addr_of!((*row).id).read_unaligned(), 91);
                assert_eq!(ptr::addr_of!((*row).tag).read_unaligned(), u32::from(tag));
                assert_eq!(ptr::addr_of!((*row).connection).read_unaligned(), ld);
                assert_eq!(
                    ptr::addr_of!((*row).eom).read_unaligned(),
                    u8::from(index == 2)
                );
                if index == 2 {
                    assert_eq!(
                        ptr::addr_of!((*row).status).read_unaligned(),
                        LDAP_SIZELIMIT_EXCEEDED
                    );
                }
                row = ptr::addr_of!((*row).chain).read_unaligned() as *mut MessageHeader;
            }
            assert!(row.is_null());
            assert_eq!(ldap_first_reference(ld, m), m);
            let entry = ldap_first_entry(ld, m);
            assert_eq!(entry, m + HEADER_SIZE);
            assert_eq!(ldap_first_entry(ld, m + 1), 0);
            assert_eq!(ldap_first_entry(ld, m + 3 * HEADER_SIZE), 0);
            ptr::addr_of_mut!((*(m as *mut MessageHeader)).chain).write_unaligned(usize::MAX);
            assert_eq!(ldap_first_entry(ld, m), entry);
            assert_eq!(
                message(m).unwrap().msg_type,
                u32::from(TAG_SEARCH_RESULT_DONE)
            );
            assert_eq!(ldap_msgfree(m), LDAP_SUCCESS);
            assert!(message(m).is_none());
            assert_eq!(ldap_msgfree(m), 0);
            assert!(message(entry).is_none());
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }
}
