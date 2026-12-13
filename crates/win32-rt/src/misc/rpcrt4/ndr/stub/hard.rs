//! Checked FC_HARD_STRUCT in NDR32. Microsoft Learn, Structures (RPC),
//! https://learn.microsoft.com/windows/win32/rpc/structures-tfs and Wine
//! 12.0-rc2 include/ndrtypes.h, dlls/rpcrt4/rpcrt4.spec. Unlike FC_STRUCT,
//! this record has a wire prefix whose length need not equal sizeof(record).
//! Support terminal padding, an optional checked enum16, and a trailing
//! encapsulated union with pointer-free arms. Conformant and pointer-bearing
//! layouts cannot be handled by the block-copy path.

use super::*;
use unions::Form::Encapsulated;

const MEMORY_SIZE: usize = 44;
const ENUM_RANGE: i32 = 1781;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    align: usize,
    memory: usize,
    copy: usize,
    enumeration: Option<usize>,
    tail: Option<(usize, usize)>, // native offset, union description
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Input {
    layout: Layout,
    start: usize,
    body: usize,
    end: usize,
}

// Validate the member list rather than trusting the prefix length alone.
// A pointer slot must never be mistaken for ordinary bytes on the wire.
unsafe fn members(layout: Layout, stub: usize, format: usize) -> Result<()> {
    let mut at = 16usize;
    let mut native = 0usize;
    let mut copied = 0usize;
    let mut enumeration = None;
    let mut union = false;
    while at <= u16::MAX as usize && native <= layout.memory {
        let fc = read::<u8>(format, at)?;
        at += 1;
        match fc {
            0x5b => {
                if enumeration != layout.enumeration
                    || copied > layout.copy
                    || layout.copy > native
                    || (!union && layout.tail.is_some_and(|(offset, _)| native > offset))
                {
                    return Err(BAD);
                }
                return Ok(());
            }
            0x5c => continue,
            0x37..=0x39 => native = native.next_multiple_of(2usize << (fc - 0x37)),
            0x3d..=0x43 => native += usize::from(fc - 0x3c),
            0x4c if !union => {
                native += read::<u8>(format, at)? as usize;
                let offset = read::<i16>(format, at + 1)?;
                let reference = format
                    .checked_add(at + 1)
                    .and_then(|base| base.checked_add_signed(offset as isize))
                    .ok_or(BAD)?;
                at += 3;
                if layout.tail == Some((native, reference)) {
                    native += unions::output_size(Encapsulated, stub, reference)?;
                    union = true;
                } else {
                    let (_, bytes) = values::flat_arm(stub, reference)?;
                    native += bytes;
                    copied = native;
                }
            }
            1..=14 | 16 if !union => {
                let (width, size) = scalar_layout(fc)?;
                if fc == 13 && enumeration.replace(native).is_some() {
                    return Err(UNSUPPORTED);
                }
                copied = native + width;
                native += size;
            }
            _ => return Err(UNSUPPORTED),
        }
    }
    Err(BAD)
}

impl Layout {
    unsafe fn parse(stub: usize, format: usize) -> Result<Self> {
        let [fc, mask] = read::<[u8; 2]>(format, 0)?;
        if fc != 0xb1 || !matches!(mask, 0 | 1 | 3 | 7) {
            return Err(BAD);
        }
        let memory = read::<u16>(format, 2)? as usize;
        if memory == 0 || read::<u32>(format, 4)? != 0 {
            return Err(BAD);
        }
        let [item, copy, increment, offset] = read::<[u16; 4]>(format, 8)?;
        let copy = copy as usize;
        let increment = increment as usize;
        if copy > memory || increment > memory {
            return Err(BAD);
        }
        let enumeration = (item != u16::MAX).then_some(item as usize);
        if enumeration.is_some_and(|at| at + 2 > copy || at + 4 > memory) {
            return Err(BAD);
        }
        let tail = if offset == 0 {
            if copy == 0 {
                return Err(BAD);
            }
            None
        } else {
            let field = format.checked_add(14).ok_or(BAD)?;
            let description = field
                .checked_add_signed(offset as i16 as isize)
                .ok_or(BAD)?;
            if read::<u8>(description, 0)? != 0x2a {
                return Err(UNSUPPORTED);
            }
            let bytes = unions::output_size(Encapsulated, stub, description)?;
            if increment < copy
                || increment + bytes > memory
                || enumeration.is_some_and(|at| at + 4 > increment)
            {
                return Err(BAD);
            }
            Some((increment, description))
        };
        let layout = Self {
            align: mask as usize + 1,
            memory,
            copy,
            enumeration,
            tail,
        };
        members(layout, stub, format)?;
        Ok(layout)
    }

    unsafe fn outgoing(self, memory: usize) -> Result<()> {
        access(memory, self.memory, false)?;
        if let Some(at) = self.enumeration {
            if read::<u32>(memory, at)? > i16::MAX as u32 {
                return Err(ENUM_RANGE);
            }
        }
        Ok(())
    }

