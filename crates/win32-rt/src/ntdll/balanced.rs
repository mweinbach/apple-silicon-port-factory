//! Guest-owned balanced trees. The caller serializes access to each tree.
//!
//! Red-black operations adapted from Wine 12.0-rc2, dlls/ntdll/rtl.c,
//! dlls/ntdll/tests/rtl.c and include/ntdef.h. AVL layout from
//! include/ddk/ntddk.h. Wine's AVL entry points are stubs. The AVL
//! algorithms here operate directly on the Windows DDK structures.
//! Copyright 1996-1998 Marcus Meissner
//! Copyright 1999 Alex Korobka
//! Copyright 2003 Thomas Mertes
//! Copyright 2008 Francois Gouget for CodeWeavers
//! Copyright 2015 Austin English
//! Copyright 2025 Zhiyi Zhang for CodeWeavers
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::inaccessible;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

// Check caller-supplied guest structures before using their unaligned
// fields. As with the Windows intrusive tree APIs, linked nodes must remain
// live and the caller must serialize mutations during each operation.
fn accessible<T>(ptr: *const T, write: bool) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), write).is_none()
}

fn disjoint(a: usize, bytes: usize, b: usize, other: usize) -> bool {
    if a < b {
        b - a >= bytes
    } else {
        a - b >= other
    }
}

// An intrusive tree is caller-owned. Validate the path before mutating
// any link, including the sibling links that a rotation could rewrite.
// Only a constant number of off-path levels can participate. This keeps
// inserts and deletes logarithmic without traversing unrelated subtrees.
trait Links: Sized {
    const HEIGHT_LIMIT: usize;
    const DELETE_DEPTH: usize;
    unsafe fn links(node: *mut Self) -> Option<(*mut Self, [*mut Self; 2])>;
}

struct Mutation {
    header: usize,
    header_size: usize,
    candidate: Option<(usize, usize)>,
    writable_pages: [usize; 8],
}

impl Mutation {
    // Nodes frequently share a guest page. Reuse a full-page permission
    // check only inside this callback-free walk, never across guest calls.
    fn writable<N>(&mut self, node: *mut N) -> bool {
        let addr = node as usize;
        let page = addr & !0xfff;
        if page == 0 || addr - page + size_of::<N>() > 0x1000 {
            return accessible(node, true);
        }
        let slot = &mut self.writable_pages[(page >> 12) & 7];
        if *slot == page {
            return true;
        }
        if inaccessible(page, 0x1000, true).is_some() {
            return accessible(node, true);
        }
        *slot = page;
        true
    }

    unsafe fn read<N: Links>(&mut self, node: *mut N) -> Option<(*mut N, [*mut N; 2])> {
        let addr = node as usize;
        let size = size_of::<N>();
        if !disjoint(addr, size, self.header, self.header_size)
            || self
                .candidate
                .is_some_and(|(p, len)| !disjoint(addr, size, p, len))
            || !self.writable(node)
        {
            return None;
        }
        let (parent, children) = N::links(node)?;
        if !disjoint(addr, size, parent as usize, size)
            || children.contains(&node)
            || (!children[0].is_null()
                && !children[1].is_null()
                && !disjoint(children[0] as usize, size, children[1] as usize, size))
        {
            return None;
        }
        Some((parent, children))
    }

    unsafe fn branch<N: Links>(&mut self, node: *mut N, parent: *mut N, depth: usize) -> bool {
        if node.is_null() {
            return true;
        }
        let Some((up, children)) = self.read(node) else {
            return false;
        };
        up == parent
            && (depth == 0
                || children
                    .into_iter()
                    .all(|n| self.branch(n, node, depth - 1)))
    }

    unsafe fn valid_path<T, N: Links>(
        table: *mut T,
        head: *mut N,
        root: *mut N,
        mut node: *mut N,
        inserting: bool,
        candidate: Option<(usize, usize)>,
    ) -> bool {
        let mut path = Self {
            header: table as usize,
            header_size: size_of::<T>(),
            candidate,
            writable_pages: [0; 8],
        };
        if node == head {
            return inserting && root.is_null();
        }
        let mut last = null_mut::<N>();
        for _ in 0..N::HEIGHT_LIMIT {
            let Some((parent, children)) = path.read(node) else {
                return false;
            };
            if !last.is_null() && !children.contains(&last) {
                return false;
            }
            let depth = if inserting || last.is_null() {
                0
            } else {
                N::DELETE_DEPTH
            };
            for child in children {
                if child != last && !path.branch(child, node, depth) {
                    return false;
                }
            }
            if parent == head {
                return node == root;
            }
            last = node;
            node = parent;
        }
        false
    }
}

// RTL_RB_TREE and RTL_BALANCED_NODE. Packing permits unaligned guest
// accesses. ParentValue reserves bits 0 and 1 even on Win64, so a node
// must still have those two address bits clear to be usable as a parent.
type Rb = *mut RbNode;
const TAG_MASK: usize = 3;

#[repr(C, packed)]
struct RbTree {
    root: Rb,
    min: Rb,
}

#[repr(C, packed)]
struct RbNode {
    left: Rb,
    right: Rb,
    parent_value: usize,
}

const _: () = assert!(size_of::<RbTree>() == 16 && size_of::<RbNode>() == 24);

impl Links for RbNode {
    const HEIGHT_LIMIT: usize = usize::BITS as usize * 2;
    // A red sibling may rotate first, followed by a double rotation.
    const DELETE_DEPTH: usize = 3;

    unsafe fn links(node: Rb) -> Option<(Rb, [Rb; 2])> {
        if node as usize & TAG_MASK != 0 {
            return None;
        }
        Some((rb_parent(node), [(*node).left, (*node).right]))
    }
}

unsafe fn rb_parent(node: Rb) -> Rb {
    ((*node).parent_value & !TAG_MASK) as Rb
}

unsafe fn rb_set_parent(node: Rb, parent: Rb) {
    if !node.is_null() {
        (*node).parent_value = parent as usize | ((*node).parent_value & TAG_MASK);
    }
}

