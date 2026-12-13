// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c (init_io).
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Writable standard stream objects and their exported pointer cells.
//! MSVCP versions share the CRT's FILEs, never the stream state or filebuf
//! layout. The forwarding inbox DLL and MSVCP140 refer to the same objects.

use super::{
    filebuf, ios, istream, locale::Kind, ostream, stream_ios, BasicIos, SharedStream, StaticOstream,
};
use crate::ucrt::stdio::__acrt_iob_func;

// Reserve space for the largest complete objects. Constructors in earlier
// DLLs use their own shorter vbtable offsets and leave the tail untouched.
#[repr(C, align(16))]
pub(in crate::misc) struct StaticIstream {
    pub(in crate::misc) vbtable: *const i32,
    count: i64,
    vtordisp: u64,
    ios: BasicIos,
}

const MAX_FILE_SIZE: usize = filebuf::size(60);
const _: () = {
    assert!(std::mem::size_of::<StaticIstream>() == 120 + 8);
    assert!(std::mem::size_of::<StaticOstream>() == 112);
    assert!(MAX_FILE_SIZE % 8 == 0);
    assert!(filebuf::size(80) <= MAX_FILE_SIZE && filebuf::size(90) <= MAX_FILE_SIZE);
    assert!(filebuf::size(100) <= MAX_FILE_SIZE && filebuf::size(110) <= MAX_FILE_SIZE);
    assert!(filebuf::size(120) <= MAX_FILE_SIZE && filebuf::size(140) <= MAX_FILE_SIZE);
};

struct Group {
    input: SharedStream<StaticIstream>,
    out: SharedStream<StaticOstream>,
    err: SharedStream<StaticOstream>,
    log: SharedStream<StaticOstream>,
    buffers: [SharedStream<[u64; MAX_FILE_SIZE / 8]>; 4],
    ptrs: [SharedStream<*mut u8>; 4],
}

impl Group {
    const fn new() -> Self {
        // The backing layouts contain only integers and raw pointers. Each
        // stream is constructed at its final address before guest execution.
        unsafe {
            Self {
                input: SharedStream::new(std::mem::zeroed()),
                out: SharedStream::new(std::mem::zeroed()),
                err: SharedStream::new(std::mem::zeroed()),
                log: SharedStream::new(std::mem::zeroed()),
                buffers: [const { SharedStream::new([0; MAX_FILE_SIZE / 8]) }; 4],
                ptrs: [const { SharedStream::new(std::ptr::null_mut()) }; 4],
            }
        }
    }
}

static GROUPS: [[Group; 3]; 7] = [const { [const { Group::new() }; 3] }; 7];

const fn group(version: u32, kind: Kind) -> &'static Group {
    let row = match version {
        60 => 0,
        80 => 1,
        90 => 2,
        100 => 3,
        110 => 4,
        120 => 5,
        140 => 6,
        _ => panic!("unknown MSVCP standard stream layout"),
    };
    let col = match kind {
        Kind::Char => 0,
        Kind::Wide if version != 60 => 1,
        Kind::Wide | Kind::Short => 2,
    };
    &GROUPS[row][col]
}

pub static COUT: &SharedStream<StaticOstream> = &group(140, Kind::Char).out;
pub static CERR: &SharedStream<StaticOstream> = &group(140, Kind::Char).err;
pub(in crate::misc) static STD_CIN: &SharedStream<StaticIstream> = &group(140, Kind::Char).input;
pub(in crate::misc) static STD_CLOG: &SharedStream<StaticOstream> = &group(140, Kind::Char).log;
pub(in crate::misc) static STD_WCIN: &SharedStream<StaticIstream> = &group(140, Kind::Wide).input;
pub(in crate::misc) static STD_WCOUT: &SharedStream<StaticOstream> = &group(140, Kind::Wide).out;
pub(in crate::misc) static STD_WCERR: &SharedStream<StaticOstream> = &group(140, Kind::Wide).err;
pub(in crate::misc) static STD_WCLOG: &SharedStream<StaticOstream> = &group(140, Kind::Wide).log;

pub(in crate::misc) const fn object(version: u32, kind: Kind, which: usize) -> *mut u8 {
    let g = group(version, kind);
    match which {
        0 => g.input.get().cast(),
        1 => g.out.get().cast(),
        2 => g.err.get().cast(),
        3 => g.log.get().cast(),
        _ => panic!("invalid standard stream"),
    }
}

pub(in crate::misc) const fn pointer(version: u32, kind: Kind, which: usize) -> *mut *mut u8 {
    group(version, kind).ptrs[which].get()
}