    unsafe fn incoming(self, stub: usize) -> Result<Input> {
        let range = window(stub, self.align, self.copy, false)?;
        if let Some(at) = self.enumeration {
            if read::<u16>(range.aligned, at)? > i16::MAX as u16 {
                return Err(ENUM_RANGE);
            }
        }
        let end = if let Some((_, description)) = self.tail {
            let mut local = [0u64; 50];
            let sub = local.as_mut_ptr() as usize;
            set(sub, BUFFER, [range.next, range.next, range.limit]);
            unions::wire_end(Encapsulated, sub, description)?
        } else {
            range.next
        };
        Ok(Input {
            layout: self,
            start: range.aligned,
            body: range.next,
            end,
        })
    }
}

pub(super) unsafe fn output_size(stub: usize, format: usize) -> Result<usize> {
    Ok(Layout::parse(stub, format)?.memory)
}

pub unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, LENGTH + 4, true)?;
    let layout = Layout::parse(stub, format)?;
    layout.outgoing(memory)?;
    let length = read::<u32>(stub, LENGTH)?
        .checked_next_multiple_of(layout.align as u32)
        .and_then(|n| n.checked_add(layout.copy as u32))
        .ok_or(BAD)?;
    let total = if let Some((at, description)) = layout.tail {
        let mut local = [0u64; 50];
        let sub = local.as_mut_ptr() as usize;
        set(sub, LENGTH, length);
        unions::buffer_size(Encapsulated, sub, memory + at, description)?;
        read::<u32>(sub, LENGTH)?
    } else {
        length
    };
    set(stub, LENGTH, total);
    Ok(())
}

pub unsafe fn memory_size(stub: usize, format: usize) -> Result<u32> {
    access(stub, MEMORY_SIZE + 4, true)?;
    let layout = Layout::parse(stub, format)?;
    let input = layout.incoming(stub)?;
    let bytes = layout.memory as u32;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(bytes)
        .ok_or(BAD)?;
    set(stub, BUFFER, input.end);
    set(stub, MEMORY_SIZE, total);
    Ok(bytes)
}

fn scratch(bytes: usize) -> Result<Vec<u64>> {
    let mut words = Vec::new();
    words
        .try_reserve_exact(bytes.div_ceil(8))
        .map_err(|_| OUT_OF_MEMORY)?;
    words.resize(bytes.div_ceil(8), 0u64);
    Ok(words)
}

pub unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, BUFFER + 8, true)?;
    let layout = Layout::parse(stub, format)?;
    layout.outgoing(memory)?;
    let prefix = window(stub, layout.align, layout.copy, true)?;
    // Stage the arm before any write. Preserve the actual buffer's low
    // three bits so NDR alignment is identical, including an odd cursor.
    let mut end = prefix.next;
    if let Some((at, description)) = layout.tail {
        let mut data = scratch(layout.memory + 32)?;
        let base = data.as_mut_ptr() as usize;
        let start = base + (prefix.next & 7);
        let mut local = [0u64; 50];
        let sub = local.as_mut_ptr() as usize;
        set(sub, BUFFER, [start, start, base + data.len() * 8]);
        unions::marshal(Encapsulated, sub, memory + at, description)?;
        let bytes = read::<usize>(sub, BUFFER)?.checked_sub(start).ok_or(BAD)?;
        end = prefix.next.checked_add(bytes).ok_or(BAD)?;
        window(stub, 1, end - prefix.cursor, true)?;
        ptr::copy(memory as *const u8, prefix.aligned as *mut u8, layout.copy);
        ptr::copy_nonoverlapping(start as *const u8, prefix.next as *mut u8, bytes);
    } else {
        ptr::copy(memory as *const u8, prefix.aligned as *mut u8, layout.copy);
    }
    ptr::write_bytes(prefix.cursor as *mut u8, 0, prefix.aligned - prefix.cursor);
    set(stub, BUFFER, end);
    Ok(ptr::null_mut())
}

pub unsafe fn unmarshal(stub: usize, slot: usize, format: usize, force: bool) -> Result<*mut u8> {
    access(stub, BUFFER + 8, true)?;
    access(slot, 8, true)?;
    let layout = Layout::parse(stub, format)?;
    let input = layout.incoming(stub)?;
    let mut memory = read::<usize>(slot, 0)?;
    let fresh = force || memory == 0;
    let mut data = scratch(layout.memory)?;
    let start = data.as_mut_ptr() as usize;
    if !fresh {
        access(memory, layout.memory, true)?;
        ptr::copy_nonoverlapping(memory as *const u8, start as *mut u8, layout.memory);
    }
    ptr::copy_nonoverlapping(input.start as *const u8, start as *mut u8, layout.copy);
    if let Some(at) = layout.enumeration {
        set(start, at, read::<u16>(input.start, at)? as u32);
    }
    if let Some((at, description)) = layout.tail {
        let mut local = [0u64; 50];
        let sub = local.as_mut_ptr() as usize;
        set(sub, BUFFER, [input.body, input.body, input.end]);
        let mut destination = start + at;
        unions::unmarshal(
            Encapsulated,
            sub,
            ptr::addr_of_mut!(destination) as usize,
            description,
            false,
        )?;
    }
    if fresh {
        memory = allocate(stub, layout.memory)? as usize;
        // The allocator can re-enter the guest and replace the stub or
        // descriptor. Recheck them before publishing the staged bytes.
        access(stub, BUFFER + 8, true)?;
        access(slot, 8, true)?;
        if Layout::parse(stub, format)?.incoming(stub)? != input {
            return Err(BAD);
        }
    }
    access(memory, layout.memory, true)?;
    ptr::copy_nonoverlapping(start as *const u8, memory as *mut u8, layout.memory);
    set(slot, 0, memory);
    set(stub, BUFFER, input.end);
    Ok(ptr::null_mut())
}

