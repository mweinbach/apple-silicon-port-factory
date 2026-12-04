//! D3D names ranges in register space. A root table maps a single contiguous
//! range to a (possibly aliased) span of physical descriptors.
use super::{flags, invalid, unsupported, Class, Resource, Result};
use crate::{DescriptorRange, TableRangeLayout};

pub(in super::super) fn upper(first: u32, count: u32) -> Result<u32> {
    match count {
        0 => Err(invalid("empty descriptor range")),
        flags::UNBOUNDED => Ok(u32::MAX),
        n => first
            .checked_add(n - 1)
            .filter(|&end| end != u32::MAX)
            .ok_or_else(|| invalid("descriptor register overflow or reserved upper bound")),
    }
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
    let end = upper(base, range.num_descriptors.unwrap_or(flags::UNBOUNDED))?;
    if r.upper < base || end < r.register {
        return Ok(None);
    }
    if r.register < base || r.upper != u32::MAX && r.upper > end {
        return Err(unsupported(format!(
            "{:?} registers {}..={} space {} require one covering table range, found {base}..={end}",
            r.class, r.register, r.upper, r.space
        )));
    }
    let index = range
        .descriptor_offset
        .checked_add(r.register - base)
        .ok_or_else(|| invalid("descriptor index overflow"))?;
    let last = r.upper.min(end);
    let count = (last != u32::MAX).then(|| last - r.register + 1);
    if let Some(n) = count {
        index
            .checked_add(n - 1)
            .ok_or_else(|| invalid("descriptor span overflow"))?;
    }
    Ok(Some((index, count)))
}
