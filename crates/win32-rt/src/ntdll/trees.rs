//! Guest-owned intrusive trees. No host bookkeeping or locks survive a call.
//!
//! Adapted from Wine 12.0-rc2, dlls/ntdll/rtl.c and dlls/ntdll/tests/rtl.c.
//! Copyright 1996-1998 Marcus Meissner
//! Copyright 1999 Alex Korobka
//! Copyright 2003 Thomas Mertes
//! Copyright 2025 Zhiyi Zhang for CodeWeavers
//! SPDX-License-Identifier: LGPL-2.1-or-later
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

// These Win64 structures have no implicit padding. Packing allows direct
// field accesses even when a guest embeds the tree at an odd address.
type Node = *mut SplayLinks;
#[repr(C, packed)]
pub struct SplayLinks {
    parent: Node,
    left: Node,
    right: Node,
}
const _: () = assert!(size_of::<SplayLinks>() == 24);

unsafe fn child(n: Node, right: bool) -> Node {
    if right {
        (*n).right
    } else {
        (*n).left
    }
}

unsafe fn attach(parent: Node, right: bool, node: Node) {
    if right {
        (*parent).right = node;
    } else {
        (*parent).left = node;
    }
    if !node.is_null() {
        (*node).parent = parent;
    }
}

unsafe fn replace(old: Node, new: Node) {
    let p = (*old).parent;
    if p != old {
        attach(p, (*p).right == old, new);
    } else if !new.is_null() {
        (*new).parent = new;
    }
}

unsafe fn extreme(mut node: Node, right: bool) -> Node {
    while !node.is_null() {
        let next = child(node, right);
        if next.is_null() {
            break;
        }
        node = next;
    }
    node
}

unsafe fn neighbor(mut node: Node, successor: bool, climb: bool) -> Node {
    if node.is_null() {
        return null_mut();
    }
    let branch = child(node, successor);
    if !branch.is_null() || !climb {
        return extreme(branch, !successor);
    }
    while (*node).parent != node {
        let p = (*node).parent;
        if child(p, !successor) == node {
            return p;
        }
        node = p;
    }
    null_mut()
}

pub unsafe extern "win64" fn RtlSubtreePredecessor(node: Node) -> Node {
    neighbor(node, false, false)
}
pub unsafe extern "win64" fn RtlSubtreeSuccessor(node: Node) -> Node {
    neighbor(node, true, false)
}
pub unsafe extern "win64" fn RtlRealPredecessor(node: Node) -> Node {
    neighbor(node, false, true)
}
pub unsafe extern "win64" fn RtlRealSuccessor(node: Node) -> Node {
    neighbor(node, true, true)
}

unsafe fn promote(node: Node) {
    let parent = (*node).parent;
    let right = (*parent).right == node;
    let inner = child(node, !right);
    replace(parent, node);
    attach(parent, right, inner);
    attach(node, !right, parent);
}

pub unsafe extern "win64" fn RtlSplay(node: Node) -> Node {
    while !node.is_null() && (*node).parent != node {
        let parent = (*node).parent;
        let grand = (*parent).parent;
        if grand != parent {
            // Rotate the parent first for an outer grandchild (zig-zig).
            // An inner grandchild is promoted twice (zig-zag).
            let outer = ((*grand).right == parent) == ((*parent).right == node);
            promote(if outer { parent } else { node });
        }
        promote(node);
    }
    node
}

// Return both the replacement and the parent to splay after removal.
unsafe fn detach(node: Node) -> (Node, Node) {
    let SplayLinks {
        parent,
        left,
        right,
    } = *node;
    if left.is_null() || right.is_null() {
        let replacement = if left.is_null() { right } else { left };
        replace(node, replacement);
        return (
            replacement,
            if parent == node { replacement } else { parent },
        );
    }
    let pred = extreme(left, true);
    let old_parent = (*pred).parent;
    if old_parent != node {
        attach(old_parent, true, (*pred).left);
        attach(pred, false, left);
    }
    replace(node, pred);
    attach(pred, true, right);
    (pred, if old_parent == node { pred } else { old_parent })
}