pub unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    let layout = Layout::parse(stub, format)?;
    if let Some((at, description)) = layout.tail {
        access(memory, layout.memory, false)?;
        unions::free(Encapsulated, stub, memory + at, description)?;
    }
    // Flat fields own no allocations. The outer record belongs to the caller.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [u8; 20] = [
        0xb1, 3, 12, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 13, 8, 1, 0x5b,
    ];
    const TAIL: [u8; 38] = [
        0xb1, 3, 16, 0, 0, 0, 0, 0, 0xff, 0xff, 8, 0, 8, 0, 10, 0, 8, 8, 0x4c, 0, 4, 0, 0x5c, 0x5b,
        0x2a, 0x48, 4, 0, 1, 0, 7, 0, 0, 0, 8, 0x80, 0xff, 0xff,
    ];

    #[test]
    fn checked_enum_and_wire_prefix_leave_end_padding_in_memory() {
        unsafe {
            let mut state = [0u64; 50];
            let mut data = [0xaaaa_aaaa_aaaa_aaaau64; 3];
            let mut source = [0x17u32, 0x12345678, 0xaabbcc99];
            let mut output = [0x77777777u32; 3];
            let s = state.as_mut_ptr() as usize;
            let base = data.as_mut_ptr() as usize;
            let mem = source.as_mut_ptr() as usize;
            let fmt = FLAT.as_ptr() as usize;
            set(s, BUFFER, [base + 1, base, base + 24]);
            set(s, LENGTH, 1u32);
            buffer_size(s, mem, fmt).unwrap();
            assert_eq!(read::<u32>(s, LENGTH), Ok(13));
            marshal(s, mem, fmt).unwrap();
            assert_eq!(read::<u32>(base, 0), Ok(0xaa));
            assert_eq!(read::<u32>(base, 12), Ok(0xaaaaaa99));
            set(s, BUFFER, base + 1);
            assert_eq!(memory_size(s, fmt), Ok(12));
            assert_eq!(read::<usize>(s, BUFFER), Ok(base + 13));
            set(s, BUFFER, base + 1);
            let mut dest = output.as_mut_ptr() as usize;
            unmarshal(s, ptr::addr_of_mut!(dest) as usize, fmt, false).unwrap();
            assert_eq!(output, [0x17, 0x12345678, 0x77777799]);
            set(s, BUFFER, base + 1);
            let before = data;
            source[0] = 0x8000;
            assert_eq!(marshal(s, mem, fmt), Err(ENUM_RANGE));
            assert_eq!(source[0], 0x8000);
            assert_eq!(data, before);
            assert_eq!(read::<usize>(s, BUFFER), Ok(base + 1));
            let mut invalid = FLAT;
            invalid[17] = 0x36;
            assert_eq!(output_size(s, invalid.as_ptr() as usize), Err(UNSUPPORTED));
        }
    }

    #[test]
    fn trailing_union_is_validated_before_publishing_the_prefix() {
        unsafe {
            let mut state = [0u64; 50];
            let mut data = [0xababababababbabau64; 2];
            let mut source = [8u32, 9, 7, 0x10111213];
            let mut output = [0x88u32; 4];
            let s = state.as_mut_ptr() as usize;
            let base = data.as_mut_ptr() as usize;
            let mem = source.as_mut_ptr() as usize;
            let fmt = TAIL.as_ptr() as usize;
            set(s, BUFFER, [base, base, base + 15]);
            let before = data;
            assert_eq!(marshal(s, mem, fmt), Err(BAD));
            assert_eq!(data, before);
            set(s, END, base + 16);
            buffer_size(s, mem, fmt).unwrap();
            assert_eq!(read::<u32>(s, LENGTH), Ok(16));
            marshal(s, mem, fmt).unwrap();
            set(s, BUFFER, base);
            let mut dest = output.as_mut_ptr() as usize;
            let slot = ptr::addr_of_mut!(dest) as usize;
            unmarshal(s, slot, fmt, false).unwrap();
            assert_eq!(source, output);
            free(s, mem, fmt).unwrap();
            set(s, BUFFER, base);
            set(base, 8, 10u32);
            assert_eq!(unmarshal(s, slot, fmt, false), Err(1733));
            assert_eq!(source, output);
            assert_eq!(read::<usize>(s, BUFFER), Ok(base));
        }
    }
}
