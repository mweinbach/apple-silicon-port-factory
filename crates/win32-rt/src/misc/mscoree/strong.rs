//! Strong-name PE handling. See Wine 12 include/strongname.h and corerror.h,
//! ECMA-335 II.25, and the .NET runtime's ComputeHash and CollectBlob
//! (coreclr release/1.0.0, src/strongname/api/strongname.cpp).
//! This verifier always performs the RSA operation. It has no registry
//! exceptions, trusted cache, or shortcut for a signed flag in the image.

use super::hash::algorithm;
use super::tokens::{
    public_key, success, Hr, ECMA_KEY, INVALID_KEY, MAX_IMAGE, MAX_KEY, MISSING_NAME,
};
use crate::kernel32::memory::{guest_io_accessible, inaccessible, read_guest_io_bytes};
use crate::misc::bcrypt::{Digest, IncrementalDigest, RsaKey, RsaPublicKey};
use crate::misc::clr::metadata::AssemblyImage;
use crate::strings::{le_u16, le_u32};
use crate::types::*;
use std::ops::Range;

pub(super) const INVALID_IMAGE: HRESULT = 0x8013_141du32 as i32;
const INVALID_NAME: HRESULT = 0x8013_141au32 as i32;
const SN_INFLAGS: u32 = 0x8000_001f;

