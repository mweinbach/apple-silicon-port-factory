//! Win64 type_info names owned by VC8–12 modules.
//!
//! The two-pointer __type_info_node layout and public names are from Wine
//! 12.0-rc2 dlls/msvcrt/cpp.c and dlls/msvcr90/tests/msvcr90.c, copyright
//! 2000 Jon Griffiths and 2002–2004 Alexandre Julliard, LGPL-2.1-or-later.
//! The legacy module root is a sentinel followed by a list of strings. Its
//! layout differs from the aligned SLIST_HEADER used in the modern CRT.

use crate::kernel32::memory::inaccessible;
use crate::ucrt::cxx;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{LazyLock, Mutex};

#[repr(C)]
#[derive(Clone, Copy)]
struct Node {
    name: usize,
    next: usize,
}
const _: () = assert!(size_of::<Node>() == 16);

// Remember only allocations made by this implementation. Guest list contents
// alone do not authorize freeing a block. The reverse links let a type_info
// destructor unlink one cache without walking through the rest of a module.
#[derive(Clone, Copy)]
struct Entry {
    root: usize,
    previous: usize,
    slot: usize,
    value: Node,
}

#[derive(Default)]
struct Cache {
    by_slot: HashMap<usize, usize>,
    nodes: HashMap<usize, Entry>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

// A module sentinel's second word points at the first allocated node.
// A descriptor's second word holds its cached string. Both may be odd.
unsafe fn slot(base: usize) -> Option<*mut usize> {
    let field = base.checked_add(size_of::<usize>())?;
    if base == 0
        || inaccessible(field, size_of::<usize>(), false).is_some()
        || inaccessible(field, size_of::<usize>(), true).is_some()
    {
        return None;
    }
    Some(field as *mut usize)
}

impl Cache {
    // A module can share its descriptor with another caller. Only the first
    // successful lookup installs a string and attaches it to its own root.
    unsafe fn get(&mut self, this: *const u8, root: usize) -> *const u8 {
        let Some(field) = slot(this as usize) else {
            return ptr::null();
        };
        let prior = field.read_unaligned();
        if prior != 0 {
            return prior as *const u8;
        }
        if self.by_slot.contains_key(&(field as usize)) {
            log::warn!("legacy type_info descriptor changed before its cache was released");
            return ptr::null();
        }
        if root == 0 {
            return cxx::legacy_type_info_name(field.cast()).cast();
        }
        let Some(head) = slot(root) else {
            return ptr::null();
        };
        if head == field {
            return ptr::null();
        }
        let next = head.read_unaligned();
        if next != 0
            && !self
                .nodes
                .get(&next)
                .is_some_and(|first| first.root == root && first.previous == root)
        {
            log::warn!("legacy type_info name list has an unknown head");
            return ptr::null();
        }
        // No new-handler calls while the cache lock is held. Both allocations
        // use the process heap directly. Roll back if demangling fails.
        let link = crate::heap::alloc(size_of::<Node>(), false).cast::<Node>();
        if link.is_null() {
            return ptr::null();
        }
        let name = cxx::legacy_type_info_name(field.cast()).cast::<u8>();
        if name.is_null() {
            crate::heap::free(link.cast());
            return ptr::null();
        }
        let value = Node {
            name: name as usize,
            next,
        };
        link.write_unaligned(value);
        let addr = link as usize;
        if let Some(first) = self.nodes.get_mut(&next) {
            first.previous = addr;
        }
        self.nodes.insert(
            addr,
            Entry {
                root,
                previous: root,
                slot: field as usize,
                value,
            },
        );
        self.by_slot.insert(field as usize, addr);
        head.write_unaligned(addr);
        name
    }

