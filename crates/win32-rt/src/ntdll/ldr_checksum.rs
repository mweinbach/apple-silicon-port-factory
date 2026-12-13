//! NT loader PE image checksum verification (`LdrVerifyImageMatchesChecksum`).
//!
//! Signature and verification behavior follow PHNT `ntldr.h`, ReactOS
//! `dll/ntdll/ldr/ldrapi.c`, and the RFC-1071 folded 16-bit PE checksum
//! algorithm shared with `imagehlp!CheckSumMappedFile`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::rtl_heap::valid_enumerator;
use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::kernel32::file;
use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use std::ffi::c_void;
use std::mem::size_of;

const STATUS_INVALID_IMAGE_FORMAT: NTSTATUS = 0xC000_007Bu32 as i32;
const STATUS_IMAGE_CHECKSUM_MISMATCH: NTSTATUS = 0xC000_0221u32 as i32;
const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const MAX_IMPORT_DESCRIPTORS: usize = 4096;

fn pread_exact(fd: i32, offset: u64, dst: &mut [u8]) -> bool {
    let mut done = 0usize;
    while done < dst.len() {
        let rc = unsafe {
            libc::pread(
                fd,
                dst.as_mut_ptr().add(done).cast(),
                dst.len() - done,
                (offset + done as u64) as libc::off_t,
            )
        };
        if rc <= 0 {
            return false;
        }
        done += rc as usize;
    }
    true
}

struct Section {
    rva: u32,
    vsize: u32,
    raw_size: u32,
    raw_ptr: u32,
}

fn rva_to_file_offset(sections: &[Section], rva: u32) -> Option<u64> {
    for s in sections {
        let span = s.vsize.max(s.raw_size);
        if rva >= s.rva && rva.checked_sub(s.rva).is_some_and(|d| d < span) {
            let delta = rva - s.rva;
            if delta < s.raw_size {
                return Some(u64::from(s.raw_ptr) + u64::from(delta));
            }
            return None;
        }
    }
    None
}

fn collect_import_names(
    fd: i32,
    file_len: u64,
    nt_off: usize,
    opt_magic: u16,
    num_sections: u16,
    opt_size: u16,
) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    // DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT (1)] offset within NT headers:
    // 24 (Sig + FileHeader) + (96 for PE32 | 112 for PE32+) + 8 (entry 1).
    let directories = if opt_magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC { 112 } else { 96 };
    let mut count = [0u8; 4];
    if usize::from(opt_size) < directories + 16
        || !pread_exact(fd, (nt_off + 24 + directories - 4) as u64, &mut count)
        || u32::from_le_bytes(count) < 2
    {
        return names;
    }
    let dir_off = nt_off + 24 + directories + 8;
    let mut dir_bytes = [0u8; 8];
    if (dir_off as u64 + 8) > file_len || !pread_exact(fd, dir_off as u64, &mut dir_bytes) {
        return names;
    }
    let import_rva = u32::from_le_bytes(dir_bytes[0..4].try_into().unwrap());
    let import_size = u32::from_le_bytes(dir_bytes[4..8].try_into().unwrap());
    if import_rva == 0 || import_size < 20 {
        return names;
    }

    let sec_table_off = (nt_off + 24 + usize::from(opt_size)) as u64;
    let sec_count = usize::from(num_sections).min(256);
    let mut sections = Vec::with_capacity(sec_count);
    for i in 0..sec_count {
        let mut sh = [0u8; 40];
        let off = sec_table_off + (i as u64) * 40;
        if off + 40 > file_len || !pread_exact(fd, off, &mut sh) {
            break;
        }
        sections.push(Section {
            vsize: u32::from_le_bytes(sh[8..12].try_into().unwrap()),
            rva: u32::from_le_bytes(sh[12..16].try_into().unwrap()),
            raw_size: u32::from_le_bytes(sh[16..20].try_into().unwrap()),
            raw_ptr: u32::from_le_bytes(sh[20..24].try_into().unwrap()),
        });
    }

    let Some(mut desc_off) = rva_to_file_offset(&sections, import_rva) else {
        return names;
    };
    for _ in 0..MAX_IMPORT_DESCRIPTORS {
        let mut desc = [0u8; 20];
        if desc_off + 20 > file_len || !pread_exact(fd, desc_off, &mut desc) {
            break;
        }
        if desc.iter().all(|&b| b == 0) {
            break;
        }
        let name_rva = u32::from_le_bytes(desc[12..16].try_into().unwrap());
        if name_rva != 0 {
            if let Some(name_off) = rva_to_file_offset(&sections, name_rva) {
                let take = (file_len.saturating_sub(name_off) as usize).min(260);
                if take > 0 {
                    let mut buf = vec![0u8; take];
                    if pread_exact(fd, name_off, &mut buf) {
                        if let Some(nul) = buf.iter().position(|&b| b == 0) {
                            buf.truncate(nul + 1);
                            names.push(buf);
                        }
                    }
                }
            }
        }
        desc_off += 20;
    }
    names
}

