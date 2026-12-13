//! Caller-owned A_SHA (SHA-1), MD4 and MD5 streaming contexts.
//!
//! Adapted from Wine 12.0-rc2, dlls/ntdll/crypt.c.
//! Copyright 2001 Nikos Mavroyanopoulos, 2004 Hans Leidekker and Filip Navara.
//! Based on public domain code by Steve Reid (SHA-1) and Colin Plumb (MD4 and MD5).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, copy, copy_nonoverlapping};

// Guests can inspect or copy partially consumed contexts. CommonCrypto's
// opaque streaming handles cannot represent these NT layouts.
#[repr(C)]
struct ShaCtx {
    reserved: [u32; 6],
    state: [u32; 5],
    bytes: [u32; 2], // high, low
    buffer: [u8; 64],
}

#[repr(C)]
struct Md4Ctx {
    state: [u32; 4],
    bits: [u32; 2], // low, high
    buffer: [u8; 64],
    digest: [u8; 16],
}

const _: () = {
    assert!(size_of::<ShaCtx>() == 116);
    assert!(offset_of!(ShaCtx, state) == 24);
    assert!(offset_of!(ShaCtx, bytes) == 44);
    assert!(offset_of!(ShaCtx, buffer) == 52);
    assert!(size_of::<Md4Ctx>() == 104);
    assert!(offset_of!(Md4Ctx, bits) == 16);
    assert!(offset_of!(Md4Ctx, buffer) == 24);
    assert!(offset_of!(Md4Ctx, digest) == 88);
};

// Read only the occupied buffer prefix. Init leaves the other bytes untouched
// and the guest may have allocated the context on an uninitialized stack.
unsafe fn absorb(
    buffer: *mut [u8; 64],
    mut used: usize,
    mut src: *const u8,
    mut len: usize,
    mut compress: impl FnMut(&mut [u8; 64]),
) {
    if len < 64 - used {
        copy(src, buffer.cast::<u8>().add(used), len);
        return;
    }

    let mut block = [0u8; 64];
    copy_nonoverlapping(buffer.cast::<u8>(), block.as_mut_ptr(), used);
    while len >= 64 - used {
        let take = 64 - used;
        copy_nonoverlapping(src, block.as_mut_ptr().add(used), take);
        compress(&mut block);
        src = src.add(take);
        len -= take;
        used = 0;
    }
    // NT retains the last compressed block after the new partial prefix.
    copy_nonoverlapping(src, block.as_mut_ptr(), len);
    buffer.write_unaligned(block);
}

unsafe fn finish(
    buffer: *mut [u8; 64],
    used: usize,
    bit_length: [u8; 8],
    compress: impl FnMut(&mut [u8; 64]),
) {
    let mut padding = [0u8; 72];
    let pad = if used < 56 { 56 - used } else { 120 - used };
    padding[0] = 0x80;
    padding[pad..pad + 8].copy_from_slice(&bit_length);
    absorb(buffer, used, padding.as_ptr(), pad + 8, compress);
}

fn words(block: &[u8; 64], decode: fn([u8; 4]) -> u32) -> [u32; 16] {
    let mut words = [0; 16];
    for (word, chunk) in words.iter_mut().zip(block.chunks_exact(4)) {
        *word = decode(chunk.try_into().unwrap());
    }
    words
}