pub unsafe extern "win64" fn RtlDeleteNoSplay(node: Node, root: *mut Node) {
    if !node.is_null() && !root.is_null() {
        let was_root = (*node).parent == node;
        let (replacement, _) = detach(node);
        if was_root {
            root.write_unaligned(replacement);
        }
    }
}

pub unsafe extern "win64" fn RtlDelete(node: Node) -> Node {
    if node.is_null() {
        return null_mut();
    }
    let (_, parent) = detach(node);
    RtlSplay(parent)
}

#[repr(C, packed)]
struct ListEntry {
    next: *mut ListEntry,
    prev: *mut ListEntry,
}

#[repr(C, packed)]
pub struct GenericTable {
    root: Node,
    order: ListEntry,
    ordered: *mut ListEntry,
    which: u32,
    count: u32,
    compare: usize,
    allocate: usize,
    free: usize,
    context: *mut c_void,
}

const _: () = assert!(size_of::<ListEntry>() == 16);
const _: () = assert!(size_of::<GenericTable>() == 72);

// The caller's allocation begins with RTL_SPLAY_LINKS, then LIST_ENTRY,
// then the user bytes. FreeRoutine receives the original allocation base.
const HEADER_SIZE: u32 = (size_of::<SplayLinks>() + size_of::<ListEntry>()) as u32;
unsafe fn list_entry(node: Node) -> *mut ListEntry {
    node.add(1).cast()
}
unsafe fn data(node: Node) -> *mut c_void {
    list_entry(node).add(1).cast()
}

pub unsafe extern "win64" fn RtlInitializeGenericTable(
    table: *mut GenericTable,
    compare: usize,
    allocate: usize,
    free: usize,
    context: *mut c_void,
) {
    if !table.is_null() {
        let head = addr_of_mut!((*table).order);
        table.write_unaligned(GenericTable {
            root: null_mut(),
            order: ListEntry {
                next: head,
                prev: head,
            },
            ordered: head,
            which: 0,
            count: 0,
            compare,
            allocate,
            free,
            context,
        });
    }
}

pub unsafe extern "win64" fn RtlNumberGenericTableElements(table: *const GenericTable) -> u32 {
    if table.is_null() {
        0
    } else {
        (*table).count
    }
}

pub unsafe extern "win64" fn RtlIsGenericTableEmpty(table: *const GenericTable) -> u8 {
    (table.is_null() || (*table).root.is_null()) as u8
}

enum Search {
    Found(Node),
    Vacant { parent: Node, right: bool },
    Invalid,
}

unsafe fn search(table: *mut GenericTable, key: *const c_void) -> Search {
    if table.is_null() || key.is_null() || (*table).compare == 0 {
        return Search::Invalid;
    }
    let mut node = (*table).root;
    let mut parent = null_mut();
    let mut right = false;
    while !node.is_null() {
        let order = crate::call_guest8(
            (*table).compare,
            table as u64,
            data(node) as u64,
            key as u64,
            0,
            0,
            0,
            0,
            0,
        );
        right = match order as u32 {
            0 => true,  // GenericLessThan
            1 => false, // GenericGreaterThan
            2 => return Search::Found(node),
            _ => return Search::Invalid,
        };
        parent = node;
        node = child(node, right);
    }
    Search::Vacant { parent, right }
}