unsafe fn rb_red(node: Rb) -> bool {
    !node.is_null() && (*node).parent_value & 1 != 0
}

unsafe fn rb_set_red(node: Rb, red: bool) {
    if !node.is_null() {
        (*node).parent_value = ((*node).parent_value & !1) | red as usize;
    }
}

unsafe fn rb_child(node: Rb, right: bool) -> Rb {
    if right {
        (*node).right
    } else {
        (*node).left
    }
}

unsafe fn rb_attach(parent: Rb, right: bool, node: Rb) {
    if right {
        (*parent).right = node;
    } else {
        (*parent).left = node;
    }
    rb_set_parent(node, parent);
}

unsafe fn rb_replace(tree: *mut RbTree, old: Rb, node: Rb) {
    let parent = rb_parent(old);
    if parent.is_null() {
        (*tree).root = node;
        rb_set_parent(node, null_mut());
    } else {
        rb_attach(parent, (*parent).right == old, node);
    }
}

// Promote the selected child. The child's inner subtree changes sides.
unsafe fn rb_promote(tree: *mut RbTree, top: Rb, right: bool) -> Rb {
    let pivot = rb_child(top, right);
    rb_replace(tree, top, pivot);
    rb_attach(top, right, rb_child(pivot, !right));
    rb_attach(pivot, !right, top);
    pivot
}

pub unsafe extern "win64" fn RtlRbInsertNodeEx(
    tree: *mut c_void,
    parent: *mut c_void,
    right: u8,
    node: *mut c_void,
) {
    let tree = tree.cast::<RbTree>();
    let mut parent = parent.cast::<RbNode>();
    let mut node = node.cast::<RbNode>();
    if (node as usize | parent as usize) & TAG_MASK != 0
        || !accessible(tree, true)
        || !accessible(node, true)
        || (!parent.is_null() && !accessible(parent, true))
    {
        return;
    }
    if !disjoint(
        tree as usize,
        size_of::<RbTree>(),
        node as usize,
        size_of::<RbNode>(),
    ) || (!parent.is_null()
        && !Mutation::valid_path(
            tree,
            null_mut(),
            (*tree).root,
            parent,
            true,
            Some((node as usize, size_of::<RbNode>())),
        ))
    {
        return;
    }
    node.write_unaligned(RbNode {
        left: null_mut(),
        right: null_mut(),
        parent_value: parent as usize,
    });
    if parent.is_null() {
        tree.write_unaligned(RbTree {
            root: node,
            min: node,
        });
        return;
    }

    // Wine initializes the candidate even if the requested slot is invalid.
    if right > 1 || !rb_child(parent, right != 0).is_null() {
        return;
    }
    rb_set_red(node, true);
    rb_attach(parent, right != 0, node);
    if right == 0 && (*tree).min == parent {
        (*tree).min = node;
    }

    while rb_red(parent) {
        let grand = rb_parent(parent);
        if grand.is_null() {
            break;
        }
        let side = (*grand).right == parent;
        let uncle = rb_child(grand, !side);
        if rb_red(uncle) {
            rb_set_red(parent, false);
            rb_set_red(uncle, false);
            rb_set_red(grand, true);
            node = grand;
            parent = rb_parent(node);
            continue;
        }
        if node == rb_child(parent, !side) {
            parent = rb_promote(tree, parent, !side);
        }
        rb_set_red(parent, false);
        rb_set_red(grand, true);
        rb_promote(tree, grand, side);
        break;
    }
    rb_set_red((*tree).root, false);
}

unsafe fn rb_fix_delete(tree: *mut RbTree, mut parent: Rb, mut child: Rb) {
    // The path through child lost one black node. Transfer a black level
    // from the sibling if possible, otherwise propagate the loss upward.
    while !parent.is_null() && !rb_red(child) {
        let side = child == (*parent).right;
        let mut sibling = rb_child(parent, !side);
        if rb_red(sibling) {
            rb_set_red(sibling, false);
            rb_set_red(parent, true);
            rb_promote(tree, parent, !side);
            sibling = rb_child(parent, !side);
        }
        if sibling.is_null() {
            break;
        }
        if !rb_red((*sibling).left) && !rb_red((*sibling).right) {
            rb_set_red(sibling, true);
            child = parent;
            parent = rb_parent(child);
            continue;
        }
        if !rb_red(rb_child(sibling, !side)) {
            rb_set_red(rb_child(sibling, side), false);
            rb_set_red(sibling, true);
            sibling = rb_promote(tree, sibling, side);
        }
        rb_set_red(sibling, rb_red(parent));
        rb_set_red(parent, false);
        rb_set_red(rb_child(sibling, !side), false);
        rb_promote(tree, parent, !side);
        return;
    }
    rb_set_red(child, false);
}

pub unsafe extern "win64" fn RtlRbRemoveNode(tree: *mut c_void, node: *mut c_void) {
    let tree = tree.cast::<RbTree>();
    let node = node.cast::<RbNode>();
    if node as usize & TAG_MASK != 0
        || !accessible(tree, true)
        || !accessible(node, true)
        || (*tree).root.is_null()
    {
        return;
    }
    // With two children, detach the successor and transplant its links.
    // Caller payloads stay at their original addresses.
    let mut bottom = node;
    let mut next_min = rb_parent(node);
    if !(*node).right.is_null() && (!(*node).left.is_null() || (*tree).min == node) {
        let mut child = (*node).right;
        for _ in 0..RbNode::HEIGHT_LIMIT {
            if !accessible(child, true) || rb_parent(child) != bottom {
                return;
            }
            bottom = child;
            child = (*bottom).left;
            if child.is_null() {
                break;
            }
        }
        if !child.is_null() {
            return;
        }
        next_min = bottom;
    }
    if !Mutation::valid_path(tree, null_mut(), (*tree).root, bottom, false, None) {
        return;
    }
    if (*tree).min == node {
        (*tree).min = next_min;
    }
    let splice = if (*node).left.is_null() { node } else { bottom };
    let child = rb_child(splice, (*splice).left.is_null());
    let mut parent = rb_parent(splice);
    let was_black = !rb_red(splice);
    rb_replace(tree, splice, child);
    if splice != node {
        splice.write_unaligned(node.read_unaligned());
        rb_replace(tree, node, splice);
        rb_set_parent((*splice).left, splice);
        rb_set_parent((*splice).right, splice);
        if parent == node {
            parent = splice;
        }
    }
    if was_black {
        rb_fix_delete(tree, parent, child);
    }
    rb_set_red((*tree).root, false);
}

