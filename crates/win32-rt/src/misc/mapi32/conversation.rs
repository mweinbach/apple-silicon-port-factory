//! ScCreateConversationIndex. Export names from Wine 12.0-rc2
//! dlls/{mapi32,mapistub}/*.spec (LGPL-2.1-or-later).
//! Microsoft [MS-OXOMSG] 2.2.1.3 and Appendix A, notes 2 and 3.
//! Use the Outlook timestamp layout for local MAPI conversation indexes.

use super::validation::{readable, writable};
use super::*;
use crate::kernel32::time::GetTickCount;
use crate::types::now_filetime;

const HEADER: usize = 22;
const LEVEL: usize = 5;

fn header(now: u64, mut guid: [u8; 16]) -> [u8; HEADER] {
    let mut data = [0; HEADER];
    data[0] = 1;
    // Outlook retains FILETIME bits 55..16. The first octet of this
    // structure is the reserved marker, independent of the time.
    data[1..6].copy_from_slice(&now.to_be_bytes()[1..6]);
    // A Windows GUID stores Data1/2/3 in native little-endian order.
    guid[..4].reverse();
    guid[4..6].reverse();
    guid[6..8].reverse();
    data[6..].copy_from_slice(&guid);
    data
}

fn response(timestamp: [u8; 5], now: u64, random: u8) -> [u8; LEVEL] {
    let mut base = [0; 8];
    base[1..6].copy_from_slice(&timestamp);
    // The discarded high byte does not participate in the delta mask
    // or either encoded range. Compute the difference modulo 2^56.
    let diff = now.wrapping_sub(u64::from_be_bytes(base)) & 0x00ff_ffff_ffff_ffff;
    let code = if (diff >> 32) & 0x00fe_0000 == 0 {
        (diff >> 18) as u32
    } else {
        0x8000_0000 | (diff >> 23) as u32
    };
    let mut data = [0; LEVEL];
    data[..4].copy_from_slice(&code.to_be_bytes());
    data[4] = random;
    data
}

// The protocol leaves the random octet implementation-defined. Follow
// MAPI's "Tracking Conversations" tick-based nibble and rolling sequence.
fn random_byte(tick: u32) -> u8 {
    static SEQUENCE: AtomicU32 = AtomicU32::new(0);
    let seq = (tick >> 4).wrapping_add(SEQUENCE.fetch_add(1, Ordering::Relaxed));
    ((tick as u8) << 4) | (seq as u8 & 0xf)
}

