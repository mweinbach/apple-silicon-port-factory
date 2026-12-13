//! Guest-owned ANSI path prefix tables. The caller serializes table access
//! and retains each inserted STRING, its counted bytes and its entry.
//!
//! Wine 12.0-rc2 dlls/ntdll/ntdll.spec lists four Pfx stubs. This is an
//! independent implementation using the Windows DDK ntifs.h PREFIX_TABLE
//! and PREFIX_TABLE_ENTRY layouts. The public Microsoft windows-rs WDK
//! Storage::FileSystem declarations also identify the ntdll entry points.
//! The NT Prefix Table Specification describes whole-component matching.
//! The linked trees use the runtime's existing RTL_SPLAY_LINKS operations.

use super::{RtlCompareString, RtlDelete, RtlSplay, SplayLinks, ANSI_STRING};
use crate::kernel32::memory::inaccessible;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, null_mut};

// A circular list contains one splay tree per component depth, deepest
// first. Only the roots participate in the list. The internal tags are
// private to these operations on the caller's opaque table and entries.
const TABLE: i16 = 1;
const ROOT: i16 = 2;
const CHILD: i16 = 3;
const SEP: u8 = b'\\';

type Head = *mut Header;
type Node = *mut Entry;
type Link = *mut SplayLinks;

#[repr(C, packed)]
struct Header {
    tag: i16,
    depth: i16,
    padding: u32,
    next: Head,
}

#[repr(C, packed)]
struct Entry {
    header: Header,
    parent: Link,
    left: Link,
    right: Link,
    prefix: *const ANSI_STRING,
}

const LINKS: usize = offset_of!(Entry, parent);
const _: () = {
    assert!(size_of::<Header>() == 16 && offset_of!(Header, next) == 8);
    assert!(size_of::<Entry>() == 48 && LINKS == 16);
    assert!(size_of::<SplayLinks>() == 24 && offset_of!(Entry, prefix) == LINKS + 24);
    assert!(size_of::<ANSI_STRING>() == 16 && offset_of!(ANSI_STRING, buf) == 8);
};

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

// A proposed entry is uninitialized caller storage. Check its extent
// against the records and counted strings involved in a mutation without
// consulting any of its old fields.
fn overlaps(entry: Node, address: usize, len: usize) -> bool {
    let start = entry as usize;
    if start <= address {
        address - start < size_of::<Entry>()
    } else {
        start - address < len
    }
}

fn overlaps_key(entry: Node, descriptor: *const ANSI_STRING, key: &ANSI_STRING) -> bool {
    overlaps(entry, descriptor as usize, size_of::<ANSI_STRING>())
        || overlaps(entry, key.buf as usize, key.len as usize)
}

unsafe fn links(entry: Node) -> Link {
    addr_of_mut!((*entry).parent).cast()
}

fn owner(link: Link) -> Option<Node> {
    (link as usize).checked_sub(LINKS).map(|p| p as Node)
}

unsafe fn counted(name: *const ANSI_STRING) -> Option<ANSI_STRING> {
    if name.is_null() || inaccessible(name as usize, size_of::<ANSI_STRING>(), false).is_some() {
        return None;
    }
    let name = name.read_unaligned();
    if name.len == 0
        || name.len > name.max
        || name.buf.is_null()
        || inaccessible(name.buf as usize, name.len as usize, false).is_some()
    {
        return None;
    }
    Some(name)
}

unsafe fn components(name: &ANSI_STRING) -> Option<i16> {
    // The runtime ACP is UTF-8. A backslash is a standalone byte, never
    // part of a multibyte character. Do not normalize, decode or stop at NUL.
    let mut count = 1i16;
    if name.len > 1 {
        for i in 0..name.len as usize {
            if name.buf.add(i).read_unaligned() == SEP {
                count = count.checked_add(1)?;
            }
        }
    }
    Some(count)
}