    unsafe fn remove(&mut self, address: usize) -> bool {
        let Some(entry) = self.nodes.get(&address).copied() else {
            return false;
        };
        let Some(link) = slot(entry.previous) else {
            return false;
        };
        let block = address as *mut c_void;
        if link.read_unaligned() != address || crate::heap::size(block) != Some(size_of::<Node>()) {
            return false;
        }
        let actual = block.cast::<Node>().read_unaligned();
        let name = entry.value.name as *mut c_void;
        if actual.name != entry.value.name
            || actual.next != entry.value.next
            || !crate::heap::is_ours(name)
        {
            return false;
        }

        // The descriptor may already have gone away at module detach. Clear
        // the field only if it still contains the string that we installed.
        if let Some(field) = slot(entry.slot - size_of::<usize>()) {
            if field.read_unaligned() == entry.value.name {
                field.write_unaligned(0);
            }
        }
        link.write_unaligned(entry.value.next);
        if let Some(previous) = self.nodes.get_mut(&entry.previous) {
            previous.value.next = entry.value.next;
        }
        if let Some(next) = self.nodes.get_mut(&entry.value.next) {
            next.previous = entry.previous;
        }
        self.by_slot.remove(&entry.slot);
        self.nodes.remove(&address);
        crate::heap::free(name);
        crate::heap::free(block);
        true
    }
}

pub(crate) unsafe extern "win64" fn type_info_name(this: *const u8) -> *const u8 {
    crate::thread::defer_lock(&CACHE).get(this, 0)
}

pub(crate) unsafe extern "win64" fn type_info_name_internal_method(
    this: *const u8,
    root: *mut c_void,
) -> *const u8 {
    crate::thread::defer_lock(&CACHE).get(this, root as usize)
}

pub(crate) unsafe extern "win64" fn type_info_dtor(this: *mut u8) {
    let Some(field) = slot(this as usize) else {
        return;
    };
    let mut cache = crate::thread::defer_lock(&CACHE);
    if let Some(node) = cache.by_slot.get(&(field as usize)).copied() {
        if !cache.remove(node) {
            log::warn!("legacy type_info destructor found an inconsistent name list");
        }
    } else {
        // Global names and calls with no module root own the name directly.
        let name = field.read_unaligned() as *mut c_void;
        field.write_unaligned(0);
        if !name.is_null()
            && crate::heap::is_ours(name)
            && !cache
                .nodes
                .values()
                .any(|entry| entry.value.name == name as usize)
        {
            crate::heap::free(name);
        }
    }
}

pub(crate) unsafe extern "win64" fn clean_names(root: *mut c_void) {
    let root = root as usize;
    let Some(head) = slot(root) else {
        return;
    };
    let mut cache = crate::thread::defer_lock(&CACHE);
    loop {
        let first = head.read_unaligned();
        if first == 0 {
            break;
        }
        if !cache
            .nodes
            .get(&first)
            .is_some_and(|entry| entry.root == root && entry.previous == root)
            || !cache.remove(first)
        {
            log::warn!("legacy type_info cleanup left an unrecognized name list alone");
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    unsafe fn descriptor(bytes: &mut [u8; 40], letter: u8) -> *mut u8 {
        let raw = bytes.as_mut_ptr().add(1);
        raw.cast::<[usize; 2]>().write_unaligned([0, 0]);
        raw.add(16).cast::<[u8; 8]>().write_unaligned(*b".?AVA@@\0");
        raw.add(20).write(letter);
        raw
    }

    unsafe fn read(p: *const u8) -> Node {
        p.cast::<Node>().read_unaligned()
    }

    #[test]
    fn a_module_cleanup_unlinks_only_the_nodes_that_the_module_created() {
        unsafe {
            let mut roots = [0xabu8; 34];
            let root = roots.as_mut_ptr().add(1);
            let other = root.add(16);
            root.cast::<[usize; 4]>().write_unaligned([0, 0, 0, 0]);
            let mut descriptors = [[0xceu8; 40]; 3];
            let a = descriptor(&mut descriptors[0], b'A');
            let b = descriptor(&mut descriptors[1], b'B');
            let c = descriptor(&mut descriptors[2], b'C');
            let first = type_info_name_internal_method(a, root.cast());
            assert!(!first.is_null());
            assert_eq!(CStr::from_ptr(first.cast()), c"class A");
            assert_eq!(type_info_name_internal_method(a, other.cast()), first);
            assert_eq!(read(other).next, 0);
            let second = type_info_name_internal_method(b, root.cast());
            let third = type_info_name_internal_method(c, other.cast());
            assert_ne!(second, third);
            let second_link = read(root).next;
            let tail = read(second_link as *const u8);
            assert_eq!(tail.name, second as usize);
            assert_eq!(read(tail.next as *const u8).name, first as usize);
            assert_eq!(read(tail.next as *const u8).next, 0);

            type_info_dtor(a);
            assert_eq!(read(a).next, 0);
            assert_eq!(read(second_link as *const u8).next, 0);
            assert_eq!(read(root).next, second_link);
            clean_names(root.cast());
            assert_eq!(read(root).next, 0);
            assert_eq!(read(b).next, 0);
            assert_eq!(read(c).next, third as usize);
            assert_eq!(CStr::from_ptr(third.cast()), c"class C");
            type_info_dtor(b);
            clean_names(other.cast());
            clean_names(other.cast());
            assert_eq!(read(c).next, 0);
            assert_eq!((roots[0], roots[33]), (0xab, 0xab));
            for data in descriptors {
                assert_eq!((data[0], data[39]), (0xce, 0xce));
            }
        }
    }

    #[test]
    fn a_foreign_or_modified_root_cannot_free_another_modules_string() {
        unsafe {
            let mut root = [0usize; 2];
            let mut data = [0xceu8; 40];
            let item = descriptor(&mut data, b'A');
            let name = type_info_name_internal_method(item, root.as_mut_ptr().cast());
            assert!(!name.is_null());
            let link = root[1] as *mut Node;
            let mut copy = root;
            clean_names(copy.as_mut_ptr().cast());
            assert_eq!(copy, root);
            let original = link.read_unaligned();
            link.write_unaligned(Node {
                name: 0,
                next: root[1],
            });
            clean_names(root.as_mut_ptr().cast());
            assert_eq!(read(item).next, name as usize);
            assert_eq!(CStr::from_ptr(name.cast()), c"class A");
            link.write_unaligned(original);
            clean_names(root.as_mut_ptr().cast());
            assert_eq!(root, [0, 0]);
            assert_eq!(read(item).next, 0);
        }
    }

    #[test]
    fn simultaneous_type_queries_publish_one_cached_name() {
        unsafe {
            let mut root = [0usize; 2];
            let mut data = [0xceu8; 40];
            let object = descriptor(&mut data, b'C') as usize;
            let head = root.as_mut_ptr() as usize;
            let gate = &std::sync::Barrier::new(8);
            let values: Vec<usize> = std::thread::scope(|scope| {
                let jobs: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(move || {
                            gate.wait();
                            type_info_name_internal_method(object as *const u8, head as *mut c_void)
                                as usize
                        })
                    })
                    .collect();
                jobs.into_iter().map(|j| j.join().unwrap()).collect()
            });
            assert!(values[0] != 0 && values.iter().all(|&p| p == values[0]));
            let first = read(root[1] as *const u8);
            assert_eq!(first.name, values[0]);
            assert_eq!(first.next, 0);
            clean_names(root.as_mut_ptr().cast());
            assert_eq!(root, [0, 0]);
        }
    }

    #[test]
    fn vc_helpers_return_identical_names_and_can_destroy_each_others_caches() {
        type Name = unsafe extern "win64" fn(*const u8, *mut c_void) -> *const u8;
        type Dtor = unsafe extern "win64" fn(*mut u8);
        type Clean = unsafe extern "win64" fn(*mut c_void);
        unsafe {
            for dll in [
                "msvcr80.dll",
                "msvcr90.dll",
                "msvcr100.dll",
                "msvcr110.dll",
                "msvcr120.dll",
            ] {
                let bind = |sym| crate::lookup(dll, sym).unwrap_or_else(|| panic!("{dll}!{sym}"));
                let clean: Clean = std::mem::transmute(bind("__clean_type_info_names_internal"));
                for destroy in [
                    "?_Type_info_dtor@type_info@@CAXPEAV1@@Z",
                    "?_Type_info_dtor_internal@type_info@@CAXPEAV1@@Z",
                    "?_type_info_dtor_internal_method@type_info@@QEAAXXZ",
                    "??1type_info@@UEAA@XZ",
                ] {
                    let dtor: Dtor = std::mem::transmute(bind(destroy));
                    let mut buf = [0u8; 40];
                    let object = descriptor(&mut buf, b'B');
                    let mut root = [0usize; 2];
                    for source in [
                        "?_Name_base@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z",
                        "?_Name_base_internal@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z",
                        "?_name_internal_method@type_info@@QEBAPEBDPEAU__type_info_node@@@Z",
                        "?name@type_info@@QEBAPEBDPEAU__type_info_node@@@Z",
                    ] {
                        let name: Name = std::mem::transmute(bind(source));
                        let result = name(object, root.as_mut_ptr().cast());
                        assert!(!result.is_null());
                        assert_eq!(result as usize, read(object).next);
                        assert_eq!(CStr::from_ptr(result.cast()), c"class B");
                        assert_eq!(result, name(object, root.as_mut_ptr().cast()));
                    }
                    assert_ne!(root[1], 0);
                    dtor(object);
                    assert_eq!(root[1], 0);
                    clean(root.as_mut_ptr().cast());
                    assert_eq!(read(object).next, 0);
                }
            }
        }
    }
}