pub(crate) unsafe extern "win64" fn ScCreateConversationIndex(
    parent_size: ULONG,
    parent: *const BYTE,
    size: *mut ULONG,
    out: *mut *mut BYTE,
) -> SCODE {
    if !writable(size as usize, 4) || !writable(out as usize, 8) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let n = parent_size as usize;
    let bytes = if n == 0 {
        HEADER
    } else {
        if n < HEADER
            || (n - HEADER) % LEVEL != 0
            || n + LEVEL > ULONG::MAX as usize
            || !readable(parent as usize, n)
            || parent.read() != 1
        {
            return MAPI_E_INVALID_PARAMETER;
        }
        n + LEVEL
    };
    let mut buffer = ptr::null_mut();
    let result = MAPIAllocateBuffer(bytes as ULONG, &mut buffer);
    if result < 0 {
        return result;
    }
    let dst = buffer.cast::<BYTE>();
    let now = now_filetime();
    if n == 0 {
        dst.cast::<[u8; HEADER]>()
            .write_unaligned(header(now, crate::misc::new_guid()));
    } else {
        let time = parent.add(1).cast::<[u8; 5]>().read_unaligned();
        // Every level is relative to the original header. Keep even the
        // random octets of all preceding responses unchanged.
        ptr::copy_nonoverlapping(parent, dst, n);
        dst.add(n).cast::<[u8; LEVEL]>().write_unaligned(response(
            time,
            now,
            random_byte(GetTickCount()),
        ));
    }
    size.write_unaligned(bytes as ULONG);
    out.write_unaligned(dst);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlook_header_and_delta_encoding_cross_the_correct_threshold() {
        let base = 0x0123_4567_89ab_0000;
        let guid = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        assert_eq!(
            header(base + 0xffff, guid),
            [
                1, 0x23, 0x45, 0x67, 0x89, 0xab, 3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14,
                15
            ]
        );
        let timestamp = [0x23, 0x45, 0x67, 0x89, 0xab];
        assert_eq!(response(timestamp, base + (1 << 18), 7), [0, 0, 0, 1, 7]);
        assert_eq!(
            response(timestamp, base + (1 << 49) - 1, 0xaa),
            [0x7f, 0xff, 0xff, 0xff, 0xaa]
        );
        assert_eq!(
            response(timestamp, base + (1 << 49), 0xbb),
            [0x84, 0, 0, 0, 0xbb]
        );
        assert_ne!(random_byte(3), random_byte(3));
    }

    #[test]
    fn conversation_indexes_are_owned_buffers_with_preserved_parent_levels() {
        type Create =
            unsafe extern "win64" fn(ULONG, *const BYTE, *mut ULONG, *mut *mut BYTE) -> SCODE;
        for dll in ["mapi32.dll", "mapistub.dll"] {
            unsafe {
                let raw = crate::lookup(dll, "ScCreateConversationIndex@16").unwrap();
                assert_eq!(raw, ScCreateConversationIndex as Create as *const ());
                assert_eq!(Some(raw), crate::lookup_ordinal(dll, 244));
                let create = std::mem::transmute::<*const (), Create>(raw);
                let mut storage = [0xcdu8; 15];
                let size = storage.as_mut_ptr().add(1).cast::<ULONG>();
                let out = storage.as_mut_ptr().add(6).cast::<*mut BYTE>();
                assert_eq!(create(0, ptr::null(), size, out), S_OK);
                let root = out.read_unaligned();
                assert_eq!(size.read_unaligned(), 22);
                assert_eq!(root.read(), 1);
                assert_eq!(root.add(12).read() & 0xf0, 0x40);
                assert_eq!(root.add(14).read() & 0xc0, 0x80);
                assert_eq!(create(0, ptr::null(), size, out), S_OK);
                let other = out.read_unaligned();
                assert_ne!(
                    root.cast::<[u8; HEADER]>().read_unaligned(),
                    other.cast::<[u8; HEADER]>().read_unaligned()
                );
                assert_eq!(MAPIFreeBuffer(other.cast()), 0);
                assert_eq!(create(22, root, size, out), S_OK);
                let child = out.read_unaligned();
                assert_eq!(size.read_unaligned(), 27);
                assert_eq!(
                    root.cast::<[u8; HEADER]>().read_unaligned(),
                    child.cast::<[u8; HEADER]>().read_unaligned()
                );
                assert_eq!(MAPIFreeBuffer(root.cast()), 0);
                assert_eq!(create(27, child, size, out), S_OK);
                let next = out.read_unaligned();
                assert_eq!(size.read_unaligned(), 32);
                assert_eq!(
                    next.cast::<[u8; 27]>().read_unaligned(),
                    child.cast::<[u8; 27]>().read_unaligned()
                );
                assert_eq!(MAPIFreeBuffer(child.cast()), 0);
                assert_eq!((storage[0], storage[5], storage[14]), (0xcd, 0xcd, 0xcd));
                let saved = storage;
                let invalid = [0u8; HEADER];
                for (n, src) in [
                    (22, ptr::null()),
                    (21, next.cast_const()),
                    (28, next.cast_const()),
                    (22, invalid.as_ptr()),
                    (ULONG::MAX, next.cast_const()),
                ] {
                    assert_eq!(create(n, src, size, out), E_INVALIDARG);
                }
                assert_eq!(create(0, ptr::null(), ptr::null_mut(), out), E_INVALIDARG);
                assert_eq!(create(0, ptr::null(), size, ptr::null_mut()), E_INVALIDARG);
                assert_eq!(storage, saved);
                assert_eq!(MAPIFreeBuffer(next.cast()), 0);
            }
        }
    }
}