unsafe fn shorten(name: &mut ANSI_STRING) {
    // Drop one complete component, retaining a single leading backslash
    // as the volume-root prefix.
    while name.len > 1 {
        name.len -= 1;
        if name.buf.add(name.len as usize).read_unaligned() == SEP {
            return;
        }
    }
}

unsafe fn valid_table(table: Head) -> bool {
    writable(table) && (*table).tag == TABLE && (*table).depth == 0
}

// A valid list strictly decreases in depth and ends at the original
// header. Reject broken links instead of following circular guest data.
unsafe fn next_root(table: Head, previous: Head) -> Result<Option<Node>, ()> {
    let head = (*previous).next;
    if head == table {
        return Ok(None);
    }
    let root = head.cast::<Entry>();
    if !writable(root)
        || overlaps(root, table as usize, size_of::<Header>())
        || (previous != table && overlaps(root, previous as usize, size_of::<Entry>()))
        || (*head).tag != ROOT
        || (*head).depth <= 0
        || (previous != table && (*head).depth >= (*previous).depth)
        || (*root).parent != links(root)
    {
        return Err(());
    }
    Ok(Some(root))
}

// The first shallower tree also marks the insertion position for a new
// depth. The predecessor is needed when a splay changes the current root.
unsafe fn position(
    table: Head,
    depth: i16,
    candidate: Option<Node>,
) -> Option<(Head, Option<Node>)> {
    let mut previous = table;
    while let Some(root) = next_root(table, previous).ok()? {
        if candidate.is_some_and(|p| overlaps(p, root as usize, size_of::<Entry>())) {
            return None;
        }
        let head = root.cast::<Header>();
        if (*head).depth <= depth {
            return Some((previous, ((*head).depth == depth).then_some(root)));
        }
        previous = head;
    }
    Some((previous, None))
}

unsafe fn publish(previous: Head, old: Option<Node>, new: Option<Node>) {
    let next = if let Some(root) = old {
        let head = root.cast::<Header>();
        let next = (*head).next;
        (*head).tag = CHILD;
        (*head).next = null_mut();
        next
    } else {
        (*previous).next
    };
    (*previous).next = if let Some(root) = new {
        let head = root.cast::<Header>();
        (*head).tag = ROOT;
        (*head).next = next;
        head
    } else {
        next
    };
}

enum Search {
    Match(Node),
    Vacant(Node, bool),
}

// A splay can reparent a subtree on either side of the search path.
// Check both links before handing the path to the intrusive tree routines.
unsafe fn children(node: Node) -> Option<[Node; 2]> {
    let mut pair: [Node; 2] = [null_mut(); 2];
    for (side, link) in [(*node).left, (*node).right].into_iter().enumerate() {
        if link.is_null() {
            continue;
        }
        let child = owner(link)?;
        if !writable(child)
            || (*child).header.tag != CHILD
            || (*child).header.depth != (*node).header.depth
            || (*child).parent != links(node)
            || overlaps(child, node as usize, size_of::<Entry>())
            || (side != 0
                && !pair[0].is_null()
                && overlaps(child, pair[0] as usize, size_of::<Entry>()))
        {
            return None;
        }
        pair[side] = child;
    }
    Some(pair)
}

unsafe fn search(root: Node, key: &ANSI_STRING, candidate: Option<Node>) -> Option<Search> {
    let mut node = root;
    loop {
        let pair = children(node)?;
        let value = counted((*node).prefix)?;
        if let Some(entry) = candidate {
            if overlaps_key(entry, (*node).prefix, &value)
                || pair.iter().any(|&child| {
                    !child.is_null() && overlaps(entry, child as usize, size_of::<Entry>())
                })
            {
                return None;
            }
        }
        let order = RtlCompareString(key, &value, 0);
        if order == 0 {
            return Some(Search::Match(node));
        }
        let right = order > 0;
        let child = pair[right as usize];
        if child.is_null() {
            return Some(Search::Vacant(node, right));
        }
        node = child;
    }
}