// RTL_BALANCED_LINKS and RTL_AVL_TABLE. Explicit Win64 padding keeps all
// guest accesses unaligned. BalancedRoot is a self-parented sentinel whose
// right link points to the first real node. Each allocation contains one
// links header followed immediately by the caller's bytes.
type Avl = *mut AvlLinks;

#[repr(C, packed)]
#[derive(Default)]
struct AvlLinks {
    parent: Avl,
    left: Avl,
    right: Avl,
    balance: i8,
    reserved: [u8; 7],
}

#[repr(C, packed)]
#[derive(Default)]
struct AvlTable {
    root: AvlLinks,
    ordered: Avl,
    which: u32,
    count: u32,
    depth: u32,
    pad_depth: u32,
    restart: Avl,
    deletes: u32,
    pad_deletes: u32,
    compare: usize,
    allocate: usize,
    free: usize,
    context: *mut c_void,
}

const _: () = {
    assert!(size_of::<AvlLinks>() == 32);
    assert!(offset_of!(AvlLinks, balance) == 24);
    assert!(size_of::<AvlTable>() == 104);
    assert!(offset_of!(AvlTable, count) == 44);
    assert!(offset_of!(AvlTable, restart) == 56);
    assert!(offset_of!(AvlTable, compare) == 72);
    assert!(offset_of!(AvlTable, context) == 96);
};

impl Links for AvlLinks {
    // A u32 element count cannot require more than 64 AVL levels.
    const HEIGHT_LIMIT: usize = 64;
    const DELETE_DEPTH: usize = 2;

    unsafe fn links(node: Avl) -> Option<(Avl, [Avl; 2])> {
        let children = [(*node).left, (*node).right];
        match (*node).balance {
            -1 if !children[0].is_null() => {}
            0 if children[0].is_null() == children[1].is_null() => {}
            1 if !children[1].is_null() => {}
            _ => return None,
        }
        Some(((*node).parent, children))
    }
}

unsafe fn avl_data(node: Avl) -> *mut c_void {
    node.add(1).cast()
}

unsafe fn avl_child(node: Avl, right: bool) -> Avl {
    if right {
        (*node).right
    } else {
        (*node).left
    }
}

unsafe fn avl_attach(parent: Avl, right: bool, node: Avl) {
    if right {
        (*parent).right = node;
    } else {
        (*parent).left = node;
    }
    if !node.is_null() {
        (*node).parent = parent;
    }
}

unsafe fn avl_extreme(mut parent: Avl, mut node: Avl, right: bool) -> Option<Avl> {
    for _ in 0..AvlLinks::HEIGHT_LIMIT {
        if node == parent || !accessible(node, false) || (*node).parent != parent {
            return None;
        }
        let next = avl_child(node, right);
        if next.is_null() {
            return Some(node);
        }
        parent = node;
        node = next;
    }
    None
}

// Some(null) is a valid end of the enumeration. None denotes a stale,
// cyclic, or foreign restart key. Verify ownership up to this sentinel.
unsafe fn avl_neighbor(head: Avl, node: Avl, successor: bool) -> Option<Avl> {
    let mut candidate = null_mut();
    let mut child = node;
    for _ in 0..AvlLinks::HEIGHT_LIMIT {
        let parent = (*child).parent;
        if parent == head {
            if (*head).right != child {
                return None;
            }
            let branch = avl_child(node, successor);
            return if branch.is_null() {
                Some(candidate)
            } else {
                avl_extreme(node, branch, !successor)
            };
        }
        if !accessible(parent, false) || parent == child {
            return None;
        }
        if avl_child(parent, !successor) == child {
            if candidate.is_null() {
                candidate = parent;
            }
        } else if avl_child(parent, successor) != child {
            return None;
        }
        child = parent;
    }
    None
}

unsafe fn avl_promote(top: Avl, right: bool) {
    let parent = (*top).parent;
    let pivot = avl_child(top, right);
    avl_attach(parent, (*parent).right == top, pivot);
    avl_attach(top, right, avl_child(pivot, !right));
    avl_attach(pivot, !right, top);

    // Balance is height(right) - height(left). Only these two balances
    // change in a rotation, including either half of a double rotation.
    if right {
        (*top).balance -= 1 + (*pivot).balance.max(0);
        (*pivot).balance += (*top).balance.min(0) - 1;
    } else {
        (*top).balance += 1 - (*pivot).balance.min(0);
        (*pivot).balance += 1 + (*top).balance.max(0);
    }
}

// Propagate a one-level height change up to the first unchanged ancestor.
unsafe fn avl_adjust(table: *mut AvlTable, mut at: Avl, mut right: bool, grew: bool) {
    while at != table.cast() {
        let parent = (*at).parent;
        let delta = if right == grew { 1 } else { -1 };
        right = (*parent).right == at;
        (*at).balance += delta;
        let balance = (*at).balance;
        if balance == -2 || balance == 2 {
            let heavy_right = balance > 0;
            let child = avl_child(at, heavy_right);
            let child_balance = (*child).balance;
            if child_balance == -delta {
                avl_promote(child, !heavy_right);
            }
            avl_promote(at, heavy_right);
            if grew || child_balance == 0 {
                return;
            }
        } else if (balance == 0) == grew {
            return;
        }
        at = parent;
    }

    if grew {
        (*table).depth += 1;
    } else {
        (*table).depth -= 1;
    }
}

