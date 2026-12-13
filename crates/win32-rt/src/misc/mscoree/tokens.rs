//! Assembly identity tokens. Adapted from Wine 12.0-rc2
//! dlls/fusion/assembly.c (Copyright 2008 James Hawkins) and include/
//! strongname.h, corerror.h, wincrypt.h. SPDX-License-Identifier: LGPL-2.1-or-later
//! A token identifies a key. Computing one does not establish a signature
//! or imply that an assembly is trusted. No managed image is executed.

use super::hash::record_failure;
use super::runtime::{file_error, ReadHandle};
use crate::kernel32::{
    file::{GetFileSizeEx, GetFileType, ReadFile},
    memory::{inaccessible, read_terminated_bytes},
};
use crate::misc::{bcrypt::Digest, clr::metadata::AssemblyImage};
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT};
use std::collections::HashMap;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{LazyLock, Mutex};

const BAD_IMAGE: HRESULT = 0x8007_000bu32 as i32;
const MISSING_NAME: HRESULT = 0x8013_141bu32 as i32;
const INVALID_KEY: HRESULT = 0x8013_141eu32 as i32;
const ECMA_KEY: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0];
const MAX_IMAGE: usize = 64 * 1024 * 1024;
const MAX_KEY: usize = 32 + 16384 / 8;
type Hr<T> = Result<T, HRESULT>;
type Outputs = (*mut *mut u8, *mut u32);

// Only buffers published by the strong-name APIs may be released here.
// A token and the optional public-key copy have independent lifetimes.
static RESULTS: LazyLock<Mutex<HashMap<usize, Box<[u8]>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub unsafe extern "win64" fn StrongNameFreeBuffer(buffer: *mut u8) {
    if !buffer.is_null() {
        let removed = RESULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(buffer as usize));
        drop(removed);
    }
}

fn public_key(bytes: &[u8]) -> Hr<()> {
    if bytes == ECMA_KEY {
        return Ok(());
    }
    if !(32..=MAX_KEY).contains(&bytes.len()) {
        return Err(INVALID_KEY);
    }
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    // StrongName PublicKeyBlob contains a CryptoAPI PUBLICKEYBLOB with a
    // PUBLICKEYSTRUC, an RSAPUBKEY and a little-endian modulus.
    if word(8) as usize != bytes.len() - 12
        || bytes[12..16] != [6, 2, 0, 0]
        || bytes[20..24] != *b"RSA1"
    {
        return Err(INVALID_KEY);
    }
    if !matches!(word(0), 0 | 0x2400)
        || !matches!(word(4), 0 | 0x8004 | 0x800c..=0x800e)
        || word(16) != 0x2400
    {
        log::warn!("StrongNameTokenFromPublicKey requires an RSA signing public key");
        return Err(INVALID_KEY);
    }
    let bits = word(24) as usize;
    let exponent = word(28);
    if bits == 0
        || bits % 8 != 0
        || bits / 8 != bytes.len() - 32
        || exponent < 3
        || exponent % 2 == 0
    {
        return Err(INVALID_KEY);
    }
    Ok(())
}

fn token(bytes: &[u8]) -> Hr<[u8; 8]> {
    public_key(bytes)?;
    let digest = Digest::Sha1.hash(bytes);
    let mut token = [0; 8];
    token.copy_from_slice(&digest[12..20]);
    token.reverse();
    Ok(token)
}

fn assembly_key(image: &[u8]) -> Hr<Vec<u8>> {
    let parsed = AssemblyImage::parse(image).map_err(|_| BAD_IMAGE)?;
    let root = parsed.cor20.metadata_rva;
    let len = parsed.cor20.metadata_size;
    let last = root
        .checked_add(len.checked_sub(1).ok_or(BAD_IMAGE)?)
        .ok_or(BAD_IMAGE)?;
    let begin = parsed.rva_to_offset(root).ok_or(BAD_IMAGE)?;
    let end = parsed.rva_to_offset(last).ok_or(BAD_IMAGE)?;
    if end >= image.len() || end.checked_sub(begin) != Some(len as usize - 1) {
        return Err(BAD_IMAGE);
    }
    let [row] = parsed.assemblies.as_slice() else {
        return Err(BAD_IMAGE);
    };
    if row.public_key == 0 {
        return Err(MISSING_NAME);
    }
    let key = parsed.get_blob(row.public_key);
    if key.is_empty() || key.len() > MAX_KEY {
        return Err(INVALID_KEY);
    }
    Ok(key.to_vec())
}

