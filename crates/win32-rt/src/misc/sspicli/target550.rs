//! AMD64 sspicli.dll 26100.712: CredMarshalTargetInfo (158e0),
//! CredUnmarshalTargetInfo (df60), and 6-bit helpers (14584, 1295c, 12a2c,
//! e560, e6b4). Local in-process metadata serializer only.

use crate::heap::{OutputSpan, ResultOwner};
use crate::kernel32::{guest::RecordInput, memory};
use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::{err, NTSTATUS};

const MAGIC: u32 = 0x9185_6535;
const TARGET_INFO_BYTES: usize = 0x48;
const WIRE_HEADER_BYTES: usize = 0x1c;
const WIRE_HEADER_ENCODED: usize = 76;
const WIRE_TRAILER_ENCODED: usize = 12;
const UNMARSHAL_BASE_ALLOC: usize = 0x56;
const MAX_UNMARSHAL_ALLOC: usize = 0x1a4e;
const MAX_CRED_TYPES: usize = 0x3ef;
const MAX_MARSHAL_TYPES: usize = 4096;
const MAX_NAME_UNITS: usize = 0x8000;
const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xC000_009Au32 as i32;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789#-";

fn encoded_bytes(raw_len: usize) -> usize {
    let chars = (raw_len / 3) * 4
        + match raw_len % 3 {
            0 => 0,
            1 => 2,
            _ => 3,
        };
    chars * 2
}

fn encode_six_bit(src: &[u8], out: &mut Vec<u8>) {
    for chunk in src.chunks(3) {
        let mut word = 0u32;
        for (i, &b) in chunk.iter().enumerate() {
            word |= u32::from(b) << (i * 8);
        }
        let chars = match chunk.len() {
            1 => 2,
            2 => 3,
            _ => 4,
        };
        for i in 0..chars {
            let unit = u16::from(ALPHABET[((word >> (i * 6)) & 0x3f) as usize]);
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
}

fn decode_six_bit_char(unit: u16) -> Option<u32> {
    match unit {
        0x41..=0x5a => Some(u32::from(unit - 0x41)),
        0x61..=0x7a => Some(u32::from(unit - 0x47)),
        0x30..=0x39 => Some(u32::from(unit + 4)),
        0x23 => Some(62),
        0x2d => Some(63),
        _ => None,
    }
}

fn decode_six_bit(src: &[u8], dst: &mut [u8]) -> bool {
    let mut pos = 0usize;
    for chunk in dst.chunks_mut(3) {
        let chars = match chunk.len() {
            1 => 2,
            2 => 3,
            _ => 4,
        };
        let mut word = 0u32;
        for i in 0..chars {
            let Some(pair) = src.get(pos..pos + 2) else {
                return false;
            };
            pos += 2;
            let Some(val) = decode_six_bit_char(u16::from_le_bytes([pair[0], pair[1]])) else {
                return false;
            };
            word |= val << (i * 6);
        }
        chunk.copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
    }
    true
}

fn writable(addr: usize, len: usize) -> bool {
    addr != 0 && memory::inaccessible(addr, len, true).is_none()
}

fn overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn read_guest_vec(src: *const u8, len: usize) -> Result<Vec<u8>, NTSTATUS> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let input = RecordInput::new(src as usize, len).ok_or(STATUS_ACCESS_VIOLATION)?;
    let mut bytes = vec![0u8; len];
    input.copy(src, &mut bytes).then_some(bytes).ok_or(STATUS_ACCESS_VIOLATION)
}

unsafe fn alloc_local(bytes: &[u8], links: &[(usize, usize)]) -> Result<*mut u8, NTSTATUS> {
    let block = memory::LocalAlloc(0, bytes.len()).cast::<u8>();
    if block.is_null() {
        return Err(STATUS_INSUFFICIENT_RESOURCES);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), block, bytes.len());
    for &(at, offset) in links {
        block
            .add(at)
            .cast::<usize>()
            .write_unaligned(block.add(offset) as usize);
    }
    ResultOwner::CredFree.register(block as usize);
    Ok(block)
}