pub unsafe extern "win64" fn PfxInitialize(table: *mut c_void) {
    let head = table.cast::<Header>();
    if writable(head) {
        (*head).tag = TABLE;
        (*head).depth = 0;
        (*head).next = head;
    }
}

pub unsafe extern "win64" fn PfxInsertPrefix(
    table: *mut c_void,
    prefix: *const ANSI_STRING,
    entry: *mut c_void,
) -> u8 {
    let table = table.cast::<Header>();
    let node = entry.cast::<Entry>();
    if !valid_table(table) || !writable(node) || overlaps(node, table as usize, size_of::<Header>())
    {
        return 0;
    }
    let Some(key) = counted(prefix) else { return 0 };
    let Some(depth) = components(&key) else {
        return 0;
    };
    if overlaps_key(node, prefix, &key) {
        return 0;
    }
    let Some((previous, root)) = position(table, depth, Some(node)) else {
        return 0;
    };
    let insert = if let Some(root) = root {
        let Some(Search::Vacant(parent, right)) = search(root, &key, Some(node)) else {
            // Duplicate entries leave both the existing and proposed
            // caller-owned records intact.
            return 0;
        };
        Some((parent, right))
    } else {
        None
    };

    (*node).header.depth = depth;
    (*node).left = null_mut();
    (*node).right = null_mut();
    (*node).prefix = prefix;
    if let Some((parent, right)) = insert {
        (*node).parent = links(parent);
        if right {
            (*parent).right = links(node);
        } else {
            (*parent).left = links(node);
        }
        RtlSplay(links(node));
    } else {
        (*node).parent = links(node);
    }
    publish(previous, root, Some(node));
    1
}

pub unsafe extern "win64" fn PfxFindPrefix(
    table: *mut c_void,
    name: *const ANSI_STRING,
) -> *mut c_void {
    let table = table.cast::<Header>();
    if !valid_table(table) {
        return null_mut();
    }
    let Some(mut key) = counted(name) else {
        return null_mut();
    };
    let Some(mut depth) = components(&key) else {
        return null_mut();
    };
    let mut previous = table;
    while let Ok(Some(root)) = next_root(table, previous) {
        let head = root.cast::<Header>();
        if (*head).depth <= depth {
            while depth > (*head).depth {
                shorten(&mut key);
                depth -= 1;
            }
            match search(root, &key, None) {
                Some(Search::Match(found)) => {
                    if found != root {
                        RtlSplay(links(found));
                        publish(previous, Some(root), Some(found));
                    }
                    return found.cast();
                }
                Some(Search::Vacant(..)) => {}
                None => break,
            }
        }
        previous = head;
    }
    null_mut()
}

