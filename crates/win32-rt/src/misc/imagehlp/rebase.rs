//! ReBaseImage and ReBaseImage64 on detached local PE32/PE32+ files.
//! The Win64 declarations are from Wine's dlls/imagehlp/modify.c. The
//! update rules follow Microsoft's ReBaseImage64 and PE/COFF documentation.
//! Treat the address as a preferred file address only. Nothing is loaded.

use super::disk::{
    buffer, checksum, dword, finish, set_dword, word, Layout, Result, Snapshot, BAD_IMAGE,
    MAX_BYTES, TOO_LARGE,
};
use super::separate::{companion_edit, companion_path};
use crate::misc::dbghelp::paths_local::{absolute_local, Unit};
use crate::types::*;
use pe_image::consts::{
    IMAGE_DIRECTORY_ENTRY_BASERELOC, IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR,
    IMAGE_DIRECTORY_ENTRY_DEBUG, IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE, IMAGE_FILE_RELOCS_STRIPPED,
    IMAGE_REL_BASED_ABSOLUTE, IMAGE_REL_BASED_DIR64, IMAGE_REL_BASED_HIGH, IMAGE_REL_BASED_HIGHADJ,
    IMAGE_REL_BASED_HIGHLOW, IMAGE_REL_BASED_LOW,
};
use pe_image::BaseReloc;

const SYSTEM: u16 = 0x1000;
const DEBUG_STRIPPED: u16 = 0x200;
const MAX_FIXUPS: usize = 4 * 1024 * 1024;

fn editable(name: &str, layout: &Layout, bytes: &[u8], allow_system: bool) -> Result<()> {
    layout.require_unsigned(bytes)?;
    layout.machine(bytes)?;
    let flags = word(bytes, layout.nt + 22)?;
    if (!allow_system && flags & SYSTEM != 0)
        || name.split('\\').any(|part| {
            part.eq_ignore_ascii_case("System32") || part.eq_ignore_ascii_case("SysWOW64")
        })
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    // A split .dbg is staged together with the image. Reject embedded
    // symbol tables and managed images that need a different rewrite.
    if word(bytes, layout.nt + 94)? & IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE != 0
        || flags & IMAGE_FILE_RELOCS_STRIPPED != 0
        || (flags & DEBUG_STRIPPED == 0
            && layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_DEBUG)? != (0, 0))
        || layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR)? != (0, 0)
        || dword(bytes, layout.nt + 12)? != 0
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

fn width(kind: u8) -> usize {
    match kind {
        IMAGE_REL_BASED_DIR64 => 8,
        IMAGE_REL_BASED_HIGHLOW => 4,
        _ => 2,
    }
}

