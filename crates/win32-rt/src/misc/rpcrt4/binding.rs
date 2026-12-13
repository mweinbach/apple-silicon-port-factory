//! RPC string grammar and owned binding descriptors.
//! Component grammar and vector release adapted from Wine 12.0-rc2
//! dlls/rpcrt4/rpc_binding.c.
//! Copyright 2001 Ove Kåven, TransGaming Technologies, 2003 Mike Hearn,
//! 2004 Filip Navara, 2006 CodeWeavers. Protocol matching follows
//! dlls/rpcrt4/rpc_transport.c, Copyright 2001 Ove Kåven, TransGaming
//! Technologies, 2003 Mike Hearn, 2004 Filip Navara, 2006 Mike McCormack
//! and Damjan Jovanovic. Declarations and constants from include/rpcdce.h,
//! Copyright 2000 Francois Gouget. LGPL-2.1-or-later.

use super::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

// Operate on code units so that parsing or composing text does not change
// high ANSI bytes, unpaired WCHARs or the spelling of an object UUID.
pub(super) trait Unit: Copy + Eq + From<u8> + Into<u16> {}
impl Unit for u8 {}
impl Unit for u16 {}

pub(super) unsafe fn component<T: Unit>(input: *const T) -> Result<Vec<T>, i32> {
    bounded(input, MAX_STRING)
}

pub(super) unsafe fn bounded<T: Unit>(input: *const T, maximum: usize) -> Result<Vec<T>, i32> {
    let mut value = Vec::new();
    if input.is_null() {
        return Ok(value);
    }
    // Do not probe the page following a valid terminator. A WCHAR that
    // straddles a page boundary requires both bytes to be accessible.
    let width = size_of::<T>();
    let limit = crate::heap::size(input.cast_mut().cast())
        .map_or(maximum, |bytes| maximum.min(bytes / width));
    while value.len() < limit {
        let offset = value.len().checked_mul(width).ok_or(INVALID_ARG)?;
        let addr = (input as usize).checked_add(offset).ok_or(INVALID_ARG)?;
        let count = ((4096 - (addr & 4095)) / width).max(1).min(limit - value.len());
        if crate::kernel32::memory::inaccessible(addr, count * width, false).is_some() {
            return Err(INVALID_ARG);
        }
        for i in 0..count {
            let c = ((addr + i * width) as *const T).read_unaligned();
            if c == T::from(0) {
                return Ok(value);
            }
            value.push(c);
        }
    }
    Err(if limit < maximum { INVALID_ARG } else { STRING_TOO_LONG })
}

fn quote<T: Unit>(out: &mut Vec<T>, field: &[T], endpoint: bool) {
    for &c in field {
        if br"\@:[]".iter().any(|&d| c == T::from(d))
            || (endpoint && (c == T::from(b',') || c == T::from(b'=')))
        {
            out.push(T::from(b'\\'));
        }
        out.push(c);
    }
}

fn compose_units<T: Unit>([obj, proto, addr, endpoint, options]: [&[T]; 5]) -> Result<Vec<T>, i32> {
    let mut result = Vec::new();
    if !obj.is_empty() {
        object_uuid(obj)?;
        result.extend_from_slice(obj);
        result.push(T::from(b'@'));
    }
    if !proto.is_empty() {
        quote(&mut result, proto, false);
        result.push(T::from(b':'));
    }
    quote(&mut result, addr, false);
    if !endpoint.is_empty() || !options.is_empty() {
        result.push(T::from(b'['));
        quote(&mut result, endpoint, true);
        if !endpoint.is_empty() && !options.is_empty() {
            result.push(T::from(b','));
        }
        quote(&mut result, options, false);
        result.push(T::from(b']'));
    }
    if result.len() >= MAX_STRING {
        return Err(STRING_TOO_LONG);
    }
    Ok(result)
}

pub(super) unsafe fn compose_raw<T: Unit>(inputs: [*const T; 5], out: *mut *mut T) -> i32 {
    // RpcStringBindingCompose permits a validation-only call. Preserve
    // the runtime's rejection of a wholly absent request.
    if out.is_null() {
        if inputs.iter().all(|input| input.is_null()) {
            return INVALID_ARG;
        }
    } else {
        if !writable_slot(out) {
            return INVALID_ARG;
        }
        out.write_unaligned(ptr::null_mut());
    }
    let mut fields = [const { Vec::new() }; 5];
    for (field, input) in fields.iter_mut().zip(inputs) {
        *field = match component(input) {
            Ok(value) => value,
            Err(e) => return e,
        };
    }
    match compose_units(fields.each_ref().map(Vec::as_slice)) {
        Ok(_) if out.is_null() => OK,
        Ok(value) => put(out, &value),
        Err(e) => e,
    }
}

