//! RPC string grammar and owned binding descriptors.
//! Component grammar adapted from Wine 12.0-rc2 dlls/rpcrt4/rpc_binding.c.
//! Copyright 2001 Ove Kåven, TransGaming Technologies, 2003 Mike Hearn,
//! 2004 Filip Navara, 2006 CodeWeavers. LGPL-2.1-or-later.

use super::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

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
    while value.len() < maximum {
        let offset = value.len().checked_mul(width).ok_or(INVALID_ARG)?;
        let addr = (input as usize).checked_add(offset).ok_or(INVALID_ARG)?;
        let count = ((4096 - (addr & 4095)) / width).max(1).min(maximum - value.len());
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
    Err(STRING_TOO_LONG)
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
        quote(&mut result, obj, false);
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
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    out.write_unaligned(ptr::null_mut());
    let mut fields = [const { Vec::new() }; 5];
    for (field, input) in fields.iter_mut().zip(inputs) {
        *field = match component(input) {
            Ok(value) => value,
            Err(e) => return e,
        };
    }
    match compose_units(fields.each_ref().map(Vec::as_slice)) {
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

// String decomposition is independent of supported transports.
fn split<T: Unit>(mut s: &[T]) -> Result<Components<T>, i32> {
    let (first, sep) = field(&mut s, b"@:[]")?;
    let (object, id, protocol) = match sep {
        Some(b'@') => {
            let mut text = [0u8; 36];
            if first.len() != text.len() {
                return Err(INVALID_STRING_UUID);
            }
            for (dst, &src) in text.iter_mut().zip(&first) {
                *dst = u8::try_from(src.into()).map_err(|_| INVALID_STRING_UUID)?;
            }
            let id = uuid::parse(std::str::from_utf8(&text).map_err(|_| INVALID_STRING_UUID)?)?;
            let (protocol, sep) = field(&mut s, b"@:[]")?;
            if sep != Some(b':') {
                return Err(INVALID_STRING_BINDING);
            }
            (first, id, protocol)
        }
        Some(b':') => (Vec::new(), [0; 16], first),
        _ => return Err(INVALID_STRING_BINDING),
    };
    let (address, sep) = field(&mut s, b"[]:@")?;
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
#[derive(Default)]
struct Descriptors {
    last: usize,
    entries: HashMap<usize, Components<u8>>,
}

static DESCRIPTORS: LazyLock<Mutex<Descriptors>> = LazyLock::new(Default::default);

impl Descriptors {
    fn insert(&mut self, parts: Components<u8>) -> Result<usize, i32> {
        let id = self.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        self.entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.entries.insert(id, parts);
        self.last = id;
        Ok(id)
    }
}

fn descriptor(input: String) -> Result<Components<u8>, i32> {
    if input.len() >= MAX_STRING {
        return Err(STRING_TOO_LONG);
    }
    let mut parts = split(input.as_bytes())?;
    if !parts.protocol.eq_ignore_ascii_case(b"ncalrpc") {
        return Err(if parts.protocol.starts_with(b"ncacn_") || parts.protocol.starts_with(b"ncadg_") {
            1703 // RPC_S_PROTSEQ_NOT_SUPPORTED
        } else {
            1704 // RPC_S_INVALID_RPC_PROTSEQ
        });
    }
    if !parts.address.is_empty() && parts.address != b"." && !parts.address.eq_ignore_ascii_case(b"localhost") {
        return Err(1707); // RPC_S_INVALID_NET_ADDR
    }
    let endpoint = std::str::from_utf8(&parts.endpoint).map_err(|_| INVALID_STRING_BINDING)?;
    if !parts.options.is_empty() || endpoint.get(..9).is_some_and(|s| s.eq_ignore_ascii_case("security=")) {
        return Err(1724); // RPC_S_INVALID_NETWORK_OPTIONS
    }
    if endpoint.encode_utf16().count() > 255 {
        return Err(1706); // RPC_S_INVALID_ENDPOINT_FORMAT
    }
    // RpcBindingToStringBinding omits a nil object and canonicalizes hex.
    if parts.id == [0; 16] {
        parts.object.clear();
    } else {
        parts.object.make_ascii_lowercase();
    }
    Ok(parts)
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

pub(super) fn discard(id: usize) -> bool {
    crate::thread::defer_lock(&DESCRIPTORS).entries.remove(&id).is_some()
}

pub(super) fn reset(id: usize) -> i32 {
    let mut registry = crate::thread::defer_lock(&DESCRIPTORS);
    let Some(parts) = registry.entries.get_mut(&id) else {
        return INVALID_BINDING;
    };
    parts.endpoint.clear();
    OK
}

pub(super) fn render(id: usize) -> Result<String, i32> {
    let registry = crate::thread::defer_lock(&DESCRIPTORS);
    let parts = registry.entries.get(&id).ok_or(INVALID_BINDING)?;
    let text = compose_units([
        &parts.object, &parts.protocol, &parts.address, &parts.endpoint, &parts.options,
    ])?;
    String::from_utf8(text).map_err(|_| INVALID_STRING_BINDING)
}