/// Translate each validated RVA to its raw file offset so pe_image's
/// relocation arithmetic can operate on the staged file without ever
/// constructing a mapped image. Overlapping destinations are ambiguous.
fn file_fixups(layout: &Layout, bytes: &[u8]) -> Result<Vec<BaseReloc>> {
    let (rva, len) = layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_BASERELOC)?;
    if (rva, len) == (0, 0) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let start = layout.offset(rva, len as usize)?;
    if start < layout.headers || len < 8 || len % 4 != 0 {
        return Err(BAD_IMAGE);
    }
    let end = start + len as usize;
    let mut rows = Vec::new();
    let mut next = start;
    while next < end {
        if next + 8 > end {
            return Err(BAD_IMAGE);
        }
        let page = dword(bytes, next)?;
        let size = dword(bytes, next + 4)? as usize;
        if page % 4096 != 0 || size < 8 || size % 4 != 0 || next + size > end {
            return Err(BAD_IMAGE);
        }
        let mut slots = bytes[next + 8..next + size].chunks_exact(2);
        while let Some(slot) = slots.next() {
            let value = u16::from_le_bytes(slot.try_into().unwrap());
            let kind = (value >> 12) as u8;
            let addend = match (kind, layout.pe64) {
                (IMAGE_REL_BASED_ABSOLUTE, _) => continue,
                (IMAGE_REL_BASED_HIGH | IMAGE_REL_BASED_LOW | IMAGE_REL_BASED_HIGHLOW, false)
                | (IMAGE_REL_BASED_DIR64, true) => 0,
                (IMAGE_REL_BASED_HIGHADJ, false) => {
                    // The entire companion slot is a signed low word. Its
                    // high nibble must never be decoded as another fixup.
                    let low = slots.next().ok_or(BAD_IMAGE)?;
                    i16::from_le_bytes(low.try_into().unwrap())
                }
                _ => return Err(err::ERROR_NOT_SUPPORTED),
            };
            let width = width(kind);
            let target = page.checked_add(u32::from(value & 4095)).ok_or(BAD_IMAGE)?;
            let at = layout.offset(target, width)?;
            if at < layout.headers || (at < end && at + width > start) {
                return Err(BAD_IMAGE);
            }
            if rows.len() >= MAX_FIXUPS {
                return Err(TOO_LARGE);
            }
            rows.try_reserve(1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            rows.push(BaseReloc {
                rva: u32::try_from(at).map_err(|_| TOO_LARGE)?,
                kind,
                addend,
            });
        }
        next += size;
    }
    rows.sort_unstable_by_key(|row| row.rva);
    if rows
        .windows(2)
        .any(|pair| pair[0].rva as usize + width(pair[0].kind) > pair[1].rva as usize)
    {
        return Err(BAD_IMAGE);
    }
    Ok(rows)
}

fn apply(
    name: &str,
    symbols: &str,
    snapshot: &Snapshot,
    layout: &Layout,
    old_base: u64,
    base: u64,
    timestamp: u32,
) -> Result<()> {
    let positions = file_fixups(layout, &snapshot.bytes)?;
    let mut bytes = snapshot.stage()?;
    let delta = base.wrapping_sub(old_base) as i64;
    pe_image::apply_relocations(&mut bytes, &positions, delta).map_err(|_| BAD_IMAGE)?;
    layout.set_value(&mut bytes, layout.base_field(), base)?;
    let stamp = if timestamp == 0 {
        dword(&bytes, layout.nt + 8)?.wrapping_add(1)
    } else {
        timestamp
    };
    set_dword(&mut bytes, layout.nt + 8, stamp)?;
    checksum(&mut bytes, layout.nt)?;
    if let Some(path) = companion_path(name, symbols, layout, &snapshot.bytes, &bytes)? {
        let (debug, updated) = companion_edit(
            &path,
            layout,
            &snapshot.bytes,
            &bytes,
            MAX_BYTES - snapshot.bytes.len(),
        )?;
        Snapshot::commit_set(&[(snapshot, Some(&bytes)), (&debug, Some(&updated))])
    } else {
        snapshot.commit(&bytes)
    }
}

