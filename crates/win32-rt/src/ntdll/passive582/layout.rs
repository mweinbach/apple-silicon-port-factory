//! Read-only, non-executing PE32+ image staging for passive threadless guest
//! process metadata.
//!
//! Validates a local AMD64 PE32+ executable in memory, stages its virtual
//! header and section layout into a bounded `Vec<u8>` without host VM mappings
//! or guest code/import resolution, and builds the 64-byte Win64
//! `SECTION_IMAGE_INFORMATION` payload.
//!
//! `SECTION_IMAGE_INFORMATION` layout verified against Wine 12.0-rc2
//! `include/winternl.h`, `dlls/ntdll/unix/virtual.c`, and `server/mapping.c`.
//! Copyright 1996-1998 Marcus Meissner, 1996, 1998, 2002 Alexandre Julliard,
//! and Wine contributors. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ntdll::STATUS_NO_MEMORY;
use pe_image::consts::{
    IMAGE_FILE_DLL, IMAGE_FILE_MACHINE_AMD64, IMAGE_NT_OPTIONAL_HDR64_MAGIC,
    IMAGE_SCN_MEM_DISCARDABLE,
};
use pe_image::Pe;

const STATUS_INVALID_IMAGE_FORMAT: i32 = 0xC000_007Bu32 as i32;
const STATUS_INVALID_IMAGE_NOT_MZ: i32 = 0xC000_012Fu32 as i32;

const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_SYSTEM: u16 = 0x1000;

const DOS_HEADER_SIZE: usize = 0x40;
const PE_SIGNATURE_SIZE: usize = 4;
const COFF_HEADER_SIZE: usize = 20;
const OPTIONAL_HEADER64_MIN_SIZE: usize = 112;
const SECTION_HEADER_SIZE: usize = 40;
const SECTION_IMAGE_INFORMATION_SIZE: usize = 0x40;

const PAGE_SIZE: u32 = 0x1000;
const MIN_FILE_ALIGNMENT: u32 = 0x200;
const MAX_FILE_ALIGNMENT: u32 = 0x1_0000;
const ALLOC_GRANULARITY: u64 = 0x1_0000;
const MAX_USER_ADDRESS: u64 = 0x0000_7FFF_FFFF_0000;
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

const _: () = {
    assert!(SECTION_IMAGE_INFORMATION_SIZE == 64);
    assert!(MAX_IMAGE_BYTES == 64 * 1024 * 1024);
};

#[derive(Debug)]
pub(super) struct ImageLayout {
    pub(super) base: u64,
    pub(super) bytes: Vec<u8>,
    pub(super) info: [u8; 64],
}