unsafe fn construct<const V: u32>(kind: Kind) {
    let g = group(V, kind);
    let output = object(V, kind, 1);
    // The eight standard stream slots belong to the narrow and wchar_t
    // objects. VC6 uses unsigned short in place of wchar_t. In later DLLs
    // the compatibility unsigned-short instantiations have their own state.
    let standard = u8::from(V == 60 || kind != Kind::Short);
    for which in [1, 0, 2, 3] {
        let this = object(V, kind, which);
        let fd = [0, 1, 2, 2][which];
        let buf = g.buffers[which].get().cast::<u8>();
        if kind == Kind::Short && V != 60 {
            filebuf::ctor_file::<V, b'G'>(buf.cast(), __acrt_iob_func(fd));
        } else {
            filebuf::init_standard(V, kind != Kind::Char, fd, buf);
        }
        match (V, which, kind) {
            (140, 0, Kind::Char) => istream::char_ctor_init(this, buf.cast(), standard, 0, 1),
            (140, 0, Kind::Wide) => istream::wide_ctor(this, buf.cast(), standard, 1),
            (140, 0, Kind::Short) => istream::short_ctor(this, buf.cast(), standard, 1),
            (140, _, Kind::Char) => ostream::char_ctor(this, buf.cast(), standard, 1),
            (140, _, Kind::Wide) => ostream::wide_ctor(this, buf.cast(), standard, 1),
            (140, _, Kind::Short) => ostream::short_ctor(this, buf.cast(), standard, 1),
            (_, 0, Kind::Char) => istream::legacy::char_ctor::<V>(this, buf.cast(), standard, 1),
            (_, 0, Kind::Wide) => istream::legacy::wide_ctor::<V>(this, buf.cast(), standard, 1),
            (_, 0, Kind::Short) => istream::legacy::short_ctor::<V>(this, buf.cast(), standard, 1),
            (_, _, Kind::Char) => ostream::legacy::char_ctor::<V>(this, buf.cast(), standard, 1),
            (_, _, Kind::Wide) => {
                ostream::legacy::wide_ctor::<V, false>(this, buf.cast(), standard, 1)
            }
            (_, _, Kind::Short) => {
                ostream::legacy::wide_ctor::<V, true>(this, buf.cast(), standard, 1)
            }
        };
        let ios = stream_ios(this);
        if which == 0 || which == 2 {
            ios::set_tie(ios, output.cast());
        }
        if which == 2 {
            if V == 140 {
                ios::set_flags(ios, super::ios_base_flags(ios) | 2);
            } else {
                ios::legacy::setf::<V>(ios, 2);
            }
        }
        pointer(V, kind, which).write_unaligned(this);
    }
}

pub(in crate::misc) fn initialize() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        construct::<60>(Kind::Char);
        construct::<60>(Kind::Short);
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            construct::<80>(kind);
            construct::<90>(kind);
            construct::<100>(kind);
            construct::<110>(kind);
            construct::<120>(kind);
            construct::<140>(kind);
        }
    });
}

pub(super) unsafe fn flush(version: u32, wide: bool) {
    initialize();
    let kind = if wide { Kind::Wide } else { Kind::Char };
    for which in [1, 2, 3] {
        let this = pointer(version, kind, which).read_unaligned();
        if !this.is_null() {
            ostream::legacy::flush(version, this);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ios_rdbuf_get, ios_tie_get, read_field};
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn stream_statics_have_separate_layouts_and_borrow_the_matching_crt_files() {
        initialize();
        let mut objects = HashSet::new();
        let mut buffers = HashSet::new();
        let mut pointers = HashSet::new();
        unsafe {
            for version in [60, 80, 90, 100, 110, 120, 140] {
                let dll = format!("msvcp{version}.dll");
                for (kind, tag, prefix) in [
                    (Kind::Char, "D", ""),
                    (Kind::Wide, "_W", "w"),
                    (Kind::Short, "G", "w"),
                ] {
                    if version == 60 && kind == Kind::Wide {
                        continue;
                    }
                    for (which, name) in ["cin", "cout", "cerr", "clog"].into_iter().enumerate() {
                        let io = if which == 0 { "istream" } else { "ostream" };
                        let class = format!("?$basic_{io}@{tag}U?$char_traits@{tag}@std@@@1@");
                        let symbol = format!("?{prefix}{name}@std@@3V{class}A");
                        let ptr_symbol = format!("?_Ptr_{prefix}{name}@std@@3PEAV{class}EA");
                        let this = object(version, kind, which);
                        let ptr = pointer(version, kind, which);
                        assert_eq!(crate::lookup(&dll, &symbol), Some(this.cast_const().cast()));
                        assert!(objects.insert(this));
                        assert_eq!(this as usize % 8, 0);
                        if version != 60 {
                            assert!(pointers.insert(ptr));
                            assert_eq!(ptr.read_unaligned(), this);
                            assert_eq!(
                                crate::lookup(&dll, &ptr_symbol),
                                Some(ptr.cast_const().cast())
                            );
                        }
                        if version == 140 {
                            assert_eq!(
                                crate::lookup("msvcp_win.dll", &symbol),
                                Some(this.cast_const().cast())
                            );
                            assert_eq!(
                                crate::lookup("msvcp_win.dll", &ptr_symbol),
                                Some(ptr.cast_const().cast())
                            );
                        }
                        let ios = stream_ios(this);
                        let off = 8 + 8 * usize::from(which == 0) + 8 * usize::from(version >= 110);
                        assert_eq!(ios.cast::<u8>(), this.add(off));
                        let buf = ios_rdbuf_get(ios);
                        assert!(!buf.is_null() && buffers.insert(buf));
                        let table = buf.cast::<*const crate::Ptr>().read_unaligned();
                        assert!(!table.is_null() && !table.read_unaligned().0.is_null());
                        let file: *mut crate::ucrt::stdio::FILE =
                            read_field(buf, filebuf::size(version) - 8);
                        assert_eq!(file, __acrt_iob_func([0, 1, 2, 2][which]));
                        let tied = if which == 0 || which == 2 {
                            object(version, kind, 1).cast()
                        } else {
                            std::ptr::null_mut()
                        };
                        assert_eq!(ios_tie_get(ios), tied);
                        let expected = if which == 2 { 0x203 } else { 0x201 };
                        assert_eq!(ios::legacy::flags(version, ios), expected);
                        assert_eq!(ios::legacy::fillch(version, ios, kind), 32);
                        assert_eq!(ios::legacy::precision(version, ios), 6);
                        assert_eq!(ios::legacy::rdstate(version, ios), 0);
                    }
                }
            }
        }
        assert_eq!((objects.len(), buffers.len(), pointers.len()), (80, 80, 72));
    }
}