pub unsafe extern "win64" fn PfxRemovePrefix(table: *mut c_void, entry: *mut c_void) {
    let table = table.cast::<Header>();
    let node = entry.cast::<Entry>();
    if !valid_table(table) || !writable(node) || !matches!((*node).header.tag, ROOT | CHILD) {
        return;
    }
    let Some((previous, Some(root))) = position(table, (*node).header.depth, None) else {
        return;
    };
    let Some(key) = counted((*node).prefix) else {
        return;
    };
    if !matches!(search(root, &key, None), Some(Search::Match(found)) if found == node) {
        return;
    }
    // With two children RtlDelete also walks and splays the rightmost
    // path under the left child. Validate it before making any changes.
    if !(*node).left.is_null() && !(*node).right.is_null() {
        let Some(mut at) = owner((*node).left) else {
            return;
        };
        loop {
            let Some([_, right]) = children(at) else {
                return;
            };
            if right.is_null() {
                break;
            }
            at = right;
        }
    }
    let new = RtlDelete(links(node));
    publish(previous, Some(root), owner(new));
    (*node).header.tag = 0;
    (*node).header.depth = 0;
    (*node).header.next = null_mut();
    (*node).parent = links(node);
    (*node).left = null_mut();
    (*node).right = null_mut();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_exports_have_win64_signatures_and_addresses() {
        type P = *mut c_void;
        type S = *const ANSI_STRING;
        let init: unsafe extern "win64" fn(P) = PfxInitialize;
        let insert: unsafe extern "win64" fn(P, S, P) -> u8 = PfxInsertPrefix;
        let find: unsafe extern "win64" fn(P, S) -> P = PfxFindPrefix;
        let remove: unsafe extern "win64" fn(P, P) = PfxRemovePrefix;
        for (name, addr) in [
            ("PfxInitialize", init as *const ()),
            ("PfxInsertPrefix", insert as *const ()),
            ("PfxFindPrefix", find as *const ()),
            ("PfxRemovePrefix", remove as *const ()),
        ] {
            assert_eq!(crate::lookup("ntdll.dll", name), Some(addr));
        }
    }

    fn string(bytes: &[u8]) -> ANSI_STRING {
        ANSI_STRING {
            len: bytes.len() as u16,
            max: bytes.len() as u16,
            buf: bytes.as_ptr().cast_mut(),
        }
    }

    #[test]
    fn longest_component_preserves_counted_bytes_and_caller_identity() {
        let names: [&[u8]; 7] = [
            br"\alpha",
            br"\alpha\beta",
            br"\alpha\delta",
            br"\alpha\beta\child",
            br"\Alpha",
            br"\",
            b"\\\xc3\x89\0a",
        ];
        let mut header = [0xa5u8; 18];
        let mut descriptors = [[0xa5u8; 18]; 7];
        let mut records = [[0xa5u8; 50]; 7];
        let mut duplicate = [0xabu8; 50];
        unsafe {
            let table = header.as_mut_ptr().add(1).cast();
            let strings = descriptors.as_mut_ptr();
            let entries = records.as_mut_ptr();
            let key = |i: usize| strings.add(i).cast::<u8>().add(1).cast::<ANSI_STRING>();
            let entry = |i: usize| entries.add(i).cast::<u8>().add(1).cast::<c_void>();
            let find = |s: &[u8]| PfxFindPrefix(table, &string(s));
            PfxInitialize(table);
            assert!(find(names[0]).is_null());
            for (i, name) in names.iter().enumerate() {
                key(i).write_unaligned(string(name));
                if i == 5 {
                    continue;
                }
                assert_eq!(PfxInsertPrefix(table, key(i), entry(i)), 1);
                let original = entry(i).byte_add(40).cast::<*mut ANSI_STRING>();
                assert_eq!(original.read_unaligned(), key(i));
                assert_eq!(find(name), entry(i));
            }
            let mut other = string(br"\alpha\beta-extra");
            other.len = names[1].len() as u16;
            let spare = duplicate.as_mut_ptr().add(1).cast();
            assert_eq!(PfxInsertPrefix(table, &other, spare), 0);
            assert!(duplicate.iter().all(|&b| b == 0xab));
            for missing in [
                br"\alph".as_slice(),
                br"\alphabet",
                br"\ALPHA",
                br"\alpha/beta",
            ] {
                assert!(find(missing).is_null());
            }
            assert_eq!(find(br"\Alpha\beta"), entry(4));
            assert_eq!(find(br"\alpha\betamax"), entry(0));
            assert_eq!(find(br"\alpha\delta\more"), entry(2));
            assert_eq!(find(br"\alpha\beta\child\more"), entry(3));
            assert_eq!(find(b"\\\xc3\x89\0a\\more"), entry(6));
            assert!(find(b"\\\xc3\x89\0b").is_null());
            PfxRemovePrefix(table, entry(3));
            assert_eq!(find(br"\alpha\beta\child"), entry(1));
            PfxRemovePrefix(table, entry(1));
            assert_eq!(find(br"\alpha\beta\child"), entry(0));
            assert_eq!(PfxInsertPrefix(table, &other, spare), 1);
            assert_eq!(find(br"\alpha\beta\child"), spare);
            PfxRemovePrefix(table, spare);
            assert_eq!(PfxInsertPrefix(table, key(5), entry(5)), 1);
            assert_eq!(find(br"\"), entry(5));
            assert_eq!(find(br"\otherwise"), entry(5));
            assert!(find(b"relative").is_null());
            for i in [0, 2, 4, 5, 6] {
                PfxRemovePrefix(table, entry(i));
            }
            assert!(find(br"\alpha\beta").is_null());
            assert_eq!(
                table.byte_add(8).cast::<*mut c_void>().read_unaligned(),
                table
            );
        }
        assert_eq!((header[0], header[17]), (0xa5, 0xa5));
        assert_eq!((duplicate[0], duplicate[49]), (0xab, 0xab));
        for (s, r) in descriptors.iter().zip(records) {
            assert_eq!([s[0], s[17], r[0], r[49]], [0xa5; 4]);
        }
    }

    #[test]
    fn splay_and_delete_preserve_other_prefix_trees_and_payloads() {
        let mut storage = [0usize; 2];
        let table = storage.as_mut_ptr().cast();
        let names: Vec<_> = (0..48).map(|i| format!(r"\group\item{i:02}")).collect();
        let keys: Vec<_> = names.iter().map(|s| string(s.as_bytes())).collect();
        let mut records = [[0u8; 56]; 48];
        let mut live = [true; 48];
        unsafe {
            let p = records.as_mut_ptr().cast::<u8>();
            let entry = |i: usize| p.add(i * 56).cast::<c_void>();
            PfxInitialize(table);
            let mut short = [0usize; 6];
            let parent = short.as_mut_ptr().cast();
            let shallower = string(br"\group");
            assert_eq!(PfxInsertPrefix(table, &shallower, parent), 1);
            for (i, key) in keys.iter().enumerate() {
                entry(i).byte_add(48).cast::<usize>().write_unaligned(i);
                assert_eq!(PfxInsertPrefix(table, key, entry(i)), 1);
            }
            for n in 0..keys.len() {
                let i = (n * 19) % keys.len();
                PfxRemovePrefix(table, entry(i));
                live[i] = false;
                for j in [0, i, (i + 1) % 48, (i + 23) % 48, 47] {
                    let expected = if live[j] { entry(j) } else { parent };
                    assert_eq!(PfxFindPrefix(table, &keys[j]), expected);
                    if live[j] {
                        let root = (*table.cast::<Header>()).next.cast::<Entry>();
                        assert_eq!(root.cast::<c_void>(), expected);
                        assert_eq!({ (*root).parent }, links(root));
                        assert_eq!({ (*root).header.next }, parent.cast());
                    }
                    assert_eq!(entry(j).byte_add(48).cast::<usize>().read_unaligned(), j);
                }
            }
            assert_eq!({ (*table.cast::<Header>()).next }, parent.cast());
            PfxRemovePrefix(table, parent);
            assert!(PfxFindPrefix(table, &shallower).is_null());
        }
    }

    #[test]
    fn insertion_rejects_aliases_on_the_rotation_path_before_any_write() {
        let mut storage = [0xabu8; 80];
        let table = storage.as_mut_ptr().cast();
        let mut records = [[0usize; 6]; 4];
        let keys = [
            string(br"\a"),
            string(br"\b"),
            string(br"\c"),
            string(br"\d"),
        ];
        let first = string(br"\0");
        unsafe {
            let base = records.as_mut_ptr();
            let entry = |n| base.add(n).cast::<c_void>();
            PfxInitialize(table);
            let header = storage;
            assert_eq!(PfxInsertPrefix(table, &first, table.byte_add(1)), 0);
            assert_eq!(storage, header);
            let mut scratch = [0usize; 6];
            let alias = scratch.as_mut_ptr().cast::<c_void>();
            alias.cast::<ANSI_STRING>().write_unaligned(first);
            assert_eq!(PfxInsertPrefix(table, alias.cast(), alias), 0);
            assert_eq!(storage, header);
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(PfxInsertPrefix(table, key, entry(i)), 1);
            }
            // The left chain reaches a through d, c, b. Reusing b for
            // a new child of a would create a cycle during the splay.
            let before = records;
            for candidate in [entry(1), entry(1).byte_add(1)] {
                assert_eq!(PfxInsertPrefix(table, &string(br"\0"), candidate), 0);
                assert_eq!(records, before);
            }
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(PfxFindPrefix(table, key), entry(i));
                PfxRemovePrefix(table, entry(i));
            }
        }
    }

    #[test]
    fn malformed_rotation_links_cannot_change_the_tree() {
        let mut header = [0usize; 2];
        let table = header.as_mut_ptr().cast();
        let mut records = [[0usize; 6]; 3];
        let keys = [string(br"\a"), string(br"\c"), string(br"\b")];
        unsafe {
            let base = records.as_mut_ptr();
            let entry = |n| base.add(n).cast::<c_void>();
            PfxInitialize(table);
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(PfxInsertPrefix(table, key, entry(i)), 1);
            }
            // The root is b with one child on each side. Reusing the
            // active root for another depth would create a circular list.
            assert_eq!(PfxInsertPrefix(table, &string(br"\b\sub"), entry(2)), 0);
            let left = entry(0).cast::<Entry>();
            (*left).right = usize::MAX as Link;
            assert!(PfxFindPrefix(table, &keys[0]).is_null());
            PfxRemovePrefix(table, entry(2));
            assert_eq!({ (*table.cast::<Header>()).next }, entry(2).cast());
            (*left).right = null_mut();
            for i in [2, 0, 1] {
                assert_eq!(PfxFindPrefix(table, &keys[i]), entry(i));
                PfxRemovePrefix(table, entry(i));
            }
            assert!(PfxFindPrefix(table, &keys[0]).is_null());
        }
    }

    #[test]
    fn malformed_keys_and_entries_from_another_table_are_rejected() {
        let mut headers = [[0usize; 2]; 2];
        let mut entries = [[0usize; 6]; 2];
        let key = string(br"\dir");
        unsafe {
            let first = headers[0].as_mut_ptr().cast();
            let other = headers[1].as_mut_ptr().cast();
            let a = entries[0].as_mut_ptr().cast();
            let b = entries[1].as_mut_ptr().cast();
            PfxInitialize(first);
            PfxInitialize(other);
            let mut malformed = string(b"");
            assert_eq!(PfxInsertPrefix(first, &malformed, a), 0);
            malformed.len = 1;
            assert_eq!(PfxInsertPrefix(first, &malformed, a), 0);
            malformed.max = 1;
            malformed.buf = usize::MAX as *mut u8;
            assert!(PfxFindPrefix(first, &malformed).is_null());
            assert_eq!(PfxInsertPrefix(first, &malformed, a), 0);
            assert_eq!(PfxInsertPrefix(first, &key, a), 1);
            assert_eq!(PfxInsertPrefix(other, &key, b), 1);
            PfxRemovePrefix(first, b);
            assert_eq!(PfxFindPrefix(first, &key), a);
            assert_eq!(PfxFindPrefix(other, &key), b);
            PfxRemovePrefix(first, a);
            PfxRemovePrefix(first, a);
            assert!(PfxFindPrefix(first, &key).is_null());
            (*b.cast::<Header>()).next = b.cast();
            assert!(PfxFindPrefix(other, &string(br"\missing")).is_null());
            assert!(PfxFindPrefix(std::ptr::null_mut(), &key).is_null());
        }
    }
}
