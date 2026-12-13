// SPDX-License-Identifier: LGPL-2.1-or-later
//! Resolve the decorated names actually exported by the three DLLs.
//! Each class, iterator, and result is deliberately at an odd address.

use super::*;
use std::mem::transmute;

#[derive(Clone, Copy)]
struct Class {
    a: Abi,
    ty: &'static str,
}

impl Class {
    fn lookup(self, name: &str) -> *const () {
        let dll = format!("msvcp{}.dll", self.a.old as u32);
        crate::lookup(&dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }
    fn params(self) -> String {
        let t = self.ty;
        format!("{t}U?$char_traits@{t}@std@@V?$allocator@{t}@2@@")
    }
    fn method(self, name: &str, tail: &str) -> *const () {
        self.lookup(&format!(
            "{name}?$basic_string@{}std@@{tail}",
            self.params()
        ))
    }
    fn free(self, op: &str, tail: &str) -> *const () {
        let t = self.ty;
        self.lookup(&format!(
            "??$?{op}{t}U?$char_traits@{t}@std@@V?$allocator@{t}@1@@std@@{tail}"
        ))
    }
    unsafe fn initialize(self, obj: *mut u8, units: &[u8]) {
        let a = self.a;
        assert_eq!(
            a.old.build_units(obj, units.len(), a.width, |p| {
                for (i, ch) in units.iter().enumerate() {
                    a.store(p, i, (*ch).into());
                }
            }),
            obj
        );
    }

    unsafe fn check(self, obj: *const u8, expected: &[u8]) {
        let s = self.a.text(obj).view();
        assert_eq!(s.len, expected.len());
        for (i, ch) in expected.iter().chain(std::iter::once(&0)).enumerate() {
            assert_eq!(self.a.load(s.data, i), u16::from(*ch));
        }
    }
}

unsafe fn exercise(units: &[u8], mut op: impl FnMut(Class, *mut u8)) {
    for old in [Old::V60, Old::V80, Old::V90] {
        for ty in ["D", "G", "_W"] {
            if old == Old::V60 && ty == "_W" {
                continue;
            }
            let width = if ty == "D" { 1 } else { 2 };
            let class = Class {
                a: Abi { old, width },
                ty,
            };
            let mut storage = [0xbdu8; 42];
            let obj = storage.as_mut_ptr().add(1);
            class.initialize(obj, units);
            op(class, obj);
            old.destroy_units(obj, width);
            assert_eq!(storage[0], 0xbd);
            assert_eq!(storage[old.string_size() + 1], 0xbd);
        }
    }
}

#[test]
fn splice_handles_reallocation_overlapping_suffixes_and_shrink_to_inline() {
    unsafe {
        exercise(b"abcdefghijklmno", |c, s| {
            let t = c.ty;
            let w = c.a.width;
            let text = c.a.text(s);
            let replace: unsafe extern "win64" fn(
                *mut u8,
                usize,
                usize,
                *const u8,
                usize,
            ) -> *mut u8 = transmute(c.method("?replace@", &format!("QEAAAEAV12@_K0PEB{t}0@Z")));
            let insert: unsafe extern "win64" fn(*mut u8, usize, *const u8, usize) -> *mut u8 =
                transmute(c.method("?insert@", &format!("QEAAAEAV12@_KPEB{t}0@Z")));
            let resize: unsafe extern "win64" fn(*mut u8, usize) =
                transmute(c.method("?resize@", "QEAAX_K@Z"));
            let reserve: unsafe extern "win64" fn(*mut u8, usize) =
                transmute(c.method("?reserve@", "QEAAX_K@Z"));
            let source = text.storage();
            assert_eq!(replace(s, 4, 2, source.add(w), 10), s);
            c.check(s, b"abcdbcdefghijkghijklmno");
            assert_ne!(text.storage(), source);
            reserve(s, 64);
            let reserved = text.storage();
            assert!(text.cap() >= 64);
            assert_eq!(insert(s, 2, reserved.add(18 * w), 5), s);
            c.check(s, b"abklmnocdbcdefghijkghijklmno");
            assert_eq!(text.storage(), reserved);
            resize(s, 4);
            reserve(s, 4);
            c.check(s, b"abkl");
            if c.a.cow() {
                assert_eq!(text.storage(), reserved);
            } else {
                assert_eq!(text.storage(), s.add(8));
                assert_eq!(text.cap(), 16 / w - 1);
            }
            resize(s, 6);
            c.check(s, b"abkl\0\0");
        });
    }
}

#[test]
fn counted_patterns_and_reverse_offsets_preserve_embedded_zeroes() {
    unsafe {
        exercise(b"ab\0zab\0z!", |c, s| {
            let t = c.ty;
            let w = c.a.width;
            let data = c.a.text(s).storage();
            type Search = unsafe extern "win64" fn(*const u8, *const u8, usize, usize) -> usize;
            let method = |name| c.method(name, &format!("QEBA_KPEB{t}_K1@Z"));
            let find: Search = transmute(method("?find@"));
            let rfind: Search = transmute(method("?rfind@"));
            let any: Search = transmute(method("?find_first_of@"));
            let none: Search = transmute(method("?find_first_not_of@"));
            let last: Search = transmute(method("?find_last_of@"));
            let other: Search = transmute(method("?find_last_not_of@"));
            let npos = c.method("?npos@", "2_KB").cast::<usize>().read_unaligned();
            assert_eq!(npos, usize::MAX);
            assert_eq!(find(s, data.add(w), 2, 3), 5);
            assert_eq!(find(s, data, 9, 0), 9);
            assert_eq!(find(s, data, 10, 0), npos);
            assert_eq!(find(s, data, 1, npos), npos);
            assert_eq!(rfind(s, data, npos, 4), 4);
            assert_eq!(rfind(s, data, npos, 0), 9);
            assert_eq!(rfind(s, data, 3, 4), 0);
            assert_eq!(any(s, data, 2, 2), 4);
            assert_eq!(none(s, data, 0, 3), 3);
            assert_eq!(last(s, data, npos, 2), 5);
            assert_eq!(other(s, data, 7, 4), npos);
            assert_eq!(other(s, data, npos, 4), 8);
            assert_eq!(other(s, data, 1, 0), 1);
            let compare: unsafe extern "win64" fn(
                *const u8,
                usize,
                usize,
                *const u8,
                usize,
                usize,
            ) -> i32 = transmute(c.method("?compare@", "QEBAH_K0AEBV12@00@Z"));
            assert_eq!(compare(s, 0, 4, s, 4, 4), 0);
            assert_eq!(compare(s, 0, 4, s, 4, npos), -1);
            assert_eq!(compare(s, 0, 4, s, 4, 3), 1);
        });
    }
}

#[test]
fn member_and_free_string_results_use_distinct_return_buffer_slots() {
    unsafe {
        exercise(b"abcdefghijklmnop", |c, s| {
            let mut first = [0xcau8; 42];
            let mut second = [0xcau8; 42];
            let (p, q) = (first.as_mut_ptr().add(1), second.as_mut_ptr().add(1));
            let substr: unsafe extern "win64" fn(*const u8, *mut u8, usize, usize) -> *mut u8 =
                transmute(c.method("?substr@", "QEBA?AV12@_K0@Z"));
            let plus: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> *mut u8 =
                transmute(c.free(
                    "H",
                    &format!("YA?AV?$basic_string@{}0@AEBV10@0@Z", c.params()),
                ));
            let less: unsafe extern "win64" fn(*const u8, *const u8) -> u8 =
                transmute(c.free("M", &format!("YA_NAEBV?$basic_string@{}0@0@Z", c.params())));
            assert_eq!(substr(s, p, 12, usize::MAX), p);
            c.check(p, b"mnop");
            assert_eq!(plus(q, p, s), q);
            assert_eq!(less(p, q), 1);
            assert_eq!(less(q, p), 0);
            let mut result = [0xaau8; 10];
            let copy: unsafe extern "win64" fn(*const u8, *mut u8, usize, usize) -> usize =
                transmute(c.method("?copy@", &format!("QEBA_KPEA{}_K1@Z", c.ty)));
            assert_eq!(copy(q, result.as_mut_ptr().add(1), usize::MAX, 16), 4);
            for (i, byte) in b"mnop".iter().enumerate() {
                assert_eq!(c.a.load(result.as_ptr().add(1), i), u16::from(*byte));
            }
            assert_eq!(result[0], 0xaa);
            assert_eq!(result[1 + 4 * c.a.width], 0xaa);
            c.a.text(p).release();
            c.a.text(s).grow(0, true);
            c.check(q, b"mnopabcdefghijklmnop");
            c.a.text(q).release();
            for data in [first, second] {
                assert_eq!(data[0], 0xca);
                assert_eq!(data[c.a.old.string_size() + 1], 0xca);
            }
        });
    }
}

#[test]
fn vc6_shared_storage_splits_freezes_and_releases_exactly_one_owner() {
    unsafe {
        exercise(b"", |c, s| {
            if !c.a.cow() {
                return;
            }
            let t = c.ty;
            let w = c.a.width;
            let sentinel: unsafe extern "win64" fn() -> *const u8 =
                transmute(c.method("?_Nullstr@", &format!("CAPEB{t}XZ")));
            let data = c.method("?_C@?1??_Nullstr@", &format!("CAPEB{t}XZ@4{t}B"));
            assert_eq!(sentinel(), data.cast());
            assert_eq!(c.a.text(s).view().data, data.cast());
            c.initialize(s, b"sharing");
            let mut bytes = [0u8; 33];
            let other = bytes.as_mut_ptr().add(1);
            ptr::copy_nonoverlapping(s, other, 32);
            let old = c.a.text(s).storage();
            let refs: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 =
                transmute(c.method(
                    "?_Refcnt@",
                    if w == 1 {
                        "AEAAAEAEPEBD@Z"
                    } else {
                        "AEAAAEAEPEBG@Z"
                    },
                ));
            let header = refs(s, old);
            assert_eq!(header, old.sub(w));
            c.a.store(header, 0, 1);
            let index: unsafe extern "win64" fn(*mut u8, usize) -> *mut u8 =
                transmute(c.method("??A", &format!("QEAAAEA{t}_K@Z")));
            let new = index(s, 0);
            assert_ne!(new, old);
            assert_eq!(c.a.load(header, 0), 0);
            assert_eq!(c.a.load(new.sub(w), 0), 0xff);
            c.a.store(new, 0, u16::from(b'S'));
            c.check(s, b"Sharing");
            c.check(other, b"sharing");
            c.a.text(other).release();
        });
    }
}

#[test]
fn return_slots_and_by_value_iterators_follow_each_compiler_layout() {
    unsafe {
        exercise(b"xyz", |c, s| {
            let t = c.ty;
            let width = c.a.width;
            let text = c.a.text(s);
            let mut reverse = [0xeeu8; 26];
            let ret = reverse.as_mut_ptr().add(1);
            let reverse_class = if c.a.cow() {
                format!("PEA{t}{t}AEA{t}PEA{t}_J")
            } else {
                format!("V?$_String_iterator@{}std@@", c.params())
            };
            let rbegin: unsafe extern "win64" fn(*mut u8, *mut u8) -> *mut u8 =
                transmute(c.method(
                    "?rbegin@",
                    &format!("QEAA?AV?$reverse_iterator@{reverse_class}@2@XZ"),
                ));
            assert_eq!(rbegin(s, ret), ret);
            let n = match c.a.old {
                Old::V60 => 8,
                Old::V80 => 24,
                _ => 16,
            };
            assert_eq!(reverse[0], 0xee);
            assert_eq!(reverse[n + 1], 0xee);
            if n == 24 {
                assert_eq!(read_field::<_, usize>(ret, 0), 0);
            }
            if n >= 16 {
                assert_eq!(read_field::<_, *mut u8>(ret, n - 16), s);
            }
            assert_eq!(
                read_field::<_, *mut u8>(ret, n - 8),
                text.storage().add(3 * width)
            );

            if c.a.cow() {
                let begin: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                    transmute(c.method("?begin@", &format!("QEAAPEA{t}XZ")));
                let here = begin(s).add(width);
                let entry = c.method("?insert@", &format!("QEAAPEA{t}PEA{t}{t}@Z"));
                let inserted = if width == 1 {
                    let insert: unsafe extern "win64" fn(*mut u8, *mut u8, u8) -> *mut u8 =
                        transmute(entry);
                    insert(s, here, b'!')
                } else {
                    let insert: unsafe extern "win64" fn(*mut u8, *mut u8, u16) -> *mut u8 =
                        transmute(entry);
                    insert(s, here, u16::from(b'!'))
                };
                assert_eq!(inserted, text.storage().add(width));
                c.check(s, b"x!yz");
                let erase: unsafe extern "win64" fn(*mut u8, *mut u8, *mut u8) -> *mut u8 =
                    transmute(c.method("?erase@", &format!("QEAAPEA{t}PEA{t}0@Z")));
                assert_eq!(
                    erase(s, inserted, inserted.add(width)),
                    text.storage().add(width)
                );
            } else {
                let iter = format!("QEAA?AV?$_String_iterator@{}2@", c.params());
                let constant = format!("V?$_String_const_iterator@{}2@", c.params());
                let input = if c.a.old == Old::V80 {
                    "V32@"
                } else {
                    &constant
                };
                let end: unsafe extern "win64" fn(*mut u8, *mut u8) -> *mut u8 =
                    transmute(c.method("?end@", &format!("{iter}XZ")));
                let begin: unsafe extern "win64" fn(*mut u8, *mut u8) -> *mut u8 =
                    transmute(c.method("?begin@", &format!("{iter}XZ")));
                let distance: unsafe extern "win64" fn(*const u8, *const u8) -> usize =
                    transmute(c.method("?_Pdif@", &format!("KA_K{constant}0@Z")));
                let mut first = [0xeeu8; 18];
                let mut second = [0xeeu8; 18];
                let (f, g) = (first.as_mut_ptr().add(1), second.as_mut_ptr().add(1));
                assert_eq!(begin(s, f), f);
                assert_eq!(end(s, g), g);
                assert_eq!(distance(g, f), 3);
                assert_eq!(distance(f, g), usize::MAX - 2);
                write_field(f, 8, text.storage().add(width));
                let entry = c.method("?insert@", &format!("{iter}{input}{t}@Z"));
                let inserted = if width == 1 {
                    let insert: unsafe extern "win64" fn(
                        *mut u8,
                        *mut u8,
                        *const u8,
                        u8,
                    ) -> *mut u8 = transmute(entry);
                    insert(s, g, f, b'!')
                } else {
                    let insert: unsafe extern "win64" fn(
                        *mut u8,
                        *mut u8,
                        *const u8,
                        u16,
                    ) -> *mut u8 = transmute(entry);
                    insert(s, g, f, u16::from(b'!'))
                };
                assert_eq!(inserted, g);
                assert_eq!(read_field::<_, *mut u8>(g, 0), s);
                assert_eq!(read_field::<_, *mut u8>(g, 8), text.storage().add(width));
                c.check(s, b"x!yz");
                let erase: unsafe extern "win64" fn(*mut u8, *mut u8, *const u8) -> *mut u8 =
                    transmute(c.method("?erase@", &format!("{iter}{input}@Z")));
                assert_eq!(erase(s, f, g), f);
                assert_eq!(read_field::<_, *mut u8>(f, 8), text.storage().add(width));
                for data in [first, second] {
                    assert_eq!(data[0], 0xee);
                    assert_eq!(data[17], 0xee);
                }
            }
            c.check(s, b"xyz");
        });
    }
}

#[test]
fn traits_handle_ref_and_value_fills_overlap_and_unsigned_conversions() {
    unsafe {
        exercise(b"", |c, _| {
            let t = c.ty;
            let w = c.a.width;
            let resolve =
                |name: &str, tail: &str| c.lookup(&format!("{name}?$char_traits@{t}@std@@{tail}"));
            let mut raw = [0xabu8; 16];
            let data = raw.as_mut_ptr().add(1);
            let copy: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                transmute(resolve("??4", "QEAAAEAU01@AEBU01@@Z"));
            assert_eq!(copy(data, data.add(1)), data);
            assert_eq!(raw, [0xab; 16]);

            let unit = if w == 1 { 0xfe } else { 0x8034 };
            c.a.store(data, 0, unit);
            if c.a.cow() {
                let assign: unsafe extern "win64" fn(*mut u8, usize, *const u8) -> *mut u8 =
                    transmute(resolve("?assign@", &format!("SAPEA{t}PEA{t}_KAEB{t}@Z")));
                assert_eq!(assign(data, 4, data), data);
            } else {
                let f = resolve("?assign@", &format!("SAPEA{t}PEA{t}_K{t}@Z"));
                if w == 1 {
                    let assign: unsafe extern "win64" fn(*mut u8, usize, u8) -> *mut u8 =
                        transmute(f);
                    assert_eq!(assign(data, 4, unit as u8), data);
                } else {
                    let assign: unsafe extern "win64" fn(*mut u8, usize, u16) -> *mut u8 =
                        transmute(f);
                    assert_eq!(assign(data, 4, unit), data);
                }
            }
            for i in 0..4 {
                assert_eq!(c.a.load(data, i), unit);
            }
            let move_units: unsafe extern "win64" fn(*mut u8, *const u8, usize) -> *mut u8 =
                transmute(resolve("?move@", &format!("SAPEA{t}PEA{t}PEB{t}_K@Z")));
            c.a.store(data, 1, 0);
            assert_eq!(move_units(data.add(w), data, 4), data.add(w));
            assert_eq!(c.a.load(data, 1), unit);
            assert_eq!(c.a.load(data, 2), 0);
            let length: unsafe extern "win64" fn(*const u8) -> usize =
                transmute(resolve("?length@", &format!("SA_KPEB{t}@Z")));
            assert_eq!(length(data), 2);
            let find: unsafe extern "win64" fn(*const u8, usize, *const u8) -> *const u8 =
                transmute(resolve("?find@", &format!("SAPEB{t}PEB{t}_KAEB{t}@Z")));
            assert!(find(data, 2, data.add(2 * w)).is_null());
            assert_eq!(find(data, 5, data.add(2 * w)), data.add(2 * w));
            assert_eq!(raw[0], 0xab);
            assert_eq!(raw[1 + 5 * w], 0xab);
            if w == 1 {
                let to_int: unsafe extern "win64" fn(*const u8) -> i32 =
                    transmute(resolve("?to_int_type@", "SAHAEBD@Z"));
                let eof: unsafe extern "win64" fn() -> i32 = transmute(resolve("?eof@", "SAHXZ"));
                let not_eof: unsafe extern "win64" fn(*const i32) -> i32 =
                    transmute(resolve("?not_eof@", "SAHAEBH@Z"));
                assert_eq!(to_int(data), 254);
                data.cast::<i32>().write_unaligned(eof());
                assert_eq!(not_eof(data.cast()), 0);
            } else {
                let value: unsafe extern "win64" fn(*const u16) -> u16 =
                    transmute(resolve("?to_int_type@", &format!("SAGAEB{t}@Z")));
                let eof: unsafe extern "win64" fn() -> u16 = transmute(resolve("?eof@", "SAGXZ"));
                let not_eof: unsafe extern "win64" fn(*const u16) -> u16 =
                    transmute(resolve("?not_eof@", "SAGAEBG@Z"));
                assert_eq!(value(data.cast()), unit);
                assert_eq!(not_eof(data.cast()), unit);
                c.a.store(data, 0, eof());
                assert_eq!(not_eof(data.cast()), 0);
                let compare: unsafe extern "win64" fn(*const u8, *const u8, usize) -> i32 =
                    transmute(resolve("?compare@", &format!("SAHPEB{t}0_K@Z")));
                c.a.store(data, 0, 256);
                c.a.store(data, 1, 1);
                assert_eq!(compare(data, data.add(2), 1), if t == "G" { 1 } else { -1 });
            }
        });
    }
}

#[test]
fn allocator_contract_uses_unit_counts_and_empty_classes_store_no_payload() {
    unsafe {
        exercise(b"", |c, _| {
            let t = c.ty;
            let w = c.a.width;
            let mut storage = [0xd4u8; 8];
            let obj = storage.as_mut_ptr().add(1);
            let empty_copy: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                transmute(c.lookup("??4?$allocator@X@std@@QEAAAEAV01@AEBV01@@Z"));
            let source = [0x2bu8; 8];
            let rhs = source.as_ptr().add(1);
            assert_eq!(empty_copy(obj, rhs), obj);
            assert_eq!(storage, [0xd4u8; 8]);
            if c.a.cow() {
                return;
            }
            // _Allocator_base has a value_type typedef and no data fields.
            // A byte copy here would overwrite the empty base's derived object.
            let assign_base: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                transmute(c.lookup(&format!(
                    "??4?$_Allocator_base@{t}@std@@QEAAAEAU01@AEBU01@@Z"
                )));
            assert_eq!(assign_base(obj, rhs), obj);
            assert_eq!(assign_base(obj, obj), obj);
            assert_eq!(storage, [0xd4u8; 8]);
            let base: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                transmute(c.lookup(&format!(
                    "??0?$_String_val@{t}V?$allocator@{t}@std@@@std@@IEAA@V?$allocator@{t}@1@@Z"
                )));
            assert_eq!(base(obj, obj.add(1)), obj);
            let resolve =
                |name: &str, tail: &str| c.lookup(&format!("{name}?$allocator@{t}@std@@{tail}"));
            let ctor: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                transmute(resolve("??0", "QEAA@XZ"));
            let max: unsafe extern "win64" fn(*const u8) -> usize =
                transmute(resolve("?max_size@", "QEBA_KXZ"));
            let alloc: unsafe extern "win64" fn(*const u8, usize, *const u8) -> *mut u8 =
                transmute(resolve("?allocate@", &format!("QEAAPEA{t}_KPEBX@Z")));
            let free: unsafe extern "win64" fn(*const u8, *mut u8, usize) =
                transmute(resolve("?deallocate@", &format!("QEAAXPEA{t}_K@Z")));
            let construct: unsafe extern "win64" fn(*const u8, *mut u8, *const u8) =
                transmute(resolve("?construct@", &format!("QEAAXPEA{t}AEB{t}@Z")));
            let destroy: unsafe extern "win64" fn(*const u8, *mut u8) =
                transmute(resolve("?destroy@", &format!("QEAAXPEA{t}@Z")));
            let address: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 =
                transmute(resolve("?address@", &format!("QEBAPEA{t}AEA{t}@Z")));
            assert_eq!(ctor(obj), obj);
            assert_eq!(storage, [0xd4u8; 8]);
            assert_eq!(max(obj), u32::MAX as usize / w);
            let p = alloc(obj, 6, null());
            assert!(!p.is_null());
            assert!(crate::heap::size(p.cast()).is_some_and(|size| size >= 6 * w));
            let q = alloc(obj, 0, p);
            assert!(!q.is_null() && q != p);
            free(obj, q, 0);
            c.a.store(obj, 0, 0xba);
            ptr::write_bytes(p, 0xcc, 6 * w);
            construct(obj, p.add(1), obj);
            assert_eq!(address(obj, p.add(1)), p.add(1));
            destroy(obj, p.add(1));
            assert_eq!(c.a.load(p.add(1), 0), 0xba);
            assert_eq!(p.read_unaligned(), 0xcc);
            assert_eq!(p.add(1 + w).read_unaligned(), 0xcc);
            free(obj, p, 6);
        });
    }
}

#[test]
fn concatenation_grows_a_copied_prefix_once_and_preserves_both_inputs() {
    unsafe {
        exercise(&[b'x'; 47], |c, left| {
            let mut rhs = [0xacu8; 42];
            let mut output = [0xacu8; 42];
            let right = rhs.as_mut_ptr().add(1);
            let dst = output.as_mut_ptr().add(1);
            c.initialize(right, b"!");
            let plus: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> *mut u8 =
                transmute(c.free(
                    "H",
                    &format!("YA?AV?$basic_string@{}0@AEBV10@0@Z", c.params()),
                ));
            assert_eq!(plus(dst, left, right), dst);
            // 48 rounds to 63, then 63/3 < 47/2 selects 47 + 47/2.
            assert_eq!(c.a.text(dst).cap(), 70);
            c.a.text(right).release();
            c.check(left, &[b'x'; 47]);
            let mut expected = [b'x'; 48];
            expected[47] = b'!';
            c.check(dst, &expected);
            c.a.text(dst).release();
            for bytes in [rhs, output] {
                assert_eq!(bytes[0], 0xac);
                assert_eq!(bytes[1 + c.a.old.string_size()], 0xac);
            }
        });
    }
}