unsafe fn file_key(name: *const u16) -> Hr<Vec<u8>> {
    if name.is_null() {
        return Err(E_POINTER);
    }
    let raw = read_terminated_bytes::<2>(name as usize, 32768).map_err(file_error)?;
    let mut path: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if path.is_empty() {
        return Err(E_INVALIDARG);
    }
    if path.len() >= 2 && path[..2].iter().all(|&u| matches!(u, 47 | 92)) {
        log::warn!("StrongNameTokenFromAssembly requires a local assembly file");
        return Err(E_NOTIMPL);
    }
    path.push(0);
    let file = ReadHandle::open(path.as_ptr()).map_err(file_error)?;
    if GetFileType(file.0) != 1 {
        return Err(BAD_IMAGE);
    }
    let mut len = 0;
    if GetFileSizeEx(file.0, &mut len) == FALSE {
        return Err(file_error(crate::teb::last_error()));
    }
    let size = usize::try_from(len).map_err(|_| BAD_IMAGE)?;
    if size > MAX_IMAGE {
        log::warn!("StrongNameTokenFromAssembly cannot inspect files larger than 64 MiB");
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = vec![0; size];
    let mut got = 0;
    if ReadFile(
        file.0,
        bytes.as_mut_ptr().cast(),
        size as u32,
        &mut got,
        null_mut(),
    ) == FALSE
    {
        return Err(file_error(crate::teb::last_error()));
    }
    if got as usize != size {
        return Err(BAD_IMAGE);
    }
    assembly_key(&bytes)
}

fn outputs(token: Outputs, key: Option<Outputs>) -> Hr<()> {
    let mut regions = Vec::with_capacity(4);
    for (pointer, count) in std::iter::once(token).chain(key) {
        for (addr, len) in [(pointer as usize, 8usize), (count as usize, 4)] {
            if addr == 0 || inaccessible(addr, len, true).is_some() {
                return Err(E_POINTER);
            }
            let end = addr.checked_add(len).ok_or(E_POINTER)?;
            if regions
                .iter()
                .any(|&(start, stop)| addr < stop && start < end)
            {
                return Err(E_INVALIDARG);
            }
            regions.push((addr, end));
        }
    }
    Ok(())
}

unsafe fn publish(pair: Outputs, bytes: &[u8]) {
    let mut buffer = bytes.to_vec().into_boxed_slice();
    let p = buffer.as_mut_ptr();
    RESULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(p as usize, buffer);
    pair.0.write_unaligned(p);
    pair.1.write_unaligned(bytes.len() as u32);
}

unsafe fn generate(
    out: Outputs,
    public: Option<Outputs>,
    load: impl FnOnce() -> Hr<Vec<u8>>,
) -> Hr<()> {
    outputs(out, public)?;
    for (p, n) in std::iter::once(out).chain(public) {
        p.write_unaligned(null_mut());
        n.write_unaligned(0);
    }
    let bytes = load()?;
    let value = token(&bytes)?;
    outputs(out, public)?;
    publish(out, &value);
    if let Some(key) = public {
        publish(key, &bytes);
    }
    Ok(())
}

fn success(result: Hr<()>) -> u8 {
    match result {
        Ok(()) => 1,
        Err(hr) => {
            record_failure(hr);
            0
        }
    }
}

pub unsafe extern "win64" fn StrongNameTokenFromPublicKey(
    bytes: *const u8,
    size: u32,
    result: *mut *mut u8,
    length: *mut u32,
) -> u8 {
    success(generate((result, length), None, || {
        if !(16..=MAX_KEY).contains(&(size as usize)) {
            return Err(INVALID_KEY);
        }
        if bytes.is_null() || inaccessible(bytes as usize, size as usize, false).is_some() {
            return Err(E_POINTER);
        }
        let mut key = vec![0u8; size as usize];
        copy_nonoverlapping(bytes, key.as_mut_ptr(), key.len());
        Ok(key)
    }))
}

pub unsafe extern "win64" fn StrongNameTokenFromAssembly(
    name: *const u16,
    result: *mut *mut u8,
    length: *mut u32,
) -> u8 {
    success(generate((result, length), None, || file_key(name)))
}

pub unsafe extern "win64" fn StrongNameTokenFromAssemblyEx(
    name: *const u16,
    result: *mut *mut u8,
    length: *mut u32,
    key: *mut *mut u8,
    key_length: *mut u32,
) -> u8 {
    success(generate((result, length), Some((key, key_length)), || {
        file_key(name)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::misc::mscoree::hash::StrongNameErrorInfo;

    const ECMA_TOKEN: [u8; 8] = [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89];

    #[test]
    fn managed_metadata_requires_a_bounded_assembly_key_blob() {
        for pe32_plus in [false, true] {
            let mut b = TestAsmBuilder::new("Fixture");
            b.is_pe32_plus = pe32_plus;
            let index = b.add_blob(&ECMA_KEY);
            let mut image = b.build();
            // The test builder emits one unsigned Assembly row, SHA1, version 1.0.0.0.
            let mut marker = [0; 18];
            marker[..6].copy_from_slice(&[4, 128, 0, 0, 1, 0]);
            let offset = image.windows(18).position(|p| p == marker).unwrap();
            assert_eq!(assembly_key(&image), Err(MISSING_NAME));
            image[offset + 12] = 1;
            image[offset + 16..offset + 18].copy_from_slice(&(index as u16).to_le_bytes());
            let bytes = assembly_key(&image).unwrap();
            assert_eq!(bytes, ECMA_KEY);
            assert_eq!(token(&bytes), Ok(ECMA_TOKEN));
            assert_eq!(assembly_key(&image[..offset + 17]), Err(BAD_IMAGE));
            image[offset + 16..offset + 18].copy_from_slice(&0xfffeu16.to_le_bytes());
            assert_eq!(assembly_key(&image), Err(INVALID_KEY));
            image[0x20c..0x210].copy_from_slice(&u32::MAX.to_le_bytes());
            assert_eq!(assembly_key(&image), Err(BAD_IMAGE));
        }
    }

    #[test]
    fn rsa_blob_hashes_the_entire_envelope_and_checks_lengths() {
        let mut key = [0xa5u8; 96];
        for (slot, word) in key[..32]
            .chunks_exact_mut(4)
            .zip([0x2400u32, 0x8004, 84, 0x206, 0x2400, 0x31415352, 512, 65537])
        {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        // Independently computed SHA-1 low 64 bits in reverse byte order.
        assert_eq!(
            token(&key),
            Ok([0x26, 0xa5, 0x51, 0x70, 0x30, 0x70, 0xd5, 0x2e])
        );
        for offset in [8, 12, 16, 20, 24, 28] {
            let mut invalid = key;
            invalid[offset] ^= 1;
            assert_eq!(token(&invalid), Err(INVALID_KEY));
        }
        assert_eq!(token(&key[..95]), Err(INVALID_KEY));
    }

    #[test]
    fn token_buffers_unaligned_outputs_and_independent_release() {
        type Public = unsafe extern "win64" fn(*const u8, u32, *mut *mut u8, *mut u32) -> u8;
        type File = unsafe extern "win64" fn(*const u16, *mut *mut u8, *mut u32) -> u8;
        type Extended = unsafe extern "win64" fn(
            *const u16,
            *mut *mut u8,
            *mut u32,
            *mut *mut u8,
            *mut u32,
        ) -> u8;
        let from_key: Public = StrongNameTokenFromPublicKey;
        let from_file: File = StrongNameTokenFromAssembly;
        let from_file_ex: Extended = StrongNameTokenFromAssemblyEx;
        let free: unsafe extern "win64" fn(*mut u8) = StrongNameFreeBuffer;
        for (name, address) in [
            ("StrongNameTokenFromPublicKey", from_key as *const ()),
            ("StrongNameTokenFromAssembly", from_file as *const ()),
            ("StrongNameTokenFromAssemblyEx", from_file_ex as *const ()),
            ("StrongNameFreeBuffer", free as *const ()),
        ] {
            assert_eq!(crate::lookup("mscoree.dll", name), Some(address));
        }
        unsafe {
            let mut fields = [0xabu8; 15];
            let out = fields.as_mut_ptr().add(1).cast::<*mut u8>();
            let size = fields.as_mut_ptr().add(10).cast::<u32>();
            assert_eq!(from_key(ECMA_KEY.as_ptr(), 15, out, size), 0);
            assert_eq!(StrongNameErrorInfo(), INVALID_KEY);
            assert!(out.read_unaligned().is_null());
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(from_key(ECMA_KEY.as_ptr(), 16, out, out.cast()), 0);
            assert_eq!(StrongNameErrorInfo(), E_INVALIDARG);
            assert_eq!(from_key(ECMA_KEY.as_ptr(), 16, out, size), 1);
            assert_eq!(size.read_unaligned(), 8);
            let first = out.read_unaligned();
            assert_eq!(first.cast::<[u8; 8]>().read_unaligned(), ECMA_TOKEN);
            free(first);
            assert!(!RESULTS.lock().unwrap().contains_key(&(first as usize)));
            let mut public = null_mut();
            let mut count = 0;
            generate((out, size), Some((&mut public, &mut count)), || {
                Ok(ECMA_KEY.to_vec())
            })
            .unwrap();
            let second = out.read_unaligned();
            assert_ne!(second, public);
            assert_eq!(count, 16);
            free(second);
            free(second);
            free(fields.as_mut_ptr());
            assert!(RESULTS.lock().unwrap().contains_key(&(public as usize)));
            assert_eq!(public.cast::<[u8; 16]>().read_unaligned(), ECMA_KEY);
            free(public);
            assert!(!RESULTS.lock().unwrap().contains_key(&(public as usize)));
            assert_eq!([fields[0], fields[9], fields[14]], [0xab; 3]);
        }
    }
}