// Split before unescaping, including inside endpoint and option values.
fn field<T: Unit>(s: &mut &[T], delimiters: &[u8]) -> Result<(Vec<T>, Option<u8>), i32> {
    let mut value = Vec::new();
    while let Some((&c, tail)) = s.split_first() {
        *s = tail;
        if c == T::from(b'\\') {
            let (&escaped, tail) = s.split_first().ok_or(INVALID_STRING_BINDING)?;
            *s = tail;
            value.push(escaped);
        } else if let Some(&d) = delimiters.iter().find(|&&d| c == T::from(d)) {
            return Ok((value, Some(d)));
        } else {
            value.push(c);
        }
    }
    Ok((value, None))
}

#[derive(Clone)]
struct Components<T> {
    object: Vec<T>,
    id: Uuid,
    protocol: Vec<T>,
    address: Vec<T>,
    endpoint: Vec<T>,
    options: Vec<T>,
}

// Compose and parse check the same UUID syntax and retain the caller's
// original case. Only rendering an owned descriptor canonicalizes the UUID.
fn object_uuid<T: Unit>(object: &[T]) -> Result<Uuid, i32> {
    let mut text = [0u8; 36];
    if object.len() != text.len() {
        return Err(INVALID_STRING_UUID);
    }
    for (dst, &src) in text.iter_mut().zip(object) {
        *dst = u8::try_from(src.into()).map_err(|_| INVALID_STRING_UUID)?;
    }
    uuid::parse(std::str::from_utf8(&text).map_err(|_| INVALID_STRING_UUID)?)
}

// String decomposition is independent of supported transports.
fn split<T: Unit>(mut s: &[T]) -> Result<Components<T>, i32> {
    let (first, sep) = field(&mut s, b"@:[]")?;
    let (object, id, protocol) = match sep {
        Some(b'@') => {
            let id = object_uuid(&first)?;
            let (protocol, sep) = field(&mut s, b"@:[]")?;
            if sep != Some(b':') {
                return Err(INVALID_STRING_BINDING);
            }
            (first, id, protocol)
        }
        Some(b':') => (Vec::new(), [0; 16], first),
        _ => return Err(INVALID_STRING_BINDING),
    };
    // After the protocol delimiter, ':' and '@' belong to the address.
    // MS-RPC accepts IPv6 and protocol-specific names such as host@zone.
    let (address, sep) = field(&mut s, b"[]")?;
    if !matches!(sep, None | Some(b'[')) {
        return Err(INVALID_STRING_BINDING);
    }
    let mut endpoint = None;
    let mut options = Vec::new();
    if sep.is_some() {
        loop {
            if s.first() == Some(&T::from(b']')) {
                s = &s[1..];
                break;
            }
            let (key, mut sep) = field(&mut s, b"[]=,")?;
            if sep == Some(b'=') {
                let (value, next) = field(&mut s, b"[],")?;
                sep = next;
                if key.iter().copied().eq(b"endpoint".iter().copied().map(T::from)) {
                    if endpoint.replace(value).is_some() {
                        return Err(INVALID_STRING_BINDING);
                    }
                } else {
                    if !options.is_empty() {
                        options.push(T::from(b','));
                    }
                    options.extend(key);
                    options.push(T::from(b'='));
                    options.extend(value);
                }
            } else if endpoint.replace(key).is_some() {
                return Err(INVALID_STRING_BINDING);
            }
            match sep {
                Some(b']') => break,
                Some(b',') => (),
                _ => return Err(INVALID_STRING_BINDING),
            }
        }
        if !s.is_empty() {
            return Err(INVALID_STRING_BINDING);
        }
    }
    Ok(Components { object, id, protocol, address, endpoint: endpoint.unwrap_or_default(), options })
}

pub(super) unsafe fn parse_raw<T: Unit>(input: *const T, outputs: [*mut *mut T; 5]) -> i32 {
    if outputs.iter().any(|&slot| !slot.is_null() && !writable_slot(slot)) {
        return INVALID_ARG;
    }
    for slot in outputs {
        if !slot.is_null() {
            slot.write_unaligned(ptr::null_mut());
        }
    }
    if input.is_null() {
        return INVALID_ARG;
    }
    // Each allocation must retain its own owner, even for missing components.
    // Reject overlapping slots instead of overwriting and leaking a string.
    for (i, slot) in outputs.iter().enumerate() {
        if !slot.is_null() && outputs[..i].iter().any(|&other| {
            !other.is_null() && (*slot as usize).abs_diff(other as usize) < size_of::<*mut T>()
        }) {
            return INVALID_ARG;
        }
    }
    let parts = match component(input).and_then(|s| split(&s)) {
        Ok(parts) => parts,
        Err(e) => return e,
    };
    let values = [parts.object, parts.protocol, parts.address, parts.endpoint, parts.options];
    let mut allocated = [ptr::null_mut(); 5];
    for (i, slot) in outputs.iter().enumerate() {
        if !slot.is_null() {
            let status = put(&mut allocated[i], &values[i]);
            if status != OK {
                for item in allocated {
                    crate::heap::free(item.cast());
                }
                return status;
            }
        }
    }
    for (slot, item) in outputs.into_iter().zip(allocated) {
        if !slot.is_null() {
            slot.write_unaligned(item);
        }
    }
    OK
}