pub unsafe extern "win64" fn RtlInitializeGenericTableAvl(
    table: *mut c_void,
    compare: usize,
    allocate: usize,
    free: usize,
    context: *mut c_void,
) {
    if accessible(table.cast::<AvlTable>(), true) {
        table.cast::<AvlTable>().write_unaligned(AvlTable {
            root: AvlLinks {
                parent: table.cast(),
                ..AvlLinks::default()
            },
            compare,
            allocate,
            free,
            context,
            ..AvlTable::default()
        });
    }
}

pub unsafe extern "win64" fn RtlNumberGenericTableElementsAvl(table: *const c_void) -> u32 {
    if accessible(table.cast::<AvlTable>(), false) {
        (*table.cast::<AvlTable>()).count
    } else {
        0
    }
}

enum AvlSearch {
    Found(Avl),
    Vacant { parent: Avl, right: bool },
    Invalid,
}

fn valid_callback(target: usize) -> bool {
    target >= 0x10000
        && !crate::is_unregistered_host_text(target)
        && inaccessible(target, 1, false).is_none()
}

unsafe fn avl_version(table: *const AvlTable) -> (u32, u32, u32, Avl) {
    (
        (*table).count,
        (*table).deletes,
        (*table).depth,
        (*table).root.right,
    )
}

unsafe fn avl_search(table: *mut AvlTable, key: *const c_void, write: bool) -> AvlSearch {
    if key.is_null()
        || inaccessible(key as usize, 1, false).is_some()
        || !accessible(table, write)
        || (*table).root.parent != table.cast()
        || (*table).depth as usize > AvlLinks::HEIGHT_LIMIT
        || ((*table).depth == 0) != (*table).root.right.is_null()
        || ((*table).count == 0) != (*table).root.right.is_null()
        || !valid_callback((*table).compare)
    {
        return AvlSearch::Invalid;
    }
    let version = avl_version(table);
    let compare = (*table).compare;
    let mut parent = table.cast::<AvlLinks>();
    let mut right = true;
    let mut node = (*parent).right;
    let mut remaining = (*table).depth;
    while !node.is_null() {
        if remaining == 0
            || node == parent
            || !disjoint(
                node as usize,
                size_of::<AvlLinks>(),
                table as usize,
                size_of::<AvlTable>(),
            )
            || !accessible(node, write)
            || (*node).parent != parent
        {
            return AvlSearch::Invalid;
        }
        remaining -= 1;
        let result = crate::call_guest8(
            compare,
            table as u64,
            key as u64,
            avl_data(node) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        // Do not dereference a stale node if a guest callback reentered
        // and changed this table while the search was suspended.
        if !accessible(table, write)
            || avl_version(table) != version
            || (*table).root.parent != table.cast()
            || (*table).compare != compare
            || !accessible(node, write)
            || (*node).parent != parent
        {
            return AvlSearch::Invalid;
        }
        right = match result as u32 {
            0 => false, // GenericLessThan
            1 => true,  // GenericGreaterThan
            2 => return AvlSearch::Found(node),
            _ => return AvlSearch::Invalid,
        };
        parent = node;
        node = avl_child(node, right);
    }
    AvlSearch::Vacant { parent, right }
}

// The Windows DDK declares a PVOID return and an optional PBOOLEAN output.
// Wine 12.0-rc2's empty insert stub declares void and BOOL* instead.
pub unsafe extern "win64" fn RtlInsertElementGenericTableAvl(
    table: *mut c_void,
    value: *const c_void,
    size: u32,
    new_element: *mut u8,
) -> *mut c_void {
    if !new_element.is_null() {
        if !disjoint(
            new_element as usize,
            1,
            table as usize,
            size_of::<AvlTable>(),
        ) || (size != 0 && !disjoint(new_element as usize, 1, value as usize, size as usize))
            || inaccessible(new_element as usize, 1, true).is_some()
        {
            return null_mut();
        }
        new_element.write(0);
    }
    let Some(bytes) = size.checked_add(size_of::<AvlLinks>() as u32) else {
        return null_mut();
    };
    if inaccessible(value as usize, size as usize, false).is_some() {
        return null_mut();
    }
    let table = table.cast::<AvlTable>();
    let (parent, right) = match avl_search(table, value, true) {
        AvlSearch::Found(node) => return avl_data(node),
        AvlSearch::Vacant { parent, right } => (parent, right),
        AvlSearch::Invalid => return null_mut(),
    };
    if (*table).count == u32::MAX
        || !valid_callback((*table).allocate)
        || !Mutation::valid_path(table, table.cast(), (*table).root.right, parent, true, None)
    {
        return null_mut();
    }
    let version = avl_version(table);
    let free = (*table).free;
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
    ) as Avl;
    // Validate the allocator's returned extent before touching its links
    // or copying any guest payload into the block.
    if node.is_null()
        || !accessible(table, true)
        || !disjoint(
            node as usize,
            bytes as usize,
            table as usize,
            size_of::<AvlTable>(),
        )
        || !disjoint(
            node as usize,
            bytes as usize,
            parent as usize,
            size_of::<AvlLinks>(),
        )
        || (size != 0 && !disjoint(node as usize, bytes as usize, value as usize, size as usize))
        || (!new_element.is_null()
            && !disjoint(node as usize, bytes as usize, new_element as usize, 1))
        || inaccessible(node as usize, bytes as usize, true).is_some()
    {
        return null_mut();
    }
    if avl_version(table) != version {
        if (*table).free == free && (*table).root.right != node && valid_callback(free) {
            crate::call_guest8(free, table as u64, node as u64, 0, 0, 0, 0, 0, 0);
        }
        return null_mut();
    }

    // Allocation ran arbitrary guest code. Recheck the path and slot,
    // including whether the proposed storage aliases an existing ancestor.
    // Never send a linked node back to a faulty allocator's free callback.
    if (*table).root.parent != table.cast()
        || !Mutation::valid_path(
            table,
            table.cast(),
            (*table).root.right,
            parent,
            true,
            Some((node as usize, bytes as usize)),
        )
        || !avl_child(parent, right).is_null()
        || inaccessible(value as usize, size as usize, false).is_some()
        || (!new_element.is_null() && !accessible(new_element, true))
    {
        return null_mut();
    }

    node.write_unaligned(AvlLinks::default());
    let data = avl_data(node);
    std::ptr::copy(value.cast::<u8>(), data.cast(), size as usize);
    avl_attach(parent, right, node);
    (*table).count += 1;
    (*table).ordered = null_mut();
    (*table).which = 0;
    avl_adjust(table, parent, right, true);
    if !new_element.is_null() {
        new_element.write(1);
    }
    data
}

