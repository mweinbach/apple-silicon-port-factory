//! UUID operations adapted from Wine 12.0-rc2 dlls/rpcrt4/rpcrt4_main.c.
//! Copyright 2000 Huw D M Davies for CodeWeavers. LGPL-2.1-or-later.

use super::{Uuid, INVALID_ARG, INVALID_STRING_UUID, OK};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

// A NULL UUID represents nil. Reject an unreadable non-NULL UUID through
// the RPC status slot. Snapshot all inputs before writing an aliased status.
pub(super) unsafe fn inputs<const N: usize>(ids: [*const u8; N], status: *mut i32) -> Option<[Uuid; N]> {
    if !status.is_null() && !super::writable_slot(status) {
        return None;
    }
    let mut values = [[0; 16]; N];
    for (id, value) in ids.into_iter().zip(&mut values) {
        if !id.is_null() {
            if !super::readable_slot(id.cast::<Uuid>()) {
                if !status.is_null() {
                    status.write_unaligned(INVALID_ARG);
                }
                return None;
            }
            *value = id.cast::<Uuid>().read_unaligned();
        }
    }
    if !status.is_null() {
        status.write_unaligned(OK);
    }
    Some(values)
}

pub(super) fn parse(s: &str) -> Result<Uuid, i32> {
    if s.len() != 36 || !s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(INVALID_STRING_UUID);
    }
    super::super::ole32::parse_guid_str(s).ok_or(INVALID_STRING_UUID)
}

pub(super) unsafe fn from_string<T: super::binding::Unit>(s: *const T, out: *mut u8) -> i32 {
    if !super::writable_slot(out.cast::<Uuid>()) {
        return INVALID_ARG;
    }
    if s.is_null() {
        return super::UuidCreateNil(out);
    }
    // The grammar is ASCII for both APIs. Reject truncation and non-ASCII
    // WCHARs without reading past the first NUL or committing a partial UUID.
    let mut text = [0u8; 36];
    let input = match super::binding::bounded(s, text.len() + 1) {
        Ok(value) if value.len() == text.len() => value,
        _ => return INVALID_STRING_UUID,
    };
    for (byte, unit) in text.iter_mut().zip(input) {
        let c = unit.into();
        if !(1..=127).contains(&c) {
            return INVALID_STRING_UUID;
        }
        *byte = c as u8;
    }
    match parse(std::str::from_utf8(&text).unwrap()) {
        Ok(bytes) => {
            out.cast::<Uuid>().write_unaligned(bytes);
            OK
        }
        Err(status) => status,
    }
}

pub(super) fn compare(mut a: Uuid, mut b: Uuid) -> i32 {
    // Data1, Data2 and Data3 are compared as unsigned integers. Data4 is
    // already stored in lexical order.
    for id in [&mut a, &mut b] {
        id[..4].reverse();
        id[4..6].reverse();
        id[6..8].reverse();
    }
    a.cmp(&b) as i32
}

pub(super) fn hash(id: Uuid) -> u16 {
    // FreeDCE's checksum uses signed 16-bit accumulators. The second sum
    // wraps before the final promoted C integer arithmetic for dense UUIDs.
    let mut c0 = 0i16;
    let mut c1 = 0i16;
    for byte in id {
        c0 += i16::from(byte);
        c1 = c1.wrapping_add(c0);
    }
    let x = (-i32::from(c1)).rem_euclid(255);
    let y = (i32::from(c1) - i32::from(c0)).rem_euclid(255);
    (y * 256 + x) as u16
}

pub(super) fn sequential() -> Uuid {
    // Use the local-only v1 fallback without consulting a network adapter.
    // The clock sequence and multicast node stay constant in this process.
    static TAIL: LazyLock<[u8; 8]> = LazyLock::new(|| {
        let mut tail: [u8; 8] = super::super::new_guid()[8..].try_into().unwrap();
        tail[2] |= 1;
        tail
    });
    static LAST: AtomicU64 = AtomicU64::new(0);
    // Difference in 100-ns ticks between the UUID and FILETIME epochs.
    const EPOCH: u64 = 5_748_192_000_000_000;
    let now = crate::types::now_filetime().wrapping_add(EPOCH) & ((1 << 60) - 1);
    let mut last = LAST.load(Ordering::Relaxed);
    let timestamp = loop {
        // A coarse, frozen or regressing guest clock must never spin waiting
        // for a tick or reuse one within this process.
        let next = now.max(last + 1);
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(current) => last = current,
        }
    };
    let mut id = [0; 16];
    id[..8].copy_from_slice(&(timestamp | (1 << 60)).to_le_bytes());
    id[8..].copy_from_slice(&*TAIL);
    id
}