fn sha1_block(state: &mut [u32; 5], block: &mut [u8; 64]) {
    let mut w = words(block, u32::from_be_bytes);
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for i in 0..80 {
        let j = i % 16;
        if i >= 16 {
            w[j] = (w[(i - 3) % 16] ^ w[(i - 8) % 16] ^ w[(i - 14) % 16] ^ w[j]).rotate_left(1);
        }
        let (f, k) = match i {
            0..=19 => ((b & c) | (!b & d), 0x5a827999),
            20..=39 => (b ^ c ^ d, 0x6ed9eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(w[j]);
        [a, b, c, d, e] = [next, a, b.rotate_left(30), c, d];
    }
    for (word, value) in state.iter_mut().zip([a, b, c, d, e]) {
        *word = word.wrapping_add(value);
    }
    // A_SHA expands its sixteen-word rolling schedule in place.
    for (chunk, word) in block.chunks_exact_mut(4).zip(w) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
}

pub unsafe extern "win64" fn A_SHAInit(ctx: *mut u8) {
    if ctx.is_null() {
        return;
    }
    let ctx = ctx.cast::<ShaCtx>();
    addr_of_mut!((*ctx).state)
        .write_unaligned([0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0]);
    addr_of_mut!((*ctx).bytes).write_unaligned([0, 0]);
}

pub unsafe extern "win64" fn A_SHAUpdate(ctx: *mut u8, buf: *const u8, len: u32) {
    if ctx.is_null() || buf.is_null() || len == 0 {
        return;
    }
    let ctx = ctx.cast::<ShaCtx>();
    let bytes = addr_of_mut!((*ctx).bytes);
    let [high, low] = bytes.read_unaligned();
    let (new_low, carry) = low.overflowing_add(len);
    // Wine also adds the top three bits of each input length to the high word.
    let new_high = high.wrapping_add((len >> 29) + u32::from(carry));
    bytes.write_unaligned([new_high, new_low]);

    let mut state = addr_of_mut!((*ctx).state).read_unaligned();
    absorb(
        addr_of_mut!((*ctx).buffer),
        (low & 63) as usize,
        buf,
        len as usize,
        |block| sha1_block(&mut state, block),
    );
    addr_of_mut!((*ctx).state).write_unaligned(state);
}

pub unsafe extern "win64" fn A_SHAFinal(ctx: *mut u8, result: *mut u32) {
    if ctx.is_null() || result.is_null() {
        return;
    }
    let sha = ctx.cast::<ShaCtx>();
    let [high, low] = addr_of_mut!((*sha).bytes).read_unaligned();
    let bytes = (u64::from(high) << 32) | u64::from(low);
    let mut state = addr_of_mut!((*sha).state).read_unaligned();
    finish(
        addr_of_mut!((*sha).buffer),
        (low & 63) as usize,
        (bytes << 3).to_be_bytes(),
        |block| sha1_block(&mut state, block),
    );
    result
        .cast::<[u32; 5]>()
        .write_unaligned(state.map(u32::to_be));
    A_SHAInit(ctx);
}

fn md4_block(state: &mut [u32; 4], block: &[u8; 64]) {
    const ORDER: [[usize; 16]; 3] = [
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15],
        [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15],
    ];
    const ROTATIONS: [[u32; 4]; 3] = [[3, 7, 11, 19], [3, 5, 9, 13], [3, 9, 11, 15]];
    const K: [u32; 3] = [0, 0x5a827999, 0x6ed9eba1];
    let w = words(block, u32::from_le_bytes);
    let [mut a, mut b, mut c, mut d] = *state;
    for (round, order) in ORDER.iter().enumerate() {
        for (i, &j) in order.iter().enumerate() {
            let f = match round {
                0 => (b & c) | (!b & d),
                1 => (b & c) | (b & d) | (c & d),
                _ => b ^ c ^ d,
            };
            let next = a
                .wrapping_add(f)
                .wrapping_add(w[j])
                .wrapping_add(K[round])
                .rotate_left(ROTATIONS[round][i % 4]);
            [a, b, c, d] = [d, next, b, c];
        }
    }
    for (word, value) in state.iter_mut().zip([a, b, c, d]) {
        *word = word.wrapping_add(value);
    }
}

pub unsafe extern "win64" fn MD4Init(ctx: *mut u8) {
    if ctx.is_null() {
        return;
    }
    let ctx = ctx.cast::<Md4Ctx>();
    addr_of_mut!((*ctx).state).write_unaligned([0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476]);
    addr_of_mut!((*ctx).bits).write_unaligned([0, 0]);
}

pub unsafe extern "win64" fn MD4Update(ctx: *mut u8, buf: *const u8, len: u32) {
    if ctx.is_null() || buf.is_null() || len == 0 {
        return;
    }
    let ctx = ctx.cast::<Md4Ctx>();
    let bits = addr_of_mut!((*ctx).bits);
    let [low, high] = bits.read_unaligned();
    let count = (u64::from(high) << 32) | u64::from(low);
    let new_count = count.wrapping_add(u64::from(len) << 3);
    bits.write_unaligned([new_count as u32, (new_count >> 32) as u32]);

    let mut state = addr_of_mut!((*ctx).state).read_unaligned();
    absorb(
        addr_of_mut!((*ctx).buffer),
        ((low >> 3) & 63) as usize,
        buf,
        len as usize,
        |block| md4_block(&mut state, block),
    );
    addr_of_mut!((*ctx).state).write_unaligned(state);
}

pub unsafe extern "win64" fn MD4Final(ctx: *mut u8) {
    if ctx.is_null() {
        return;
    }
    let ctx = ctx.cast::<Md4Ctx>();
    let [low, high] = addr_of_mut!((*ctx).bits).read_unaligned();
    let count = (u64::from(high) << 32) | u64::from(low);
    let mut state = addr_of_mut!((*ctx).state).read_unaligned();
    finish(
        addr_of_mut!((*ctx).buffer),
        ((low >> 3) & 63) as usize,
        count.to_le_bytes(),
        |block| md4_block(&mut state, block),
    );
    // MD4Final retains the bit count and leaves the digest in both fields.
    addr_of_mut!((*ctx).state).write_unaligned(state);
    addr_of_mut!((*ctx).digest)
        .cast::<[u32; 4]>()
        .write_unaligned(state.map(u32::to_le));
}

// NT's MD5_CTX puts the two count words first, unlike MD4_CTX.
#[repr(C)]
struct Md5Ctx {
    bits: u64,
    state: [u32; 4],
    buffer: [u8; 64],
    digest: [u8; 16],
}
const _: () = {
    assert!(size_of::<Md5Ctx>() == 104);
    assert!(offset_of!(Md5Ctx, state) == 8);
    assert!(offset_of!(Md5Ctx, buffer) == 24);
    assert!(offset_of!(Md5Ctx, digest) == 88);
};

fn md5_block(state: &mut [u32; 4], block: &[u8; 64]) {
    // RFC 1321 sections 3.4 and A.3. The indexing pattern is periodic
    // within each round and every addition is modulo 2^32.
    const ROTATIONS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let input = words(block, u32::from_le_bytes);
    let [mut a, mut b, mut c, mut d] = *state;
    for (i, k) in K.into_iter().enumerate() {
        let (f, index) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), 5 * i + 1),
            2 => (b ^ c ^ d, 3 * i + 5),
            _ => (c ^ (b | !d), 7 * i),
        };
        let rotated = a
            .wrapping_add(f)
            .wrapping_add(k)
            .wrapping_add(input[index & 15])
            .rotate_left(ROTATIONS[i / 16][i % 4]);
        [a, b, c, d] = [d, b.wrapping_add(rotated), b, c];
    }
    for (word, value) in state.iter_mut().zip([a, b, c, d]) {
        *word = word.wrapping_add(value);
    }
}

