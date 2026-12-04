//! D3D names ranges in register space. A root table maps a single contiguous
//! range to a (possibly aliased) span of physical descriptors.
use super::{flags, invalid, unsupported, Class, Resource, Result};
use crate::{DescriptorRange, TableRangeLayout};

pub(in super::super) fn upper(first: u32, count: u32) -> Result<Option<u32>> {
    match count {
        0 => Err(invalid("empty descriptor range")),
        flags::UNBOUNDED => Ok(None),
        n => first
            .checked_add(n - 1)
            .map(Some)
            .ok_or_else(|| invalid("descriptor register overflow")),
    }
}

/// Validate a version 1.1+ promise without strengthening it. Root descriptors
/// only have data flags. Sampler ranges have no data flags.
pub(in super::super) fn descriptor_flags(bits: u32, range: Option<Class>) -> Result<u32> {
    const DATA: u32 = 2 | 4 | 8;
    const STATIC_DATA: u32 = 8;
    const KEEP_BOUNDS: u32 = 0x10000;
    let allowed = match range {
        None => DATA,
        Some(Class::Sampler) => flags::DESCRIPTORS_VOLATILE | KEEP_BOUNDS,
        Some(_) => DATA | flags::DESCRIPTORS_VOLATILE | KEEP_BOUNDS,
    };
    if bits & !allowed != 0
        || (bits & DATA).count_ones() > 1
        || bits & flags::DESCRIPTORS_VOLATILE != 0 && bits & (STATIC_DATA | KEEP_BOUNDS) != 0
    {
        return Err(invalid(format!(
            "invalid descriptor flags {bits:#x} for range {range:?}"
        )));
    }
    Ok(bits)
}

/// The shared layout resolves APPEND with saturating arithmetic. Prove those
/// offsets represent the source table before using them for address generation.
/// Explicit overlapping physical offsets are legal.
pub(in super::super) fn check_table(ranges: &[DescriptorRange]) -> Result<()> {
    let mut next = Some(0u32);
    let mut sampler = None;
    for r in ranges {
        let is_sampler = r.range_type == Class::Sampler;
        if sampler
            .replace(is_sampler)
            .is_some_and(|prev| prev != is_sampler)
        {
            return Err(invalid("sampler and resource descriptors in one table"));
        }
        upper(r.base_shader_register, r.num_descriptors)?;
        let start = match r.offset_in_descriptors_from_table_start {
            flags::DESCRIPTOR_RANGE_OFFSET_APPEND => next
                .ok_or_else(|| invalid("APPEND after unbounded or overflowing descriptor range"))?,
            offset => offset,
        };
        next = if r.num_descriptors == flags::UNBOUNDED {
            None
        } else {
            let end = start
                .checked_add(r.num_descriptors - 1)
                .ok_or_else(|| invalid("descriptor table span overflow"))?;
            end.checked_add(1)
        };
    }
    Ok(())
}

/// Return the table index for the declaration's first register and the
/// effective count. Unbounded HLSL may be backed by a finite root range.
pub(in super::super) fn table_span(
    r: &Resource,
    range: &TableRangeLayout,
) -> Result<Option<(u32, Option<u32>)>> {
    if range.range_type != r.class || range.register_space != r.space {
        return Ok(None);
    }
    let base = range.base_shader_register;
    let end = upper(base, range.num_descriptors.unwrap_or(flags::UNBOUNDED))?.unwrap_or(u32::MAX);
    let last = r.upper.unwrap_or(u32::MAX);
    if last < base || end < r.register {
        return Ok(None);
    }
    if r.register < base || r.upper.is_some() && last > end {
        return Err(unsupported(format!(
            "{:?} registers {}..={} space {} require one covering table range, found {base}..={end}",
            r.class, r.register, last, r.space
        )));
    }
    let index = range
        .descriptor_offset
        .checked_add(r.register - base)
        .ok_or_else(|| invalid("descriptor index overflow"))?;
    let count = (r.upper.is_some() || range.num_descriptors.is_some())
        .then(|| last.min(end) - r.register + 1);
    if let Some(n) = count {
        index
            .checked_add(n - 1)
            .ok_or_else(|| invalid("descriptor span overflow"))?;
    }
    Ok(Some((index, count)))
}