pub unsafe extern "win64" fn RtlLookupElementGenericTableAvl(
    table: *mut c_void,
    key: *const c_void,
) -> *mut c_void {
    match avl_search(table.cast(), key, false) {
        AvlSearch::Found(node) => avl_data(node),
        _ => null_mut(),
    }
}

pub unsafe extern "win64" fn RtlEnumerateGenericTableWithoutSplayingAvl(
    table: *const c_void,
    restart_key: *mut *mut c_void,
) -> *mut c_void {
    if !accessible(restart_key, true)
        || !disjoint(
            restart_key as usize,
            size_of::<usize>(),
            table as usize,
            size_of::<AvlTable>(),
        )
        || RtlNumberGenericTableElementsAvl(table) == 0
    {
        return null_mut();
    }
    let head = table.cast_mut().cast::<AvlLinks>();
    if (*head).parent != head {
        return null_mut();
    }
    let previous = restart_key.read_unaligned().cast::<AvlLinks>();
    let next = if previous.is_null() {
        avl_extreme(head, (*head).right, false)
    } else if previous != head && accessible(previous, false) {
        avl_neighbor(head, previous, true)
    } else {
        None
    };
    let Some(node) = next.filter(|p| !p.is_null()) else {
        return null_mut();
    };
    restart_key.write_unaligned(node.cast());
    avl_data(node)
}

