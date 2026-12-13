//! In-memory MAPI notification blocks. ABI from Wine 12.0-rc2
//! include/{mapiutil,mapidefs}.h and dlls/{mapi32,mapistub}/*.spec.
//! The exports are stubs there. The packed layout follows the related
//! ScCountProps / ScCopyProps / ScRelocProps in dlls/mapi32/prop.c.
//! Copyright 1998 Justin Bradford, 2004 Jon Griffiths, 2009 Owen Rudge
//! for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::validation::{readable, string_bytes, writable};
use super::*;
use std::mem::MaybeUninit;

// Win64 NOTIFICATION contains two DWORDs and an 80-byte union. Its largest
// arm is TABLE_NOTIFICATION (two SPropValues, SRow and explicit padding).
pub(super) const RECORD_SIZE: usize = 88;
const PROP_SIZE: usize = size_of::<SPropValue>();
const INVALID: SCODE = MAPI_E_INVALID_PARAMETER;
type Checked<T> = Result<T, SCODE>;

#[derive(Clone, Copy)]
struct Block {
    address: usize,
    offset: usize,
}

impl Block {
    // Only applied to fields or array elements in a previously checked span.
    fn at(self, index: usize) -> Self {
        Self {
            address: self.address + index,
            offset: self.offset + index,
        }
    }

    unsafe fn word(self, index: usize) -> ULONG {
        ((self.address + index) as *const ULONG).read_unaligned()
    }
}

enum Action {
    Count,
    // Stage the complete copy before writing to a possibly overlapping
    // destination. Preserve the caller's raw union and padding bytes.
    Copy {
        dst: usize,
        data: Vec<MaybeUninit<u8>>,
        // Captured notifications are owned by their final Rust buffer.
        // Record non-null pointer offsets until its address is stable.
        fixups: Vec<usize>,
    },
    // Old addresses may be wholly unmapped. Inspect only the relocated
    // image and defer all pointer updates until the walk has succeeded.
    Relocate {
        old: usize,
        new: usize,
        root: usize,
        fixed: usize,
        extent: usize,
        patches: Vec<(usize, usize)>,
    },
}

struct Layout {
    action: Action,
    total: usize,
}

impl Layout {
    unsafe fn block(&mut self, address: usize, size: usize) -> Checked<Block> {
        let offset = self.total;
        self.total = offset
            .checked_add(size)
            .filter(|&v| v <= u32::MAX as usize)
            .ok_or(INVALID)?;
        if !readable(address, size) {
            return Err(INVALID);
        }
        match &mut self.action {
            Action::Count => (),
            Action::Copy { data, .. } => {
                data.try_reserve(size)
                    .map_err(|_| MAPI_E_NOT_ENOUGH_MEMORY)?;
                data.resize(self.total, MaybeUninit::uninit());
                ptr::copy_nonoverlapping(
                    address as *const MaybeUninit<u8>,
                    data.as_mut_ptr().add(offset),
                    size,
                );
            }
            Action::Relocate {
                root,
                fixed,
                extent,
                ..
            } => {
                let start = address.checked_sub(*root).ok_or(INVALID)?;
                if offset != 0 && start < *fixed {
                    return Err(INVALID);
                }
                *extent = (*extent).max(start.checked_add(size).ok_or(INVALID)?);
            }
        }
        Ok(Block { address, offset })
    }

    unsafe fn pointer(&self, parent: Block, field: usize) -> Checked<usize> {
        let raw = ((parent.address + field) as *const usize).read_unaligned();
        if raw != 0 {
            if let Action::Relocate { old, new, .. } = &self.action {
                let delta = raw.checked_sub(*old).ok_or(INVALID)?;
                if delta > u32::MAX as usize {
                    return Err(INVALID);
                }
                return new.checked_add(delta).ok_or(INVALID);
            }
        }
        Ok(raw)
    }