pub unsafe extern "win64" fn ReBaseImage64(
    image_name: LPCSTR,
    symbols: LPCSTR,
    rebase: BOOL,
    allow_system: BOOL,
    down: BOOL,
    limit: u32,
    old_size: *mut u32,
    old_base: *mut u64,
    new_size: *mut u32,
    new_base: *mut u64,
    timestamp: u32,
) -> BOOL {
    finish((|| {
        buffer(old_size, 4, true)?;
        buffer(old_base, 8, true)?;
        buffer(new_size, 4, true)?;
        buffer(new_base, 8, false)?;
        buffer(new_base, 8, true)?;
        let name = absolute_local(&u8::input(image_name)?)?;
        let snapshot = Snapshot::open(&name, rebase != FALSE)?;
        let layout = Layout::parse(&snapshot.bytes)?;
        let size = layout.image_size(&snapshot.bytes)?;
        let old = layout.value(&snapshot.bytes, layout.base_field())?;
        let desired = new_base.read_unaligned();
        if limit != 0 && size > limit {
            return Err(TOO_LARGE);
        }
        // With downward allocation, the input is the upper bound of the
        // next available interval. PE image bases are aligned to 64 KiB.
        let base = if down != FALSE {
            desired
                .checked_sub(u64::from(size))
                .ok_or(err::ERROR_INVALID_PARAMETER)?
                & !0xffff
        } else {
            desired
        };
        if rebase != FALSE {
            editable(&name, &layout, &snapshot.bytes, allow_system != FALSE)?;
            if base == 0
                || base & 0xffff != 0
                || base
                    .checked_add(u64::from(size))
                    .is_none_or(|end| !layout.pe64 && end > 1 << 32)
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let symbols = u8::read(symbols, 32768)?;
            apply(&name, &symbols, &snapshot, &layout, old, base, timestamp)?;
        }
        old_size.write_unaligned(size);
        old_base.write_unaligned(old);
        new_size.write_unaligned(size);
        if down != FALSE {
            new_base.write_unaligned(base);
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn ReBaseImage(
    image_name: LPCSTR,
    symbols: LPCSTR,
    rebase: BOOL,
    allow_system: BOOL,
    down: BOOL,
    limit: u32,
    old_size: *mut u32,
    old_base: *mut usize,
    new_size: *mut u32,
    new_base: *mut usize,
    timestamp: u32,
) -> BOOL {
    ReBaseImage64(
        image_name,
        symbols,
        rebase,
        allow_system,
        down,
        limit,
        old_size,
        old_base.cast(),
        new_size,
        new_base.cast(),
        timestamp,
    )
}

// Only a terminal, dedicated, discardable .reloc section is removable.
// Reject overlays, mixed sections and references to the data being removed.
fn remove(name: &str) -> Result<()> {
    let snapshot = Snapshot::open(name, true)?;
    let layout = Layout::parse(&snapshot.bytes)?;
    let data = &snapshot.bytes;
    editable(name, &layout, data, false)?;
    if word(data, layout.nt + 22)? & DEBUG_STRIPPED != 0 {
        // Removing a section changes the .dbg section table itself.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let size = layout.image_size(data)?;
    let last = layout.sections.last().ok_or(BAD_IMAGE)?;
    let (rva, len) = layout.directory(data, IMAGE_DIRECTORY_ENTRY_BASERELOC)?;
    if last.name != *b".reloc\0\0"
        || last.flags & 0x0200_0040 != 0x0200_0040
        || layout.sections.len() < 2
        || rva != last.rva
        || last.raw.end != data.len()
        || len == 0
        || len as usize > last.raw.len()
        || data[last.raw.start + len as usize..]
            .iter()
            .any(|&b| b != 0)
        || dword(data, layout.nt + 40)? >= rva
        || data[layout.table.end - 16..layout.table.end - 4]
            .iter()
            .any(|&b| b != 0)
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let old_size = dword(data, layout.nt + 32)?;
    let align = dword(data, layout.nt + 56)?;
    if old_size < last.raw.len() as u32 || align == 0 || rva % align != 0 || size <= rva {
        return Err(BAD_IMAGE);
    }
    for index in 0.. {
        if layout.field(index).is_err() {
            break;
        }
        if index != IMAGE_DIRECTORY_ENTRY_BASERELOC {
            let (start, size) = layout.directory(data, index)?;
            if start >= rva || start.checked_add(size).is_none_or(|end| end > rva) {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        }
    }
    if file_fixups(&layout, data)?
        .iter()
        .any(|row| row.rva as usize + width(row.kind) > last.raw.start)
    {
        return Err(BAD_IMAGE);
    }
    let mut staged = snapshot.stage()?;
    staged.truncate(last.raw.start);
    let flags = word(data, layout.nt + 22)? | IMAGE_FILE_RELOCS_STRIPPED;
    staged[layout.nt + 22..layout.nt + 24].copy_from_slice(&flags.to_le_bytes());
    let count = layout.sections.len() as u16 - 1;
    staged[layout.nt + 6..layout.nt + 8].copy_from_slice(&count.to_le_bytes());
    set_dword(
        &mut staged,
        layout.nt + 32,
        old_size - last.raw.len() as u32,
    )?;
    set_dword(&mut staged, layout.nt + 80, rva)?;
    let field = layout.field(IMAGE_DIRECTORY_ENTRY_BASERELOC)?;
    staged[field..field + 8].fill(0);
    staged[layout.table.end - 40..layout.table.end].fill(0);
    checksum(&mut staged, layout.nt)?;
    Layout::parse(&staged)?.image_size(&staged)?;
    snapshot.commit(&staged)
}

pub unsafe extern "win64" fn RemoveRelocations(image_name: LPSTR) {
    if let Err(error) = u8::input(image_name)
        .and_then(|name| absolute_local(&name))
        .and_then(|name| remove(&name))
    {
        log::warn!("imagehlp!RemoveRelocations declined detached file edit ({error})");
        crate::teb::set_last_error(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::imagehlp::disk::tests::{image, put, Fixture, IMAGE, NT, OPT};
    use std::ptr::null;

    fn fixture(pe64: bool) -> Vec<u8> {
        let mut bytes = image(pe64);
        let layout = Layout::parse(&bytes).unwrap();
        let entry = layout.field(IMAGE_DIRECTORY_ENTRY_BASERELOC).unwrap();
        put(&mut bytes, entry, 0x2000);
        put(&mut bytes, entry + 4, 12);
        let at = layout.table.start + 40;
        bytes[at..at + 8].copy_from_slice(b".reloc\0\0");
        put(&mut bytes, at + 36, 0x4200_0040);
        put(&mut bytes, 0x400, 0x1000);
        put(&mut bytes, 0x404, 12);
        put(&mut bytes, 0x408, if pe64 { 0xa005 } else { 0x3005 });
        layout.set_value(&mut bytes, 0x205, 0x401234).unwrap();
        bytes
    }

    #[test]
    fn dry_run_then_rebase_adjusts_only_the_selected_words_and_header() {
        let f = Fixture::new();
        for pe64 in [false, true] {
            let before = fixture(pe64);
            f.put(&before);
            let (mut old_size, mut old, mut size) = (0, 0, 0);
            let base = if pe64 { 0x2_1000_0000 } else { 0x100000 };
            let mut next = base;
            unsafe {
                assert_eq!(
                    ReBaseImage(
                        IMAGE,
                        null(),
                        FALSE,
                        FALSE,
                        FALSE,
                        0,
                        &mut old_size,
                        &mut old,
                        &mut size,
                        &mut next,
                        0
                    ),
                    TRUE
                );
                assert_eq!(
                    (old_size, old, size, next),
                    (0x3000, 0x400000, 0x3000, base)
                );
                assert_eq!(f.get(), before);
                let mut result = [0xa5u8; 10];
                let mut next64 = next as u64;
                assert_eq!(
                    ReBaseImage64(
                        IMAGE,
                        null(),
                        TRUE,
                        FALSE,
                        FALSE,
                        0x3000,
                        &mut old_size,
                        result.as_mut_ptr().add(1).cast(),
                        &mut size,
                        &mut next64,
                        0
                    ),
                    TRUE
                );
                assert_eq!((result[0], result[9]), (0xa5, 0xa5));
                assert_eq!(&result[1..9], &0x400000u64.to_le_bytes());
                let output = f.get();
                let layout = Layout::parse(&output).unwrap();
                assert_eq!(layout.value(&output, layout.base_field()), Ok(base as u64));
                assert_eq!(dword(&output, NT + 8), Ok(0x1234_5679));
                assert_eq!(layout.value(&output, 0x205), Ok(base as u64 + 0x1234));
                assert_eq!(&output[0x400..], &before[0x400..]);
                assert_eq!(
                    dword(&output, OPT + 64).ok(),
                    super::super::checksum::bytes_checksum(&output)
                );
                next = 0x410000;
                assert_eq!(
                    ReBaseImage(
                        IMAGE,
                        null(),
                        TRUE,
                        FALSE,
                        TRUE,
                        0,
                        &mut old_size,
                        &mut old,
                        &mut size,
                        &mut next,
                        0x1234_5678
                    ),
                    TRUE
                );
                assert_eq!((old, next), (base, 0x400000));
                let mut expected = before;
                checksum(&mut expected, NT).unwrap();
                assert_eq!(f.get(), expected);
            }
        }
    }

    #[test]
    fn rebase_stages_matching_debug_data_and_refuses_to_truncate_a_high_address() {
        use crate::misc::imagehlp::{disk::tests::with_fpo, SplitSymbols};
        let f = Fixture::new();
        f.put(&with_fpo(fixture(true)));
        let mut out = [0u8; 260];
        let mut old_size = 0;
        let mut old = 0;
        let mut size = 0;
        let mut next = 0x210000;
        unsafe {
            assert_eq!(
                SplitSymbols(IMAGE.cast_mut(), null(), out.as_mut_ptr(), 0),
                TRUE
            );
            assert_eq!(
                ReBaseImage64(
                    IMAGE,
                    null(),
                    TRUE,
                    FALSE,
                    FALSE,
                    0,
                    &mut old_size,
                    &mut old,
                    &mut size,
                    &mut next,
                    0x76543210
                ),
                TRUE
            );
        }
        let after = f.get();
        let path = f.dir.join("sample.dbg");
        let dbg = std::fs::read(&path).unwrap();
        assert_eq!(dword(&dbg, 8), Ok(0x76543210));
        assert_eq!(dword(&dbg, 12), dword(&after, OPT + 64));
        assert_eq!(dword(&dbg, 16), Ok(0x210000));
        assert_eq!(&dbg[dbg.len() - 32..], &[0x5c; 32]);
        next = 0x2_1000_0000;
        unsafe {
            assert_eq!(
                ReBaseImage64(
                    IMAGE,
                    null(),
                    TRUE,
                    FALSE,
                    FALSE,
                    0,
                    &mut old_size,
                    &mut old,
                    &mut size,
                    &mut next,
                    0
                ),
                FALSE
            );
        }
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(f.get(), after);
        assert_eq!(std::fs::read(&path).unwrap(), dbg);
    }

    #[test]
    fn pe32_word_pairs_consume_the_entire_signed_companion_slot() {
        let f = Fixture::new();
        let mut bytes = fixture(false);
        let layout = Layout::parse(&bytes).unwrap();
        let entry = layout.field(IMAGE_DIRECTORY_ENTRY_BASERELOC).unwrap();
        put(&mut bytes, entry + 4, 20);
        put(&mut bytes, 0x404, 20);
        // Unaligned HIGH and LOW immediately adjacent to a HIGHLOW.
        put(&mut bytes, 0x408, 0x2003_1001);
        put(&mut bytes, 0x40c, 0x4009_3005);
        put(&mut bytes, 0x410, 0x0000_9000);
        put(&mut bytes, 0x201, 0xabcd_0040);
        put(&mut bytes, 0x209, 0x55aa_0041);
        let rows = file_fixups(&layout, &bytes).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3].addend, -0x7000);
        f.put(&bytes);
        let (mut old_size, mut old, mut size, mut next) = (0, 0, 0, 0x120000);
        unsafe {
            assert_eq!(
                ReBaseImage64(
                    IMAGE,
                    null(),
                    TRUE,
                    FALSE,
                    FALSE,
                    0,
                    &mut old_size,
                    &mut old,
                    &mut size,
                    &mut next,
                    0
                ),
                TRUE
            );
        }
        let after = f.get();
        assert_eq!(dword(&after, 0x201), Ok(0xabcd_0012));
        assert_eq!(dword(&after, 0x205), Ok(0x0012_1234));
        assert_eq!(dword(&after, 0x209), Ok(0x55aa_0013));
        assert_eq!(&after[0x400..], &bytes[0x400..]);

        // HIGHADJ cannot borrow its second slot from another block.
        for bad in [0x4001_0000, 0x2002_1001, 0x1008_3005] {
            let mut invalid = fixture(false);
            put(&mut invalid, 0x408, bad);
            assert_eq!(file_fixups(&layout, &invalid), Err(BAD_IMAGE));
            f.put(&invalid);
            unsafe {
                assert_eq!(
                    ReBaseImage64(
                        IMAGE,
                        null(),
                        TRUE,
                        FALSE,
                        FALSE,
                        0,
                        &mut old_size,
                        &mut old,
                        &mut size,
                        &mut next,
                        0
                    ),
                    FALSE
                );
            }
            assert_eq!(crate::teb::last_error(), BAD_IMAGE);
            assert_eq!(f.get(), invalid);
        }
    }

    #[test]
    fn rejects_unknown_overlapping_truncated_or_protected_relocations_before_publish() {
        let f = Fixture::new();
        let before = fixture(true);
        for (off, value, error) in [
            (0x408, 0x6000, err::ERROR_NOT_SUPPORTED),
            (0x408, 0xa006_a005, BAD_IMAGE),
            (0x408, 0xa1ff, BAD_IMAGE),
            (0x404, 16, BAD_IMAGE),
            (0x400, 0, BAD_IMAGE),
            (0x400, 0x2000, BAD_IMAGE),
            (OPT + 70, 0x40, err::ERROR_NOT_SUPPORTED),
            (OPT + 112 + 32, 0x555, err::ERROR_NOT_SUPPORTED),
            (OPT + 112 + 48, 0x2000, err::ERROR_NOT_SUPPORTED),
            (NT + 22, 0x020b_3002, err::ERROR_ACCESS_DENIED),
        ] {
            let mut bad = before.clone();
            put(&mut bad, off, value);
            f.put(&bad);
            let (mut old_size, mut old, mut size, mut next) = (9, 7, 5, 0x510000);
            unsafe {
                assert_eq!(
                    ReBaseImage64(
                        IMAGE,
                        null(),
                        TRUE,
                        FALSE,
                        FALSE,
                        0,
                        &mut old_size,
                        &mut old,
                        &mut size,
                        &mut next,
                        0
                    ),
                    FALSE
                );
            }
            assert_eq!(crate::teb::last_error(), error);
            assert_eq!(f.get(), bad);
            assert_eq!((old_size, old, size, next), (9, 7, 5, 0x510000));
        }
    }

    #[test]
    fn remove_only_terminal_relocation_section_and_preserve_other_sections() {
        let f = Fixture::new();
        let mut before = fixture(false);
        before.push(0xf0);
        f.put(&before);
        unsafe { RemoveRelocations(IMAGE.cast_mut()) };
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(f.get(), before);
        before.pop();
        f.put(&before);
        unsafe { RemoveRelocations(IMAGE.cast_mut()) };
        let data = f.get();
        let layout = Layout::parse(&data).unwrap();
        assert_eq!(data.len(), 0x400);
        assert_eq!(&data[0x200..], &before[0x200..0x400]);
        assert_eq!(layout.image_size(&data), Ok(0x2000));
        assert_eq!(
            layout.directory(&data, IMAGE_DIRECTORY_ENTRY_BASERELOC),
            Ok((0, 0))
        );
        assert_ne!(
            word(&data, NT + 22).unwrap() & IMAGE_FILE_RELOCS_STRIPPED,
            0
        );
    }
}