// Metadata is owned by the handle table. No descriptor is a guest pointer,
// and an old handle must not become valid again after allocator reuse.
#[derive(Clone)]
struct Descriptor {
    association: Arc<context::server::Association>,
    parts: Components<u8>,
    // RpcMgmtSetComTimeout stores a per-handle hint. The local protocol
    // ignores it for communication. It is never a timer or a string option.
    com_timeout: u32,
    server: bool,
    dynamic: bool,
    blocking_fn: usize,
    auth: Option<identity::Auth>,
    entry: Option<String>,
}

const BINDING_DEFAULT_TIMEOUT: u32 = 5;
const BINDING_INFINITE_TIMEOUT: u32 = 10;
const INVALID_TIMEOUT: i32 = 1709;

#[derive(Default)]
struct Descriptors {
    last: usize,
    entries: HashMap<usize, Descriptor>,
}

static DESCRIPTORS: LazyLock<Mutex<Descriptors>> = LazyLock::new(Default::default);

impl Descriptors {
    fn insert(&mut self, descriptor: Descriptor) -> Result<usize, i32> {
        let id = self.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        self.entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.entries.insert(id, descriptor);
        self.last = id;
        Ok(id)
    }
}

fn descriptor(input: String) -> Result<Descriptor, i32> {
    if input.len() >= MAX_STRING {
        return Err(STRING_TOO_LONG);
    }
    let mut parts = split(input.as_bytes())?;
    // Protocol sequence identifiers are case-sensitive in Wine's
    // dlls/rpcrt4/rpc_transport.c. Only ncalrpc metadata is represented.
    if parts.protocol != b"ncalrpc" {
        return Err(protocol::classify(&parts.protocol));
    }
    // The string binding may explicitly name this guest. Compare only
    // against the same configured name exposed by GetComputerName.
    if !parts.address.is_empty()
        && parts.address != b"."
        && !parts.address.eq_ignore_ascii_case(b"localhost")
        && !parts
            .address
            .eq_ignore_ascii_case(crate::config::app_config().computer_name.as_bytes())
    {
        return Err(1707); // RPC_S_INVALID_NET_ADDR
    }
    let endpoint = std::str::from_utf8(&parts.endpoint).map_err(|_| INVALID_STRING_BINDING)?;
    if !parts.options.is_empty() || endpoint.get(..9).is_some_and(|s| s.eq_ignore_ascii_case("security=")) {
        return Err(1724); // RPC_S_INVALID_NETWORK_OPTIONS
    }
    // A local endpoint is a service name. Literal path separators, even
    // when escaped in the text binding, are not valid ncalrpc endpoints.
    if endpoint.contains('\\')
        || endpoint.bytes().any(|byte| byte.is_ascii_whitespace())
        || endpoint.encode_utf16().count() > 255
    {
        return Err(1706); // RPC_S_INVALID_ENDPOINT_FORMAT
    }
    // RpcBindingToStringBinding omits a nil object and canonicalizes hex.
    if parts.id == [0; 16] {
        parts.object.clear();
    } else {
        parts.object.make_ascii_lowercase();
    }
    Ok(Descriptor {
        association: Arc::default(),
        parts,
        com_timeout: BINDING_DEFAULT_TIMEOUT,
        server: false,
        dynamic: false,
        blocking_fn: 0,
        auth: None,
        entry: None,
    })
}

unsafe fn publish(out: *mut usize, result: Result<usize, i32>) -> i32 {
    match result {
        Ok(id) => {
            out.write_unaligned(id);
            OK
        }
        Err(status) => {
            out.write_unaligned(0);
            status
        }
    }
}

pub(super) unsafe fn create(text: Result<String, i32>, out: *mut usize) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let result = text.and_then(descriptor).and_then(|parts| crate::thread::defer_lock(&DESCRIPTORS).insert(parts));
    publish(out, result)
}

pub(super) unsafe fn duplicate(id: usize, out: *mut usize) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let copy = registry.entries.get(&id).cloned().ok_or(INVALID_BINDING);
    publish(out, copy.and_then(|parts| registry.insert(parts)))
}

pub(super) fn validate(id: usize) -> Result<(), i32> {
    crate::thread::defer_lock(&DESCRIPTORS).entries.contains_key(&id).then_some(()).ok_or(INVALID_BINDING)
}

pub(super) fn trim() {
    crate::thread::defer_lock(&DESCRIPTORS).entries.shrink_to_fit();
}