unsafe fn marshal_snapshot(info: *const u8) -> Result<(Vec<u8>, u32), NTSTATUS> {
    let raw = read_guest_vec(info, TARGET_INFO_BYTES)?;
    let flags = u32::from_le_bytes(raw[0x38..0x3c].try_into().unwrap());
    let cred_type_count = u32::from_le_bytes(raw[0x3c..0x40].try_into().unwrap()) as usize;
    if cred_type_count > MAX_MARSHAL_TYPES {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut strings: [Vec<u8>; 7] = Default::default();
    let mut header = [0u8; WIRE_HEADER_BYTES];
    header[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    header[4..8].copy_from_slice(&flags.to_le_bytes());
    header[8..12].copy_from_slice(&(cred_type_count as u32).to_le_bytes());
    let mut strings_bytes = 0usize;
    for (i, slot) in strings.iter_mut().enumerate() {
        let ptr = usize::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap()) as *const u16;
        if !ptr.is_null() {
            *slot = match RecordInput::wide_bytes(ptr, MAX_NAME_UNITS) {
                Ok(bytes) => bytes,
                Err(err::ERROR_NOACCESS) => return Err(STATUS_ACCESS_VIOLATION),
                Err(_) => return Err(STATUS_INVALID_PARAMETER),
            };
            let byte_len = slot.len();
            header[12 + i * 2..14 + i * 2].copy_from_slice(&(byte_len as u16).to_le_bytes());
            strings_bytes += byte_len;
        }
    }
    let types_ptr = usize::from_le_bytes(raw[0x40..0x48].try_into().unwrap()) as *const u8;
    let types_raw = read_guest_vec(types_ptr, cred_type_count * 4)?;
    let total =
        WIRE_HEADER_ENCODED + encoded_bytes(types_raw.len()) + strings_bytes + WIRE_TRAILER_ENCODED;
    let total_u32 = u32::try_from(total).map_err(|_| STATUS_INVALID_PARAMETER)?;
    let mut wire = Vec::with_capacity(total + 2);
    encode_six_bit(&header, &mut wire);
    encode_six_bit(&types_raw, &mut wire);
    for s in &strings {
        wire.extend_from_slice(s);
    }
    encode_six_bit(&total_u32.to_le_bytes(), &mut wire);
    wire.extend_from_slice(&[0, 0]);
    debug_assert_eq!(wire.len(), total + 2);
    Ok((wire, total_u32))
}

struct ParsedHeader {
    input: RecordInput,
    marshal_size: u32,
    body_addr: usize,
    flags: u32,
    cred_type_count: usize,
    types_enc_len: usize,
    str_lens: [usize; 7],
    strings_len: usize,
}

unsafe fn parse_wire_header(buffer: *const u16, size: u32) -> Result<ParsedHeader, NTSTATUS> {
    let total = size as usize;
    if total <= WIRE_TRAILER_ENCODED || total & 1 != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let end = (buffer as usize)
        .checked_add(total)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    let trailer_addr = end - WIRE_TRAILER_ENCODED;
    let input = RecordInput::new(trailer_addr, WIRE_TRAILER_ENCODED).ok_or(STATUS_ACCESS_VIOLATION)?;
    let mut trailer = [0; WIRE_TRAILER_ENCODED];
    if !input.copy(trailer_addr as *const u8, &mut trailer) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut size_raw = [0u8; 4];
    if !decode_six_bit(&trailer, &mut size_raw) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let marshal_size = u32::from_le_bytes(size_raw);
    let marshal_len = marshal_size as usize;
    if marshal_len < WIRE_HEADER_ENCODED + WIRE_TRAILER_ENCODED
        || marshal_len > total
        || marshal_len & 1 != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let start = end - marshal_len;
    let mut header_enc = [0; WIRE_HEADER_ENCODED];
    if !input.copy(start as *const u8, &mut header_enc) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut header = [0u8; WIRE_HEADER_BYTES];
    if !decode_six_bit(&header_enc, &mut header) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if u32::from_le_bytes(header[0..4].try_into().unwrap()) != MAGIC {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let flags = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let cred_type_count = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    if cred_type_count > MAX_CRED_TYPES {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut str_lens = [0usize; 7];
    let mut strings_len = 0usize;
    for (i, slot) in str_lens.iter_mut().enumerate() {
        let len = u16::from_le_bytes(header[12 + i * 2..14 + i * 2].try_into().unwrap()) as usize;
        if len & 1 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        *slot = len;
        strings_len += len;
    }
    let types_enc_len = encoded_bytes(cred_type_count * 4);
    if WIRE_HEADER_ENCODED + types_enc_len + strings_len + WIRE_TRAILER_ENCODED != marshal_len {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(ParsedHeader {
        input,
        marshal_size,
        body_addr: start + WIRE_HEADER_ENCODED,
        flags,
        cred_type_count,
        types_enc_len,
        str_lens,
        strings_len,
    })
}

pub unsafe extern "win64" fn CredMarshalTargetInfo(
    info: *const u8,
    buffer: *mut *mut u16,
    size: *mut u32,
) -> NTSTATUS {
    let (wire, marshal_size) = match marshal_snapshot(info) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let Some(buf_span) = OutputSpan::capture(buffer as usize, 8, writable) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(size_span) = OutputSpan::capture(size as usize, 4, writable) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if overlap(buffer as usize, 8, size as usize, 4) {
        return STATUS_INVALID_PARAMETER;
    }
    let block = match alloc_local(&wire, &[]) {
        Ok(ptr) => ptr,
        Err(status) => return status,
    };
    if !buf_span.publish(Some(&size_span), || {
        size.write_unaligned(marshal_size);
        buffer.write_unaligned(block.cast());
    }) {
        memory::LocalFree(block.cast());
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CredUnmarshalTargetInfo(
    buffer: *const u16,
    size: u32,
    info: *mut *mut u8,
    consumed: *mut u32,
) -> NTSTATUS {
    let parsed = match parse_wire_header(buffer, size) {
        Ok(value) => value,
        Err(status) => return status,
    };
    if info.is_null() {
        if !consumed.is_null() {
            let Some(span) = OutputSpan::capture(consumed as usize, 4, writable) else {
                return STATUS_ACCESS_VIOLATION;
            };
            if !span.publish(None, || consumed.write_unaligned(parsed.marshal_size)) {
                return STATUS_ACCESS_VIOLATION;
            }
        }
        return STATUS_SUCCESS;
    }
    let types_raw_len = parsed.cred_type_count * 4;
    let alloc_size = UNMARSHAL_BASE_ALLOC + types_raw_len + parsed.strings_len;
    if alloc_size > MAX_UNMARSHAL_ALLOC {
        return STATUS_INVALID_PARAMETER;
    }
    let mut body = vec![0; parsed.types_enc_len + parsed.strings_len];
    if !parsed.input.copy(parsed.body_addr as *const u8, &mut body) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut packed = vec![0u8; alloc_size];
    packed[0x38..0x3c].copy_from_slice(&parsed.flags.to_le_bytes());
    packed[0x3c..0x40].copy_from_slice(&(parsed.cred_type_count as u32).to_le_bytes());
    let mut links = Vec::with_capacity(8);
    let mut write_at = TARGET_INFO_BYTES;
    if parsed.cred_type_count != 0 {
        if !decode_six_bit(
            &body[..parsed.types_enc_len],
            &mut packed[write_at..write_at + types_raw_len],
        ) {
            return STATUS_INVALID_PARAMETER;
        }
        links.push((0x40, write_at));
        write_at += types_raw_len;
    }
    let mut read_at = parsed.types_enc_len;
    for (i, &len) in parsed.str_lens.iter().enumerate() {
        if len != 0 {
            links.push((i * 8, write_at));
            packed[write_at..write_at + len].copy_from_slice(&body[read_at..read_at + len]);
            read_at += len;
            write_at += len + 2;
        }
    }
    let Some(info_span) = OutputSpan::capture(info as usize, 8, writable) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let consumed_span = if consumed.is_null() {
        None
    } else {
        let Some(span) = OutputSpan::capture(consumed as usize, 4, writable) else {
            return STATUS_ACCESS_VIOLATION;
        };
        if overlap(info as usize, 8, consumed as usize, 4) {
            return STATUS_INVALID_PARAMETER;
        }
        Some(span)
    };
    let block = match alloc_local(&packed, &links) {
        Ok(ptr) => ptr,
        Err(status) => return status,
    };
    if !info_span.publish(consumed_span.as_ref(), || {
        if !consumed.is_null() {
            consumed.write_unaligned(parsed.marshal_size);
        }
        info.write_unaligned(block);
    }) {
        memory::LocalFree(block.cast());
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::CredFree;
    use crate::heap::{process_heap, HEAP_REALLOC_IN_PLACE_ONLY};
    use crate::kernel32::memory::{
        HeapReAlloc, LocalFree, LocalReAlloc, LocalSize, VirtualAlloc, VirtualFree, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
    };
    use crate::misc::secur32::SspiLocalFree;
    use crate::teb::{last_error, set_last_error};
    use std::ptr::{null, null_mut};

    fn make_info(
        ptrs: [*const u16; 7],
        flags: u32,
        types: Option<&[u32]>,
        bogus_types_ptr: usize,
    ) -> [u8; TARGET_INFO_BYTES] {
        let mut raw = [0u8; TARGET_INFO_BYTES];
        for (i, p) in ptrs.iter().enumerate() {
            raw[i * 8..i * 8 + 8].copy_from_slice(&(*p as usize).to_le_bytes());
        }
        raw[0x38..0x3c].copy_from_slice(&flags.to_le_bytes());
        match types {
            Some(slice) => {
                raw[0x3c..0x40].copy_from_slice(&(slice.len() as u32).to_le_bytes());
                raw[0x40..0x48].copy_from_slice(&(slice.as_ptr() as usize).to_le_bytes());
            }
            None => {
                raw[0x40..0x48].copy_from_slice(&bogus_types_ptr.to_le_bytes());
            }
        }
        raw
    }

    unsafe fn read_wide_units(ptr: *const u16) -> Vec<u16> {
        let mut out = Vec::new();
        let mut i = 0usize;
        loop {
            let u = ptr.add(i).read_unaligned();
            if u == 0 {
                return out;
            }
            out.push(u);
            i += 1;
        }
    }

    #[test]
    fn empty_wire_vector_roundtrip_and_last_error() {
        unsafe {
            set_last_error(0x55aa);
            let input = make_info([null(); 7], 0, None, 0xdead_beef);
            let mut wire = null_mut();
            let mut size = 0u32;
            assert_eq!(
                CredMarshalTargetInfo(input.as_ptr(), &mut wire, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(last_error(), 0x55aa);
            assert_eq!(size, 88);
            assert_eq!(LocalSize(wire.cast()), 90);
            assert!(ResultOwner::CredFree.owns(wire as usize));

            let expected: Vec<u16> = "1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAYBAAAA"
                .encode_utf16()
                .collect();
            assert_eq!(read_wide_units(wire), expected);

            let mut out_info = null_mut();
            let mut consumed = 0u32;
            assert_eq!(
                CredUnmarshalTargetInfo(wire, size, &mut out_info, &mut consumed),
                STATUS_SUCCESS
            );
            assert_eq!(last_error(), 0x55aa);
            assert_eq!(consumed, 88);
            assert_eq!(LocalSize(out_info.cast()), UNMARSHAL_BASE_ALLOC);
            assert!(ResultOwner::CredFree.owns(out_info as usize));
            for i in 0..7 {
                assert_eq!(out_info.add(i * 8).cast::<usize>().read_unaligned(), 0);
            }
            assert_eq!(out_info.add(0x38).cast::<u32>().read_unaligned(), 0);
            assert_eq!(out_info.add(0x3c).cast::<u32>().read_unaligned(), 0);
            assert_eq!(out_info.add(0x40).cast::<usize>().read_unaligned(), 0);

            SspiLocalFree(wire.cast());
            assert!(!ResultOwner::CredFree.owns(wire as usize));
            CredFree(out_info.cast());
            assert!(!ResultOwner::CredFree.owns(out_info as usize));
        }
    }

    #[test]
    fn partial_groups_unaligned_access_prefix_and_surrogates() {
        unsafe {
            let s0 = [0x41u16, 0xd800, 0];
            let s1 = [0u16];
            let s2 = [0x68u16, 0x6f, 0x73, 0x74, 0];
            let s6 = [0x70u16, 0x6b, 0x67, 0];
            for types in [
                &[0x1234_5678u32][..],
                &[1u32, 0x89ab_cdef][..],
                &[1u32, 2, 3][..],
            ] {
                let raw = make_info(
                    [s0.as_ptr(), s1.as_ptr(), s2.as_ptr(), null(), null(), null(), s6.as_ptr()],
                    0x0000_0007,
                    Some(types),
                    0,
                );
                let mut unaligned_in = vec![0x5au8; TARGET_INFO_BYTES + 2];
                unaligned_in[1..1 + TARGET_INFO_BYTES].copy_from_slice(&raw);
                let mut out_buf_slot = [0xa5u8; 10];
                let mut out_size_slot = [0x5au8; 6];
                let out_buf_ptr = out_buf_slot.as_mut_ptr().add(1).cast::<*mut u16>();
                let out_size_ptr = out_size_slot.as_mut_ptr().add(1).cast::<u32>();

                assert_eq!(
                    CredMarshalTargetInfo(
                        unaligned_in.as_ptr().add(1),
                        out_buf_ptr,
                        out_size_ptr
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(out_buf_slot[0], 0xa5);
                assert_eq!(out_buf_slot[9], 0xa5);
                assert_eq!(out_size_slot[0], 0x5a);
                assert_eq!(out_size_slot[5], 0x5a);

                let wire = out_buf_ptr.read_unaligned();
                let size = out_size_ptr.read_unaligned();
                let prefix = [b'p' as u16, b'r' as u16, b'e' as u16];
                let mut combined = vec![0x77u8; 1 + prefix.len() * 2 + size as usize];
                for (i, u) in prefix.iter().enumerate() {
                    combined[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
                }
                std::ptr::copy_nonoverlapping(
                    wire.cast::<u8>(),
                    combined.as_mut_ptr().add(1 + prefix.len() * 2),
                    size as usize,
                );

                // Set unused high bits in partial 6-bit groups (header byte 27, trailer byte 3,
                // and 2-DWORD CredTypes tail) to verify retail ignores them.
                let tail_start = 1 + prefix.len() * 2;
                let hdr_last = tail_start + WIRE_HEADER_ENCODED - 2;
                combined[hdr_last..hdr_last + 2].copy_from_slice(&(b'#' as u16).to_le_bytes());
                if types.len() == 2 {
                    let t_last = tail_start + WIRE_HEADER_ENCODED + encoded_bytes(8) - 2;
                    let orig_t = u16::from_le_bytes([combined[t_last], combined[t_last + 1]]);
                    let tweaked_t = ALPHABET[(decode_six_bit_char(orig_t).unwrap() | 0x30) as usize];
                    combined[t_last..t_last + 2].copy_from_slice(&u16::from(tweaked_t).to_le_bytes());
                }
                let trl_last = combined.len() - 2;
                let orig = u16::from_le_bytes([combined[trl_last], combined[trl_last + 1]]);
                let tweaked = ALPHABET[(decode_six_bit_char(orig).unwrap() | 0x3c) as usize];
                combined[trl_last..trl_last + 2].copy_from_slice(&u16::from(tweaked).to_le_bytes());

                let mut info_slot = [0x33u8; 10];
                let mut cons_slot = [0x44u8; 6];
                let info_out = info_slot.as_mut_ptr().add(1).cast::<*mut u8>();
                let cons_out = cons_slot.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(
                    CredUnmarshalTargetInfo(
                        combined.as_ptr().add(1).cast(),
                        (prefix.len() * 2) as u32 + size,
                        info_out,
                        cons_out,
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(cons_out.read_unaligned(), size);
                let out = info_out.read_unaligned();
                assert_eq!(out.add(0x38).cast::<u32>().read_unaligned(), 7);
                assert_eq!(
                    out.add(0x3c).cast::<u32>().read_unaligned() as usize,
                    types.len()
                );
                let out_types = out.add(0x40).cast::<*const u32>().read_unaligned();
                assert_eq!(out_types.cast::<u8>(), out.add(TARGET_INFO_BYTES));
                for (i, &t) in types.iter().enumerate() {
                    assert_eq!(out_types.add(i).read_unaligned(), t);
                }
                assert_eq!(
                    read_wide_units(out.cast::<*const u16>().read_unaligned()),
                    &s0[..2]
                );
                assert!(out.add(8).cast::<*const u16>().read_unaligned().is_null());
                assert_eq!(
                    read_wide_units(out.add(16).cast::<*const u16>().read_unaligned()),
                    &s2[..4]
                );
                assert_eq!(
                    read_wide_units(out.add(48).cast::<*const u16>().read_unaligned()),
                    &s6[..3]
                );
                assert!(LocalFree(wire.cast()).is_null());
                assert!(LocalFree(out.cast()).is_null());
            }
        }
    }

    #[test]
    fn validation_only_optional_outputs_and_caps() {
        unsafe {
            // Exact 0x1a4e alloc boundary (86 + 6648 = 6734) succeeds; 6650 bytes fails
            // allocating path but succeeds validation-only (info == NULL).
            for (wchars, ok_alloc) in [(3324usize, true), (3325usize, false)] {
                let mut wide = vec![b'x' as u16; wchars];
                wide.push(0);
                let raw = make_info([wide.as_ptr(), null(), null(), null(), null(), null(), null()], 0, None, 0);
                let mut wire = null_mut();
                let mut size = 0u32;
                assert_eq!(CredMarshalTargetInfo(raw.as_ptr(), &mut wire, &mut size), STATUS_SUCCESS);

                let mut consumed = 0u32;
                assert_eq!(CredUnmarshalTargetInfo(wire, size, null_mut(), null_mut()), STATUS_SUCCESS);
                assert_eq!(CredUnmarshalTargetInfo(wire, size, null_mut(), &mut consumed), STATUS_SUCCESS);
                assert_eq!(consumed, size);

                let sentinel = 0x1234usize as *mut u8;
                let mut out_info = sentinel;
                let mut out_cons = 0x9999u32;
                let st = CredUnmarshalTargetInfo(wire, size, &mut out_info, &mut out_cons);
                if ok_alloc {
                    assert_eq!(st, STATUS_SUCCESS);
                    assert_eq!(out_cons, size);
                    assert_eq!(LocalSize(out_info.cast()), MAX_UNMARSHAL_ALLOC);
                    assert!(LocalFree(out_info.cast()).is_null());
                } else {
                    assert_eq!(st, STATUS_INVALID_PARAMETER);
                    assert_eq!(out_info, sentinel);
                    assert_eq!(out_cons, 0x9999);
                }
                assert!(LocalFree(wire.cast()).is_null());
            }

            // CredTypeCount cap 0x3ef (1007) succeeds; 1008 fails both paths.
            for (count, ok) in [(MAX_CRED_TYPES, true), (MAX_CRED_TYPES + 1, false)] {
                let types = vec![1u32; count];
                let raw = make_info([null(); 7], 0, Some(&types), 0);
                let mut wire = null_mut();
                let mut size = 0u32;
                assert_eq!(CredMarshalTargetInfo(raw.as_ptr(), &mut wire, &mut size), STATUS_SUCCESS);
                let mut out_info = null_mut();
                let expected = if ok { STATUS_SUCCESS } else { STATUS_INVALID_PARAMETER };
                assert_eq!(CredUnmarshalTargetInfo(wire, size, null_mut(), null_mut()), expected);
                assert_eq!(CredUnmarshalTargetInfo(wire, size, &mut out_info, null_mut()), expected);
                if ok {
                    assert!(!out_info.is_null());
                    assert!(LocalFree(out_info.cast()).is_null());
                }
                assert!(LocalFree(wire.cast()).is_null());
            }

            // Validation-only skips CredTypes 6-bit validation; allocating path rejects it.
            let types = [42u32];
            let raw = make_info([null(); 7], 0, Some(&types), 0);
            let mut wire = null_mut();
            let mut size = 0u32;
            assert_eq!(CredMarshalTargetInfo(raw.as_ptr(), &mut wire, &mut size), STATUS_SUCCESS);
            wire.add(WIRE_HEADER_ENCODED / 2).write_unaligned(b'!' as u16);
            assert_eq!(CredUnmarshalTargetInfo(wire, size, null_mut(), null_mut()), STATUS_SUCCESS);
            let mut out_info = null_mut();
            assert_eq!(
                CredUnmarshalTargetInfo(wire, size, &mut out_info, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert!(out_info.is_null());
            assert!(LocalFree(wire.cast()).is_null());
        }
    }

    #[test]
    fn error_paths_overlap_and_result_pin_lifetime() {
        unsafe {
            set_last_error(0x7777);
            let empty = make_info([null(); 7], 0, None, 0);
            let mut wire = null_mut();
            let mut size = 0u32;
            assert_eq!(
                CredMarshalTargetInfo(null(), &mut wire, &mut size),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                CredMarshalTargetInfo(empty.as_ptr(), null_mut(), &mut size),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                CredMarshalTargetInfo(empty.as_ptr(), &mut wire, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            let mut overlap_buf = [0u8; 16];
            assert_eq!(
                CredMarshalTargetInfo(
                    empty.as_ptr(),
                    overlap_buf.as_mut_ptr().cast(),
                    overlap_buf.as_mut_ptr().add(4).cast(),
                ),
                STATUS_INVALID_PARAMETER
            );

            let ro = VirtualAlloc(null_mut(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
            assert!(!ro.is_null());
            assert_eq!(
                CredMarshalTargetInfo(empty.as_ptr(), ro.cast(), &mut size),
                STATUS_ACCESS_VIOLATION
            );

            assert_eq!(CredMarshalTargetInfo(empty.as_ptr(), &mut wire, &mut size), STATUS_SUCCESS);
            assert_eq!(CredUnmarshalTargetInfo(wire, 12, null_mut(), null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(CredUnmarshalTargetInfo(wire, 87, null_mut(), null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                CredUnmarshalTargetInfo((usize::MAX - 4) as *const u16, 16, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut bad_magic: Vec<u16> = read_wide_units(wire);
            bad_magic[0] = b'A' as u16;
            assert_eq!(
                CredUnmarshalTargetInfo(bad_magic.as_ptr(), size, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut bad_trailer: Vec<u16> = read_wide_units(wire);
            *bad_trailer.last_mut().unwrap() = b'=' as u16;
            assert_eq!(
                CredUnmarshalTargetInfo(bad_trailer.as_ptr(), size, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut odd_hdr = [0u8; WIRE_HEADER_BYTES];
            odd_hdr[0..4].copy_from_slice(&MAGIC.to_le_bytes());
            odd_hdr[12..14].copy_from_slice(&3u16.to_le_bytes());
            odd_hdr[14..16].copy_from_slice(&1u16.to_le_bytes());
            let mut odd_wire = Vec::new();
            encode_six_bit(&odd_hdr, &mut odd_wire);
            odd_wire.extend_from_slice(&[b'a', 0, b'b', 0]);
            encode_six_bit(&(odd_wire.len() as u32 + 12).to_le_bytes(), &mut odd_wire);
            assert_eq!(
                CredUnmarshalTargetInfo(
                    odd_wire.as_ptr().cast(),
                    odd_wire.len() as u32,
                    null_mut(),
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                CredUnmarshalTargetInfo(wire, size, ro.cast(), null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                CredUnmarshalTargetInfo(
                    wire,
                    size,
                    overlap_buf.as_mut_ptr().cast(),
                    overlap_buf.as_mut_ptr().add(4).cast(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(last_error(), 0x7777);
            assert_ne!(VirtualFree(ro, 0, MEM_RELEASE), 0);

            // ResultPin preserves ownership across failed realloc and retires it on success.
            let mut out = null_mut();
            assert_eq!(CredUnmarshalTargetInfo(wire, size, &mut out, null_mut()), STATUS_SUCCESS);
            let addr = out as usize;
            assert!(ResultOwner::CredFree.owns(addr));
            assert!(HeapReAlloc(process_heap(), HEAP_REALLOC_IN_PLACE_ONLY, out.cast(), 4096).is_null());
            assert!(ResultOwner::CredFree.owns(addr));
            let shrunk = LocalReAlloc(out.cast(), 24, 0);
            assert_eq!(shrunk, out.cast());
            assert!(!ResultOwner::CredFree.owns(addr));
            CredFree(out.cast());
            assert_eq!(LocalSize(shrunk), 24);
            assert!(LocalFree(shrunk).is_null());
            assert!(LocalFree(wire.cast()).is_null());
        }
    }
}
