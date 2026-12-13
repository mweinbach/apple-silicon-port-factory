//! Win64 fixed and conformant arrays of pointers or records with pointer fields.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_marshall.c, Copyright
//! 2002 Greg Turner and 2003-2006 CodeWeavers, and tools/widl/typegen.c,
//! Copyright 2005-2006 Eric Kohl and Robert Shearman. LGPL-2.1-or-later.
//!
//! Referent order is row-major across the entire array. Flatten the
//! checked element plan once so interspersed nulls, alignment, cleanup and
//! allocation rollback use the same paths as one pointer-bearing record.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub count: usize,
    pub conformant: bool,
    pub slot: Option<usize>,
}

impl Bounds {
    // A deferred array needs the same checked count for every pass,
    // including cleanup. Accept only a constant or an independent direct
    // size_is LONG/ULONG slot. A late expression could change after
    // publication and strand some of the individually owned children.
    unsafe fn parse(stub: usize, format: usize, stride: usize) -> Result<Self> {
        let variance = 4 + stride;
        if read::<u32>(format, variance)? != u32::MAX
            || (stride == 6 && read::<u16>(format, variance + 4)? != 0)
        {
            return Err(UNSUPPORTED);
        }
        let default = read::<u16>(format, 2)? as usize;
        let flags = if stride == 6 {
            read::<u16>(format, 8)?
        } else {
            0
        };
        if read::<u32>(format, 4)? == u32::MAX {
            if default == 0 {
                return Err(INVALID_BOUND);
            }
            if flags != 0 {
                return Err(UNSUPPORTED);
            }
            return Ok(Self {
                count: default,
                conformant: false,
                slot: None,
            });
        }
        if default != 0 {
            return Err(UNSUPPORTED);
        }
        let (count, slot) = match Bound::parse(format, 4)? {
            Bound::Fixed(n) if flags == 0 => (n, None),
            Bound::Correlation {
                ty: 0x28 | 0x29,
                op: 0,
                offset,
            } if offset >= 0 && offset % 8 == 0 && (stride == 4 || flags == 1) => {
                let stack = read::<usize>(stub, 136)?;
                if stack == 0 {
                    return Err(UNSUPPORTED);
                }
                let count = read::<u32>(stack, offset as usize)? as usize;
                (count, Some(stack.checked_add(offset as usize).ok_or(BAD)?))
            }
            _ => return Err(UNSUPPORTED),
        };
        Ok(Self {
            count,
            slot,
            conformant: true,
        })
    }
}

unsafe fn element(stub: usize) -> Result<usize> {
    match read::<u8>(stub, 96)? {
        0 => Ok(12),
        2 => Ok(16),
        _ => Err(UNSUPPORTED),
    }
}

unsafe fn embedded(format: usize, at: usize) -> Result<usize> {
    format
        .checked_add(at + 2)
        .ok_or(BAD)?
        .checked_add_signed(read::<i16>(format, at + 2)? as isize)
        .ok_or(BAD)
}

pub(super) unsafe fn present(stub: usize, format: usize) -> Result<bool> {
    let at = element(stub)?;
    Ok(match read::<u8>(format, at)? {
        0x12 | 0x13 => true,
        0x4c => {
            let target = embedded(format, at)?;
            read::<u8>(target, 0)? == 0x1a && read::<u16>(target, 6)? != 0
        }
        _ => false,
    })
}

unsafe fn pointer(stub: usize, description: usize) -> Result<Record> {
    Plan::independent(stub)?;
    let field = Field {
        memory: 0,
        wire: 0,
        native: 8,
        bytes: 4,
        fc: FC_POINTER,
    };
    let value = Pointer::parse(stub, &field, description)?;
    Ok(Record {
        plan: Plan {
            form: Form::Struct,
            align: 4,
            native: 8,
            bytes: 4,
            fields: vec![field],
            checks: Default::default(),
            default: 1,
            maximum: None,
            actual: None,
        },
        pointers: vec![value],
        array: None,
        cursor: 0,
        body: 0,
        end: 0,
    })
}

pub(super) unsafe fn parse(stub: usize, format: usize) -> Result<Record> {
    let at = element(stub)?;
    let bounds = Bounds::parse(stub, format, (at - 4) / 2)?;
    let count = bounds.count;
    let align = usize::from(read::<u8>(format, 1)?) + 1;
    access(format, at + 5, false)?;
    let mut record = match read::<u8>(format, at)? {
        0x12 | 0x13 => pointer(stub, format.checked_add(at).ok_or(BAD)?)?,
        0x4c if read::<u8>(format, at + 1)? == 0 => {
            let target = embedded(format, at)?;
            if read::<u8>(target, 0)? != 0x1a {
                return Err(UNSUPPORTED);
            }
            Record::parse_struct(stub, target)?
        }
        _ => return Err(UNSUPPORTED),
    };
    let stop = at + 4 + usize::from(read::<u8>(format, at + 4)? == 0x5c);
    if read::<u8>(format, stop)? != 0x5b
        || record.plan.align != align
        || record.plan.bytes % align != 0
    {
        return Err(UNSUPPORTED);
    }
    record.array = Some(bounds);
    let plan = &mut record.plan;
    if count == 0 {
        plan.fields.clear();
        record.pointers.clear();
        plan.native = 0;
        plan.bytes = 0;
        return Ok(record);
    }
    let width = plan.bytes;
    let native = plan.native;
    let fields = plan.fields.len();
    let pointers = record.pointers.len();
    let scratch = fields
        .checked_mul(size_of::<Field>())
        .and_then(|n| n.checked_add(pointers.checked_mul(size_of::<Pointer>())?))
        .ok_or(INVALID_BOUND)?;
    if count > LIMIT / scratch || count > LIMIT / native || count > LIMIT / width {
        return Err(INVALID_BOUND);
    }
    plan.fields
        .try_reserve_exact((count - 1) * fields)
        .map_err(|_| OUT_OF_MEMORY)?;
    record
        .pointers
        .try_reserve_exact((count - 1) * pointers)
        .map_err(|_| OUT_OF_MEMORY)?;
    for i in 1..count {
        for j in 0..fields {
            let mut f = plan.fields[j].clone();
            f.memory += i * native;
            f.wire += i * width;
            plan.fields.push(f);
        }
        for j in 0..pointers {
            let mut p = record.pointers[j].clone();
            p.offset += i * native;
            p.id += i * width;
            record.pointers.push(p);
        }
    }
    plan.native *= count;
    plan.bytes *= count;
    Ok(record)
}