pub(super) fn association(id: usize) -> Result<Arc<context::server::Association>, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let desc = registry.entries.get(&id).ok_or(INVALID_BINDING)?;
    Ok(Arc::clone(&desc.association))
}

pub(super) fn discard(id: usize) -> bool {
    // Dropping the last copy can dispatch guest rundown callbacks. Never
    // retain the descriptor lock across the drop or a caller-slot update.
    let retired = crate::thread::defer_lock(&DESCRIPTORS).entries.remove(&id);
    retired.is_some()
}

pub(super) unsafe fn free_slot(slot: *mut usize) -> i32 {
    let id = slot.read_unaligned();
    if calls::borrowed(id) {
        return INVALID_BINDING;
    }
    let retired = crate::thread::defer_lock(&DESCRIPTORS).entries.remove(&id);
    if retired.is_none() {
        return INVALID_BINDING;
    }
    slot.write_unaligned(0);
    drop(retired);
    OK
}

pub(super) fn reset(id: usize) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(descriptor) = registry.entries.get_mut(&id) else {
        return INVALID_BINDING;
    };
    if descriptor.server { return WRONG_KIND; }
    if calls::borrowed(id) { return 1791; }
    descriptor.parts.endpoint.clear();
    descriptor.dynamic = false;
    let retired = std::mem::take(&mut descriptor.association);
    drop(registry);
    drop(retired);
    OK
}

pub(super) fn render(id: usize) -> Result<String, i32> {
    render_static(id, false)
}

// The static form excludes a dynamically resolved endpoint. It still
// returns independently allocated storage for RpcStringFreeW.
pub(super) fn render_static(id: usize, exclude_dynamic: bool) -> Result<String, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let descriptor = registry.entries.get(&id).ok_or(INVALID_BINDING)?;
    let parts = &descriptor.parts;
    let endpoint = if exclude_dynamic && descriptor.dynamic {
        &[][..]
    } else {
        &parts.endpoint
    };
    let text = compose_units([
        &parts.object, &parts.protocol, &parts.address, endpoint, &parts.options,
    ])?;
    String::from_utf8(text).map_err(|_| INVALID_STRING_BINDING)
}

pub(super) fn set_com_timeout(id: usize, value: u32) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(descriptor) = registry.entries.get_mut(&id) else {
        return INVALID_BINDING;
    };
    if value > BINDING_INFINITE_TIMEOUT {
        return INVALID_TIMEOUT;
    }
    descriptor.com_timeout = value;
    OK
}

pub(super) unsafe fn inq_com_timeout(id: usize, out: *mut u32) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(descriptor) = registry.entries.get(&id) else {
        return INVALID_BINDING;
    };
    out.write_unaligned(descriptor.com_timeout);
    OK
}

// The accepted handles represent ncalrpc only. RpcBindingSetOption documents
// RPC_S_CANNOT_SUPPORT outside ncacn_*. The specific RPC_C_OPT_DONT_LINGER
// rule in Microsoft's Binding Option Constants also permits ncalrpc, but
// requires an association on which a call has already been made. These
// descriptors have no call association. Never dereference option pointers.
pub(super) fn set_option(id: usize, option: u32, _value: usize) -> i32 {
    const DONT_LINGER: u32 = 13;
    match validate(id) {
        Err(status) => status,
        Ok(()) if option == DONT_LINGER => 1701, // RPC_S_WRONG_KIND_OF_BINDING
        Ok(()) => CANNOT_SUPPORT,
    }
}

pub(super) unsafe fn inq_option(id: usize, _option: u32, out: *mut usize) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    validate(id).err().unwrap_or(CANNOT_SUPPORT)
}

pub(super) unsafe fn free_vector(slot: *mut *mut u8) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let (block, handles) = match vector::addresses(slot) {
        Ok(Some(vector)) => vector,
        Ok(None) => return INVALID_ARG,
        Err(status) => return status,
    };
    // RPC_BINDING_VECTOR permits a caller to free selected handles in place,
    // leaving NULL holes and preserving Count. Validate the entire remaining
    // set before consuming any handle, with the registry locked throughout.
    let live = handles.iter().filter(|&&id| id != 0);
    if live.clone().any(|id| !registry.entries.contains_key(id) || super::calls::borrowed(*id)) {
        return INVALID_BINDING;
    }
    let mut retired = Vec::new();
    if retired.try_reserve_exact(handles.len()).is_err() {
        return OUT_OF_MEMORY;
    }
    if let Err(status) = vector::release(slot, block) {
        return status;
    }
    for id in live {
        retired.push(registry.entries.remove(id));
    }
    drop(registry);
    drop(retired);
    OK
}

pub(super) fn object(id: usize) -> Result<Uuid, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    Ok(registry.entries.get(&id).ok_or(INVALID_BINDING)?.parts.id)
}

