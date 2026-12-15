//! Win11 26100.863 AMD64 KernelBase, GetNamedLocaleHashNode (1b7d0)
//! and the specific, default-sort branch of MakeNamedLocaleHashNode
//! (497fa..498c7). Wine's NlsValidateLocale returns the record itself.
//! The two ABIs share lookup and locale data, not their pointer layouts.

use super::{guest, locale_data::same_name, resolve_lcid, resolve_locale_tag, ResolvedLocale};
use crate::kernel32::memory::{self, GuestReservation};
use crate::ntdll::language;
use std::sync::Mutex;

const SIZE: usize = 0x70;
const MAX_NODES: usize = 1024;

struct Node {
    owner: GuestReservation,
    generation: u64,
    table: usize,
    length: usize,
    locale: ResolvedLocale,
    mirror: [u8; SIZE],
    display: [usize; 2],
}

// Published addresses are not reused for newer locale views. Never follow
// links or string offsets from the copy visible to a guest.
static NODES: Mutex<Vec<Node>> = Mutex::new(Vec::new());

impl Node {
    fn live(&self) -> bool {
        let mut bytes = [0; SIZE];
        self.owner.read_prefix(&mut bytes).is_some()
            && bytes == self.mirror
            && memory::allocation_generation(self.table) == Some(self.generation)
            && memory::inaccessible(self.table, self.length, false).is_none()
    }
}

pub(crate) fn lookup(token: *const u8) -> Option<(ResolvedLocale, [usize; 2])> {
    let nodes = crate::thread::defer_lock(&NODES);
    let node = nodes
        .iter()
        .find(|node| node.owner.base() == token as usize)?;
    node.live().then(|| (node.locale.clone(), node.display))
}

fn word(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}

fn dword(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize)
}

unsafe fn find(name: *const u16) -> Option<usize> {
    let locale = if name.is_null() {
        resolve_lcid(language::default_locale(true))?
    } else {
        let text = String::from_utf16(&guest::wide(name, 85).ok()?).ok()?;
        if same_name(&text, "!x-sys-default-locale") {
            resolve_lcid(language::default_locale(false))?
        } else {
            // Resolve back through the LCID to reject aliases or neutral
            // names that ICU mapped to a different canonical record.
            let loc = resolve_lcid(resolve_locale_tag(&text)?.lcid)?;
            if !same_name(&loc.bcp47, &text) {
                return None;
            }
            loc
        }
    };
    let id = locale.lcid;
    if id > 0xffff || matches!(id, 0x040a | 0x1000) {
        return None;
    }
    let (table, generation, data) = language::generated_locale_table()?;
    let mut nodes = crate::thread::defer_lock(&NODES);
    if let Some(node) = nodes
        .iter()
        .find(|n| n.generation == generation && n.locale.lcid == id && n.live())
    {
        return Some(node.owner.base());
    }
    if nodes.len() >= MAX_NODES {
        return None;
    }
    let index = dword(data, 0x2c)?;
    let count = word(data, 0x1e)?;
    let entry = data
        .get(index..index + 8 * count)?
        .chunks_exact(8)
        .find(|e| dword(e, 0) == Some(id as usize))?;
    let offset = dword(data, 0x24)? + word(entry, 4)? * word(data, 0x22)?;
    let record = data.get(offset..offset + 0x148)?;
    if record[0x18] & 1 == 0 {
        return None;
    }
    let pool = dword(data, 0x40)?;
    let string = |field| {
        let start = pool + 2 * dword(record, field)?;
        let end = start + 2 * (1 + word(data, start)?);
        (word(data, end)? == 0).then_some(table + start)
    };
    let canonical = string(0)? + 2;
    let parent = string(0xb8)? + 2;
    let display = [string(0xec)?, string(0xf0)?];
    // Setup of the base table at fa7c8 reads its version through
    // the first relative offset. +48 is not the record stride.
    let version = dword(data, dword(data, 0)?)?;
    let attrs =
        word(record, 0xa)? | ((record[0x7a] as usize) << 16) | ((record[0x7b] as usize) << 32);
    nodes.try_reserve(1).ok()?;
    let owner = memory::reserve_guest_owned(SIZE).ok()?;
    let base = owner.base();
    let mut mirror = [0u8; SIZE];
    for (part, value) in mirror.chunks_exact_mut(8).zip([
        id as usize,
        canonical,
        canonical,
        parent,
        canonical,
        table + offset,
        table + pool,
        table + offset,
        table + pool,
        version | (0x21usize << 32),
        attrs,
        0,
        0,
        base,
    ]) {
        part.copy_from_slice(&value.to_le_bytes());
    }
    let node = Node {
        owner,
        generation,
        table,
        length: data.len(),
        locale,
        mirror,
        display,
    };
    if nodes.iter().any(|n| n.owner.base() == base)
        || owner.commit(0, owner.size()).is_err()
        || owner
            .with_writable(0, SIZE, || {
                std::ptr::copy_nonoverlapping(node.mirror.as_ptr(), base as *mut u8, SIZE)
            })
            .is_none()
        || !memory::protect_heap_ranges(&[(owner, base, owner.size())], true)
        || !node.live()
    {
        let _ = memory::release_guest_owned(owner);
        return None;
    }
    nodes.push(node);
    Some(base)
}

// DX controls whether the caller already owns KernelBase's internal table
// lock. The guest cannot own our private cache lock, so always take it.
pub unsafe extern "win64" fn GetNamedLocaleHashNode(name: *const u16, _locked: u16) -> *const u8 {
    let saved = crate::teb::last_error();
    let ptr = find(name).unwrap_or(0);
    crate::teb::set_last_error(saved);
    ptr as *const u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn specific_hash_uses_the_generated_record_and_rejects_forged_tokens() {
        unsafe {
            let node = GetNamedLocaleHashNode(to_wide_z("en-US").as_ptr(), 0);
            assert!(!node.is_null());
            assert_eq!(node, GetNamedLocaleHashNode(to_wide_z("EN-us").as_ptr(), 2));
            let (locale, display) = lookup(node).unwrap();
            assert_eq!(locale.lcid, 0x409);
            assert_eq!(super::super::lookup(node).unwrap().bcp47, "en-US");
            assert_eq!(
                node.add(0x68).cast::<usize>().read_unaligned(),
                node as usize
            );
            assert_ne!((display[0] as *const u16).read_unaligned(), 0);
            let copy = node.cast::<[u8; SIZE]>().read_unaligned();
            assert!(lookup(copy.as_ptr()).is_none());
            assert!(GetNamedLocaleHashNode(to_wide_z("en").as_ptr(), 0).is_null());
            assert!(GetNamedLocaleHashNode(1usize as _, 0).is_null());
        }
    }
}