pub unsafe extern "win64" fn LdrVerifyImageMatchesChecksum(
    image_file_handle: HANDLE,
    import_callback: usize,
    import_callback_param: *mut c_void,
    image_characteristics: *mut u16,
) -> NTSTATUS {
    if !image_characteristics.is_null()
        && memory::inaccessible(image_characteristics as usize, size_of::<u16>(), true).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(f) = file::get_file(image_file_handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let fd = f.fd();
    let mut st: libc::stat = std::mem::zeroed();
    if libc::fstat(fd, &mut st) != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    if st.st_size < 64 {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    let Ok(file_len_u32) = u32::try_from(st.st_size) else {
        return STATUS_NO_MEMORY;
    };
    let file_len = usize::try_from(st.st_size).unwrap_or(0);

    let mut dos = [0u8; 64];
    if !pread_exact(fd, 0, &mut dos) {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    if u16::from_le_bytes([dos[0], dos[1]]) != IMAGE_DOS_SIGNATURE {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    let nt_off = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as usize;
    let mut nt = [0u8; 24 + 68];
    if nt_off == 0
        || nt_off.checked_add(nt.len()).is_none_or(|end| end > file_len)
        || !pread_exact(fd, nt_off as u64, &mut nt)
    {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    if !nt.starts_with(b"PE\0\0") {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    let num_sections = u16::from_le_bytes([nt[6], nt[7]]);
    let opt_size = u16::from_le_bytes([nt[20], nt[21]]);
    let characteristics = u16::from_le_bytes([nt[22], nt[23]]);
    let opt_magic = u16::from_le_bytes([nt[24], nt[25]]);
    if opt_magic != IMAGE_NT_OPTIONAL_HDR32_MAGIC && opt_magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    if opt_size < 68 || nt_off + 24 + usize::from(opt_size) > file_len {
        return STATUS_INVALID_IMAGE_FORMAT;
    }
    let header_checksum = u32::from_le_bytes(nt[88..92].try_into().unwrap());

    // Compute RFC-1071 16-bit folded PE checksum without altering the file pointer.
    let mut buf = [0u8; 16 * 1024];
    let mut sum = 0u64;
    let mut pos = 0usize;
    while pos < file_len {
        let take = (file_len - pos).min(buf.len());
        if !pread_exact(fd, pos as u64, &mut buf[..take]) {
            return STATUS_INVALID_IMAGE_FORMAT;
        }
        let first = (nt_off + 88).saturating_sub(pos).min(take);
        let end = (nt_off + 92).saturating_sub(pos).min(take);
        buf[first..end].fill(0);
        let mut words = buf[..take].chunks_exact(2);
        for word in &mut words {
            sum += u64::from(u16::from_le_bytes([word[0], word[1]]));
        }
        if let [last] = words.remainder() {
            sum += u64::from(*last);
        }
        pos += take;
    }
    while sum > 0xFFFF {
        sum = (sum >> 16) + (sum & 0xFFFF);
    }
    let computed = (sum as u32).wrapping_add(file_len_u32);

    if !image_characteristics.is_null() {
        image_characteristics.write_unaligned(characteristics);
    }

    if header_checksum != computed {
        return STATUS_IMAGE_CHECKSUM_MISMATCH;
    }

    if import_callback != 0 {
        if crate::has_guest_dispatcher() && !valid_enumerator(import_callback) {
            return STATUS_INVALID_PARAMETER;
        }
        let imports = collect_import_names(
            fd,
            file_len as u64,
            nt_off,
            opt_magic,
            num_sections,
            opt_size,
        );
        for name in imports {
            if crate::has_guest_dispatcher() {
                let _ = crate::call_guest8(
                    import_callback,
                    import_callback_param as u64,
                    name.as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            } else if cfg!(test) {
                let cb: unsafe extern "win64" fn(*mut c_void, *const u8) =
                    std::mem::transmute(import_callback);
                cb(import_callback_param, name.as_ptr());
            } else {
                return STATUS_INVALID_PARAMETER;
            }
        }
    }

    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW};
    use crate::kernel32::threads::CloseHandle;
    use std::ptr::null_mut;

    fn build_synthetic_pe(characteristics: u16, set_valid_checksum: bool, corrupt_sum: bool) -> Vec<u8> {
        // Minimal PE32+ with 1 section containing an import descriptor for "kernel32.dll".
        let mut pe = vec![0u8; 0x600];
        pe[0..2].copy_from_slice(b"MZ");
        let nt = 0x80usize;
        pe[60..64].copy_from_slice(&(nt as u32).to_le_bytes());
        pe[nt..nt + 4].copy_from_slice(b"PE\0\0");
        pe[nt + 4..nt + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine
        pe[nt + 6..nt + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        let opt_size: u16 = 0xF0;
        pe[nt + 20..nt + 22].copy_from_slice(&opt_size.to_le_bytes());
        pe[nt + 22..nt + 24].copy_from_slice(&characteristics.to_le_bytes());
        pe[nt + 24..nt + 26].copy_from_slice(&IMAGE_NT_OPTIONAL_HDR64_MAGIC.to_le_bytes());

        // DataDirectory[1] (Import): RVA 0x1000, size 40
        pe[nt + 24 + 108..nt + 24 + 112].copy_from_slice(&16u32.to_le_bytes());
        let imp_dir = nt + 24 + 112 + 8;
        pe[imp_dir..imp_dir + 4].copy_from_slice(&0x1000u32.to_le_bytes());
        pe[imp_dir + 4..imp_dir + 8].copy_from_slice(&40u32.to_le_bytes());

        // Section 0: RVA 0x1000, VSize 0x200, RawSize 0x200, RawPtr 0x400
        let sh = nt + 24 + usize::from(opt_size);
        pe[sh..sh + 6].copy_from_slice(b".rdata");
        pe[sh + 8..sh + 12].copy_from_slice(&0x200u32.to_le_bytes());
        pe[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        pe[sh + 16..sh + 20].copy_from_slice(&0x200u32.to_le_bytes());
        pe[sh + 20..sh + 24].copy_from_slice(&0x400u32.to_le_bytes());

        // Import descriptor at 0x400 (RVA 0x1000), DLL name at 0x440 (RVA 0x1040).
        pe[0x400 + 12..0x400 + 16].copy_from_slice(&0x1040u32.to_le_bytes());
        let dll = b"kernel32.dll\0";
        pe[0x440..0x440 + dll.len()].copy_from_slice(dll);

        if set_valid_checksum || corrupt_sum {
            let mut sum = 0u64;
            for chunk in pe.chunks_exact(2) {
                sum += u64::from(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            while sum > 0xFFFF {
                sum = (sum >> 16) + (sum & 0xFFFF);
            }
            let mut csum = (sum as u32).wrapping_add(pe.len() as u32);
            if corrupt_sum {
                csum ^= 0x1234;
            }
            pe[nt + 88..nt + 92].copy_from_slice(&csum.to_le_bytes());
        }
        pe
    }

    unsafe extern "win64" fn record_import(ctx: *mut c_void, dll: *const u8) {
        let out = &mut *(ctx.cast::<Vec<String>>());
        let mut bytes = Vec::new();
        let mut p = dll;
        while *p != 0 {
            bytes.push(*p);
            p = p.add(1);
        }
        out.push(String::from_utf8_lossy(&bytes).into_owned());
    }

    #[test]
    fn ldr_verify_checksum_checks_pe_characteristics_and_imports() {
        unsafe {
            let _: unsafe extern "win64" fn(HANDLE, usize, *mut c_void, *mut u16) -> NTSTATUS =
                LdrVerifyImageMatchesChecksum;

            let mount = crate::path::tests::temp_mount(r"Q:\checksum");
            let tmp = mount.root.join("image.bin");
            let pe_ok = build_synthetic_pe(0x2022, true, false);
            std::fs::write(&tmp, &pe_ok).unwrap();
            let wpath: Vec<u16> = crate::strings::to_wide_z(r"Q:\checksum\image.bin");

            let h = CreateFileW(wpath.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
            assert_ne!(h, (-1isize) as HANDLE);

            let mut raw_ch = [0xAAu8; 4];
            let odd_ch = raw_ch.as_mut_ptr().add(1).cast::<u16>();
            let mut seen: Vec<String> = Vec::new();
            assert_eq!(
                LdrVerifyImageMatchesChecksum(
                    h,
                    record_import as *const () as usize,
                    (&mut seen as *mut Vec<String>).cast(),
                    odd_ch,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(odd_ch.read_unaligned(), 0x2022);
            assert_eq!(raw_ch[0], 0xAA);
            assert_eq!(raw_ch[3], 0xAA);
            assert_eq!(seen, vec!["kernel32.dll"]);
            CloseHandle(h);

            // Corrupt checksum fails with STATUS_IMAGE_CHECKSUM_MISMATCH.
            let pe_bad = build_synthetic_pe(0x0022, false, true);
            std::fs::write(&tmp, &pe_bad).unwrap();
            let h2 = CreateFileW(wpath.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
            assert_eq!(
                LdrVerifyImageMatchesChecksum(h2, 0, null_mut(), null_mut()),
                STATUS_IMAGE_CHECKSUM_MISMATCH
            );
            CloseHandle(h2);

            let mut no_sum = build_synthetic_pe(0x2022, false, false);
            for (size, expected) in [(0xf0u16, STATUS_IMAGE_CHECKSUM_MISMATCH), (64, STATUS_INVALID_IMAGE_FORMAT)] {
                no_sum[0x80 + 20..0x80 + 22].copy_from_slice(&size.to_le_bytes());
                std::fs::write(&tmp, &no_sum).unwrap();
                let file = CreateFileW(wpath.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
                assert_ne!(file, (-1isize) as HANDLE);
                assert_eq!(LdrVerifyImageMatchesChecksum(file, 0, null_mut(), null_mut()), expected);
                crate::kernel32::threads::CloseHandle(file);
            }

            // Invalid handle fails with STATUS_INVALID_HANDLE.
            assert_eq!(
                LdrVerifyImageMatchesChecksum(null_mut(), 0, null_mut(), null_mut()),
                STATUS_INVALID_HANDLE
            );

            let _ = DeleteFileW(wpath.as_ptr());
        }
    }
}
