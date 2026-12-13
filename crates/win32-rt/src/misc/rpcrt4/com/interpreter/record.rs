//! Pointer-free FC_STRUCT references. Layout and argument flags follow
//! Wine 12.0-rc2 tools/widl/typegen.c, Copyright 2005-2006 Eric Kohl and
//! Robert Shearman, and dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg
//! Turner and 2003-2006 CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{access, read, scalar_layout, set, Format, Result, BAD, UNSUPPORTED};
use std::ptr;

const FC_STRUCT: u8 = 0x15;
const FC_SMFARRAY: u8 = 0x1d;
const FC_EMBEDDED_COMPLEX: u8 = 0x4c;
const FC_END: u8 = 0x5b;
const FC_PAD: u8 = 0x5c;
// ServerAllocSize has three bits counting eight-byte units. Stay within
// the range that WIDL describes completely, without guest allocation.
const MAX_BYTES: usize = 7 * 8;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Value(pub(super) [u64; MAX_BYTES / 8]);

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) struct Record {
    table: usize,
    align: u8,
    bytes: u8,
    fields: [u8; MAX_BYTES],
}

fn width(code: u8) -> Result<usize> {
    let (wire, memory) = scalar_layout(code)?;
    if wire != memory {
        return Err(UNSUPPORTED); // enum16 or pointer-sized integers
    }
    Ok(wire)
}

unsafe fn end(types: &Format, pos: usize) -> Result<bool> {
    match types.get::<u8>(pos)? {
        FC_END => Ok(true),
        FC_PAD if types.get::<u8>(pos + 1)? == FC_END => Ok(true),
        FC_PAD => Err(BAD),
        _ => Ok(false),
    }
}

// The byte array at the end of a GUID is a fixed array, commonly placed
// earlier in the type table. Resolve only that single level of embedding.
unsafe fn array(types: &Format, field: usize) -> Result<(u8, usize)> {
    let [padding, lo, hi] = types.get::<[u8; 3]>(field + 1)?;
    let relative = i16::from_le_bytes([lo, hi]);
    let target = (field + 2).checked_add_signed(relative as isize).ok_or(BAD)?;
    if padding != 0 || types.get::<u8>(target)? != FC_SMFARRAY {
        return Err(UNSUPPORTED);
    }
    let align = types.get::<u8>(target + 1)? as usize + 1;
    let size = types.get::<u16>(target + 2)? as usize;
    let code = types.get::<u8>(target + 4)?;
    let width = width(code)?;
    if size == 0 || size % width != 0 || align != width || !end(types, target + 5)? {
        return Err(BAD);
    }
    Ok((code, size))
}

impl Record {
    pub(super) unsafe fn parse(desc: usize, offset: usize) -> Result<Self> {
        let table = read::<usize>(desc, 64)?; // MIDL_STUB_DESC.pFormatTypes
        let types = Format::new(table)?;
        if types.get::<u8>(offset)? != FC_STRUCT {
            return Err(UNSUPPORTED);
        }
        let align = types.get::<u8>(offset + 1)? as usize + 1;
        let size = types.get::<u16>(offset + 2)? as usize;
        if !matches!(align, 1 | 2 | 4 | 8) || size == 0 || size % align != 0 {
            return Err(BAD);
        }
        if size > MAX_BYTES {
            return Err(UNSUPPORTED);
        }
        let mut cursor = offset + 4;
        let mut used = 0usize;
        let mut strongest = 1;
        let mut fields = [0; MAX_BYTES];
        while !end(&types, cursor)? {
            let code = types.get::<u8>(cursor)?;
            let (item, length) = if code == FC_EMBEDDED_COMPLEX {
                let nested = array(&types, cursor)?;
                cursor += 4;
                nested
            } else {
                cursor += 1;
                (code, width(code)?)
            };
            let width = width(item)?;
            if width > align || used % width != 0 {
                return Err(UNSUPPORTED);
            }
            let end = used.checked_add(length).filter(|&n| n <= size).ok_or(BAD)?;
            for i in (used..end).step_by(width) {
                fields[i] = item;
            }
            strongest = strongest.max(width);
            used = end;
        }
        // All bytes must be accounted for by scalar fields. Do not copy
        // unknown padding, embedded pointers or an unbounded member list.
        if used != size || align != strongest {
            return Err(BAD);
        }
        Ok(Self {
            table,
            align: align as u8,
            bytes: size as u8,
            fields,
        })
    }