pub(super) fn set_object(id: usize, object: Uuid) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(binding) = registry.entries.get_mut(&id) else {
        return INVALID_BINDING;
    };
    if binding.server {
        return WRONG_KIND;
    }
    binding.parts.id = object;
    binding.parts.object = object_text(object);
    OK
}

pub(super) fn is_server(id: usize) -> Result<bool, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    Ok(registry.entries.get(&id).ok_or(INVALID_BINDING)?.server)
}

fn update_client(id: usize, change: impl FnOnce(&mut Descriptor)) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(binding) = registry.entries.get_mut(&id) else {
        return INVALID_BINDING;
    };
    if binding.server {
        return WRONG_KIND;
    }
    change(binding);
    OK
}

pub(super) fn set_async(id: usize, blocking_fn: usize) -> i32 {
    if blocking_fn != 0 && !guest_callback(blocking_fn) {
        return INVALID_ARG;
    }
    update_client(id, |binding| binding.blocking_fn = blocking_fn)
}

pub(super) fn set_auth(id: usize, info: Option<identity::Auth>) -> i32 {
    update_client(id, |binding| binding.auth = info)
}

pub(super) fn auth(id: usize) -> Result<Option<identity::Auth>, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let binding = registry.entries.get(&id).ok_or(INVALID_BINDING)?;
    if binding.server {
        return Err(WRONG_KIND);
    }
    Ok(binding.auth.clone())
}

pub(super) unsafe fn server_from_client(id: usize, out: *mut usize) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(mut binding) = registry.entries.get(&id).filter(|b| b.server).cloned() else {
        return INVALID_BINDING;
    };
    // A callback binding retains the transport and peer address, never a
    // caller UUID, endpoint, per-call server identity or security attributes.
    binding.server = false;
    binding.association = Arc::default();
    binding.dynamic = false;
    binding.parts.endpoint.clear();
    binding.parts.object.clear();
    binding.parts.id = [0; 16];
    binding.auth = None;
    binding.blocking_fn = 0;
    binding.entry = None;
    publish(out, registry.insert(binding))
}

// RpcNsBindingInqEntryName only returns the directory name associated with
// this particular binding. No directory lookup or publication is involved.
pub(super) fn namespace(syntax: u32) -> Result<(), i32> {
    match syntax {
        0 | 3 => Ok(()), // RPC_C_NS_SYNTAX_DEFAULT, RPC_C_NS_SYNTAX_DCE
        _ => Err(1737),  // RPC_S_UNSUPPORTED_NAME_SYNTAX
    }
}

pub(super) unsafe fn set_entry<T: Text>(id: usize, syntax: u32, name: *const T) -> i32 {
    if let Err(e) = namespace(syntax) {
        return e;
    }
    let entry = match T::read_text(name) {
        Ok(name) if name.is_empty() => None,
        Ok(name) => Some(name),
        Err(e) => return e,
    };
    update_client(id, |binding| binding.entry = entry)
}

pub(super) unsafe fn entry<T: Text>(id: usize, syntax: u32, out: *mut *mut T) -> i32 {
    if let Err(e) = namespace(syntax) {
        return e;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let name = {
        let registry = crate::thread::defer_lock(&DESCRIPTORS);
        let Some(binding) = registry.entries.get(&id) else {
            return INVALID_BINDING;
        };
        binding.entry.clone()
    };
    match name {
        Some(name) => put(out, &T::encode(&name)),
        None => 1735, // RPC_S_NO_ENTRY_NAME
    }
}

// Match the runtime's UTF-8 ANSI convention. The string-binding parser
// continues to operate on raw code units without this conversion.
pub(super) trait Text: Unit {
    unsafe fn read_text(input: *const Self) -> Result<String, i32>;
    fn encode(text: &str) -> Vec<Self>;
}

impl Text for u8 {
    unsafe fn read_text(input: *const Self) -> Result<String, i32> {
        String::from_utf8(component(input)?).map_err(|_| INVALID_ARG)
    }

    fn encode(text: &str) -> Vec<Self> {
        text.as_bytes().to_vec()
    }
}

impl Text for u16 {
    unsafe fn read_text(input: *const Self) -> Result<String, i32> {
        String::from_utf16(&component(input)?).map_err(|_| INVALID_ARG)
    }

    fn encode(text: &str) -> Vec<Self> {
        text.encode_utf16().collect()
    }
}

// Endpoint mapper entries own the endpoint metadata independently of the
// originating client handle. The transport accepts local ncalrpc only.
#[derive(Clone, Eq, PartialEq, Hash)]
pub(super) struct Peer {
    pub address: String,
    pub endpoint: String,
    pub dynamic: bool,
}

impl Peer {
    pub fn local(address: String, endpoint: String, dynamic: bool) -> Result<Self, i32> {
        let text = compose_units([
            &[],
            b"ncalrpc",
            address.as_bytes(),
            endpoint.as_bytes(),
            &[],
        ])?;
        descriptor(String::from_utf8(text).map_err(|_| INVALID_STRING_BINDING)?)?;
        Ok(Self {
            address,
            endpoint,
            dynamic,
        })
    }
}

pub(super) fn peer(id: usize) -> Result<Peer, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let binding = registry.entries.get(&id).ok_or(INVALID_BINDING)?;
    if binding.server {
        return Err(WRONG_KIND);
    }
    Ok(Peer {
        address: String::from_utf8(binding.parts.address.clone())
            .map_err(|_| INVALID_STRING_BINDING)?,
        endpoint: String::from_utf8(binding.parts.endpoint.clone())
            .map_err(|_| INVALID_STRING_BINDING)?,
        dynamic: binding.dynamic,
    })
}