pub(super) struct Manifest {
    pub(super) image: AssemblyImage,
    checksum: usize,
    security: usize,
    pub(super) flags: usize,
    header_end: usize,
    pub(super) signature: Range<usize>,
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Manifest {
    pub(super) fn parse(bytes: &[u8]) -> Hr<Self> {
        let image = AssemblyImage::parse(bytes).map_err(|_| INVALID_IMAGE)?;
        if image.assemblies.len() != 1 || !(1..=96).contains(&image.sections.len()) {
            return Err(INVALID_IMAGE);
        }
        let word = |pos| le_u32(bytes, pos).ok_or(INVALID_IMAGE);
        let opt = word(0x3c)? as usize + 24;
        let header_len = le_u16(bytes, opt - 4).ok_or(INVALID_IMAGE)? as usize;
        let dd = match (le_u16(bytes, opt), header_len) {
            (Some(0x10b), 224) => opt + 96,
            (Some(0x20b), 240) => opt + 112,
            _ => return Err(INVALID_IMAGE),
        };
        let header_end = opt + header_len + image.sections.len() * 40;
        if !(header_end..=bytes.len()).contains(&(image.size_of_headers as usize)) {
            return Err(INVALID_IMAGE);
        }
        let mut raw = Vec::new();
        let mut virtual_ranges = Vec::new();
        for section in image.sections.iter().filter(|s| s.raw_size != 0) {
            let start = section.raw_offset as usize;
            let end = start + section.raw_size as usize;
            let disk = start..end;
            let mapped = section.rva as usize..section.rva as usize + section.raw_size as usize;
            if start < image.size_of_headers as usize
                || end > bytes.len()
                || section.rva < image.size_of_headers
                || mapped.end > u32::MAX as usize
                || raw.iter().any(|r| overlaps(r, &disk))
                || virtual_ranges.iter().any(|r| overlaps(r, &mapped))
            {
                return Err(INVALID_IMAGE);
            }
            raw.push(disk);
            virtual_ranges.push(mapped);
        }
        // Every signed directory must correspond to bytes in one section.
        // Do not accept an excluded signature range over the CLR header or metadata.
        let directory = |rva, len: u32| -> Hr<Range<usize>> {
            let start = image.rva_to_offset(rva).ok_or(INVALID_IMAGE)?;
            let end = start + len as usize;
            if len == 0 || !raw.iter().any(|r| start >= r.start && end <= r.end) {
                return Err(INVALID_IMAGE);
            }
            Ok(start..end)
        };
        let cor = directory(word(dd + 14 * 8)?, word(dd + 14 * 8 + 4)?)?;
        let md = directory(image.cor20.metadata_rva, image.cor20.metadata_size)?;
        let signature = match (word(cor.start + 32)?, word(cor.start + 36)?) {
            (0, 0) => 0..0,
            (rva, len) => directory(rva, len)?,
        };
        if overlaps(&md, &cor) || overlaps(&signature, &cor) || overlaps(&signature, &md) {
            return Err(INVALID_IMAGE);
        }
        Ok(Self {
            image,
            checksum: opt + 64,
            security: dd + 4 * 8,
            flags: cor.start + 16,
            header_end,
            signature,
        })
    }

    // Include section padding, exclude header padding and overlay data.
    // GetBlob retains the signature slot. Signing and verification omit it.
    fn walk(&self, signing: bool, mut append: impl FnMut(&[u8])) {
        let bytes = &self.image.raw;
        append(&bytes[..self.checksum]);
        append(&[0; 4]);
        append(&bytes[self.checksum + 4..self.security]);
        append(&[0; 8]);
        append(&bytes[self.security + 8..self.header_end]);
        for section in self.image.sections.iter().filter(|s| s.raw_size != 0) {
            let start = section.raw_offset as usize;
            let end = start + section.raw_size as usize;
            if signing && (start..end).contains(&self.signature.start) {
                append(&bytes[start..self.signature.start]);
                append(&bytes[self.signature.end..end]);
            } else {
                append(&bytes[start..end]);
            }
        }
    }

    pub(super) fn digest(&self, alg: Digest) -> Vec<u8> {
        let mut hash = IncrementalDigest::new(alg);
        self.walk(true, |chunk| hash.update(chunk));
        hash.finalize_clone()
    }

    fn key(&self) -> Hr<(&[u8], Digest)> {
        let row = &self.image.assemblies[0];
        if row.public_key == 0 || self.signature.is_empty() {
            return Err(MISSING_NAME);
        }
        let key = self.image.get_blob(row.public_key);
        public_key(key)?;
        if key == ECMA_KEY {
            // The neutral platform key is an identity marker. Verification
            // needs a concrete framework signing key selected by the host.
            return Err(INVALID_KEY);
        }
        let hash_alg = algorithm(le_u32(key, 4).ok_or(INVALID_KEY)?)?;
        Ok((key, hash_alg))
    }

    fn verify(&self) -> Hr<()> {
        let (key, hash_alg) = self.key()?;
        let (rsa, _, _) = RsaKey::from_capi_blob(&key[12..]).ok_or(INVALID_KEY)?;
        if !(64..=RsaPublicKey::MAX_MODULUS_BYTES).contains(&rsa.k())
            || rsa.k() != key.len() - 32
            || rsa.pub_key.n.last().is_none_or(|b| b & 1 == 0)
        {
            return Err(INVALID_KEY);
        }
        if self.signature.len() != rsa.k() {
            return Err(INVALID_NAME);
        }
        // CryptoAPI stores the RSA integer least-significant byte first.
        let mut signature = self.image.raw[self.signature.clone()].to_vec();
        signature.reverse();
        if !rsa.verify_pkcs1(Some(hash_alg), &self.digest(hash_alg), &signature) {
            return Err(INVALID_NAME);
        }
        Ok(())
    }

    fn compare(&self, other: &Self) -> u32 {
        let a = &self.image.raw;
        let b = &other.image.raw;
        if a == b {
            return 1; // SN_CMP_IDENTICAL
        }
        if a.len() != b.len()
            || self.signature != other.signature
            || self.flags != other.flags
            || self.checksum != other.checksum
        {
            return 0;
        }
        let ignored = [
            self.checksum..self.checksum + 4,
            self.flags..self.flags + 4,
            self.signature.clone(),
        ];
        if a.iter()
            .zip(b)
            .enumerate()
            .any(|(i, (x, y))| x != y && !ignored.iter().any(|r| r.contains(&i)))
        {
            0
        } else {
            2 // SN_CMP_SIGONLY
        }
    }
}

unsafe fn load(name: LPCWSTR) -> Hr<Manifest> {
    Manifest::parse(&super::read_image(name)?.0)
}

unsafe fn snapshot(base: *const u8, size: u32) -> Hr<Manifest> {
    if base.is_null() {
        return Err(E_POINTER);
    }
    if size as usize > MAX_IMAGE {
        return Err(E_OUTOFMEMORY);
    }
    if !guest_io_accessible(base as usize, size as usize, false) {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0; size as usize];
    read_guest_io_bytes(base, &mut bytes).map_err(|_| E_POINTER)?;
    Manifest::parse(&bytes)
}

pub(super) fn writable<T>(out: *mut T) -> Hr<()> {
    if out.is_null() || inaccessible(out as usize, size_of::<T>(), true).is_some() {
        Err(E_POINTER)
    } else {
        Ok(())
    }
}

unsafe fn verify(flags: u32, out: *mut u32, open: impl FnOnce() -> Hr<Manifest>) -> Hr<()> {
    if flags & !SN_INFLAGS != 0 {
        return Err(E_INVALIDARG);
    }
    if !out.is_null() {
        writable(out)?;
    }
    let assembly = open()?;
    if !out.is_null() {
        out.write_unaligned(0);
    }
    assembly.verify()?;
    if !out.is_null() {
        out.write_unaligned(1); // SN_OUTFLAG_WAS_VERIFIED
    }
    Ok(())
}

pub unsafe extern "win64" fn StrongNameSignatureVerification(
    name: LPCWSTR,
    flags: u32,
    out: *mut u32,
) -> u8 {
    success(verify(flags, out, || load(name)))
}

pub unsafe extern "win64" fn StrongNameSignatureVerificationEx(
    name: LPCWSTR,
    force: u8,
    verified: *mut u8,
) -> u8 {
    success((|| {
        if !verified.is_null() {
            writable(verified)?;
        }
        let mut flags = 0;
        verify(0x12 | u32::from(force != 0), &mut flags, || load(name))?;
        if !verified.is_null() {
            verified.write_unaligned(flags as u8);
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn StrongNameSignatureVerificationFromImage(
    base: *const u8,
    size: u32,
    flags: u32,
    out: *mut u32,
) -> u8 {
    success(verify(flags, out, || snapshot(base, size)))
}

pub unsafe extern "win64" fn StrongNameCompareAssemblies(
    first: LPCWSTR,
    second: LPCWSTR,
    result: *mut u32,
) -> u8 {
    success((|| {
        writable(result)?;
        let a = load(first)?;
        let b = load(second)?;
        result.write_unaligned(a.compare(&b));
        Ok(())
    })())
}

unsafe fn collect(out: *mut u8, size: *mut u32, open: impl FnOnce() -> Hr<Manifest>) -> Hr<()> {
    writable(size)?;
    if out.is_null() || inaccessible(size as usize, 4, false).is_some() {
        return Err(E_POINTER);
    }
    let capacity = size.read_unaligned() as usize;
    let image = open()?;
    let mut needed = 0;
    image.walk(false, |chunk| needed += chunk.len());
    if capacity < needed {
        size.write_unaligned(needed as u32);
        return Err(E_INVALIDARG);
    }
    if inaccessible(out as usize, needed, true).is_some() {
        return Err(E_POINTER);
    }
    let mut pos = 0;
    image.walk(false, |chunk| {
        std::ptr::copy_nonoverlapping(chunk.as_ptr(), out.add(pos), chunk.len());
        pos += chunk.len();
    });
    size.write_unaligned(needed as u32);
    Ok(())
}

pub unsafe extern "win64" fn StrongNameGetBlob(name: LPCWSTR, out: *mut u8, size: *mut u32) -> u8 {
    success(collect(out, size, || load(name)))
}

pub unsafe extern "win64" fn StrongNameGetBlobFromImage(
    base: *const u8,
    len: u32,
    out: *mut u8,
    size: *mut u32,
) -> u8 {
    success(collect(out, size, || snapshot(base, len)))
}

pub unsafe extern "win64" fn StrongNameSignatureSize(
    key: *const u8,
    len: u32,
    out: *mut u32,
) -> u8 {
    success((|| {
        writable(out)?;
        if key.is_null() {
            return Err(E_POINTER);
        }
        if len as usize > MAX_KEY {
            return Err(INVALID_KEY);
        }
        if inaccessible(key as usize, len as usize, false).is_some() {
            return Err(E_POINTER);
        }
        let bytes = std::slice::from_raw_parts(key, len as usize);
        public_key(bytes)?;
        let size = if bytes == ECMA_KEY { 128 } else { len - 32 };
        out.write_unaligned(size);
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::misc::mscoree::{
        GetHashFromAssemblyFile, GetHashFromAssemblyFileW, StrongNameErrorInfo,
    };
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    // Build a PE with a real CryptoAPI public key. Reserve a final half
    // kilobyte in its sole section. Sign the two payload spans directly
    // rather than asking the verifier for the digest being tested.
    fn signed(plus: bool, key: &RsaKey) -> (Vec<u8>, Vec<u8>) {
        let capi = key.to_capi_public_blob(0x2400).unwrap();
        let mut public = Vec::from([0, 0x24, 0, 0, 4, 0x80, 0, 0]);
        public.extend_from_slice(&(capi.len() as u32).to_le_bytes());
        public.extend_from_slice(&capi);
        let mut b = TestAsmBuilder::new("Signed");
        b.is_pe32_plus = plus;
        let index = b.add_blob(&public);
        let mut pe = b.build();
        let mut marker = [0; 18];
        marker[..6].copy_from_slice(&[4, 128, 0, 0, 1, 0]);
        let row = pe.windows(18).position(|p| p == marker).unwrap();
        pe[row + 12] = 1;
        pe[row + 16..row + 18].copy_from_slice(&(index as u16).to_le_bytes());
        let opt = 0x98;
        let section = opt + if plus { 240 } else { 224 };
        let raw = le_u32(&pe, section + 20).unwrap() as usize;
        let sig = pe.len();
        let rva = le_u32(&pe, section + 12).unwrap() + (sig - raw) as u32;
        pe.resize(sig + 512, 0);
        let length = (pe.len() - raw) as u32;
        for offset in [8, 16] {
            pe[section + offset..section + offset + 4].copy_from_slice(&length.to_le_bytes());
        }
        pe[raw + 16] |= 8;
        pe[raw + 32..raw + 36].copy_from_slice(&rva.to_le_bytes());
        pe[raw + 36..raw + 40].copy_from_slice(&(key.k() as u32).to_le_bytes());
        let payload = [&pe[..section + 40], &pe[raw..sig], &pe[sig + key.k()..]].concat();
        let mut signature = key
            .sign_pkcs1(Some(Digest::Sha1), &Digest::Sha1.hash(&payload))
            .unwrap();
        signature.reverse();
        pe[sig..sig + signature.len()].copy_from_slice(&signature);
        (pe, public)
    }

    #[test]
    fn raw_image_signature_hash_exclusions_and_negative_controls() {
        let key = RsaKey::generate(1024).unwrap();
        for plus in [false, true] {
            let (mut bytes, public) = signed(plus, &key);
            let original = Manifest::parse(&bytes).unwrap();
            let sig = original.signature.start;
            let mut output = [0xabu8; 6];
            let out = unsafe { output.as_mut_ptr().add(1).cast::<u32>() };
            unsafe {
                let verify_image = |image: &[u8], flags| {
                    StrongNameSignatureVerificationFromImage(
                        image.as_ptr(),
                        image.len() as u32,
                        flags,
                        out,
                    )
                };
                assert_eq!(
                    StrongNameSignatureSize(public.as_ptr(), public.len() as u32, out),
                    1
                );
                assert_eq!(out.read_unaligned(), 128);
                assert_eq!(StrongNameSignatureSize(public.as_ptr(), 12, out), 0);
                assert_eq!(StrongNameErrorInfo(), INVALID_KEY);
                assert_eq!(out.read_unaligned(), 128);
                assert_eq!(verify_image(&bytes, 0x20), 0);
                assert_eq!(StrongNameErrorInfo(), E_INVALIDARG);
                assert_eq!(out.read_unaligned(), 128);
                assert_eq!(verify_image(&bytes, 1), 1);
                assert_eq!(out.read_unaligned(), 1);
                assert_eq!(original.compare(&original), 1);
                bytes[original.checksum] ^= 0x7a;
                assert_eq!(original.compare(&Manifest::parse(&bytes).unwrap()), 2);
                bytes[original.security] ^= 0xaa;
                bytes[original.header_end + 1] ^= 0x11;
                bytes.extend_from_slice(b"outside all sections");
                assert_eq!(verify_image(&bytes, 0x8000_001f), 1);
                assert_eq!(original.compare(&Manifest::parse(&bytes).unwrap()), 0);
                bytes[sig] ^= 1;
                assert_eq!(verify_image(&bytes, 0), 0);
                assert_eq!(out.read_unaligned(), 0);
                assert_eq!(StrongNameErrorInfo(), INVALID_NAME);
                bytes[sig] ^= 1;
                bytes[sig + 255] ^= 1;
                assert_eq!(verify_image(&bytes, 0), 0);
                assert_eq!(StrongNameErrorInfo(), INVALID_NAME);
                assert_eq!(verify_image(&bytes[..sig + 127], 0), 0);
                assert_eq!(StrongNameErrorInfo(), INVALID_IMAGE);
                let cor = original.flags - 16;
                let rva = original.image.cor20.metadata_rva;
                bytes[cor + 32..cor + 36].copy_from_slice(&rva.to_le_bytes());
                assert_eq!(verify_image(&bytes, 0), 0);
                assert_eq!(StrongNameErrorInfo(), INVALID_IMAGE);
                assert_eq!([output[0], output[5]], [0xab; 2]);
            }
        }
    }

    #[test]
    fn file_verification_checksum_comparison_and_metadata_only_hash() {
        let root = std::env::temp_dir().join(format!("clr_sign_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_sign_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let first = root.join("one.dll");
        let second = root.join("two.dll");
        let file = to_wide_z(&format!(r"{prefix}\one.dll"));
        let file_a = format!("{prefix}\\one.dll\0");
        let other = to_wide_z(&format!(r"{prefix}\two.dll"));
        let (mut bytes, _) = signed(true, &RsaKey::generate(1024).unwrap());
        let m = Manifest::parse(&bytes).unwrap();
        std::fs::write(&first, &bytes).unwrap();
        bytes[m.signature.start] ^= 1;
        std::fs::write(&second, &bytes).unwrap();
        unsafe {
            let mut out = 0;
            assert_eq!(
                StrongNameSignatureVerification(file.as_ptr(), 1, &mut out),
                1
            );
            assert_eq!(out, 1);
            let mut verified = [0xa5u8; 3];
            assert_eq!(
                StrongNameSignatureVerificationEx(file.as_ptr(), 0, verified.as_mut_ptr().add(1)),
                1
            );
            assert_eq!(verified, [0xa5, 1, 0xa5]);
            assert_eq!(
                StrongNameSignatureVerificationEx(other.as_ptr(), 1, null_mut()),
                0
            );
            assert_eq!(StrongNameErrorInfo(), INVALID_NAME);
            assert_eq!(
                StrongNameCompareAssemblies(file.as_ptr(), other.as_ptr(), &mut out),
                1
            );
            assert_eq!(out, 2);
            let start = m.image.rva_to_offset(m.image.cor20.metadata_rva).unwrap();
            let expected =
                Digest::Sha1.hash(&bytes[start..start + m.image.cor20.metadata_size as usize]);
            let mut id = 0;
            let mut digest = [0u8; 21];
            assert_eq!(
                GetHashFromAssemblyFileW(file.as_ptr(), &mut id, digest.as_mut_ptr(), 20, &mut out),
                S_OK
            );
            assert_eq!((id, out), (0x8004, 20));
            assert_eq!(digest[..20], expected);
            digest.fill(0);
            assert_eq!(
                GetHashFromAssemblyFile(
                    file_a.as_ptr(),
                    &mut id,
                    digest.as_mut_ptr(),
                    20,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(digest[..20], expected);
            let mut blob = vec![0xa5; bytes.len()];
            out = 1;
            assert_eq!(
                StrongNameGetBlob(file.as_ptr(), blob.as_mut_ptr(), &mut out),
                0
            );
            assert_eq!(StrongNameErrorInfo(), E_INVALIDARG);
            assert_eq!(blob[0], 0xa5);
            assert_eq!(
                StrongNameGetBlob(file.as_ptr(), blob.as_mut_ptr(), &mut out),
                1
            );
            let raw = m.image.sections[0].raw_offset as usize;
            let expected = [&m.image.raw[..m.header_end], &m.image.raw[raw..]].concat();
            assert_eq!(blob[..out as usize], expected);
            assert_eq!(blob[out as usize], 0xa5);
            assert_eq!(StrongNameSignatureVerification(null(), 0, &mut out), 0);
            assert_eq!(StrongNameErrorInfo(), E_POINTER);
        }
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