    pub(super) fn same_shape(&self, other: &Self) -> bool {
        self.align == other.align && self.bytes == other.bytes && self.fields == other.fields
    }

    pub(super) fn layout(&self) -> (usize, usize) {
        (self.align as usize, self.bytes as usize)
    }

    pub(super) unsafe fn transfer(&self, stub: usize, value: &mut Value, writing: bool) -> Result<()> {
        let (align, size) = self.layout();
        let range = super::super::window(stub, align, size, writing)?;
        access(range.cursor, range.next - range.cursor, writing)?;
        let wire = range.aligned as *mut u8;
        let local = ptr::from_mut(value).cast::<u8>();
        if writing {
            ptr::write_bytes(range.cursor as *mut u8, 0, range.aligned - range.cursor);
            ptr::copy(local, wire, size);
        } else {
            ptr::copy(wire, local, size);
        }
        set(stub, 8, range.next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::Guest;
    use super::super::{call, rpc, Procedure, IN, MAX_PARAMS, OUT, STUB_MARSHAL, STUB_UNMARSHAL};
    use super::*;

    // Win64 HRESULT Method([in] GUID *, [in,out] RECT *, [out] GUID *).
    // The embedded byte[8] has a backward offset from the signed short.
    const TYPES: [u8; 28] = [
        0x1d, 0, 8, 0, 1, 0x5b, 0x15, 3, 16, 0, 8, 6, 6, 0x4c, 0, 0xf1, 0xff, 0x5b, 0x15, 3, 16, 0, 8, 8, 8, 8,
        0x5c, 0x5b,
    ];
    const PROC: [u8; 36] = [
        0x33, 0x64, 3, 0, 40, 0, 32, 0, 36, 0, 4, 4, 0x0a, 1, 8, 0, 6, 0, 0x1a, 1, 16, 0, 18, 0, 0x12, 0x41, 24,
        0, 6, 0, 0x70, 0, 32, 0, 8, 0,
    ];
    const GUID: [u8; 16] = [0x34, 0x56, 0x78, 0x9a, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    const NEW_GUID: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    const RECT: [i32; 4] = [-300, -15, 500, 400];
    const NEW_RECT: [i32; 4] = [-100, -25, 1000, 800];

    fn descriptor(types: usize) -> [u64; 10] {
        let mut desc = [0; 10];
        desc[8] = types as u64;
        desc[9] = 0x50002u64 << 32;
        desc
    }

    #[test]
    fn record_descriptors_require_exact_lengths_alignment_and_nonpointer_members() {
        unsafe {
            let mut types = TYPES;
            let desc = descriptor(types.as_mut_ptr() as usize);
            let desc = desc.as_ptr() as usize;
            let parse = || Procedure::parse(desc, PROC.as_ptr() as usize, 0);
            let proc = parse().unwrap();
            let slots = [Value::default(); MAX_PARAMS];
            assert_eq!(proc.wire_size(0, IN, &slots), Ok(32));
            assert_eq!(proc.wire_size(1, OUT, &slots), Ok(39)); // initial alignment
            assert_eq!(proc.native_size(2), Ok(16));

            for (offset, value, error) in [
                (0, 0x1b, UNSUPPORTED), // conformant array
                (4, 0x36, UNSUPPORTED), // pointer in nested array
                (8, 17, BAD),
                (14, 1, UNSUPPORTED), // memory padding
                (15, 0x80, BAD),      // offset before type table
                (19, 7, BAD),
                (22, 0x36, UNSUPPORTED), // FC_POINTER
                (22, 0x0d, UNSUPPORTED), // enum16 has different wire and native widths
                (22, 0x3d, UNSUPPORTED), // FC_STRUCTPAD1
                (26, 8, BAD),            // overrun declared record
                (27, 8, BAD),            // missing terminator
            ] {
                types[offset] = value;
                assert_eq!(parse().err(), Some(error), "offset {offset}, value {value:#x}");
                types[offset] = TYPES[offset];
            }
            types[22] = 9; // same width, different field type after publication
            assert_eq!(proc.validate_records(), Err(BAD));
            assert!(!proc.compatible(&parse().unwrap()));
            types[22] = 8;
            assert_eq!(types, TYPES);
            assert_eq!(proc.validate_records(), Ok(()));
            let mut short_alloc = PROC;
            short_alloc[25] = 0x21; // eight bytes for a sixteen-byte [out]
            assert_eq!(
                Procedure::parse(desc, short_alloc.as_ptr() as usize, 0).err(),
                Some(BAD)
            );
            let short = crate::heap::alloc(27, true);
            assert!(!short.is_null());
            ptr::copy_nonoverlapping(TYPES.as_ptr(), short.cast(), 27);
            let truncated = descriptor(short as usize);
            assert_eq!(Record::parse(truncated.as_ptr() as usize, 18).err(), Some(BAD));
            assert!(crate::heap::free(short));
        }
    }

    const FOREIGN: usize = 1;
    const SHORT_REPLY: usize = 2;
    const SHORT_REQUEST: usize = 3;
    const CHANGED_TABLE: usize = 4;
    const SHORT_INPUT: usize = 5;

    unsafe fn switch_endian(msg: usize, reply: bool) {
        let wire = read::<usize>(msg, 16).unwrap();
        let (guid, rect) = if reply { (wire + 16, wire) } else { (wire, wire + 16) };
        for word in [guid, rect, rect + 4, rect + 8, rect + 12] {
            set(word, 0, read::<u32>(word, 0).unwrap().swap_bytes());
        }
        for half in [guid + 4, guid + 6] {
            set(half, 0, read::<u16>(half, 0).unwrap().swap_bytes());
        }
        if reply {
            set(wire, 32, read::<u32>(wire, 32).unwrap().swap_bytes());
        }
        set(msg, 8, 0u32);
    }

    unsafe fn callback(target: u64, this: u64, b: u64, c: u64, d: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let object = this as usize;
        let msg = b as usize;
        let refs = read::<usize>(object, 8).unwrap();
        match target & 4095 {
            0x10 | 0x20 => {
                let next = if target & 4095 == 0x10 { refs + 1 } else { refs - 1 };
                set(object, 8, next);
                next as u64
            }
            0x30 => {
                let client = read::<u32>(msg, 28) == Ok(0x8003);
                assert_eq!(read::<u32>(msg, 24), Ok(if client { 32 } else { 36 }));
                set(msg, 16, read::<usize>(object, if client { 16 } else { 24 }).unwrap());
                if client && read::<usize>(object, 48) == Ok(CHANGED_TABLE) {
                    set(read::<usize>(object, 56).unwrap(), 22, 9u8);
                }
                0
            }
            0x40 => {
                let mode = read::<usize>(object, 48).unwrap();
                let stub = read::<usize>(object, 32).unwrap();
                set(c as usize, 0, 0u32);
                set(msg, 28, 3u32);
                if mode == FOREIGN {
                    switch_endian(msg, false);
                } else if mode == SHORT_REQUEST {
                    set(msg, 24, 31u32);
                }
                let mut phase = u32::MAX;
                let result = call(stub as *mut _, object as *mut _, msg as *mut _, &mut phase);
                if mode == SHORT_REQUEST {
                    assert_eq!((result, phase), (Err(BAD), STUB_UNMARSHAL));
                    return rpc::NdrProxyErrorHandler(BAD as u32) as u64;
                }
                assert_eq!((result, phase), (Ok(0), STUB_MARSHAL));
                if mode == FOREIGN {
                    switch_endian(msg, true);
                } else if mode == SHORT_REPLY {
                    set(msg, 24, 35u32);
                }
                0
            }
            0x50 => {
                set(object, 40, read::<usize>(object, 40).unwrap() + 1);
                0
            }
            0x60 => {
                set(msg, 0, 3u32);
                set(c as usize, 0, 0usize);
                0
            }
            0x80 => {
                assert_eq!(refs, 2);
                assert_eq!(read::<[u8; 16]>(b as usize, 0), Ok(GUID));
                assert_eq!(read::<[i32; 4]>(c as usize, 0), Ok(RECT));
                assert_eq!(read::<[u8; 16]>(d as usize, 0), Ok([0; 16]));
                set(c as usize, 0, NEW_RECT);
                set(d as usize, 0, NEW_GUID);
                set(object, 16, read::<usize>(object, 16).unwrap() + 1);
                0xdead_beef_8000_4005
            }
            _ => panic!("unexpected record callback {target:#x}"),
        }
    }

    #[test]
    fn guid_and_rect_roundtrip_through_client_channel_and_server() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let table: [usize; 7] = std::array::from_fn(|slot| guest.code + slot * 16);
            let methods = [0, table[1], table[2], guest.code + 0x80];
            let short = crate::heap::alloc(15, true);
            assert!(!short.is_null());
            for mode in 0..=SHORT_INPUT {
                let mut types = TYPES;
                let desc = descriptor(types.as_mut_ptr() as usize);
                let offsets = [0u16; 4];
                let info = [
                    desc.as_ptr() as usize,
                    0,
                    PROC.as_ptr() as usize,
                    offsets.as_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                ];
                let header = [GUID.as_ptr() as usize, info.as_ptr() as usize, 4, 0, 0];
                let mut server = [methods.as_ptr() as usize, 1, 0];
                let mut stub = [
                    header.as_ptr().add(4) as usize,
                    1,
                    server.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                ];
                let mut request = [0u64; 4];
                let mut reply = [0u64; 5];
                let mut channel = [
                    table.as_ptr() as usize,
                    1,
                    request.as_mut_ptr() as usize,
                    reply.as_mut_ptr() as usize,
                    stub.as_mut_ptr() as usize,
                    0,
                    mode,
                    desc[8] as usize,
                ];
                let mut iface = [0usize; 9];
                iface[2] = header[0];
                iface[8] = channel.as_mut_ptr() as usize;
                let mut rect = [0x5au8; 18];
                let mut out = [0x5au8; 18];
                set(rect.as_mut_ptr() as usize, 1, RECT);
                let args = [
                    iface.as_mut_ptr() as u64,
                    if mode == SHORT_INPUT {
                        short as u64
                    } else {
                        GUID.as_ptr() as u64
                    },
                    rect.as_mut_ptr().add(1) as u64,
                    out.as_mut_ptr().add(1) as u64,
                ];
                let result = rpc::NdrpClientCall2(desc.as_ptr().cast(), PROC.as_ptr(), args.as_ptr(), 1);
                let success = mode <= FOREIGN;
                let expected = if success {
                    0x8000_4005u32 as i32
                } else {
                    rpc::NdrProxyErrorHandler(BAD as u32)
                };
                assert_eq!(result as i32, expected, "mode {mode}");
                let value = read::<[i32; 4]>(rect.as_ptr() as usize, 1);
                assert_eq!(value, Ok(if success { NEW_RECT } else { RECT }));
                let expected = if success {
                    NEW_GUID
                } else if mode == SHORT_INPUT {
                    [0x5a; 16]
                } else {
                    [0; 16]
                };
                assert_eq!(out[1..17], expected);
                assert_eq!([out[0], out[17], rect[0], rect[17]], [0x5a; 4]);
                assert_eq!((channel[1], server[1]), (1, 1));
                assert_eq!(
                    (server[2], channel[5]),
                    ((mode <= SHORT_REPLY) as usize, (mode != SHORT_INPUT) as usize)
                );
            }
            assert!(crate::heap::free(short));
        }
    }
}