pub(super) fn local(peer: &Peer, server: bool, object: Uuid) -> Result<usize, i32> {
    local_descriptor(peer, server, object, None)
}

pub(super) fn named(peer: &Peer, name: String) -> Result<usize, i32> {
    local_descriptor(peer, false, [0; 16], Some(name))
}

fn local_descriptor(
    peer: &Peer, server: bool, object: Uuid, name: Option<String>,
) -> Result<usize, i32> {
    let mut desc = descriptor("ncalrpc:".to_owned())?;
    desc.parts.address = peer.address.as_bytes().to_vec();
    desc.parts.endpoint = peer.endpoint.as_bytes().to_vec();
    desc.entry = name;
    desc.dynamic = peer.dynamic;
    desc.server = server;
    desc.parts.id = object;
    desc.parts.object = object_text(object);
    crate::thread::defer_lock(&DESCRIPTORS).insert(desc)
}

fn object_text(object: Uuid) -> Vec<u8> {
    if object == [0; 16] {
        Vec::new()
    } else {
        let guid = unsafe { super::super::guid_string(object.as_ptr()) };
        guid.trim_matches(['{', '}'])
            .to_ascii_lowercase()
            .into_bytes()
    }
}

pub(super) fn resolve(id: usize, object: Uuid, endpoint: &str) -> Result<(), i32> {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let binding = registry.entries.get_mut(&id).ok_or(INVALID_BINDING)?;
    if binding.server {
        return Err(WRONG_KIND);
    }
    if binding.parts.id != object {
        return Err(INVALID_BINDING);
    }
    if binding.parts.endpoint.is_empty() {
        binding.parts.endpoint = endpoint.as_bytes().to_vec();
        binding.dynamic = true;
    }
    Ok(())
}

