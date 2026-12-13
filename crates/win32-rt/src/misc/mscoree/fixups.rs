//! Keep the original tokens separately from live IJW entries, following
//! GetTokenForVTableEntry in Wine 12.0-rc2 dlls/mscoree/corruntimehost.c
//! (Copyright 2008 Alistair Leslie-Hughes, LGPL-2.1-or-later). This reads
//! IMAGE_COR_VTABLEFIXUP records. It never patches or executes their slots.

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use pe_image::{consts::IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR, ClrHeader, Pe};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

struct Slots {
    rva: usize,
    tokens: Vec<u32>,
}

static TABLES: LazyLock<Mutex<HashMap<usize, Vec<Slots>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// Copy only checked parts of the image. Even live modules can contain
// unreadable gaps between sections and discarded pages.
unsafe fn snapshot(base: usize, size: usize) -> Option<Vec<Slots>> {
    let read = |offset: usize, len: usize| -> Option<Vec<u8>> {
        if offset.checked_add(len)? > size {
            return None;
        }
        let address = base.checked_add(offset)?;
        if !guest_io_accessible(address, len, false) {
            return None;
        }
        let mut bytes = vec![0; len];
        read_guest_io_bytes(address as *const u8, &mut bytes).ok()?;
        Some(bytes)
    };
    let word = |offset| Some(u32::from_le_bytes(read(offset, 4)?.try_into().ok()?) as usize);
    let nt = word(0x3c)?;
    let header_size = word(nt + 24 + 60)?;
    if !(64..=1024 * 1024).contains(&header_size) {
        return None;
    }
    let headers = read(0, header_size)?;
    let pe = Pe::parse_mapped(&headers).ok()?;
    if pe.headers.size_of_image as usize > size {
        return None;
    }
    let section = |rva: usize, len: usize| {
        let end = rva.checked_add(len)?;
        if end > pe.headers.size_of_image as usize {
            return None;
        }
        let owner = pe.section_for_rva(rva as u32)?;
        if end > owner.rva as usize + owner.raw_size.max(owner.virtual_size) as usize {
            return None;
        }
        read(rva, len)
    };
    let cli = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR);
    if cli.size < 72 || cli.rva == 0 {
        return None;
    }
    let clr = ClrHeader::from_bytes(&section(cli.rva as usize, 72)?).ok()?;
    if clr.cb < 72 || clr.cb > cli.size {
        return None;
    }
    let dir = clr.vtable_fixups;
    if dir.rva == 0 || dir.size == 0 || dir.size % 8 != 0 || dir.size > 8 * 65536 {
        return None;
    }
    let records = section(dir.rva as usize, dir.size as usize)?;
    let mut result = Vec::new();
    let mut total = 0;
    for record in records.chunks_exact(8) {
        let rva = u32::from_le_bytes(record[..4].try_into().ok()?) as usize;
        let count = u16::from_le_bytes([record[4], record[5]]) as usize;
        let flags = u16::from_le_bytes([record[6], record[7]]);
        if flags & 3 != 2 || count == 0 {
            continue;
        }
        total += count;
        if total > 1_048_576 {
            return None;
        }
        let bytes = section(rva, 8 * count)?;
        let mut tokens = Vec::with_capacity(count);
        for slot in bytes.chunks_exact(8) {
            let token = u64::from_le_bytes(slot.try_into().ok()?);
            // An already patched slot is an address, not a MethodDef token.
            if token >> 24 != 6 || token & 0xff_ffff == 0 {
                return None;
            }
            tokens.push(token as u32);
        }
        result.push(Slots { rva, tokens });
    }
    result.sort_unstable_by_key(|slots| slots.rva);
    if result
        .windows(2)
        .any(|pair| pair[0].rva + pair[0].tokens.len() * 8 > pair[1].rva)
    {
        return None;
    }
    Some(result)
}

pub(super) unsafe fn attach(base: usize) {
    let Some(loader) = crate::try_loader() else {
        return;
    };
    let Some((size, _)) = loader.module_image_info(base) else {
        return;
    };
    if base == 0 || loader.is_builtin_module(base) {
        return;
    }
    if let Some(slots) = snapshot(base, size as usize).filter(|slots| !slots.is_empty()) {
        TABLES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(base)
            .or_insert(slots);
    }
}

pub(super) fn detach(base: usize) {
    TABLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&base);
}

pub unsafe extern "win64" fn GetTokenForVTableEntry(base: usize, entry: *const *const u8) -> u32 {
    let Some(rva) = (entry as usize).checked_sub(base) else {
        return 0;
    };
    let modules = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slots) = modules.get(&base) else {
        return 0;
    };
    let index = slots.partition_point(|s| s.rva <= rva);
    if index == 0 {
        return 0;
    }
    let table = &slots[index - 1];
    table
        .tokens
        .get((rva - table.rva) / 8)
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;

    #[test]
    fn token_snapshot_survives_fixup_then_retires_with_the_module() {
        let bytes = TestAsmBuilder::new("Fixups").build();
        let pe = Pe::parse(&bytes).unwrap();
        let text = &pe.sections[0];
        let root = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR).rva as usize;
        let mut mapped = vec![0; pe.headers.size_of_image as usize];
        let headers = pe.headers.size_of_headers as usize;
        mapped[..headers].copy_from_slice(&bytes[..headers]);
        let start = text.raw_offset as usize;
        let size = text.raw_size as usize;
        mapped[root..root + size].copy_from_slice(&bytes[start..start + size]);
        let table = root + size - 24;
        let entries = table + 8;
        mapped[root + 48..root + 52].copy_from_slice(&(table as u32).to_le_bytes());
        mapped[root + 52..root + 56].copy_from_slice(&8u32.to_le_bytes());
        mapped[table..table + 4].copy_from_slice(&(entries as u32).to_le_bytes());
        mapped[table + 4..entries].copy_from_slice(&[2, 0, 6, 0]);
        mapped[entries..entries + 8].copy_from_slice(&0x06000001u64.to_le_bytes());
        mapped[entries + 8..entries + 16].copy_from_slice(&0x06000002u64.to_le_bytes());
        let base = mapped.as_ptr() as usize;
        unsafe {
            let tables = snapshot(base, mapped.len()).unwrap();
            TABLES.lock().unwrap().insert(base, tables);
            mapped[entries..entries + 16].fill(0xab);
            let entry = (base + entries) as *const *const u8;
            assert_eq!(GetTokenForVTableEntry(base, entry), 0x06000001);
            assert_eq!(GetTokenForVTableEntry(base, entry.add(1)), 0x06000002);
            assert_eq!(GetTokenForVTableEntry(base, entry.add(2)), 0);
            assert_eq!(GetTokenForVTableEntry(base + 8, entry), 0);
            assert!(snapshot(base, mapped.len()).is_none());
            detach(base);
            assert_eq!(GetTokenForVTableEntry(base, entry), 0);
            mapped[table + 4..entries].copy_from_slice(&[2, 0, 1, 0]);
            assert!(snapshot(base, mapped.len()).unwrap().is_empty());
            assert!(snapshot(base, 20).is_none());
        }
    }
}