pub unsafe extern "win64" fn RtlInsertElementGenericTable(
    table: *mut GenericTable,
    value: *const c_void,
    size: u32,
    new_element: *mut u8,
) -> *mut c_void {
    if !new_element.is_null() {
        new_element.write(0);
    }
    let Some(bytes) = size.checked_add(HEADER_SIZE) else {
        return null_mut();
    };
    let (parent, right) = match search(table, value) {
        Search::Found(node) => return data(node),
        Search::Vacant { parent, right } => (parent, right),
        Search::Invalid => return null_mut(),
    };
    if (*table).allocate == 0 || (*table).count == u32::MAX {
        return null_mut();
    }
    let node = crate::call_guest8(
        (*table).allocate,
        table as u64,
        bytes as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as Node;
    if node.is_null() {
        return null_mut();
    }
    node.write_unaligned(SplayLinks {
        parent: node,
        left: null_mut(),
        right: null_mut(),
    });
    let entry = list_entry(node);
    let head = addr_of_mut!((*table).order);
    let tail = (*head).prev;
    entry.write_unaligned(ListEntry {
        next: head,
        prev: tail,
    });
    (*tail).next = entry;
    (*head).prev = entry;
    std::ptr::copy(value.cast::<u8>(), data(node).cast(), size as usize);
    if !parent.is_null() {
        attach(parent, right, node);
    }
    (*table).root = RtlSplay(node);
    (*table).count += 1;
    if !new_element.is_null() {
        new_element.write(1);
    }
    data(node)
}

pub unsafe extern "win64" fn RtlLookupElementGenericTable(
    table: *mut GenericTable,
    key: *const c_void,
) -> *mut c_void {
    let Search::Found(node) = search(table, key) else {
        return null_mut();
    };
    (*table).root = RtlSplay(node);
    data(node)
}

pub unsafe extern "win64" fn RtlDeleteElementGenericTable(
    table: *mut GenericTable,
    key: *const c_void,
) -> u8 {
    let Search::Found(node) = search(table, key) else {
        return 0;
    };
    if (*table).free == 0 || (*table).count == 0 {
        return 0;
    }
    (*table).root = RtlDelete(node);
    let entry = list_entry(node);
    (*(*entry).prev).next = (*entry).next;
    (*(*entry).next).prev = (*entry).prev;
    (*table).count -= 1;
    (*table).ordered = addr_of_mut!((*table).order);
    (*table).which = 0;
    crate::call_guest8((*table).free, table as u64, node as u64, 0, 0, 0, 0, 0, 0);
    1
}

pub unsafe extern "win64" fn RtlEnumerateGenericTableWithoutSplaying(
    table: *const GenericTable,
    restart_key: *mut Node,
) -> *mut c_void {
    if RtlIsGenericTableEmpty(table) != 0 || restart_key.is_null() {
        return null_mut();
    }
    let prev = restart_key.read_unaligned();
    let node = if prev.is_null() {
        extreme((*table).root, false)
    } else {
        RtlRealSuccessor(prev)
    };
    if node.is_null() {
        return null_mut();
    }
    restart_key.write_unaligned(node);
    data(node)
}

pub unsafe extern "win64" fn RtlEnumerateGenericTable(
    table: *mut GenericTable,
    restart: u8,
) -> *mut c_void {
    if RtlIsGenericTableEmpty(table) != 0 {
        return null_mut();
    }
    let root = (*table).root;
    let node = if restart != 0 {
        extreme(root, false)
    } else {
        RtlRealSuccessor(root)
    };
    if node.is_null() {
        return null_mut();
    }
    (*table).root = RtlSplay(node);
    data(node)
}

pub unsafe extern "win64" fn RtlGetElementGenericTable(
    table: *mut GenericTable,
    index: u32,
) -> *mut c_void {
    if index >= RtlNumberGenericTableElements(table) {
        return null_mut();
    }
    // The ordered cursor is one-based. Start from the nearest endpoint
    // of the insertion list or the cached cursor.
    let last = (*table).count - 1;
    let (mut entry, mut i) = if index <= last / 2 {
        ((*table).order.next, 0)
    } else {
        ((*table).order.prev, last)
    };
    if let Some(cached) = (*table).which.checked_sub(1) {
        if index.abs_diff(cached) < index.abs_diff(i) {
            entry = (*table).ordered;
            i = cached;
        }
    }
    while i < index {
        entry = (*entry).next;
        i += 1;
    }
    while i > index {
        entry = (*entry).prev;
        i -= 1;
    }
    (*table).which = index + 1;
    (*table).ordered = entry;
    entry.add(1).cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Dispatch through the same callback bridge as a guest. Allocations have
    // one byte of padding so both metadata and user bytes are deliberately odd.
    unsafe fn table_dispatch(
        addr: u64,
        _: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        match addr {
            1 => match (a as *const u32)
                .read_unaligned()
                .cmp(&(b as *const u32).read_unaligned())
            {
                std::cmp::Ordering::Less => 0,
                std::cmp::Ordering::Greater => 1,
                std::cmp::Ordering::Equal => 2,
            },
            2 => {
                assert_eq!(a, 44);
                let p = Box::into_raw(Box::new([0u8; 45])).cast::<u8>();
                p.add(1) as u64
            }
            3 => {
                drop(Box::from_raw((a as *mut u8).sub(1).cast::<[u8; 45]>()));
                0
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn table_retains_insertion_order_while_splaying_in_sort_order() {
        let _dispatch = crate::tests::install_test_guest_dispatcher(Some(table_dispatch));
        unsafe {
            let mut storage = [0u8; 74];
            let table = storage.as_mut_ptr().add(1).cast::<GenericTable>();
            RtlInitializeGenericTable(table, 1, 2, 3, null_mut());
            assert_eq!(RtlIsGenericTableEmpty(table), 1);
            let input = [5u32, 1, 3, 4, 8, 2, 7, 6];
            let mut flag = 0;
            for &key in &input {
                let p =
                    RtlInsertElementGenericTable(table, (&key as *const u32).cast(), 4, &mut flag);
                assert_eq!(p.cast::<u32>().read_unaligned(), key);
                assert_eq!(flag, 1);
                assert_eq!(
                    RtlInsertElementGenericTable(table, (&key as *const u32).cast(), 4, &mut flag),
                    p
                );
                assert_eq!(flag, 0);
            }
            assert_eq!(RtlNumberGenericTableElements(table), 8);
            let root = (*table).root;
            let mut restart = null_mut();
            for expected in 1..=8 {
                let p = RtlEnumerateGenericTableWithoutSplaying(table, &mut restart);
                assert_eq!(p.cast::<u32>().read_unaligned(), expected);
            }
            assert!(RtlEnumerateGenericTableWithoutSplaying(table, &mut restart).is_null());
            let after = (*table).root;
            assert_eq!(after, root);
            for expected in 1..=8 {
                let p = RtlEnumerateGenericTable(table, (expected == 1) as u8);
                assert_eq!(p.cast::<u32>().read_unaligned(), expected);
            }
            assert!(RtlEnumerateGenericTable(table, 0).is_null());
            for i in [0, 7, 1, 2, 4, 3, 5, 6] {
                let p = RtlGetElementGenericTable(table, i);
                assert_eq!(p.cast::<u32>().read_unaligned(), input[i as usize]);
            }
            assert!(RtlGetElementGenericTable(table, 8).is_null());
            for key in input {
                let ptr = (&key as *const u32).cast();
                assert_eq!(
                    RtlLookupElementGenericTable(table, ptr)
                        .cast::<u32>()
                        .read_unaligned(),
                    key
                );
                assert_eq!(RtlDeleteElementGenericTable(table, ptr), 1);
                assert_eq!(RtlDeleteElementGenericTable(table, ptr), 0);
            }
            assert_eq!(RtlIsGenericTableEmpty(table), 1);
            assert_eq!(RtlNumberGenericTableElements(table), 0);
            assert_eq!((storage[0], storage[73]), (0, 0));
        }
    }

    #[test]
    fn delete_no_splay_keeps_parent_links_and_root_contract() {
        unsafe {
            let mut nodes: [SplayLinks; 5] = std::array::from_fn(|_| SplayLinks {
                parent: null_mut(),
                left: null_mut(),
                right: null_mut(),
            });
            let p = nodes.as_mut_ptr();
            let mut root = p.add(3);
            (*root).parent = root;
            attach(root, false, p.add(1));
            attach(root, true, p.add(4));
            attach(p.add(1), false, p);
            attach(p.add(1), true, p.add(2));
            assert_eq!(RtlSubtreePredecessor(root), p.add(2));
            assert_eq!(RtlSubtreeSuccessor(root), p.add(4));
            assert_eq!(RtlRealSuccessor(p.add(2)), root);
            assert_eq!(RtlRealPredecessor(p.add(4)), root);
            RtlDeleteNoSplay(root, &mut root);
            assert_eq!(root, p.add(2));
            assert_eq!(RtlRealSuccessor(p.add(1)), root);
            assert_eq!(RtlRealPredecessor(p.add(4)), root);
            let top = RtlSplay(p);
            assert_eq!(top, p);
            assert!(RtlRealPredecessor(top).is_null());
            assert_eq!(RtlRealSuccessor(top), p.add(1));
        }
    }
}