    unsafe fn link(
        &mut self,
        parent: Block,
        field: usize,
        source: usize,
        size: usize,
    ) -> Checked<Block> {
        let child = if size == 0 {
            Block {
                address: 0,
                offset: 0,
            }
        } else {
            self.block(source, size)?
        };
        match &mut self.action {
            Action::Count => (),
            Action::Copy { dst, data, fixups } => {
                let ptr = if size == 0 {
                    0
                } else {
                    dst.checked_add(child.offset).ok_or(INVALID)?
                };
                let index = parent.offset + field;
                if *dst == 0 && size != 0 {
                    fixups
                        .try_reserve(1)
                        .map_err(|_| MAPI_E_NOT_ENOUGH_MEMORY)?;
                    fixups.push(index);
                }
                debug_assert!(index + 8 <= data.len());
                data.as_mut_ptr()
                    .add(index)
                    .cast::<usize>()
                    .write_unaligned(ptr);
            }
            Action::Relocate { patches, .. } => {
                patches
                    .try_reserve(1)
                    .map_err(|_| MAPI_E_NOT_ENOUGH_MEMORY)?;
                patches.push((parent.address + field, child.address));
            }
        }
        Ok(child)
    }

    unsafe fn array(
        &mut self,
        parent: Block,
        count_at: usize,
        pointer_at: usize,
        stride: usize,
    ) -> Checked<(Block, usize)> {
        let count = parent.word(count_at) as usize;
        let address = if count == 0 {
            0
        } else {
            self.pointer(parent, pointer_at)?
        };
        let child = self.link(parent, pointer_at, address, count * stride)?;
        Ok((child, count))
    }

    unsafe fn text(
        &mut self,
        parent: Block,
        field: usize,
        wide: bool,
        optional: bool,
    ) -> Checked<()> {
        let address = self.pointer(parent, field)?;
        if address == 0 && optional {
            return Ok(());
        }
        let size = string_bytes(address, wide).ok_or(INVALID)?;
        self.link(parent, field, address, size)?;
        Ok(())
    }

    unsafe fn property(&mut self, block: Block) -> Checked<ULONG> {
        let ty = prop_type(block.word(0));
        let value = block.at(8);
        match ty {
            PT_UNSPECIFIED | PT_NULL | PT_I2 | PT_LONG | PT_R4 | PT_DOUBLE | PT_CURRENCY
            | PT_APPTIME | PT_ERROR | PT_BOOLEAN | PT_OBJECT | PT_I8 | PT_SYSTIME => (),
            PT_STRING8 | PT_UNICODE => self.text(value, 0, ty == PT_UNICODE, false)?,
            PT_CLSID => {
                let address = self.pointer(value, 0)?;
                self.link(value, 0, address, 16)?;
            }
            PT_BINARY => {
                self.array(value, 0, 8, 1)?;
            }
            _ => {
                let stride = match ty {
                    PT_MV_I2 => 2,
                    PT_MV_LONG | PT_MV_R4 => 4,
                    PT_MV_DOUBLE | PT_MV_I8 | PT_MV_SYSTIME | PT_MV_CURRENCY | PT_MV_APPTIME
                    | PT_MV_STRING8 | PT_MV_UNICODE => 8,
                    PT_MV_BINARY | PT_MV_CLSID => 16,
                    _ => return Err(INVALID),
                };
                let (array, count) = self.array(value, 0, 8, stride)?;
                if matches!(ty, PT_MV_STRING8 | PT_MV_UNICODE | PT_MV_BINARY) {
                    for i in 0..count {
                        let element = array.at(i * stride);
                        if ty == PT_MV_BINARY {
                            self.array(element, 0, 8, 1)?;
                        } else {
                            self.text(element, 0, ty == PT_MV_UNICODE, false)?;
                        }
                    }
                }
            }
        }
        Ok(ty)
    }

    unsafe fn properties(
        &mut self,
        block: Block,
        count_at: usize,
        pointer_at: usize,
    ) -> Checked<()> {
        let (props, count) = self.array(block, count_at, pointer_at, PROP_SIZE)?;
        for i in 0..count {
            self.property(props.at(i * PROP_SIZE))?;
        }
        Ok(())
    }