pub unsafe extern "win64" fn RtlDeleteElementGenericTableAvl(
    table: *mut c_void,
    key: *const c_void,
) -> u8 {
    let table = table.cast::<AvlTable>();
    let AvlSearch::Found(node) = avl_search(table, key, true) else {
        return 0;
    };
    if !valid_callback((*table).free) || (*table).count == 0 {
        return 0;
    }
    // Splice from the taller branch when both are present. Move the
    // replacement's links, never its payload or allocation identity.
    let splice = if !(*node).left.is_null() && !(*node).right.is_null() {
        let right = (*node).balance >= 0;
        let Some(next) = avl_extreme(node, avl_child(node, right), !right) else {
            return 0;
        };
        next
    } else {
        node
    };
    if !Mutation::valid_path(
        table,
        table.cast(),
        (*table).root.right,
        splice,
        false,
        None,
    ) {
        return 0;
    }
    if (*table).restart == node {
        let Some(previous) = avl_neighbor(table.cast(), node, false) else {
            return 0;
        };
        (*table).restart = previous;
    }
    let mut parent = (*splice).parent;
    let side = (*parent).right == splice;
    let child = avl_child(splice, (*splice).left.is_null());
    avl_attach(parent, side, child);
    if splice != node {
        let above = (*node).parent;
        avl_attach(above, (*above).right == node, splice);
        avl_attach(splice, false, (*node).left);
        avl_attach(splice, true, (*node).right);
        (*splice).balance = (*node).balance;
        if parent == node {
            parent = splice;
        }
    }
    avl_adjust(table, parent, side, false);
    (*table).count -= 1;
    (*table).deletes = (*table).deletes.wrapping_add(1);
    (*table).ordered = null_mut();
    (*table).which = 0;
    crate::call_guest8((*table).free, table as u64, node as u64, 0, 0, 0, 0, 0, 0);
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn balanced_exports_have_win64_signatures_and_addresses() {
        type P = *mut c_void;
        type K = *const c_void;
        macro_rules! check {
            ($name:ident, $signature:ty) => {{
                let entry: $signature = $name;
                assert_eq!(
                    crate::lookup("ntdll.dll", stringify!($name)),
                    Some(entry as *const ())
                );
            }};
        }
        check!(RtlRbInsertNodeEx, unsafe extern "win64" fn(P, P, u8, P));
        check!(RtlRbRemoveNode, unsafe extern "win64" fn(P, P));
        check!(
            RtlInitializeGenericTableAvl,
            unsafe extern "win64" fn(P, usize, usize, usize, P)
        );
        check!(
            RtlInsertElementGenericTableAvl,
            unsafe extern "win64" fn(P, K, u32, *mut u8) -> P
        );
        check!(
            RtlLookupElementGenericTableAvl,
            unsafe extern "win64" fn(P, K) -> P
        );
        check!(
            RtlEnumerateGenericTableWithoutSplayingAvl,
            unsafe extern "win64" fn(K, *mut P) -> P
        );
        check!(
            RtlNumberGenericTableElementsAvl,
            unsafe extern "win64" fn(K) -> u32
        );
        check!(
            RtlDeleteElementGenericTableAvl,
            unsafe extern "win64" fn(P, K) -> u8
        );
    }

    unsafe fn rb_key(node: Rb) -> u32 {
        if node.is_null() {
            0
        } else {
            node.add(1).cast::<u32>().read_unaligned()
        }
    }

    unsafe fn check_rb(node: Rb, parent: Rb, keys: &mut Vec<u32>) -> usize {
        if node.is_null() {
            return 0;
        }
        assert_eq!(rb_parent(node), parent);
        assert_eq!((*node).parent_value & 2, 0);
        if rb_red(node) {
            assert!(!parent.is_null() && !rb_red(parent));
        }
        let left = check_rb((*node).left, node, keys);
        keys.push(rb_key(node));
        assert_eq!(left, check_rb((*node).right, node, keys));
        left + usize::from(!rb_red(node))
    }

    #[test]
    fn rb_rotations_deletions_and_min_follow_wine() {
        // Wine dlls/ntdll/tests/rtl.c test_rb_tree sequence. Root values
        // checked independently with include/wine/rbtree.h.
        let input = [
            44u32, 51, 6, 66, 69, 20, 87, 80, 72, 86, 90, 16, 54, 61, 62, 14, 27, 39, 42, 41,
        ];
        let removed = [
            66, 66, 66, 69, 72, 72, 72, 54, 54, 54, 54, 54, 61, 27, 27, 41, 41, 41, 41, 0,
        ];
        #[repr(align(8))]
        struct Slot([u8; 36]);
        let mut slots = [const { Slot([0xcc; 36]) }; 20];
        let mut raw = [0xa5u8; 18];
        let mut expected = BTreeMap::new();
        unsafe {
            let tree = raw.as_mut_ptr().add(1).cast::<RbTree>();
            tree.write_unaligned(RbTree {
                root: null_mut(),
                min: null_mut(),
            });
            for insert in [true, false] {
                for (i, &key) in input.iter().enumerate() {
                    // Four-byte aligned to retain both tag bits, misaligned for u64.
                    let node = slots[i].0.as_mut_ptr().add(4).cast::<RbNode>();
                    if insert {
                        node.add(1).cast::<u32>().write_unaligned(key);
                        let mut cursor = (*tree).root;
                        let mut parent = null_mut();
                        let mut right = false;
                        while !cursor.is_null() {
                            parent = cursor;
                            right = key > rb_key(cursor);
                            cursor = rb_child(parent, right);
                        }
                        RtlRbInsertNodeEx(tree.cast(), parent.cast(), right as u8, node.cast());
                        expected.insert(key, node);
                        assert_eq!(rb_key((*tree).root), if i < 8 { 44 } else { 66 });
                    } else {
                        RtlRbRemoveNode(tree.cast(), node.cast());
                        expected.remove(&key);
                        assert_eq!(rb_key((*tree).root), removed[i]);
                    }
                    let mut keys = Vec::new();
                    check_rb((*tree).root, null_mut(), &mut keys);
                    assert!(keys.iter().eq(expected.keys()));
                    let min = expected.values().next().copied().unwrap_or(null_mut());
                    assert_eq!({ (*tree).min }, min);
                }
            }
            assert!(slots
                .iter()
                .all(|s| s.0[..4] == [0xcc; 4] && s.0[32..] == [0xcc; 4]));
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn rb_invalid_or_occupied_slot_does_not_overwrite_links() {
        let mut h = [0usize; 2];
        let mut n = [[usize::MAX; 3]; 3];
        let tree = h.as_mut_ptr().cast();
        let root = n[0].as_mut_ptr().cast();
        let child = n[1].as_mut_ptr().cast();
        let extra = n[2].as_mut_ptr().cast();
        unsafe {
            RtlRbInsertNodeEx(tree, null_mut(), 0, root);
            RtlRbInsertNodeEx(tree, root, 0, child);
            let invalid = (usize::MAX & !TAG_MASK) as *mut c_void;
            RtlRbInsertNodeEx(tree, invalid, 0, extra);
            RtlRbInsertNodeEx(tree, root, 1, invalid);
            RtlRbRemoveNode(tree, invalid);
            RtlRbInsertNodeEx(tree, root, 2, extra);
            RtlRbInsertNodeEx(tree, root, 0, extra);
            RtlRbRemoveNode(tree, extra);
        }
        assert_eq!(h, [root as usize, child as usize]);
        assert_eq!(n[0], [child as usize, 0, 0]);
        assert_eq!(n[1], [0, 0, root as usize | 1]);
        assert_eq!(n[2], [0, 0, root as usize]);
    }

    #[derive(Default)]
    struct Context {
        allocations: u32,
        frees: u32,
        fail_alloc: bool,
        invalid_alloc: bool,
        alias_alloc: usize,
        invalid_order: bool,
        reset_depth_in_compare: bool,
        delete_in_compare: bool,
        insert_in_allocate: bool,
    }

    unsafe fn initialize_test_table(t: *mut c_void, context: *mut Context) {
        // The test dispatcher identifies callbacks by three distinct
        // readable addresses, with no native function-pointer casts.
        let base = context as usize;
        RtlInitializeGenericTableAvl(t, base + 1, base + 2, base + 3, context.cast());
    }

    unsafe fn dispatch(
        addr: u64,
        table: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let context = (*(table as *mut AvlTable)).context.cast::<Context>();
        match addr - context as u64 {
            1 => {
                if (*context).invalid_order {
                    return 3;
                }
                if (*context).reset_depth_in_compare {
                    (*(table as *mut AvlTable)).depth = 0;
                }
                if (*context).delete_in_compare {
                    (*context).delete_in_compare = false;
                    assert_eq!(RtlDeleteElementGenericTableAvl(table as _, b as _), 1);
                    return 2;
                }
                let x = (a as *const u32).read_unaligned();
                let y = (b as *const u32).read_unaligned();
                // Narrow the return to the 32-bit enum, ignoring dirty high bits.
                0xfeed_0000_0000_0000
                    | if x < y {
                        0
                    } else if x > y {
                        1
                    } else {
                        2
                    }
            }
            2 => {
                assert_eq!(a, 36); // RTL_BALANCED_LINKS + ULONG
                if (*context).fail_alloc {
                    return 0;
                }
                if (*context).invalid_alloc {
                    return u64::MAX;
                }
                if (*context).alias_alloc != 0 {
                    return (*context).alias_alloc as u64;
                }
                if (*context).insert_in_allocate {
                    (*context).insert_in_allocate = false;
                    let inner = 23u32;
                    assert!(!RtlInsertElementGenericTableAvl(
                        table as _,
                        (&inner as *const u32).cast(),
                        4,
                        null_mut()
                    )
                    .is_null());
                }
                (*context).allocations += 1;
                Box::into_raw(Box::new([0xccu8; 38])).cast::<u8>().add(1) as u64
            }
            3 => {
                let allocation = Box::from_raw((a as *mut u8).sub(1).cast::<[u8; 38]>());
                assert_eq!((allocation[0], allocation[37]), (0xcc, 0xcc));
                (*context).frees += 1;
                0
            }
            _ => unreachable!(),
        }
    }

    unsafe fn check_avl(node: Avl, parent: Avl, keys: &mut Vec<u32>) -> i32 {
        if node.is_null() {
            return 0;
        }
        assert_eq!({ (*node).parent }, parent);
        let left = check_avl((*node).left, node, keys);
        keys.push(avl_data(node).cast::<u32>().read_unaligned());
        let right = check_avl((*node).right, node, keys);
        assert!((left - right).abs() <= 1);
        assert_eq!((*node).balance as i32, right - left);
        1 + left.max(right)
    }

    #[test]
    fn avl_preserves_addresses_balance_and_external_restart_keys() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(dispatch));
        let mut context = Context::default();
        let mut storage = [0xa5u8; 106];
        let mut expected = BTreeMap::new();
        unsafe {
            let table = storage.as_mut_ptr().add(1).cast::<AvlTable>();
            let t = table.cast();
            initialize_test_table(t, &mut context);
            assert_eq!({ (*table).root.parent }, table.cast());
            for insert in [true, false] {
                for i in 0..63u32 {
                    let key = if insert { i } else { (i * 19) % 63 };
                    let mut key_bytes = [0u8; 5];
                    let k = key_bytes.as_mut_ptr().add(1).cast::<u32>();
                    k.write_unaligned(key);
                    let k = k.cast();
                    if insert {
                        let mut flags = [0xcc; 5];
                        let flag = flags.as_mut_ptr().add(1);
                        let data = RtlInsertElementGenericTableAvl(t, k, 4, flag);
                        assert!(!data.is_null());
                        assert_eq!(flags, [0xcc, 1, 0xcc, 0xcc, 0xcc]);
                        assert_eq!(RtlInsertElementGenericTableAvl(t, k, 4, flag), data);
                        assert_eq!(flags, [0xcc, 0, 0xcc, 0xcc, 0xcc]);
                        expected.insert(key, data);
                    } else {
                        assert_eq!(RtlLookupElementGenericTableAvl(t, k), expected[&key]);
                        assert_eq!(RtlDeleteElementGenericTableAvl(t, k), 1);
                        assert_eq!(RtlDeleteElementGenericTableAvl(t, k), 0);
                        assert!(RtlLookupElementGenericTableAvl(t, k).is_null());
                        expected.remove(&key);
                    }
                    let mut keys = Vec::new();
                    let depth = check_avl((*table).root.right, table.cast(), &mut keys);
                    assert!(keys.iter().eq(expected.keys()));
                    assert_eq!({ (*table).depth }, depth as u32);
                    assert_eq!(RtlNumberGenericTableElementsAvl(t) as usize, expected.len());
                }
                let mut cursor = [0u8; 10];
                let restart = cursor.as_mut_ptr().add(1).cast::<*mut c_void>();
                let root = (*table).root.right;
                for &data in expected.values() {
                    assert_eq!(RtlEnumerateGenericTableWithoutSplayingAvl(t, restart), data);
                    assert_eq!(restart.read_unaligned(), data.byte_sub(32));
                }
                let last = restart.read_unaligned();
                assert!(RtlEnumerateGenericTableWithoutSplayingAvl(t, restart).is_null());
                assert_eq!(restart.read_unaligned(), last);
                assert_eq!({ (*table).root.right }, root);
                assert_eq!((cursor[0], cursor[9]), (0, 0));
            }
            assert_eq!({ (*table).deletes }, 63);
            assert_eq!((context.allocations, context.frees), (63, 63));
            assert_eq!((storage[0], storage[105]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn avl_rejects_failure_overflow_and_reentrant_deletion() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(dispatch));
        let mut context = Context::default();
        let mut table = AvlTable::default();
        let t = (&mut table as *mut AvlTable).cast();
        let key = 17u32;
        let k = (&key as *const u32).cast();
        unsafe {
            initialize_test_table(t, &mut context);
            assert!(RtlInsertElementGenericTableAvl(t, k, u32::MAX, null_mut()).is_null());
            assert!(RtlInsertElementGenericTableAvl(null_mut(), k, 4, null_mut()).is_null());
            assert_eq!(RtlDeleteElementGenericTableAvl(t, null_mut()), 0);
            context.fail_alloc = true;
            let mut flag = 0xaa;
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, &mut flag).is_null());
            assert_eq!((flag, RtlNumberGenericTableElementsAvl(t)), (0, 0));
            context.fail_alloc = false;
            context.invalid_alloc = true;
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, &mut flag).is_null());
            context.invalid_alloc = false;
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, usize::MAX as _).is_null());
            assert!(RtlInsertElementGenericTableAvl(t, usize::MAX as _, 4, &mut flag).is_null());
            let allocator = std::ptr::addr_of_mut!((*t.cast::<AvlTable>()).allocate);
            let saved = allocator.read_unaligned();
            allocator.write_unaligned(1);
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, &mut flag).is_null());
            allocator.write_unaligned(saved);
            assert_eq!(RtlNumberGenericTableElementsAvl(t), 0);
            assert!(!RtlInsertElementGenericTableAvl(t, k, 4, null_mut()).is_null());
            context.invalid_order = true;
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, null_mut()).is_null());
            assert_eq!(RtlNumberGenericTableElementsAvl(t), 1);
            let invalid = usize::MAX as *mut c_void;
            let mut stale = invalid;
            assert_eq!(RtlNumberGenericTableElementsAvl(invalid), 0);
            assert!(RtlLookupElementGenericTableAvl(invalid, k).is_null());
            assert!(RtlEnumerateGenericTableWithoutSplayingAvl(t, invalid.cast()).is_null());
            assert!(RtlEnumerateGenericTableWithoutSplayingAvl(t, &mut stale).is_null());
            assert_eq!(stale, invalid);
            context.invalid_order = false;
            // Even with unchanged count and root, an altered height cannot
            // be decremented after resuming a deletion.
            context.reset_depth_in_compare = true;
            assert_eq!(RtlDeleteElementGenericTableAvl(t, k), 0);
            context.reset_depth_in_compare = false;
            (*t.cast::<AvlTable>()).depth = 1;
            context.delete_in_compare = true;
            assert!(RtlLookupElementGenericTableAvl(t, k).is_null());
            assert_eq!((context.allocations, context.frees), (1, 1));
            assert_eq!(RtlNumberGenericTableElementsAvl(t), 0);

            context.insert_in_allocate = true;
            assert!(RtlInsertElementGenericTableAvl(t, k, 4, null_mut()).is_null());
            assert_eq!(RtlNumberGenericTableElementsAvl(t), 1);
            let inner = 23u32;
            assert_eq!(
                RtlDeleteElementGenericTableAvl(t, (&inner as *const u32).cast()),
                1
            );
            assert_eq!((context.allocations, context.frees), (3, 3));
        }
    }

    #[test]
    fn avl_allocator_cannot_steal_an_ancestor_or_input_buffer() {
        let _guard = crate::tests::install_test_guest_dispatcher(Some(dispatch));
        let mut context = Context::default();
        let mut table = AvlTable::default();
        let t = (&mut table as *mut AvlTable).cast();
        unsafe {
            initialize_test_table(t, &mut context);
            for k in [20u32, 10, 30] {
                assert!(!RtlInsertElementGenericTableAvl(
                    t,
                    (&k as *const u32).cast(),
                    4,
                    null_mut()
                )
                .is_null());
            }
            let mut value = [7u32; 12];
            let key = value.as_mut_ptr().cast::<c_void>();
            let mut flag = 0x55;
            assert!(RtlInsertElementGenericTableAvl(t, key, 4, key.cast()).is_null());
            assert_eq!(value, [7; 12]);
            let root = table.root.right;
            for alias in [root as usize, key as usize] {
                context.alias_alloc = alias;
                assert!(RtlInsertElementGenericTableAvl(t, key, 4, &mut flag).is_null());
                assert_eq!(flag, 0);
                assert_eq!(value, [7; 12]);
                assert_eq!(RtlNumberGenericTableElementsAvl(t), 3);
                let mut keys = Vec::new();
                check_avl(root, t.cast(), &mut keys);
                assert_eq!(keys, [10, 20, 30]);
            }
            assert_eq!((context.allocations, context.frees), (3, 0));
            for k in [20u32, 10, 30] {
                assert_eq!(
                    RtlDeleteElementGenericTableAvl(t, (&k as *const u32).cast()),
                    1
                );
            }
            assert_eq!(context.frees, 3);
        }
    }

    #[test]
    fn rb_rejects_broken_successor_and_detached_ancestor_links() {
        let mut header = [0usize; 2];
        let mut nodes = [[0usize; 3]; 5];
        let tree = header.as_mut_ptr().cast();
        let root = nodes[0].as_mut_ptr().cast();
        let left = nodes[1].as_mut_ptr().cast();
        let right = nodes[2].as_mut_ptr().cast();
        let candidate = nodes[3].as_mut_ptr().cast();
        let detached = nodes[4].as_mut_ptr().cast();
        unsafe {
            RtlRbInsertNodeEx(tree, null_mut(), 0, root);
            RtlRbInsertNodeEx(tree, root, 0, left);
            RtlRbInsertNodeEx(tree, root, 1, right);
            let expected = header;
            for malformed in [right as usize, usize::MAX & !TAG_MASK] {
                nodes[2][0] = malformed;
                let before = nodes;
                RtlRbRemoveNode(tree, root);
                RtlRbRemoveNode(tree, left);
                RtlRbInsertNodeEx(tree, detached, 0, candidate);
                assert_eq!(nodes, before);
                assert_eq!(header, expected);
            }
            nodes[2][0] = 0;
            nodes[0][2] = usize::MAX & !TAG_MASK;
            let before = nodes;
            RtlRbInsertNodeEx(tree, left, 0, candidate);
            assert_eq!(nodes, before);
            assert_eq!(header, expected);
        }
    }

    #[test]
    fn avl_rejects_foreign_restart_keys_and_invalid_rotation_paths() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(dispatch));
        let mut context = Context::default();
        let mut table = AvlTable::default();
        let mut other = AvlTable::default();
        let a = (&mut table as *mut AvlTable).cast();
        let b = (&mut other as *mut AvlTable).cast();
        unsafe {
            initialize_test_table(a, &mut context);
            initialize_test_table(b, &mut context);
            for (t, key) in [(a, 10u32), (a, 5), (a, 15), (b, 99), (b, 100)] {
                let k = (&key as *const u32).cast();
                assert!(!RtlInsertElementGenericTableAvl(t, k, 4, null_mut()).is_null());
            }
            let mut cursor = null_mut();
            assert!(!RtlEnumerateGenericTableWithoutSplayingAvl(b, &mut cursor).is_null());
            let foreign = cursor;
            assert!(RtlEnumerateGenericTableWithoutSplayingAvl(a, &mut cursor).is_null());
            assert_eq!(cursor, foreign);
            let root = table.root.right;
            let right = (*root).right;
            let left = (*root).left;
            let k = 5u32;
            (*right).left = usize::MAX as _;
            assert_eq!(
                RtlDeleteElementGenericTableAvl(a, (&k as *const u32).cast()),
                0
            );
            (*right).left = null_mut();
            (*root).balance = i8::MAX;
            let absent = 3u32;
            assert!(RtlInsertElementGenericTableAvl(
                a,
                (&absent as *const u32).cast(),
                4,
                null_mut()
            )
            .is_null());
            (*root).balance = 0;
            (*root).left = root;
            cursor = null_mut();
            assert!(RtlEnumerateGenericTableWithoutSplayingAvl(a, &mut cursor).is_null());
            assert!(cursor.is_null());
            (*root).left = left;
            assert!(RtlLookupElementGenericTableAvl(a, usize::MAX as _).is_null());
            assert_eq!((context.allocations, context.frees), (5, 0));
            for (t, key) in [(a, 10u32), (a, 5), (a, 15), (b, 99), (b, 100)] {
                assert_eq!(
                    RtlDeleteElementGenericTableAvl(t, (&key as *const u32).cast()),
                    1
                );
            }
            assert_eq!(context.frees, 5);
        }
    }
}