pub(super) unsafe fn dynamic_endpoint<T: Text>(id: usize, out: *mut *mut T) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    match peer(id) {
        Err(e) => e,
        Ok(peer) if peer.dynamic => put(out, &T::encode(&peer.endpoint)),
        Ok(_) => {
            out.write_unaligned(ptr::null_mut());
            OK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_exports_have_the_win64_option_and_output_widths() {
        macro_rules! check {
            ($name:ident($($ty:ty),*)) => {{
                let entry: unsafe extern "win64" fn($($ty),*) -> i32 = $name;
                assert_eq!(crate::lookup("rpcrt4.dll", stringify!($name)), Some(entry as *const ()));
            }};
        }
        check!(RpcMgmtSetComTimeout(usize, u32));
        check!(RpcMgmtInqComTimeout(usize, *mut u32));
        check!(RpcBindingSetOption(usize, u32, usize));
        check!(RpcBindingInqOption(usize, u32, *mut usize));
        check!(RpcBindingVectorFree(*mut *mut u8));
    }

    unsafe fn local() -> usize {
        let mut h = 0;
        assert_eq!(
            RpcBindingFromStringBindingA(b"ncalrpc:.[local]\0".as_ptr(), &mut h),
            OK
        );
        assert_ne!(h, 0);
        h
    }

    #[test]
    fn communication_timeout_is_a_per_binding_hint_preserved_on_reset() {
        unsafe {
            let mut h = local();
            let mut storage = [0x5au8; 6];
            let out = storage.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(RpcMgmtInqComTimeout(h, out), OK);
            assert_eq!(out.read_unaligned(), 5);
            for value in 0..=10 {
                assert_eq!(RpcMgmtSetComTimeout(h, value), OK);
                assert_eq!(RpcMgmtInqComTimeout(h, out), OK);
                assert_eq!(out.read_unaligned(), value);
            }
            for invalid in [11, u32::MAX] {
                assert_eq!(RpcMgmtSetComTimeout(h, invalid), 1709);
            }
            assert_eq!(RpcMgmtInqComTimeout(h, ptr::null_mut()), INVALID_ARG);
            assert_eq!(RpcMgmtInqComTimeout(h, usize::MAX as *mut u32), INVALID_ARG);
            let mut copy = 0;
            assert_eq!(RpcBindingCopy(h, &mut copy), OK);
            assert_eq!(RpcMgmtSetComTimeout(h, 2), OK);
            assert_eq!(RpcBindingReset(copy), OK);
            assert_eq!(RpcMgmtInqComTimeout(copy, out), OK);
            assert_eq!(out.read_unaligned(), 10);
            assert_eq!(render(copy).unwrap(), "ncalrpc:.");
            assert_eq!(RpcMgmtInqComTimeout(h, out), OK);
            assert_eq!(out.read_unaligned(), 2);
            assert_eq!(render(h).unwrap(), "ncalrpc:.[local]");
            let stale = copy;
            assert_eq!(RpcBindingFree(&mut copy), OK);
            assert_eq!(RpcMgmtSetComTimeout(stale, 1), INVALID_BINDING);
            assert_eq!(RpcMgmtInqComTimeout(stale, out), INVALID_BINDING);
            assert_eq!(out.read_unaligned(), 2);
            assert_eq!((storage[0], storage[5]), (0x5a, 0x5a));
            assert_eq!(RpcBindingFree(&mut h), OK);
        }
    }

    #[test]
    fn local_options_distinguish_no_association_from_an_unsupported_transport() {
        unsafe {
            let mut h = local();
            let mut storage = [0xa5u8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<usize>();
            // No call has been made on this handle. RPC_C_OPT_DONT_LINGER
            // needs a live association, even for local RPC.
            assert_eq!(RpcBindingSetOption(h, 13, 1), 1701);
            for option in [7, 12, u32::MAX] {
                assert_eq!(RpcBindingSetOption(h, option, usize::MAX), CANNOT_SUPPORT);
                assert_eq!(RpcBindingInqOption(h, option, out), CANNOT_SUPPORT);
            }
            assert_eq!(RpcBindingInqOption(h, 12, ptr::null_mut()), INVALID_ARG);
            assert_eq!(
                RpcBindingInqOption(h, 12, usize::MAX as *mut usize),
                INVALID_ARG
            );
            let stale = h;
            assert_eq!(RpcBindingFree(&mut h), OK);
            assert_eq!(RpcBindingSetOption(stale, 13, 1), INVALID_BINDING);
            assert_eq!(RpcBindingInqOption(stale, 12, out), INVALID_BINDING);
            assert_eq!(storage, [0xa5; 10]);
        }
    }

    unsafe fn make_vector(handles: &[usize]) -> *mut u8 {
        let block = I_RpcAllocate((8 + size_of_val(handles)) as u32).cast::<u8>();
        assert!(!block.is_null());
        block
            .cast::<[u32; 2]>()
            .write_unaligned([handles.len() as u32, 0xa5a5a5a5]);
        for (i, &handle) in handles.iter().enumerate() {
            block.cast::<usize>().add(i + 1).write_unaligned(handle);
        }
        block
    }

    #[test]
    fn binding_vectors_release_live_entries_and_accept_multiple_removed_entries() {
        unsafe {
            let (a, b, mut unrelated) = (local(), local(), local());
            let mut storage = [0x5au8; 10];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            slot.write_unaligned(make_vector(&[0, b, 0, a]));
            assert_eq!(RpcBindingVectorFree(slot), OK);
            assert!(slot.read_unaligned().is_null());
            assert_eq!((storage[0], storage[9]), (0x5a, 0x5a));
            assert_eq!(RpcBindingReset(a), INVALID_BINDING);
            assert_eq!(RpcBindingReset(b), INVALID_BINDING);
            assert_eq!(RpcBindingFree(&mut unrelated), OK);
            let mut empty = make_vector(&[]);
            assert_eq!(RpcBindingVectorFree(&mut empty), OK);
            assert!(empty.is_null());
        }
    }

    #[test]
    fn malformed_binding_vector_preserves_every_live_handle_and_the_vector() {
        unsafe {
            assert_eq!(RpcBindingVectorFree(ptr::null_mut()), INVALID_ARG);
            let mut empty = ptr::null_mut();
            assert_eq!(RpcBindingVectorFree(&mut empty), INVALID_ARG);
            let (h, mut stale) = (local(), local());
            let block = make_vector(&[h, stale]);
            let mut slot = block;
            assert_eq!(RpcBindingFree(&mut stale), OK);
            assert_eq!(RpcBindingVectorFree(&mut slot), INVALID_BINDING);
            let tail = block.add(16).cast::<usize>();
            tail.write_unaligned(h);
            assert_eq!(RpcBindingVectorFree(&mut slot), INVALID_ARG);
            block.cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(RpcBindingVectorFree(&mut slot), INVALID_ARG);
            block.cast::<u32>().write_unaligned(2);
            tail.write_unaligned(block as usize);
            assert_eq!(RpcBindingVectorFree(tail.cast()), INVALID_ARG);
            assert_eq!(slot, block);
            assert_eq!(RpcBindingReset(h), OK);
            tail.write_unaligned(0);
            assert_eq!(RpcBindingVectorFree(&mut slot), OK);
            assert!(slot.is_null());
            assert_eq!(RpcBindingReset(h), INVALID_BINDING);
        }
    }

    #[test]
    fn compose_checks_uuid_with_or_without_an_output_and_preserves_spelling() {
        unsafe {
            let none = ptr::null();
            let bad = b"00000000-0000-0000-0000-00000000000Z\0";
            let proto = b"ncalrpc\0".as_ptr();
            let mut s = ptr::dangling_mut();
            assert_eq!(
                RpcStringBindingComposeA(bad.as_ptr(), proto, none, none, none, &mut s),
                INVALID_STRING_UUID
            );
            assert!(s.is_null());
            let obj = b"6B29FC40-CA47-1067-B31D-00DD010662DA\0";
            assert_eq!(
                RpcStringBindingComposeA(obj.as_ptr(), proto, none, none, none, ptr::null_mut()),
                OK
            );
            assert_eq!(
                RpcStringBindingComposeA(obj.as_ptr(), proto, none, none, none, &mut s),
                OK
            );
            assert_eq!(
                component(s).unwrap(),
                b"6B29FC40-CA47-1067-B31D-00DD010662DA@ncalrpc:"
            );
            assert_eq!(RpcStringFreeA(&mut s), OK);
            let mut wide = obj.map(u16::from);
            let none = ptr::null();
            assert_eq!(
                RpcStringBindingComposeW(wide.as_ptr(), none, none, none, none, ptr::null_mut()),
                OK
            );
            wide[0] = 0x0136;
            assert_eq!(
                RpcStringBindingComposeW(wide.as_ptr(), none, none, none, none, ptr::null_mut()),
                INVALID_STRING_UUID
            );
            let mut h = local();
            assert_eq!(RpcBindingToStringBindingA(h, ptr::null_mut()), OK);
            assert_eq!(RpcBindingToStringBindingW(h, ptr::null_mut()), OK);
            let stale = h;
            assert_eq!(RpcBindingFree(&mut h), OK);
            assert_eq!(
                RpcBindingToStringBindingA(stale, ptr::null_mut()),
                INVALID_BINDING
            );
            assert_eq!(
                RpcBindingToStringBindingW(stale, ptr::null_mut()),
                INVALID_BINDING
            );
        }
    }

    #[test]
    fn local_machine_name_is_the_configured_guest_identity() {
        unsafe {
            let name = crate::config::app_config()
                .computer_name
                .to_ascii_lowercase();
            let input = format!("ncalrpc:{name}[service]");
            let wide = crate::strings::to_wide_z(&input);
            let mut h = 0;
            assert_eq!(RpcBindingFromStringBindingW(wide.as_ptr(), &mut h), OK);
            assert_eq!(render(h).unwrap(), input);
            assert_eq!(RpcBindingFree(&mut h), OK);

            let foreign = crate::strings::to_wide_z(&format!("ncalrpc:{name}-other[service]"));
            assert_eq!(RpcBindingFromStringBindingW(foreign.as_ptr(), &mut h), 1707);
            assert_eq!(h, 0);
        }
    }

    #[test]
    fn protocol_specific_addresses_parse_without_enabling_remote_bindings() {
        unsafe {
            let skip = ptr::null_mut();
            for (input, expected) in [
                ("ncacn_ip_tcp:2001:db8::1[443]", "2001:db8::1"),
                ("ncacn_at_dsp:host@zone[endpoint=app]", "host@zone"),
            ] {
                let text = std::ffi::CString::new(input).unwrap();
                let mut address = ptr::null_mut();
                assert_eq!(
                    RpcStringBindingParseA(
                        text.as_ptr().cast(),
                        skip,
                        skip,
                        &mut address,
                        skip,
                        skip
                    ),
                    OK
                );
                assert_eq!(component(address).unwrap(), expected.as_bytes());
                assert_eq!(RpcStringFreeA(&mut address), OK);
                let mut h = 1;
                assert_eq!(
                    RpcBindingFromStringBindingA(text.as_ptr().cast(), &mut h),
                    1703
                );
                assert_eq!(h, 0);
            }
            for input in [
                "ncacn_foo:.",
                "ncadg_unknown:.",
                "NcAlRpc:.[local]",
                ":[local]",
            ] {
                let text = crate::strings::to_wide_z(input);
                let mut h = 1;
                assert_eq!(RpcBindingFromStringBindingW(text.as_ptr(), &mut h), 1704);
                assert_eq!(h, 0);
            }
            for input in [r"ncalrpc:[path\\name]", "ncalrpc:[two words]"] {
                let text = crate::strings::to_wide_z(input);
                let mut h = 1;
                assert_eq!(RpcBindingFromStringBindingW(text.as_ptr(), &mut h), 1706);
                assert_eq!(h, 0);
            }
        }
    }
}