pub unsafe extern "win64" fn MD5Init(ctx: *mut u8) {
    if ctx.is_null() {
        return;
    }
    let ctx = ctx.cast::<Md5Ctx>();
    addr_of_mut!((*ctx).bits).write_unaligned(0);
    addr_of_mut!((*ctx).state).write_unaligned([0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476]);
}

pub unsafe extern "win64" fn MD5Update(ctx: *mut u8, data: *const u8, len: u32) {
    if ctx.is_null() || data.is_null() || len == 0 {
        return;
    }
    let ctx = ctx.cast::<Md5Ctx>();
    let bits = addr_of_mut!((*ctx).bits);
    let count = bits.read_unaligned();
    bits.write_unaligned(count.wrapping_add(u64::from(len) << 3));
    let mut state = addr_of_mut!((*ctx).state).read_unaligned();
    absorb(
        addr_of_mut!((*ctx).buffer),
        ((count >> 3) & 63) as usize,
        data,
        len as usize,
        |block| md5_block(&mut state, block),
    );
    addr_of_mut!((*ctx).state).write_unaligned(state);
}

pub unsafe extern "win64" fn MD5Final(ctx: *mut u8) {
    if ctx.is_null() {
        return;
    }
    let ctx = ctx.cast::<Md5Ctx>();
    let count = addr_of_mut!((*ctx).bits).read_unaligned();
    let mut state = addr_of_mut!((*ctx).state).read_unaligned();
    finish(
        addr_of_mut!((*ctx).buffer),
        ((count >> 3) & 63) as usize,
        count.to_le_bytes(),
        |block| md5_block(&mut state, block),
    );
    addr_of_mut!((*ctx).state).write_unaligned(state);
    addr_of_mut!((*ctx).digest)
        .cast::<[u32; 4]>()
        .write_unaligned(state.map(u32::to_le));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::bcrypt::Digest;
    use std::ptr::{null, null_mut};

    #[test]
    fn digest_exports_have_exact_signatures_and_addresses() {
        type CtxFn = unsafe extern "win64" fn(*mut u8);
        type UpdateFn = unsafe extern "win64" fn(*mut u8, *const u8, u32);
        type ShaFinalFn = unsafe extern "win64" fn(*mut u8, *mut u32);
        for (name, expected) in [
            ("A_SHAInit", A_SHAInit as CtxFn as *const ()),
            ("A_SHAUpdate", A_SHAUpdate as UpdateFn as *const ()),
            ("A_SHAFinal", A_SHAFinal as ShaFinalFn as *const ()),
            ("MD4Init", MD4Init as CtxFn as *const ()),
            ("MD4Update", MD4Update as UpdateFn as *const ()),
            ("MD4Final", MD4Final as CtxFn as *const ()),
            ("MD5Init", MD5Init as CtxFn as *const ()),
            ("MD5Update", MD5Update as UpdateFn as *const ()),
            ("MD5Final", MD5Final as CtxFn as *const ()),
        ] {
            let direct = crate::ntdll::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            assert_eq!(direct.ptr.0, expected, "{name}");
            assert_eq!(crate::lookup("ntdll.dll", name), Some(expected), "{name}");
        }
    }

    #[test]
    fn unaligned_contexts_preserve_unused_bytes_and_finalize_differently() {
        let mut sha = [0x5au8; 118];
        let mut md4 = [0xa5u8; 106];
        let mut result = [0xccu8; 22];
        unsafe {
            let s = sha.as_mut_ptr().add(1);
            let m = md4.as_mut_ptr().add(1);
            let out = result.as_mut_ptr().add(1).cast();
            A_SHAInit(s);
            MD4Init(m);
            let sha_init = sha;
            assert_eq!(&sha[53..], &[0x5a; 65]);
            assert_eq!(&md4[25..], &[0xa5; 81]);
            A_SHAUpdate(s, b"abc".as_ptr(), 3);
            MD4Update(m, b"abc".as_ptr(), 3);
            assert_eq!(s.add(44).cast::<[u32; 2]>().read_unaligned(), [0, 3]);
            assert_eq!(m.add(16).cast::<[u32; 2]>().read_unaligned(), [24, 0]);
            assert_eq!(&sha[53..56], b"abc");
            assert_eq!(&md4[25..28], b"abc");
            A_SHAFinal(s, out);
            MD4Final(m);
            assert_eq!(&sha[..53], &sha_init[..53]);
            assert_eq!(&sha[..25], &[0x5a; 25]);
            assert_eq!(sha[117], 0x5a);
            assert_eq!((result[0], result[21]), (0xcc, 0xcc));
            assert_eq!(
                &result[1..21],
                &[
                    0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78,
                    0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
                ]
            );
            A_SHAFinal(s, out);
            assert_eq!(&result[1..21], Digest::Sha1.hash(b""));
            assert_eq!((md4[0], md4[105]), (0xa5, 0xa5));
            assert_eq!(
                &md4[89..105],
                &[
                    0xa4, 0x48, 0x01, 0x7a, 0xaf, 0x21, 0xd8, 0x52, 0x5f, 0xc1, 0x0a, 0xe8, 0x7a,
                    0xa6, 0x72, 0x9d,
                ]
            );
            assert_eq!(&md4[1..17], &md4[89..105]);
            assert_eq!(&md4[17..25], &24u64.to_le_bytes());
            assert_eq!(&md4[81..89], &24u64.to_le_bytes());
        }
    }

    #[test]
    fn copied_contexts_match_commoncrypto_across_padding_and_block_boundaries() {
        let data: [u8; 1025] = std::array::from_fn(|i| (i * 37 + 9) as u8);
        for len in [0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 1024] {
            let input = &data[1..1 + len];
            let (prefix, tail) = input.split_at(len / 3);
            let mut sha = [0u8; 116];
            let mut md4 = [0u8; 104];
            let mut result = [0u8; 20];
            unsafe {
                A_SHAInit(sha.as_mut_ptr());
                MD4Init(md4.as_mut_ptr());
                A_SHAUpdate(sha.as_mut_ptr(), prefix.as_ptr(), prefix.len() as u32);
                MD4Update(md4.as_mut_ptr(), prefix.as_ptr(), prefix.len() as u32);
                let mut resumed_sha = sha;
                let mut resumed_md4 = md4;
                A_SHAUpdate(resumed_sha.as_mut_ptr(), tail.as_ptr(), tail.len() as u32);
                MD4Update(resumed_md4.as_mut_ptr(), tail.as_ptr(), tail.len() as u32);
                A_SHAFinal(resumed_sha.as_mut_ptr(), result.as_mut_ptr().cast());
                MD4Final(resumed_md4.as_mut_ptr());
                assert_eq!(result.as_slice(), Digest::Sha1.hash(input), "SHA-1 {len}");
                assert_eq!(&resumed_md4[88..], Digest::Md4.hash(input), "MD4 {len}");
            }
        }
    }

    #[test]
    fn md5_uses_count_first_and_supports_forked_unaligned_contexts() {
        let data: [u8; 513] = std::array::from_fn(|i| (17 * i + 1) as u8);
        for n in [0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 512] {
            let mut bytes = [0xacu8; 106];
            let msg = &data[1..1 + n];
            unsafe {
                let p = bytes.as_mut_ptr().add(1);
                MD5Init(p);
                assert_eq!(p.cast::<u64>().read_unaligned(), 0);
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0x67452301);
                assert_eq!(&bytes[25..], &[0xac; 81]);
                MD5Update(p, std::ptr::null(), 1);
                MD5Update(p, msg.as_ptr(), (n / 3) as u32);
                let mut other = bytes;
                let q = other.as_mut_ptr().add(1);
                MD5Update(q, msg.as_ptr().add(n / 3), (n - n / 3) as u32);
                MD5Final(q);
                assert_eq!((other[0], other[105]), (0xac, 0xac));
                assert_eq!(&other[1..9], &(8 * n as u64).to_le_bytes());
                assert_eq!(&other[81..89], &other[1..9]);
                assert_eq!(&other[9..25], &other[89..105]);
                assert_eq!(&other[89..105], Digest::Md5.hash(msg), "MD5 {n}");
                MD5Final(p);
                assert_eq!(&bytes[89..105], Digest::Md5.hash(&msg[..n / 3]));
            }
        }
    }

    #[test]
    fn counters_carry_in_the_native_word_order_and_units() {
        let mut sha = [0u8; 116];
        let mut md4 = [0u8; 104];
        unsafe {
            let s = sha.as_mut_ptr();
            let m = md4.as_mut_ptr();
            A_SHAInit(s);
            MD4Init(m);
            let bytes = s.add(44).cast::<[u32; 2]>();
            let bits = m.add(16).cast::<[u32; 2]>();
            bytes.write_unaligned([7, u32::MAX]);
            bits.write_unaligned([u32::MAX - 7, 7]);
            A_SHAUpdate(s, b"!".as_ptr(), 1);
            MD4Update(m, b"!".as_ptr(), 1);
            assert_eq!(bytes.read_unaligned(), [8, 0]);
            assert_eq!(bits.read_unaligned(), [0, 8]);
            MD4Final(m);
            assert_eq!(&md4[80..88], &(8u64 << 32).to_le_bytes());
        }
    }

    #[test]
    fn null_pointers_and_empty_updates_leave_valid_buffers_untouched() {
        let mut sha = [0xabu8; 116];
        let mut md4 = [0xabu8; 104];
        let mut result = [0xccu32; 5];
        unsafe {
            A_SHAInit(null_mut());
            MD4Init(null_mut());
            A_SHAUpdate(null_mut(), b"x".as_ptr(), 1);
            MD4Update(null_mut(), b"x".as_ptr(), 1);
            A_SHAUpdate(sha.as_mut_ptr(), null(), 1);
            MD4Update(md4.as_mut_ptr(), null(), 1);
            A_SHAUpdate(sha.as_mut_ptr(), null(), 0);
            MD4Update(md4.as_mut_ptr(), null(), 0);
            A_SHAFinal(sha.as_mut_ptr(), null_mut());
            A_SHAFinal(null_mut(), result.as_mut_ptr());
            MD4Final(null_mut());
        }
        assert_eq!(sha, [0xab; 116]);
        assert_eq!(md4, [0xab; 104]);
        assert_eq!(result, [0xcc; 5]);
    }
}