fn read_u16(raw: &[u8], offset: usize) -> Result<u16, i32> {
    let end = offset.checked_add(2).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
    let slice = raw.get(offset..end).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(raw: &[u8], offset: usize) -> Result<u32, i32> {
    let end = offset.checked_add(4).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
    let slice = raw.get(offset..end).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn align_up_u32(value: u32, align: u32) -> Option<u32> {
    if !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

impl ImageLayout {
    /// Parse and stage a read-only local AMD64 PE32+ executable file into a
    /// bounded virtual image layout and 64-byte `SECTION_IMAGE_INFORMATION`.
    pub(super) fn parse(raw: &[u8]) -> Result<Self, i32> {
        if raw.len() > MAX_IMAGE_BYTES {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        if raw.len() < DOS_HEADER_SIZE || &raw[..2] != b"MZ" {
            return Err(STATUS_INVALID_IMAGE_NOT_MZ);
        }

        let lfanew = read_u32(raw, 0x3C)? as usize;
        if lfanew < DOS_HEADER_SIZE {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let coff_off = lfanew
            .checked_add(PE_SIGNATURE_SIZE)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        let opt_off = coff_off
            .checked_add(COFF_HEADER_SIZE)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if raw.get(lfanew..coff_off) != Some(b"PE\0\0") {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let machine = read_u16(raw, coff_off)?;
        let num_sections = read_u16(raw, coff_off + 2)? as usize;
        let optional_size = read_u16(raw, coff_off + 16)? as usize;
        let characteristics = read_u16(raw, coff_off + 18)?;

        if machine != IMAGE_FILE_MACHINE_AMD64
            || num_sections == 0
            || optional_size < OPTIONAL_HEADER64_MIN_SIZE
            || (characteristics & IMAGE_FILE_EXECUTABLE_IMAGE) == 0
            || (characteristics & (IMAGE_FILE_DLL | IMAGE_FILE_SYSTEM)) != 0
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let section_table_off = opt_off
            .checked_add(optional_size)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        let section_table_len = num_sections
            .checked_mul(SECTION_HEADER_SIZE)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        let section_table_end = section_table_off
            .checked_add(section_table_len)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if section_table_end > raw.len() {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let opt_magic = read_u16(raw, opt_off)?;
        if opt_magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let num_rva_and_sizes = read_u32(raw, opt_off + 108)? as usize;
        if num_rva_and_sizes > (optional_size - OPTIONAL_HEADER64_MIN_SIZE) / 8 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let pe = Pe::parse(raw).map_err(|_| STATUS_INVALID_IMAGE_FORMAT)?;
        let hdr = &pe.headers;
        if hdr.machine != IMAGE_FILE_MACHINE_AMD64
            || hdr.is_dll()
            || (hdr.characteristics & IMAGE_FILE_EXECUTABLE_IMAGE) == 0
            || (hdr.characteristics & IMAGE_FILE_SYSTEM) != 0
            || pe.sections.len() != num_sections
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let section_align = hdr.section_alignment;
        let file_align = hdr.file_alignment;
        if section_align < PAGE_SIZE
            || !section_align.is_power_of_two()
            || (section_align as usize) > MAX_IMAGE_BYTES
            || file_align < MIN_FILE_ALIGNMENT
            || file_align > MAX_FILE_ALIGNMENT
            || !file_align.is_power_of_two()
            || file_align > section_align
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let size_of_headers = hdr.size_of_headers;
        let size_of_image = hdr.size_of_image;
        if size_of_headers == 0
            || size_of_headers % file_align != 0
            || (size_of_headers as usize) < section_table_end
            || (size_of_headers as usize) > raw.len()
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        if size_of_image == 0
            || (size_of_image as usize) > MAX_IMAGE_BYTES
            || size_of_image % section_align != 0
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let header_virtual_end =
            align_up_u32(size_of_headers, section_align).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if header_virtual_end >= size_of_image {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let base = hdr.image_base;
        if base < ALLOC_GRANULARITY || base % ALLOC_GRANULARITY != 0 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let image_end = base
            .checked_add(u64::from(size_of_image))
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if image_end > MAX_USER_ADDRESS {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let mut prev_virtual_end = header_virtual_end;
        let mut raw_ranges: Vec<(usize, usize)> = Vec::new();
        raw_ranges
            .try_reserve_exact(pe.sections.len())
            .map_err(|_| STATUS_NO_MEMORY)?;

        for section in &pe.sections {
            let mem_size = section.mem_size();
            if mem_size == 0 || section.rva % section_align != 0 || section.rva < prev_virtual_end {
                return Err(STATUS_INVALID_IMAGE_FORMAT);
            }
            let aligned_mem_size =
                align_up_u32(mem_size, section_align).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            let virtual_end = section
                .rva
                .checked_add(aligned_mem_size)
                .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            if virtual_end > size_of_image {
                return Err(STATUS_INVALID_IMAGE_FORMAT);
            }
            if section.raw_size != 0 {
                if section.raw_offset < size_of_headers
                    || section.raw_offset % file_align != 0
                    || section.raw_size % file_align != 0
                    || section.raw_size > aligned_mem_size
                {
                    return Err(STATUS_INVALID_IMAGE_FORMAT);
                }
                let raw_start = section.raw_offset as usize;
                let raw_end = raw_start
                    .checked_add(section.raw_size as usize)
                    .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
                if raw_end > raw.len() {
                    return Err(STATUS_INVALID_IMAGE_FORMAT);
                }
                raw_ranges.push((raw_start, raw_end));
            }
            prev_virtual_end = virtual_end;
        }

        raw_ranges.sort_unstable();
        if raw_ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }

        let entry_rva = hdr.entry_rva;
        if entry_rva == 0 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let entry_section = pe
            .sections
            .iter()
            .find(|section| {
                section
                    .rva
                    .checked_add(section.mem_size())
                    .is_some_and(|mem_end| entry_rva >= section.rva && entry_rva < mem_end)
            })
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if !entry_section.is_exec()
            || (entry_section.characteristics & IMAGE_SCN_MEM_DISCARDABLE) != 0
        {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let transfer = base
            .checked_add(u64::from(entry_rva))
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;

        let image_size = size_of_image as usize;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(image_size)
            .map_err(|_| STATUS_NO_MEMORY)?;
        bytes.resize(image_size, 0);

        let headers_len = size_of_headers as usize;
        bytes[..headers_len].copy_from_slice(&raw[..headers_len]);

        for section in &pe.sections {
            let copy_len = section.raw_size.min(section.mem_size()) as usize;
            if copy_len == 0 {
                continue;
            }
            let src_start = section.raw_offset as usize;
            let src_end = src_start
                .checked_add(copy_len)
                .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            let dst_start = section.rva as usize;
            let dst_end = dst_start
                .checked_add(copy_len)
                .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            let src = raw
                .get(src_start..src_end)
                .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            let dst = bytes
                .get_mut(dst_start..dst_end)
                .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            dst.copy_from_slice(src);
        }

        let size_of_code = read_u32(raw, opt_off + 4)?;
        let major_subsys = read_u16(raw, opt_off + 48)?;
        let minor_subsys = read_u16(raw, opt_off + 50)?;
        // A nonzero Win32VersionValue overrides the PEB version fields.
        if read_u32(raw, opt_off + 52)? != 0 {
            return Err(crate::ntdll::STATUS_NOT_SUPPORTED);
        }
        let checksum = read_u32(raw, opt_off + 64)?;
        let loader_flags = read_u32(raw, opt_off + 104)?;
        let file_size = u32::try_from(raw.len()).map_err(|_| STATUS_INVALID_IMAGE_FORMAT)?;

        let contains_code = u8::from(
            size_of_code != 0 || entry_rva != 0 || pe.sections.iter().any(|s| s.is_exec()),
        );

        let mut info = [0u8; SECTION_IMAGE_INFORMATION_SIZE];
        info[0x00..0x08].copy_from_slice(&transfer.to_le_bytes());
        // 0x08..0x0C ZeroBits = 0, 0x0C..0x10 Win64 alignment padding = 0
        info[0x10..0x18].copy_from_slice(&hdr.stack_reserve.to_le_bytes());
        info[0x18..0x20].copy_from_slice(&hdr.stack_commit.to_le_bytes());
        info[0x20..0x24].copy_from_slice(&u32::from(hdr.subsystem).to_le_bytes());
        info[0x24..0x26].copy_from_slice(&minor_subsys.to_le_bytes());
        info[0x26..0x28].copy_from_slice(&major_subsys.to_le_bytes());
        info[0x28..0x2A].copy_from_slice(&hdr.major_os_version.to_le_bytes());
        info[0x2A..0x2C].copy_from_slice(&hdr.minor_os_version.to_le_bytes());
        info[0x2C..0x2E].copy_from_slice(&hdr.characteristics.to_le_bytes());
        info[0x2E..0x30].copy_from_slice(&hdr.dll_characteristics.to_le_bytes());
        info[0x30..0x32].copy_from_slice(&hdr.machine.to_le_bytes());
        info[0x32] = contains_code;
        // This snapshot always uses the preferred base. DYNAMIC_BASE permits
        // relocation but does not prove one occurred (26100, RVA 8d1d21).
        info[0x33] = 0;
        info[0x34..0x38].copy_from_slice(&loader_flags.to_le_bytes());
        info[0x38..0x3C].copy_from_slice(&file_size.to_le_bytes());
        info[0x3C..0x40].copy_from_slice(&checksum.to_le_bytes());

        Ok(Self { base, bytes, info })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use pe_image::consts::{
        IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386, IMAGE_FILE_RELOCS_STRIPPED,
        IMAGE_NT_OPTIONAL_HDR32_MAGIC, IMAGE_SCN_CNT_CODE, IMAGE_SCN_CNT_UNINITIALIZED_DATA,
        IMAGE_SCN_MEM_EXECUTE, IMAGE_SCN_MEM_READ, IMAGE_SCN_MEM_WRITE,
    };

    const LFANEW: usize = 0x78;
    const OPT_OFF: usize = LFANEW + 24;
    const OPT_SIZE: usize = 0xF0;
    const SEC_TABLE_OFF: usize = OPT_OFF + OPT_SIZE;

    fn wr_u16(buf: &mut [u8], off: usize, val: u16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn wr_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn wr_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn write_section(
        buf: &mut [u8],
        index: usize,
        name: &[u8; 8],
        vsize: u32,
        rva: u32,
        rsize: u32,
        roff: u32,
        chars: u32,
    ) {
        let off = SEC_TABLE_OFF + index * SECTION_HEADER_SIZE;
        buf[off..off + 8].copy_from_slice(name);
        wr_u32(buf, off + 8, vsize);
        wr_u32(buf, off + 12, rva);
        wr_u32(buf, off + 16, rsize);
        wr_u32(buf, off + 20, roff);
        wr_u32(buf, off + 36, chars);
    }

    /// Build a realistic zig cc x86_64-windows-gnu shaped PE32+ executable:
    /// - `.text`: `raw_size > virtual_size` with `0xCC` alignment tail on disk
    /// - `.rdata`: initialized read-only section
    /// - `.data`: `virtual_size > raw_size` spanning 2 pages (BSS zero tail)
    /// - `.bss`: `raw_size == 0`, `raw_offset == 0` (pure zero-filled section)
    pub(in crate::ntdll::passive582) fn make_zig_shaped_exe() -> Vec<u8> {
        let mut raw = vec![0u8; 0xA00];
        raw[0..2].copy_from_slice(b"MZ");
        wr_u32(&mut raw, 0x3C, LFANEW as u32);
        raw[LFANEW..LFANEW + 4].copy_from_slice(b"PE\0\0");
        wr_u16(&mut raw, LFANEW + 4, IMAGE_FILE_MACHINE_AMD64);
        wr_u16(&mut raw, LFANEW + 6, 4);
        wr_u16(&mut raw, LFANEW + 20, OPT_SIZE as u16);
        wr_u16(&mut raw, LFANEW + 22, IMAGE_FILE_EXECUTABLE_IMAGE | 0x0020);

        wr_u16(&mut raw, OPT_OFF, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        wr_u32(&mut raw, OPT_OFF + 4, 0x200); // SizeOfCode
        wr_u32(&mut raw, OPT_OFF + 16, 0x1040); // AddressOfEntryPoint
        wr_u64(&mut raw, OPT_OFF + 24, 0x0000_0001_4000_0000); // ImageBase
        wr_u32(&mut raw, OPT_OFF + 32, 0x1000); // SectionAlignment
        wr_u32(&mut raw, OPT_OFF + 36, 0x200); // FileAlignment
        wr_u16(&mut raw, OPT_OFF + 40, 6); // MajorOperatingSystemVersion
        wr_u16(&mut raw, OPT_OFF + 42, 0); // MinorOperatingSystemVersion
        wr_u16(&mut raw, OPT_OFF + 48, 6); // MajorSubsystemVersion
        wr_u16(&mut raw, OPT_OFF + 50, 1); // MinorSubsystemVersion
        wr_u32(&mut raw, OPT_OFF + 56, 0x6000); // SizeOfImage
        wr_u32(&mut raw, OPT_OFF + 60, 0x400); // SizeOfHeaders
        wr_u32(&mut raw, OPT_OFF + 64, 0x1234_5678); // CheckSum
        wr_u16(&mut raw, OPT_OFF + 68, 3); // CUI
        wr_u16(&mut raw, OPT_OFF + 70, 0x8160); // DYNAMIC_BASE | NX | HIGH_ENTROPY | TS_AWARE
        wr_u64(&mut raw, OPT_OFF + 72, 0x0020_0000); // SizeOfStackReserve
        wr_u64(&mut raw, OPT_OFF + 80, 0x0000_1000); // SizeOfStackCommit
        wr_u32(&mut raw, OPT_OFF + 104, 0); // LoaderFlags
        wr_u32(&mut raw, OPT_OFF + 108, 16); // NumberOfRvaAndSizes

        write_section(
            &mut raw,
            0,
            b".text\0\0\0",
            0x1E6,
            0x1000,
            0x200,
            0x400,
            IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
        );
        write_section(
            &mut raw,
            1,
            b".rdata\0\0",
            0x100,
            0x2000,
            0x200,
            0x600,
            0x0000_0040 | IMAGE_SCN_MEM_READ,
        );
        write_section(
            &mut raw,
            2,
            b".data\0\0\0",
            0x1140,
            0x3000,
            0x200,
            0x800,
            0x0000_0040 | IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
        );
        write_section(
            &mut raw,
            3,
            b".bss\0\0\0\0",
            0x300,
            0x5000,
            0,
            0,
            IMAGE_SCN_CNT_UNINITIALIZED_DATA | IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
        );

        // .text body + 0xCC file alignment tail (must be zero-filled past VirtualSize).
        for (i, b) in raw[0x400..0x400 + 0x1E6].iter_mut().enumerate() {
            *b = ((i & 0xFF) as u8) ^ 0x5A;
        }
        raw[0x400 + 0x40] = 0xC3;
        raw[0x400 + 0x1E6..0x600].fill(0xCC);

        // .rdata body + non-zero disk tail past VirtualSize.
        raw[0x600..0x700].fill(0xA5);
        raw[0x700..0x800].fill(0xEE);

        // .data initialized prefix; BSS tail past 0x200 must be zero-filled.
        raw[0x800..0xA00].fill(0x3C);

        raw
    }

    #[test]
    fn stages_zig_shaped_amd64_exe_and_section_image_info() {
        let raw = make_zig_shaped_exe();
        let layout = ImageLayout::parse(&raw).expect("valid AMD64 PE32+ executable");

        assert_eq!(layout.base, 0x0000_0001_4000_0000);
        assert_eq!(layout.bytes.len(), 0x6000);

        // Headers staged at [0..0x400], zero-filled through [0x400..0x1000).
        assert_eq!(&layout.bytes[..0x400], &raw[..0x400]);
        assert!(layout.bytes[0x400..0x1000].iter().all(|&b| b == 0));

        // .text copied up to VirtualSize (0x1E6); disk 0xCC padding and page tail are zeroed.
        assert_eq!(&layout.bytes[0x1000..0x11E6], &raw[0x400..0x5E6]);
        assert_eq!(layout.bytes[0x1040], 0xC3);
        assert!(layout.bytes[0x11E6..0x2000].iter().all(|&b| b == 0));

        // .rdata copied up to VirtualSize (0x100); disk tail and page tail are zeroed.
        assert!(layout.bytes[0x2000..0x2100].iter().all(|&b| b == 0xA5));
        assert!(layout.bytes[0x2100..0x3000].iter().all(|&b| b == 0));

        // .data initialized prefix copied; BSS and page alignment tail zeroed.
        assert!(layout.bytes[0x3000..0x3200].iter().all(|&b| b == 0x3C));
        assert!(layout.bytes[0x3200..0x5000].iter().all(|&b| b == 0));

        // .bss pure uninitialized section zeroed.
        assert!(layout.bytes[0x5000..0x6000].iter().all(|&b| b == 0));

        // Exact Win64 SECTION_IMAGE_INFORMATION semantics.
        let info = &layout.info;
        assert_eq!(
            u64::from_le_bytes(info[0x00..0x08].try_into().unwrap()),
            0x0000_0001_4000_1040
        );
        assert_eq!(u64::from_le_bytes(info[0x08..0x10].try_into().unwrap()), 0);
        assert_eq!(
            u64::from_le_bytes(info[0x10..0x18].try_into().unwrap()),
            0x0020_0000
        );
        assert_eq!(
            u64::from_le_bytes(info[0x18..0x20].try_into().unwrap()),
            0x0000_1000
        );
        assert_eq!(u32::from_le_bytes(info[0x20..0x24].try_into().unwrap()), 3);
        assert_eq!(u16::from_le_bytes(info[0x24..0x26].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(info[0x26..0x28].try_into().unwrap()), 6);
        assert_eq!(u16::from_le_bytes(info[0x28..0x2A].try_into().unwrap()), 6);
        assert_eq!(u16::from_le_bytes(info[0x2A..0x2C].try_into().unwrap()), 0);
        assert_eq!(
            u16::from_le_bytes(info[0x2C..0x2E].try_into().unwrap()),
            0x0022
        );
        assert_eq!(
            u16::from_le_bytes(info[0x2E..0x30].try_into().unwrap()),
            0x8160
        );
        assert_eq!(
            u16::from_le_bytes(info[0x30..0x32].try_into().unwrap()),
            IMAGE_FILE_MACHINE_AMD64
        );
        assert_eq!(info[0x32], 1);
        assert_eq!(info[0x33] & 4, 0);
        assert_eq!(u32::from_le_bytes(info[0x34..0x38].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(info[0x38..0x3C].try_into().unwrap()),
            raw.len() as u32
        );
        assert_eq!(
            u32::from_le_bytes(info[0x3C..0x40].try_into().unwrap()),
            0x1234_5678
        );

        // Relocs stripped suppresses ImageDynamicallyRelocated; VirtualSize==0 falls back to RawSize.
        let mut stripped = raw.clone();
        wr_u16(
            &mut stripped,
            LFANEW + 22,
            IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_RELOCS_STRIPPED,
        );
        wr_u32(&mut stripped, SEC_TABLE_OFF + 8, 0); // .text VirtualSize = 0 -> RawSize (0x200)
        let stripped_layout = ImageLayout::parse(&stripped).expect("relocs-stripped exe");
        assert_eq!(stripped_layout.info[0x33], 0);
        assert_eq!(
            &stripped_layout.bytes[0x1000..0x1200],
            &stripped[0x400..0x600]
        );
    }

    #[test]
    fn rejects_non_mz_wrong_arch_dll_and_header_edges() {
        assert_eq!(
            ImageLayout::parse(&[]).unwrap_err(),
            STATUS_INVALID_IMAGE_NOT_MZ
        );
        assert_eq!(
            ImageLayout::parse(b"#!/bin/sh\n").unwrap_err(),
            STATUS_INVALID_IMAGE_NOT_MZ
        );
        assert_eq!(
            ImageLayout::parse(&[0u8; 128]).unwrap_err(),
            STATUS_INVALID_IMAGE_NOT_MZ
        );

        let base_raw = make_zig_shaped_exe();

        // Raw buffer > 64 MiB rejected without touching pages.
        let oversized_raw = vec![0u8; MAX_IMAGE_BYTES + 1];
        assert_eq!(
            ImageLayout::parse(&oversized_raw).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // e_lfanew overlapping DOS header.
        let mut bad = base_raw.clone();
        wr_u32(&mut bad, 0x3C, 0x20);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Corrupted PE signature.
        let mut bad = base_raw.clone();
        bad[LFANEW..LFANEW + 4].copy_from_slice(b"NE\0\0");
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Non-AMD64 machines (i386, ARM64).
        for machine in [IMAGE_FILE_MACHINE_I386, IMAGE_FILE_MACHINE_ARM64] {
            let mut bad = base_raw.clone();
            wr_u16(&mut bad, LFANEW + 4, machine);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // PE32 optional header magic.
        let mut bad = base_raw.clone();
        wr_u16(&mut bad, OPT_OFF, IMAGE_NT_OPTIONAL_HDR32_MAGIC);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // DLL, system image, or missing IMAGE_FILE_EXECUTABLE_IMAGE.
        for chars in [
            IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_DLL,
            IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_SYSTEM,
            0x0020,
        ] {
            let mut bad = base_raw.clone();
            wr_u16(&mut bad, LFANEW + 22, chars);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // Zero sections.
        let mut bad = base_raw.clone();
        wr_u16(&mut bad, LFANEW + 6, 0);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // NumberOfRvaAndSizes overflows SizeOfOptionalHeader into section table.
        let mut bad = base_raw.clone();
        wr_u32(&mut bad, OPT_OFF + 108, 17);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // SizeOfHeaders smaller than section table end or misaligned.
        let mut bad = base_raw.clone();
        wr_u32(&mut bad, OPT_OFF + 60, 0x200);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        let mut bad = base_raw.clone();
        wr_u32(&mut bad, OPT_OFF + 60, 0x380);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );
    }

    #[test]
    fn rejects_alignment_overlap_entry_base_and_bounds_edges() {
        let base_raw = make_zig_shaped_exe();

        // Invalid SectionAlignment (< 4 KiB or non-power-of-two).
        for align in [0u32, 0x800, 0x3000] {
            let mut bad = base_raw.clone();
            wr_u32(&mut bad, OPT_OFF + 32, align);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // Invalid FileAlignment (< 512, non-power-of-two, or > SectionAlignment).
        for align in [0u32, 0x100, 0x300, 0x2000] {
            let mut bad = base_raw.clone();
            wr_u32(&mut bad, OPT_OFF + 36, align);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // SizeOfImage misaligned or > 64 MiB.
        for size in [0x5800u32, (MAX_IMAGE_BYTES as u32) + 0x1000] {
            let mut bad = base_raw.clone();
            wr_u32(&mut bad, OPT_OFF + 56, size);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // Preferred ImageBase: zero, unaligned, above user space, or overflow.
        for img_base in [
            0u64,
            0x0000_0000_0000_1000,
            0x0000_0001_4000_1000,
            0x0000_7FFF_FFFF_0000,
            0xFFFF_F800_0000_0000,
            u64::MAX - 0xFFF,
        ] {
            let mut bad = base_raw.clone();
            wr_u64(&mut bad, OPT_OFF + 24, img_base);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // Section overlapping headers (RVA = 0) or overlapping previous section.
        let mut bad = base_raw.clone();
        wr_u32(&mut bad, SEC_TABLE_OFF + 12, 0);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        let mut bad = base_raw.clone();
        wr_u32(&mut bad, SEC_TABLE_OFF + SECTION_HEADER_SIZE + 12, 0x1000);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // .bss overlapping second page of .data (0x3000..0x5000).
        let mut bad = base_raw.clone();
        wr_u32(
            &mut bad,
            SEC_TABLE_OFF + 3 * SECTION_HEADER_SIZE + 12,
            0x4000,
        );
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Section RVA + aligned size exceeding SizeOfImage.
        let mut bad = base_raw.clone();
        wr_u32(
            &mut bad,
            SEC_TABLE_OFF + 3 * SECTION_HEADER_SIZE + 8,
            0x2000,
        );
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Section raw range overlapping headers, misaligned, overlapping another section, or past EOF.
        let mut bad = base_raw.clone();
        wr_u32(&mut bad, SEC_TABLE_OFF + 20, 0x200);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        let mut bad = base_raw.clone();
        wr_u32(&mut bad, SEC_TABLE_OFF + 20, 0x480);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        let mut bad = base_raw.clone();
        wr_u32(&mut bad, SEC_TABLE_OFF + SECTION_HEADER_SIZE + 20, 0x400);
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        let truncated = &base_raw[..base_raw.len() - 1];
        assert_eq!(
            ImageLayout::parse(truncated).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Section raw_size exceeding aligned virtual size.
        let mut bad = base_raw.clone();
        bad.resize(0x2000, 0);
        wr_u32(&mut bad, SEC_TABLE_OFF + 16, 0x1200); // .text raw_size > aligned_vsize (0x1000)
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );

        // Entry point: zero, in headers, past .text VirtualSize, or in non-executable .rdata.
        for entry in [0u32, 0x100, 0x11E6, 0x2000, 0x6000] {
            let mut bad = base_raw.clone();
            wr_u32(&mut bad, OPT_OFF + 16, entry);
            assert_eq!(
                ImageLayout::parse(&bad).unwrap_err(),
                STATUS_INVALID_IMAGE_FORMAT
            );
        }

        // Entry section marked discardable rejected.
        let mut bad = base_raw.clone();
        wr_u32(
            &mut bad,
            SEC_TABLE_OFF + 36,
            IMAGE_SCN_CNT_CODE
                | IMAGE_SCN_MEM_EXECUTE
                | IMAGE_SCN_MEM_READ
                | IMAGE_SCN_MEM_DISCARDABLE,
        );
        assert_eq!(
            ImageLayout::parse(&bad).unwrap_err(),
            STATUS_INVALID_IMAGE_FORMAT
        );
    }
}