    unsafe fn notification(&mut self, record: Block) -> Checked<()> {
        let body = record.at(8);
        match record.word(0) {
            1 => {
                // ERROR_NOTIFICATION
                self.array(body, 0, 8, 1)?;
                let address = self.pointer(body, 24)?;
                if address != 0 {
                    let err = self.link(body, 24, address, 32)?;
                    let wide = body.word(20) & MAPI_UNICODE != 0;
                    self.text(err, 8, wide, true)?;
                    self.text(err, 16, wide, true)?;
                }
            }
            2 => {
                // NEWMAIL_NOTIFICATION
                self.array(body, 0, 8, 1)?;
                self.array(body, 16, 24, 1)?;
                self.text(body, 40, body.word(32) & MAPI_UNICODE != 0, true)?;
            }
            event @ (4 | 8 | 16 | 32 | 64 | 128) => {
                // OBJECT_NOTIFICATION
                self.array(body, 0, 8, 1)?;
                self.array(body, 20, 24, 1)?;
                // Only fnevObjectMoved and fnevObjectCopied define the
                // two old identities. Do not follow inactive union data.
                if matches!(event, 32 | 64) {
                    self.array(body, 32, 40, 1)?;
                    self.array(body, 48, 56, 1)?;
                }
                let tags = self.pointer(body, 64)?;
                if tags != 0 {
                    if !readable(tags, 4) {
                        return Err(INVALID);
                    }
                    let count = (tags as *const ULONG).read_unaligned() as usize;
                    self.link(body, 64, tags, 4 + 4 * count)?;
                }
            }
            256 => {
                // TABLE_NOTIFICATION
                match body.word(0) {
                    3 | 5 => {
                        // TABLE_ROW_ADDED / TABLE_ROW_MODIFIED
                        self.property(body.at(8))?;
                        // The first row has PR_NULL for propPrior. A
                        // zero tag is not a valid predecessor marker.
                        if body.word(32) == 0 {
                            return Err(INVALID);
                        }
                        self.property(body.at(32))?;
                    }
                    4 => {
                        self.property(body.at(8))?;
                    } // TABLE_ROW_DELETED
                    1 | 2 | 6..=9 => (),
                    _ => return Err(INVALID),
                }
                // All table events have an SRow. Events with no row data
                // supply zero values and a null property pointer.
                self.properties(body, 60, 64)?;
            }
            512 => {
                // STATUS_OBJECT_NOTIFICATION
                self.array(body, 0, 8, 1)?;
                self.properties(body, 16, 24)?;
            }
            0x8000_0000 => {
                self.array(body, 4, 8, 1)?;
            } // EXTENDED_NOTIFICATION
            0x4000_0000 => {
                log::warn!(
                    "MAPI Sc*Notifications: fnevReservedForMapi has no public payload layout"
                );
                return Err(INVALID);
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }

    unsafe fn commit(self, count: *mut ULONG) -> Checked<()> {
        match self.action {
            Action::Count => (),
            Action::Copy { dst, data, .. } => {
                if !writable(dst, self.total) {
                    return Err(INVALID);
                }
                ptr::copy_nonoverlapping(data.as_ptr(), dst as *mut MaybeUninit<u8>, self.total);
            }
            Action::Relocate {
                root,
                extent,
                patches,
                ..
            } => {
                if extent > self.total || !writable(root, self.total) {
                    return Err(INVALID);
                }
                for (field, value) in patches {
                    (field as *mut usize).write_unaligned(value);
                }
            }
        }
        if !count.is_null() {
            count.write_unaligned(self.total as u32);
        }
        Ok(())
    }
}

// Restrictions contain the same scalar and multi-valued property graphs.
pub(super) unsafe fn property_type(address: usize) -> Option<ULONG> {
    let mut layout = Layout {
        action: Action::Count,
        total: 0,
    };
    let property = layout.block(address, PROP_SIZE).ok()?;
    layout.property(property).ok()
}

unsafe fn walk(n: INT, input: *const u8, action: Action) -> Checked<Layout> {
    if n < 0 || input.is_null() {
        return Err(INVALID);
    }
    let mut layout = Layout { action, total: 0 };
    let root = layout.block(input as usize, n as usize * RECORD_SIZE)?;
    for i in 0..n as usize {
        layout.notification(root.at(i * RECORD_SIZE))?;
    }
    Ok(layout)
}

unsafe fn visit(n: INT, input: *const u8, count: *mut ULONG, action: Action) -> Checked<()> {
    if !count.is_null() && !writable(count as usize, 4) {
        return Err(INVALID);
    }
    walk(n, input, action)?.commit(count)
}

// IMAPIAdviseSink::OnNotify data is valid only for the call. Reuse the
// checked one-pass copy for callbacks that must run on the creator thread.
pub(super) unsafe fn snapshot(n: ULONG, input: *const u8) -> Checked<Vec<MaybeUninit<u8>>> {
    if n == 0 || n > INT::MAX as ULONG {
        return Err(INVALID);
    }
    let action = Action::Copy {
        dst: 0,
        data: Vec::new(),
        fixups: Vec::new(),
    };
    let Action::Copy {
        mut data, fixups, ..
    } = walk(n as INT, input, action)?.action
    else {
        return Err(INVALID);
    };
    let base = data.as_mut_ptr();
    for index in fixups {
        let field = base.add(index).cast::<usize>();
        field.write_unaligned(base as usize + field.read_unaligned());
    }
    Ok(data)
}

pub(crate) unsafe extern "win64" fn ScCountNotifications(
    n: INT,
    input: *const u8,
    count: *mut ULONG,
) -> SCODE {
    if n == 0 {
        return INVALID;
    }
    visit(n, input, count, Action::Count).map_or_else(|e| e, |()| S_OK)
}

pub(crate) unsafe extern "win64" fn ScCopyNotifications(
    n: INT,
    input: *const u8,
    dst: LPVOID,
    count: *mut ULONG,
) -> SCODE {
    if dst.is_null() {
        return INVALID;
    }
    // ScCopyNotifications with a null pcb validates without copying.
    if count.is_null() {
        return visit(n, input, count, Action::Count).map_or_else(|e| e, |()| S_OK);
    }
    let action = Action::Copy {
        dst: dst as usize,
        data: Vec::new(),
        fixups: Vec::new(),
    };
    visit(n, input, count, action).map_or_else(|e| e, |()| S_OK)
}

pub(crate) unsafe extern "win64" fn ScRelocNotifications(
    n: INT,
    input: *mut u8,
    old: LPVOID,
    new: LPVOID,
    count: *mut ULONG,
) -> SCODE {
    if old.is_null() || new.is_null() || n < 0 {
        return INVALID;
    }
    let action = Action::Relocate {
        old: old as usize,
        new: new as usize,
        root: input as usize,
        fixed: n as usize * RECORD_SIZE,
        extent: 0,
        patches: Vec::new(),
    };
    visit(n, input, count, action).map_or_else(|e| e, |()| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Count = unsafe extern "win64" fn(INT, *const u8, *mut ULONG) -> SCODE;
    type CopyBlock = unsafe extern "win64" fn(INT, *const u8, LPVOID, *mut ULONG) -> SCODE;
    type Relocate = unsafe extern "win64" fn(INT, *mut u8, LPVOID, LPVOID, *mut ULONG) -> SCODE;

    fn bindings(dll: &str) -> (Count, CopyBlock, Relocate) {
        let bind = |name: &str, slot: u16, entry: *const ()| {
            let actual = crate::lookup(dll, name).unwrap();
            assert_eq!(actual, entry);
            assert_eq!(Some(actual), crate::lookup_ordinal(dll, slot));
            actual
        };
        unsafe {
            (
                std::mem::transmute::<*const (), Count>(bind(
                    "ScCountNotifications@12",
                    164,
                    ScCountNotifications as Count as *const (),
                )),
                std::mem::transmute::<*const (), CopyBlock>(bind(
                    "ScCopyNotifications@16",
                    165,
                    ScCopyNotifications as CopyBlock as *const (),
                )),
                std::mem::transmute::<*const (), Relocate>(bind(
                    "ScRelocNotifications@20",
                    166,
                    ScRelocNotifications as Relocate as *const (),
                )),
            )
        }
    }

    fn word(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn address(buf: &mut [u8], offset: usize, value: usize) {
        buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn read(buf: &[u8], offset: usize) -> usize {
        usize::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
    }

    fn binary(buf: &mut [u8], offset: usize, data: &[u8]) {
        word(buf, offset, data.len() as u32);
        address(buf, offset + 8, data.as_ptr() as usize);
    }

    // Relocate from a stale copy whose data has been deliberately overwritten.
    // Check both versions, unaligned output slots and guard bytes on both sides.
    unsafe fn roundtrip(input: &[u8], expected: usize, verify: impl Fn(&[u8])) {
        let n = (input.len() / RECORD_SIZE) as i32;
        for dll in ["mapi32.dll", "mapistub.dll"] {
            let (count, copy, relocate) = bindings(dll);
            let mut bytes = [0xa5u8; 6];
            let size = bytes.as_mut_ptr().add(1).cast::<ULONG>();
            assert_eq!(count(n, input.as_ptr(), size), S_OK);
            assert_eq!(size.read_unaligned() as usize, expected);
            let mut source = vec![0xedu8; expected + 2];
            let mut dest = vec![0xbbu8; expected + 2];
            let old = source.as_mut_ptr().add(1);
            let new = dest.as_mut_ptr().add(1);
            size.write_unaligned(0);
            assert_eq!(copy(n, input.as_ptr(), old.cast(), size), S_OK);
            assert_eq!(size.read_unaligned() as usize, expected);
            assert_eq!((source[0], source[expected + 1]), (0xed, 0xed));
            verify(&source[1..=expected]);
            dest[1..=expected].copy_from_slice(&source[1..=expected]);
            source[1..=expected].fill(0xff);
            size.write_unaligned(0);
            assert_eq!(relocate(n, new, old.cast(), new.cast(), size), S_OK);
            assert_eq!(size.read_unaligned() as usize, expected);
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            assert_eq!((dest[0], dest[expected + 1]), (0xbb, 0xbb));
            verify(&dest[1..=expected]);
        }
    }

    #[test]
    fn message_error_object_and_extended_data_form_one_self_contained_block() {
        const FIXED: usize = 4 * RECORD_SIZE;
        let mut raw = [0u8; FIXED + 1];
        let input = &mut raw[1..];
        let entry = [1u8, 2, 3];
        let parent = [4u8, 5];
        let class = [65u16, 0];
        let mut error = [0u8; 32];
        address(&mut error, 8, b"bad\0".as_ptr() as usize);
        address(&mut error, 16, b"app\0".as_ptr() as usize);
        let tags = [2u32, 0x3001_001f, 0x3002_0003];
        word(input, 0, 2);
        binary(input, 8, &entry);
        binary(input, 24, &parent);
        word(input, 40, MAPI_UNICODE);
        address(input, 48, class.as_ptr() as usize);
        let err = &mut input[RECORD_SIZE..];
        word(err, 0, 1);
        binary(err, 8, &entry);
        address(err, 32, error.as_ptr() as usize);
        let obj = &mut input[2 * RECORD_SIZE..];
        word(obj, 0, 64);
        binary(obj, 8, &entry);
        word(obj, 28, 2);
        address(obj, 32, parent.as_ptr() as usize);
        binary(obj, 40, &entry[..1]);
        binary(obj, 56, &parent);
        address(obj, 72, tags.as_ptr() as usize);
        let ext = &mut input[3 * RECORD_SIZE..];
        word(ext, 0, 0x8000_0000);
        word(ext, 12, 5);
        address(ext, 16, b"x\0abc".as_ptr() as usize);
        unsafe {
            roundtrip(input, FIXED + 9 + 43 + 20 + 5, |packed| {
                let base = packed.as_ptr() as usize;
                assert_eq!(read(packed, 16), base + FIXED);
                assert_eq!(read(packed, 32), base + FIXED + 3);
                assert_eq!(read(packed, 48), base + FIXED + 5);
                assert_eq!(&packed[FIXED..FIXED + 9], &[1, 2, 3, 4, 5, 65, 0, 0, 0]);
                let error_offset = read(packed, RECORD_SIZE + 32) - base;
                assert_eq!(error_offset, FIXED + 12);
                assert_eq!(read(packed, error_offset + 8), base + error_offset + 32);
                assert_eq!(read(packed, error_offset + 16), base + error_offset + 36);
                assert_eq!(&packed[error_offset + 32..error_offset + 40], b"bad\0app\0");
                let tags = read(packed, 2 * RECORD_SIZE + 72) - base;
                assert_eq!(tags, FIXED + 60);
                assert_eq!(&packed[tags..tags + 4], &2u32.to_le_bytes());
                let ext = read(packed, 3 * RECORD_SIZE + 16) - base;
                assert_eq!(&packed[ext..], b"x\0abc");
            });
        }
    }

    #[test]
    fn table_and_status_arrays_rebase_nested_properties() {
        const FIXED: usize = 2 * RECORD_SIZE;
        let a = [6u8, 7, 8];
        let b = [9u8, 10];
        let mut bins = [0u8; 32];
        binary(&mut bins, 0, &a);
        binary(&mut bins, 16, &b);
        let strings = [b"a\0".as_ptr(), b"bc\0".as_ptr()];
        let guid = [0xabu8; 16];
        let mut row = [0u8; 3 * PROP_SIZE];
        word(&mut row, 0, PT_MV_STRING8);
        word(&mut row, 8, 2);
        address(&mut row, 16, strings.as_ptr() as usize);
        word(&mut row, 24, PT_MV_BINARY);
        word(&mut row, 32, 2);
        address(&mut row, 40, bins.as_ptr() as usize);
        word(&mut row, 48, PT_CLSID);
        address(&mut row, 56, guid.as_ptr() as usize);
        let mut input = [0u8; FIXED];
        word(&mut input, 0, 256);
        word(&mut input, 8, 3);
        word(&mut input, 16, PT_BINARY);
        binary(&mut input, 24, &a);
        word(&mut input, 40, PT_STRING8);
        address(&mut input, 48, strings[0] as usize);
        word(&mut input, 68, 3);
        address(&mut input, 72, row.as_ptr() as usize);
        let ints = [-1i64, 42];
        let mut property = [0u8; PROP_SIZE];
        word(&mut property, 0, PT_MV_I8);
        word(&mut property, 8, 2);
        address(&mut property, 16, ints.as_ptr() as usize);
        let status = &mut input[RECORD_SIZE..];
        word(status, 0, 512);
        binary(status, 8, &b);
        word(status, 24, 1);
        address(status, 32, property.as_ptr() as usize);
        unsafe {
            roundtrip(
                &input,
                FIXED + 5 + 72 + 21 + 37 + 16 + 2 + 24 + 16,
                |packed| {
                    let base = packed.as_ptr() as usize;
                    let row = read(packed, 72) - base;
                    assert_eq!(row, FIXED + 5);
                    let strings = read(packed, row + 16) - base;
                    assert_eq!(strings, row + 72);
                    assert_eq!(read(packed, strings), base + strings + 16);
                    assert_eq!(read(packed, strings + 8), base + strings + 18);
                    assert_eq!(&packed[strings + 16..strings + 21], b"a\0bc\0");
                    let binary = read(packed, row + 40) - base;
                    assert_eq!(read(packed, binary + 8), base + binary + 32);
                    assert_eq!(read(packed, binary + 24), base + binary + 35);
                    assert_eq!(&packed[binary + 32..binary + 37], &[6, 7, 8, 9, 10]);
                    let clsid = read(packed, row + 56) - base;
                    assert_eq!(&packed[clsid..clsid + 16], &guid);
                    let status = read(packed, RECORD_SIZE + 32) - base;
                    let numbers = read(packed, status + 16) - base;
                    assert_eq!(&packed[numbers..numbers + 8], &(-1i64).to_le_bytes());
                    assert_eq!(&packed[numbers + 8..], &42i64.to_le_bytes());
                },
            );
        }
    }

    #[test]
    fn only_active_object_fields_are_followed_and_first_rows_use_pr_null() {
        let mut object = [0u8; RECORD_SIZE];
        word(&mut object, 40, 1);
        address(&mut object, 48, 1);
        let mut size = 0;
        unsafe {
            for event in [4, 8, 16, 128] {
                word(&mut object, 0, event);
                assert_eq!(ScCountNotifications(1, object.as_ptr(), &mut size), S_OK);
                assert_eq!(size, RECORD_SIZE as u32);
            }
            for event in [32, 64] {
                word(&mut object, 0, event);
                assert_eq!(ScCountNotifications(1, object.as_ptr(), &mut size), INVALID);
            }
            let mut table = [0u8; RECORD_SIZE];
            word(&mut table, 0, 256);
            word(&mut table, 8, 3);
            word(&mut table, 16, 0x0ff6_0102);
            assert_eq!(ScCountNotifications(1, table.as_ptr(), &mut size), INVALID);
            word(&mut table, 40, PT_NULL);
            assert_eq!(ScCountNotifications(1, table.as_ptr(), &mut size), S_OK);
            assert_eq!(size, RECORD_SIZE as u32);
        }
    }

    #[test]
    fn invalid_payloads_fail_without_partial_writes() {
        unsafe {
            let (count, copy, reloc) = bindings("mapi32.dll");
            let mut input = [0u8; RECORD_SIZE * 2];
            word(&mut input, 0, 2);
            word(&mut input, RECORD_SIZE, 0x4000_0000);
            let mut out = [0xcdu8; RECORD_SIZE * 2 + 8];
            let dst = out.as_mut_ptr();
            let mut size = 0xcccc_cccc;
            assert_eq!(count(-1, input.as_ptr(), &mut size), INVALID);
            assert_eq!(count(i32::MAX, input.as_ptr(), &mut size), INVALID);
            assert_eq!(count(1, ptr::null(), &mut size), INVALID);
            assert_eq!(copy(2, input.as_ptr(), dst.cast(), &mut size), INVALID);
            word(&mut input, RECORD_SIZE, 512);
            word(&mut input, RECORD_SIZE + 24, 1);
            assert_eq!(copy(2, input.as_ptr(), dst.cast(), &mut size), INVALID);
            assert_eq!(out, [0xcd; RECORD_SIZE * 2 + 8]);
            assert_eq!(size, 0xcccc_cccc);
            let bytes = [0x72u8, 0x23];
            binary(&mut input, 8, &bytes);
            binary(&mut input, 24, &bytes);
            assert_eq!(copy(1, input.as_ptr(), dst.cast(), ptr::null_mut()), S_OK);
            assert_eq!(out, [0xcd; RECORD_SIZE * 2 + 8]);
            assert_eq!(copy(1, input.as_ptr(), dst.cast(), &mut size), S_OK);
            let old = dst as usize;
            let mut moved = out;
            address(&mut moved, 32, old - 1);
            let before = moved;
            let new = moved.as_mut_ptr();
            assert_eq!(
                reloc(1, new, dst.cast(), new.cast(), ptr::null_mut()),
                INVALID
            );
            assert_eq!(before, moved);
        }
    }
}
